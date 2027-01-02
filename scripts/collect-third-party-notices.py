#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Collect original notice texts for the built UI and resolved native graph.

Use the installed, locked sources and Vite's actual bundled-module inventory.
Native normal dependencies are a conservative superset of linked code.
This is development evidence and input to packaging, not legal clearance.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--target", default=None, help="Rust compilation target (default: host)")
args = parser.parse_args()


def run(*command):
    return subprocess.check_output(command, cwd=ROOT, text=True)


target = args.target or next(line.split(": ", 1)[1] for line in run("rustc", "-vV").splitlines() if line.startswith("host: "))
# The target also appears in an output filename; reject non-target syntax.
if not re.fullmatch(r"[a-zA-Z0-9_.-]+", target) or target in (".", ".."):
    parser.error("expected a Rust target triple")

meta = json.loads(run("cargo", "metadata", "--locked", "--filter-platform", target, "--format-version", "1"))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
root_id = meta["resolve"]["root"]
todo = [root_id]
seen = set()
while todo:
    ident = todo.pop()
    if ident in seen:
        continue
    seen.add(ident)
    todo.extend(d["pkg"] for d in nodes[ident]["deps"] if any(k["kind"] is None for k in d["dep_kinds"]))

notice_name = re.compile(r"^(?:licen[cs]e|unlicense|copying|notice|copyright|authors|patents)(?:$|[_. -])", re.I)
not_text = {".rs", ".c", ".h", ".js", ".ts", ".toml", ".json", ".py", ".sh", ".yml", ".yaml", ".lock"}


def notices(directory, explicit=None, nested=True):
    candidates = directory.rglob("*") if nested else directory.iterdir()
    found = {
        p for p in candidates if p.is_file() and
        (notice_name.match(p.name) or any(parent.name.lower() in ("licenses", "licences") for parent in p.relative_to(directory).parents))
        and p.suffix.lower() not in not_text
        and p.resolve().is_relative_to(directory.resolve())
    }
    if explicit:
        p = directory / explicit
        if p.is_file() and p.resolve().is_relative_to(directory.resolve()):
            found.add(p)
    return sorted(found, key=lambda p: p.relative_to(directory).as_posix())


records = []
missing = []
texts = {}
upstream_dir = ROOT / "docs/legal/upstream-notices"
upstream_sources = json.loads((upstream_dir / "sources.json").read_text())



def record(ecosystem, name, version, license_id, directory, files, reason):
    key = f"{ecosystem}:{name}@{version}"
    entries = []
    originals = [(file.relative_to(directory).as_posix(), file.read_bytes(), None) for file in files]
    # Some released archives omit the original license/NOTICE files. A
    # version-bound, pinned upstream copy is admissible only as documented
    # fallback; never fetch mutable upstream content during a release build.
    if not originals:
        for source in upstream_sources.get(key, []):
            digest = source["sha256"]
            if not re.fullmatch(r"[0-9a-f]{64}", digest):
                raise SystemExit(f"Invalid upstream notice digest for {key}")
            raw = (upstream_dir / (digest + ".txt")).read_bytes()
            if hashlib.sha256(raw).hexdigest() != digest:
                raise SystemExit(f"Upstream notice digest mismatch for {key}")
            originals.append((source["path"], raw, source["source_url"]))
    if not originals or not license_id:
        missing.append(key)
    for rel, raw, url in originals:
        digest = hashlib.sha256(raw).hexdigest()
        entry = {"path": rel, "sha256": digest}
        if url:
            entry["source_url"] = url
        entries.append(entry)
        # Deduplicate identical file bytes, not package attribution.
        group = texts.setdefault(digest, {"raw": raw, "owners": []})
        if group["raw"] != raw:
            raise SystemExit("Notice digest identity mismatch")
        group["owners"].append((key, rel if not url else f"{rel} ({url})"))
    records.append({"ecosystem": ecosystem, "name": name, "version": version, "license": license_id,
                    "reason": reason, "notices": entries})


for ident in sorted(seen - {root_id}, key=lambda i: (packages[i]["name"], packages[i]["version"])):
    p = packages[ident]
    directory = Path(p["manifest_path"]).parent
    record("cargo", p["name"], p["version"], p["license"], directory,
           notices(directory, p.get("license_file")), "resolved target normal dependency (conservative, includes proc macros)")

font = ROOT / "resources/fonts/vazirmatn"
record("font", "Vazirmatn NL", "33.003", "OFL-1.1", font, [font / "OFL.txt"],
       "original variable WOFF2 embedded in the native renderer")

vite_inventory = ROOT / "public/build/.vite/licenses.json"
if not vite_inventory.is_file():
    raise SystemExit("Build the actual frontend first: npm run build")
bundled = {(p["name"], p["version"]): p for p in json.loads(vite_inventory.read_text())}
if not bundled:
    raise SystemExit("Vite did not report bundled dependencies")
lock = json.loads((ROOT / "package-lock.json").read_text())["packages"]
installed = {}
for path, entry in lock.items():
    if not path.startswith("node_modules/"):
        continue
    manifest = ROOT / path / "package.json"
    if manifest.is_file():
        pkg = json.loads(manifest.read_text())
        if entry.get("version") == pkg.get("version"):
            installed.setdefault((pkg["name"], pkg["version"]), []).append((manifest.parent, pkg))

# Vite inventories JS modules, not CSS-only inputs or virtual emitted
# helpers. Include the installed Tailwind CSS and Vite sources as well.
for name in ("tailwindcss", "vite"):
    pkg = json.loads((ROOT / "node_modules" / name / "package.json").read_text())
    bundled.setdefault((name, pkg["version"]), {"name": name, "version": pkg["version"],
                                             "identifier": pkg.get("license")})

for (name, version), entry in sorted(bundled.items()):
    copies = installed.get((name, version), [])
    if not copies:
        missing.append(f"npm:{name}@{version}: installed lock identity unavailable")
        continue
    # npm may hoist or repeat the same package. Verify notice equivalence
    # before using one copy for that exact package/version identity.
    directory, pkg = copies[0]
    files = notices(directory, nested=False)
    fingerprints = lambda d, fs: [(f.relative_to(d).as_posix(), hashlib.sha256(f.read_bytes()).hexdigest()) for f in fs]
    expected = fingerprints(directory, files)
    if any(fingerprints(d, notices(d, nested=False)) != expected for d, _ in copies[1:]):
        missing.append(f"npm:{name}@{version}: inconsistent installed notice copies")
    record("npm", name, version, entry.get("identifier") or pkg.get("license"), directory, files,
           "Vite bundled module" if entry.get("text") else "bundled/generated asset or module")

out = ROOT / "target" / f"third-party-notices-{target}"
out.mkdir(parents=True, exist_ok=True)
manifest = {
    "target": target,
    "cargo_lock_sha256": hashlib.sha256((ROOT / "Cargo.lock").read_bytes()).hexdigest(),
    "npm_lock_sha256": hashlib.sha256((ROOT / "package-lock.json").read_bytes()).hexdigest(),
    "vite_inventory_sha256": hashlib.sha256(vite_inventory.read_bytes()).hexdigest(),
    "scope": "Conservative resolved native normal graph; actual Vite modules plus CSS/generated helpers. Final artifact/link and source obligations require separate release verification.",
    "packages": records,
    "missing": sorted(set(missing)),
}
(out / "inventory.json").write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n")
with (out / "NOTICES.txt").open("wb") as stream:
    stream.write(b"AChrix third-party notice collection\nOriginal packaged or pinned upstream texts follow, with package and relative filename boundaries.\n\n")
    for digest, group in sorted(texts.items()):
        stream.write(f"\n===== SHA256 {digest} =====\n".encode())
        for key, rel in sorted(group["owners"]):
            stream.write(f"{key} / {rel}\n".encode())
        stream.write(b"\n")
        stream.write(group["raw"])
        stream.write(b"\n")
print(f"Native packages: {sum(r['ecosystem']=='cargo' for r in records)}; frontend packages: {sum(r['ecosystem']=='npm' for r in records)}; notice files: {sum(len(g['owners']) for g in texts.values())}; distinct notice texts: {len(texts)}")
print(f"Generated {out.relative_to(ROOT)}/inventory.json and NOTICES.txt")
if missing:
    raise SystemExit("Missing or inconsistent notice evidence:\n" + "\n".join(sorted(set(missing))))
