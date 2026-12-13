#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Exact inventory and safe build-time artifact admission regressions."""
import hashlib
import importlib.util
import io
import json
import subprocess
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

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

    def test_native_preflight_runs_only_after_verified_artifact(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "a.tar.gz"
            sha = make(archive)
            build = check.verify(archive, sha)
            source = check.release_source
            with patch.object(source.os, "geteuid", return_value=1000), \
                    patch.object(source.subprocess, "run") as run:
                run.side_effect = [subprocess.CompletedProcess([], 0, json.dumps(build), ""),
                                   subprocess.CompletedProcess([], 0, json.dumps({"public_url": "https://site.test/", "management_url": "https://site.test/admin", "hosts": ["site.test"]}), "")]
                result = source.native_preflight(archive, sha, SOURCE,
                                                bindings=("https://site.test/", "https://site.test/admin"))
                self.assertEqual(result["build"], build)
                self.assertFalse(result["host_effects"])
                self.assertEqual(result["bindings"]["hosts"], ["site.test"])
                self.assertEqual(run.call_args_list[0].args[0][1:], ["--build-info"])
                self.assertEqual(run.call_args_list[1].args[0][1], "--validate-install-bindings")
                run.reset_mock()
                with self.assertRaisesRegex(ValueError, "SHA-256"):
                    source.native_preflight(archive, "0" * 64, SOURCE)
                run.assert_not_called()
            with patch.object(source.os, "geteuid", return_value=0), \
                    patch.object(source.subprocess, "run") as run:
                with self.assertRaisesRegex(ValueError, "unprivileged"):
                    source.native_preflight(archive, sha, SOURCE)
                run.assert_not_called()

    def test_native_loader_and_identity_failures_are_not_accepted(self):
        source = check.release_source
        with patch.object(source.subprocess, "run", side_effect=OSError(8, "Exec format error")):
            with self.assertRaisesRegex(ValueError, "cannot run on this host"):
                source.native_build_info(Path("/fixture/achrix"), {})
        with patch.object(source.subprocess, "run", return_value=subprocess.CompletedProcess([], 1, "", "GLIBC version not found")):
            with self.assertRaisesRegex(ValueError, "GLIBC version not found"):
                source.native_build_info(Path("/fixture/achrix"), {})
        with patch.object(source.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, "{}", "")):
            with self.assertRaisesRegex(ValueError, "identity differs"):
                source.native_build_info(Path("/fixture/achrix"), {"product": "achrix"})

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
