#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Build one exact-source native AChrix artifact; never publish or install it."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parent.parent


def run(*args, env=None, capture=False):
    return subprocess.run(
        args, cwd=ROOT, env=env, check=True, text=True,
        stdout=subprocess.PIPE if capture else None,
    ).stdout


def clean_source():
    if run("git", "status", "--porcelain", "--untracked-files=normal", capture=True).strip():
        raise SystemExit("Build artifacts from a clean committed source checkout")
    return run("git", "rev-parse", "HEAD", capture=True).strip()


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def json_bytes(value):
    return (json.dumps(value, sort_keys=True, indent=2) + "\n").encode()


def native_build(profile, env):
    # Cargo reports the actual executable, including configured target paths.
    # Do not guess a path or accept a stale executable from another checkout.
    args = ["cargo", "build", "--locked", "--bin", "achrix", "--message-format=json-render-diagnostics"]
    if profile == "release":
        args.append("--release")
    binaries = set()
    with subprocess.Popen(args, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE) as process:
        for line in process.stdout:
            message = json.loads(line)
            if (message.get("reason") == "compiler-artifact"
                    and message["target"]["name"] == "achrix"
                    and "bin" in message["target"]["kind"]
                    and message.get("executable")):
                binaries.add(Path(message["executable"]))
        if process.wait():
            raise SystemExit("Locked native build failed")
    if len(binaries) != 1:
        raise SystemExit("Cannot determine the exact built AChrix executable")
    return binaries.pop()


def collect_files(binary, notices):
    files = {"achrix": binary,
             "scripts/host-lifecycle.py": ROOT / "scripts/host-lifecycle.py",
             "scripts/check-artifact.py": ROOT / "scripts/check-artifact.py",
             "scripts/release-source.py": ROOT / "scripts/release-source.py",
             "scripts/install-host.py": ROOT / "scripts/install-host.py",
             "scripts/installer-prerequisites.py": ROOT / "scripts/installer-prerequisites.py",
             "scripts/installer-ingress.py": ROOT / "scripts/installer-ingress.py"}
    for name in ("LICENSE", "THIRD_PARTY_NOTICES.md", "TRADEMARKS.md"):
        files[name] = ROOT / name
    for name in ("inventory.json", "NOTICES.txt"):
        files[f"notices/{name}"] = notices / name
    for directory in ("public/build", "resources/views", "resources/lang", "profiles/nginx"):
        base = ROOT / directory
        if not base.is_dir() or base.is_symlink():
            raise SystemExit(f"Missing artifact input: {directory}")
        for path in sorted(base.rglob("*")):
            if path.is_symlink():
                raise SystemExit(f"Unexpected symbolic link in artifact inputs: {path.relative_to(ROOT)}")
            if path.is_file():
                files[path.relative_to(ROOT).as_posix()] = path
            elif not path.is_dir():
                raise SystemExit(f"Unexpected artifact input type: {path.relative_to(ROOT)}")
    for name in ("public/build/.vite/manifest.json", "public/build/.vite/licenses.json",
                 "resources/views/app.html", "resources/lang/en.ftl", "profiles/nginx/publication.js"):
        if name not in files:
            raise SystemExit(f"Missing required artifact file: {name}")
    for name, path in files.items():
        if path.is_symlink() or not path.is_file():
            raise SystemExit(f"Invalid artifact input: {name}")
    return files


def assemble(path, files, manifest):
    def add(archive, name, size, stream, mode):
        info = tarfile.TarInfo(name)
        info.size = size
        info.mode = mode
        # Neutral metadata; this is not a claim of reproducible compilation.
        info.mtime = 0
        archive.addfile(info, stream)

    with path.open("wb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w", format=tarfile.PAX_FORMAT) as archive:
            data = json_bytes(manifest)
            add(archive, "artifact.json", len(data), io.BytesIO(data), 0o644)
            for name, source in sorted(files.items()):
                with source.open("rb") as stream:
                    add(archive, name, source.stat().st_size, stream, 0o755 if name == "achrix" else 0o644)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=("release", "debug"), default="release",
                        help="debug is a development qualification artifact, not a stable release")
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    # Check source before the build. Build/test outputs are ignored by Git.
    source = clean_source()
    output = args.output_dir.resolve()
    # Do not add generated artifacts to the canonical checkout.
    if output.is_relative_to(ROOT) and subprocess.run(
        ["git", "check-ignore", "--quiet", "--", str(output.relative_to(ROOT)) + "/"],
        cwd=ROOT,
    ).returncode:
        raise SystemExit("Use an ignored build output directory or a directory outside the source checkout")
    env = os.environ.copy()
    if env.get("ACHRIX_BUILD_SOURCE", source) != source:
        raise SystemExit("Requested source differs from checked-out commit")
    env["ACHRIX_BUILD_SOURCE"] = source
    run("npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund", env=env)
    run("npm", "run", "check", env=env)
    run("npm", "run", "build", env=env)
    binary = native_build(args.profile, env)
    # This is a locally built native artifact, not execution of downloaded code.
    build = json.loads(run(str(binary), "--build-info", env=env, capture=True))
    host = next(line.split(": ", 1)[1] for line in run("rustc", "-vV", capture=True).splitlines()
                if line.startswith("host: "))
    if (build.get("product"), build.get("source_commit"), build.get("profile"), build.get("target")) != (
            "achrix", source, args.profile, host):
        raise SystemExit("Built executable identity does not match the selected native source/profile")
    run("python3", "scripts/collect-third-party-notices.py", "--target", host, env=env)
    # The existing collector has one canonical output location.
    files = collect_files(binary, ROOT / "target" / f"third-party-notices-{host}")
    if clean_source() != source:
        raise SystemExit("Source changed during artifact build")
    manifest = {
        "format": "achrix-install-artifact-v1",
        "build": build,
        "source_url": f"https://github.com/AChWorks/achrix/tree/{source}",
        "locks": {name: digest(ROOT / name) for name in ("Cargo.lock", "package-lock.json")},
        "files": {name: {"sha256": digest(path), "bytes": path.stat().st_size}
                  for name, path in sorted(files.items())},
    }
    name = f"achrix-{build['version']}-{source[:12]}-{host}-{args.profile}.tar.gz"
    output.mkdir(parents=True, exist_ok=True)
    target = output / name
    checksum = output / (name + ".sha256")
    if target.exists() or checksum.exists():
        raise SystemExit("Exact artifact output already exists; use it or select a new output directory")
    with tempfile.TemporaryDirectory(prefix=".achrix-artifact-", dir=output) as stage:
        archive = Path(stage) / name
        assemble(archive, files, manifest)
        sha = digest(archive)
        sidecar = Path(stage) / checksum.name
        sidecar.write_text(f"{sha}  {name}\n")
        # No replacement of an existing artifact if another build wins a race.
        os.link(archive, target)
        os.link(sidecar, checksum)
    print(f"Artifact: {target}")
    print(f"SHA256: {sha}")
    print("Local build evidence only; release authenticity and distribution require separate gates.")


if __name__ == "__main__":
    main()
