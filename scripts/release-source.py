#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Standalone official AChrix release admission and explicit installer entrypoint.

This uses the official repository's HTTPS API, release asset digest and tag
commit as its trust boundary. It is not an independent build attestation.
The local host lifecycle remains the owner of installation and updates.
Resolve/fetch/bootstrap/prepare-install do not provision a host.
"""
import argparse
from contextlib import contextmanager, nullcontext
from dataclasses import asdict, dataclass
import hashlib
import fcntl
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shlex
import shutil
import stat
import sys
import subprocess
import tarfile
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

REPOSITORY = "AChWorks/achrix"
API = f"https://api.github.com/repos/{REPOSITORY}"
API_VERSION = "2022-11-28"
DEFAULT_NETWORK_TIMEOUT = 30
INSTALLER_STATE = Path("/var/lib/achrix-installer/installation.json")
OPERATOR = Path("/usr/local/bin/achrix")
RUNTIME_HOME = Path("/var/lib/achrix")
RUNTIME_USER = "achrix"
HOST_ENV = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C.UTF-8"}
DIGEST = r"[0-9a-f]{64}"
COMMIT = r"[0-9a-f]{40}"
# The existing builder owns this naming convention. Both published
# channels carry optimized release builds, not debug qualification builds.
ASSET = re.compile(r"achrix-(?P<version>[^/]+)-(?P<short>[0-9a-f]{12})-(?P<target>[A-Za-z0-9_-]+)-release\.tar\.gz\Z")


def host_environment():
    # Preserve only terminal presentation information in the otherwise
    # minimal host environment. APT/debconf and the native systemd-run PTY
    # use TERM; do not inherit arbitrary caller environment or terminfo paths.
    result = dict(HOST_ENV)
    if "NO_COLOR" in os.environ:
        result["NO_COLOR"] = "1"
    if re.fullmatch(r"[a-zA-Z0-9+._-]+", os.environ.get("TERM", "")):
        result["TERM"] = os.environ["TERM"]
    return result


# Already shipped with both the standalone launcher and the native tools.
def style(text, role):
    if not sys.stdout.isatty() or os.environ.get("TERM") in (None, "", "dumb") or "NO_COLOR" in os.environ:
        return text
    code = {"heading": "1;36", "choice": "36", "ok": "32", "warning": "33", "error": "31"}[role]
    return f"\033[{code}m{text}\033[0m"


def heading(title):
    print("\n" + style(title, "heading"), flush=True)


def safe_text(value):
    text = str(value)
    if re.search(r"(?i)(?:postgres(?:ql)?://|://[^/\s]*@|(?:password|passwd|secret|token|app_key|dsn)\s*[:=]|"
                 r"-----BEGIN .*PRIVATE KEY|\b(?:CREATE|ALTER) (?:ROLE|USER)\b)", text):
        return "[protected detail omitted]"
    return "".join(c if c.isprintable() else ascii(c)[1:-1] for c in text)


def brief(value):
    """Keep exact machine identities in the explicit review."""
    return re.sub(r"(?i)[0-9a-f]{40,}|[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}|[\w@.-]+\.service\b",
                  "[see details]", safe_text(value))


def build_label(record):
    locator = record.get("active_release") or record.get("selected_release") or {}
    build = record.get("build") or {}
    return brief((locator.get("tag") if isinstance(locator, dict) else None)
                 or (build.get("version") if isinstance(build, dict) else None) or "not observed")


def show_status(status, *, first_setup=False):
    print(f"Active version: {build_label(status)}  |  Service: {brief(status['service_state'])}")
    transition = status.get("pending_transition") or status.get("last_transition")
    if transition:
        kind, phase = transition["kind"], transition["phase"]
        print(f"Latest operation: {brief(kind)} / {brief(phase)}")
        if status.get("pending_transition") or phase == "activation_pending":
            action = {"apply": "Resume exact setup" if first_setup else "Update / install → Resume", "remove": "Remove application",
                      "first-port": "Resume exact setup"}.get(kind, "Capture / restore")
            print(style("Resume the retained operation from " + action + " before other changes.", "warning"))
    if status.get("operation_lock") == "busy":
        print("Lifecycle busy. Check again when the current operation finishes.")


def show_plan(plan):
    native = plan.get("native_plan", {})
    targets = native.get("targets", [])
    label = build_label({**native, "selected_release": plan.get("selected_release")})
    print(f"Candidate: {label}  |  Registered sites: {len(native.get('registered_sites', []))}")
    print(f"Databases: {len(targets)}  |  Pending migrations: {sum(len(t['pending']) for t in targets)}")
    for target in targets:
        if target["scope"] == "control" and target["pending"]:
            print(f"  control: {len(target['pending'])} pending migrations")
    if plan.get("retained_transition"):
        print("Resume from " + brief(plan["retained_transition"]["phase"]))
    if plan.get("effects") == "Stage selected artifact; stop owned service; apply listed native migrations; activate and probe loopback. Retain external configuration and site data.":
        print("The service will stop briefly. Apply database changes, start the selected version and check service health.")
        print("Your configuration and site data will be kept.")
    else:
        print(brief(plan.get("effects", "Start the selected version and check service health.")))


def diagnostic(exc):
    if isinstance(exc, OSError):
        return f"{type(exc).__name__}: {os.strerror(exc.errno) if exc.errno else 'system operation failed'}"
    if isinstance(exc, (KeyError, TypeError, UnicodeError, json.JSONDecodeError)):
        return "Invalid or incomplete response (" + type(exc).__name__ + ")"
    return brief(exc)


def show_details(record, indent=""):
    """Render the reviewed values without changing the machine contract."""
    entries = record.items() if isinstance(record, dict) else enumerate(record, 1)
    for key, value in entries:
        label = safe_text(key).replace("_", " ")
        if re.search(r"password|passwd|secret|token|dsn|app.key|private.key|database.url", label, re.I):
            value = "[hidden]"
        prefix = indent + label[:1].upper() + label[1:] + ":"
        if isinstance(value, (dict, list)) and value:
            print(prefix)
            show_details(value, indent + "  ")
        else:
            if isinstance(value, bool):
                value = "yes" if value else "no"
            elif value is None or value == [] or value == {}:
                value = "none"
            print(prefix, safe_text(value))


def confirmation_answer(prompt, *, details=None):
    if details is not None:
        prompt += " (:details for full review)"
    while True:
        answer = input(style(prompt + " [y/N] ", "choice")).strip().lower()
        if answer == ":details" and details is not None:
            if callable(details):
                details()
            else:
                show_details(details)
            continue
        if answer in ("", "n", "no", "y", "yes", ":back", ":cancel"):
            return answer
        print(style("Choose yes or no, :back or :cancel.", "warning"))


@contextmanager
def install_output(machine):
    # Keep prompts and inherited child output together, including native PTYs.
    require(sys.stdin.isatty() and (sys.stderr if machine else sys.stdout).isatty(),
            "Installation requires a visible interactive terminal. Use prepare-install for automation.")
    if not machine:
        yield
        return
    sys.stdout.flush()
    saved = os.dup(1)
    try:
        os.dup2(2, 1)
        yield
    finally:
        try:
            sys.stdout.flush()
        finally:
            os.dup2(saved, 1)
            os.close(saved)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def valid_name(name):
    path = PurePosixPath(name)
    return (name == path.as_posix() and not path.is_absolute()
            and bool(path.parts) and all(part not in ("", ".", "..") for part in path.parts)
            and "\\" not in name and "\x00" not in name)


def verify(artifact, expected, output=None, source=None, *, extract_files=None, before_extract=None):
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
            # The native slot already has a private, journaled parent. Its
            # recovery owns this directory even if extraction is interrupted.
            workspace = (nullcontext(parent / ".extract") if before_extract is not None else
                         tempfile.TemporaryDirectory(prefix=".achrix-verified-", dir=parent))
            with workspace as tmp:
                stage = Path(tmp)
                if before_extract is not None:
                    before_extract(stage.name, names)
                    stage.mkdir(mode=0o700)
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
                        if before_extract is not None:
                            stage.rmdir()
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
            headers = exc.headers or {}
            if exc.code in (403, 429) and (exc.code == 429 or headers.get("X-RateLimit-Remaining") == "0"):
                reset = headers.get("X-RateLimit-Reset", "")
                retry = "later"
                if re.fullmatch(r"[0-9]{10}", reset):
                    retry = time.strftime("after %Y-%m-%d %H:%M:%S UTC", time.gmtime(int(reset)))
                raise ValueError(f"GitHub request limit reached. Retry {retry}.") from None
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


def selection_record(record):
    """Validate a recorded identity before using any of its paths or fields."""
    require(isinstance(record, dict), "Expected a release selection record")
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


def read_receipt(path):
    """Read an operator-trusted local fetch receipt, not a signed document."""
    require(path.is_file() and not path.is_symlink(), "Expected an ordinary local release receipt")
    info = path.stat()
    require(info.st_uid == os.getuid() and not info.st_mode & 0o022,
            "Release receipt must be controlled by the current operator")
    return selection_record(json.loads(path.read_text()))


def protected_root_directory(path):
    """Root staging may have root-owned sticky ancestors, never a lower
    privilege writable parent or a symbolic path component."""
    path = path.absolute()
    require(path == path.resolve(), "Use a canonical protected root staging directory")
    for parent in (path, *path.parents):
        info = parent.lstat()
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and
                (not info.st_mode & 0o022 or (parent != path and info.st_mode & stat.S_ISVTX)),
                "Root staging must remain under protected root-owned directories")


def protected_root_artifact(path):
    """A privileged verifier must not consume a mutable lower-privilege archive."""
    path = Path(path).absolute()
    protected_root_directory(path.parent)
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o022,
            "Exact artifact must be a protected root-owned regular file")
    return path


CONNECTION_KEYS = {"cimd_https": "ACHRIX_CIMD_HTTPS", "file_https": "ACHRIX_FILE_HTTPS"}


def connection_environment(base, values):
    """Append only the two managed settings. The native parser owns URL semantics."""
    require(isinstance(values, dict) and values.keys() == CONNECTION_KEYS.keys(),
            "Expected both HTTPS policies")
    for value in values.values():
        require(isinstance(value, str) and value and value.isascii() and value.isprintable()
                and not re.search(r"[\s\\@?#*]", value) and (value in ("off", "public")
                    or all(origin.startswith("https://") and "/" not in origin[8:]
                           for origin in value.split(","))),
                "Invalid HTTPS policy response")
    return base + "".join(f"{name}={values[key]}\n" for key, name in CONNECTION_KEYS.items()).encode()


def split_connection_environment(raw):
    # First-use files are generated, not shell scripts. Never parse, expand
    # or rewrite any other environment setting.
    lines = raw.splitlines(keepends=True)
    base = b"".join(lines[:-2])
    values = {key: line.partition(b"=")[2].rstrip(b"\n").decode()
              for key, line in zip(CONNECTION_KEYS, lines[-2:])}
    require(connection_environment(base, values) == raw, "Expected the managed HTTPS settings")
    return base, values


def read_installer_state(path):
    """One protected state reader for both selection and native coordinator."""
    if not path.parent.exists() and not path.parent.is_symlink():
        return None
    directory = path.parent.lstat()
    require(stat.S_ISDIR(directory.st_mode) and directory.st_uid == 0 and not directory.st_mode & 0o077,
            "Installer state must be a protected root-owned directory")
    if not path.exists() and not path.is_symlink():
        return None
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o077,
            "Retained installer state is not a protected regular file")
    state = json.loads(path.read_text())
    require(isinstance(state, dict) and state.get("format") == "achrix-first-use-v1",
            "Unknown retained installer state")
    selection_record(state["selection"])
    return state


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


def native_build_info(binary, expected, *, runner=None):
    """Check the real native loader and compiled identity, not a guessed ABI."""
    try:
        result = (runner or subprocess.run)([str(binary), "--build-info"], text=True,
                                             capture_output=True, check=False)
    except OSError as exc:
        raise ValueError(f"Selected native executable cannot run on this host: {exc.strerror}") from None
    if result.returncode:
        # Keep loader evidence without passing through arbitrary process output.
        detail = "inspect the native loader and required libraries"
        for line in result.stderr.splitlines():
            if "GLIBC" in line and "not found" in line:
                detail = safe_text(line)
                break
        raise ValueError(f"Selected native executable failed its compatibility probe (exit {result.returncode}): {detail}")
    try:
        actual = json.loads(result.stdout)
    except (ValueError, TypeError):
        raise ValueError("Selected executable did not return native build identity") from None
    require(actual == expected, "Compiled artifact identity differs from manifest")
    return actual


class InvalidBindings(ValueError):
    pass


def native_preview(binary, expected, *, bindings=None, database_dsn=None, runtime_probe=False, runner=None):
    """Share the exact compiled compatibility/binding checks across preflight callers."""
    run = runner or subprocess.run
    result = {"build": native_build_info(binary, expected, runner=runner), "host_effects": False}
    if bindings is not None:
        require(len(bindings) in (2, 3), "Supply website and management URLs and an optional preview origin")
        completed = run([str(binary), "--validate-install-bindings", *bindings],
                        text=True, capture_output=True, check=False)
        if completed.returncode == 1:
            raise InvalidBindings("Native binding validation failed (exit 1). Review the addresses.")
        require(completed.returncode == 0, f"Native address preview stopped (exit {completed.returncode})")
        try:
            result["bindings"] = json.loads(completed.stdout)
        except (ValueError, TypeError):
            raise ValueError("Selected executable did not return a native binding preview") from None
    if database_dsn is not None:
        completed = run([str(binary), "--probe-install-runtime" if runtime_probe else "--probe-install-database"],
                        input=database_dsn, text=True, capture_output=True, check=False)
        require(completed.returncode == 0,
                "Native PostgreSQL connection or client compatibility probe failed; inspect the selected database and installed tools")
        try:
            result["database"] = json.loads(completed.stdout)
        except (ValueError, TypeError):
            raise ValueError("Selected executable did not return a native database identity") from None
    return result


def native_preflight(artifact, digest, source=None, selection=None, *, bindings=None, database_dsn=None, runtime_probe=False):
    """Exact, read-only compatibility preview under the current non-root user.

    Build and address previews need no installation state. An optional DB
    probe receives protected input on stdin and uses the existing native
    connection and capture tools without provisioning.
    """
    require(os.geteuid() != 0, "Run native compatibility preview as an unprivileged operator")
    # Preview from the selected download filesystem when writable, rather
    # than misdiagnosing a separate noexec temporary mount as an ABI failure.
    parent = artifact.parent if os.access(artifact.parent, os.W_OK) else None
    with tempfile.TemporaryDirectory(prefix="achrix-native-preflight-", dir=parent) as tmp:
        stage = Path(tmp) / "verified"
        if selection is None:
            expected = verify(artifact, digest, stage, source, extract_files={"achrix"})
        else:
            expected = verify_selection(artifact, selection, stage, extract_files={"achrix"})
        return native_preview(stage / "achrix", expected, bindings=bindings,
                              database_dsn=database_dsn, runtime_probe=runtime_probe)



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


INSTALLER_TOOLS = BOOTSTRAP_TOOLS | {"scripts/install-host.py", "scripts/installer-prerequisites.py", "scripts/installer-ingress.py"}


def same_tool(path, expected, purpose="bootstrap tool"):
    # A retained exact partial preparation can be resumed, but an unknown
    # file, link or changed component must never become executable authority.
    require(path.is_file() and not path.is_symlink(), f"Unexpected retained {purpose}: {path.name}")
    info = path.stat()
    require(info.st_uid == os.getuid() and not info.st_mode & 0o022,
            f"{purpose.capitalize()} must be operator-controlled: {path.name}")
    with path.open("rb") as actual, expected.open("rb") as source:
        require(hashlib.file_digest(actual, "sha256").digest() == hashlib.file_digest(source, "sha256").digest(),
                f"Retained {purpose} differs: {path.name}")


def materialize_verified_files(archive, selection, target, inventory, *, purpose="bootstrap tool"):
    """Publish an exact subset from an already selected and admitted artifact.

    Retain exact files on interruption/reentry. The caller owns the parent
    directory and its trust boundary; this does not accept a new release.
    """
    target = Path(target)
    directory = target.parent
    with tempfile.TemporaryDirectory(prefix=".achrix-components-", dir=directory) as tmp:
        stage = Path(tmp) / "admitted"
        verify_selection(Path(archive), selection, stage, extract_files=inventory)
        expected = {Path(name).name: stage / name for name in inventory}
        require(len(expected) == len(inventory), "Selected artifact components have conflicting names")
        target.mkdir(mode=0o700, exist_ok=True)
        require(target.is_dir() and not target.is_symlink()
                and target.stat().st_uid == os.getuid() and not target.stat().st_mode & 0o022,
                f"Select an operator-owned {purpose} directory")
        require({p.name for p in target.iterdir()} <= expected.keys(),
                f"Unexpected retained {purpose}s inventory; no files were replaced")
        # Check all retained entries before publishing any missing file.
        for name, original in expected.items():
            path = target / name
            if path.exists() or path.is_symlink():
                same_tool(path, original, purpose)
        for name, original in sorted(expected.items()):
            path = target / name
            with original.open("rb") as stream:
                os.fsync(stream.fileno())
            try:
                os.link(original, path)
            except FileExistsError:
                same_tool(path, original, purpose)
        sync_dir(target)
        sync_dir(directory)
        require({p.name for p in target.iterdir()} == expected.keys(),
                f"{purpose.capitalize()} inventory not confirmed")
        for name, original in expected.items():
            same_tool(target / name, original, purpose)
    return target


DIRECT_INGRESS_FILES = frozenset(("profiles/nginx/publication.js",
                                 "profiles/nginx/static-location.conf",
                                 "scripts/installer-ingress.py"))


def admit_ingress_profile(archive, selection, protected_directory):
    """Stage the matching adapter and reader launcher for a privileged Nginx master.

    The protected parent is chosen by the authorized installer/operator.
    Never copy from the service user's mutable runtime, adopt unknown files,
    or expose a partially admitted adapter to a live configuration. Selecting
    the returned immutable directory in a reviewed config is a separate step.
    """
    require(os.geteuid() == 0, "Direct ingress profile admission needs an authorized root operator")
    root = Path(protected_directory).absolute()
    require(re.fullmatch(DIGEST, selection.sha256), "Invalid selected artifact identity")
    archive = protected_root_artifact(archive)
    protected_root_directory(root)
    directory = root / "ingress-profiles"
    directory.mkdir(mode=0o700, exist_ok=True)
    protected_root_directory(directory)
    target = directory / selection.sha256
    # Verify the exact bytes and full file inventory of the admitted artifact.
    if target.exists() or target.is_symlink():
        protected_root_directory(target)
    profile = materialize_verified_files(archive, selection, target, DIRECT_INGRESS_FILES,
                                         purpose="ingress adapter")
    protected_root_directory(profile)
    return profile


def bootstrap(github, selection, directory, *, installer=False):
    """Admit the selected release and its exact matching operator tools.

    This is intentionally preparation, not host authority. Existing
    configure/plan/apply commands own the installation and migration.
    """
    result = fetch(github, selection, directory)
    directory = Path(result["artifact"]).parent
    inventory = INSTALLER_TOOLS if installer else BOOTSTRAP_TOOLS
    tools = directory / (("installer-tools-" if installer else "tools-") + selection.sha256)
    materialize_verified_files(Path(result["artifact"]), selection, tools, inventory)
    result = {**result, "host_helper": str(tools / "host-lifecycle.py"),
              "tools": str(tools), "host_effects": False}
    if installer:
        result["installer_helper"] = str(tools / "install-host.py")
    return result


def retained_selection(channel, tag, target, state):
    retained = selection_record(state["selection"])
    require(retained.target == target, "Retained installer target differs from this native host")
    require(channel == retained.channel and (tag is None or tag == retained.tag),
            f"Retained installation uses {retained.channel} / {retained.tag}; resume that selection or use native management")
    return retained


def installer_selection(github, channel, tag, target, state):
    if state is None:
        return resolve(github, channel, tag, target)
    retained = retained_selection(channel, tag, target, state)
    selection = resolve(github, retained.channel, retained.tag, target)
    require(selection == retained, "The retained exact release identity has changed; inspect the original installation")
    return selection


def validate_runtime_account(state, account):
    marker = "AChrix installation " + state["installation"]
    require(account.pw_uid != 0 and account.pw_dir == str(RUNTIME_HOME)
            and account.pw_gecos == marker,
            f"Existing account {RUNTIME_USER} is not owned by this installation")
    info = RUNTIME_HOME.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == account.pw_uid
            and not info.st_mode & 0o022, "Service home is not controlled by its dedicated user")
    return account


def existing_runtime_account(state):
    import pwd

    try:
        account = pwd.getpwnam(RUNTIME_USER)
    except KeyError:
        raise ValueError("The retained runtime account is missing; inspect the original installation") from None
    return validate_runtime_account(state, account)


def runtime_environment(account):
    runtime = f"/run/user/{account.pw_uid}"
    return {**host_environment(), "HOME": account.pw_dir, "USER": account.pw_name,
            "LOGNAME": account.pw_name, "XDG_RUNTIME_DIR": runtime,
            "DBUS_SESSION_BUS_ADDRESS": f"unix:path={runtime}/bus"}


def runtime_argv(account, argv):
    return ["runuser", "-u", account.pw_name, "--", *map(str, argv)]


def operator_command(account, script, *args):
    env = runtime_environment(account)
    return shlex.join(runtime_argv(account, ["env",
                     *[f"{key}={env[key]}" for key in ("HOME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")],
                     sys.executable, "-I", script, *args]))


def protected_component_hashes(directory, inventory):
    """Observe exact root-owned component bytes without trusting runtime files."""
    directory = Path(directory)
    protected_root_directory(directory)
    require({path.name for path in directory.iterdir()} == {Path(name).name for name in inventory},
            "Protected component inventory differs")
    actual = {}
    for name in inventory:
        path = protected_root_artifact(directory / Path(name).name)
        with path.open("rb") as stream:
            actual[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    return actual


def pending_ingress_refresh(state):
    record = state.get("direct_activation", {})
    return record if record.get("previous") is not None and not state.get("pending_domain") else None


def retained_profile(state, record):
    digest = record.get("profile_sha256", selection_record(state["selection"]).sha256)
    require(isinstance(digest, str) and re.fullmatch(DIGEST, digest), "Invalid protected profile identity")
    profile = INSTALLER_STATE.parent / "ingress-profiles" / digest
    actual = protected_component_hashes(profile, DIRECT_INGRESS_FILES)
    require(record.get("profile_files", actual) == actual, "Protected profile bytes changed")
    return digest, profile, actual


def observe_direct_profile(state, status):
    """Compare current artifact profile evidence with the root-owned adapter.

    Native status is produced under the runtime identity and is diagnostic
    evidence only. It never authorizes an update of a privileged file.
    """
    if pending_ingress_refresh(state) is not None:
        return {"state": "profile-refresh-pending", "profile_bytes_match": False}
    active = status.get("artifact")
    if active is None:
        return {"state": "no-active-artifact", "profile_bytes_match": False}
    expected = status.get("direct_profile_files")
    if (not isinstance(expected, dict) or set(expected) != DIRECT_INGRESS_FILES
            or not all(isinstance(value, str) and re.fullmatch(DIGEST, value) for value in expected.values())):
        return {"state": "active-profile-unverified", "profile_bytes_match": False}
    try:
        _, _, actual = retained_profile(state, state.get("direct_activation", {}))
    except (OSError, ValueError, KeyError, TypeError):
        return {"state": "protected-profile-unverified", "profile_bytes_match": False}
    matching = actual == expected
    return {"state": "profile-bytes-match" if matching else "profile-refresh-needed",
            "profile_bytes_match": matching}


def management_observation(raw):
    """Admit the small guest-endpoint observation, never a login claim."""
    result = json.loads(raw)
    state = result.get("state")
    require(state in ("guest-management-verified", "unexpected-http-status",
                      "unexpected-management-page", "page-preview-incomplete",
                      "tls-unverified", "unreachable")
            and result.get("administrator_login_verified") is False,
            "Invalid guest management observation")
    status = result.get("http_status")
    require(status is None or (type(status) is int and 100 <= status <= 599),
            "Invalid HTTP status observation")
    require(state != "guest-management-verified" or status == 200,
            "Guest management verification requires HTTP 200")
    return {"state": state, "http_status": status,
            "tls_verified": result.get("tls_verified") is True,
            "administrator_login_verified": False}


def show_endpoint(label, observation):
    state = observation["state"]
    message = {"guest-management-verified": "Guest endpoint reachable",
               "public-route-observed": "Route observed"}.get(state, state.replace("-", " "))
    status = observation.get("http_status")
    print(f"{label}: {message}" + (f" (HTTP {status})" if status else ""))
    print(f"{label} HTTPS: " + ("Certificate verified" if observation["tls_verified"] else "Not verified"))


def unobserved_management(state="not-observed"):
    return {"state": state, "http_status": None, "tls_verified": False,
            "administrator_login_verified": False}


def probe_runtime_management(account, helper, url):
    argv = [sys.executable, "-I", helper.with_name("installer-ingress.py"),
            "probe-management", url]
    try:
        result = subprocess.run(runtime_argv(account, argv),
                                env=runtime_environment(account), check=False,
                                capture_output=True)
        require(result.returncode == 0, "Guest management probe failed")
        return management_observation(result.stdout)
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return unobserved_management("probe-unavailable")


def runtime_action(account, helper, action, capture=False):
    argv = [sys.executable, "-I", helper, "--root", RUNTIME_HOME / "runtime", action]
    result = subprocess.run(runtime_argv(account, argv),
                            env=runtime_environment(account), check=False,
                            capture_output=capture)
    require(result.returncode == 0,
            f"Native installation {action} failed (exit {result.returncode}); inspect the retained runtime")
    return json.loads(result.stdout) if capture else None


def validate_runtime_status(status, installation):
    require(isinstance(status, dict) and status.get("installation") == installation,
            "Native installation does not match retained first-use ownership")
    require(isinstance(status.get("service_state"), str) and
            re.fullmatch(r"[a-z][a-z-]*", status["service_state"]), "Invalid native service state")
    artifact = status.get("artifact")
    require(artifact is None or isinstance(artifact, str) and re.fullmatch(DIGEST, artifact),
            "Native service returned an invalid active artifact identity")
    for key in ("pending_transition", "last_transition"):
        transition = status.get(key)
        if transition is not None:
            require(isinstance(transition, dict) and all(
                isinstance(transition.get(field), str) and re.fullmatch(r"[a-z][a-z_-]*", transition[field])
                for field in ("kind", "phase")), "Invalid native transition status")


def observe_runtime(state):
    require(state.get("native_prepared") is True, "First-use installation is not prepared")
    account = existing_runtime_account(state)
    digest = selection_record(state["selection"]).sha256
    retained_helper = RUNTIME_HOME / "downloads" / ("tools-" + digest) / "host-lifecycle.py"
    helper = retained_helper
    status = runtime_action(account, helper, "status", capture=True)
    validate_runtime_status(status, state["installation"])
    active = status.get("artifact")
    if active is not None:
        helper = RUNTIME_HOME / "runtime" / "releases" / active / "tree" / "scripts" / "host-lifecycle.py"
        current = runtime_action(account, helper, "status", capture=True)
        validate_runtime_status(current, state["installation"])
        require(current.get("artifact") == active,
                "Native installation changed while selecting its operations helper; reopen the installer")
        status = current
    return account, helper, retained_helper, status


def settled_active(status):
    last = status.get("last_transition") or {}
    return (status.get("operation_lock") == "idle" and not status.get("pending_transition")
            and not (last.get("kind") == "apply" and last.get("phase") == "activation_pending"))


def active_official_selection(github, state, status, channel, tag):
    """A runtime locator selects what to independently authenticate, never what to trust."""
    active = status.get("artifact")
    require(isinstance(active, str) and re.fullmatch(DIGEST, active)
            and settled_active(status),
            "Observe a settled exact active artifact before reviewing ingress")
    initial = selection_record(state["selection"])
    hint = status.get("active_release")
    if hint is None and initial.sha256 == active:
        hint = initial.record()
    if hint is not None:
        retained = selection_record(hint)
        require(retained.sha256 == active and retained.target == host_target(),
                "Native release locator differs from the exact active artifact")
        selection = resolve(github, retained.channel, retained.tag, retained.target)
        require(selection == retained, "Official active release identity changed")
    else:
        require(tag is not None,
                "No official locator for this active artifact; reopen with its exact published --channel and --tag")
        selection = resolve(github, channel, tag, host_target())
    require(selection.sha256 == active, "Selected official release differs from the exact active artifact")
    verify_build(status["build"], selection)
    return selection


def refresh_tools_path(selection):
    return INSTALLER_STATE.parent / ("installer-tools-" + selection.sha256)


def resume_ingress_refresh(state):
    record = pending_ingress_refresh(state)
    require(record is not None, "No retained ingress refresh to resume")
    selection = selection_record(record["refresh_selection"])
    tools = refresh_tools_path(selection)
    require(protected_component_hashes(tools, INSTALLER_TOOLS) == record["refresh_tools"],
            "Retained verified ingress refresh tools changed; inspect before recovery")
    result = subprocess.run([sys.executable, "-I", tools / "install-host.py", "--resume-ingress"],
                            check=False, env=host_environment())
    require(result.returncode == 0, "Retained ingress refresh did not complete; inspect its exact state")


def management_confirm(prompt, *, details=None):
    answer = confirmation_answer(prompt, details=details)
    if answer == ":cancel":
        raise EOFError
    return answer in ("y", "yes")


def existing_management(state, github=None, channel=None, tag=None):
    """Open the native menu offline; offer a separate reviewed host effect when needed.

    Runtime code runs only as its dedicated account. Optional host review
    selects official exact bytes independently, never a runtime-owned helper.
    """
    # A retained root operation can restore its reviewed predecessor even
    # if the ordinary native runtime cannot currently be observed.
    heading("AChrix / Management")
    recovering = pending_ingress_refresh(state) is not None
    if recovering and github is not None:
        print("A reviewed ingress refresh is retained; recover its exact state before reviewing another.")
        try:
            if management_confirm("Resume retained ingress refresh?"):
                resume_ingress_refresh(state)
        except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
            print(f"Ingress refresh not confirmed: {diagnostic(exc)}")
        state = read_installer_state(INSTALLER_STATE)
    account, helper, retained_helper, status = observe_runtime(state)
    show_status(status)
    if state.get("public_url"):
        print("Website: " + safe_text(state["public_url"]))
    direct = observe_direct_profile(state, status) if state.get("ingress") == "direct" else None
    downloaded = False
    if direct is not None:
        print("Protected direct ingress adapter: " + direct["state"])
        try:
            if direct["state"] == "profile-refresh-needed" and not recovering:
                print("Native update does not replace privileged files. The exact active official release can be reviewed separately.")
                if github is not None and management_confirm("Review the protected ingress refresh?"):
                    selection = active_official_selection(github, state, status, channel, tag)
                    run_verified_coordinator(github, selection, "--refresh-ingress")
                    downloaded = True
        except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
            print(f"Ingress refresh not confirmed: {diagnostic(exc)}")
        # Reobserve after an attempted host review, including a failed or
        # interrupted refresh. A different active build is not a success claim.
        if github is not None and not recovering and direct["state"] == "profile-refresh-needed":
            state = read_installer_state(INSTALLER_STATE)
            account, helper, retained_helper, status = observe_runtime(state)
            direct = observe_direct_profile(state, status)
            print("Current protected ingress adapter: " + direct["state"])
    # Native preparation and endpoint reachability are independent. Every
    # reopen can reobserve the configured address without release downloads
    # or repeated setup, including after an external proxy was corrected.
    management = unobserved_management()
    if status.get("running_exact_artifact") and status.get("owned_loopback_listener") and state.get("management_url"):
        management = probe_runtime_management(account, helper, state["management_url"])
    if state.get("management_url"):
        print(style("Management address: " + safe_text(state["management_url"]), "heading"))
        show_endpoint("Management", management)
        print("Administrator sign-in and public content require separate verification.")
    print("First-use provisioning is not repeated. Manage updates, recovery and retained-data reinstall in the native operations menu.")
    details = {"status": status, "offline management command":
               operator_command(account, helper, "--root", RUNTIME_HOME / "runtime", "menu")}
    if helper != retained_helper:
        details["retained recovery command"] = operator_command(
            account, retained_helper, "--root", RUNTIME_HOME / "runtime", "menu")
    opened = False
    try:
        if management_confirm("Open native installation operations?", details=details):
            runtime_action(account, helper, "menu")
            opened = True
    except (EOFError, KeyboardInterrupt):
        print("\nCancelled; the existing installation is retained.")
    return {"state": "existing-installation", "installation": state["installation"],
            "service_state": status["service_state"], "menu_opened": opened,
            "management_endpoint": management, "release_downloaded": downloaded, **({"direct_profile": direct} if direct is not None else {})}


def first_use_complete(state):
    """Whether provisioning can be skipped, not proof of current ingress or sign-in."""
    return (state is not None and state.get("native_prepared") is True and
            (state.get("ingress") != "direct" or state.get("direct_ingress_verified") is True))


def run_verified_coordinator(github, selection, *options):
    # Use the host's protected sticky temporary directory, not an inherited
    # caller-controlled TMPDIR, for this explicit root-operated entrypoint.
    temporary_root = Path("/tmp")
    info = temporary_root.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and
            (not info.st_mode & 0o022 or info.st_mode & stat.S_ISVTX),
            "The host temporary directory is not protected for installer staging")
    with tempfile.TemporaryDirectory(prefix="achrix-official-install-", dir=temporary_root) as temporary:
        protected_root_directory(Path(temporary))
        result = bootstrap(github, selection, Path(temporary), installer=True)
        completed = subprocess.run([sys.executable, "-I", result["installer_helper"],
                                    "--receipt", result["receipt"], "--timeout", str(github.timeout),
                                    *options], check=False,
                                   env=host_environment())
        require(completed.returncode == 0,
                f"Native host installer stopped (exit {completed.returncode}); inspect the reported stage and resume the exact selection")


def operator_directory(state):
    name = state["operator"]["directory"]
    require(re.fullmatch(r"operator-[a-f0-9]{32}", name), "Unknown retained operator directory")
    directory = INSTALLER_STATE.parent / name
    protected_root_directory(directory)
    require(not directory.stat().st_mode & 0o077, "Retained operator directory must be private")
    return directory


def mount_id(fd):
    # st_dev alone misses bind mounts. Check the opened object, never a
    # pathname previously examined by resolve(), ismount() or os.walk().
    for line in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines():
        if line.startswith("mnt_id:"):
            return int(line.split()[1])
    raise ValueError("Cannot verify mount boundaries")


def purge_file_identity(path):
    require(path.is_absolute() and ".." not in path.parts and
            ((path.is_relative_to(INSTALLER_STATE.parent) and path.name not in (".lock", "installation.json"))
             or path == OPERATOR), "Unexpected protected uninstall path")
    protected_root_artifact(path)
    anchor = INSTALLER_STATE.parent if path.is_relative_to(INSTALLER_STATE.parent) else path.parent
    parent = os.open(anchor, os.O_PATH | os.O_NOFOLLOW | os.O_DIRECTORY)
    try:
        with path.open("rb") as stream:
            meta = os.fstat(stream.fileno())
            require(mount_id(stream.fileno()) == mount_id(parent), "Unexpected mount in protected inventory")
            return [meta.st_dev, meta.st_ino, hashlib.file_digest(stream, "sha256").hexdigest()]
    finally:
        os.close(parent)


def native_scratch_names(lock):
    """Two reserved names in the private runtime, bound to its durable lifecycle lock."""
    suffix = f"{lock.st_dev:x}-{lock.st_ino:x}"
    return ".achrix-write-" + suffix, ".achrix-link-" + suffix


def reconcile_json_stage(path):
    # Under the installer lock the committed file is authoritative. Never
    # promote a proposal, even if the interrupted write looks complete.
    stage = path.with_name(f".{path.name}.achrix-pending")
    if os.path.lexists(stage):
        info = stage.lstat()
        require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
                and stat.S_IMODE(info.st_mode) == 0o600 and info.st_nlink == 1,
                "Unsafe protected installer staging file")
        stage.unlink()
        sync_dir(path.parent)
    return stage


def check_legacy_stages(directory):
    require(not any(directory.glob(".pending-*")),
            "Unidentified pending installer files. Inspect them before uninstall.")


def retire_purge_files(files):
    # The protected receipt outlives every unlink. Reentry accepts absence
    # only in this final phase, never a changed or newly occupied path.
    remaining = [Path(p) for p in files if os.path.lexists(p)]
    for path in remaining:
        require(purge_file_identity(path) == files[str(path)], "Protected recovery inventory changed")
    launcher = OPERATOR

    def retire(path):
        require(purge_file_identity(path) == files[str(path)], "Protected recovery file changed")
        path.unlink()
        sync_dir(path.parent)
        require(not os.path.lexists(path), "Recovery file removal was not verified")

    for path in sorted(remaining, key=lambda p: (p.name == "install-host.py", p.suffix == ".py")):
        if path != launcher:
            retire(path)
    directories = {Path(p).parent for p in files if Path(p).parent.is_relative_to(INSTALLER_STATE.parent)}
    for directory in sorted(directories - {INSTALLER_STATE.parent}, key=lambda p: -len(p.parts)):
        if directory.exists():
            protected_root_directory(directory)
            if not any(directory.iterdir()):
                directory.rmdir()
                sync_dir(directory.parent)
    if launcher in remaining:
        retire(launcher)



def finish_uninstall(files):
    check_legacy_stages(INSTALLER_STATE.parent)
    reconcile_json_stage(INSTALLER_STATE)
    retire_purge_files(files)
    INSTALLER_STATE.unlink()
    sync_dir(INSTALLER_STATE.parent)
    require(not os.path.lexists(INSTALLER_STATE), "Installer state removal was not verified")
    print("Full uninstall verified.")


def uninstall_confirm(details):
    while True:
        answer = input(style("Type UNINSTALL to confirm, :details to inspect targets or Enter to cancel: ", "choice"))
        if answer == ":details":
            show_details(details)
        elif answer == "UNINSTALL":
            return True
        elif answer.strip().lower() in ("", "back", "cancel", ":cancel", ":back", "q", "no", "n"):
            return False
        else:
            print("Confirmation does not match. Your review is retained.")


def resume_retirement(state):
    # At this checkpoint some of the verified tools may already be gone.
    # Both the original and installed launchers can finish without importing them.
    require(sys.stdin.isatty() and sys.stdout.isatty(), "Full uninstall requires an interactive terminal")
    with os.fdopen(os.open(INSTALLER_STATE.parent / ".lock", os.O_RDWR | os.O_NOFOLLOW), "rb+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        require(read_installer_state(INSTALLER_STATE) == state, "Uninstall state changed. Reopen the installer.")
        files = state["purge"]["files"]
        remaining = [p for p in [*files, str(INSTALLER_STATE)] if os.path.lexists(p)]
        print(f"Finish full uninstall. Permanently remove {len(remaining)} remaining recovery files and state.")
        if uninstall_confirm({"installation": state["installation"], "remove": remaining}):
            finish_uninstall(files)
        else:
            print("Cancelled. No further resources removed.")


def launcher_bytes(directory):
    # Use the exact standalone verifier admitted from this archive. A distinct
    # installation marker prevents adopting an identical release's command.
    script = (directory / "tools/release-source.py").read_bytes()
    return (f"#!/usr/bin/python3 -I\n# AChrix {directory.name}\n".encode() +
            script.partition(b"\n")[2])


def publish_launcher(directory, *, recovery=False):
    path = OPERATOR
    protected_root_directory(path.parent)
    parent = path.parent
    if recovery:
        parent = path.parent / (".recover-launcher-" + directory.name)
        parent.mkdir(mode=0o700)
        sync_dir(path.parent)
    with tempfile.NamedTemporaryFile(dir=parent, prefix=f".{directory.name}-", delete=False) as out:
        temp = Path(out.name)
        try:
            out.write(launcher_bytes(directory))
            out.flush()
            os.fchmod(out.fileno(), 0o755)
            os.fsync(out.fileno())
            if recovery:
                sync_dir(parent)
            os.link(temp, path)  # Atomic no-replace, including dangling links.
        finally:
            temp.unlink(missing_ok=True)
            if recovery:
                parent.rmdir()
    sync_dir(path.parent)


def recovery_stages(directory, expected):
    """Identify only admitted recovery files, including interrupted no-replace links."""
    stage = directory.with_name(".recover-" + directory.name)
    candidates = {}
    folders = []
    if os.path.lexists(stage):
        protected_root_directory(stage)
        require(not stage.stat().st_mode & 0o077, "Recovery stage is not private")
        folders.append(stage)
        if os.path.lexists(stage / "tools"):
            protected_root_directory(stage / "tools")
            folders.append(stage / "tools")
        for folder in folders:
            for item in folder.iterdir():
                if item in folders:
                    continue
                target = directory / item.relative_to(stage)
                require(target in expected, "Unexpected operator recovery file")
                info = protected_root_artifact(item).stat()
                with item.open("rb") as stream:
                    require(hashlib.file_digest(stream, "sha256").hexdigest() == expected[target]
                            and info.st_nlink == (2 if os.path.lexists(target) and item.samefile(target) else 1),
                            "Unrecognized recovery staging identity")
                candidates[target] = item
    # Only this private namespace is reserved for interrupted launcher
    # publication. Never adopt operator-created siblings of the launcher.
    launcher = OPERATOR.parent / (".recover-launcher-" + directory.name)
    if os.path.lexists(launcher):
        protected_root_directory(launcher)
        files = list(launcher.iterdir())
        require(not launcher.stat().st_mode & 0o077 and len(files) <= 1,
                "Unexpected launcher recovery inventory")
        folders.append(launcher)
        for item in files:
            info = protected_root_artifact(item).stat()
            with item.open("rb") as stream:
                require(item.name.startswith(f".{directory.name}-")
                        and stat.S_IMODE(info.st_mode) == 0o755
                        and hashlib.file_digest(stream, "sha256").hexdigest() == expected[OPERATOR]
                        and info.st_nlink == (2 if os.path.lexists(OPERATOR) and item.samefile(OPERATOR) else 1),
                        "Unrecognized launcher recovery staging identity")
            candidates[OPERATOR] = item
    return stage, candidates, folders


def discard_recovery_stages(candidates, folders):
    for item in candidates.values():
        item.unlink()
        sync_dir(item.parent)
    for folder in reversed(folders):
        folder.rmdir()
        sync_dir(folder.parent)


def recover_operator(github, channel, tag, target):
    """Repair only missing files under the retained installation lock."""
    require(os.geteuid() == 0, "Operator recovery requires an authorized root operator")
    native = host_target()
    require(target is None or target == native, "Installer target differs from this native host")
    protected_root_directory(INSTALLER_STATE.parent)
    with os.fdopen(os.open(INSTALLER_STATE.parent / ".lock", os.O_RDWR | os.O_NOFOLLOW), "rb+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        state = read_installer_state(INSTALLER_STATE)
        require(state and "operator" in state and "purge" not in state,
                "Recovery requires a retained operator outside full uninstall")
        selection = retained_selection(channel, tag, native, state)
        record = state["operator"]
        require(re.fullmatch(r"operator-[a-f0-9]{32}", record["directory"]), "Unknown retained operator directory")
        directory = INSTALLER_STATE.parent / record["directory"]
        if os.path.lexists(directory):
            operator_directory(state)
        tools = directory / "tools"
        archive = directory / selection.name
        receipt = directory / (selection.name + ".release.json")
        require((not directory.exists() or set(directory.iterdir()) <= {archive, receipt, tools}) and
                set(record["tools"]) == INSTALLER_TOOLS, "Unexpected retained operator inventory")
        if os.path.lexists(tools):
            protected_root_directory(tools)
            require({p.name for p in tools.iterdir()} <= {Path(n).name for n in INSTALLER_TOOLS},
                    "Unexpected retained operator tools")
        protected_root_directory(OPERATOR.parent)
        expected = {archive: selection.sha256, receipt: record["receipt"], OPERATOR: record["launcher"]}
        expected.update({tools / Path(n).name: digest for n, digest in record["tools"].items()})
        admitted, candidates, folders = recovery_stages(directory, expected)
        missing = []
        for path, digest in expected.items():
            if not os.path.lexists(path):
                missing.append(path)
                continue
            info = protected_root_artifact(path).stat()
            with path.open("rb") as stream:
                alias = candidates.get(path)
                links = 2 if alias and alias.samefile(path) else 1
                require(info.st_nlink == links and (path != OPERATOR or stat.S_IMODE(info.st_mode) == 0o755)
                        and hashlib.file_digest(stream, "sha256").hexdigest() == digest,
                        f"Retained operator file changed: {path.name}")
        require(missing or candidates or folders, "No missing operator files to recover")
        discard_recovery_stages(candidates, folders)
        if not missing:
            print("Verified interrupted operator recovery. Reopen the installer to continue.")
            return {"state": "operator-recovered", "installation": state["installation"]}

        # Admit the entire replacement set before linking even one missing file.
        installer_selection(github, channel, tag, native, state)
        with tempfile.TemporaryDirectory(dir=INSTALLER_STATE.parent) as tmp:
            stage = Path(tmp) / directory.name
            result = bootstrap(github, selection, stage, installer=True)
            Path(result["tools"]).rename(stage / "tools")
            require(protected_component_hashes(stage / "tools", INSTALLER_TOOLS) == record["tools"]
                    and hashlib.sha256(Path(result["receipt"]).read_bytes()).hexdigest() == record["receipt"]
                    and hashlib.sha256(launcher_bytes(stage)).hexdigest() == record["launcher"],
                    "Official files differ from retained operator identity")
            directory.mkdir(mode=0o700, exist_ok=True)
            sync_dir(directory.parent)
            tools.mkdir(mode=0o700, exist_ok=True)
            # Publish a known stage only after verifying its complete inventory.
            stage.rename(admitted)
            sync_dir(admitted.parent)
            for path in missing:
                if path == OPERATOR:
                    continue
                candidate = admitted / path.relative_to(directory)
                os.link(candidate, path)
                candidate.unlink()
            sync_dir(tools)
            sync_dir(directory)
            if OPERATOR in missing:
                publish_launcher(directory, recovery=True)
            _, candidates, folders = recovery_stages(directory, expected)
            discard_recovery_stages(candidates, folders)
        print("Recovered missing operator files. Reopen the installer to continue.")
        return {"state": "operator-recovered", "installation": state["installation"]}


def run_operator(state, *, purge=False, domain=None, timeout=DEFAULT_NETWORK_TIMEOUT, channel=None, tag=None):
    """Check all privileged imports before starting the retained coordinator."""
    require(os.geteuid() == 0, "AChrix management requires an authorized root operator")
    require(state and "operator" in state, "No retained AChrix operator installation")
    selection = selection_record(state["selection"])
    require(selection.target == host_target(), "Retained installation target differs from this host")
    if "purge" in state:
        require(domain is None, "Full uninstall pending. Reopen achrix --purge.")
        if state["purge"]["phase"] == "recovery":
            return resume_retirement(state)
        purge = True
    tools = operator_directory(state) / "tools"
    require(protected_component_hashes(tools, INSTALLER_TOOLS) == state["operator"]["tools"],
            "Retained installer tools changed; inspect the protected installation")
    options = ["--purge" if purge else "--operator", "--timeout", str(timeout)]
    if domain is not None:
        require(not purge, "Choose one host task")
        options = ["--add-site=" + domain]
    # Only an explicitly reviewed ingress refresh may need an active release
    # locator. This never selects the coordinator or changes first-use identity.
    if tag is not None and not purge:
        options.extend([f"--refresh-channel={channel}", f"--refresh-tag={tag}"])
    result = subprocess.run([sys.executable, "-I", "-B", tools / "install-host.py", *options],
                            check=False, env=host_environment())
    require(result.returncode == 0, "Retained AChrix operation stopped; inspect the reported stage")


def installed_main():
    parser = argparse.ArgumentParser(description="Manage the retained AChrix installation", allow_abbrev=False)
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--purge", action="store_true", help="review full uninstall for confirmation")
    actions.add_argument("--add-site", metavar="DOMAIN", help="review a new managed HTTPS domain")
    args = parser.parse_args()
    try:
        require(os.geteuid() == 0, "AChrix management requires an authorized root operator")
        protected_root_directory(INSTALLER_STATE.parent)
        state = read_installer_state(INSTALLER_STATE)
        require(state and "operator" in state, "No retained AChrix operator installation")
        path = protected_root_artifact(OPERATOR)
        with path.open("rb") as stream:
            require(hashlib.file_digest(stream, "sha256").hexdigest() == state["operator"]["launcher"],
                    "Installed command differs from retained installation")
        run_operator(state, purge=args.purge, domain=args.add_site)
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise SystemExit(f"AChrix: {diagnostic(exc)}") from None


def launch_install(github, channel, tag, target=None):
    """Explicit operator launch, not implicit elevation or a generic shell bridge.

    An already prepared installation uses its retained native operations offline.
    Otherwise the privileged coordinator is obtained exclusively from the exact admitted
    official release. A fresh private directory prevents executing helpers or
    reading archives from a lower-privilege user's mutable download path.
    The coordinator still owns its reviewed host effects and non-root runtime.
    """
    require(os.geteuid() == 0, "Host installation needs an authorized root operator; prepare-install is available without elevation")
    native_target = host_target()
    require(target is None or target == native_target, "Installer target differs from this native host")
    state = read_installer_state(INSTALLER_STATE)
    if state is not None and "operator" in state:
        # Neither channel defaults nor a newer tag may replace retained authority.
        run_operator(state, timeout=github.timeout, channel=channel, tag=tag)
        return {"state": "operator-exited", "installation": state["installation"]}
    if first_use_complete(state):
        # Channel/tag selects new or unfinished first-use provisioning.
        # Existing management must work offline even when the operator
        # invokes another channel's current documented install command.
        require(selection_record(state["selection"]).target == native_target,
                "Retained installation target differs from this native host")
        return existing_management(state, github, channel, tag)
    selection = installer_selection(github, channel, tag, native_target, state)
    run_verified_coordinator(github, selection)
    retained = read_installer_state(INSTALLER_STATE)
    observed = "no-retained-preparation"
    if retained is not None:
        require(retained["selection"] == selection.record(),
                "Observed retained preparation differs from the reviewed release; inspect native state")
        if retained.get("native_prepared") is True and retained.get("ingress") == "direct":
            observed = "direct-ingress-observed" if first_use_complete(retained) else "direct-ingress-pending"
        else:
            observed = "native-prepared" if retained.get("native_prepared") is True else "preparation-incomplete"
    endpoint = unobserved_management()
    try:
        last_endpoint = (retained or {}).get("last_management_observation")
        if last_endpoint is not None:
            endpoint = (unobserved_management("probe-unavailable")
                        if last_endpoint.get("state") == "probe-unavailable"
                        else management_observation(json.dumps(last_endpoint)))
    except (ValueError, TypeError, KeyError, AttributeError):
        endpoint = unobserved_management("probe-unavailable")
    return {"selection": selection.record(), "coordinator_exit": 0, "state": observed,
            "last_management_observation": endpoint,
            "note": "Observed retained first-use state and last guest endpoint check; not proof of live service, login or public ingress."}


def main():
    os.umask(0o077)
    if Path(__file__).resolve() == OPERATOR:
        return installed_main()
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="operation", required=True)
    for operation in ("resolve", "fetch", "bootstrap", "prepare-install", "install"):
        cmd = sub.add_parser(operation)
        cmd.add_argument("--channel", choices=("stable", "development"), required=True)
        cmd.add_argument("--tag", help="exact published release tag; defaults to latest selected channel")
        cmd.add_argument("--target", help="exact download target; defaults to observed GNU/Linux host")
        cmd.add_argument("--timeout", type=float, default=DEFAULT_NETWORK_TIMEOUT, help="network inactivity timeout in seconds")
        if operation == "install":
            cmd.add_argument("--recover-operator", action="store_true",
                             help="re-fetch the recorded exact release to restore missing operator files only")
            cmd.add_argument("--json", action="store_true", help="write the result to stdout and interactive output to stderr")
        if operation in ("fetch", "bootstrap", "prepare-install"):
            cmd.add_argument("--output-dir", type=Path, required=True)
        if operation == "prepare-install":
            cmd.add_argument("--check-native", action="store_true", help="run the exact native compatibility preview as the current non-root user")
            cmd.add_argument("--bindings", nargs="+", metavar="URL", help="validate website, management and optional preview using the selected native artifact")
    args = parser.parse_args()
    try:
        require(0 < args.timeout < float("inf"), "Choose a positive finite network timeout")
        if args.operation == "prepare-install" and args.bindings:
            require(args.check_native, "Use --check-native with --bindings")
        if args.operation == "prepare-install" and args.check_native:
            require(os.geteuid() != 0, "Run native compatibility preview as an unprivileged operator")
        github = GitHub(args.timeout)
        if args.operation == "install":
            with install_output(args.json):
                operation = recover_operator if args.recover_operator else launch_install
                result = operation(github, args.channel, args.tag, args.target)
            if args.json:
                print(json.dumps(result, sort_keys=True, indent=2))
            return
        selection = resolve(github, args.channel, args.tag, args.target or host_target())
        if args.operation == "resolve":
            result = selection.record()
        elif args.operation == "fetch":
            result = fetch(github, selection, args.output_dir)
        else:
            result = bootstrap(github, selection, args.output_dir,
                               installer=args.operation == "prepare-install")
            if args.operation == "prepare-install" and args.check_native:
                result["native_preflight"] = native_preflight(Path(result["artifact"]),
                    selection.sha256, selection=selection, bindings=args.bindings)
        print(json.dumps(result, sort_keys=True, indent=2))
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
        raise SystemExit(f"[FAILED] AChrix release source: {diagnostic(exc)}") from None
    except (EOFError, KeyboardInterrupt):
        raise SystemExit("Cancelled. Inspect retained state before retrying.") from None


if __name__ == "__main__":
    main()
