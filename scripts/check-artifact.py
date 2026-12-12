#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Check/extract an exact locally built qualification artifact into a fresh directory.

This build/test helper is not a network installer or release-authentication mechanism.
The expected SHA-256 must come from the intended build record or another trusted source.
"""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import shutil
import tarfile
import tempfile
import os


def valid_name(name):
    path = PurePosixPath(name)
    return (name == path.as_posix() and not path.is_absolute()
            and bool(path.parts) and all(part not in ("", ".", "..") for part in path.parts)
            and "\\" not in name and "\x00" not in name)


def verify(artifact, expected, output=None, source=None):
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
                            if output is not None:
                                (stage / name).write_bytes(stream.read())
                            continue
                        record = files[name]
                        if member.size != record["bytes"]:
                            raise ValueError(f"Artifact file size differs: {name}")
                        hasher = hashlib.sha256()
                        target = stage / name
                        if output is not None:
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifact", type=Path)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--source")
    parser.add_argument("--extract-to", type=Path)
    args = parser.parse_args()
    try:
        result = verify(args.artifact, args.sha256, args.extract_to, args.source)
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
        raise SystemExit(f"Artifact verification failed: {exc}") from None
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
