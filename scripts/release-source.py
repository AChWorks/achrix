#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Standalone official AChrix release and bootstrap admission, without execution.

This uses the official repository's HTTPS API, release asset digest and tag
commit as its trust boundary. It is not an independent build attestation.
The local host lifecycle remains the owner of installation and updates.
"""
import argparse
from dataclasses import asdict, dataclass
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import tarfile
import tempfile
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

REPOSITORY = "AChWorks/achrix"
API = f"https://api.github.com/repos/{REPOSITORY}"
API_VERSION = "2022-11-28"
DIGEST = r"[0-9a-f]{64}"
COMMIT = r"[0-9a-f]{40}"
# The existing builder owns this naming convention. Both published
# channels carry optimized release builds, not debug qualification builds.
ASSET = re.compile(r"achrix-(?P<version>[^/]+)-(?P<short>[0-9a-f]{12})-(?P<target>[A-Za-z0-9_-]+)-release\.tar\.gz\Z")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def valid_name(name):
    path = PurePosixPath(name)
    return (name == path.as_posix() and not path.is_absolute()
            and bool(path.parts) and all(part not in ("", ".", "..") for part in path.parts)
            and "\\" not in name and "\x00" not in name)


def verify(artifact, expected, output=None, source=None, *, extract_files=None):
    if not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise ValueError("Expected an exact SHA-256 build identity")
    if output is not None and (output.exists() or output.is_symlink()):
        raise ValueError("Extraction target must be a new directory")
    # Work from the same open file after hashing to avoid replacing the selected
    # path between verification and admission. The input must be operator-owned.
    with artifact.open("rb") as raw:
        if hashlib.file_digest(raw, "sha256").hexdigest() != expected:
            raise ValueError("Artifact SHA-256 differs from expected build identity")
        raw.seek(0)
        with tarfile.open(fileobj=raw, mode="r:gz") as archive:
            members = archive.getmembers()
            names = {m.name for m in members}
            if len(names) != len(members) or any(not valid_name(m.name) or not m.isfile() for m in members):
                raise ValueError("Artifact contains duplicate, unsafe or non-regular entries")
            if "artifact.json" not in names:
                raise ValueError("Artifact manifest missing")
            manifest = json.load(archive.extractfile("artifact.json"))
            build = manifest["build"]
            if (manifest["format"] != "achrix-install-artifact-v1" or build["product"] != "achrix"
                    or not re.fullmatch(r"[0-9a-f]{40}", build["source_commit"])
                    or (source is not None and build["source_commit"] != source)
                    or build["profile"] not in ("debug", "release")):
                raise ValueError("Unexpected artifact manifest identity")
            files = manifest["files"]
            if names != set(files) | {"artifact.json"} or "artifact.json" in files:
                raise ValueError("Artifact file inventory differs from manifest")
            required = {"achrix", "LICENSE", "notices/inventory.json", "notices/NOTICES.txt",
                        "public/build/.vite/manifest.json", "resources/views/app.html",
                        "resources/lang/en.ftl", "profiles/nginx/publication.js"}
            if not required <= files.keys():
                raise ValueError("Required artifact files missing")
            if extract_files is not None:
                require(output is not None and set(extract_files) <= files.keys(),
                        "Required bootstrap tools missing from selected artifact")
            # An archive can contain a file-prefix conflict even if all names are
            # individually valid. Reject before writing a destination.
            for name in names:
                if any(str(parent) in names for parent in PurePosixPath(name).parents):
                    raise ValueError("Artifact contains conflicting file paths")
            parent = output.parent if output is not None else None
            if parent is not None:
                parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(prefix=".achrix-verified-", dir=parent) as tmp:
                stage = Path(tmp)
                for member in members:
                    name = member.name
                    mode = 0o755 if name == "achrix" else 0o644
                    if member.mode != mode:
                        raise ValueError(f"Unexpected artifact file mode: {name}")
                    with archive.extractfile(member) as stream:
                        if name == "artifact.json":
                            if output is not None and extract_files is None:
                                (stage / name).write_bytes(stream.read())
                            continue
                        record = files[name]
                        if member.size != record["bytes"]:
                            raise ValueError(f"Artifact file size differs: {name}")
                        hasher = hashlib.sha256()
                        target = stage / name
                        if output is not None and (extract_files is None or name in extract_files):
                            target.parent.mkdir(parents=True, exist_ok=True)
                            with target.open("xb") as file:
                                for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                                    hasher.update(chunk)
                                    file.write(chunk)
                            target.chmod(mode)
                        else:
                            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                                hasher.update(chunk)
                        if hasher.hexdigest() != record["sha256"]:
                            raise ValueError(f"Artifact file digest differs: {name}")
                if output is not None:
                    # The temporary private directory is on the destination
                    # filesystem. Refuse a concurrent target; never adopt it.
                    output.mkdir(mode=0o700)
                    try:
                        for child in stage.iterdir():
                            os.rename(child, output / child.name)
                    except Exception:
                        shutil.rmtree(output)
                        raise
    return manifest["build"]


def host_target():
    require(platform.system() == "Linux", "This development distribution profile is Linux; select an explicit download target for another host")
    machine = platform.machine()
    require(re.fullmatch(r"[A-Za-z0-9_]+", machine), "Cannot identify this host architecture")
    # Only identify a native GNU Linux target when the actual host provides
    # glibc. Do not infer ABI compatibility merely from its CPU architecture.
    try:
        libc = os.confstr("CS_GNU_LIBC_VERSION")
    except (ValueError, OSError, AttributeError):
        libc = None
    require(libc and libc.startswith("glibc "), "Cannot identify a native GNU/Linux libc; choose an exact supported artifact target")
    return f"{machine}-unknown-linux-gnu"


class HttpsRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if urlsplit(newurl).scheme != "https":
            raise ValueError("Official release delivery redirected outside HTTPS")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


class GitHub:
    """Read-only official public metadata and release asset transport."""
    def __init__(self, timeout):
        self.timeout = timeout
        self.opener = build_opener(HttpsRedirect())

    def open(self, endpoint, accept):
        request = Request(API + endpoint, headers={
            "Accept": accept, "User-Agent": "AChrix-release-source/1",
            "X-GitHub-Api-Version": API_VERSION,
        })
        try:
            return self.opener.open(request, timeout=self.timeout)
        except HTTPError as exc:
            # Do not print a CDN URL containing temporary delivery credentials.
            raise ValueError(f"Official GitHub release request failed: HTTP {exc.code}") from None
        except URLError as exc:
            raise ValueError(f"Official GitHub release connection failed: {type(exc.reason).__name__}") from None

    def metadata(self, endpoint):
        with self.open(endpoint, "application/vnd.github+json") as response:
            require(urlsplit(response.geturl()).netloc == "api.github.com",
                    "Official release metadata response has an unexpected origin")
            return json.load(response)

    def releases(self, channel, tag):
        if tag is not None:
            return [self.metadata("/releases/tags/" + quote(tag, safe=""))]
        if channel == "stable":
            return [self.metadata("/releases/latest")]
        # GitHub's list order is not an assertion about publication order.
        # Observe every page and choose the latest published prerelease.
        page = 1
        found = []
        while True:
            values = self.metadata(f"/releases?per_page=100&page={page}")
            require(isinstance(values, list), "Unexpected GitHub release list")
            found.extend(item for item in values if item.get("prerelease") and not item.get("draft"))
            if len(values) < 100:
                return found
            page += 1

    def commit(self, tag):
        # Resolve the exact tag namespace, including annotated tags. A
        # same-named branch and target_commitish are not release identity.
        ref = self.metadata("/git/ref/tags/" + quote(tag, safe="/"))
        require(ref.get("ref") == "refs/tags/" + tag, "Official release tag reference differs")
        obj = ref["object"]
        seen = set()
        while True:
            sha, kind = obj["sha"], obj["type"]
            require(isinstance(sha, str) and re.fullmatch(COMMIT, sha), "Invalid tag object identity")
            if kind == "commit":
                return sha
            require(kind == "tag" and sha not in seen, "Release tag does not resolve to a commit")
            seen.add(sha)
            annotated = self.metadata("/git/tags/" + sha)
            require(annotated.get("sha") == sha, "Annotated release tag object differs")
            obj = annotated["object"]

    def assets(self, release_id):
        page = 1
        while True:
            values = self.metadata(f"/releases/{release_id}/assets?per_page=100&page={page}")
            require(isinstance(values, list), "Unexpected GitHub release asset list")
            yield from values
            if len(values) < 100:
                return
            page += 1

    def download(self, asset_id):
        return self.open(f"/releases/assets/{asset_id}", "application/octet-stream")


@dataclass(frozen=True)
class Selection:
    channel: str
    tag: str
    release_id: int
    asset_id: int
    name: str
    target: str
    version: str
    source_commit: str
    sha256: str
    size: int

    def record(self):
        return {"format": "achrix-official-artifact-v1", "repository": REPOSITORY,
                "provenance": "official GitHub HTTPS release metadata and resolved tag commit",
                **asdict(self)}


def read_receipt(path):
    """Read an operator-trusted local fetch receipt, not a signed document."""
    require(path.is_file() and not path.is_symlink(), "Expected an ordinary local release receipt")
    info = path.stat()
    require(info.st_uid == os.getuid() and not info.st_mode & 0o022,
            "Release receipt must be controlled by the current operator")
    record = json.loads(path.read_text())
    selection = Selection(**{key: record[key] for key in Selection.__dataclass_fields__})
    require(record == selection.record(), "Unrecognized local release receipt")
    match = ASSET.fullmatch(selection.name)
    require(selection.channel in ("stable", "development") and isinstance(selection.tag, str)
            and selection.tag and type(selection.release_id) is int and selection.release_id > 0
            and type(selection.asset_id) is int and selection.asset_id > 0
            and type(selection.size) is int and selection.size > 0
            and re.fullmatch(COMMIT, selection.source_commit)
            and re.fullmatch(DIGEST, selection.sha256)
            and match and match["version"] == selection.version
            and match["target"] == selection.target and match["short"] == selection.source_commit[:12],
            "Local release receipt identity is inconsistent")
    return selection


def verify_build(build, selection):
    require((build["source_commit"], build["target"], build["version"], build["profile"]) ==
            (selection.source_commit, selection.target, selection.version, "release"),
            "Artifact manifest source, platform, version or build profile differs from the selected official asset")


def resolve(github, channel, tag, target):
    require(channel in ("stable", "development"), "Choose an explicit release channel")
    require(re.fullmatch(r"[A-Za-z0-9_-]+", target), "Invalid exact target identity")
    choices = github.releases(channel, tag)
    eligible = [item for item in choices if item.get("draft") is False
                and item.get("prerelease") is (channel == "development")
                and isinstance(item.get("published_at"), str)
                and item["published_at"]
                and (tag is None or item.get("tag_name") == tag)]
    require(eligible, f"No published {channel} release matches the selection; choose an available release")
    # GitHub returns UTC ISO timestamps. A tie uses the release's numeric
    # identity only for deterministic selection, never source version order.
    release = max(eligible, key=lambda item: (item["published_at"], item["id"]))
    release_id, tag = release["id"], release["tag_name"]
    require(type(release_id) is int and release_id > 0 and isinstance(tag, str) and tag,
            "Invalid official release identity")
    source = github.commit(tag)
    require(isinstance(source, str) and re.fullmatch(COMMIT, source), "Cannot resolve exact release tag commit")
    candidates = []
    for asset in github.assets(release_id):
        name = asset.get("name", "")
        match = ASSET.fullmatch(name) if isinstance(name, str) else None
        if (match and match["target"] == target and match["short"] == source[:12]
                and asset.get("state") == "uploaded"):
            candidates.append((asset, match["version"]))
    require(len(candidates) == 1,
            f"Expected one compatible published AChrix artifact for {target} at {tag}; found {len(candidates)}. No channel or build fallback was attempted")
    asset, version = candidates[0]
    value = asset.get("digest")
    require(isinstance(value, str) and re.fullmatch("sha256:" + DIGEST, value),
            "Official asset SHA-256 is missing; the selected release cannot be admitted")
    require(type(asset.get("id")) is int and asset["id"] > 0
            and type(asset.get("size")) is int and asset["size"] > 0,
            "Invalid official asset identity or byte count")
    return Selection(channel, tag, release_id, asset["id"], asset["name"], target,
                     version, source, value[7:], asset["size"])


def verify_selection(path, selection, output=None, *, extract_files=None):
    require(path.is_file() and not path.is_symlink(), "Expected an ordinary artifact file")
    require(path.stat().st_size == selection.size, "Artifact byte count differs from official release metadata")
    build = verify(path, selection.sha256, output, source=selection.source_commit, extract_files=extract_files)
    verify_build(build, selection)
    return build


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def fetch(github, selection, directory):
    # The selected directory remains operator-owned. Never adopt or replace
    # a different existing artifact. Retrying an exact complete download
    # can reconstruct a missing receipt without transferring the bytes again.
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    require(directory.is_dir() and not directory.is_symlink()
            and directory.stat().st_uid == os.getuid()
            and not directory.stat().st_mode & 0o022,
            "Select an operator-owned download directory")
    path = directory / selection.name
    receipt = directory / (selection.name + ".release.json")
    if receipt.exists() or receipt.is_symlink():
        require(receipt.is_file() and not receipt.is_symlink(), "Existing release receipt is not an ordinary file")
        require(json.loads(receipt.read_text()) == selection.record(),
                "Existing release receipt differs from current official selection; retain it and choose another directory")
    with tempfile.TemporaryDirectory(prefix=".achrix-release-", dir=directory) as tmp:
        stage = Path(tmp)
        if not path.exists() and not path.is_symlink():
            candidate = stage / selection.name
            hasher = hashlib.sha256()
            received = 0
            with github.download(selection.asset_id) as stream, candidate.open("xb") as out:
                for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                    received += len(chunk)
                    require(received <= selection.size, "Downloaded byte count exceeds the official asset size")
                    hasher.update(chunk)
                    out.write(chunk)
                out.flush()
                os.fsync(out.fileno())
            require(received == selection.size and hasher.hexdigest() == selection.sha256,
                    "Downloaded bytes differ from official asset identity")
            verify_selection(candidate, selection)
        else:
            candidate = None
            verify_selection(path, selection)
        # A mutable release could have changed during the download. Re-observe
        # the selected tag and asset, not whichever release is now latest.
        current = resolve(github, selection.channel, selection.tag, selection.target)
        require(current == selection, "Official release identity changed during admission; file was not accepted")
        if candidate is not None:
            # Publish the locally verified bytes only after re-observing the
            # exact official metadata. Never execute downloaded code here.
            os.link(candidate, path)
            sync_dir(directory)
        if not receipt.exists():
            record = stage / receipt.name
            with record.open("x") as out:
                json.dump(selection.record(), out, sort_keys=True, indent=2)
                out.write("\n")
                out.flush()
                os.fsync(out.fileno())
            os.link(record, receipt)
            sync_dir(directory)
        require(receipt.is_file() and not receipt.is_symlink()
                and json.loads(receipt.read_text()) == selection.record(), "Official release receipt was not confirmed")
    return {"artifact": str(path.resolve()), "receipt": str(receipt.resolve()), **selection.record()}


BOOTSTRAP_TOOLS = frozenset(("scripts/check-artifact.py", "scripts/release-source.py",
                             "scripts/host-lifecycle.py"))


INSTALLER_TOOLS = BOOTSTRAP_TOOLS | {"scripts/install-host.py", "scripts/installer-prerequisites.py"}


def same_tool(path, expected):
    # A retained exact partial bootstrap can be resumed, but an unknown
    # file, link or changed helper must never become executable authority.
    require(path.is_file() and not path.is_symlink(), f"Unexpected retained bootstrap tool: {path.name}")
    info = path.stat()
    require(info.st_uid == os.getuid() and not info.st_mode & 0o022,
            f"Bootstrap tool must be operator-controlled: {path.name}")
    with path.open("rb") as actual, expected.open("rb") as source:
        require(hashlib.file_digest(actual, "sha256").digest() == hashlib.file_digest(source, "sha256").digest(),
                f"Retained bootstrap tool differs: {path.name}")


def bootstrap(github, selection, directory, *, installer=False):
    """Admit the selected release and its exact matching operator tools.

    This is intentionally preparation, not host authority. Existing
    configure/plan/apply commands own the installation and migration.
    """
    result = fetch(github, selection, directory)
    directory = Path(result["artifact"]).parent
    inventory = INSTALLER_TOOLS if installer else BOOTSTRAP_TOOLS
    tools = directory / (("installer-tools-" if installer else "tools-") + selection.sha256)
    with tempfile.TemporaryDirectory(prefix=".achrix-bootstrap-", dir=directory) as tmp:
        stage = Path(tmp) / "admitted"
        verify_selection(Path(result["artifact"]), selection, stage, extract_files=inventory)
        expected = {Path(name).name: stage / name for name in inventory}
        tools.mkdir(mode=0o700, exist_ok=True)
        require(tools.is_dir() and not tools.is_symlink()
                and tools.stat().st_uid == os.getuid() and not tools.stat().st_mode & 0o022,
                "Select an operator-owned bootstrap tools directory")
        require({p.name for p in tools.iterdir()} <= expected.keys(),
                "Unexpected retained bootstrap tools inventory; no files were replaced")
        # Check all existing entries before publishing any missing one.
        for name, source in expected.items():
            path = tools / name
            if path.exists() or path.is_symlink():
                same_tool(path, source)
        for name, source in sorted(expected.items()):
            path = tools / name
            with source.open("rb") as stream:
                os.fsync(stream.fileno())
            try:
                os.link(source, path)
            except FileExistsError:
                same_tool(path, source)
        sync_dir(tools)
        sync_dir(directory)
        require({p.name for p in tools.iterdir()} == expected.keys(),
                "Bootstrap tools inventory not confirmed")
        for name, source in expected.items():
            same_tool(tools / name, source)
    result = {**result, "host_helper": str(tools / "host-lifecycle.py"),
              "tools": str(tools), "host_effects": False}
    if installer:
        result["installer_helper"] = str(tools / "install-host.py")
    return result


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="operation", required=True)
    for operation in ("resolve", "fetch", "bootstrap", "prepare-install"):
        cmd = sub.add_parser(operation)
        cmd.add_argument("--channel", choices=("stable", "development"), required=True)
        cmd.add_argument("--tag", help="exact published release tag; defaults to latest selected channel")
        cmd.add_argument("--target", help="exact download target; defaults to observed GNU/Linux host")
        cmd.add_argument("--timeout", type=float, default=30, help="network inactivity timeout in seconds")
        if operation in ("fetch", "bootstrap", "prepare-install"):
            cmd.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    try:
        require(0 < args.timeout < float("inf"), "Choose a positive finite network timeout")
        github = GitHub(args.timeout)
        selection = resolve(github, args.channel, args.tag, args.target or host_target())
        if args.operation == "resolve":
            result = selection.record()
        elif args.operation == "fetch":
            result = fetch(github, selection, args.output_dir)
        else:
            result = bootstrap(github, selection, args.output_dir,
                               installer=args.operation == "prepare-install")
        print(json.dumps(result, sort_keys=True, indent=2))
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
        raise SystemExit(f"AChrix release source: {exc}") from None


if __name__ == "__main__":
    main()
