#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Deterministic official-source protocol and exact local admission checks."""
from dataclasses import replace
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from contextlib import redirect_stdout
from types import SimpleNamespace
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("release_source", Path(__file__).with_name("release-source.py"))
release_source = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_source)
host_spec = importlib.util.spec_from_file_location("host", Path(__file__).with_name("host-lifecycle.py"))
host = importlib.util.module_from_spec(host_spec)
host_spec.loader.exec_module(host)

SOURCE = "a" * 40
TARGET = "x86_64-unknown-linux-gnu"
VERSION = "0.1.0"
NAME = f"achrix-{VERSION}-{SOURCE[:12]}-{TARGET}-release.tar.gz"
FILES = {name: name.encode() for name in (
    "achrix", "LICENSE", "notices/inventory.json", "notices/NOTICES.txt",
    "public/build/.vite/manifest.json", "resources/views/app.html",
    "resources/lang/en.ftl", "profiles/nginx/publication.js",
    "scripts/check-artifact.py", "scripts/host-lifecycle.py", "scripts/release-source.py",
)}


def archive_bytes(**changes):
    build = {"product": "achrix", "source_commit": SOURCE, "profile": "release",
             "target": TARGET, "version": VERSION, **changes}
    manifest = {"format": "achrix-install-artifact-v1", "build": build,
                "files": {name: {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)}
                          for name, data in FILES.items()}}
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w:gz") as archive:
        for name, data in {"artifact.json": json.dumps(manifest).encode(), **FILES}.items():
            info = tarfile.TarInfo(name)
            info.mode = 0o755 if name == "achrix" else 0o644
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return stream.getvalue()


class FixtureGitHub:
    def __init__(self, data=None):
        self.timeout = release_source.DEFAULT_NETWORK_TIMEOUT
        self.data = archive_bytes() if data is None else data
        self.items = [
            {"draft": False, "prerelease": False, "tag_name": "v0.1.0",
             "id": 1, "published_at": "2026-12-01T00:00:00Z"},
            {"draft": False, "prerelease": True, "tag_name": "development-old",
             "id": 2, "published_at": "2026-12-03T00:00:00Z"},
            {"draft": True, "prerelease": True, "tag_name": "draft",
             "id": 3, "published_at": "2026-12-05T00:00:00Z"},
            {"draft": False, "prerelease": True, "tag_name": "development-current",
             "id": 4, "published_at": "2026-12-04T00:00:00Z"},
        ]
        self.source = SOURCE
        self.downloads = 0
        self.resolve_count = 0
        self.asset = {"id": 81, "name": NAME, "state": "uploaded", "size": len(self.data),
                      "digest": "sha256:" + hashlib.sha256(self.data).hexdigest()}
        self.asset_list = [self.asset]

    def releases(self, channel, tag):
        self.resolve_count += 1
        return [item for item in self.items if tag is None or item["tag_name"] == tag]

    def commit(self, tag):
        return self.source

    def assets(self, release_id):
        return iter(self.asset_list)

    def download(self, asset_id):
        assert asset_id == self.asset["id"]
        self.downloads += 1
        return io.BytesIO(self.data)


class RetainedOperatorTests(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location("installer", Path(__file__).with_name("install-host.py"))
        self.host = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.host)
        self.source = self.host.source
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.path = self.root / "installation.json"
        self.command = self.root / "achrix"
        self.enterContext(patch.object(self.host, "STATE", self.root))
        self.enterContext(patch.object(self.source, "INSTALLER_STATE", self.path))
        self.enterContext(patch.object(self.source, "OPERATOR", self.command))
        # Simulate root metadata only. Real verification, publication, hashing,
        # locking and interrupted recovery run against a private fixture.
        lstat = Path.lstat
        def owned(path):
            values = list(lstat(path))
            values[4] = 0
            return os.stat_result(values)
        self.enterContext(patch.object(Path, "lstat", owned))
        self.enterContext(patch.object(os, "geteuid", return_value=0))
        self.enterContext(patch.object(self.source, "host_target", return_value=TARGET))
        scripts = {name: Path(__file__).with_name(Path(name).name).read_bytes()
                   for name in self.source.INSTALLER_TOOLS}
        with patch.dict(FILES, scripts):
            self.api = FixtureGitHub()
        self.selection = self.source.resolve(self.api, "development", None, TARGET)
        self.state = {"format": "achrix-first-use-v1", "installation": "fixture",
                      "selection": self.selection.record(), "management_url": "http://localhost/",
                      "ingress": "local"}
        self.archive = self.root / "original"
        self.archive.write_bytes(self.api.data)

    def deploy(self):
        with self.host.state_lock() as path:
            self.host.retain_operator(self.state, path, self.archive, self.selection)

    def test_partial_publication_and_both_offline_entrypoints(self):
        with patch.object(self.host, "publish_launcher", side_effect=OSError("interrupted")), \
                self.assertRaisesRegex(OSError, "interrupted"):
            self.deploy()
        self.archive.unlink()
        self.assertTrue(self.host.read_state(self.path)["operator"]["pending"])
        with patch.object(self.source, "resolve", side_effect=AssertionError), \
                patch.object(subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
            self.source.launch_install(self.api, "stable", None)
            argv = run.call_args.args[0]
            self.assertEqual(argv[1:3], ["-I", "-B"])
            self.assertIn("--operator", argv)
            self.assertEqual(argv[3], self.source.operator_directory(self.state) / "tools/install-host.py")
            with patch("builtins.input", return_value="0"), redirect_stdout(io.StringIO()):
                self.host.operator_menu()
            self.assertEqual(self.command.stat().st_mode & 0o777, 0o755)
            self.assertFalse(self.host.read_state(self.path)["operator"]["pending"])
            with patch.object(sys, "argv", ["achrix", "--purge"]):
                self.source.installed_main()
            self.assertIn("--purge", run.call_args.args[0])
            with patch.object(sys, "argv", ["achrix", "--add-site", "وبلاگ.example"]):
                self.source.installed_main()
            self.assertEqual(run.call_args.args[0][3:], [argv[3], "--add-site=وبلاگ.example"])
            self.assertEqual(self.api.downloads, 0)
        self.assertEqual(len(self.host.operator_files(self.state)), len(self.source.INSTALLER_TOOLS) + 3)

    def test_explicit_recovery_restores_only_missing_files_from_original_tag(self):
        self.deploy()
        directory = self.source.operator_directory(self.state)
        files = self.host.operator_files(self.state)
        missing = [directory / NAME, directory / (NAME + ".release.json"),
                   directory / "tools/install-host.py", directory / "tools/release-source.py", self.command]
        retained = {p: (p.stat().st_ino, p.read_bytes()) for p in [self.path, *files] if p not in missing}
        for path in missing:
            path.unlink()
        self.api.items.append(dict(self.api.items[-1], id=5, tag_name="newer",
                                   published_at="2026-12-06T00:00:00Z"))
        with patch.object(subprocess, "run", side_effect=AssertionError), redirect_stdout(io.StringIO()):
            with self.assertRaises(ValueError):
                self.source.launch_install(self.api, "development", None)
            self.assertEqual(self.api.downloads, 0)
            self.source.recover_operator(self.api, "development", None, None)
        self.assertEqual(self.api.downloads, 1)
        self.assertEqual(self.host.operator_files(self.state), files)
        for path, original in retained.items():
            self.assertEqual((path.stat().st_ino, path.read_bytes()), original)

    def test_operator_reentry_after_unacknowledged_link(self):
        self.deploy()
        directory = self.source.operator_directory(self.state)
        real_link = os.link
        for target in (directory / NAME, directory / "tools/install-host.py", self.command):
            with self.subTest(path=target.name):
                target.unlink()
                def interrupt(src, dst, **options):
                    real_link(src, dst, **options)
                    if dst == target:
                        os._exit(73)
                pid = os.fork()
                if pid == 0:
                    try:
                        with patch.object(os, "link", interrupt):
                            self.source.recover_operator(self.api, "development", None, None)
                    finally:
                        os._exit(1)
                self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 73)
                self.assertEqual(target.stat().st_nlink, 2)
                inode = target.stat().st_ino
                self.source.recover_operator(self.api, "development", None, None)
                self.assertEqual((target.stat().st_ino, target.stat().st_nlink), (inode, 1))
                self.host.operator_files(self.state)

    def test_recovery_preserves_unproven_links_and_files(self):
        self.deploy()
        directory = self.source.operator_directory(self.state)
        target = directory / NAME
        unrelated = self.root / "other"
        os.link(target, unrelated)
        with self.assertRaisesRegex(ValueError, "file changed"):
            self.source.recover_operator(self.api, "development", None, None)
        self.assertTrue(unrelated.samefile(target))
        unrelated.unlink()
        backup = self.root / f".{directory.name}-backup"
        os.link(self.command, backup)
        with self.assertRaisesRegex(ValueError, "file changed"):
            self.source.recover_operator(self.api, "development", None, None)
        self.assertTrue(backup.samefile(self.command))
        backup.unlink()
        stage = self.root / (".recover-" + directory.name)
        stage.mkdir(mode=0o700)
        unexpected = stage / "other"
        unexpected.write_bytes(b"unrelated")
        with self.assertRaisesRegex(ValueError, "Unexpected operator recovery file"):
            self.source.recover_operator(self.api, "development", None, None)
        self.assertEqual(unexpected.read_bytes(), b"unrelated")

    def test_recovery_refuses_conflicts_before_publication(self):
        self.deploy()
        directory = self.source.operator_directory(self.state)
        archive = directory / NAME
        archive.unlink()
        tool = directory / "tools/install-host.py"
        original = tool.read_bytes()
        tool.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "file changed"):
            self.source.recover_operator(self.api, "development", None, None)
        self.assertEqual(tool.read_bytes(), b"changed")
        tool.unlink()
        tool.symlink_to(self.root / "absent")
        with self.assertRaises(ValueError):
            self.source.recover_operator(self.api, "development", None, None)
        self.assertTrue(tool.is_symlink())
        tool.unlink()
        tool.write_bytes(original)
        self.api.asset["id"] += 1
        with self.assertRaisesRegex(ValueError, "identity has changed"):
            self.source.recover_operator(self.api, "development", None, None)
        self.assertEqual(self.api.downloads, 0)
        self.api.asset["id"] -= 1
        tool.unlink()
        self.state["operator"]["tools"]["scripts/install-host.py"] = "0" * 64
        self.host.atomic_json(self.path, self.state)
        with self.assertRaisesRegex(ValueError, "differ from retained"):
            self.source.recover_operator(self.api, "development", None, None)
        self.assertFalse(archive.exists())
        self.assertFalse(tool.exists())

    def test_exact_tag_during_retirement_does_not_forward_refresh_options(self):
        self.deploy()
        with patch.object(subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
            for phase in ("native", "ingress", "databases", "runtime", "account"):
                with self.subTest(phase=phase):
                    self.state["purge"] = {"phase": phase}
                    self.source.run_operator(self.state, channel="development", tag="v0.1.0-dev.2")
                    argv = run.call_args.args[0]
                    self.assertIn("--purge", argv)
                    self.assertFalse(any(str(arg).startswith("--refresh-") for arg in argv))

    def test_collision_and_lost_publication_acknowledgement(self):
        self.command.symlink_to(self.root / "missing")
        with self.assertRaisesRegex(ValueError, "Unowned command"):
            self.deploy()
        self.assertTrue(self.command.is_symlink())
        self.command.unlink()
        publish = self.host.publish_launcher
        def interrupted(directory):
            publish(directory)
            raise OSError("lost acknowledgement")
        with patch.object(self.host, "publish_launcher", interrupted), self.assertRaises(OSError):
            self.deploy()
        inode = self.command.stat().st_ino
        alias = self.root / ("." + self.state["operator"]["directory"] + "-interrupted")
        alias.hardlink_to(self.command)
        self.host.complete_operator(self.host.read_state(self.path), self.path)
        self.assertFalse(alias.exists())
        self.assertEqual(self.command.stat().st_ino, inode)
        self.assertFalse(self.host.read_state(self.path)["operator"]["pending"])

    def test_every_owned_file_is_verified_before_purge_and_tools_before_execution(self):
        self.deploy()
        for path in self.host.operator_files(self.state):
            self.assertTrue(path.is_absolute())
            with self.subTest(path=path):
                data = path.read_bytes()
                path.write_bytes(data + b"drift")
                with self.assertRaises(ValueError):
                    self.host.operator_files(self.state)
                if path.suffix == ".py":
                    with patch.object(subprocess, "run") as run, self.assertRaises(ValueError):
                        self.source.launch_install(self.api, "development", None)
                    run.assert_not_called()
                path.write_bytes(data)
        self.assertEqual(self.host.operator_files({}), [])

    def test_first_use_pending_migration_points_to_the_available_recovery(self):
        self.state.update(environment_digest="a" * 64, native_prepared=False)
        self.deploy()
        status = {"installation": self.state["installation"], "service_state": "inactive",
                  "pending_transition": {"kind": "apply", "phase": "migrating"}}
        with patch.object(self.source, "existing_runtime_account", return_value="user"), \
                patch.object(self.source, "runtime_action", return_value=status), \
                patch("builtins.input", return_value="0"), redirect_stdout(io.StringIO()) as out:
            self.host.operator_menu()
        self.assertIn("operation from Resume exact setup", out.getvalue())
        self.assertIn("2. Resume exact setup", out.getvalue())
        self.assertNotIn("Update / install", out.getvalue())

    def test_offline_direct_resume_keeps_exact_release_and_never_reprovisions(self):
        self.state.update(native_prepared=True, ingress="direct")
        self.deploy()
        self.archive.unlink()
        with patch.object(self.host, "resolve_receipt", side_effect=AssertionError), \
                patch.object(self.source, "resolve", side_effect=AssertionError), \
                patch.object(self.source, "observe_runtime", side_effect=ValueError("offline")), \
                patch.object(self.host, "service_account", return_value="user") as account, \
                patch.object(self.host, "finish_direct_ingress") as finish, \
                patch.object(self.host, "provision_packages", side_effect=AssertionError), \
                patch("builtins.input", side_effect=["2", "0"]), redirect_stdout(io.StringIO()):
            self.host.operator_menu()
        account.assert_called_once_with(self.state, create=False)
        self.assertEqual(finish.call_args.args[-2:],
                         (self.source.operator_directory(self.state) / self.selection.name, self.selection))

    def test_retained_dispatch_preserves_explicit_ingress_locator_only(self):
        self.deploy()
        with patch.object(subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
            self.source.launch_install(self.api, "stable", "v2")
        argv = run.call_args.args[0]
        self.assertIn("--refresh-channel=stable", argv)
        self.assertIn("--refresh-tag=v2", argv)
        self.assertEqual(self.host.read_state(self.path)["selection"], self.selection.record())

    def test_incomplete_resume_and_purge_dispatch_do_not_hold_the_host_lock(self):
        self.deploy()
        def verify_unlocked():
            with (self.root / ".lock").open("rb") as stream:
                self.host.fcntl.flock(stream, self.host.fcntl.LOCK_EX | self.host.fcntl.LOCK_NB)
        with patch.object(self.host, "install") as resume, \
                patch("builtins.input", side_effect=["2", "4"]), redirect_stdout(io.StringIO()), \
                patch.object(self.host, "purge_installation", create=True, side_effect=verify_unlocked) as purge:
            self.host.operator_menu()
            resume.assert_called_once_with(None, timeout=self.source.DEFAULT_NETWORK_TIMEOUT, resume=self.state)
            purge.assert_called_once_with()
            with (patch.object(sys, "argv", ["install-host.py", "--purge"]), patch.object(os, "umask"),
                  patch.object(sys.stdin, "isatty", return_value=True), patch.object(sys.stdout, "isatty", return_value=True)):
                self.host.main()
            self.assertEqual(purge.call_count, 2)

    def test_final_retirement_after_tool_removal_needs_no_coordinator(self):
        self.deploy()
        files = self.host.purge_files(self.state)
        self.state["purge"] = {"phase": "recovery", "files": files}
        self.host.atomic_json(self.path, self.state)
        (self.source.operator_directory(self.state) / "tools/install-host.py").unlink()
        with (patch.object(sys.stdin, "isatty", return_value=True),
              patch.object(sys.stdout, "isatty", return_value=True),
              patch("builtins.input", side_effect=["", "UNINSTALL"])):
            self.source.run_operator(self.state, channel="development", tag="v0.1.0-dev.2")
            self.assertTrue(self.command.exists())
            self.source.run_operator(self.state, channel="development", tag="v0.1.0-dev.2")
        self.assertFalse(self.path.exists())
        self.assertFalse(self.command.exists())

    def test_reinstall_resume_after_switch_only_for_retained_release(self):
        transition = {"kind": "apply", "phase": "switching", "artifact": self.selection.sha256,
                      "previous_artifact": None}
        status = {"operation_lock": "idle", "artifact": self.selection.sha256, "pending_transition": transition}
        self.assertTrue(self.host.reinstallable(status, self.selection))
        for field, value in (("previous_artifact", "e" * 64), ("operation_id", "web"), ("phase", "migrating")):
            self.assertFalse(self.host.reinstallable(
                {**status, "pending_transition": {**transition, field: value}}, self.selection))

    def test_ordinary_removal_reinstall_requires_exact_candidate_and_review(self):
        self.deploy()
        status = {"operation_lock": "idle", "artifact": None, "last_transition": {
            "kind": "remove", "phase": "removed", "artifact": self.selection.sha256}}
        self.assertTrue(self.host.reinstallable(status, self.selection))
        self.assertFalse(self.host.reinstallable({**status, "operation_lock": "busy"}, self.selection))
        self.assertFalse(self.host.reinstallable({**status, "last_transition": {
            **status["last_transition"], "artifact": "c" * 64}}, self.selection))
        plan = {"installation": "fixture", "candidate_artifact": self.selection.sha256,
                "selected_release": self.selection.record(), "active_artifact": None, "review_digest": "review"}
        with patch.object(self.source, "observe_runtime", return_value=("user", None, None, status)), \
                patch.object(self.host, "admit_runtime", return_value=("helper", "receipt")), \
                patch.object(self.host, "native", return_value=json.dumps(plan)) as native, \
                patch.object(self.host, "confirm", side_effect=[False, True]), redirect_stdout(io.StringIO()):
            self.host.reinstall_retained(self.state, self.selection)
            self.assertEqual(native.call_count, 1)
            self.host.reinstall_retained(self.state, self.selection)
            native.assert_called_with("user", "helper", "apply", "--human", "--release-receipt", "receipt",
                                      "--yes", "--expected-review", "review")


class DomainRegistrationTests(unittest.TestCase):
    site = "10000000-0000-4000-8000-000000000002"
    artifact = "a" * 64
    domain = "new.example.test"

    def setUp(self):
        base = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        root = base / "runtime"
        root.mkdir()
        self.install = host.Installation(root)
        self.live = base / "config/topology.json"
        self.live.parent.mkdir(mode=0o700)
        self.stage = self.live.with_name(".achrix-domain-" + self.site)
        previous = {"installation_id": "fixture", "trusted_hosts": ["first.test"],
                    "site_data_pools": [{"id": "data", "placement": "shared"}],
                    "media_pools": [{"id": "media", "placement": "shared"}],
                    "sites": [{"id": "first"}]}
        host.write_json(self.live, previous)
        self.before = host.sha(self.live)
        private, public = base / "private", base / "publication"
        private.mkdir(mode=0o700)
        public.mkdir(mode=0o755)
        previous["trusted_hosts"].append(self.domain)
        previous["sites"].append({"id": self.site, "private_root": str(private), "publication_root": str(public),
                                  "data_pool_id": "data", "media_pool_id": "media"})
        self.raw = json.dumps(previous).encode()
        self.after = hashlib.sha256(self.raw).hexdigest()
        self.install.config = {"installation": "fixture", "topology": str(self.live),
                               "environment": str(base / "runtime.env"), "port": 8080}
        self.state = {"ActiveState": "active"}
        self.enterContext(patch.object(self.install, "active", return_value=self.artifact))
        self.enterContext(patch.object(self.install, "release", return_value=(root / "tree", {})))
        self.enterContext(patch.object(self.install, "owned_unit", return_value=self.state))
        self.enterContext(patch.object(self.install, "listener_matches", return_value=True))
        self.enterContext(patch.object(self.install, "maintenance_idle"))
        self.stop = self.enterContext(patch.object(self.install, "stop"))
        self.start = self.enterContext(patch.object(self.install, "start_owned"))
        self.run = self.enterContext(patch.object(host.subprocess, "run", side_effect=self.command))

    def command(self, argv, *, input, **options):
        self.assertEqual(argv[0], "systemd-run")
        self.assertIn("--pipe", argv)
        self.assertNotIn(self.before, str(argv))
        self.assertNotIn(self.after, str(argv))
        if argv[-1] == "achrix:host-plan":
            self.assertIsNone(input)
            self.assertIn(f"ACHRIX_TOPOLOGY_FILE={self.live}", argv)
            return SimpleNamespace(returncode=0, stdout=json.dumps({
                "installation": "fixture", "build": {}, "registered_sites": [{
                    "id": self.site, "enabled": True, "public_url": "https://new.example.test/",
                    "management_url": "https://new.example.test/management"}]}))
        origin = "https://" + self.domain
        review = json.loads(input)
        check = review.pop("check", None)
        selected = self.live if check or host.sha(self.live) == self.after else self.stage
        activate = selected == self.stage and "control_management_url" in json.loads(self.raw)
        self.assertEqual(argv[argv.index("achrix:register-site"):],
                         ["achrix:register-site", self.site, "--public-origin", origin,
                          "--management-origin", origin, "--management-base-path", "/management",
                          "--managed-domain"] + (["--activate-control"] if activate else []))
        self.assertEqual(review, {"live": str(self.live), "before": self.before, "after": self.after})
        if check:
            self.assertEqual(check, self.raw.decode())
            self.assertIn(f"ACHRIX_TOPOLOGY_FILE={self.live}", argv)
            self.assertFalse(self.stage.exists())
            return SimpleNamespace(returncode=0)
        if activate:
            self.stop.assert_called_once_with()
        self.assertIn(f"ACHRIX_TOPOLOGY_FILE={selected}", argv)
        self.assertEqual(selected.read_bytes(), self.raw)
        self.assertEqual(selected.stat().st_mode & 0o777, 0o600)
        if selected != self.live:
            selected.replace(self.live)
        return SimpleNamespace(returncode=0)

    def apply(self, raw=None, artifact=None, check=False):
        raw = self.raw if raw is None else raw
        with self.install.locked():
            self.install.domain_register(self.site, self.domain, artifact or self.artifact, self.before,
                                         hashlib.sha256(raw).hexdigest(), raw, check=check)

    def add_control(self):
        self.url = "https://first.test/control"
        self.raw = json.dumps({**json.loads(self.raw), "control_management_url": self.url}).encode()
        self.after = hashlib.sha256(self.raw).hexdigest()

    def test_control_preflight_needs_no_new_directories_or_runtime_effects(self):
        self.add_control()
        for key in ("private_root", "publication_root"):
            Path(json.loads(self.raw)["sites"][-1][key]).rmdir()
        self.apply(check=True)
        self.run.side_effect = None
        self.run.return_value = SimpleNamespace(returncode=1, stdout="", stderr="private\nControl route conflict\n")
        with self.assertRaisesRegex(host.HostError, "^Control route conflict$"):
            self.apply(check=True)
        self.assertFalse(self.stage.exists())
        self.assertEqual(host.sha(self.live), self.before)
        self.stop.assert_not_called()
        self.start.assert_not_called()

    def test_control_drains_only_once_and_replay_preserves_existing_address(self):
        self.add_control()
        self.apply()
        self.stop.assert_called_once_with()
        self.start.assert_called_once_with(self.artifact, 30, restart=True)
        self.apply()
        self.stop.assert_called_once_with()
        self.before = self.after
        self.site = "10000000-0000-4000-8000-000000000003"
        data = json.loads(self.raw)
        data["sites"].append({**data["sites"][-1], "id": self.site})
        data["control_management_url"] = "https://other.test/control"
        with self.assertRaisesRegex(host.HostError, "unrelated"):
            self.apply(json.dumps(data).encode())

    def test_control_post_drain_refusal_resumes_verified_service(self):
        self.add_control()
        self.run.side_effect = host.HostError("conflict")
        with self.assertRaisesRegex(host.HostError, "conflict"):
            self.apply()
        self.stop.assert_called_once_with()
        self.start.assert_called_once_with(self.artifact, 30)
        self.assertEqual(host.sha(self.live), self.before)

    def test_explicit_pre_registration_conflict_can_review_an_alternative_path(self):
        self.add_control()
        self.run.side_effect = None
        self.run.return_value = SimpleNamespace(returncode=1, stdout="", stderr="Control route conflict\n")
        with self.assertRaisesRegex(host.HostError, "Control route conflict"):
            self.apply()
        self.assertEqual(host.sha(self.live), self.before)
        self.assertFalse(self.stage.exists())
        self.start.assert_called_once_with(self.artifact, 30)
        self.stop.reset_mock()
        self.run.side_effect = self.command
        self.raw = self.raw.replace(b"/control", b"/network")
        self.after = hashlib.sha256(self.raw).hexdigest()
        self.apply()
        self.assertEqual(host.sha(self.live), self.after)

    def test_control_retry_after_interrupted_stop_needs_exact_stage(self):
        self.add_control()
        self.state["ActiveState"] = "inactive"
        with self.assertRaisesRegex(host.HostError, "interrupted domain restart"):
            self.apply()
        self.stage.touch(mode=0o600)
        self.stage.write_bytes(self.raw)
        self.apply()
        self.assertEqual(host.sha(self.live), self.after)
        self.start.assert_called_once_with(self.artifact, 30, restart=True)

    def test_admin_is_a_separate_interactive_control_only_invocation(self):
        self.add_control()
        self.apply()
        with self.assertRaisesRegex(host.HostError, "address changed"):
            self.install.domain_admin(self.artifact, "https://other.test/control")
        self.run.side_effect = None
        self.run.return_value = SimpleNamespace(returncode=0)
        self.install.domain_admin(self.artifact, self.url)
        argv = self.run.call_args.args[0]
        self.assertIn("--pty", argv)
        self.assertNotIn("--pipe", argv)
        self.assertEqual(argv[-4:], ["achrix:bootstrap-admin", "control", "--managed-control-url", self.url])
        self.assertIsNone(self.run.call_args.kwargs["input"])

    def test_interrupted_stage_then_restart_failure_and_reentry(self):
        self.stage.touch(mode=0o600)
        self.stage.write_bytes(self.raw[:40])
        self.start.side_effect = host.HostError("restart interrupted")
        with self.assertRaisesRegex(host.HostError, "restart interrupted"):
            self.apply()
        self.assertFalse(self.stage.exists())
        self.assertEqual(host.sha(self.live), self.after)
        self.state["ActiveState"] = "failed"
        self.start.side_effect = None
        self.apply()
        self.start.assert_called_with(self.artifact, 30, restart=True)
        self.assertEqual(self.start.call_count, 2)
        self.assertFalse(self.stage.exists())

    def test_refused_registration_leaves_slot_invisible_and_retryable(self):
        self.run.side_effect = host.HostError("conflict")
        with self.assertRaisesRegex(host.HostError, "conflict"):
            self.apply()
        self.assertEqual(host.sha(self.live), self.before)
        self.assertEqual(host.sha(self.stage), self.after)
        self.start.assert_not_called()
        self.run.side_effect = self.command
        self.apply()
        self.assertEqual(host.sha(self.live), self.after)

    def test_changed_review_or_unrelated_effect_never_reaches_registration(self):
        with self.assertRaisesRegex(host.HostError, "artifact"):
            self.apply(artifact="b" * 64)
        for field, value in (("installation_id", "different"), ("trusted_hosts", [self.domain]),
                             ("trusted_proxies", ["unrelated"])):
            with self.subTest(field=field), self.assertRaisesRegex(host.HostError, "unrelated"):
                self.apply(json.dumps({**json.loads(self.raw), field: value}).encode())
        self.live.write_bytes(self.live.read_bytes() + b" ")
        with self.assertRaisesRegex(host.HostError, "topology changed"):
            self.apply()
        self.assertFalse(self.stage.exists())
        self.run.assert_not_called()
        self.start.assert_not_called()

    def test_stage_must_be_a_protected_prefix_of_the_same_review(self):
        self.stage.symlink_to(self.live)
        with self.assertRaises(OSError):
            self.apply()
        self.stage.unlink()
        self.stage.touch(mode=0o600)
        self.stage.write_bytes(b"unrelated")
        with self.assertRaisesRegex(host.HostError, "staging file differs"):
            self.apply()
        self.assertEqual(self.stage.read_bytes(), b"unrelated")
        self.assertEqual(host.sha(self.live), self.before)
        self.run.assert_not_called()

    def test_private_operator_dispatch_uses_stdin_and_native_lock(self):
        argv = ["host-lifecycle.py", "--root", str(self.install.root), "domain-register",
                "--site", self.site, "--domain", self.domain, "--artifact", self.artifact]
        review = json.dumps({"before": self.before, "after": self.after, "topology": self.raw.decode()})
        with patch.object(sys, "argv", argv), patch.object(os, "umask"), \
                patch.object(sys, "stdin", SimpleNamespace(buffer=io.BytesIO(review.encode()))), \
                patch.object(host, "Installation", return_value=self.install), patch.object(self.install, "load"):
            host.main()
        self.assertEqual(host.sha(self.live), self.after)
        self.start.assert_called_once_with(self.artifact, 30, restart=True)


class NativeRecoveryTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.install = host.Installation(Path(directory.name))
        (self.install.root / ".host.lock").touch(mode=0o600)
        self.install.config = {"installation": "fixture"}
        self.install.releases.mkdir()
        self.install.storage.mkdir()
        self.archive = self.install.root / NAME
        self.archive.write_bytes(archive_bytes())
        self.digest = host.sha(self.archive)
        self.enterContext(patch.object(host.release_module(), "native_build_info"))
        self.enterContext(patch.object(host, "unit_state", return_value={"LoadState": "not-found", "ActiveState": "inactive"}))
        self.enterContext(patch.object(host, "systemctl"))
        self.enterContext(patch.object(self.install, "configuration_identity", return_value={}))
        self.enterContext(redirect_stdout(io.StringIO()))

    def first_apply(self, phase):
        release = release_source.Selection("stable", "v0.1.0", 1, 81, NAME, TARGET, VERSION,
                                           SOURCE, self.digest, self.archive.stat().st_size)
        _, build = self.install.stage(self.archive, self.digest, release)
        return {"kind": "apply", "previous": None, "candidate": self.digest, "phase": phase,
                "selected_release": release.record(), "configuration": {},
                "plan": {"installation": "fixture", "build": build, "configured_sites": 1,
                         "registered_sites": [], "targets": [{"scope": "control"}]}}

    def test_cancel_after_drain_with_missing_input(self):
        installation = self.install
        self.first_apply("prepared")
        installation.switch(self.digest)
        site = "10000000-0000-4000-8000-000000000001"
        op = "20000000-0000-4000-8000-000000000001"
        path = installation.root / "absent" / "site.zip"
        for kind in ("capture", "restore"):
            with self.subTest(kind=kind):
                target = {"output": str(path)} if kind == "capture" else {"bundle": str(path), "sha256": self.digest}
                record = dict(kind=kind, operation_id=op, site=site, candidate=self.digest,
                              configuration={}, review={"review_digest": self.digest, "cancellation_digest": self.digest, "phase": "empty", "pool_pending_migrations": []},
                              resume_service=True, phase="prepared", **target)
                host.write_json(installation.pending, record)
                def native(tree, *args, **kwargs):
                    if "--check-cancel" not in args:
                        raise host.HostError("bundle unavailable")
                    self.assertIn(self.digest, args)
                    return SimpleNamespace(stdout=json.dumps(record["review"]))
                with patch.object(installation, "native", native), patch.object(installation, "ensure_unit"), \
                     patch.object(installation, "start_owned") as restart:
                    installation.site_operation(kind, site, path, op, "cancel", 10, self.digest)
                    restart.assert_called_once_with(self.digest, 10)
                self.assertEqual(host.read_json(installation.last)["phase"], "cancelled")
                self.assertFalse(path.parent.exists())

    def test_interrupted_initial_configuration_and_switch(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            root = base / "runtime"
            root.mkdir()
            topology = base / "topology"
            environment = base / "env"
            topology.write_text(json.dumps({"installation_id": "12345678-1234-4234-8234-123456789012"}))
            environment.touch(mode=0o600)
            topology.chmod(0o600)
            install = host.Installation(root)
            with install.locked():
                scratch, link = host.native_scratch(root)
                scratch.touch(mode=0o600)
                scratch.write_bytes(b'{"partial":')
                install.configure(topology, environment, 8000, "localhost")
                self.assertFalse(scratch.exists())
                link.symlink_to("unowned")
                with self.assertRaises(host.HostError):
                    install.switch(self.digest)
                self.assertEqual(link.readlink(), Path("unowned"))
                link.unlink()
                target = Path("releases") / self.digest / "tree"
                link.symlink_to(target)
                install.switch(self.digest)
                self.assertEqual(install.current.readlink(), target)

    def test_full_uninstall_only_reconciles_exact_first_apply(self):
        install = self.install
        record = self.first_apply("prepared")
        for phase in ("prepared", "migrating", "switching"):
            record["phase"] = phase
            host.write_json(install.pending, record)
            with self.assertRaises(host.HostError):
                install.remove(True)
            install.removal_plan(first_apply=host.sha(install.pending))
        install.switch(self.digest)
        install.removal_plan(first_apply=host.sha(install.pending))
        record["phase"] = "activation_pending"
        host.write_json(install.pending, record)
        digest = host.sha(install.pending)
        install.removal_plan(first_apply=digest)
        install.pending.rename(install.last)
        with self.assertRaises(host.HostError):
            install.removal_plan()
        plan = install.removal_plan(first_apply=digest)
        self.assertEqual(host.read_json(install.last), record)
        with patch.object(host, "write_json", side_effect=InterruptedError), self.assertRaises(InterruptedError):
            install.remove(True, plan["review_digest"], first_apply=digest)
        self.assertEqual(host.read_json(install.pending), record)
        install.remove(True, plan["review_digest"], first_apply=digest)
        self.assertEqual(host.read_json(install.last)["phase"], "removed")
        self.assertFalse(list(install.releases.iterdir()))

    def test_uninstall_refuses_ambiguous_first_apply_before_stop(self):
        install = self.install
        record = self.first_apply("migrating")
        with patch.object(install, "stop") as stop:
            for change in ({"previous": self.digest}, {"web": {}}, {"configuration": {"host": "drift"}},
                           {"phase": "activation_pending"}, {"phase": "verified"}, {"kind": "restore"},
                           {"plan": {**record["plan"], "registered_sites": ["existing"]}},
                           {"selected_release": {**record["selected_release"], "tag": "other"}}):
                host.write_json(install.pending, {**record, **change})
                with self.subTest(change=change), self.assertRaises(host.HostError):
                    install.removal_plan(first_apply=host.sha(install.pending))
            host.write_json(install.pending, record)
            with self.assertRaises(host.HostError):
                install.removal_plan(first_apply="0" * 64)
            host.write_json(install.last, {**record, "phase": "verified"})
            with self.assertRaises(host.HostError):
                install.removal_plan(first_apply=host.sha(install.pending))
            stop.assert_not_called()

    def test_partial_detachment_requires_exact_surviving_paths_and_identities(self):
        install = self.install
        install.stage(self.archive, self.digest)
        receipt = install.removal_receipt()
        receipt["phase"] = "removing"
        host.write_json(install.pending, receipt)
        detached = install.root / ".removing-releases" / self.digest
        detached.parent.mkdir()
        (install.releases / self.digest).rename(detached)
        (detached / "receipt.json").unlink()
        tree = detached / "tree"
        (tree / "artifact.json").unlink()
        external = install.storage / "keep"
        external.write_text("data")
        original = tree / "notices/NOTICES.txt"
        backup = original.with_name("backup.sql")
        backup.write_text("independent")
        with patch.object(install, "stop") as stop:
            with self.assertRaises(host.HostError):
                install.removal_plan(receipt["slots"])
            with self.assertRaises(host.HostError):
                install.remove(True)
            stop.assert_not_called()
        self.assertEqual(backup.read_text(), "independent")
        backup.unlink()
        saved = original.rename(install.root / "saved")
        original.write_bytes(saved.read_bytes())
        with self.assertRaises(host.HostError):
            install.remove(True)
        original.unlink()
        saved.rename(original)
        original.write_text("changed in place")
        with self.assertRaises(host.HostError):
            install.removal_plan()
        original.write_bytes(FILES["notices/NOTICES.txt"])
        plan = install.removal_plan(receipt["slots"])
        install.remove(True, plan["review_digest"])
        self.assertFalse(detached.exists())
        self.assertEqual(external.read_text(), "data")

    def interrupt_stage(self):
        install = self.install

        def interrupt(archive, digest, tree, *, before_extract):
            before_extract(".achrix-verified-example", {"achrix"})
            record = host.read_json(install.staging)
            self.assertEqual(record["name"], tree.parent.name)
            tree.mkdir()
            (tree / "achrix").write_bytes(b"partial")
            raise InterruptedError

        # Simulate process loss before the finally block can reclaim the slot.
        with patch.object(host.artifact_check, "verify", interrupt), \
                patch.object(install, "recover_stage", side_effect=[None, InterruptedError]), \
                self.assertRaises(InterruptedError):
            install.stage(self.archive, self.digest)
        return install.releases / host.read_json(install.staging)["name"]

    def test_empty_stage_and_unfinished_extraction_reconcile_without_sweeping_files(self):
        install = self.install
        slot = install.releases / (".achrix-stage-" + "e" * 32)
        host.write_json(install.staging, {"name": slot.name})
        slot.mkdir(mode=0o700)
        extra = slot / "other"
        extra.write_bytes(b"preserve")
        with self.assertRaises(host.HostError):
            install.recover_stage()
        self.assertEqual(extra.read_bytes(), b"preserve")
        extra.unlink()
        install.recover_stage()
        self.assertFalse(slot.exists())
        slot.mkdir(mode=0o700)
        meta = slot.stat()
        host.write_json(install.staging, {"name": slot.name, "identity": [meta.st_dev, meta.st_ino],
                                          "temporary": ".extract", "files": ["achrix"]})
        (slot / ".extract").mkdir()
        (slot / ".extract/achrix").write_bytes(b"partial")
        install.recover_stage()
        self.assertFalse(slot.exists())

    def test_stage_retry_and_purge_preflight(self):
        install = self.install
        stage = self.interrupt_stage()
        backup = stage / "tree" / "snapshot"
        backup.write_bytes(b"PGDMP")
        with self.assertRaises(host.HostError):
            install.removal_plan()
        self.assertEqual(backup.read_bytes(), b"PGDMP")
        backup.unlink()
        install.removal_plan()
        self.assertTrue(stage.exists())
        install.stage(self.archive, self.digest)
        self.assertFalse(stage.exists())
        self.assertFalse(install.staging.exists())
        install.release(self.digest)
        self.digest = "b" * 64
        stage = self.interrupt_stage()
        install.recover_stage()
        self.assertFalse(stage.exists())
        self.assertEqual(len(install.removal_plan()["owned_artifacts"]), 1)

    def test_stage_replacement_and_unjournaled_directory_are_preserved(self):
        install = self.install
        stage = self.interrupt_stage()
        saved = stage.rename(install.root / "saved")
        stage.mkdir(mode=0o700)
        backup = stage / "backup"
        backup.write_text("keep")
        with self.assertRaises(host.HostError):
            install.recover_stage()
        self.assertEqual(backup.read_text(), "keep")
        unknown = stage.rename(install.releases / (".achrix-stage-" + "f" * 32))
        saved.rename(stage)
        with self.assertRaises(host.HostError):
            install.removal_plan()
        self.assertTrue(stage.exists())
        self.assertEqual((unknown / "backup").read_text(), "keep")

    def test_interruption_after_publish_only_clears_journal(self):
        install = self.install
        with patch.object(install, "recover_stage", side_effect=[None, InterruptedError]), \
                self.assertRaises(InterruptedError):
            install.stage(self.archive, self.digest)
        install.recover_stage()
        self.assertFalse(install.staging.exists())
        install.release(self.digest)

class RemovalTests(unittest.TestCase):
    def test_interruption_after_slot_deletion_and_review_of_survivors(self):
        with tempfile.TemporaryDirectory() as directory:
            install = host.Installation(Path(directory))
            install.config = {"installation": "fixture"}
            install.releases.mkdir()
            first, second = "a" * 64, "b" * 64
            for name in (first, second):
                (install.releases / name).mkdir()
            delete = Path.rmdir

            def interrupt(slot):
                delete(slot)
                raise InterruptedError

            with patch.object(host, "unit_state", return_value={"LoadState": "not-found", "ActiveState": "inactive"}), \
                    patch.object(host, "systemctl"), patch.object(install, "release"), \
                    patch.object(install, "configuration_identity", return_value={}), redirect_stdout(io.StringIO()):
                with patch.object(Path, "rmdir", interrupt), self.assertRaises(InterruptedError):
                    install.remove(True)
                receipt = host.read_transition(install.pending)
                self.assertEqual(set(receipt["slots"]), {first, second})
                survivor = next(install.releases.iterdir())
                reviewed = {survivor.name: receipt["slots"][survivor.name]}
                self.assertEqual(install.removal_plan(reviewed)["owned_artifacts"], [survivor.name])
                with self.assertRaises(host.HostError):
                    install.removal_plan({})
                receipt["phase"] = "prepared"
                host.write_json(install.pending, receipt)
                with self.assertRaises(host.HostError):
                    install.removal_plan(reviewed)
                receipt["phase"] = "removing"
                host.write_json(install.pending, receipt)
                staged = install.root / ".removing-releases" / survivor.name
                survivor.rename(staged)
                survivor.mkdir()
                with self.assertRaises(host.HostError):
                    install.removal_plan(reviewed)
                detached = staged.rename(install.root / "detached")
                with self.assertRaisesRegex(host.HostError, "identity changed"):
                    install.removal_plan(reviewed)
                survivor.rmdir()
                detached.rename(staged)
                plan = install.removal_plan(reviewed)
                install.remove(True, plan["review_digest"])
                self.assertFalse(install.pending.exists())
                self.assertFalse(staged.parent.exists())
                self.assertEqual(host.read_transition(install.last)["phase"], "removed")


class TransportLimitTests(unittest.TestCase):
    def test_limit_reports_retry_time_without_temporary_url(self):
        api = release_source.GitHub(5)
        error = release_source.HTTPError("https://example.invalid/private", 403, "denied",
                                        {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset": "1798482856"}, None)
        with patch.object(api.opener, "open", side_effect=error), self.assertRaisesRegex(ValueError, "18:34:16 UTC") as ctx:
            api.metadata("/releases")
        self.assertNotIn("private", str(ctx.exception))


class HostedUpdateTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.install = host.Installation(root / "runtime")
        self.install.root.mkdir()
        self.install.releases.mkdir()
        self.install.storage.mkdir()
        self.install.config = {"installation": str(host.uuid.uuid4())}
        self.menu = host.OperatorMenu(self.install)
        self.api = FixtureGitHub()
        self.api.items[-1]["tag_name"] = "v0.1.0-dev.10"
        self.candidate = host.terminal.resolve(self.api, "development", None, TARGET)
        self.api.resolve_count = 0
        self.current = dict(self.candidate.record(), source_commit="b" * 40, sha256="d" * 64,
                            name=NAME.replace(SOURCE[:12], "b" * 12), tag="v0.1.0-dev.9")
        self.status = {"installation": self.install.config["installation"], "operation_lock": "idle",
                       "artifact": self.current["sha256"], "active_release": self.current,
                       "build": {"version": VERSION, "profile": "release", "target": TARGET, "source_commit": "b" * 40}}
        def mock(owner, name, **options):
            return self.enterContext(patch.object(owner, name, **options))
        mock(host, "UPDATE_PARENT", new=root)
        mock(host.terminal, "host_target", return_value=TARGET)
        self.github = mock(host.terminal, "GitHub", return_value=self.api)
        mock(host.terminal, "native_build_info")
        mock(self.install, "load")
        self.observe = mock(self.install, "observe", return_value=self.status)
        mock(self.install, "active", side_effect=lambda: self.status["artifact"])
        mock(self.install, "owned_unit")
        mock(self.install, "configuration_identity", return_value={})
        mock(self.install, "native_plan", side_effect=lambda tree, build: {
            "installation": self.status["installation"], "configured_sites": 1, "registered_sites": [],
            "build": build, "targets": [{"scope": "control", "database_identity": "fixture", "pending": ["migration"]}]})
        self.apply = mock(self.install, "apply", wraps=self.install.apply)
        self.stop = mock(self.install, "stop", side_effect=KeyboardInterrupt)
        self.output = self.enterContext(redirect_stdout(io.StringIO()))
        self.addCleanup(lambda: self.assertEqual(list(root.glob("achrix-update-*")), []))

    def answer(self, *answers):
        def read(prompt):
            with self.install.observation_lock() as stable:
                self.assertTrue(stable)
            return next(inputs)
        inputs = iter(answers)
        with patch("builtins.input", side_effect=read):
            self.menu.update()

    def complete_update(self):
        def plan(tree, build):
            return {"installation": self.status["installation"], "build": build,
                    "configured_sites": 1, "registered_sites": [], "targets": []}
        self.stop.side_effect = None
        self.install.native_plan.side_effect = plan
        with patch.object(self.install, "available_port"), patch.object(self.install, "maintenance_idle"), \
                patch.object(self.install, "ensure_unit"), patch.object(self.install, "start_owned") as start, \
                patch.object(self.install, "switch", side_effect=lambda digest: self.status.update(artifact=digest)):
            self.answer("3", "y", "y")
        start.assert_called_once_with(self.candidate.sha256, 30)
        receipt = host.read_transition(self.install.last)
        self.assertEqual(receipt["phase"], "verified")
        self.assertEqual(receipt["previous"], self.current["sha256"])
        self.assertEqual(self.install.active_release_locator(self.candidate.sha256, receipt["plan"]["build"]),
                         self.candidate.record())
        self.assertNotIn(self.candidate.sha256, self.output.getvalue())

    def test_completed_update_preserves_official_locator(self):
        self.complete_update()

    def test_stable_rejects_mislabeled_prerelease(self):
        self.current.update(channel="stable", tag="v0.0.9")
        self.api.items[0]["tag_name"] = "v0.1.0-rc.1"
        with self.assertRaisesRegex(host.HostError, "prerelease"):
            self.answer("3")
        self.assertEqual(self.api.downloads, 0)

    def test_same_source_different_archive_is_not_installed_identity(self):
        self.status["build"]["source_commit"] = SOURCE
        self.current.update(source_commit=SOURCE, name=NAME)
        self.answer("3", "n")
        self.assertNotIn("Already running", self.output.getvalue())
        self.assertIn("Available:", self.output.getvalue())
        self.apply.assert_not_called()

    def test_same_release_reports_post_network_state_in_both_directions(self):
        self.status.update(artifact=self.candidate.sha256, active_release=self.candidate.record())
        self.status["build"]["source_commit"] = SOURCE
        active = dict(self.status, service_state="active", running_exact_artifact=True)
        stopped = dict(self.status, service_state="inactive", running_exact_artifact=False)
        self.observe.side_effect = [active, stopped, stopped, active]
        self.answer("3")
        self.assertIn("Already installed", self.output.getvalue())
        self.assertNotIn("Already running", self.output.getvalue())
        self.answer("3")
        self.assertIn("Already running", self.output.getvalue())
        self.apply.assert_not_called()

    def active_fixture(self):
        self.complete_update()
        self.stop.reset_mock()
        self.build = self.install.release(self.candidate.sha256)[1]
        self.stable = replace(self.candidate, channel="stable", tag="v0.1.0", release_id=222, asset_id=333)
        self.choice_path = self.install.root / "selection.json"
        host.write_json(self.choice_path, self.stable.record())

    def assert_locator(self, selected):
        self.assertEqual(self.install.active_release_locator(selected.sha256, self.build), selected.record())

    def test_declined_active_build_points_to_original_input(self):
        self.active_fixture()
        archive = self.install.root / self.candidate.name
        archive.write_bytes(self.api.data)
        for answers, hint in [
            (("1", str(self.choice_path), "n"), "option 1 to select the trusted release receipt again"),
            (("2", str(archive), self.candidate.sha256, "n"), "option 2 to enter the local artifact and digest again"),
        ]:
            with self.subTest(source=answers[0]):
                self.answer(*answers)
                self.assertIn("Apply declined. Use " + hint, self.output.getvalue())
                self.assertNotIn("Use option 4", self.output.getvalue())
                self.assert_locator(self.candidate)
        self.stop.assert_not_called()

    def test_active_channel_review_cancel_failure_and_confirm(self):
        self.active_fixture()
        self.answer("1", str(self.choice_path), "n")
        self.assert_locator(self.candidate)
        with patch.object(self.install, "ensure_unit"), patch.object(self.install, "start_owned") as start:
            start.side_effect = host.HostError("offline")
            with self.assertRaisesRegex(host.HostError, "offline"):
                self.answer("1", str(self.choice_path), "y")
            self.assert_locator(self.candidate)
            start.side_effect = None
            self.answer("1", str(self.choice_path), "y")
            self.assert_locator(self.stable)
            host.write_json(self.choice_path, self.candidate.record())
            self.answer("1", str(self.choice_path), "n")
            self.assert_locator(self.stable)
            self.answer("1", str(self.choice_path), "y")
            self.assert_locator(self.candidate)
        self.stop.assert_not_called()

    def test_web_same_digest_review_and_confirmation(self):
        self.active_fixture()
        args = (None, self.candidate.sha256)
        preview = self.install.apply(*args, False, 30, True, self.stable)
        self.assert_locator(self.candidate)
        with self.assertRaisesRegex(host.HostError, "review changed"):
            self.install.apply(*args, True, 30, False, self.stable, "0" * 64)
        self.assert_locator(self.candidate)
        with patch.object(self.install, "health"):
            self.install.apply(*args, True, 30, False, self.stable, preview["review_digest"],
                               prepare_web={"operation_id": str(host.uuid.uuid4())})
        self.assert_locator(self.stable)
        self.stop.assert_not_called()

    def test_same_digest_offline_activation_retry(self):
        self.active_fixture()
        digest = self.candidate.sha256
        with patch.object(self.install, "health", side_effect=host.HostError("offline")):
            state = self.install.apply(None, digest, True, 30, release=self.stable,
                                       prepare_web={"operation_id": str(host.uuid.uuid4())})
        self.assertEqual(state["phase"], "prepared")
        self.assert_locator(self.candidate)
        self.choice_path.unlink()
        with patch.object(self.install, "available_port"), patch.object(self.install, "maintenance_idle"), \
                patch.object(self.install, "ensure_unit"), patch.object(self.install, "switch"), \
                patch.object(self.install, "start_owned") as start:
            start.side_effect = host.HostError("offline")
            with self.assertRaisesRegex(host.HostError, "offline"):
                self.install.apply(None, digest, True, 30)
            self.assert_locator(self.candidate)
            self.assertIsNotNone(self.install.pending_activation())
            self.answer("4", "1", "n")
            self.assertIn("Use option 4 to resume the pending update", self.output.getvalue())
            start.side_effect = None
            self.install.apply(None, digest, True, 30)
        self.assert_locator(self.stable)
        self.assertIsNone(self.install.pending_activation())
        self.stop.assert_called_once()

    def test_same_build_never_stages_or_drains(self):
        self.status.update(artifact=self.candidate.sha256, active_release=self.candidate.record())
        self.status["build"]["source_commit"] = SOURCE
        self.status.update(running_exact_artifact=False, service_state="inactive")
        self.answer("3")
        self.assertIn("Already installed", self.output.getvalue())
        self.assertNotIn("Already running", self.output.getvalue())
        self.status.update(running_exact_artifact=True, service_state="active")
        self.answer("3")
        self.assertIn("Already running", self.output.getvalue())
        self.assertEqual(self.api.downloads, 0)
        self.apply.assert_not_called()

    def test_upgrade_verifies_real_archive_and_resumes_offline_after_interrupt(self):
        with self.assertRaises(KeyboardInterrupt):
            self.answer("3", "yes", "yes")
        preview, apply = self.apply.call_args_list
        self.assertFalse(preview.args[0].exists())
        self.assertEqual(apply.args[5], self.candidate)
        self.assertRegex(apply.args[6], "^[a-f0-9]{64}$")
        self.assertEqual(host.read_transition(self.install.pending)["selected_release"], self.candidate.record())
        self.assertIn("Pending migrations: 1", self.output.getvalue())
        self.assertNotIn(self.candidate.sha256, self.output.getvalue())
        self.assertNotIn(self.status["installation"], self.output.getvalue())
        self.answer("4", "1", ":details", "n")
        self.assertIn(self.candidate.sha256, self.output.getvalue())
        self.assertEqual(self.api.downloads, 1)
        self.stop.assert_called_once()

    def test_cancel_before_and_after_staging(self):
        self.answer("3", "n")
        self.assertEqual(self.api.downloads, 0)
        self.assertIn(f"{self.candidate.size:,} bytes", self.output.getvalue())
        self.answer("3", "y", "n")
        self.assertIn("Use option 4 to review the staged release offline", self.output.getvalue())
        self.answer("4", "1", "n")
        self.assertEqual(self.api.downloads, 1)
        self.assertFalse(self.install.pending.exists())
        self.stop.assert_not_called()

    def test_no_provenance_requires_choice_and_no_channel_fallback(self):
        self.status["active_release"] = None
        self.answer("3", "")
        self.github.assert_not_called()
        self.answer("3", "1", "n")
        self.assertIn("Stable (full releases)", self.output.getvalue())
        self.api.items = self.api.items[1:]
        with self.assertRaisesRegex(ValueError, "No published stable"):
            self.answer("3", "1")
        self.assertEqual(self.api.downloads, 0)

    def test_pinned_newer_and_pending_are_preserved(self):
        self.current["tag"] = "v0.1.0-dev.11"
        with self.assertRaisesRegex(host.HostError, "not newer"):
            self.answer("3")
        self.status["last_transition"] = {"kind": "restore", "phase": "activation_pending"}
        with self.assertRaisesRegex(host.HostError, "pending"):
            self.answer("3")
        self.assertEqual(self.api.resolve_count, 1)
        self.apply.assert_not_called()

    def test_bad_download_and_active_drift_do_not_stage(self):
        self.api.data += b"bad"
        with self.assertRaisesRegex(ValueError, "byte count"):
            self.answer("3", "y")
        self.api.data = self.api.data[:-3]
        for index in (1, 2, 3):
            self.observe.side_effect = [self.status] * index + [dict(self.status, artifact="e" * 64)]
            with self.assertRaisesRegex(host.HostError, "changed"):
                self.answer("3", "y", "y")
            self.assertEqual(self.apply.call_count, int(index == 3))
        self.stop.assert_not_called()

    def test_runtime_only_and_busy(self):
        with patch.object(host.os, "geteuid", return_value=0), self.assertRaises(host.HostError):
            self.answer("3")
        self.status["operation_lock"] = "busy"
        with self.assertRaisesRegex(host.HostError, "busy"):
            self.answer("3")
        self.github.assert_not_called()


class TerminalTests(unittest.TestCase):
    def test_status_and_transfer_reviews_reserve_identities_for_details(self):
        site = str(host.uuid.uuid4())
        digest = "f" * 64
        status = {"artifact": digest, "installation": site, "service_state": "active",
                  "build": {"version": VERSION}, "unit": "example.service"}
        install = host.Installation(Path("/fixture"))
        menu = host.OperatorMenu(install, site)
        preview = {"review": {"management_address": "https://example.test/admin", "public_address": "https://example.test/",
                              "review_digest": digest, "site": site}, "effects": "Drain all writers."}
        for details in (False, True):
            with patch.object(menu, "observation", return_value=status), \
                    patch.object(menu, "call", return_value=preview), \
                    patch.object(menu, "field", return_value="/private/" + digest), \
                    patch("builtins.input", side_effect=["1", "a", ":details", "n"] if details else ["1", "a", "n"]), \
                    redirect_stdout(io.StringIO()) as out:
                host.terminal.show_status(status)
                menu.transfer()
            self.assertIn("https://example.test/admin", out.getvalue())
            self.assertIn("Drain all writers", out.getvalue())
            self.assertNotIn("example.service", out.getvalue())
            for value in (site, digest):
                self.assertEqual(value in out.getvalue(), details)

    def test_native_failure_explains_recovery_without_echoing_sensitive_stderr(self):
        install = host.Installation(Path("/fixture"))
        install.config = {"installation": "fixture", "port": 8080, "topology": "/topology", "environment": "/env"}
        install.human = True
        result = SimpleNamespace(returncode=1, stdout="", stderr="permission denied: postgres://user:private@db")
        with patch.object(install, "maintenance_idle"), patch.object(host.subprocess, "run", return_value=result), \
                self.assertRaisesRegex(host.HostError, "Database migration failed.*privileges.*Resume") as ctx:
            install.native(Path("/fixture/tree"), "migrate", "--force", capture=True)
        self.assertNotIn("private", str(ctx.exception))

    def test_plain_terminal_is_preserved_in_native_setup(self):
        install = host.Installation(Path("/fixture"))
        install.config = {"installation": "fixture", "port": 8080, "topology": "/topology", "environment": "/env"}
        for env, plain in (({"TERM": "xterm", "NO_COLOR": "1"}, True), ({"TERM": "dumb"}, True),
                           ({"TERM": "xterm"}, False)):
            with patch.dict(os.environ, env, clear=True), patch.object(install, "maintenance_idle"), patch.object(host, "run") as run:
                for command, interactive in (("achrix:setup", True), ("migrate", False)):
                    install.native(Path("/fixture/tree"), command, interactive=interactive)
                    argv = run.call_args.args[0]
                    for item in ("NO_COLOR=1", "CLICOLOR=0", "CLICOLOR_FORCE=0"):
                        self.assertEqual(item in argv, plain)

    def test_untrusted_native_status_fields_cannot_control_the_operator_terminal(self):
        valid = {"installation": "fixture", "service_state": "active", "artifact": "a" * 64}
        release_source.validate_runtime_status(valid, "fixture")
        for change in ({"service_state": "active\x1b[2J"}, {"artifact": []},
                       {"last_transition": {"kind": "apply", "phase": "verified\rhidden"}},
                       {"pending_transition": ["bogus"]}):
            with self.assertRaises(ValueError):
                release_source.validate_runtime_status({**valid, **change}, "fixture")

    def test_menu_retries_nested_input_without_replaying_an_operation(self):
        install = host.Installation(Path("/fixture"))
        menu = host.OperatorMenu(install)
        digest = "a" * 64
        answers = ["4", "wrong", "2", str(Path(__file__)), "", "invalid", ":back", "", digest, "typo", "n",
                   "4", "2", "", "", ":cancel", "7", "?", ":details", EOFError()]
        with patch.object(menu, "home"), patch.object(menu, "call", side_effect=lambda action: action()), \
                patch.object(install, "apply", return_value={"review_digest": digest}) as apply, \
                patch.object(install, "removal_plan", return_value={"effects": "retain data", "review_digest": digest}), \
                patch.object(install, "remove") as remove, patch("builtins.input", side_effect=answers), \
                redirect_stdout(io.StringIO()) as out:
            menu.run()
        self.assertEqual(apply.call_count, 2)
        for call in apply.call_args_list:
            self.assertEqual(call.args[:3], (Path(__file__), digest, False))
        remove.assert_not_called()
        self.assertIn("Terminal input ended", out.getvalue())
        self.assertIn("Review digest: " + digest, out.getvalue())
        self.assertNotIn('{"', out.getvalue())

    def test_cancel_during_retained_refresh_does_not_open_another_prompt(self):
        with patch.object(release_source, "pending_ingress_refresh", return_value={}), \
                patch.object(release_source, "resume_ingress_refresh") as resume, \
                patch.object(release_source, "observe_runtime") as observe, \
                patch("builtins.input", side_effect=["invalid", ":cancel"]), redirect_stdout(io.StringIO()), \
                self.assertRaises(EOFError):
            release_source.existing_management({}, FixtureGitHub())
        resume.assert_not_called()
        observe.assert_not_called()

    def test_site_selection_retries_and_back_does_not_run_setup(self):
        sites = [{"id": str(host.uuid.uuid4())} for _ in range(2)]
        install = host.Installation(Path("/fixture"))
        menu = host.OperatorMenu(install)
        with patch.object(menu, "home"), patch.object(menu, "call", side_effect=lambda action: action()), \
                patch.object(install, "topology", return_value={"sites": sites}), patch.object(install, "setup") as setup, \
                patch("builtins.input", side_effect=["1", ":back", "2", "wrong", "3", "2", "0"]), redirect_stdout(io.StringIO()):
            menu.run()
        setup.assert_not_called()
        self.assertEqual(menu.site, sites[1]["id"])

    def test_plain_output_and_nested_redaction(self):
        with patch.dict(release_source.os.environ, {"TERM": "xterm", "NO_COLOR": ""}), \
                redirect_stdout(io.StringIO()) as out, patch.object(out, "isatty", return_value=True):
            release_source.heading("Review")
            release_source.show_details({"nested": [{"password": "private-fixture", "cause": "postgres://private-fixture",
                                                     "effects": "retain data", "path": "/test\x1b[2J"}]})
            self.assertIn("NO_COLOR", release_source.host_environment())
        self.assertNotIn("private-fixture", out.getvalue())
        self.assertNotIn("\x1b", out.getvalue())
        self.assertIn("Effects: retain data", out.getvalue())

    def test_install_json_separates_child_output_and_human_prompts(self):
        script = """
import os, runpy, sys
entry = runpy.run_path("release-source.py")["main"]
def launch(*args):
    print("Human summary")
    os.write(1, b"Child progress\\n")
    return {"state": "fixture"}
entry.__globals__["launch_install"] = launch
sys.stdin.isatty = sys.stdout.isatty = sys.stderr.isatty = lambda: True
entry()
"""
        for options in ([], ["--json"]):
            result = subprocess.run([sys.executable, "-B", "-c", script, "install", "--channel", "development", *options],
                                    cwd=Path(__file__).parent, capture_output=True, check=True, text=True)
            human = result.stderr if options else result.stdout
            self.assertIn("Human summary", human)
            self.assertIn("Child progress", human)
            self.assertNotIn('"state"', human)
            if options:
                self.assertEqual(json.loads(result.stdout), {"state": "fixture"})


class ReleaseTests(unittest.TestCase):
    def test_retained_install_selection_does_not_switch_to_new_latest(self):
        api = FixtureGitHub()
        old = release_source.resolve(api, "development", "development-old", TARGET)
        state = {"selection": old.record()}
        self.assertEqual(release_source.installer_selection(api, "development", None, TARGET, state), old)
        with self.assertRaisesRegex(ValueError, "Retained installation uses"):
            release_source.installer_selection(api, "development", "development-current", TARGET, state)
        with self.assertRaisesRegex(ValueError, "Retained installation uses"):
            release_source.installer_selection(api, "stable", None, TARGET, state)
        api.asset = {**api.asset, "id": 82}
        api.asset_list = [api.asset]
        with self.assertRaisesRegex(ValueError, "identity has changed"):
            release_source.installer_selection(api, "development", None, TARGET, state)

    def test_installer_launcher_refuses_implicit_elevation_and_unadmitted_release(self):
        api = FixtureGitHub()
        with patch.object(release_source.os, "geteuid", return_value=1000), \
                patch.object(release_source.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "authorized root operator"):
                release_source.launch_install(api, "development", None)
            run.assert_not_called()
        # Exercise only the launcher decision/dispatch contract using mock
        # process execution; do not run any privileged coordinator.
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=None), \
                patch.object(release_source, "protected_root_directory"), \
                patch.object(release_source, "bootstrap", side_effect=ValueError("bad inventory")), \
                patch.object(release_source.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "bad inventory"):
                release_source.launch_install(api, "development", None)
            run.assert_not_called()

    def test_prepared_installation_is_managed_offline(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"installation": state["installation"], "service_state": "inactive"}
        api.resolve_count = 0
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source, "bootstrap") as bootstrap, \
                patch.object(release_source.subprocess, "run", side_effect=[
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0)]) as run, \
                patch("builtins.input", return_value="yes"), redirect_stdout(io.StringIO()):
            result = release_source.launch_install(api, "development", None)
        self.assertEqual(result["state"], "existing-installation")
        self.assertTrue(result["menu_opened"])
        self.assertFalse(result["release_downloaded"])
        self.assertEqual(api.resolve_count, 0)
        self.assertEqual(api.downloads, 0)
        bootstrap.assert_not_called()
        self.assertEqual([call.args[0][-1] for call in run.call_args_list], ["status", "menu"])
        for call in run.call_args_list:
            self.assertEqual(call.args[0][:4], ["runuser", "-u", "achrix", "--"])
            self.assertIn("-I", call.args[0])
            self.assertEqual(call.kwargs["env"]["XDG_RUNTIME_DIR"], "/run/user/1234")

    def test_existing_management_selects_active_helper_after_update(self):
        api = FixtureGitHub()
        initial = release_source.resolve(api, "development", None, TARGET)
        active = "b" * 64
        state = {"selection": initial.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"installation": state["installation"], "service_state": "active", "artifact": active}
        api.resolve_count = 0
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source, "bootstrap") as bootstrap, \
                patch.object(release_source.subprocess, "run", side_effect=[
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0)]) as run, \
                patch("builtins.input", return_value="yes"), redirect_stdout(io.StringIO()):
            result = release_source.launch_install(api, "stable", None)
        self.assertTrue(result["menu_opened"])
        self.assertFalse(result["release_downloaded"])
        self.assertEqual(api.resolve_count, 0)
        bootstrap.assert_not_called()
        helper = str(release_source.RUNTIME_HOME / "runtime" / "releases" / active / "tree" / "scripts" / "host-lifecycle.py")
        self.assertNotIn(helper, run.call_args_list[0].args[0])
        for call in run.call_args_list[1:]:
            self.assertIn(helper, call.args[0])
            self.assertEqual(call.args[0][:4], ["runuser", "-u", "achrix", "--"])

    def test_existing_preparation_rechecks_management_after_ingress_recovery(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True,
                 "installation": "fixture-installation", "ingress": "external",
                 "management_url": "https://site.test/management"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        status = {"installation": state["installation"], "service_state": "active",
                  "artifact": "a" * 64, "running_exact_artifact": True,
                  "owned_loopback_listener": True}
        first = release_source.unobserved_management("unreachable")
        second = {"state": "guest-management-verified", "http_status": 200,
                  "tls_verified": True, "administrator_login_verified": False}
        helper = Path("/fixture/active/host-lifecycle.py")
        api.resolve_count = 0
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "observe_runtime", return_value=(account, helper, helper, status)), \
                patch.object(release_source, "probe_runtime_management", side_effect=[first, second]) as probe, \
                patch.object(release_source, "run_verified_coordinator") as coordinator, \
                patch("builtins.input", return_value="no"), redirect_stdout(io.StringIO()):
            result = release_source.launch_install(api, "development", None)
            again = release_source.launch_install(api, "development", None)
        self.assertEqual(result["management_endpoint"], first)
        self.assertEqual(again["management_endpoint"], second)
        self.assertEqual(again["state"], "existing-installation")
        self.assertEqual(probe.call_count, 2)
        self.assertEqual(api.resolve_count, 0)
        coordinator.assert_not_called()

    def test_existing_management_reobserves_exact_active_identity(self):
        selection = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        state = {"selection": selection.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"installation": state["installation"], "service_state": "active", "artifact": "b" * 64}
        with patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source.subprocess, "run", side_effect=[
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0, stdout=json.dumps({**observed, "artifact": "c" * 64}).encode())]), \
                patch("builtins.input") as prompt:
            with self.assertRaisesRegex(ValueError, "changed while selecting"):
                release_source.existing_management(state)
        prompt.assert_not_called()

    def test_host_environment_retains_terminal_not_unrelated_caller_values(self):
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        with patch.dict(release_source.os.environ, {"TERM": "xterm-256color", "TERMINFO": "/fixture",
                                                    "UNRELATED": "fixture"}, clear=True):
            host = release_source.host_environment()
            runtime = release_source.runtime_environment(account)
        self.assertEqual(host["TERM"], "xterm-256color")
        self.assertEqual(runtime["TERM"], host["TERM"])
        self.assertNotIn("TERMINFO", host)
        self.assertNotIn("UNRELATED", runtime)

    def test_active_profile_hashes_are_diagnostic_only(self):
        selected = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        state = {"selection": selected.record(), "ingress": "direct"}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            profile = root / "ingress-profiles" / selected.sha256
            profile.mkdir(parents=True)
            files = {}
            for name in release_source.DIRECT_INGRESS_FILES:
                raw = name.encode()
                (profile / Path(name).name).write_bytes(raw)
                files[name] = hashlib.sha256(raw).hexdigest()
            # These unit tests do not provision or modify privileged host files.
            status = {"artifact": selected.sha256, "direct_profile_files": files}
            with patch.object(release_source, "INSTALLER_STATE", root / "installation.json"), \
                    patch.object(release_source, "protected_root_directory"), \
                    patch.object(release_source, "protected_root_artifact", side_effect=lambda path: path), \
                    patch.object(release_source.subprocess, "run") as run:
                self.assertEqual(release_source.observe_direct_profile(state, status)["state"], "profile-bytes-match")
                self.assertEqual(release_source.observe_direct_profile(state, {**status, "artifact": "c" * 64})["state"],
                                 "profile-bytes-match")
                updated = {**status, "artifact": "c" * 64,
                           "direct_profile_files": {name: "d" * 64 for name in files}}
                self.assertEqual(release_source.observe_direct_profile(state, updated)["state"], "profile-refresh-needed")
                self.assertEqual(release_source.observe_direct_profile(state, {"artifact": "c" * 64})["state"],
                                 "active-profile-unverified")
                self.assertEqual(release_source.observe_direct_profile(state, {"artifact": None})["state"],
                                 "no-active-artifact")
                (profile / "publication.js").unlink()
                self.assertEqual(release_source.observe_direct_profile(state, status)["state"], "protected-profile-unverified")
                run.assert_not_called()

    def test_release_locator_survives_unrelated_native_operation(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / NAME
            archive.write_bytes(api.data)
            install = host.Installation(root)
            install.releases.mkdir()
            install.storage.mkdir()
            with patch.object(host.release_module(), "native_build_info"):
                # Local admission remains valid, then an exact official
                # receipt can enrich the existing slot without restaging.
                _, build = install.stage(archive, selected.sha256)
                self.assertIsNone(install.active_release_locator(selected.sha256, build))
                install.stage(archive, selected.sha256, selected)
            host.write_json(install.last, {"kind": "capture", "candidate": selected.sha256})
            self.assertEqual(install.active_release_locator(selected.sha256, build), selected.record())
            self.assertIsNone(install.active_release_locator(selected.sha256, {**build, "version": "other"}))

    def test_exact_active_release_is_independently_resolved_not_latest(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", "development-old", TARGET)
        state = {"selection": selected.record()}
        status = {"artifact": selected.sha256, "operation_lock": "idle", "active_release": selected.record(),
                  "build": {"product": "achrix", "version": VERSION, "profile": "release",
                            "source_commit": SOURCE, "target": TARGET}}
        with patch.object(release_source, "host_target", return_value=TARGET):
            self.assertEqual(release_source.active_official_selection(api, state, status, "stable", None), selected)
            with self.assertRaisesRegex(ValueError, "settled"):
                release_source.active_official_selection(api, state, {**status, "operation_lock": "busy"}, "stable", None)
            with self.assertRaisesRegex(ValueError, "settled"):
                release_source.active_official_selection(api, state, {**status, "pending_transition": {"kind": "apply"}}, "stable", None)
            with self.assertRaisesRegex(ValueError, "differs"):
                release_source.active_official_selection(api, state, {**status, "artifact": "b" * 64}, "stable", None)
            api.asset = {**api.asset, "id": 82}
            api.asset_list = [api.asset]
            with self.assertRaisesRegex(ValueError, "identity changed"):
                release_source.active_official_selection(api, state, status, "stable", None)
        self.assertEqual(api.downloads, 0)

    def test_matching_direct_adapter_reopens_menu_without_network(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True, "ingress": "direct",
                 "direct_ingress_verified": True, "installation": "fixture"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"service_state": "active", "artifact": selected.sha256}
        helper = Path("/fixture/helper")
        with patch.object(release_source, "observe_runtime", return_value=(account, helper, helper, observed)), \
                patch.object(release_source, "observe_direct_profile", return_value={"state": "profile-bytes-match",
                                                                                     "profile_bytes_match": True}), \
                patch.object(release_source, "run_verified_coordinator") as refresh, \
                patch.object(release_source, "runtime_action") as menu, \
                patch("builtins.input", return_value="yes") as prompt, redirect_stdout(io.StringIO()):
            result = release_source.existing_management(state, api, "development", None)
        prompt.assert_called_once()
        refresh.assert_not_called()
        menu.assert_called_once_with(account, helper, "menu")
        self.assertTrue(result["menu_opened"])
        self.assertFalse(result["release_downloaded"])

    def test_pending_refresh_recovery_precedes_native_observation(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True, "ingress": "direct",
                 "direct_ingress_verified": True, "installation": "fixture",
                 "direct_activation": {"previous": {"phase": "configured"}}}
        recovered = {**state, "direct_activation": {"phase": "configured"}}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        helper = Path("/fixture/helper")
        events = []
        def resume(state):
            events.append("recover")
        def observe(state):
            events.append("native")
            self.assertEqual(state, recovered)
            return account, helper, helper, {"service_state": "active", "artifact": selected.sha256}
        with patch.object(release_source, "resume_ingress_refresh", side_effect=resume), \
                patch.object(release_source, "read_installer_state", return_value=recovered), \
                patch.object(release_source, "observe_runtime", side_effect=observe), \
                patch.object(release_source, "observe_direct_profile", return_value={"state": "profile-refresh-needed",
                                                                                     "profile_bytes_match": False}), \
                patch.object(release_source, "run_verified_coordinator") as refresh, \
                patch.object(release_source, "runtime_action"), \
                patch("builtins.input", side_effect=["yes", "no"]), redirect_stdout(io.StringIO()):
            result = release_source.existing_management(state, api, "development", None)
        self.assertEqual(events, ["recover", "native"])
        refresh.assert_not_called()
        self.assertFalse(result["release_downloaded"])

    def test_pending_resume_verifies_exact_root_tools_before_dispatch(self):
        selected = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        hashes = {name: "a" * 64 for name in release_source.INSTALLER_TOOLS}
        state = {"direct_activation": {"previous": {"phase": "configured"},
                                       "refresh_selection": selected.record(), "refresh_tools": hashes}}
        tools = Path("/protected/installer-tools-" + selected.sha256)
        with patch.object(release_source, "refresh_tools_path", return_value=tools), \
                patch.object(release_source, "protected_component_hashes", return_value=hashes) as verify, \
                patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
            release_source.resume_ingress_refresh(state)
            verify.assert_called_once_with(tools, release_source.INSTALLER_TOOLS)
            self.assertEqual(run.call_args.args[0], [sys.executable, "-I", tools / "install-host.py", "--resume-ingress"])
            verify.return_value = {**hashes, "scripts/install-host.py": "b" * 64}
            run.reset_mock()
            with self.assertRaisesRegex(ValueError, "tools changed"):
                release_source.resume_ingress_refresh(state)
            run.assert_not_called()

    def test_native_profile_observation_checks_actual_manifest_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp)
            records = {}
            for name in release_source.DIRECT_INGRESS_FILES:
                path = tree / name
                path.parent.mkdir(parents=True, exist_ok=True)
                data = name.encode()
                path.write_bytes(data)
                records[name] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
            (tree / "artifact.json").write_text(json.dumps({"files": records}))
            observed = host.Installation(tree).direct_profile_files(tree)
            self.assertEqual(observed, {name: record["sha256"] for name, record in records.items()})
            (tree / "profiles/nginx/publication.js").write_bytes(b"different fixture bytes")
            self.assertIsNone(host.Installation(tree).direct_profile_files(tree))

    def test_launcher_preserves_terminal_to_verified_coordinator(self):
        api = FixtureGitHub()
        api.timeout = 125.5
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.dict(release_source.os.environ, {"TERM": "xterm-256color", "TERMINFO": "/fixture"}, clear=True), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=None), \
                patch.object(release_source, "protected_root_directory"), \
                patch.object(release_source, "bootstrap", return_value={
                    "installer_helper": "/fixture/install-host.py", "receipt": "/fixture/receipt"}), \
                patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
            release_source.launch_install(api, "development", None)
        self.assertEqual(run.call_args.kwargs["env"]["TERM"], "xterm-256color")
        self.assertNotIn("TERMINFO", run.call_args.kwargs["env"])
        argv = run.call_args.args[0]
        self.assertEqual(argv[argv.index("--timeout") + 1], "125.5")

    def test_partial_installation_still_requires_exact_official_selection(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": False,
                 "installation": "fixture-installation"}
        api.resolve_count = 0
        api.asset = {**api.asset, "id": 82}
        api.asset_list = [api.asset]
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "existing_management") as management, \
                patch.object(release_source, "bootstrap") as bootstrap:
            with self.assertRaisesRegex(ValueError, "identity has changed"):
                release_source.launch_install(api, "development", None)
        self.assertEqual(api.resolve_count, 1)
        management.assert_not_called()
        bootstrap.assert_not_called()

    def test_existing_management_refuses_different_native_identity(self):
        selection = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        state = {"selection": selection.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        with patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(
                    returncode=0, stdout=b'{"installation":"different","service_state":"active"}')) as run, \
                patch("builtins.input") as prompt:
            with self.assertRaisesRegex(ValueError, "does not match"):
                release_source.existing_management(state)
        run.assert_called_once()
        prompt.assert_not_called()

    def test_launch_reports_observed_preparation_not_process_success(self):
        api = FixtureGitHub()
        selection = release_source.resolve(api, "development", None, TARGET)
        for retained, expected in ((None, "no-retained-preparation"),
                ({"selection": selection.record()}, "preparation-incomplete"),
                ({"selection": selection.record(), "native_prepared": True}, "native-prepared"),
                ({"selection": selection.record(), "native_prepared": True, "ingress": "direct"}, "direct-ingress-pending"),
                ({"selection": selection.record(), "native_prepared": True, "ingress": "direct",
                  "direct_ingress_verified": True}, "direct-ingress-observed")):
            with self.subTest(expected=expected), \
                    patch.object(release_source.os, "geteuid", return_value=0), \
                    patch.object(release_source, "host_target", return_value=TARGET), \
                    patch.object(release_source, "read_installer_state", side_effect=[None, retained]), \
                    patch.object(release_source, "protected_root_directory"), \
                    patch.object(release_source, "bootstrap", return_value={
                        "installer_helper": "/fixture/install-host.py", "receipt": "/fixture/receipt"}), \
                    patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(returncode=0)):
                result = release_source.launch_install(api, "development", None)
            self.assertEqual(result["state"], expected)
            self.assertIn("not proof", result["note"])

    def test_ingress_profile_exact_admission_and_retained_drift(self):
        extra = {name: name.encode() for name in release_source.DIRECT_INGRESS_FILES - FILES.keys()}
        with patch.dict(FILES, extra):
            api = FixtureGitHub()
            selection = release_source.resolve(api, "development", None, TARGET)
            with tempfile.TemporaryDirectory() as d:
                root = Path(d)
                archive = root / selection.name
                archive.write_bytes(api.data)
                # Component integrity tests use the actual current test UID.
                # The separate root-boundary test covers protected ancestors.
                with patch.object(release_source.os, "geteuid", return_value=0), \
                        patch.object(release_source, "protected_root_directory") as protected, \
                        patch.object(release_source, "protected_root_artifact", return_value=archive):
                    profile = release_source.admit_ingress_profile(archive, selection, root)
                    self.assertEqual(profile, root / "ingress-profiles" / selection.sha256)
                    expected = {Path(name).name: FILES[name] for name in release_source.DIRECT_INGRESS_FILES}
                    self.assertEqual({p.name: p.read_bytes() for p in profile.iterdir()}, expected)
                    inodes = {p.name: p.stat().st_ino for p in profile.iterdir()}
                    self.assertEqual(release_source.admit_ingress_profile(archive, selection, root), profile)
                    self.assertEqual({p.name: p.stat().st_ino for p in profile.iterdir()}, inodes)
                    missing = profile / "static-location.conf"
                    missing.unlink()
                    adapter = profile / "publication.js"
                    adapter.write_bytes(b"changed")
                    with self.assertRaisesRegex(ValueError, "ingress adapter differs"):
                        release_source.admit_ingress_profile(archive, selection, root)
                    self.assertFalse(missing.exists())
                    adapter.write_bytes(expected[adapter.name])
                    release_source.admit_ingress_profile(archive, selection, root)
                    self.assertEqual(missing.read_bytes(), expected[missing.name])
                    self.assertEqual(adapter.stat().st_ino, inodes[adapter.name])
                    protected.assert_any_call(root)
                    protected.assert_any_call(profile)

    def test_privileged_archive_cannot_be_a_link_or_writable(self):
        import os
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            real = root / "archive"
            real.write_bytes(b"fixture")
            real.chmod(0o600)
            alias = root / "alias"
            alias.symlink_to(real)
            with patch.object(release_source, "protected_root_directory"):
                with self.assertRaisesRegex(ValueError, "root-owned regular file"):
                    release_source.protected_root_artifact(alias)
                real.chmod(0o666)
                with self.assertRaisesRegex(ValueError, "root-owned regular file"):
                    release_source.protected_root_artifact(real)
                real.chmod(0o600)
                if os.getuid() != 0:
                    with self.assertRaisesRegex(ValueError, "root-owned regular file"):
                        release_source.protected_root_artifact(real)
                else:
                    self.assertEqual(release_source.protected_root_artifact(real), real)

    def test_ingress_profile_preserves_privileged_boundary(self):
        api = FixtureGitHub()
        selection = release_source.resolve(api, "development", None, TARGET)
        with patch.object(release_source.os, "geteuid", return_value=1000), \
                patch.object(release_source, "materialize_verified_files") as publish:
            with self.assertRaisesRegex(ValueError, "authorized root operator"):
                release_source.admit_ingress_profile(Path("/unused"), selection, Path("/unused"))
            publish.assert_not_called()
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            # A symlinked protected parent is never followed; this condition
            # is independent of the test process's UID.
            alias = root / "alias"
            target = root / "real"
            target.mkdir()
            alias.symlink_to(target)
            with patch.object(release_source.os, "geteuid", return_value=0), \
                    patch.object(release_source, "protected_root_artifact", return_value=Path("/unused")), \
                    patch.object(release_source, "materialize_verified_files") as publish:
                with self.assertRaisesRegex(ValueError, "canonical protected"):
                    release_source.admit_ingress_profile(Path("/unused"), selection, alias)
                publish.assert_not_called()

    def test_stable_development_and_explicit_tag(self):
        api = FixtureGitHub()
        stable = release_source.resolve(api, "stable", None, TARGET)
        self.assertEqual((stable.tag, stable.source_commit, stable.target), ("v0.1.0", SOURCE, TARGET))
        self.assertEqual(release_source.resolve(api, "development", None, TARGET).tag, "development-current")
        self.assertEqual(release_source.resolve(api, "development", "development-old", TARGET).release_id, 2)
        for channel, tag in (("stable", "development-old"), ("development", "v0.1.0"), ("development", "draft")):
            with self.assertRaisesRegex(ValueError, "No published"):
                release_source.resolve(api, channel, tag, TARGET)

    def test_no_fallback_on_missing_or_ambiguous_exact_candidate(self):
        api = FixtureGitHub()
        for target in ("aarch64-unknown-linux-gnu", TARGET):
            with self.subTest(target=target):
                api.asset_list = [] if target == TARGET else [api.asset]
                with self.assertRaisesRegex(ValueError, "found 0"):
                    release_source.resolve(api, "stable", None, target)
        api.asset_list = [api.asset, {**api.asset, "id": 82}]
        with self.assertRaisesRegex(ValueError, "found 2"):
            release_source.resolve(api, "stable", None, TARGET)
        api.asset_list = [api.asset]
        api.source = "b" * 40
        with self.assertRaisesRegex(ValueError, "found 0"):
            release_source.resolve(api, "stable", None, TARGET)

    def test_missing_digest_and_debug_build(self):
        api = FixtureGitHub()
        api.asset["digest"] = None
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            release_source.resolve(api, "stable", None, TARGET)
        api = FixtureGitHub(archive_bytes(profile="debug"))
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaisesRegex(ValueError, "profile differs"):
                release_source.fetch(api, choice, Path(d))
            self.assertFalse((Path(d) / NAME).exists())

    def test_exact_download_and_idempotent_receipt(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            path = Path(d)
            result = release_source.fetch(api, choice, path)
            self.assertEqual(Path(result["artifact"]).read_bytes(), api.data)
            self.assertEqual(json.loads(Path(result["receipt"]).read_text()), choice.record())
            self.assertEqual(api.downloads, 1)
            Path(result["receipt"]).unlink()
            self.assertEqual(release_source.fetch(api, choice, path), result)
            self.assertEqual(api.downloads, 1)
            self.assertEqual(release_source.fetch(api, choice, path), result)
            self.assertEqual(api.downloads, 1)
            Path(result["artifact"]).write_bytes(b"other")
            with self.assertRaisesRegex(ValueError, "byte count"):
                release_source.fetch(api, choice, path)
            self.assertEqual(Path(result["artifact"]).read_bytes(), b"other")

    def test_failed_transport_never_admits_file(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        for payload in (api.data[:-1], api.data + b"x", b"x" * len(api.data)):
            api.data = payload
            with tempfile.TemporaryDirectory() as d:
                path = Path(d)
                with self.assertRaisesRegex(ValueError, "official asset"):
                    release_source.fetch(api, choice, path)
                self.assertFalse((path / NAME).exists())
                self.assertEqual(list(path.iterdir()), [])

    def test_manifest_identity_not_just_filename(self):
        for field, value in (("source_commit", SOURCE[:12] + "b" * 28), ("target", "other"), ("version", "0.2.0")):
            api = FixtureGitHub(archive_bytes(**{field: value}))
            choice = release_source.resolve(api, "stable", None, TARGET)
            with self.subTest(field=field), tempfile.TemporaryDirectory() as d:
                with self.assertRaisesRegex(ValueError, "manifest"):
                    release_source.fetch(api, choice, Path(d))
                self.assertFalse((Path(d) / NAME).exists())

    def test_reobserve_exact_release_after_download(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        original = api.download

        def changed(asset_id):
            stream = original(asset_id)
            api.asset["id"] = 82
            return stream

        api.download = changed
        with tempfile.TemporaryDirectory() as d:
            path = Path(d)
            with self.assertRaisesRegex(ValueError, "identity changed"):
                release_source.fetch(api, choice, path)
            self.assertFalse((path / (NAME + ".release.json")).exists())
            self.assertFalse((path / NAME).exists())

    def test_pagination_and_tag_resolution_transport(self):
        api = release_source.GitHub(1)
        with patch.object(api, "metadata", side_effect=[list(range(100)), [100]]) as metadata:
            self.assertEqual(list(api.assets(1)), list(range(101)))
            self.assertEqual(metadata.call_args_list[-1].args[0], "/releases/1/assets?per_page=100&page=2")
        tag_object = "b" * 40
        with patch.object(api, "metadata", side_effect=[
            {"ref": "refs/tags/development/test", "object": {"sha": tag_object, "type": "tag"}},
            {"sha": tag_object, "object": {"sha": SOURCE, "type": "commit"}}
        ]) as metadata:
            self.assertEqual(api.commit("development/test"), SOURCE)
            self.assertEqual(metadata.call_args_list[0].args[0], "/git/ref/tags/development/test")
            self.assertEqual(metadata.call_args_list[1].args[0], "/git/tags/" + tag_object)
        with patch.object(api, "metadata", return_value={
            "ref": "refs/heads/development/test", "object": {"sha": SOURCE, "type": "commit"}
        }):
            with self.assertRaisesRegex(ValueError, "tag reference differs"):
                api.commit("development/test")
        with patch.object(api, "metadata", return_value={
            "ref": "refs/tags/v0.1.0", "object": {"sha": SOURCE, "type": "commit"}
        }):
            self.assertEqual(api.commit("v0.1.0"), SOURCE)
        with patch.object(api, "metadata", side_effect=[
            [{"prerelease": False}] * 100,
            [{"prerelease": True, "draft": False}]
        ]) as metadata:
            self.assertEqual(len(api.releases("development", None)), 1)
            self.assertEqual(metadata.call_count, 2)

    def test_local_receipt_handoff_and_existing_local_workflow(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.fetch(api, choice, root)
            receipt = Path(result["receipt"])
            archive, sha, selected = host.selected_artifact(None, None, receipt)
            self.assertEqual(archive, Path(result["artifact"]))
            self.assertEqual(sha, choice.sha256)
            self.assertEqual(selected.record(), choice.record())
            self.assertEqual(host.selected_artifact(archive, sha, None), (archive, sha, None))
            self.assertEqual(host.selected_artifact(root / "moved.tar.gz", None, receipt)[0],
                             root / "moved.tar.gz")
            with self.assertRaisesRegex(host.HostError, "Choose either"):
                host.selected_artifact(archive, sha, receipt)
            with self.assertRaisesRegex(host.HostError, "Choose --artifact"):
                host.selected_artifact(None, sha, None)
            record = choice.record()
            receipt.write_text(json.dumps({**record, "repository": "other/repo"}))
            with self.assertRaisesRegex(ValueError, "Unrecognized"):
                host.selected_artifact(None, None, receipt)
            receipt.write_text(json.dumps({**record, "name": "../other.tar.gz"}))
            with self.assertRaisesRegex(ValueError, "inconsistent"):
                host.selected_artifact(None, None, receipt)

    def test_receipt_build_mismatch_before_native_execution(self):
        api = FixtureGitHub(archive_bytes(profile="debug"))
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            archive = root / NAME
            archive.write_bytes(api.data)
            install = host.Installation(root)
            install.releases.mkdir()
            install.storage.mkdir()
            with patch.object(host, "run") as run:
                with self.assertRaisesRegex(ValueError, "profile differs"):
                    install.stage(archive, choice.sha256, choice)
                run.assert_not_called()
            self.assertEqual(list(install.releases.iterdir()), [])

    def test_probe_reports_absent_tools_without_mutation(self):
        with patch.object(host.shutil, "which", return_value=None), patch.object(host.subprocess, "run") as run:
            result = host.probe_host(1)
            self.assertTrue(all(item["state"] == "missing" for item in result["tools"].values()))
            self.assertEqual(result["user_manager"]["state"], "missing")
            self.assertEqual(result["linger"]["state"], "missing")
            run.assert_not_called()

    def test_standalone_bootstrap_entry_has_no_sibling_dependency(self):
        with tempfile.TemporaryDirectory() as d:
            standalone = Path(d) / "achrix-install.py"
            standalone.write_bytes(Path(release_source.__file__).read_bytes())
            output = subprocess.run([sys.executable, "-I", standalone, "bootstrap", "--help"],
                                    cwd=d, text=True, capture_output=True, check=True).stdout
            self.assertIn("--output-dir", output)
            self.assertIn("--channel", output)
            self.assertEqual(list(Path(d).iterdir()), [standalone])

    def test_bootstrap_exact_tools_and_partial_reentry(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.bootstrap(api, choice, root)
            self.assertFalse(result["host_effects"])
            tools = Path(result["tools"])
            self.assertEqual(tools.parent, root)
            self.assertEqual(Path(result["host_helper"]), tools / "host-lifecycle.py")
            expected = {Path(name).name: FILES[name] for name in release_source.BOOTSTRAP_TOOLS}
            self.assertEqual({p.name: p.read_bytes() for p in tools.iterdir()}, expected)
            self.assertFalse((tools / "achrix").exists())
            self.assertEqual(api.downloads, 1)
            inodes = {p.name: p.stat().st_ino for p in tools.iterdir()}
            self.assertEqual(release_source.bootstrap(api, choice, root), result)
            self.assertEqual({p.name: p.stat().st_ino for p in tools.iterdir()}, inodes)
            # A lost acknowledgement after partial materialization recovers
            # the exact missing file without downloading or replacing others.
            missing = tools / "host-lifecycle.py"
            missing.unlink()
            self.assertEqual(release_source.bootstrap(api, choice, root), result)
            self.assertEqual(api.downloads, 1)
            for name in expected:
                self.assertEqual((tools / name).read_bytes(), expected[name])
                if name != missing.name:
                    self.assertEqual((tools / name).stat().st_ino, inodes[name])

    def test_installer_preparation_is_exact_and_nonexecuting(self):
        extra = {name: name.encode() for name in release_source.INSTALLER_TOOLS - release_source.BOOTSTRAP_TOOLS}
        with patch.dict(FILES, extra):
            api = FixtureGitHub()
            choice = release_source.resolve(api, "stable", None, TARGET)
            with tempfile.TemporaryDirectory() as d:
                root = Path(d)
                with patch.object(subprocess, "run") as run:
                    result = release_source.bootstrap(api, choice, root, installer=True)
                    run.assert_not_called()
                self.assertFalse(result["host_effects"])
                tools = Path(result["tools"])
                self.assertEqual(Path(result["installer_helper"]), tools / "install-host.py")
                self.assertEqual({p.name: p.read_bytes() for p in tools.iterdir()},
                                 {Path(name).name: FILES[name] for name in release_source.INSTALLER_TOOLS})
                self.assertEqual(release_source.bootstrap(api, choice, root, installer=True), result)
                plain = release_source.bootstrap(api, choice, root)
                self.assertNotEqual(plain["tools"], result["tools"])
                self.assertEqual(api.downloads, 1)
                (tools / "install-host.py").write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "tool differs"):
                    release_source.bootstrap(api, choice, root, installer=True)

    def test_existing_release_bootstrap_remains_usable_without_installer(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.assertFalse(release_source.bootstrap(api, choice, root)["host_effects"])
            with self.assertRaisesRegex(ValueError, "Required bootstrap tools missing"):
                release_source.bootstrap(api, choice, root, installer=True)
            self.assertFalse((root / ("installer-tools-" + choice.sha256)).exists())

    def test_bootstrap_retained_drift_and_unknown_inventory(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.bootstrap(api, choice, root)
            tools = Path(result["tools"])
            helper = tools / "host-lifecycle.py"
            missing = tools / "release-source.py"
            missing.unlink()
            helper.write_bytes(b"unrelated retained content")
            with self.assertRaisesRegex(ValueError, "tool differs"):
                release_source.bootstrap(api, choice, root)
            self.assertFalse(missing.exists())
            self.assertEqual(helper.read_bytes(), b"unrelated retained content")
            helper.write_bytes(FILES["scripts/host-lifecycle.py"])
            (tools / "unrelated").write_text("keep")
            with self.assertRaisesRegex(ValueError, "inventory"):
                release_source.bootstrap(api, choice, root)
            self.assertEqual((tools / "unrelated").read_text(), "keep")
            self.assertFalse(missing.exists())
            (tools / "unrelated").unlink()
            missing.symlink_to(helper)
            with self.assertRaisesRegex(ValueError, "Unexpected retained bootstrap tool"):
                release_source.bootstrap(api, choice, root)
            self.assertTrue(missing.is_symlink())

    def test_bootstrap_missing_tool_and_non_tool_component_verification(self):
        # An incomplete tool inventory can be inspected for its exact bytes,
        # but cannot be admitted as a working operator bootstrap.
        old = FILES.pop("scripts/host-lifecycle.py")
        try:
            api = FixtureGitHub()
        finally:
            FILES["scripts/host-lifecycle.py"] = old
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            with self.assertRaisesRegex(ValueError, "Required bootstrap tools missing"):
                release_source.bootstrap(api, choice, root)
            self.assertFalse((root / ("tools-" + choice.sha256)).exists())
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.fetch(api, choice, root)
            archive = Path(result["artifact"])
            archive.write_bytes(b"changed artifact")
            with self.assertRaisesRegex(ValueError, "byte count"):
                release_source.bootstrap(api, choice, root)
            self.assertFalse((root / ("tools-" + choice.sha256)).exists())

    def test_https_redirect_policy(self):
        handler = release_source.HttpsRedirect()
        with self.assertRaisesRegex(ValueError, "outside HTTPS"):
            handler.redirect_request(None, None, 302, "", {}, "http://example.test/")


if __name__ == "__main__":
    unittest.main()
