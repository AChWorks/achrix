#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Exact inventory and safe build-time artifact admission regressions."""
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("artifact_check", Path(__file__).with_name("check-artifact.py"))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

SOURCE = "a" * 40
FILES = {name: name.encode() for name in (
    "achrix", "LICENSE", "notices/inventory.json", "notices/NOTICES.txt",
    "public/build/.vite/manifest.json", "resources/views/app.html",
    "resources/lang/en.ftl", "profiles/nginx/publication.js",
)}


def make(path, *, extra=None, changed=None):
    manifest = {"format": "achrix-install-artifact-v1",
                "build": {"product": "achrix", "source_commit": SOURCE, "profile": "debug"},
                "files": {name: {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)}
                          for name, data in FILES.items()}}
    with tarfile.open(path, "w:gz") as archive:
        for name, data in {"artifact.json": json.dumps(manifest).encode(), **FILES}.items():
            if changed == name:
                data = b"x" * len(data)
            info = tarfile.TarInfo(name)
            info.mode = 0o755 if name == "achrix" else 0o644
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
        if extra:
            archive.addfile(extra, io.BytesIO(b""))
    return hashlib.sha256(path.read_bytes()).hexdigest()


class ArtifactTests(unittest.TestCase):
    def test_exact_inventory_extraction_and_no_clobber(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / "a.tar.gz"
            sha = make(archive)
            result = check.verify(archive, sha, root / "out", SOURCE)
            self.assertEqual(result["source_commit"], SOURCE)
            self.assertEqual((root / "out/achrix").read_bytes(), FILES["achrix"])
            self.assertEqual((root / "out/achrix").stat().st_mode & 0o777, 0o755)
            with self.assertRaisesRegex(ValueError, "new directory"):
                check.verify(archive, sha, root / "out")
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                check.verify(archive, "0" * 64)
            with self.assertRaisesRegex(ValueError, "manifest identity"):
                check.verify(archive, sha, source="b" * 40)

    def test_component_mismatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "a.tar.gz"
            sha = make(archive, changed="achrix")
            with self.assertRaisesRegex(ValueError, "digest differs"):
                check.verify(archive, sha)

    def test_unsafe_members_and_duplicate(self):
        for name in ("../outside", "/absolute", "achrix"):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp); archive = root / "a.tar.gz"
                sha = make(archive, extra=tarfile.TarInfo(name))
                with self.assertRaisesRegex(ValueError, "unsafe|duplicate"):
                    check.verify(archive, sha, root / "out")
                self.assertFalse((root / "out").exists())
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); archive = root / "a.tar.gz"
            link = tarfile.TarInfo("link"); link.type = tarfile.SYMTYPE; link.linkname = "../outside"
            sha = make(archive, extra=link)
            with self.assertRaisesRegex(ValueError, "non-regular"):
                check.verify(archive, sha, root / "out")
            self.assertFalse((root / "out").exists())


if __name__ == "__main__":
    unittest.main()
