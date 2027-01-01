#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""First-use coordinator checks and explicitly opted-in disposable host fixtures."""
import base64
import copy
import hashlib
import importlib.util
import json
import os
import pwd
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
import unittest
import warnings
from unittest.mock import patch
from contextlib import redirect_stdout
from io import StringIO
from types import SimpleNamespace

spec = importlib.util.spec_from_file_location('install_host', Path(__file__).with_name('install-host.py'))
installer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(installer)


class RuntimePublicationTests(unittest.TestCase):
    def test_retry_after_partial_write_and_after_link(self):
        with tempfile.TemporaryDirectory() as root:
            target = Path(root) / "runtime.env"
            stage = installer.runtime_stage(target)
            raw = b"APP_KEY=original"
            def publish(data, size=None):
                args = [sys.executable, "-IB", "-c", installer.USER_FILE, target, stage,
                        str(len(data) if size is None else size)]
                return subprocess.run(args,
                                      input=data, capture_output=True, env={**os.environ, "HOME": root})
            self.assertNotEqual(publish(raw[:5], len(raw)).returncode, 0)
            self.assertFalse(target.exists())
            self.assertNotEqual(publish(b"unknown").returncode, 0)
            self.assertEqual(stage.read_bytes(), raw[:5])
            publish(raw).check_returncode()
            self.assertFalse(stage.exists())
            os.link(target, stage)
            self.assertNotEqual(publish(raw + b"extra").returncode, 0)
            self.assertEqual(target.read_bytes(), raw)
            publish(raw).check_returncode()
            self.assertFalse(stage.exists())
            self.assertEqual(target.read_bytes(), raw)


class FullUninstallTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.home, self.state_dir = root / "achrix", root / "protected"
        self.state_dir.mkdir()
        self.path = self.state_dir / "installation.json"
        self.tool = self.state_dir / "install-host.py"
        self.tool.write_bytes(b"fixture")
        self.backup = root / "backup"
        self.backup.write_bytes(b"independent")
        self.selection = installer.source.Selection(
            "development", "fixture", 1, 2, "achrix-0.1.0-bbbbbbbbbbbb-x86_64-release.tar.gz",
            "x86_64", "0.1.0", "b" * 40, "a" * 64, 123)
        self.state = {"installation": "12345678-1234-4234-8234-123456789012",
                      "site": "02345678-1234-4234-8234-123456789012",
                      "selection": self.selection.record(), "database": "remote", "ingress": "external"}
        self.account = SimpleNamespace(pw_name=installer.USER, pw_uid=os.getuid() or 987,
                                       pw_dir=str(self.home), pw_shell="/usr/sbin/nologin",
                                       pw_gecos="AChrix installation " + self.state["installation"])
        def mock(owner, name, **options):
            handle = patch.object(owner, name, **options)
            self.addCleanup(handle.stop)
            return handle.start()
        mock(installer, "HOME", new=self.home)
        mock(installer, "STATE", new=self.state_dir)
        mock(installer.source, "INSTALLER_STATE", new=self.path)
        mock(installer.os, "geteuid", return_value=0)
        mock(installer.sys.stdin, "isatty", return_value=True)
        mock(installer.sys.stdout, "isatty", return_value=True)
        mock(installer.source, "protected_root_directory")
        mock(installer.source, "protected_root_artifact")
        mock(installer.source, "validate_runtime_account")
        self.files = mock(installer, "operator_files", create=True, return_value=[self.tool])
        self.lock = mock(installer, "state_lock")
        self.lock.return_value.__enter__.return_value = self.path
        mock(installer, "read_state", side_effect=lambda path: json.loads(path.read_text()))
        self.lookup = mock(installer.pwd, "getpwnam", side_effect=KeyError)
        mock(installer.pwd, "getpwall", return_value=[self.account])
        self.stop = mock(installer, "stop_runtime")
        self.execute = mock(installer, "execute", side_effect=AssertionError("unexpected host effect"))
        self.admin = mock(installer, "pg_admin", side_effect=AssertionError("unexpected SQL"))
        self.native = mock(installer, "user_run", side_effect=AssertionError("unexpected native command"))
        mock(installer.subprocess, "run", side_effect=AssertionError("real subprocess forbidden"))
        self.save()

    def save(self):
        installer.atomic_json(self.path, self.state)

    def invoke(self, *answers):
        output = StringIO()
        with redirect_stdout(output), patch.object(output, "isatty", return_value=True), \
                patch("builtins.input", side_effect=answers):
            installer.purge_installation()
        return output.getvalue()

    def prepare_home(self):
        self.home.mkdir(mode=0o700)
        self.lookup.side_effect = None
        self.lookup.return_value = self.account
        if os.getuid() == 0:
            os.chown(self.home, self.account.pw_uid, -1)

    def test_interrupted_state_replace_reconciles_only_reserved_file(self):
        original = self.path.read_bytes()
        with patch.object(os, "replace", side_effect=OSError("interrupted")), self.assertRaises(OSError):
            installer.atomic_json(self.path, {"pending_environment": "secret"})
        stage = self.path.with_name(".installation.json.achrix-pending")
        self.assertIn(b"secret", stage.read_bytes())
        self.assertEqual(self.path.read_bytes(), original)
        unknown = self.state_dir / ".pending-unowned"
        unknown.write_bytes(b"keep")
        with self.assertRaisesRegex(ValueError, "Unidentified pending"):
            installer.source.finish_uninstall({})
        self.assertEqual(unknown.read_bytes(), b"keep")
        unknown.unlink()
        installer.source.finish_uninstall({})
        self.assertFalse(stage.exists())
        self.assertFalse(self.path.exists())

    def test_state_stage_refuses_alias(self):
        stage = self.path.with_name(".installation.json.achrix-pending")
        stage.symlink_to(self.backup)
        with self.assertRaisesRegex(ValueError, "Unsafe protected"):
            self.save()
        self.assertTrue(stage.is_symlink())
        self.assertEqual(self.backup.read_bytes(), b"independent")

    def test_runtime_purge_reconciles_partial_and_linked_credentials(self):
        raw = b"APP_KEY=credential"
        self.state.update(topology_digest="a" * 64, pending_environment=base64.b64encode(raw).decode(),
                          environment_digest=hashlib.sha256(raw).hexdigest())
        target = self.home / "config/runtime.env"
        stage = installer.runtime_stage(target)
        for linked in (False, True):
            target.parent.mkdir(parents=True, mode=0o700)
            stage.write_bytes(raw if linked else raw[:6])
            stage.chmod(0o600)
            if linked:
                os.link(stage, target)
            unknown = stage.with_suffix(".achrix-pending-extra")
            unknown.write_bytes(b"keep")
            with self.assertRaisesRegex(installer.InstallError, "Unrecognized entry"):
                installer.runtime_inventory(self.state, os.getuid())
            self.assertEqual(unknown.read_bytes(), b"keep")
            unknown.unlink()
            reviewed = installer.runtime_inventory(self.state, os.getuid())
            self.assertIn(str(stage), reviewed)
            installer.runtime_inventory(self.state, os.getuid(), reviewed=reviewed, remove=True)
            self.assertFalse(self.home.exists())

    def test_partial_before_account_refusal_and_exact_confirmation(self):
        original = self.path.read_bytes()
        for refusal in ("", "cancel", EOFError, KeyboardInterrupt):
            with self.assertRaises(installer.InstallCancelled):
                self.invoke(refusal)
            self.assertEqual(self.path.read_bytes(), original)
            self.assertTrue(self.tool.exists())
        output = self.invoke("uninstall", ":details", "UNINSTALL")
        self.assertIn("Confirmation does not match", output)
        self.assertIn(str(self.tool), output)
        self.assertFalse(self.path.exists())
        self.assertFalse(self.tool.exists())
        self.assertEqual(self.backup.read_bytes(), b"independent")
        self.execute.assert_not_called()
        self.admin.assert_not_called()
        self.lock.assert_called_with()

    def test_unowned_account_and_changed_operator_refused_before_effect(self):
        self.prepare_home()
        self.account.pw_gecos = "somebody else"
        with self.assertRaisesRegex(installer.InstallError, "identity"):
            self.invoke()
        self.lookup.side_effect = KeyError
        self.home.rmdir()
        def replace(prompt):
            self.tool.write_bytes(b"changed")
            return "UNINSTALL"
        with redirect_stdout(StringIO()) as output, patch.object(output, "isatty", return_value=True), \
                patch("builtins.input", side_effect=replace), self.assertRaisesRegex(installer.InstallError, "changed"):
            installer.purge_installation()
        self.assertNotIn("purge", json.loads(self.path.read_text()))
        self.execute.assert_not_called()

    def test_no_traversal_or_backup_adoption(self):
        self.prepare_home()
        self.state["topology_digest"] = "d" * 64
        self.save()
        for name in ("media", "backups"):
            path = self.home / name
            path.symlink_to(self.backup)
            with self.assertRaises(installer.InstallError):
                self.invoke()
            path.unlink()
        with patch.object(installer.source, "mount_id", side_effect=[1, 2]), self.assertRaisesRegex(
                installer.InstallError, "mount"):
            self.invoke()
        self.assertEqual(self.backup.read_bytes(), b"independent")
        self.assertNotIn("purge", json.loads(self.path.read_text()))

    def prepare_native(self):
        self.prepare_home()
        self.state.update(native_prepared=True, topology_digest=hashlib.sha256(b"topology").hexdigest(),
                          environment_digest=hashlib.sha256(b"secret").hexdigest())
        self.save()
        runtime = self.home / "runtime"
        for directory in (runtime, runtime / "storage", runtime / "releases", self.home / "publication"):
            directory.mkdir(mode=0o700)
        for disk in ("private", "public"):
            (runtime / "storage/app" / disk).mkdir(mode=0o700, parents=True)
        tools = self.home / "downloads" / ("tools-" + self.selection.sha256)
        tools.mkdir(mode=0o700, parents=True)
        for name in installer.source.BOOTSTRAP_TOOLS:
            protected = self.state_dir / Path(name).name
            protected.write_bytes(b"fixture")
            self.files.return_value.append(protected)
            (tools / protected.name).write_bytes(b"fixture")
        (self.home / "config").mkdir(mode=0o700)
        (self.home / "config/topology.json").write_bytes(b"topology")
        (self.home / "config/runtime.env").write_bytes(b"secret")
        (self.home / "publication/.achrix-publication-owner").write_text(self.state["site"] + "\n")
        (self.home / "publication/current").symlink_to(self.backup)
        (runtime / "host.json").write_text(json.dumps({
            "installation": self.state["installation"], "topology": str(self.home / "config/topology.json"),
            "environment": str(self.home / "config/runtime.env")}))
        if os.getuid() == 0:
            for path in self.home.rglob("*"):
                os.chown(path, self.account.pw_uid, -1, follow_symlinks=False)
        return runtime

    def test_purge_retry_reconciles_only_native_write_under_original_lock(self):
        runtime = self.prepare_native()
        lock = runtime / ".host.lock"
        lock.touch(mode=0o600)
        uid = self.account.pw_uid
        if os.getuid() == 0:
            os.chown(lock, uid, -1)
        before = installer.runtime_inventory(self.state, uid)
        scratch = runtime / installer.source.native_scratch_names(lock.stat())[0]
        scratch.touch(mode=0o600)
        scratch.write_bytes(b'{"kind":"remo')
        if os.getuid() == 0:
            os.chown(scratch, uid, -1)
        with self.assertRaisesRegex(installer.InstallError, "Reviewed object changed"):
            installer.runtime_inventory(self.state, uid, reviewed=before)
        self.state["purge"] = {"phase": "native"}
        current = installer.runtime_inventory(self.state, uid, reviewed=before)
        self.assertIn(str(scratch), current)
        self.assertTrue(scratch.exists())
        scratch.chmod(0o644)
        with self.assertRaisesRegex(installer.InstallError, "Unsafe pending"):
            installer.runtime_inventory(self.state, uid, reviewed=before)
        scratch.unlink()
        lock.rename(self.home.parent / "original-lock")
        lock.touch(mode=0o600)
        if os.getuid() == 0:
            os.chown(lock, uid, -1)
        with self.assertRaisesRegex(installer.InstallError, "Reviewed object changed"):
            installer.runtime_inventory(self.state, uid, reviewed=before)

    def test_first_apply_uninstall_pins_reviewed_receipt(self):
        runtime = self.prepare_native()
        pending = runtime / "transition.json"
        record = {"kind": "apply", "phase": "migrating", "candidate": self.selection.sha256,
                  "selected_release": self.selection.record()}
        pending.write_text(json.dumps(record))
        if os.getuid() == 0:
            os.chown(pending, self.account.pw_uid, -1)
        with self.assertRaises(installer.InstallError):
            self.invoke()
        del self.state["native_prepared"]
        self.save()
        pending.write_text(json.dumps({**record, "candidate": "c" * 64}))
        with self.assertRaises(installer.InstallError):
            self.invoke()
        self.native.assert_not_called()
        pending.write_text(json.dumps(record))
        digest = hashlib.sha256(pending.read_bytes()).hexdigest()
        def native(account, argv, **kwargs):
            self.assertEqual(argv[-3], digest)
            if argv[-1] == "remove":
                raise InterruptedError
        self.native.side_effect = native
        with self.assertRaises(InterruptedError):
            self.invoke("UNINSTALL")
        pending.write_text(json.dumps({**record, "phase": "switching"}))
        with self.assertRaisesRegex(installer.InstallError, "transition changed"):
            self.invoke("UNINSTALL")

    def test_native_preview_failure_precedes_confirmation_and_checkpoint(self):
        self.prepare_native()
        self.native.side_effect = installer.InstallError("invalid native receipt")
        with self.assertRaisesRegex(installer.InstallError, "invalid native receipt"):
            self.invoke()
        self.assertEqual(self.native.call_args.args[1][-1], "preview")
        self.assertNotIn("purge", json.loads(self.path.read_text()))
        self.stop.assert_not_called()

    def test_native_retry_checks_only_surviving_reviewed_slots(self):
        runtime = self.prepare_native()
        first, second = (runtime / "releases" / (letter * 64) for letter in "ab")
        for slot in (first, second):
            slot.mkdir(mode=0o700)
            if os.getuid() == 0:
                os.chown(slot, self.account.pw_uid, -1)
        def native(account, argv, **kwargs):
            if argv[-1] == "preview":
                self.assertEqual(set(json.loads(argv[-2])), {first.name, second.name})
                return
            if first.exists():
                first.rmdir()
                raise InterruptedError
            meta = second.stat()
            self.assertEqual(json.loads(argv[-2]), {second.name: [meta.st_dev, meta.st_ino]})
            second.rmdir()
        self.native.side_effect = native
        with self.assertRaises(InterruptedError):
            self.invoke("UNINSTALL")
        self.assertIn(str(first), json.loads(self.path.read_text())["purge"]["runtime"])
        self.stop.side_effect = InterruptedError
        with self.assertRaises(InterruptedError):
            self.invoke("UNINSTALL")
        self.assertEqual(json.loads(self.path.read_text())["purge"]["phase"], "databases")
        self.assertFalse(second.exists())

    def test_complete_native_removal_and_retry_after_lost_userdel_ack(self):
        self.prepare_native()
        def native(account, argv, **kwargs):
            self.assertIs(account, self.account)
            self.assertIn("host.remove(", argv[3])
            self.assertTrue(self.tool.exists())
        self.native.side_effect = native
        def delete(argv):
            self.assertEqual(argv, ["userdel", installer.USER])
            self.assertFalse(self.home.exists())
            self.lookup.side_effect = KeyError
            raise OSError("lost response")
        self.execute.side_effect = delete
        with self.assertRaisesRegex(OSError, "lost response"):
            self.invoke("UNINSTALL")
        self.assertEqual(json.loads(self.path.read_text())["purge"]["phase"], "account")
        self.assertTrue(self.tool.exists())
        self.invoke("UNINSTALL")
        self.assertFalse(self.path.exists())
        self.assertFalse(self.tool.exists())
        self.assertEqual(self.backup.read_bytes(), b"independent")
        self.assertEqual([call.args[1][-1] for call in self.native.call_args_list],
                         ["preview", "preview", "remove"])
        self.execute.assert_called_once()
        self.admin.assert_not_called()

    def test_terminal_and_root_are_required_before_lock(self):
        with patch.object(installer.os, "geteuid", return_value=123), self.assertRaises(installer.InstallError):
            self.invoke("UNINSTALL")
        with patch.object(installer.sys.stdin, "isatty", return_value=False), self.assertRaises(installer.InstallError):
            self.invoke("UNINSTALL")
        self.lock.assert_not_called()

    def test_marker_and_capture_drift_stop_before_native_effects(self):
        self.prepare_home()
        self.state["topology_digest"] = "d" * 64
        self.save()
        private = self.home / "private"
        private.mkdir(mode=0o700)
        marker = private / ".achrix-site-owner"
        marker.write_text("unrelated\n")
        if os.getuid() == 0:
            for path in (private, marker):
                os.chown(path, self.account.pw_uid, -1)
        with self.assertRaisesRegex(installer.InstallError, "ownership"):
            self.invoke()
        marker.write_text(self.state["site"] + "\n")
        storage = self.home / "runtime/storage"
        storage.mkdir(mode=0o700, parents=True)
        capture = storage / "external"
        capture.write_bytes(b"PK\x03\x04backup")
        if os.getuid() == 0:
            for path in (storage.parent, storage, capture):
                os.chown(path, self.account.pw_uid, -1)
        with self.assertRaisesRegex(installer.InstallError, "Unrecognized entry.*external"):
            self.invoke()
        self.assertTrue(capture.exists())
        self.native.assert_not_called()
        self.assertNotIn("purge", json.loads(self.path.read_text()))

    def test_owned_site_roots_do_not_authorize_independent_backups(self):
        self.prepare_home()
        self.state["topology_digest"] = "d" * 64
        self.save()
        for folder, marker in (("private", ".achrix-site-owner"), ("publication", ".achrix-publication-owner")):
            root = self.home / folder
            root.mkdir(mode=0o700)
            (root / marker).write_text(self.state["site"] + "\n")
            backup = root / "snapshot"
            backup.write_bytes(b"PGDMP")
            if os.getuid() == 0:
                for path in (root, root / marker, backup):
                    os.chown(path, self.account.pw_uid, -1)
            with self.assertRaisesRegex(installer.InstallError, "Unrecognized entry.*snapshot"):
                self.invoke("UNINSTALL")
            self.assertEqual(backup.read_bytes(), b"PGDMP")
            backup.unlink()
        self.execute.assert_not_called()

    def test_storage_requires_known_directories_before_purge(self):
        self.prepare_home()
        self.state["topology_digest"] = "d" * 64
        self.save()
        original = self.path.read_bytes()
        storage = self.home / "runtime/storage"
        for disk in ("private", "public"):
            (storage / "app" / disk).mkdir(mode=0o700, parents=True)
        if os.getuid() == 0:
            for path in self.home.rglob("*"):
                os.chown(path, self.account.pw_uid, -1)
        for name, data in (("database.backup", b"PGDMP\x01"),
                           ("app/private/snapshot", b"PGDMP\x01"),
                           ("app/public/notes", b"unknown contents"),
                           ("app/other", b"unrelated")):
            with self.subTest(name=name):
                path = storage / name
                path.write_bytes(data)
                if os.getuid() == 0:
                    os.chown(path, self.account.pw_uid, -1)
                with self.assertRaisesRegex(installer.InstallError, "Unrecognized entry") as error:
                    self.invoke("UNINSTALL")
                self.assertIn(str(path), str(error.exception))
                self.assertEqual(path.read_bytes(), data)
                self.assertEqual(self.path.read_bytes(), original)
                path.unlink()
        self.native.assert_not_called()
        self.stop.assert_not_called()
        self.admin.assert_not_called()
        self.execute.assert_not_called()

    def test_user_manager_umask_inside_private_media_boundary(self):
        self.prepare_native()
        pool = self.home / "media"
        site = pool / "sites" / self.state["site"]
        media = site / "media"
        for directory in (pool, pool / "sites", site, media):
            directory.mkdir(mode=0o700)
        self.state["media_pool_id"] = "02345678-1234-4234-8234-123456789013"
        (pool / ".achrix-media-pool").write_text(json.dumps({
            "installation": self.state["installation"], "pool": self.state["media_pool_id"], "placement": "shared"}))
        (site / ".achrix-media-owner").write_text(self.state["site"] + "\n")
        uid = self.account.pw_uid
        if os.getuid() == 0:
            for path in (pool, *pool.rglob("*")):
                os.chown(path, uid, -1)
        gid = media.stat().st_gid
        self.state["runtime_identity"] = [uid, gid]
        media.chmod(0o775)
        pending = media / ".optimization-pending"
        pending.touch()
        if os.getuid() == 0:
            os.chown(pending, uid, -1)
        reviewed = installer.runtime_inventory(self.state, uid)
        self.assertIn(str(pending), reviewed)
        pending.write_bytes(b"unknown")
        with self.assertRaisesRegex(installer.InstallError, "Invalid Media optimization marker"):
            installer.runtime_inventory(self.state, uid, reviewed=reviewed)
        self.assertEqual(pending.read_bytes(), b"unknown")
        pending.unlink()
        self.assertIn(str(media), installer.runtime_inventory(self.state, uid))
        for parent, child, group in ((0o750, 0o775, gid), (0o700, 0o777, gid), (0o700, 0o775, gid + 1)):
            site.chmod(parent)
            media.chmod(child)
            self.state["runtime_identity"] = [uid, group]
            with self.assertRaisesRegex(installer.InstallError, "Shared writable"):
                installer.runtime_inventory(self.state, uid)

    def test_runtime_archive_substitution_refused_even_at_matching_size(self):
        self.prepare_native()
        archive = self.home / "downloads" / self.selection.name
        archive.write_bytes(b"x" * self.selection.size)
        if os.getuid() == 0:
            os.chown(archive, self.account.pw_uid, -1)
        with self.assertRaisesRegex(installer.InstallError, "Runtime archive differs"):
            self.invoke("UNINSTALL")
        self.native.assert_not_called()
        self.assertEqual(archive.read_bytes(), b"x" * self.selection.size)

    def test_ingress_rejects_redirected_path_and_preserves_active_shared_service(self):
        identity = self.state["installation"]
        record = {"include": f"/etc/nginx/conf.d/achrix-{identity}.conf",
                  "dropin": f"/etc/systemd/system/nginx.service.d/90-achrix-{identity}.conf",
                  "publication": str(installer.direct_publication_root(self.state)),
                  "unit": "nginx.service", "phase": "configured", "prior_active": "inactive",
                  "original_argv": ["nginx"], "wrapped_argv": ["wrapped"],
                  "configuration": "fixture", "override": "fixture"}
        self.state.update(ingress="direct", direct_activation=record)
        with patch.object(installer.ingress, "unit_start_observation", side_effect=[
                {"argv": ["wrapped"]}, {"argv": ["nginx"]}]), \
                patch.object(installer.ingress, "native_service_state", return_value={"active": "active"}), \
                patch.object(installer, "verify_activation_files"), patch.object(os.path, "lexists", return_value=False), \
                patch.object(installer, "rollback_direct_activation") as rollback:
            installer.purge_ingress(self.state, self.path)
            self.assertEqual(record["prior_active"], "active")
            self.assertTrue(record["rollback_restart_required"])
            record.update(phase="rollback-required", prior_active="inactive", rollback_restart_required=False)
            installer.ingress.unit_start_observation.side_effect = [{"argv": ["wrapped"]}, {"argv": ["nginx"]}]
            rollback.reset_mock()
            installer.purge_ingress(self.state, self.path)
            self.assertEqual(record["prior_active"], "active")
            self.assertTrue(record["rollback_restart_required"])
            record["include"] = str(self.backup)
            with self.assertRaisesRegex(installer.InstallError, "identity"):
                installer.purge_ingress(self.state, self.path)
            rollback.assert_called_once_with(self.state, self.path)

    def test_final_cleanup_rechecks_remaining_files_after_interruption(self):
        archive = self.state_dir / "archive"
        archive.write_bytes(b"archive")
        self.files.return_value.append(archive)
        unlink = Path.unlink
        def interrupt(path, **options):
            if path == self.tool:
                raise OSError("interrupted")
            return unlink(path, **options)
        with patch.object(Path, "unlink", interrupt), self.assertRaises(OSError):
            self.invoke("UNINSTALL")
        self.assertEqual(json.loads(self.path.read_text())["purge"]["phase"], "recovery")
        self.assertFalse(archive.exists())
        self.tool.write_bytes(b"changed")
        with self.assertRaisesRegex(installer.InstallError, "inventory changed"):
            self.invoke("UNINSTALL")
        self.tool.write_bytes(b"fixture")
        self.files.side_effect = AssertionError("Partially retired inventory must use the final receipt")
        self.invoke("UNINSTALL")
        self.assertFalse(self.path.exists())
        self.assertFalse(self.tool.exists())

    def test_local_replacement_and_unmarked_objects_refused(self):
        self.state.update(database="local", environment_digest="a" * 64)
        with self.assertRaisesRegex(installer.InstallError, "proof"):
            installer.purge_databases(self.state)
        self.admin.side_effect = None
        self.admin.return_value = '{"system":"1","objects":{"ROLE other":null}}'
        with self.assertRaisesRegex(installer.InstallError, "Unmarked"):
            installer.record_local_inventory(self.state, {}, self.path)
        self.state["local_inventory"] = {"system": "1", "objects": {"ROLE example": 42}}
        for observed in ({"system": "2", "objects": {"ROLE example": 42}},
                         {"system": "1", "objects": {"ROLE example": 43}}):
            self.admin.return_value = json.dumps(observed)
            with self.assertRaisesRegex(installer.InstallError, "identity changed"):
                installer.record_local_inventory(self.state, {}, self.path)

    def interrupted_database(self, label="control"):
        cluster = {"owner": "postgres", "name": "main", "version": "17", "port": 5432, "status": "online"}
        self.state.update(database="local", cluster=cluster, local_inventory={"system": "42", "objects": {}})
        dsn = installer.local_urls(self.state, cluster["port"])[label]
        name = installer.urlsplit(dsn).username
        objects = {}
        def create_role(argv, **kwargs):
            sql = " ".join(argv)
            self.assertIn("BEGIN;", sql)
            self.assertIn("CREATE ROLE " + name, sql)
            self.assertIn("COMMENT ON ROLE " + name, sql)
            self.assertIn("pg_control_system()", sql)
            self.assertIn("::regrole", sql)
            self.assertIn("COMMIT", sql)
            self.assertNotIn(installer.urlsplit(dsn).password, sql)
            objects["ROLE " + name] = 77
        def admin(_, sql):
            if "CREATE DATABASE" in sql:
                saved = json.loads(self.path.read_text())
                self.assertEqual(saved["local_inventory"]["objects"], objects)
                intent = saved["database_intent"]
                self.assertEqual((intent["name"], intent["owner"], intent["system"]), (name, 77, "42"))
                self.assertIn(f"OID {intent['oid']} ALLOW_CONNECTIONS false", sql)
                objects["DATABASE " + name] = intent["oid"]
                raise OSError("lost create acknowledgement")
            return json.dumps({"system": "42", "objects": objects})
        self.execute.side_effect = create_role
        self.admin.side_effect = admin
        with self.assertRaisesRegex(OSError, "lost create"):
            installer.provision_database(self.state, cluster, label, dsn, None, self.path)
        self.state = json.loads(self.path.read_text())
        self.execute.side_effect = AssertionError("owner must not be reset")
        return cluster, dsn, name, objects

    def test_resume_closed_database_and_lost_marker_commit(self):
        cluster, dsn, name, objects = self.interrupted_database("site")
        marked = False
        def admin(_, sql):
            nonlocal marked
            self.assertNotIn("CREATE DATABASE", sql)
            if not marked:
                self.assertIn("NOT datallowconn AND datacl IS NULL", sql)
                self.assertIn("shobj_description(oid,'pg_database') IS NULL", sql)
                self.assertIn("datdba=77::oid", sql)
                self.assertIn(f"oid={objects['DATABASE ' + name]}::oid", sql)
            if "COMMENT ON DATABASE" in sql:
                self.assertIn("REVOKE CONNECT", sql)
                self.assertIn("ALLOW_CONNECTIONS true", sql)
                self.assertIn("AND NOT datallowconn)", sql)
                if not marked:
                    marked = True
                    raise OSError("lost marker acknowledgement")
                return ""
            return json.dumps({"system": "42", "objects": objects})
        self.admin.side_effect = admin
        installer.record_local_inventory(self.state, cluster, self.path)
        with self.assertRaisesRegex(OSError, "lost marker"):
            installer.provision_database(self.state, cluster, "site", dsn, None, self.path)
        self.state = json.loads(self.path.read_text())
        self.assertIn("database_intent", self.state)
        self.assertEqual(installer.provision_database(self.state, cluster, "site", dsn,
                                                     lambda _: "verified", self.path), "verified")
        saved = json.loads(self.path.read_text())
        self.assertNotIn("database_intent", saved)
        self.assertEqual(saved["local_inventory"]["objects"], objects)

    def test_closed_database_purge_review_and_interrupted_drop(self):
        cluster, _, name, objects = self.interrupted_database()
        def admin(_, sql):
            self.assertNotIn("COMMENT ON DATABASE", sql)
            if "DROP DATABASE" in sql:
                self.assertIn("NOT datallowconn", sql)
                self.assertIn("datdba=77::oid", sql)
                del objects["DATABASE " + name]
                raise OSError("lost drop")
            if "DROP ROLE" in sql:
                del objects["ROLE " + name]
                return ""
            return json.dumps({"system": "42", "objects": objects})
        self.admin.side_effect = admin
        with patch.object(installer.prerequisites, "local_clusters", return_value=("available", [cluster])):
            reviewed = installer.purge_databases(self.state)
            self.assertEqual(reviewed, objects)
            self.assertEqual(self.state, json.loads(self.path.read_text()))
            self.state["purge"] = {"databases": reviewed}
            with self.assertRaisesRegex(OSError, "lost drop"):
                installer.purge_databases(self.state, self.path)
            installer.purge_databases(json.loads(self.path.read_text()), self.path)
            self.assertEqual(objects, {})

    def test_pending_database_refuses_replacements_before_resume_or_purge(self):
        cluster, _, name, objects = self.interrupted_database()
        self.admin.side_effect = None
        with patch.object(installer.prerequisites, "local_clusters", return_value=("available", [cluster])):
            for system, changes in (("43", {}), ("42", {"ROLE " + name: 78}),
                                    ("42", {"DATABASE " + name: 1}), ("42", {"DATABASE " + name: None})):
                self.admin.return_value = json.dumps({"system": system, "objects": objects | changes})
                with self.assertRaises(installer.InstallError):
                    installer.record_local_inventory(self.state, cluster, self.path)
                with self.assertRaises(installer.InstallError):
                    installer.purge_databases(self.state)
            del self.state["database_intent"]
            self.admin.return_value = json.dumps({"system": "42", "objects": objects})
            with self.assertRaisesRegex(installer.InstallError, "without creation intent"):
                installer.purge_databases(self.state)

    def test_local_retry_checks_each_oid_and_never_forces_connections(self):
        cluster = {"owner": "postgres", "name": "main", "version": "17", "port": 5432, "status": "online"}
        name = "achrix_12345678123442348234_control"
        objects = {"DATABASE " + name: 123, "ROLE " + name: 456}
        self.state.update(database="local", cluster=cluster, local_inventory={"system": "1", "objects": objects},
                          purge={"databases": objects.copy()})
        def catalog(remaining):
            return json.dumps({"system": "1", "objects": remaining})
        role = {"ROLE " + name: 456}
        self.admin.side_effect = [catalog(objects), "", catalog(role), OSError("interrupted"),
                                  catalog(role), "", catalog({})]
        with patch.object(installer.prerequisites, "local_clusters", return_value=("available", [cluster])):
            with self.assertRaises(OSError):
                installer.purge_databases(self.state, self.path)
            installer.purge_databases(self.state, self.path)
        drops = [c.args[1] for c in self.admin.call_args_list if "DROP " in c.args[1]]
        self.assertEqual(sum("DROP DATABASE" in sql for sql in drops), 1)
        self.assertTrue(all("pg_control_system()" in sql and "FORCE" not in sql and
                            "CASCADE" not in sql and "\\gexec" in sql for sql in drops))


    def test_provisioning_anchors_cluster_before_creation_and_checks_native_oid(self):
        self.state.update(database="local", public_url="https://example.test", management_url="https://example.test/admin")
        urls = installer.local_urls(self.state, 5432)
        topology = installer.initial_topology(self.state, urls)
        objects = {}
        def create(state, cluster, label, dsn, probe, path):
            saved = json.loads(self.path.read_text())
            self.assertEqual(saved["local_inventory"], {"system": "42", "objects": objects})
            name = installer.urlsplit(dsn).username
            oid = len(objects) + 10
            objects["DATABASE " + name] = oid
            return {"database": name, "role": name, "database_oid": str(oid if label == "control" else 999),
                    "address": "127.0.0.1", "port": 5432}
        with patch.object(installer, "prepare_topology", return_value=topology), \
                patch.object(installer, "prepare_environment"), patch.object(installer, "prepare_site_roots"), \
                patch.object(installer, "local_inventory", side_effect=lambda *args: {
                    "system": "42", "objects": objects.copy()}), \
                patch.object(installer, "provision_database", side_effect=create), \
                self.assertRaisesRegex(installer.InstallError, "Native connection"):
            installer.prepare_config(self.state, self.account, {}, self.path, None)
        self.assertNotIn(urls["control"], self.path.read_text())

class PackageReviewTests(unittest.TestCase):
    def test_split_package_lines_and_unterminated_prompt(self):
        from unittest.mock import Mock
        stream = Mock()
        stream.read1.side_effect = [b"Setting up lib", b"example ...", b"\nConfirm? ", b""]
        with patch.object(installer.select, "select", side_effect=[([stream], [], []), ([stream], [], []), ([], [], [])]):
            self.assertEqual(list(installer.apt_output(stream)), [b"Setting up libexample ...\n", b"Confirm? "])

    def test_configure_only_impact_before_consent(self):
        summary = "Inst nginx (1 repo)\nConf nginx (1 repo)\nConf unrelated-package (1 repo)"
        transaction = installer.prerequisites.transaction(["nginx"], observer=lambda _: ("available", summary))
        self.assertEqual(transaction["configure"], ["unrelated-package"])
        with patch.object(installer.prerequisites, "transaction", return_value=transaction), \
                patch.object(installer, "apt_run") as execute, redirect_stdout(StringIO()) as out, \
                patch("builtins.input", side_effect=[":details", "n"]), self.assertRaises(installer.InstallCancelled):
            installer.apply_package_changes(["nginx"])
        execute.assert_not_called()
        self.assertIn("previously unpacked packages: unrelated-package", out.getvalue())
        self.assertEqual(out.getvalue().count("unrelated-package"), 2)

    def test_details_show_all_dependencies_and_never_approve(self):
        plan = {"packages": ["nginx"], "install": [f"lib{i}" for i in range(12)],
                "upgrade": ["shared"], "remove": [], "summary": "\033[2J password=hidden"}
        for details in (False, True):
            with patch.object(installer.prerequisites, "transaction", return_value=plan), \
                    patch.object(installer, "apt_run") as execute, redirect_stdout(StringIO()) as out, \
                    patch("builtins.input", side_effect=[":details", "n"] if details else ["n"]), \
                    self.assertRaises(installer.InstallCancelled):
                installer.apply_package_changes(["nginx"])
            execute.assert_not_called()
            self.assertEqual("lib11" in out.getvalue(), details)
            self.assertIn("upgrade (1): shared", out.getvalue())
            self.assertNotIn("hidden", out.getvalue())
            self.assertNotIn("\033", out.getvalue())
        plan["remove"] = ["other"]
        with patch.object(installer.prerequisites, "transaction", return_value=plan), \
                patch.object(installer, "apt_run") as execute, redirect_stdout(StringIO()) as out, \
                self.assertRaisesRegex(installer.InstallError, "removals"):
            installer.apply_package_changes(["nginx"])
        self.assertIn("remove (1): other", out.getvalue())
        execute.assert_not_called()

    def test_first_postgres_bootstrap_noise_is_optional_but_diagnostics_survive(self):
        from io import BytesIO, TextIOWrapper
        self.enterContext(patch.object(installer.select, "select", return_value=([], [], [])))
        for verbose in (False, True):
            with patch.object(installer.shutil, "which", return_value=None), \
                    patch.object(installer.subprocess, "Popen") as start, redirect_stdout(TextIOWrapper(BytesIO())) as out:
                child = start.return_value.__enter__.return_value
                child.stdout = BytesIO(b"/var/cache/debconf/tmp.ci/postgresql.config.abc: 12: pg_lsclusters: not found\n"
                                       b"The following NEW packages will be installed:\n  libfoo python3\n"
                                       b"E: real failure\nNative prompt? ")
                child.wait.return_value = 0
                installer.apt_run("install", "postgresql", reviewed={"libfoo", "python3"}, verbose=verbose)
                self.assertEqual(b"pg_lsclusters" in out.buffer.getvalue(), verbose)
                self.assertEqual(b"libfoo" in out.buffer.getvalue(), verbose)
                self.assertIn(b"E: real failure\nNative prompt? ", out.buffer.getvalue())

    def test_equal_size_changed_apt_inventory_is_visible_before_native_confirmation(self):
        from io import BytesIO, TextIOWrapper
        with patch.object(installer.subprocess, "Popen") as start, redirect_stdout(TextIOWrapper(BytesIO())) as output:
            child = start.return_value.__enter__.return_value
            child.stdout = BytesIO(b"The following NEW packages will be installed:\n  postgres libnew\nContinue?\n")
            child.wait.return_value = 0
            installer.apt_run("install", "postgres", reviewed={"postgres", "libold"})
            actual = output.buffer.getvalue()
            self.assertLess(actual.index(b"Decline and retry: libnew"), actual.index(b"Continue?"))

    def test_native_apt_keeps_prompt_and_failure_visible(self):
        from io import BytesIO, TextIOWrapper
        self.enterContext(patch.object(installer.select, "select", return_value=([], [], [])))
        with patch.object(installer.subprocess, "Popen") as start, redirect_stdout(TextIOWrapper(BytesIO())) as output:
            child = start.return_value.__enter__.return_value
            child.stdout = BytesIO(b"Setting up libexample (3.1) ...\nInstall these packages? ")
            child.wait.return_value = 100
            with self.assertRaisesRegex(installer.InstallError, "dpkg --audit"):
                installer.apt_run("install", "--no-remove", "nginx")
            self.assertEqual(output.buffer.getvalue(), b"Install these packages? ")
            self.assertNotIn("stdin", start.call_args.kwargs)
            self.assertNotIn("DEBIAN_FRONTEND", start.call_args.kwargs["env"])
            args = start.call_args.args[0]
            self.assertIn("--no-remove", args)
            self.assertIn("APT::Get::Assume-Yes=false", args)
            self.assertNotIn("-y", args)


class FirstUseTests(unittest.TestCase):
    def test_retained_install_stops_before_database_and_native_effects(self):
        selection = SimpleNamespace(record=lambda: {"tag": "fixture"})
        self.state.update(selection=selection.record(), database="remote")
        with patch.object(installer.os, "geteuid", return_value=0), \
                patch.object(installer, "state_lock") as lock, \
                patch.object(Path, "exists", return_value=True), \
                patch.object(installer, "read_state", return_value=self.state), \
                patch.object(installer, "resolve_receipt", return_value=(Path("/fixture/archive"), selection)), \
                patch.object(installer, "confirm", return_value=False), \
                patch.object(installer, "early_native_preview", return_value=self.state.copy()), \
                patch.object(installer.prerequisites, "discover", return_value={}), \
                patch.object(installer, "retain_operator"), \
                patch.object(installer, "review", return_value=True), \
                patch.object(installer, "provision_packages"), \
                patch.object(installer, "service_account", return_value=self.account), \
                patch.object(installer, "admit_runtime", return_value=("helper", "receipt")), \
                patch.object(installer, "preview_installation"), \
                patch.object(installer, "execute", return_value=b"yes"), \
                patch.object(installer, "runtime_execution", side_effect=installer.InstallError("probe failed")), \
                patch.object(installer, "prepare_config") as prepare, \
                patch.object(installer, "native") as native, redirect_stdout(StringIO()):
            lock.return_value.__enter__.return_value = self.state_path
            with self.assertRaisesRegex(installer.InstallError, "probe failed"):
                installer.install(Path("/fixture/receipt"))
        prepare.assert_not_called()
        native.assert_not_called()

    def test_runtime_execution_reuses_provider_under_native_identity(self):
        with patch.object(installer.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, b"")) as run, \
                patch.object(installer, "apply_package_changes") as packages:
            installer.runtime_execution(self.account)
        run.assert_called_once_with(["runuser", "-u", "fixture", "--", "systemd-run", "--user", "--quiet",
                                     "--wait", "--collect", "--expand-environment=no", "--pipe", "/usr/bin/true"],
                                    env=installer.source.runtime_environment(self.account),
                                    capture_output=True, timeout=30, check=False)
        packages.assert_not_called()

    def test_runtime_failure_is_private_and_never_prompts_for_unrelated_repair(self):
        with patch.object(installer, "execute", return_value=b"yes"), \
                patch.object(installer.subprocess, "run", return_value=subprocess.CompletedProcess(
                    [], 1, b"", b"Permission denied: postgres://secret No such file or directory")) as run, \
                patch.object(installer, "apply_package_changes") as packages:
            with self.assertRaisesRegex(installer.InstallError, "transient execution failed .*exit 1") as error:
                installer.runtime_manager(self.account)
        self.assertNotIn("secret", str(error.exception))
        run.assert_called_once()
        packages.assert_not_called()

    def test_missing_user_bus_review_failure_and_reentry(self):
        missing = subprocess.CompletedProcess([], 1, b"", b"Failed to connect to user scope bus via local transport: No such file or directory\n")
        ok = subprocess.CompletedProcess([], 0, b"")
        absent = subprocess.CompletedProcess([], 4, b"not-found\n", b"")
        loaded = subprocess.CompletedProcess([], 0, b"loaded\n")
        def observe(argv, **kwargs):
            if argv[0] == "dpkg-query":
                return "available", "dbus-daemon install ok installed 1.16.2-2"
            self.assertEqual(argv[-1], "dbus-user-session=1.16.2-2")
            return "available", "Inst dbus-user-session (1.16.2-2 repo)"
        with patch.object(Path, "lstat", side_effect=FileNotFoundError), \
                patch.object(installer.prerequisites, "apt_manager", return_value=True), \
                patch.object(installer.prerequisites, "observe", side_effect=observe), \
                patch.object(installer, "apt_run") as execute, redirect_stdout(StringIO()), \
                patch.object(installer, "confirm", side_effect=[False, True]), \
                patch.object(installer.subprocess, "run", side_effect=[
                    missing, ok, absent, absent,
                    missing, ok, absent, absent, ok, loaded, ok, missing,
                    missing, ok, loaded, ok, ok]) as run:
            with self.assertRaises(installer.InstallCancelled):
                installer.runtime_execution(self.account)
            execute.assert_not_called()
            with self.assertRaisesRegex(installer.InstallError, "failed again"):
                installer.runtime_execution(self.account)
            installer.runtime_execution(self.account)
            execute.assert_called_once_with("install", "--no-install-recommends", "--no-remove",
                                            "dbus-user-session=1.16.2-2", reviewed={"dbus-user-session"})
            self.assertEqual(run.call_args_list[-2].args[0][-2:], ["start", "dbus.socket"])
            self.assertEqual(run.call_args_list[-1].args, run.call_args_list[0].args)

    def test_existing_bus_path_or_masked_socket_blocks_package_recovery(self):
        missing = subprocess.CompletedProcess([], 1, b"", b"Failed to connect to user scope bus via local transport: No such file or directory")
        with patch.object(installer, "apply_package_changes") as packages, redirect_stdout(StringIO()), \
                patch.object(installer.subprocess, "run", side_effect=[
                    missing, missing, subprocess.CompletedProcess([], 0, b""),
                    subprocess.CompletedProcess([], 0, b"masked")]), \
                patch.object(Path, "lstat", side_effect=[object(), FileNotFoundError]):
            with self.assertRaisesRegex(installer.InstallError, "path exists"):
                installer.runtime_execution(self.account)
            with self.assertRaisesRegex(installer.InstallError, "masking"):
                installer.runtime_execution(self.account)
        packages.assert_not_called()

    def setUp(self):
        self.state = {'installation': '10000000-0000-4000-8000-000000000001',
                      'site': '10000000-0000-4000-8000-000000000002',
                      'database': 'local', 'ingress': 'local',
                      'public_url': 'http://127.0.0.1:8010/',
                      'management_url': 'http://127.0.0.1:8010/management'}
        self.cluster = {'port': 5432}
        self.account = SimpleNamespace(pw_uid=1000, pw_name="fixture", pw_dir="/fixture")
        self.path = Path('/fixture/topology.json')
        self.state_path = Path('/fixture/installation.json')
        self.files = {}
        self.durable = None
        self.events = []
        self.fail_publish = False
        self.fail_record = False
        def record(path, state):
            self.assertEqual(path, self.state_path)
            self.events.append('record')
            if self.fail_record:
                raise OSError('interrupted record')
            self.durable = copy.deepcopy(state)
        def publish(account, path, data):
            self.assertIs(account, self.account)
            self.events.append('publish')
            key = 'topology' if path == self.path else 'environment'
            self.assertEqual(hashlib.sha256(data).hexdigest(), self.durable[key + '_digest'])
            if self.fail_publish:
                raise OSError('interrupted publication')
            if path in self.files and self.files[path] != data:
                raise installer.InstallError('Retained file differs')
            self.files[path] = data
        for name, callback in [('atomic_json', record), ('user_file', publish),
                               ('user_exists', lambda account, path: path in self.files),
                               ('user_read', lambda account, path: self.files[path])]:
            mock = patch.object(installer, name, side_effect=callback)
            mock.start()
            self.addCleanup(mock.stop)

    def prepare(self):
        return installer.prepare_topology(self.state, self.account, self.cluster,
                                          self.state_path, self.path)

    def test_anchor_precedes_user_writable_file_and_exact_repeat(self):
        topology = self.prepare()
        original = self.files[self.path]
        self.assertEqual(self.events, ['record', 'publish', 'record'])
        self.assertNotIn('pending_topology', self.durable)
        self.assertEqual(self.durable['topology_digest'], hashlib.sha256(original).hexdigest())
        self.assertEqual(self.prepare(), topology)
        self.assertEqual(self.files[self.path], original)
        self.assertEqual(self.events, ['record', 'publish', 'record'])

    def test_interrupted_publication_preserves_same_credentials(self):
        self.fail_publish = True
        with self.assertRaises(OSError):
            self.prepare()
        pending = json.loads(base64.b64decode(self.durable['pending_topology']))
        self.assertNotIn(self.path, self.files)
        self.state = copy.deepcopy(self.durable)
        self.fail_publish = False
        self.assertEqual(self.prepare(), pending)
        self.assertNotIn('pending_topology', self.durable)

    def test_interrupted_anchor_has_no_user_file(self):
        self.fail_record = True
        with self.assertRaises(OSError):
            self.prepare()
        self.assertEqual(self.events, ['record'])
        self.assertEqual(self.files, {})

    def test_unowned_topology_never_becomes_root_state(self):
        self.files[self.path] = b'{}'
        with self.assertRaisesRegex(installer.InstallError, 'Unowned'):
            self.prepare()
        self.assertIsNone(self.durable)
        self.assertEqual(self.events, [])

    def test_modified_retained_topology_never_reaches_provisioning(self):
        topology = self.prepare()
        topology['sites'][0]['private_root'] = '/other'
        self.files[self.path] = json.dumps(topology).encode()
        with self.assertRaisesRegex(installer.InstallError, 'changed'):
            self.prepare()

    def test_application_key_is_preserved_across_reentry(self):
        env = Path('/fixture/runtime.env')
        installer.prepare_environment(self.state, self.account, self.state_path, env)
        original = self.files[env]
        self.assertIn(b'APP_KEY=base64:', original)
        installer.prepare_environment(self.state, self.account, self.state_path, env)
        self.assertEqual(self.files[env], original)
        self.assertNotIn('pending_environment', self.durable)
        del self.files[env]
        with self.assertRaisesRegex(installer.InstallError, 'recover the original'):
            installer.prepare_environment(self.state, self.account, self.state_path, env)
        self.assertNotIn(env, self.files)

    def test_application_key_is_preserved_across_interrupted_publication(self):
        env = Path('/fixture/runtime.env')
        self.fail_publish = True
        with self.assertRaises(OSError):
            installer.prepare_environment(self.state, self.account, self.state_path, env)
        original = base64.b64decode(self.durable['pending_environment'])
        self.state = copy.deepcopy(self.durable)
        self.fail_publish = False
        installer.prepare_environment(self.state, self.account, self.state_path, env)
        self.assertEqual(self.files[env], original)
        self.assertNotIn('pending_environment', self.durable)

    def test_review_typos_back_cancel_and_eof_never_authorize(self):
        for final, error in ((":back", installer.PreviousInput), (":cancel", installer.InstallCancelled),
                             (EOFError(), EOFError), (KeyboardInterrupt(), KeyboardInterrupt)):
            with self.subTest(final=final), patch("builtins.input", side_effect=["maybe", "ye", final]), \
                    redirect_stdout(StringIO()), self.assertRaises(error):
                installer.confirm("Proceed?")
        with patch("builtins.input", side_effect=["?", "", "Y"]), redirect_stdout(StringIO()):
            self.assertFalse(installer.confirm("Proceed?"))
            self.assertTrue(installer.confirm("Proceed?"))

    def test_native_binding_retry_keeps_identity_and_other_choices(self):
        state = dict(self.state, ingress="external", database="remote", public_url="https://site.test/",
                     management_url="https://site.test/a%2Fb")
        original = state.copy()
        def preview(values):
            if values["management_url"].endswith("a%2Fb"):
                raise installer.source.InvalidBindings("Invalid addresses")
            return values.copy()
        with patch("builtins.input", side_effect=["", ":back", "", "https://site.test/admin"]), redirect_stdout(StringIO()):
            result = installer.validated_binding_preview(state, preview, correct=True)
        self.assertEqual(result, dict(original, management_url="https://site.test/admin"))
        with patch("builtins.input") as ask, self.assertRaises(installer.source.InvalidBindings):
            installer.validated_binding_preview(dict(original, topology_digest="retained"), preview, correct=True)
        ask.assert_not_called()

    def test_certificate_path_retry_and_back_keep_the_accepted_chain(self):
        with patch("builtins.input", side_effect=["existing", "", "relative", "/chain", ":back", "",
                                                 "relative", "/key"]), patch.object(Path, "is_file", return_value=True), \
                patch.object(installer, "verified_direct_certificate", return_value=True) as verify, redirect_stdout(StringIO()):
            self.assertEqual(installer.certificate_choice("site.test"), ["/chain", "/key"])
        verify.assert_called_once_with("site.test", ["/chain", "/key"])

    def test_native_review_keeps_details_optional_and_permission_separate(self):
        plan = {"service": "fixture.service", "effects": "Apply migrations",
                "review_digest": "diagnostic-digest", "native_plan": {"targets": [
                    {"scope": "control", "pending": ["initial"], "password": "do-not-show"}]}}
        for answers, approved in ((["y"], True), ([":details", ""], False)):
            with patch("builtins.input", side_effect=answers), redirect_stdout(StringIO()) as out:
                self.assertEqual(installer.review_native_plan(plan), approved)
            self.assertIn("Apply migrations", out.getvalue())
            self.assertIn("control: 1 pending", out.getvalue())
            self.assertEqual("diagnostic-digest" in out.getvalue(), ":details" in answers)
            self.assertNotIn("do-not-show", out.getvalue())

    def test_clean_debian_inventory_is_deferred_and_local_is_private(self):
        plan = installer.prerequisites.discover(manager=True, observer=lambda argv:
            ("missing", "") if argv[0] == "pg_lsclusters" else ("available", "--expand-environment"))
        with patch("builtins.input", return_value=""), redirect_stdout(StringIO()) as out:
            self.assertFalse(installer.review(self.state, plan))
        self.assertIn("Package candidates: postgresql", out.getvalue())
        self.assertIn("checked after package installation", out.getvalue())
        self.assertNotIn("[ACTION] missing", out.getvalue())
        self.assertNotIn("Website:", out.getvalue())
        self.assertIn("Loopback evaluation only", out.getvalue())

    def test_only_selected_master_may_hold_redirect_port(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(
                installer.ingress, "unit_process_snapshot", return_value={"main_pid": 20}):
            proc = Path(folder)
            (proc / "net").mkdir()
            (proc / "20/fd").mkdir(parents=True)
            table = proc / "net/tcp"
            table.write_text("header\n0: 00000000:0050 remote 0A 0 0 0 0 0 123\n")
            config = "    listen 0.0.0.0:80;"
            with self.assertRaisesRegex(installer.InstallError, "TCP port 80.*ss -ltnp"):
                installer.check_http_owners("nginx.service", config, proc=proc)
            (proc / "20/fd/6").symlink_to("socket:[123]")
            installer.check_http_owners("nginx.service", config, proc=proc)
            installer.check_http_owners("nginx.service", "    listen 0.0.0.0:443 ssl;", proc=proc)

    def test_duplicate_host_has_native_remedy(self):
        with self.assertRaisesRegex(installer.InstallError, "duplicate server_name.*nginx -t.*external ingress"):
            installer.check_http_redirects({"ignored_server_name": True}, "    listen 0.0.0.0:80;")

    def test_only_affected_redirect_sockets_pause_activation(self):
        observed = {"http_conflicts": {"0.0.0.0": "implicit-default"}}
        for configuration in ("    listen [::]:80;", "    listen 0.0.0.0:80 ssl;",
                              "    listen 0.0.0.0:8443 ssl;"):
            installer.check_http_redirects(observed, configuration)
        with self.assertRaisesRegex(installer.InstallError, "0.0.0.0:80 default_server.*settings are retained"):
            installer.check_http_redirects(observed, "    listen 0.0.0.0:80;")

    def test_ingress_review_preserves_certificate_identity_without_private_key(self):
        host = "550e8400-e29b-41d4-a716-446655440000.example.org"
        chain = "/etc/letsencrypt/live/" + "a" * 64 + "/fullchain.pem"
        with redirect_stdout(StringIO()) as out:
            installer.source.show_details(installer.ingress_details({}, {host: (chain, "private-key-material")}))
        self.assertIn(host, out.getvalue())
        self.assertIn(chain, out.getvalue())
        self.assertNotIn("private-key-material", out.getvalue())

    def test_summary_separates_native_guest_login_and_publication(self):
        state = dict(self.state, ingress="direct", selection={"tag": "v-fixture"}, password="hidden-fixture")
        state["management_url"] = "https://550e8400-e29b-41d4-a716-446655440000.example.org/" + "a" * 40
        guest = {"state": "guest-management-verified", "tls_verified": True}
        public = {"state": "public-route-observed", "tls_verified": True}
        for verified, route, complete in ((False, public, False), (True, dict(public, tls_verified=False), False),
                                          (True, public, True)):
            with redirect_stdout(StringIO()) as out:
                checks = {"Administrator account": verified, "Control database": True}
                installer.installation_summary(state, None, None, guest, checks=checks, public=route)
            text = out.getvalue()
            self.assertEqual("[OK] Installation complete" in text, complete)
            self.assertIn("Authenticated login: not verified", text)
            self.assertIn("Published content and Media: not verified", text)
            self.assertIn("first publication", text)
            self.assertIn("Management: " + state["management_url"], text)
            self.assertNotIn("hidden-fixture", text)
            if not verified:
                self.assertIn("Administrator account: [ACTION] Not confirmed", text)
                self.assertIn("Control database: [OK] Verified", text)

    def test_native_failure_reports_phase_and_exit_without_arbitrary_stderr(self):
        failure = subprocess.CompletedProcess([], 9, b"", b"Permission denied: private-fixture")
        with patch.object(installer.subprocess, "run", return_value=failure):
            with self.assertRaisesRegex(installer.InstallError, "Native plan: .*exit 9.*Permission denied") as error:
                installer.native(self.account, Path("/helper"), "plan", capture=True)
            self.assertNotIn("private-fixture", str(error.exception))
            with self.assertRaises(installer.InstallError) as error:
                installer.execute(["psql", "private-fixture"], confidential=True)
            self.assertNotIn("private-fixture", str(error.exception))

    def test_noninteractive_coordinator_stops_before_provisioning(self):
        with patch.object(installer.sys, "argv", ["install-host.py", "--receipt", "/fixture"]), \
                patch.object(installer.os, "umask"), patch.object(installer.sys.stdin, "isatty", return_value=False), \
                patch.object(installer, "install") as install, self.assertRaisesRegex(SystemExit, "visible interactive"):
            installer.main()
        install.assert_not_called()

    def test_input_retries_preserve_previously_accepted_choices(self):
        selection = SimpleNamespace(tag='v-fixture', channel='development', record=lambda: {})
        with patch('builtins.input', side_effect=['invalid', 'remote', 'external',
                                                'invalid', 'https://example.test/',
                                                'https://example.test:bad/',
                                                'https://example.test/management']), \
                patch.object(installer, 'choose_port', return_value=8010), redirect_stdout(StringIO()):
            state = installer.collect(selection)
        self.assertEqual(state['database'], 'remote')
        self.assertEqual(state['public_url'], 'https://example.test/')
        self.assertEqual(state['management_url'], 'https://example.test/management')

    def test_direct_https_uses_same_origin_management_default(self):
        selection = SimpleNamespace(tag="v-fixture", channel="development", record=lambda: {})
        with patch("builtins.input", side_effect=["local", "direct", "http://site.test/",
                                                  "https://site.test/", "", ""]), \
                patch.object(installer, "choose_port", return_value=8010), redirect_stdout(StringIO()):
            state = installer.collect(selection)
        self.assertEqual(state["ingress"], "direct")
        self.assertEqual(state["public_url"], "https://site.test/")
        self.assertEqual(state["management_url"], "https://site.test/management")

    def test_direct_custom_theme_hosts_and_back_to_simple(self):
        selection = SimpleNamespace(tag="v-fixture", channel="development", record=lambda: {})
        with patch("builtins.input", side_effect=["local", "direct", "https://site.test/", "custom", "", ""]), \
                redirect_stdout(StringIO()):
            state = installer.collect(selection)
        self.assertEqual(installer.binding_urls(state), ["https://site.test/", "https://admin.site.test/management",
                                                         "https://preview.site.test"])
        expected = {"site.test", "admin.site.test", "preview.site.test"}
        topology = installer.initial_topology(state, dict(site="", control="", site_runtime=""))
        self.assertEqual(set(topology["trusted_hosts"]), {"127.0.0.1", *expected})
        binding = {k: state[k] for k in installer.ADDRESS_LABELS}
        binding["hosts"] = sorted(expected)
        with patch.object(installer, "native_binding_preview", return_value=binding) as preview:
            installer.preview_installation(self.account, None, None, selection, state, self.state_path)
            self.assertEqual(list(preview.call_args.args[-3:]), installer.binding_urls(state))
        self.assertEqual(installer.direct_hosts(state), expected)
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(installer.source, "protected_root_directory") as parent, \
                patch.object(installer.source, "protected_root_artifact") as executable, \
                patch.object(installer.ingress, "unit_start_observation",
                             return_value={"argv": [str(Path(directory) / "nginx")]}), \
                patch.object(installer.ingress, "checked_service_configuration",
                             return_value={"shared_configuration_verified": True, "host_claimed": True}) as check:
            binary = Path(directory) / "nginx"
            binary.touch()
            for guard in (parent, executable):
                guard.side_effect = ValueError("unprotected")
                with self.assertRaisesRegex(ValueError, "unprotected"):
                    installer.check_theme_hosts(state)
                check.assert_not_called()
                guard.side_effect = None
            parent.assert_called_with(binary.parent)
            executable.assert_called_with(binary.resolve())
            with self.assertRaisesRegex(installer.InstallError, "hostname conflicts"):
                installer.check_theme_hosts(state)
            self.assertEqual(check.call_args.kwargs["new_host"], expected)
        pairs = {host: ["/cert/" + host, "/key"] for host in expected}
        with patch.object(installer, "trusted_existing_certificates",
                          side_effect=lambda hosts: {k: pairs[k] for k in hosts}), \
                patch.object(installer, "verified_direct_certificate", return_value=True):
            self.assertEqual(installer.obtain_direct_certificates(state, self.state_path), pairs)
        # Re-open unanchored inputs. Selecting simple should clear pending
        # custom addresses while retaining the site's original identity.
        with patch("builtins.input", side_effect=["", "", "", "custom", "", ":back", ":back", "simple", ""]), \
                redirect_stdout(StringIO()):
            edited = installer.collect(selection, state)
        self.assertEqual(edited["site"], state["site"])
        self.assertNotIn("preview_url", edited)
        self.assertEqual(edited["management_url"], "https://site.test/management")

    def test_exact_receipt_revalidation_uses_selected_network_timeout(self):
        selection = SimpleNamespace(channel="development", tag="fixture", name="artifact.tar.gz")
        receipt = Path("/fixture/receipt.json")
        archive = receipt.parent / selection.name
        with patch.object(installer.source, "protected_root_directory"), \
                patch.object(Path, "is_file", return_value=True), \
                patch.object(Path, "is_symlink", return_value=False), \
                patch.object(installer.source, "read_receipt", return_value=selection), \
                patch.object(installer.source, "GitHub") as api, \
                patch.object(installer.source, "host_target", return_value="fixture-target"), \
                patch.object(installer.source, "resolve", return_value=selection) as resolve, \
                patch.object(installer.source, "protected_root_artifact", return_value=archive), \
                patch.object(installer.source, "verify_selection"):
            self.assertEqual(installer.resolve_receipt(receipt, timeout=125.5), (archive, selection))
        api.assert_called_once_with(125.5)
        resolve.assert_called_once_with(api.return_value, "development", "fixture", "fixture-target")

    def test_first_use_readiness_is_bound_to_observed_installation_build_and_site(self):
        selection = SimpleNamespace(sha256="a" * 64, source_commit="b" * 40,
                                    target="fixture-target", version="0.1.0")
        build = {"product": "achrix", "profile": "release", "source_commit": selection.source_commit,
                 "target": selection.target, "version": selection.version}
        status = {"installation": self.state["installation"], "artifact": selection.sha256,
                  "running_exact_artifact": True, "owned_loopback_listener": True, "enabled": "enabled",
                  "build": build}
        site = {"id": self.state["site"], "site_ready": True, "private_root_owned": True,
                "registered": True, "enabled": True, "administrator_observed": True}
        diagnostics = {"installation": self.state["installation"], "build": build,
                       "control_ready": True, "selected_site": site}
        installer.verify_native_preparation(self.state, selection, status, diagnostics)
        for field, value in (("installation", "different"), ("artifact", "c" * 64),
                             ("owned_loopback_listener", False), ("enabled", "disabled")):
            with self.subTest(status=field), self.assertRaises(ValueError):
                installer.verify_native_preparation(self.state, selection, {**status, field: value}, diagnostics)
        for field, value in (("installation", "different"),
                             ("build", {**build, "source_commit": "c" * 40}),
                             ("selected_site", None),
                             ("selected_site", {**site, "id": "different"}),
                             ("selected_site", {**site, "registered": False}),
                             ("control_ready", False)):
            with self.subTest(diagnostics=field, value=value), self.assertRaises(ValueError):
                installer.verify_native_preparation(self.state, selection, status, {**diagnostics, field: value})

        self.state.update(management_url="https://admin.site.test/management", preview_url="https://preview.site.test")
        diagnostics["sites"] = [dict(id=site["id"], management_address=self.state["management_url"],
                                     preview_address=self.state["preview_url"])]
        installer.verify_native_preparation(self.state, selection, status, diagnostics)
        diagnostics["sites"][0]["preview_address"] = "https://other.test"
        with self.assertRaises(installer.IncompleteSetup):
            installer.verify_native_preparation(self.state, selection, status, diagnostics)

    def test_coordinator_cli_forwards_network_timeout_for_both_online_operations(self):
        receipt = Path("/fixture/receipt.json")
        for mode, action in (([], "install"), (["--refresh-ingress"], "refresh_direct_ingress")):
            with self.subTest(action=action), \
                    patch.object(installer.sys, "argv", ["install-host.py", "--receipt", str(receipt),
                                                         "--timeout", "125.5", *mode]), \
                    patch.object(installer.sys.stdin, "isatty", return_value=True), \
                    patch.object(installer.sys.stdout, "isatty", return_value=True), \
                    patch.object(installer.os, "umask"), patch.object(installer, action) as execute:
                installer.main()
            execute.assert_called_once_with(receipt, timeout=125.5)

    def test_direct_pending_resumes_without_native_reprovisioning(self):
        selection = SimpleNamespace(sha256="a" * 64, record=lambda: {"tag": "fixture"})
        archive = Path("/fixture/archive")
        self.state.update(ingress="direct", native_prepared=True, selection=selection.record())
        with patch.object(installer.os, "geteuid", return_value=0), \
                patch.object(installer, "state_lock") as lock, \
                patch.object(installer, "read_state", return_value=self.state), \
                patch.object(installer, "resolve_receipt", return_value=(archive, selection)), \
                patch.object(installer, "service_account", return_value=self.account) as account, \
                patch.object(installer, "finish_direct_ingress") as finish, \
                patch.object(installer, "provision_packages") as packages, \
                patch.object(installer.source, "existing_management") as management:
            lock.return_value.__enter__.return_value = self.state_path
            installer.install(Path("/fixture/receipt"))
        account.assert_called_once_with(self.state, create=False)
        finish.assert_called_once()
        self.assertEqual(finish.call_args.args[-2:], (archive, selection))
        packages.assert_not_called()
        management.assert_not_called()

    def test_certificate_acknowledgement_reentry_reuses_observed_lineage(self):
        pair = ["/fixture/cert.pem", "/fixture/key.pem"]
        self.state.update(ingress="direct", native_binding_preview={
            "public_url": "https://site.test/", "management_url": "https://site.test/management"},
            pending_certificates={"existing": {}, "obtain": ["site.test"]})
        with patch.object(installer, "trusted_existing_certificates", return_value={"site.test": pair}), \
                patch.object(installer, "verified_direct_certificate", return_value=True), \
                patch.object(installer, "execute") as execute, \
                patch.object(installer, "ask_choice") as ask:
            self.assertEqual(installer.obtain_direct_certificates(self.state, self.state_path), {"site.test": pair})
            self.assertEqual(installer.obtain_direct_certificates(self.state, self.state_path), {"site.test": pair})
        self.assertNotIn("pending_certificates", self.durable)
        self.assertEqual(self.durable["direct_certificates"], {"site.test": pair})
        execute.assert_not_called()
        ask.assert_not_called()

    def test_secret_input_does_not_fall_back_to_echo(self):
        def fallback(prompt):
            warnings.warn('fallback', installer.getpass.GetPassWarning)
            self.fail('echo fallback reached')
        with patch.object(installer.getpass, 'getpass', side_effect=fallback):
            with self.assertRaisesRegex(installer.InstallError, 'protected interactive terminal'):
                installer.secret_input('Database URL')

    def test_management_observation_is_nonroot_and_does_not_claim_login(self):
        helper = Path("/fixture/tools/host-lifecycle.py")
        url = "https://site.test/admin"
        guest = {"state": "guest-management-verified", "http_status": 200,
                 "tls_verified": True, "administrator_login_verified": False}
        with patch.object(installer, "user_run", return_value=json.dumps(guest).encode()) as run, \
                patch.object(installer, "execute") as root:
            self.assertEqual(installer.observe_management(self.account, helper, url), guest)
            self.assertIs(run.call_args.args[0], self.account)
            self.assertEqual(run.call_args.args[1][-2:], ["probe-management", url])
            self.assertTrue(run.call_args.kwargs["confidential"])
            root.assert_not_called()
        with patch.object(installer, "user_run", side_effect=installer.InstallError("fixture unavailable")):
            result = installer.observe_management(self.account, helper, url)
            self.assertEqual(result["state"], "probe-unavailable")
            self.assertFalse(result["administrator_login_verified"])

    def test_existing_installation_delegates_without_reprovisioning(self):
        self.state['native_prepared'] = True
        with patch.object(installer.os, 'geteuid', return_value=0), \
                patch.object(installer, 'state_lock') as lock, \
                patch.object(installer, 'read_state', return_value=self.state), \
                patch.object(installer.source, 'existing_management') as management, \
                patch.object(installer, 'resolve_receipt') as resolve, \
                patch.object(installer, 'service_account') as account:
            lock.return_value.__enter__.return_value = self.state_path
            installer.install(Path('/fixture/unused-receipt'))
        management.assert_called_once_with(self.state)
        resolve.assert_not_called()
        account.assert_not_called()

    def test_database_probe_uses_runtime_identity_and_private_connection(self):
        dsn = 'postgres://test:fixture@localhost/test'
        identity = {'owned': True, 'database_oid': 100, 'role': 'test', 'address': '127.0.0.1', 'port': 5432}
        selection = SimpleNamespace(name='fixture.tar.gz', sha256='a'*64, source_commit='b'*40,
                                    target='x86_64-unknown-linux-gnu', version='0.1.0')
        build = {'source_commit': selection.source_commit, 'target': selection.target,
                 'version': selection.version, 'profile': 'release'}
        helper = Path('/fixture/tools/host-lifecycle.py')
        receipt = Path('/fixture/fixture.tar.gz.release.json')
        with patch.object(installer, 'user_run', return_value=json.dumps({'build': build, 'database': identity}).encode()) as run, \
                patch.object(installer, 'execute') as root:
            self.assertEqual(installer.test_db(self.account, helper, receipt, selection, dsn), identity)
            root.assert_not_called()
            self.assertIs(run.call_args.args[0], self.account)
            self.assertNotIn(dsn, run.call_args.args[1])
            self.assertEqual(run.call_args.kwargs['data'], dsn.encode())
            self.assertTrue(run.call_args.kwargs['confidential'])

    def test_generated_local_runtime_has_separate_retained_secret(self):
        from urllib.parse import urlsplit
        topology = self.prepare()
        pool = topology["site_data_pools"][0]
        owner = urlsplit(pool["database_url"])
        runtime = urlsplit(pool["runtime_database_url"])
        self.assertEqual(runtime.username, owner.username + "_runtime")
        self.assertEqual((owner.hostname, owner.port, owner.path),
                         (runtime.hostname, runtime.port, runtime.path))
        self.assertNotEqual(owner.password, runtime.password)
        self.assertEqual(self.prepare(), topology)

    def test_runtime_provision_atomic_creation_and_no_reset_on_reentry(self):
        from urllib.parse import urlsplit
        from unittest.mock import Mock
        pool = self.prepare()["site_data_pools"][0]
        url = urlsplit(pool["runtime_database_url"])
        database = url.path[1:]
        marker = "AChrix installation " + self.state["installation"] + " site runtime|true"
        owner = {"role": database, "database": database, "database_oid": 101, "address": "127.0.0.1", "port": 5432, "server_version": "170012", "server_started": "1797000000.000000"}
        runtime = {**owner, "role": url.username, "restricted": True}
        cluster = {**self.cluster, "owner": "postgres"}
        probe = Mock(return_value=runtime)
        with patch.object(installer, "pg_admin", side_effect=[database, "", marker]) as admin, \
                patch.object(installer, "execute") as execute:
            self.assertEqual(installer.provision_site_runtime(self.state, cluster, pool, owner, probe), runtime)
            execute.assert_called_once()
            args = execute.call_args.args[0]
            self.assertTrue(any(x.startswith("BEGIN; CREATE ROLE ") for x in args))
            self.assertTrue(any(x.endswith("; COMMIT;") for x in args))
            self.assertIn("\\password " + url.username, args)
            self.assertTrue(execute.call_args.kwargs["confidential"])
            self.assertNotIn(url.password, repr(args))
            self.assertEqual(execute.call_args.kwargs["data"], (url.password + "\n" + url.password + "\n").encode())
        probe.assert_called_once_with(pool["runtime_database_url"], runtime=True)
        with patch.object(installer, "pg_admin", side_effect=[database, marker, marker]), \
                patch.object(installer, "execute") as execute:
            installer.provision_site_runtime(self.state, cluster, pool, owner, probe)
            execute.assert_not_called()
        with patch.object(installer, "pg_admin", side_effect=[database, "foreign|true", "foreign|true"]), \
                patch.object(installer, "execute") as execute:
            with self.assertRaisesRegex(installer.InstallError, "does not match"):
                installer.provision_site_runtime(self.state, cluster, pool, owner, probe)
            execute.assert_not_called()
        with patch.object(installer, "pg_admin", side_effect=[database, marker, marker]), \
                patch.object(installer, "execute") as execute:
            probe.return_value = {**runtime, "database_oid": 999}
            with self.assertRaisesRegex(installer.InstallError, "different physical"):
                installer.provision_site_runtime(self.state, cluster, pool, owner, probe)
            execute.assert_not_called()

    def test_same_observed_database_or_owner_is_not_independent(self):
        control = {'database_oid': 100, 'role': 'control', 'address': '127.0.0.1', 'port': 5432}
        site = {**control, 'database_oid': 101, 'role': 'site'}
        installer.verify_independent_databases(control, site)
        for invalid in (control, {**site, 'role': 'control'}, {**site, 'database_oid': 100}):
            with self.assertRaisesRegex(installer.InstallError, 'independent'):
                installer.verify_independent_databases(control, invalid)
        installer.verify_independent_databases(control, {**control, 'address': '127.0.0.2'})

    def test_back_and_cancel_preserve_inputs_and_identity(self):
        selection = SimpleNamespace(tag='v-fixture', channel='development', record=lambda: {})
        with patch('builtins.input', side_effect=['remote', 'external', 'https://first.test/',
                                                ':back', '', 'https://first.test/admin']), \
                patch.object(installer, 'choose_port', return_value=8010), redirect_stdout(StringIO()):
            state = installer.collect(selection)
        self.assertEqual(state['public_url'], 'https://first.test/')
        self.assertEqual(state['management_url'], 'https://first.test/admin')
        with patch('builtins.input', side_effect=['', '', '', ':cancel']), redirect_stdout(StringIO()):
            with self.assertRaises(installer.InstallCancelled):
                installer.collect(selection, state)
        self.assertEqual(self.events, [])
        with patch('builtins.input', side_effect=['', '', '', 'https://first.test/manage']), redirect_stdout(StringIO()):
            changed = installer.collect(selection, state)
        self.assertEqual(changed['installation'], state['installation'])
        self.assertEqual(changed['site'], state['site'])
        self.assertEqual(changed['management_url'], 'https://first.test/manage')

    @staticmethod
    def remote_identities():
        control = {"database": "control", "database_oid": 100, "role": "control",
                   "address": "127.0.0.1", "port": 5432, "server_version": "170012",
                   "server_started": "1797000000.000000", "owned": True}
        site = {**control, "database": "site", "database_oid": 101, "role": "site"}
        runtime = {**site, "role": "runtime", "restricted": True, "owned": False}
        return control, site, runtime

    def test_remote_input_retries_only_unresolved_connection(self):
        from unittest.mock import Mock
        control, site, runtime = self.remote_identities()
        inputs = ["control-fixture", "unresolved-fixture", "same-owner-fixture", "site-fixture",
                  "site-fixture", "wrong-db-fixture", "privileged-fixture", "wrong-cluster-fixture",
                  "control-role-fixture", "runtime-fixture"]
        with patch.object(installer, "secret_input", side_effect=inputs) as ask, redirect_stdout(StringIO()) as output:
            probe = Mock(side_effect=[control, installer.InstallError("private fixture detail"), control, site,
                         {**runtime, "database_oid": 999},
                         {**runtime, "restricted": False},
                         {**runtime, "server_started": "1797000001.000000"},
                         {**runtime, "role": control["role"]},
                         runtime])
            result = installer.collect_remote_urls(probe)
        self.assertEqual(result, {"control": inputs[0], "site": inputs[3], "site_runtime": inputs[-1]})
        self.assertEqual([x.args[0] for x in probe.call_args_list], inputs[:4] + inputs[5:])
        self.assertTrue(all(x.kwargs == {"runtime": True} for x in probe.call_args_list[4:]))
        self.assertEqual(sum("Control" in x.args[0] for x in ask.call_args_list), 1)
        self.assertIn("Existing Site runtime database URL (hidden)", ask.call_args_list[-1].args[0])
        self.assertNotIn("private fixture detail", output.getvalue())
        for value in inputs:
            self.assertNotIn(value, output.getvalue())

    def test_remote_input_back_and_cancel_preserve_accepted_input_only_in_memory(self):
        from unittest.mock import Mock
        control, site, runtime = self.remote_identities()
        with patch.object(installer, "secret_input", side_effect=[
                "first-fixture", ":back", "", "second-fixture", ":back", "", "third-fixture"]), redirect_stdout(StringIO()):
            probe = Mock(side_effect=[control, control, site, site, runtime])
            self.assertEqual(installer.collect_remote_urls(probe),
                             {"control": "first-fixture", "site": "second-fixture", "site_runtime": "third-fixture"})
            self.assertEqual([x.args[0] for x in probe.call_args_list],
                             ["first-fixture", "first-fixture", "second-fixture", "second-fixture", "third-fixture"])
        with patch.object(installer, "secret_input", side_effect=["first-fixture", "second-fixture", ":cancel"]):
            with self.assertRaises(installer.InstallCancelled):
                installer.collect_remote_urls(Mock(side_effect=[control, site]))
        self.assertEqual(self.events, [])
        self.assertIsNone(self.durable)

    def test_remote_topology_is_anchored_only_after_all_three_validate(self):
        from unittest.mock import Mock
        self.state["database"] = "remote"
        control, site, runtime = self.remote_identities()
        probe = Mock(side_effect=[control, installer.InstallError("unresolved"), site, runtime])
        with patch.object(installer, "secret_input", side_effect=["control-fixture", "bad-fixture", "site-fixture", "runtime-fixture"]), redirect_stdout(StringIO()):
            result = installer.prepare_topology(self.state, self.account, None, self.state_path, self.path, probe)
        self.assertEqual(result["control_database_url"], "control-fixture")
        pool = result["site_data_pools"][0]
        self.assertEqual(pool["database_url"], "site-fixture")
        self.assertEqual(pool["runtime_database_url"], "runtime-fixture")
        self.assertEqual(result["sites"][0]["data_pool_id"], pool["id"])
        self.assertNotEqual(pool["id"], result["sites"][0]["id"])
        self.assertEqual(self.events, ["record", "publish", "record"])
        self.assertNotIn("pending_topology", self.durable)
        self.assertEqual(self.durable["topology_digest"], hashlib.sha256(self.files[self.path]).hexdigest())
        original = self.files[self.path]
        probe = Mock(side_effect=[control, site, runtime, control, site, installer.InstallError("invalid retained credentials")])
        with patch.object(installer, "secret_input") as ask:
            self.assertEqual(installer.prepare_topology(self.state, self.account, None, self.state_path, self.path, probe), result)
            with self.assertRaises(installer.InstallError):
                installer.prepare_topology(self.state, self.account, None, self.state_path, self.path, probe)
            ask.assert_not_called()
        self.assertEqual(self.files[self.path], original)
        self.assertEqual(self.events, ["record", "publish", "record"])

    def test_remote_pending_anchor_waits_for_exact_credentials_before_publication(self):
        from unittest.mock import Mock
        self.state["database"] = "remote"
        control, site, runtime = self.remote_identities()
        self.fail_publish = True
        with patch.object(installer, "secret_input", side_effect=["control-fixture", "site-fixture", "runtime-fixture"]):
            with self.assertRaises(OSError):
                installer.prepare_topology(self.state, self.account, None, self.state_path, self.path,
                                           Mock(side_effect=[control, site, runtime]))
        original = copy.deepcopy(self.durable)
        self.assertNotIn(self.path, self.files)
        self.assertIn("pending_topology", original)
        self.state = copy.deepcopy(original)
        self.fail_publish = False
        self.events.clear()
        with patch.object(installer, "secret_input") as ask:
            with self.assertRaises(installer.InstallError):
                installer.prepare_topology(self.state, self.account, None, self.state_path, self.path,
                                           Mock(side_effect=[control, site, installer.InstallError("unavailable")]))
            ask.assert_not_called()
        self.assertEqual(self.events, [])
        self.assertEqual(self.durable, original)
        self.assertNotIn(self.path, self.files)
        with patch.object(installer, "secret_input") as ask:
            resumed = installer.prepare_topology(self.state, self.account, None, self.state_path, self.path,
                                                 Mock(side_effect=[control, site, runtime]))
            ask.assert_not_called()
        self.assertEqual(resumed, json.loads(base64.b64decode(original["pending_topology"])))
        self.assertEqual(self.events, ["publish", "record"])
        self.assertNotIn("pending_topology", self.durable)
        self.assertEqual(self.durable["topology_digest"], original["topology_digest"])

    def test_early_preview_drops_identity_and_has_no_private_inputs(self):
        selection = SimpleNamespace(source_commit="b" * 40, target="x86_64-unknown-linux-gnu",
                                    version="0.1.0")
        build = {"source_commit": selection.source_commit, "target": selection.target,
                 "version": selection.version, "profile": "release"}
        binding = {"public_url": self.state["public_url"], "management_url": self.state["management_url"],
                   "hosts": ["127.0.0.1"]}
        def admit(archive, selected, stage, extract_files):
            self.assertEqual(extract_files, {"achrix"})
            stage.mkdir()
            (stage / "achrix").write_bytes(b"public fixture executable")
            (stage / "achrix").chmod(0o755)
            return build
        def preview(binary, expected, *, bindings, runner):
            self.assertEqual(expected, build)
            self.assertEqual(bindings, [self.state["public_url"], self.state["management_url"]])
            self.assertEqual(stat.S_IMODE(binary.parent.stat().st_mode), 0o755)
            self.assertEqual(stat.S_IMODE(binary.parent.parent.stat().st_mode), 0o755)
            runner([str(binary), "--build-info"], text=True, capture_output=True, check=False)
            return {"build": build, "bindings": binding}
        with patch.object(installer.pwd, "getpwnam", return_value=SimpleNamespace(pw_uid=65534, pw_gid=65534)), \
                patch.object(installer.os, "statvfs", return_value=SimpleNamespace(f_flag=0)), \
                patch.object(installer.source, "verify_selection", side_effect=admit), \
                patch.object(installer.source, "native_preview", side_effect=preview), \
                patch.object(installer.subprocess, "run") as run:
            self.assertEqual(installer.early_native_preview(Path("/fixture/archive"), selection, self.state), binding)
        self.assertEqual(run.call_args.kwargs["user"], 65534)
        self.assertEqual(run.call_args.kwargs["group"], 65534)
        self.assertEqual(run.call_args.kwargs["extra_groups"], [])
        self.assertNotIn("input", run.call_args.kwargs)
        self.assertFalse(Path(run.call_args.args[0][0]).exists())
        self.assertEqual(self.events, [])

    def test_failed_early_native_preview_precedes_provisioning(self):
        selection = SimpleNamespace(record=lambda: {"tag": "fixture"})
        with patch.object(installer.os, "geteuid", return_value=0), \
                patch.object(installer, "state_lock") as lock, \
                patch.object(installer, "read_state", return_value=None), \
                patch.object(installer, "resolve_receipt", return_value=(Path("/fixture/archive"), selection)), \
                patch.object(installer, "collect", return_value=self.state), \
                patch.object(installer, "early_native_preview", side_effect=ValueError("Native binding validation failed")), \
                patch.object(installer, "provision_packages") as packages, \
                patch.object(installer, "service_account") as account, \
                patch.object(installer, "admit_runtime") as admit:
            lock.return_value.__enter__.return_value = self.state_path
            with self.assertRaisesRegex(ValueError, "binding validation"):
                installer.install(Path("/fixture/receipt"))
        self.assertEqual(self.events, [])
        packages.assert_not_called()
        account.assert_not_called()
        admit.assert_not_called()

    def test_direct_binding_conflict_is_corrected_before_host_review(self):
        selection = SimpleNamespace(record=lambda: {"tag": "fixture"})
        self.state.update(ingress="direct", port=8010, database="remote",
                          public_url="https://SITE.test/",
                          management_url="https://site.test:443/")
        corrected = "https://site.test/admin"
        identity = self.state["installation"]
        def preview(archive, selected, state):
            return {"hosts": ["site.test"], "public_url": "https://site.test/",
                    "management_url": (corrected if state["management_url"] == corrected
                                       else "https://site.test/")}
        def review(state, plan):
            self.assertEqual(state["native_binding_preview"]["management_url"], corrected)
            self.assertEqual(state["management_url"], corrected)
            self.assertEqual(state["database"], "remote")
            self.assertEqual(state["ingress"], "direct")
            self.assertEqual(state["installation"], identity)
            return False
        with patch.object(installer.os, "geteuid", return_value=0), \
                patch.object(installer, "state_lock") as lock, \
                patch.object(installer, "read_state", return_value=None), \
                patch.object(installer, "resolve_receipt", return_value=(Path("/fixture/archive"), selection)), \
                patch.object(installer, "collect", return_value=self.state), \
                patch.object(installer, "early_native_preview", side_effect=preview) as native, \
                patch.object(installer.prerequisites, "discover", return_value={}), \
                patch.object(installer, "review", side_effect=review), \
                patch.object(installer, "provision_packages") as packages, \
                patch.object(installer, "service_account") as account, \
                patch("builtins.input", side_effect=[corrected]) as prompt, redirect_stdout(StringIO()):
            lock.return_value.__enter__.return_value = self.state_path
            installer.install(Path("/fixture/receipt"))
        self.assertEqual(native.call_count, 2)
        self.assertIn("Management URL", prompt.call_args.args[0])
        packages.assert_not_called()
        account.assert_not_called()
        self.assertEqual(self.events, [])

    def test_direct_binding_correction_supports_back_cancel_and_valid_profiles(self):
        self.state.update(ingress="direct", public_url="https://site.test/",
                          management_url="https://site.test/")
        def preview(state):
            return {**{key: state[key] for key in ("public_url", "management_url")},
                    "hosts": ["site.test"]}
        with patch("builtins.input", side_effect=[":back", "https://site.test/news"]) as prompt, \
                redirect_stdout(StringIO()):
            binding = installer.validated_binding_preview(self.state, preview, correct=True)
        self.assertIn("Management URL", prompt.call_args_list[0].args[0])
        self.assertIn("Website URL", prompt.call_args_list[1].args[0])
        self.assertEqual(binding["public_url"], "https://site.test/news")
        self.assertEqual(binding["management_url"], "https://site.test/")
        for public, management in (
                ("https://site.test/", "https://site.test/management"),
                ("https://site.test/news", "https://site.test/admin"),
                ("https://site.test/", "https://admin.test/"),
                ("https://site.test/", "https://site.test:8443/")):
            self.state.update(public_url=public, management_url=management)
            with patch("builtins.input") as prompt:
                binding = installer.validated_binding_preview(self.state, preview, correct=True)
            self.assertEqual((binding["public_url"], binding["management_url"]), (public, management))
            prompt.assert_not_called()
        self.state.update(public_url="https://site.test/", management_url="https://site.test/")
        with patch("builtins.input", return_value=":cancel"), redirect_stdout(StringIO()):
            with self.assertRaises(installer.InstallCancelled):
                installer.validated_binding_preview(self.state, preview, correct=True)
        self.state["topology_digest"] = "fixture"
        with patch("builtins.input") as prompt:
            with self.assertRaisesRegex(installer.InstallError, "distinct claims"):
                installer.validated_binding_preview(self.state, preview, correct=True)
        prompt.assert_not_called()
        self.assertEqual(self.events, [])

    def test_direct_binding_fallback_corrects_before_anchoring_and_rechecks_review(self):
        selection = SimpleNamespace(sha256="a" * 64)
        self.state.update(ingress="direct", database="remote", port=8010,
                          public_url="https://site.test/", management_url="https://site.test/")
        original = {"hosts": ["site.test"], "public_url": self.state["public_url"],
                    "management_url": self.state["management_url"]}
        corrected = {**original, "management_url": "https://site.test/admin"}
        def exercise(approve):
            with patch.object(installer, "native_binding_preview", side_effect=[original, corrected]) as preview, \
                    patch("builtins.input", return_value=corrected["management_url"]), \
                    patch.object(installer, "confirm", return_value=approve) as confirm, redirect_stdout(StringIO()):
                result = installer.preview_installation(
                    self.account, Path("/fixture/helper"), Path("/fixture/receipt"),
                    selection, self.state, self.state_path, correct_direct=True)
            self.assertEqual(preview.call_count, 2)
            confirm.assert_called_once()
            return result
        with self.assertRaises(installer.InstallCancelled):
            exercise(False)
        self.assertEqual(self.events, [])
        self.state["management_url"] = original["management_url"]
        self.assertEqual(exercise(True), corrected)
        self.assertEqual(self.durable["native_binding_preview"], corrected)
        self.assertEqual(self.durable["database"], "remote")
        self.assertNotIn("topology_digest", self.durable)
        self.assertEqual(self.events, ["record"])

    def test_port_collision_is_reviewed_and_root_recovery_is_exact(self):
        selection = SimpleNamespace(sha256="a" * 64)
        helper = Path("/fixture/tools/host-lifecycle.py")
        receipt = Path("/fixture/receipt")
        original = {"hosts": ["127.0.0.1"], "public_url": self.state["public_url"],
                    "management_url": self.state["management_url"]}
        new = {"hosts": ["127.0.0.1"], "public_url": "http://127.0.0.1:8020/",
               "management_url": "http://127.0.0.1:8020/management"}
        self.state.update(port=8010, native_binding_preview=original)
        identity = self.state["installation"]
        result = {"installation": identity, "kind": "first-port", "candidate": selection.sha256,
                  "previous_port": 8010, "port": 8020, "state": "review", "review_digest": "c" * 64}
        configured = {**result, "state": "configured"}
        with patch.object(installer, "port_busy", return_value=True), \
                patch.object(installer, "choose_port", return_value=8020), \
                patch.object(installer, "native_binding_preview", return_value=new), \
                patch.object(installer, "confirm", return_value=True), \
                patch.object(installer, "native", side_effect=[
                    json.dumps({"installation": identity, "owned_loopback_listener": False}),
                    json.dumps(result), installer.InstallError("fixture interruption")]), \
                redirect_stdout(StringIO()):
            with self.assertRaisesRegex(installer.InstallError, "fixture interruption"):
                installer.recover_first_port(self.state, self.state_path, self.account, helper, receipt, selection)
        self.assertEqual(self.durable["port"], 8010)
        self.assertEqual(self.durable["pending_backend_port"]["binding"], new)
        self.state = copy.deepcopy(self.durable)
        with patch.object(installer, "native", side_effect=[
                json.dumps({"installation": identity, "backend_port": 8010, "operation_lock": "idle",
                            "pending_transition": {"kind": "first-port"}}),
                json.dumps(result), json.dumps(configured)]) as native, \
                redirect_stdout(StringIO()):
            installer.resume_first_port(self.state, self.state_path, self.account, helper, selection)
        self.assertEqual(self.durable["installation"], identity)
        self.assertEqual(self.durable["port"], 8020)
        self.assertEqual(self.durable["native_binding_preview"], new)
        self.assertEqual(self.durable["management_url"], new["management_url"])
        self.assertNotIn("pending_backend_port", self.durable)
        self.assertEqual(native.call_args.args[-3:], ("--yes", "--expected-review", "c" * 64))

    def test_unapplied_port_proposal_can_be_reviewed_again_after_native_state_changes(self):
        selection = SimpleNamespace(sha256="a" * 64)
        helper = Path("/fixture/tools/host-lifecycle.py")
        identity = self.state["installation"]
        original = {"hosts": ["127.0.0.1"], "public_url": self.state["public_url"],
                    "management_url": self.state["management_url"]}
        new = {"hosts": original["hosts"], "public_url": "http://127.0.0.1:8020/",
               "management_url": "http://127.0.0.1:8020/management"}
        self.state.update(port=8010, native_binding_preview=original,
                          pending_backend_port={"previous_port": 8010, "port": 8020, "binding": new,
                                                "review_digest": "b" * 64})
        result = {"installation": identity, "kind": "first-port", "candidate": selection.sha256,
                  "previous_port": 8010, "port": 8020, "state": "review", "review_digest": "c" * 64}
        with patch.object(installer, "native", side_effect=[
                json.dumps({"installation": identity, "backend_port": 8010, "operation_lock": "idle"}),
                json.dumps(result), json.dumps({**result, "state": "configured"})]) as native, \
                patch.object(installer, "confirm", return_value=True) as confirm, redirect_stdout(StringIO()):
            installer.resume_first_port(self.state, self.state_path, self.account, helper, selection)
        confirm.assert_called_once()
        self.assertEqual(native.call_args.args[-3:], ("--yes", "--expected-review", "c" * 64))
        self.assertEqual(self.durable["port"], 8020)
        self.assertNotIn("pending_backend_port", self.durable)

    def test_unapplied_port_proposal_retires_if_original_listener_recovered(self):
        selection = SimpleNamespace(sha256="a" * 64)
        original = {"hosts": ["127.0.0.1"], "public_url": self.state["public_url"],
                    "management_url": self.state["management_url"]}
        self.state.update(port=8010, native_binding_preview=original,
                          pending_backend_port={"previous_port": 8010, "port": 8020,
                             "binding": {**original, "management_url": "http://127.0.0.1:8020/management"},
                             "review_digest": "b" * 64})
        with patch.object(installer, "native", return_value=json.dumps({
                "installation": self.state["installation"], "backend_port": 8010,
                "operation_lock": "idle", "artifact": selection.sha256,
                "owned_loopback_listener": True})) as native, redirect_stdout(StringIO()):
            installer.resume_first_port(self.state, self.state_path, self.account, Path("/fixture/helper"), selection)
        native.assert_called_once()
        self.assertEqual(self.durable["port"], 8010)
        self.assertEqual(self.durable["native_binding_preview"], original)
        self.assertNotIn("pending_backend_port", self.durable)

    def test_owned_listener_does_not_trigger_first_port_recovery(self):
        selection = SimpleNamespace(sha256="a" * 64)
        self.state["port"] = 8010
        with patch.object(installer, "port_busy", return_value=True), \
                patch.object(installer, "native", return_value=json.dumps({
                    "installation": self.state["installation"], "owned_loopback_listener": True})), \
                patch.object(installer, "choose_port") as choose, \
                patch.object(installer, "confirm") as confirm:
            self.assertFalse(installer.recover_first_port(self.state, self.state_path, self.account,
                             Path("/fixture/helper"), Path("/fixture/receipt"), selection))
        choose.assert_not_called()
        confirm.assert_not_called()
        self.assertEqual(self.events, [])

    def test_port_observation_uses_actual_loopback_listener(self):
        import socket
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            port = listener.getsockname()[1]
            self.assertTrue(installer.port_busy(port))
        self.assertFalse(installer.port_busy(port))

    def test_declined_package_review_is_cancellation_not_failed_install(self):
        plan = {"install": ["postgresql"], "update_candidates": []}
        transaction = {"packages": ["postgresql"], "install": ["postgresql"],
                       "upgrade": [], "remove": []}
        with patch.object(installer.prerequisites, "transaction", return_value=transaction), \
                patch.object(installer, "confirm", return_value=False), \
                patch.object(installer, "apt_run") as execute, \
                patch.object(installer.prerequisites, "discover") as discover, redirect_stdout(StringIO()):
            with self.assertRaisesRegex(installer.InstallCancelled, "transaction declined"):
                installer.provision_packages(self.state, plan)
        execute.assert_not_called()
        discover.assert_not_called()

    def test_declined_index_refresh_is_cancellation_without_host_effects(self):
        plan = {"install": ["postgresql"], "update_candidates": []}
        with patch.object(installer.prerequisites, "transaction",
                          side_effect=installer.prerequisites.PrerequisiteError("index unavailable")), \
                patch.object(installer, "confirm", return_value=False), \
                patch.object(installer, "apt_run") as execute:
            with self.assertRaisesRegex(installer.InstallCancelled, "refresh declined"):
                installer.provision_packages(self.state, plan)
        execute.assert_not_called()

    def test_native_preview_is_anchored_before_database_preparation(self):
        selection = SimpleNamespace(name='fixture.tar.gz', sha256='a'*64, source_commit='b'*40,
                                    target='x86_64-unknown-linux-gnu', version='0.1.0')
        build = {'source_commit': selection.source_commit, 'target': selection.target,
                 'version': selection.version, 'profile': 'release'}
        binding = {'public_url': self.state['public_url'], 'management_url': self.state['management_url'], 'hosts': ['127.0.0.1']}
        helper = Path('/fixture/tools/host-lifecycle.py')
        receipt = Path('/fixture/fixture.tar.gz.release.json')
        with patch.object(installer, 'user_run', return_value=json.dumps({'build': build, 'bindings': binding}).encode()):
            self.assertEqual(installer.preview_installation(self.account, helper, receipt, selection, self.state, self.state_path), binding)
            self.assertEqual(self.durable['native_binding_preview'], binding)
            installer.preview_installation(self.account, helper, receipt, selection, self.state, self.state_path)
            self.assertEqual(self.events, ['record'])
        with patch.object(installer, 'user_run', return_value=json.dumps({'build': build, 'bindings': {**binding, 'management_url': 'http://127.0.0.1:8010/other'}}).encode()):
            with self.assertRaisesRegex(installer.InstallError, 'preview changed'):
                installer.preview_installation(self.account, helper, receipt, selection, self.state, self.state_path)


    def test_direct_topology_separates_publication_and_trusts_native_proxy(self):
        self.state["ingress"] = "direct"
        with tempfile.TemporaryDirectory() as tmp, patch.object(installer, "HOME", Path(tmp) / "achrix"):
            topology = self.prepare()
            root = Path(topology["sites"][0]["publication_root"])
            private = Path(topology["sites"][0]["private_root"])
            self.assertFalse(root.is_relative_to(installer.HOME))
            self.assertEqual(private, installer.HOME / "private")
            self.assertEqual(topology["trusted_proxies"], ["127.0.0.1"])
            self.assertEqual(root.parent.parent.name, "achrix-public-" + self.state["installation"])
            with patch.object(installer, "prepare_direct_parent") as parent, patch.object(installer, "user_run") as run:
                installer.prepare_site_roots(self.state, self.account, topology)
                parent.assert_called_once_with(self.state, self.account)
                self.assertEqual(run.call_args.args[1][-4:], [private, root, "direct", installer.HOME / "media"])
                topology["sites"][0]["publication_root"] = str(private)
                with self.assertRaisesRegex(installer.InstallError, "Retained site roots"):
                    installer.prepare_site_roots(self.state, self.account, topology)
        self.state["ingress"] = "local"
        topology = installer.initial_topology(self.state, installer.local_urls(self.state, 5432))
        self.assertEqual(topology["sites"][0]["publication_root"], str(installer.HOME / "publication"))
        self.assertEqual(topology["site_data_pools"][0]["placement"], "shared")
        self.assertEqual(topology["media_pools"][0]["placement"], "shared")
        self.assertEqual(topology["sites"][0]["media_pool_id"], topology["media_pools"][0]["id"])
        self.assertNotIn("reuse_domain", topology["media_pools"][0])
        self.assertEqual(topology["trusted_proxies"], [])

    def test_direct_namespace_collision_precedes_topology_anchor(self):
        self.state["ingress"] = "direct"
        with tempfile.TemporaryDirectory() as tmp, patch.object(installer, "HOME", Path(tmp) / "achrix"):
            container = installer.direct_publication_root(self.state).parent.parent
            container.mkdir()
            (container / "unrelated").write_text("retain")
            with self.assertRaisesRegex(installer.InstallError, "Unowned direct publication"):
                self.prepare()
            self.assertEqual((container / "unrelated").read_text(), "retain")
            self.assertEqual(self.events, [])
            self.assertIsNone(self.durable)

    def test_direct_parent_requires_reviewed_topology(self):
        self.state["ingress"] = "direct"
        with tempfile.TemporaryDirectory() as tmp, patch.object(installer, "HOME", Path(tmp) / "achrix"):
            with self.assertRaisesRegex(installer.InstallError, "protected topology"):
                installer.prepare_direct_parent(self.state, self.account)
            self.assertFalse(installer.direct_publication_root(self.state).parent.parent.exists())


class ManagedPlacementTests(unittest.TestCase):
    """The real host review adapter with modeled native/systemd observations."""

    def setUp(self):
        host_spec = importlib.util.spec_from_file_location(
            "host_lifecycle", Path(__file__).with_name("host-lifecycle.py"))
        self.host = importlib.util.module_from_spec(host_spec)
        host_spec.loader.exec_module(self.host)
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        base = Path(temp.name)
        root = base / "runtime"
        root.mkdir()
        self.install = self.host.Installation(root)
        self.digest = "a" * 64
        self.site = "10000000-0000-4000-8000-000000000002"
        self.operation = "10000000-0000-4000-8000-000000000003"
        self.source = "10000000-0000-4000-8000-000000000004"
        self.destination = "10000000-0000-4000-8000-000000000005"
        self.media = "10000000-0000-4000-8000-000000000006"
        self.topology = base / "topology.json"
        self.env = base / "runtime.env"
        self.host.write_json(self.topology, {"installation_id": "10000000-0000-4000-8000-000000000001"})
        self.env.write_text("FIXTURE=retained\n")
        self.env.chmod(0o600)
        self.install.config = {"installation": "10000000-0000-4000-8000-000000000001",
                               "topology": str(self.topology), "environment": str(self.env)}
        self.host.write_json(self.install.config_file, self.install.config)
        self.phase = "planned"
        self.native_review = "b" * 64
        self.native_calls = []
        self.target_pool = None
        self.target_media = "private"
        self.corrupt_receipt = False

        def native(tree, *args, capture=False):
            self.assertTrue(capture)
            self.assertEqual(args[0:5], ("achrix:move-site-placement", "--site",
                                         self.site, "--operation-id", self.operation))
            requested = list(args[5:])
            if self.target_pool:
                self.assertEqual(requested[0:2], ["--target-pool", self.target_pool])
                requested = requested[2:]
            if self.target_media:
                self.assertEqual(requested[0:2], ["--target-media-pool", self.target_media])
                requested = requested[2:]
            self.native_calls.append(requested)
            if requested != ["--plan"]:
                self.assertEqual(requested, ["--expected-review", self.native_review])
                self.phase = "committed"
            result = {"phase": self.phase, "review_digest": self.native_review, "move": {
                "site": self.site, "operation": self.operation,
                "source_pool": self.source, "target_pool": self.target_pool or self.source,
                "source_media_epoch": 1 if self.target_media else None,
                "target_media_pool": None if self.target_media in (None, "private") else self.target_media,
                "review_digest": self.native_review}}
            if self.corrupt_receipt:
                result["move"]["site"] = self.destination
            return SimpleNamespace(stdout=json.dumps(result))

        for owner, name, callback in (
                (self.install, "active", lambda: self.digest),
                (self.install, "release", lambda *args: (root / "tree", {})),
                (self.install, "owned_unit", lambda: {"ActiveState": "active"}),
                (self.install, "pid_matches", lambda *args: True),
                (self.install, "pending_activation", lambda: False),
                (self.install, "native", native)):
            mock = patch.object(owner, name, side_effect=callback)
            mock.start()
            self.addCleanup(mock.stop)
        for name in ("stop", "restart", "start_owned"):
            mock = patch.object(self.install, name, side_effect=AssertionError("unexpected installation-wide effect"))
            mock.start()
            self.addCleanup(mock.stop)

    def request(self, yes=False, review=None):
        with redirect_stdout(StringIO()) as output:
            self.install.move_placement(self.site, self.operation, self.target_pool,
                                        self.target_media, yes, review)
        return json.loads(output.getvalue())

    def test_exact_private_move_review_and_reentry(self):
        initial = self.install.configuration_identity()
        plan = self.request()
        self.assertEqual(plan["native"]["phase"], "planned")
        self.assertEqual(self.native_calls, [["--plan"]])
        with self.assertRaisesRegex(self.host.HostError, "review changed"):
            self.request(True, "0" * 64)
        self.assertEqual(self.phase, "planned")
        self.assertEqual(self.request(True, plan["review_digest"])["native"]["phase"], "committed")
        self.assertEqual(self.request(True, plan["review_digest"])["native"]["phase"], "committed")
        self.assertEqual(self.native_calls.count(["--expected-review", self.native_review]), 1)
        self.assertEqual(self.install.configuration_identity(), initial)
        self.assertFalse(self.install.pending.exists())

    def test_combined_and_database_only_exact_targets(self):
        self.target_pool = self.destination
        self.target_media = self.media
        plan = self.request()
        self.assertEqual(self.request(True, plan["review_digest"])["native"]["phase"], "committed")
        # A different intended move has its own operation identity and
        # native review. The previous committed operation is not reused.
        self.source, self.destination = self.destination, self.source
        self.target_pool = self.destination
        self.target_media = None
        self.operation = "10000000-0000-4000-8000-000000000007"
        self.native_review = "c" * 64
        self.phase = "planned"
        self.native_calls.clear()
        plan = self.request()
        self.assertEqual(self.request(True, plan["review_digest"])["native"]["phase"], "committed")
        self.assertEqual(self.native_calls.count(["--expected-review", self.native_review]), 1)

    def test_review_binds_configuration_and_conflicting_transitions(self):
        plan = self.request()
        self.host.write_json(self.topology, {"installation_id": self.install.config["installation"],
                                             "fixture_revision": 2})
        with self.assertRaisesRegex(self.host.HostError, "review changed"):
            self.request(True, plan["review_digest"])
        self.assertEqual(self.phase, "planned")
        current = self.request()
        self.assertNotEqual(plan["review_digest"], current["review_digest"])
        self.host.write_json(self.install.pending, {"kind": "apply"})
        count = len(self.native_calls)
        with self.assertRaisesRegex(self.host.HostError, "pending installation transition"):
            self.request(True, current["review_digest"])
        self.assertEqual(len(self.native_calls), count)

    def test_mismatched_native_receipt_is_not_accepted(self):
        self.corrupt_receipt = True
        with self.assertRaisesRegex(self.host.HostError, "receipt differs"):
            self.request()
        self.assertEqual(self.native_calls, [["--plan"]])
        self.assertEqual(self.phase, "planned")


class FirstPortRecoveryTests(unittest.TestCase):
    """Exercise the actual native journal/files with isolated systemd observations."""
    def setUp(self):
        host_spec = importlib.util.spec_from_file_location(
            "host_lifecycle", Path(__file__).with_name("host-lifecycle.py"))
        self.host = importlib.util.module_from_spec(host_spec)
        host_spec.loader.exec_module(self.host)
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        root = self.home / "runtime"
        root.mkdir()
        self.install = self.host.Installation(root)
        self.install.releases.mkdir()
        self.install.storage.mkdir()
        self.digest = "a" * 64
        self.tree = self.install.releases / self.digest / "tree"
        self.tree.mkdir(parents=True)
        self.topology = self.home / "topology.json"
        self.environment = self.home / "runtime.env"
        self.id = "10000000-0000-4000-8000-000000000001"
        self.site = "10000000-0000-4000-8000-000000000002"
        self.host.write_json(self.topology, {"installation_id": self.id, "sites": [{"id": self.site}]})
        self.environment.write_text("FIXTURE_ENVIRONMENT=retained\n")
        self.environment.chmod(0o600)
        self.install.config = {"format": "achrix-systemd-user-v1", "installation": self.id,
                               "topology": str(self.topology), "environment": str(self.environment),
                               "port": 8010, "health_host": "127.0.0.1"}
        self.host.write_json(self.install.config_file, self.install.config)
        self.original_identity = self.install.configuration_identity()
        self.build = {"source_commit": "b" * 40}
        self.plan = {"installation": self.id, "build": self.build, "configured_sites": 1,
                     "registered_sites": [], "targets": [{"scope": "control", "pending": ["initial"],
                        "database_identity": {"fixture": "physical-control"}}]}
        self.active = None
        self.unit = {"LoadState": "not-found", "ActiveState": "inactive", "MainPID": "0",
                     "UnitFileState": "disabled"}
        for owner, name, callback in (
                (self.install, "release", lambda *args, **kwargs: (self.tree, self.build)),
                (self.install, "active", lambda: self.active),
                (self.install, "native_plan", lambda *args: copy.deepcopy(self.plan)),
                (self.install, "listener_matches", lambda *args: False),
                (self.install, "maintenance_idle", lambda: None),
                (self.host, "unit_state", lambda *args: dict(self.unit))):
            mock = patch.object(owner, name, side_effect=callback)
            mock.start()
            self.addCleanup(mock.stop)
        self.systemctl = patch.object(self.host, "systemctl")
        self.native_systemctl = self.systemctl.start()
        self.addCleanup(self.systemctl.stop)

    def request(self, *, yes=False, review=None, port=8020):
        with redirect_stdout(StringIO()) as output:
            self.install.first_port(self.digest, 8010, port, yes=yes, expected_review=review)
        return json.loads(output.getvalue())

    def receipt(self, phase):
        return {"kind": "apply", "candidate": self.digest, "previous": None,
                "configuration": self.original_identity, "plan": copy.deepcopy(self.plan), "phase": phase}

    def assert_new_port(self):
        actual = self.host.read_json(self.install.config_file)
        self.assertEqual(actual["port"], 8020)
        self.assertEqual(self.install.configuration_identity()["topology"], self.original_identity["topology"])
        self.assertEqual(self.install.configuration_identity()["environment"], self.original_identity["environment"])

    def test_reviewed_human_apply_rechecks_digest_without_reprinting(self):
        self.install.human = True
        with patch.object(self.install, "stage", return_value=(self.tree, self.build)), \
                patch.object(self.install, "report") as report, patch.object(self.install, "stop") as stop:
            plan = self.install.apply(None, self.digest, False, 1, plan_only=True)
            report.assert_called_once_with(plan)
            self.plan["targets"][0]["pending"].append("drift")
            with self.assertRaisesRegex(self.host.HostError, "review changed"):
                self.install.apply(None, self.digest, True, 1, expected_review=plan["review_digest"])
            stop.assert_not_called()
            self.assertEqual(report.call_count, 1)

    def test_first_port_before_native_transition_is_reviewed_and_idempotent(self):
        review = self.request()
        self.assertEqual(review["state"], "review")
        self.assertEqual(self.install.configuration_identity(), self.original_identity)
        self.assertFalse(self.install.pending.exists())
        with self.assertRaisesRegex(self.host.HostError, "review changed"):
            self.request(yes=True, review="0" * 64)
        self.assertFalse(self.install.pending.exists())
        self.assertEqual(self.request(yes=True, review=review["review_digest"])["state"], "configured")
        self.assert_new_port()
        self.assertFalse(self.install.pending.exists())
        before = self.install.config_file.stat().st_ino
        self.assertEqual(self.request(yes=True, review=review["review_digest"])["state"], "configured")
        self.assertEqual(self.install.config_file.stat().st_ino, before)
        self.native_systemctl.assert_not_called()

    def test_missing_transition_kind_fails_closed(self):
        prior = self.receipt("prepared")
        del prior["kind"]
        self.host.write_json(self.install.pending, prior)
        with self.assertRaisesRegex(self.host.HostError, "Unrecognized retained transition"):
            self.request(yes=True)
        self.assertEqual(self.host.read_json(self.install.pending), prior)
        self.assertEqual(self.install.configuration_identity(), self.original_identity)
        self.native_systemctl.assert_not_called()

    def test_port_conflict_preserves_prepared_migration_receipt(self):
        prior = self.receipt("prepared")
        self.host.write_json(self.install.pending, prior)
        review = self.request()
        self.assertEqual(self.host.read_json(self.install.pending), prior)
        self.request(yes=True, review=review["review_digest"])
        self.assert_new_port()
        self.assertEqual(self.host.read_json(self.install.pending),
                         {**prior, "configuration": self.install.configuration_identity()})
        self.assertFalse(self.install.last.exists())
        self.native_systemctl.assert_not_called()

    def test_first_activation_port_recovery_resumes_after_config_write(self):
        prior = self.receipt("activation_pending")
        self.host.write_json(self.install.last, prior)
        self.plan["targets"][0]["pending"] = []
        self.active = self.digest
        self.unit.update(LoadState="loaded", ActiveState="failed", UnitFileState="enabled",
                         FragmentPath=str(self.install.unit_path), DropInPaths="")
        old_unit = self.install.unit_bytes()
        self.host.write_atomic(self.install.unit_path, old_unit)
        review = self.request()
        original_write = self.host.write_atomic
        def interrupted(path, data):
            if path == self.install.unit_path:
                raise OSError("fixture interrupted unit publication")
            return original_write(path, data)
        with patch.object(self.host, "write_atomic", side_effect=interrupted):
            with self.assertRaisesRegex(OSError, "interrupted unit publication"):
                self.request(yes=True, review=review["review_digest"])
        self.assert_new_port()
        self.assertEqual(self.install.unit_path.read_bytes(), old_unit)
        self.assertEqual(self.host.read_json(self.install.last), prior)
        self.assertEqual(self.host.read_json(self.install.pending)["kind"], "first-port")
        observed = self.install.observe()
        self.assertEqual(observed["pending_transition"]["kind"], "first-port")
        self.assertIsNone(observed["running_exact_artifact"])
        self.assertIsNone(observed["owned_loopback_listener"])
        self.install.load()
        self.assertEqual(self.request()["review_digest"], review["review_digest"])
        with self.assertRaisesRegex(self.host.HostError, "exact retained"):
            self.request(port=8030, yes=True, review=review["review_digest"])
        self.request(yes=True, review=review["review_digest"])
        self.assert_new_port()
        self.assertIn(b"SERVER_PORT=8020", self.install.unit_path.read_bytes())
        self.assertFalse(self.install.pending.exists())
        self.assertEqual(self.host.read_json(self.install.last),
                         {**prior, "configuration": self.install.configuration_identity()})
        self.native_systemctl.assert_called_once_with("daemon-reload")
        # An acknowledgement retry must not restart or rewrite the service.
        self.request(yes=True, review=review["review_digest"])
        self.native_systemctl.assert_called_once_with("daemon-reload")

    def test_port_recovery_after_receipt_write_before_pending_removal(self):
        prior = self.receipt("activation_pending")
        self.host.write_json(self.install.last, prior)
        self.plan["targets"][0]["pending"] = []
        self.active = self.digest
        self.unit.update(LoadState="loaded", ActiveState="failed", UnitFileState="enabled",
                         FragmentPath=str(self.install.unit_path), DropInPaths="")
        self.host.write_atomic(self.install.unit_path, self.install.unit_bytes())
        review = self.request()
        original_unlink = Path.unlink
        def interrupted(path, *args, **kwargs):
            if path == self.install.pending:
                raise OSError("fixture interrupted acknowledgement")
            return original_unlink(path, *args, **kwargs)
        with patch.object(Path, "unlink", interrupted):
            with self.assertRaisesRegex(OSError, "interrupted acknowledgement"):
                self.request(yes=True, review=review["review_digest"])
        self.assert_new_port()
        self.assertEqual(self.host.read_json(self.install.last),
                         {**prior, "configuration": self.install.configuration_identity()})
        self.assertEqual(self.host.read_json(self.install.pending)["kind"], "first-port")
        self.install.load()
        self.request(yes=True, review=review["review_digest"])
        self.assertFalse(self.install.pending.exists())
        self.assertEqual(self.host.read_json(self.install.last),
                         {**prior, "configuration": self.install.configuration_identity()})

    def test_coordinator_acknowledges_new_port_after_independent_native_activation(self):
        prior = self.receipt("activation_pending")
        self.host.write_json(self.install.last, prior)
        self.plan["targets"][0]["pending"] = []
        self.active = self.digest
        self.unit.update(LoadState="loaded", ActiveState="failed", UnitFileState="enabled",
                         FragmentPath=str(self.install.unit_path), DropInPaths="")
        self.host.write_atomic(self.install.unit_path, self.install.unit_bytes())
        review = self.request()
        original = {"hosts": ["127.0.0.1"], "public_url": "http://127.0.0.1:8010/",
                    "management_url": "http://127.0.0.1:8010/management"}
        updated = {"hosts": original["hosts"], "public_url": "http://127.0.0.1:8020/",
                   "management_url": "http://127.0.0.1:8020/management"}
        state = {"installation": self.id, "port": 8010, "native_binding_preview": original,
                 "pending_backend_port": {"previous_port": 8010, "port": 8020,
                                          "binding": updated, "review_digest": review["review_digest"]}}
        # Native port commit succeeds, but the coordinator never records it.
        self.request(yes=True, review=review["review_digest"])
        self.assert_new_port()
        self.assertFalse(self.install.pending.exists())
        self.assertEqual(state["port"], 8010)
        with patch.object(self.install, "ensure_unit"), patch.object(self.install, "start_owned"):
            self.install.activate_update(self.host.read_json(self.install.last), 30)
        self.assertEqual(self.host.read_json(self.install.last)["phase"], "verified")
        self.unit.update(ActiveState="active", MainPID="42")
        # Native setup may have progressed independently too. Acknowledging a
        # committed port is an observation, not another first-use change.
        self.plan["registered_sites"] = [{"id": self.site}]
        watched = (self.install.config_file, self.install.unit_path, self.install.last,
                   self.topology, self.environment)
        before = [(path.stat().st_ino, path.read_bytes()) for path in watched]
        self.native_systemctl.reset_mock()
        def native(account, helper, *args, capture=False):
            if args == ("status",):
                return json.dumps(self.install.observe())
            self.assertEqual(args, ("first-port", "--sha256", self.digest,
                                    "--previous-port", "8010", "--port", "8020"))
            return json.dumps(self.request())
        state_path = self.home / "coordinator.json"
        installer.atomic_json(state_path, state)
        with patch.object(installer, "native", side_effect=native) as call, \
                patch.object(installer, "confirm") as confirm, redirect_stdout(StringIO()):
            installer.resume_first_port(state, state_path, None, None,
                                        SimpleNamespace(sha256=self.digest))
        self.assertEqual(call.call_count, 2)
        confirm.assert_not_called()
        self.assertEqual(state["port"], 8020)
        self.assertEqual(state["native_binding_preview"], updated)
        self.assertNotIn("pending_backend_port", state)
        self.assertEqual(json.loads(state_path.read_text()), state)
        self.assertEqual([(path.stat().st_ino, path.read_bytes()) for path in watched], before)
        self.native_systemctl.assert_not_called()
        self.assertFalse(self.install.pending.exists())
        self.assert_new_port()

    def test_verified_port_acknowledgement_requires_exact_settled_configuration(self):
        prior = self.receipt("activation_pending")
        self.host.write_json(self.install.last, prior)
        self.plan["targets"][0]["pending"] = []
        self.active = self.digest
        self.unit.update(LoadState="loaded", ActiveState="failed", UnitFileState="enabled",
                         FragmentPath=str(self.install.unit_path), DropInPaths="")
        self.host.write_atomic(self.install.unit_path, self.install.unit_bytes())
        review = self.request()
        self.request(yes=True, review=review["review_digest"])
        with patch.object(self.install, "ensure_unit"), patch.object(self.install, "start_owned"), \
                redirect_stdout(StringIO()):
            self.install.activate_update(self.host.read_json(self.install.last), 30)
        verified = self.host.read_json(self.install.last)
        self.native_systemctl.reset_mock()
        with patch.object(self.install, "native_plan", side_effect=AssertionError("Acknowledgement must be read-only")):
            self.assertEqual(self.request()["state"], "configured")
            for drift in ({"configuration": self.original_identity}, {"candidate": "c" * 64},
                          {"previous": self.digest}, {"plan": {**verified["plan"], "installation": self.site}}):
                self.host.write_json(self.install.last, {**verified, **drift})
                with self.assertRaisesRegex(self.host.HostError, "differs from the retained"):
                    self.request()
            self.host.write_json(self.install.last, verified)
            self.active = "d" * 64
            with self.assertRaisesRegex(self.host.HostError, "differs from the retained"):
                self.request()
        self.active = self.digest
        # The acknowledgement must not enable changing an already verified port.
        with self.assertRaisesRegex(self.host.HostError, "before a verified"):
            self.request(port=8030)
        self.native_systemctl.assert_not_called()
        self.assertEqual(self.host.read_json(self.install.last), verified)
        self.assert_new_port()

    def test_registered_or_previously_verified_installation_is_unchanged(self):
        self.plan["registered_sites"] = [{"id": self.site}]
        with self.assertRaisesRegex(self.host.HostError, "unregistered"):
            self.request()
        self.plan["registered_sites"] = []
        prior = self.receipt("verified")
        self.host.write_json(self.install.last, prior)
        with self.assertRaisesRegex(self.host.HostError, "before a verified"):
            self.request()
        self.assertEqual(self.install.configuration_identity(), self.original_identity)
        self.assertEqual(self.host.read_json(self.install.last), prior)
        self.assertFalse(self.install.pending.exists())
        self.native_systemctl.assert_not_called()


class RefreshActivationTests(unittest.TestCase):
    """Real temporary owned files, deterministic native service observations.

    No privileged host operation occurs in this fixture. The separately
    opted-in native service fixture exercises actual Nginx and systemd.
    """
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.path = self.root / "installation.json"
        self.include = self.root / "conf.d" / "owned.conf"
        self.dropin = self.root / "systemd" / "nginx.service.d" / "owned.conf"
        self.sibling = self.include.with_name("unrelated.conf")
        for path in (self.include, self.dropin):
            path.parent.mkdir(parents=True)
        self.sibling.write_text("unrelated")
        self.previous = {"phase": "configured", "unit": "nginx.service",
                         "original_argv": ["/usr/sbin/nginx"],
                         "wrapped_argv": ["previous-argv"],
                         "include": str(self.include), "configuration": "previous-config",
                         "dropin": str(self.dropin), "override": "previous-override",
                         "publication": str(self.root / "publication"),
                         "prior_active": "active", "prior_enabled": "enabled",
                         "profile_sha256": "a" * 64}
        self.candidate = {**self.previous, "phase": "reviewed", "previous": copy.deepcopy(self.previous),
                          "configuration": "candidate-config", "override": "candidate-override",
                          "wrapped_argv": ["candidate-argv"], "profile_sha256": "b" * 64,
                          "prior_invocation": "prior"}
        self.state = {"direct_activation": copy.deepcopy(self.candidate)}
        self.include.write_text(self.previous["configuration"])
        self.dropin.write_text(self.previous["override"])
        self.argv = self.previous["wrapped_argv"]
        self.invocation = "prior"
        self.active = "active"
        self.restarts = 0
        self.reloads = 0
        self.invalid_candidate = False
        self.fail_candidate_start = False

        def execute(argv):
            self.assertEqual(argv[0], "systemctl")
            if argv[1] == "daemon-reload":
                self.reloads += 1
                if not self.dropin.exists():
                    self.argv = self.previous["original_argv"]
                elif self.dropin.read_text() == self.candidate["override"]:
                    self.argv = self.candidate["wrapped_argv"]
                else:
                    self.argv = self.previous["wrapped_argv"]
            elif argv[1] in ("restart", "start"):
                self.restarts += 1
                if self.fail_candidate_start and self.argv == self.candidate["wrapped_argv"]:
                    self.active = "failed"
                    raise installer.InstallError("fixture candidate start failed")
                self.active = "active"
                self.invocation = "invocation-" + str(self.restarts)
            elif argv[1] == "stop":
                self.active = "inactive"
            else:
                self.fail(f"unexpected native effect {argv}")

        def checked(argv, include):
            return {"shared_configuration_verified": not (
                self.invalid_candidate and self.include.read_text() == self.candidate["configuration"])}

        def observe(record):
            return {"state": "fixture-readers", "complete_inventory_verified": self.active == "active",
                    "invocation": self.invocation}

        for obj, name, callback in (
                (installer.source, "protected_root_directory", lambda path: None),
                (installer.source, "protected_root_artifact", lambda path: path),
                (installer, "execute", execute),
                (installer.ingress, "unit_start_observation", lambda unit: {"argv": self.argv}),
                (installer.ingress, "native_service_state", lambda unit: {
                    "unit": unit, "active": self.active, "enabled": "enabled"}),
                (installer.ingress, "unit_process_snapshot", lambda unit: (
                    {"invocation": self.invocation} if self.active == "active" else None)),
                (installer.ingress, "checked_service_configuration", checked),
                (installer, "direct_reader_observation", observe)):
            mock = patch.object(obj, name, side_effect=callback)
            mock.start()
            self.addCleanup(mock.stop)
        installer.atomic_json(self.path, self.state)

    def apply(self):
        return installer.apply_direct_activation(self.state, self.path)

    def assert_previous(self):
        self.assertEqual(self.include.read_text(), self.previous["configuration"])
        self.assertEqual(self.dropin.read_text(), self.previous["override"])
        self.assertEqual(self.argv, self.previous["wrapped_argv"])
        self.assertEqual(self.active, "active")
        self.assertEqual(self.state["direct_activation"], self.previous)
        self.assertEqual(json.loads(self.path.read_text())["direct_activation"], self.previous)
        self.assertEqual(self.sibling.read_text(), "unrelated")

    def assert_candidate(self):
        self.assertEqual(self.include.read_text(), self.candidate["configuration"])
        self.assertEqual(self.dropin.read_text(), self.candidate["override"])
        self.assertEqual(self.argv, self.candidate["wrapped_argv"])
        self.assertEqual(self.state["direct_activation"]["profile_sha256"], self.candidate["profile_sha256"])
        self.assertEqual(self.state["direct_activation"]["phase"], "configured")
        self.assertNotIn("previous", self.state["direct_activation"])
        self.assertEqual(json.loads(self.path.read_text()), self.state)
        self.assertEqual(self.sibling.read_text(), "unrelated")

    def test_removal_invalid_sibling_restores_files_without_disturbing_service(self):
        self.state["direct_activation"] = copy.deepcopy(self.previous)
        self.sibling.write_text("invalid directive")

        def check(argv):
            self.assertEqual(argv, self.previous["original_argv"])
            self.assertFalse(self.include.exists())
            self.assertFalse(self.dropin.exists())
            return {"shared_configuration_verified": self.sibling.read_text() == "fixed"}

        with patch.object(installer.ingress, "checked_service_configuration", side_effect=check):
            with self.assertRaisesRegex(installer.InstallError, "failed validation"):
                installer.rollback_direct_activation(self.state, self.path)
            self.assertEqual(self.include.read_text(), self.previous["configuration"])
            self.assertEqual(self.dropin.read_text(), self.previous["override"])
            self.assertEqual(self.sibling.read_text(), "invalid directive")
            self.assertEqual((self.active, self.invocation, self.restarts, self.reloads), ("active", "prior", 0, 0))
            self.state = json.loads(self.path.read_text())
            self.assertEqual(self.state["direct_activation"]["phase"], "rollback-required")
            self.sibling.write_text("fixed")
            installer.rollback_direct_activation(self.state, self.path)
            self.assertEqual(self.restarts, 1)
            self.assertEqual(self.state["direct_activation"]["phase"], "rolled-back")

    def test_initial_conflict_before_staging_or_after_owned_write(self):
        for staged in (False, True):
            with self.subTest(staged=staged):
                self.include.unlink(missing_ok=True)
                self.dropin.unlink(missing_ok=True)
                self.argv = self.previous["original_argv"]
                record = dict(self.previous, phase="reviewed", configuration="    listen 0.0.0.0:80;")
                self.state = {"direct_activation": record, "native_prepared": True}
                observed = []
                def check(argv, include):
                    observed.append(self.include.exists())
                    return {"shared_configuration_verified": True,
                            "http_conflicts": {"0.0.0.0": "implicit-default"} if staged == observed[-1] else {}}
                with patch.object(installer.ingress, "checked_service_configuration", side_effect=check):
                    with self.assertRaisesRegex(installer.InstallError, "default_server"):
                        self.apply()
                self.assertEqual(observed, [False, True] if staged else [False])
                self.assertFalse(self.include.exists())
                self.assertFalse(self.dropin.exists())
                self.assertEqual(self.restarts, 0)
                self.assertTrue(self.state["native_prepared"])
                self.assertEqual(self.sibling.read_text(), "unrelated")

    def test_staged_listener_conflict_restores_previous_without_restart(self):
        self.state["direct_activation"]["configuration"] = "    listen 0.0.0.0:80;"
        self.state["public_url"] = "https://site.test/news"
        def check(argv, include):
            conflict = Path(include).read_text() != self.previous["configuration"]
            return {"shared_configuration_verified": True,
                    "http_conflicts": {"0.0.0.0": "address-specific"} if conflict else {}}
        with patch.object(installer.ingress, "checked_service_configuration", side_effect=check):
            with self.assertRaisesRegex(installer.InstallError, "address-specific.*nginx -t"):
                self.apply()
        self.assert_previous()
        self.assertEqual(self.restarts, 0)
        self.assertEqual(json.loads(self.path.read_text())["public_url"], "https://site.test/news")

    def test_recovery_rechecks_sibling_routing_after_prompt(self):
        self.state["direct_activation"]["configuration"] = "    listen 0.0.0.0:80;"
        with patch.object(installer, "check_http_owners"):
            self.assertTrue(self.apply()["complete_inventory_verified"])
        restarts = self.restarts
        good = {"shared_configuration_verified": True}
        bad = {**good, "http_conflicts": {"0.0.0.0": "address-specific"}}
        with patch.object(installer, "direct_reader_observation", return_value={"complete_inventory_verified": False}), \
                patch.object(installer, "confirm", return_value=True), \
                patch.object(installer.ingress, "checked_service_configuration", side_effect=[good, bad]):
            with self.assertRaisesRegex(installer.InstallError, "address-specific"):
                self.apply()
        self.assertEqual(self.restarts, restarts)

    def test_configured_recovery_rechecks_ownership_after_consent(self):
        self.assertTrue(self.apply()["complete_inventory_verified"])
        restarts = self.restarts
        with patch.object(installer, "direct_reader_observation", return_value={"complete_inventory_verified": False}), \
                patch.object(installer, "confirm", return_value=True), \
                patch.object(installer, "check_http_owners", side_effect=installer.InstallError("port taken")):
            with self.assertRaisesRegex(installer.InstallError, "port taken"):
                self.apply()
        self.assertEqual(self.restarts, restarts)
        self.assert_candidate()

    def test_refresh_activates_once_and_exact_reentry_does_not_restart(self):
        self.assertTrue(self.apply()["complete_inventory_verified"])
        self.assert_candidate()
        self.assertEqual(self.restarts, 1)
        self.assertTrue(self.apply()["complete_inventory_verified"])
        self.assertEqual(self.restarts, 1)
        self.assertEqual(self.reloads, 1)

    def test_invalid_candidate_restores_predecessor_without_restart(self):
        self.invalid_candidate = True
        with self.assertRaisesRegex(installer.InstallError, "candidate"):
            self.apply()
        self.assert_previous()
        self.assertEqual(self.restarts, 0)

    def test_failed_candidate_start_restores_previous_files_and_service(self):
        self.fail_candidate_start = True
        with self.assertRaisesRegex(installer.InstallError, "fixture candidate start"):
            self.apply()
        self.assert_previous()
        self.assertEqual(self.restarts, 2)

    def test_lost_activation_acknowledgement_does_not_restart_again(self):
        durable = installer.atomic_json
        def interrupted(path, state):
            if state["direct_activation"]["phase"] == "configured":
                raise OSError("fixture lost acknowledgement")
            durable(path, state)
        with patch.object(installer, "atomic_json", side_effect=interrupted):
            with self.assertRaisesRegex(OSError, "lost acknowledgement"):
                self.apply()
        self.assertEqual(self.restarts, 1)
        self.state = json.loads(self.path.read_text())
        self.assertEqual(self.state["direct_activation"]["phase"], "start-requested")
        self.assertTrue(self.apply()["complete_inventory_verified"])
        self.assert_candidate()
        self.assertEqual(self.restarts, 1)
        self.assertEqual(self.reloads, 1)

    def test_start_requested_cannot_mistake_previous_enrolled_readers_for_new(self):
        record = self.state["direct_activation"]
        record.update(phase="start-requested", restart_from_invocation="prior")
        self.include.write_text(record["configuration"])
        self.dropin.write_text(record["override"])
        self.argv = record["wrapped_argv"]
        installer.atomic_json(self.path, self.state)
        self.assertTrue(self.apply()["complete_inventory_verified"])
        self.assert_candidate()
        self.assertEqual(self.restarts, 1)
        self.assertNotEqual(self.invocation, "prior")

    def test_partial_owned_file_publication_can_resume(self):
        self.include.write_text(self.candidate["configuration"])
        self.assertTrue(self.apply()["complete_inventory_verified"])
        self.assert_candidate()
        self.assertEqual(self.restarts, 1)

    def test_unknown_owned_file_drift_refuses_all_effects(self):
        self.dropin.write_text("unreviewed external change")
        with self.assertRaisesRegex(installer.InstallError, "configuration changed"):
            self.apply()
        self.assertEqual(self.include.read_text(), self.previous["configuration"])
        self.assertEqual(self.dropin.read_text(), "unreviewed external change")
        self.assertEqual(self.restarts, 0)
        self.assertEqual(self.reloads, 0)

    def test_rollback_reentry_preserves_previous_profile(self):
        record = self.state["direct_activation"]
        record.update(phase="rollback-required", rollback_restart_required=False)
        self.include.write_text(record["configuration"])
        installer.atomic_json(self.path, self.state)
        result = self.apply()
        self.assertEqual(result["state"], "previous-profile-restored")
        self.assert_previous()
        self.assertEqual(self.restarts, 0)

    def test_interrupted_domain_rollback_checks_only_surviving_certificates(self):
        previous_domains = {"old.test": {"certificates": {"old.test": ["old", "key"]}}}
        self.previous["domains"] = previous_domains
        record = self.state["direct_activation"]
        record["previous"]["domains"] = previous_domains
        record.update(phase="rollback-required", rollback_restart_required=True,
                      domains={**previous_domains, "new.test": {"certificates": {"new.test": ["new", "key"]}}})
        self.state.update(pending_domain={"domain": "new.test"},
                          native_binding_preview=installer.domain_bindings("first.test"),
                          direct_certificates={"first.test": ["first", "key"]})
        self.include.write_text(record["configuration"])
        installer.atomic_json(self.path, self.state)
        invalid = {"first.test", "old.test", "new.test"}
        with patch.object(installer, "verified_direct_certificate", side_effect=lambda name, pair: name not in invalid):
            for name in ("first.test", "old.test"):
                with self.assertRaisesRegex(installer.InstallError, name):
                    self.apply()
                self.assertEqual(self.restarts, 0)
                self.state = json.loads(self.path.read_text())
                self.assertEqual(self.state["direct_activation"]["phase"], "rollback-required")
                invalid.remove(name)
            self.assertEqual(self.apply()["state"], "previous-profile-restored")
        self.assert_previous()
        self.assertEqual(self.restarts, 1)

    def test_external_restart_during_partial_publication_restores_previous_live_config(self):
        self.include.write_text(self.candidate["configuration"])
        self.invocation = "external"
        installer.rollback_direct_activation(self.state, self.path)
        self.assert_previous()
        self.assertEqual(self.restarts, 1)


class ConnectionPolicyTests(unittest.TestCase):
    """Real config, operator record and process environment, modeled build and service manager."""

    def setUp(self):
        spec = importlib.util.spec_from_file_location("host", Path(__file__).with_name("host-lifecycle.py"))
        self.host = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.host)
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.mock(installer, "HOME", new=root)
        self.path = root / "installation.json"
        self.env = root / "config/runtime.env"
        self.env.parent.mkdir()
        state = {"port": 9911, "ingress": "external", "native_prepared": True}
        self.mock(installer, "user_exists", side_effect=lambda account, path: path.exists())
        self.mock(installer, "user_file", side_effect=lambda account, path, raw: self.host.write_atomic(path, raw))
        self.mock(installer, "user_read", side_effect=lambda account, path: path.read_bytes())
        installer.prepare_environment(state, None, self.path, self.env)
        self.original = self.env.read_bytes()
        self.install = self.host.Installation(root / "runtime")
        self.install.root.mkdir()
        self.install.config = {"environment": str(self.env)}
        self.artifact = "a" * 64
        self.status = dict(operation_lock="idle", artifact=self.artifact, backend_port=9911,
                           running_exact_artifact=True, owned_loopback_listener=True)
        self.mock(installer.source, "observe_runtime", return_value=(None, root / "scripts/helper", None, self.status))
        self.mock(installer, "user_run", side_effect=self.dispatch)
        self.mock(self.install, "active", return_value=self.artifact)
        self.mock(self.install, "release")
        self.mock(self.install, "maintenance_idle")
        self.mock(self.install, "pid_matches", return_value=True)
        self.mock(self.install, "listener_matches", return_value=True)
        self.mock(self.install, "health")
        self.mock(self.install, "owned_unit", side_effect=lambda: {"ActiveState": "active",
                                                                  "MainPID": str(self.process.pid)})
        self.restarts = self.mock(self.install, "start_owned", side_effect=self.start)
        self.failures = 0
        self.start()
        self.output = StringIO()

    def mock(self, obj, name, **kw):
        handle = patch.object(obj, name, **kw)
        self.addCleanup(handle.stop)
        return handle.start()

    def start(self, *args, **kwargs):
        if self.failures:
            self.failures -= 1
            raise self.host.HostError("failed verification")
        env = dict(line.split("=", 1) for line in self.env.read_text().splitlines())
        # Mirror start_owned's readiness barrier before inspecting the live process environment.
        self.process = subprocess.Popen([sys.executable, "-c", "import sys; print('ready', flush=True); sys.stdin.read()"],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env)
        self.addCleanup(self.process.communicate)
        self.assertEqual(self.process.stdout.readline(), b"ready\n")

    def dispatch(self, account, argv, *, data, capture):
        self.assertTrue(capture)
        self.assertNotIn(b"APP_KEY", data)
        self.assertNotIn("https://", str(argv))
        if argv[1] == "achrix:check-connections":
            if b"/bad" in data:
                raise installer.InstallError("invalid")
            return data
        self.assertEqual(argv[-3:], ["connection-policy", "--artifact", self.artifact])
        with self.install.locked():
            try:
                self.install.connection_policy(self.artifact, json.loads(data))
            except self.host.HostError as exc:
                raise installer.InstallError(str(exc)) from None

    def change(self, *entries):
        with redirect_stdout(self.output), patch("builtins.input", side_effect=entries):
            installer.setup_connections(json.loads(self.path.read_text()), self.path)

    def test_independent_modes_reentry_and_credentials(self):
        self.change("https://client.example,https://[::1]:8443", "", "yes")
        self.change("", "public", "yes")
        self.change("", "")
        self.assertEqual(self.restarts.call_count, 2)
        raw = self.env.read_bytes()
        base, values = installer.source.split_connection_environment(raw)
        self.assertEqual(values, {"cimd_https": "https://client.example,https://[::1]:8443", "file_https": "public"})
        self.assertEqual(base, installer.source.split_connection_environment(self.original)[0])
        self.assertEqual(stat.S_IMODE(self.env.stat().st_mode), 0o600)
        installer.prepare_environment(json.loads(self.path.read_text()), None, self.path, self.env)
        self.assertEqual(raw, self.env.read_bytes())
        self.change("off", "off", "yes")
        self.assertEqual(self.original, self.env.read_bytes())
        self.assertNotIn("APP_KEY", self.output.getvalue() + self.path.read_text())

    def test_operator_menu_cancel_and_apply(self):
        with patch.object(installer.os, "geteuid", return_value=1234), self.assertRaisesRegex(
                installer.InstallError, "authorized root operator"):
            installer.operator_menu()
        self.mock(installer.os, "geteuid", return_value=0)
        self.mock(installer, "state_lock").return_value.__enter__.return_value = self.path
        self.mock(installer, "read_state", side_effect=lambda path: json.loads(path.read_text()))
        self.mock(installer, "complete_operator")
        self.mock(installer.source, "host_target", return_value="x86_64")
        self.status["service_state"] = "active"
        selection = installer.source.Selection(
            "development", "fixture", 1, 2, "achrix-0.1.0-bbbbbbbbbbbb-x86_64-release.tar.gz",
            "x86_64", "0.1.0", "b" * 40, self.artifact, 123)
        state = json.loads(self.path.read_text())
        state.update(installation=str(installer.uuid.uuid4()), operator={}, selection=selection.record(),
                     management_url="https://manage.example.org")
        installer.atomic_json(self.path, state)
        with redirect_stdout(self.output), patch("builtins.input", side_effect=[
                "6", ":cancel", "6", "public", "", "yes", "0"]):
            installer.operator_menu()
        self.assertIn("6. Connection policies (HTTPS)", self.output.getvalue())
        self.assertIn("Cancelled.", self.output.getvalue())
        self.restarts.assert_called_once()
        self.assertEqual(installer.source.split_connection_environment(self.env.read_bytes())[1],
                         {"cimd_https": "public", "file_https": "off"})

    def test_invalid_retry_decline_cancel_and_untrusted_response(self):
        original = self.path.read_bytes()
        self.change("https://client.example/bad", "", "public", "", "n")
        self.assertIn("Could not validate", self.output.getvalue())
        with self.assertRaises(installer.InstallCancelled):
            self.change("public", ":cancel")
        with self.assertRaisesRegex(ValueError, "Invalid HTTPS policy"):
            self.change("https://client.example\nAPP_DEBUG=true", "off")
        self.assertEqual(original, self.path.read_bytes())
        self.assertEqual(self.original, self.env.read_bytes())
        self.restarts.assert_not_called()

    def test_healthy_process_with_stale_environment_triggers_rollback(self):
        self.restarts.side_effect = [None, None]
        self.change("public", "", "yes")
        self.assertEqual(self.restarts.call_count, 2)
        self.assertEqual(self.original, self.env.read_bytes())
        self.assertIn("restored and verified", self.output.getvalue())

    def test_restart_failure_restores_and_rechecks(self):
        self.failures = 1
        self.change("public", "", "yes")
        self.assertEqual(self.restarts.call_count, 2)
        self.assertEqual(self.original, self.env.read_bytes())
        self.assertNotIn("pending_connections", json.loads(self.path.read_text()))
        self.assertIn("restored and verified", self.output.getvalue())

    def test_unconfirmed_rollback_and_retry(self):
        self.failures = 2
        with self.assertRaisesRegex(installer.InstallError, "Recovery not confirmed"):
            self.change("", "public", "yes")
        self.assertIn("pending_connections", json.loads(self.path.read_text()))
        self.change("n")
        self.change("yes")
        self.assertEqual(self.restarts.call_count, 2)
        self.install.health.assert_called_once()
        self.assertNotIn("pending_connections", json.loads(self.path.read_text()))
        self.assertEqual(self.original, self.env.read_bytes())

    def test_interruption_between_verified_restart_and_operator_commit(self):
        save = installer.atomic_json
        def interrupted(path, state):
            if "pending_connections" not in state:
                raise OSError("interrupted")
            save(path, state)
        with patch.object(installer, "atomic_json", side_effect=interrupted), self.assertRaises(OSError):
            self.change("", "public", "yes")
        self.assertNotEqual(self.original, self.env.read_bytes())
        self.change("yes")
        self.assertEqual(self.original, self.env.read_bytes())
        self.assertEqual(self.restarts.call_count, 2)

    def test_protected_environment_and_busy_service(self):
        self.status["operation_lock"] = "busy"
        with self.assertRaisesRegex(installer.InstallError, "pending operations"):
            self.change()
        self.status["operation_lock"] = "idle"
        self.env.write_bytes(self.original + b"ACHRIX_CIMD_HTTPS=public\n")
        with self.assertRaisesRegex(installer.InstallError, "environment changed"):
            self.change()
        self.restarts.assert_not_called()


class DomainSetupTests(unittest.TestCase):
    """Run the operator transaction with disposable state and no host privileges."""
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.path = self.root / "installation.json"
        self.mock(installer, "HOME", new=self.root / "runtime")
        self.domain = "second.test"
        primary = installer.domain_bindings("first.test")
        self.state = dict(installation=str(installer.uuid.uuid4()), site=str(installer.uuid.uuid4()),
                          ingress="direct", port=9077, native_binding_preview=primary, **primary,
                          direct_certificates={"first.test": ["primary", "key"]}, direct_activation=dict(
                              phase="configured", unit="nginx.service", include="conf.d/owned.conf",
                              dropin="nginx.service.d/owned.conf", addresses=["127.0.0.1"]))
        initial = installer.initial_topology(self.state, dict(site="", control="", site_runtime=""))
        self.raw = installer.topology_bytes(initial)
        self.state.update(topology_digest=hashlib.sha256(self.raw).hexdigest(),
                          media_pool_id=initial["media_pools"][0]["id"])
        status = dict(operation_lock="idle", artifact="a" * 64, direct_profile_files={}, backend_port=9077,
                      running_exact_artifact=True, owned_loopback_listener=True)
        self.mock(installer.source, "observe_runtime", return_value=(None, None, None, status))
        self.mock(installer.source, "retained_profile", return_value=("b" * 64, self.root, {}))
        self.dns = self.mock(installer.ingress, "resolve_origin", return_value={"addresses": ["192.0.2.1"]})
        self.mock(installer, "user_read", side_effect=lambda *_: self.raw)
        self.mock(installer, "user_exists", return_value=False)
        self.mock(installer, "user_run")
        self.prepare = self.mock(installer, "prepare_direct_parent")
        self.mock(installer, "domain_nginx", return_value=(["/nginx"], {"main_config": "/test/nginx.conf"}))
        self.choice = self.mock(installer, "field_input", return_value="")
        self.confirm = self.mock(installer, "confirm", return_value=True)
        self.certs = self.mock(installer, "trusted_existing_certificates",
                               return_value={self.domain: ["fullchain", "key"]})
        self.mock(installer, "verified_direct_certificate", return_value=True)
        self.issue = self.mock(installer, "issue_certificates")
        self.admin = self.mock(installer, "native")
        self.register = self.mock(installer, "register_domain", side_effect=self.register_site)
        self.mock(installer, "direct_activation_plan", side_effect=lambda *a, **kw: {
            **kw["previous"], "domains": kw["domains"], "control_url": kw["control_url"],
            "previous": kw["previous"], "phase": "reviewed"})
        self.activation = self.mock(installer, "apply_direct_activation", side_effect=self.activate)
        self.verify = self.mock(installer, "verify_domain")
        self.output = StringIO()

    def mock(self, obj, name, **kw):
        p = patch.object(obj, name, **kw)
        self.addCleanup(p.stop)
        return p.start()

    def register_site(self, account, helper, request, proposed, check=False):
        if not check:
            self.raw = proposed

    def activate(self, state, path):
        record = state["direct_activation"]
        record.pop("previous")
        record["phase"] = "configured"
        return {"complete_inventory_verified": True}

    def setup_site(self):
        if self.path.exists():
            self.state = json.loads(self.path.read_text())
        with redirect_stdout(self.output):
            installer.setup_domain(self.state, self.path, self.domain)

    def test_custom_domain_interruption_reuses_reviewed_origins_and_preserves_siblings(self):
        self.choice.side_effect = ["custom", "", "", ""]
        hosts = [self.domain, "admin.second.test", "preview.second.test"]
        pairs = {name: ["/cert/" + name, "/key"] for name in hosts}
        self.certs.return_value = pairs
        self.activation.side_effect = InterruptedError
        original = json.loads(self.raw)
        with self.assertRaises(InterruptedError):
            self.setup_site()
        self.assertEqual(installer.domain_nginx.call_args.args[1], hosts)
        request = self.state["pending_domain"]
        self.assertEqual(installer.domain_hosts(self.domain, request), hosts)
        self.assertEqual(request["certificates"], pairs)
        self.assertEqual(json.loads(self.raw)["sites"][:-1], original["sites"])
        self.assertEqual(json.loads(self.raw)["trusted_hosts"], sorted(set(hosts + original["trusted_hosts"])))
        raw = self.raw
        installer.verified_direct_certificate.side_effect = lambda name, _: name != hosts[2]
        with self.assertRaisesRegex(installer.InstallError, hosts[2]):
            self.setup_site()
        installer.verified_direct_certificate.side_effect = None
        self.activation.side_effect = self.activate
        self.setup_site()
        self.setup_site()
        self.assertEqual(self.raw, raw)
        self.assertNotIn("pending_domain", self.state)
        self.assertEqual(self.register.call_count, 2)
        self.assertEqual(self.verify.call_count, 2)
        self.admin.assert_called_once()
        self.issue.assert_not_called()
        row = self.state["direct_activation"]["domains"][self.domain]
        self.assertEqual(installer.domain_bindings(self.domain, row), {
            "public_url": "https://second.test", "management_url": "https://admin.second.test/management",
            "preview_url": "https://preview.second.test"})
        # A simple third site cannot claim the second site's preview host.
        self.domain = hosts[2]
        self.choice.side_effect = None
        with self.assertRaisesRegex(installer.ingress.IngressError, "already owns"):
            self.setup_site()
        self.assertEqual(self.raw, raw)

    def test_custom_domain_manual_names_and_partial_certificate_issuance(self):
        self.choice.side_effect = ["custom", "edit.test", "view.test", ""]
        self.certs.side_effect = [{self.domain: ["cert", "key"]},
                                  {"edit.test": ["edit", "key"], "view.test": ["view", "key"]}]
        self.mock(installer, "certificate_choice", return_value=None)
        self.mock(installer.source, "protected_root_directory")
        self.setup_site()
        self.issue.assert_called_once()
        self.assertEqual(self.issue.call_args.args[0], ["edit.test", "view.test"])
        self.assertEqual(self.verify.call_args.args[-1]["preview_host"], "view.test")
        self.assertEqual(self.verify.call_args.args[-1]["management_host"], "edit.test")

    def test_custom_domain_conflicts_and_changed_dns_do_not_register(self):
        for admin, preview in (("second.test", ""), ("admin.test", "admin.test"), ("", "first.test")):
            self.choice.side_effect = ["custom", admin, preview]
            with self.assertRaises(installer.InstallError):
                self.setup_site()
        self.choice.side_effect = ["custom", "", "", ""]
        self.certs.return_value = {name: ["cert", "key"] for name in
                                   (self.domain, "admin.second.test", "preview.second.test")}
        self.dns.side_effect = [{"addresses": ["192.0.2.1"]}] * 8 + [{"addresses": ["192.0.2.2"]}]
        with self.assertRaisesRegex(installer.InstallError, "DNS changed"):
            self.setup_site()
        self.assertFalse(self.path.exists())
        self.register.assert_called_once()
        self.assertTrue(self.register.call_args.kwargs["check"])
        self.issue.assert_not_called()
        self.admin.assert_not_called()
        self.prepare.assert_not_called()

    def test_domain_input(self):
        self.assertEqual(installer.domain_name(" HTTPS://Blog.Example.org./ ", None, None), "blog.example.org")
        for entry in ["localhost", "-v.test", "x.test:443", "x.test/a", "a..test", "127.0.0.1",
                      "x.test;id", "x@b.test", "*.*", "x.test\n--option"]:
            with self.subTest(entry=entry), self.assertRaises(installer.InstallError):
                installer.domain_name(entry, None, None)
        installer.user_run.return_value = b'{"hosts":["xn--fa-hia.example"]}'
        helper = self.root / "scripts/host-lifecycle.py"
        self.assertEqual(installer.domain_name("faß.example", None, helper), "xn--fa-hia.example")
        installer.user_run.assert_called_once_with(None, [self.root / "achrix", "--validate-install-bindings",
                                                         "https://faß.example", "https://faß.example/management"],
                                                   capture=True)

    def test_no_dns_shows_records_without_writing(self):
        self.dns.side_effect = [{"addresses": []}, {"addresses": ["192.0.2.1", "2001:db8::1"]}]
        with self.assertRaisesRegex(installer.InstallError, "Wait for DNS"):
            self.setup_site()
        self.assertIn("AAAA  2001:db8::1", self.output.getvalue())
        self.assertIn("A  192.0.2.1", self.output.getvalue())
        self.assertFalse(self.path.exists())
        self.register.assert_not_called()

    def test_both_confirmations_precede_effects(self):
        for confirmations in ([False], [True, False]):
            self.confirm.side_effect = confirmations
            with self.assertRaises(installer.InstallCancelled):
                self.setup_site()
            self.assertFalse(self.path.exists())
            self.issue.assert_not_called()
            self.prepare.assert_not_called()
            self.admin.assert_not_called()

    def test_tls_on_http_port_is_rejected_before_certificate_and_enrollment(self):
        self.state["native_binding_preview"] = dict(public_url="https://first.test:80/",
                                                    management_url="https://first.test:80/management")
        with self.assertRaisesRegex(installer.ingress.IngressError, "port 80"):
            self.setup_site()
        self.assertFalse(self.path.exists())
        for action in (self.register, self.certs, self.issue, self.prepare, self.admin, self.activation):
            action.assert_not_called()

    def test_implicit_default_stays_intact(self):
        self.state["direct_activation"]["addresses"] = ["0.0.0.0"]
        installer.domain_nginx.return_value = (["/nginx"], {"http_conflicts": {"0.0.0.0": "implicit-default"}})
        with self.assertRaisesRegex(installer.InstallError, "implicit default"):
            self.setup_site()
        self.assertFalse(self.path.exists())
        self.register.assert_not_called()
        self.issue.assert_not_called()

    def test_dns_and_topology_drift(self):
        self.dns.side_effect = [{"addresses": [ip]} for ip in ("192.0.2.1", "192.0.2.2", "192.0.2.3")]
        with self.assertRaisesRegex(installer.InstallError, "DNS changed"):
            self.setup_site()
        self.dns.side_effect = None
        self.raw += b" "
        with self.assertRaisesRegex(installer.InstallError, "topology changed"):
            self.setup_site()
        self.prepare.assert_not_called()
        self.assertFalse(self.path.exists())

    def test_resume_control_route_refusal_before_registration(self):
        self.register.side_effect = [None, installer.ControlConflict("Control route conflict")]
        with self.assertRaises(installer.ControlConflict):
            self.setup_site()
        site = self.state["pending_domain"]["site"]
        self.choice.return_value = "/network"
        self.register.side_effect = self.register_site
        self.setup_site()
        self.assertEqual(json.loads(self.raw)["sites"][-1]["id"], site)
        self.assertEqual(json.loads(self.raw)["control_management_url"], "https://first.test/network")
        self.assertEqual(self.register.call_count, 4)

    def test_resume_after_admin_and_activation_interruptions(self):
        self.admin.side_effect = [InterruptedError, None]
        with self.assertRaises(InterruptedError):
            self.setup_site()
        saved = self.raw
        self.activation.side_effect = InterruptedError
        with self.assertRaises(InterruptedError):
            self.setup_site()
        self.activation.side_effect = self.activate
        self.setup_site()
        self.setup_site()
        self.assertEqual(self.raw, saved)
        self.assertNotIn("pending_domain", self.state)
        self.assertEqual(self.register.call_count, 2)
        self.assertEqual(self.admin.call_count, 2)
        self.assertEqual(self.verify.call_count, 2)
        self.issue.assert_not_called()
        self.domain = "third.test"
        self.certs.return_value = {self.domain: ["third-chain", "third-key"]}
        self.setup_site()
        self.assertEqual(self.admin.call_count, 2)
        self.assertEqual(len(json.loads(self.raw)["sites"]), 3)
        self.assertEqual(set(self.state["direct_activation"]["domains"]), {"second.test", "third.test"})

    def test_prior_added_host_rechecked_after_confirmation(self):
        self.setup_site()
        saved = self.raw
        self.domain = "third.test"
        self.certs.return_value = {}
        self.mock(installer, "certificate_choice", return_value=None)

        def rotate(*args, **kwargs):
            installer.verified_direct_certificate.side_effect = lambda host, pair: host != "second.test"
            return True

        self.confirm.side_effect = rotate
        with self.assertRaisesRegex(installer.InstallError, "second.test"):
            self.setup_site()
        self.assertEqual(self.raw, saved)
        self.assertNotIn("pending_domain", self.state)
        self.issue.assert_not_called()
        self.activation.assert_called_once()

    def test_split_origin_certificate_drift_before_enrollment_and_on_resume(self):
        primary = self.state["native_binding_preview"]
        primary["management_url"] = "https://admin.test/management"

        def generate(name):
            cert, key = (self.root / (name + suffix) for suffix in (".pem", ".key"))
            subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                            "-subj", "/CN=" + name, "-addext", "subjectAltName=DNS:" + name,
                            "-days", "1", "-keyout", key, "-out", cert], capture_output=True, check=True)
            return [str(cert), str(key)]

        public, admin, extra = map(generate, ("first.test", "admin.test", self.domain))
        self.state["direct_certificates"] = {"first.test": admin, "admin.test": admin}
        self.certs.return_value = {self.domain: extra}
        installer.verified_direct_certificate.side_effect = lambda host, pair: (
            installer.ingress.certificate_observation(host, *pair, ca_file=pair[0])["state"] == "verified")
        with self.assertRaisesRegex(installer.InstallError, "first.test"):
            self.setup_site()
        for action in (self.register, self.issue, self.prepare, self.admin, self.activation):
            action.assert_not_called()
        self.assertFalse(self.path.exists())
        self.state["direct_certificates"]["first.test"] = public
        self.activation.side_effect = InterruptedError
        with self.assertRaises(InterruptedError):
            self.setup_site()
        original = [Path(name).read_bytes() for name in public]
        for dest, source in zip(public, admin):
            Path(dest).write_bytes(Path(source).read_bytes())
        with self.assertRaisesRegex(installer.InstallError, "first.test"):
            self.setup_site()
        self.activation.assert_called_once()
        for dest, data in zip(public, original):
            Path(dest).write_bytes(data)
        self.activation.side_effect = self.activate
        self.setup_site()
        self.assertEqual(self.register.call_count, 2)
        self.admin.assert_called_once()
        self.verify.assert_called_once()
        self.assertNotIn("pending_domain", self.state)

    def test_certbot_is_scoped_and_observed_before_enrollment(self):
        self.mock(installer.source, "protected_root_directory")
        self.mock(installer, "certificate_choice", return_value=None)
        self.certs.side_effect = [{}, {}]
        with self.assertRaisesRegex(installer.InstallError, "without a verified certificate"):
            self.setup_site()
        self.issue.assert_called_once()
        self.assertEqual(self.issue.call_args.args[0], [self.domain])
        self.assertTrue(self.issue.call_args.args[1].startswith("achrix-" + self.state["installation"] + "-"))
        self.prepare.assert_not_called()


class RefreshCoordinatorTests(unittest.TestCase):
    """Exercise the orchestration boundary without any privileged host effects."""
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.path = self.root / "installation.json"
        def selection(digest, source):
            return installer.source.Selection(
                "development", "fixture-" + source[:12], 1, 2,
                f"achrix-0.1.0-{source[:12]}-x86_64-unknown-linux-gnu-release.tar.gz",
                "x86_64-unknown-linux-gnu", "0.1.0", source, digest, 100)
        self.initial = selection("a" * 64, "1" * 40)
        self.selected = selection("b" * 64, "2" * 40)
        self.old_files = {name: "c" * 64 for name in installer.source.DIRECT_INGRESS_FILES}
        self.new_files = {name: "d" * 64 for name in installer.source.DIRECT_INGRESS_FILES}
        self.tools = {name: "e" * 64 for name in installer.source.INSTALLER_TOOLS}
        self.previous = {"phase": "configured", "unit": "nginx.service",
                         "include": str(self.root / "conf.d" / "owned.conf"),
                         "dropin": str(self.root / "systemd" / "nginx.service.d" / "owned.conf"),
                         "addresses": ["127.0.0.1"], "profile_sha256": self.initial.sha256,
                         "profile_files": self.old_files}
        self.review = {**self.previous, "phase": "reviewed", "previous": self.previous,
                       "prior_active": "active", "profile_sha256": self.selected.sha256}
        self.state = {"selection": self.initial.record(), "native_prepared": True, "ingress": "direct",
                      "native_binding_preview": {"public_url": "https://fixture.test/",
                                                 "management_url": "https://fixture.test/admin"},
                      "direct_ingress_verified": True, "direct_activation": self.previous,
                      "direct_certificates": {"fixture.test": ["fixture-cert", "fixture-key"]}}
        self.status = {"artifact": self.selected.sha256, "operation_lock": "idle",
                       "direct_profile_files": self.new_files,
                       "build": {"product": "achrix", "version": self.selected.version,
                                 "source_commit": self.selected.source_commit, "target": self.selected.target,
                                 "profile": "release"}}
        self.profile = self.root / "ingress-profiles" / self.selected.sha256
        self.tools_path = self.root / "tools"
        self.receipt = self.root / "fixture.receipt"
        def mock(obj, name, **options):
            context = patch.object(obj, name, **options)
            self.addCleanup(context.stop)
            return context.start()
        self.mock = mock
        mock(installer.os, "geteuid", return_value=0)
        lock = mock(installer, "state_lock")
        lock.return_value.__enter__.return_value = self.path
        mock(installer, "read_state", side_effect=lambda path: json.loads(path.read_text()))
        self.resolve = mock(installer, "resolve_receipt", return_value=(self.root / "archive", self.selected))
        self.observe = mock(installer.source, "observe_runtime", side_effect=lambda state: (None, None, None, self.status))
        mock(installer.source, "observe_direct_profile", return_value={"state": "profile-refresh-needed"})
        def retained(state, record):
            return (record["profile_sha256"], self.profile, record["profile_files"])
        mock(installer.source, "retained_profile", side_effect=retained)
        mock(installer.source, "admit_ingress_profile", return_value=self.profile)
        mock(installer.source, "refresh_tools_path", return_value=self.tools_path)
        mock(installer.source, "protected_component_hashes",
             side_effect=lambda path, inventory: self.tools if inventory == installer.source.INSTALLER_TOOLS else self.new_files)
        self.plan = mock(installer, "direct_activation_plan", side_effect=lambda *args, **kwargs: copy.deepcopy(self.review))
        self.confirm = mock(installer, "confirm", return_value=True)
        self.materialize = mock(installer.source, "materialize_verified_files", return_value=self.tools_path)
        self.report = mock(installer, "report_refreshed_ingress")
        self.retire = mock(installer, "retire_refresh_tools")
        self.apply = mock(installer, "apply_direct_activation")
        self.rollback = mock(installer, "rollback_direct_activation")
        installer.atomic_json(self.path, self.state)

    def assert_only_profile_retained(self):
        saved = json.loads(self.path.read_text())
        self.assertEqual(saved, {**self.state, "ingress_profiles": {self.selected.sha256: self.new_files}})
        self.materialize.assert_not_called()
        self.apply.assert_not_called()
        return saved

    def test_declined_host_review_never_publishes_pending_or_applies(self):
        self.confirm.return_value = False
        with redirect_stdout(StringIO()), self.assertRaises(installer.InstallCancelled):
            installer.refresh_direct_ingress(self.receipt)
        saved = self.assert_only_profile_retained()
        self.mock(installer, "STATE", new=self.root)
        self.mock(installer, "operator_files", return_value=[])
        self.mock(installer.source, "purge_file_identity", side_effect=lambda path: path.read_bytes())
        old = self.profile.parent / self.initial.sha256
        old.mkdir(parents=True)
        self.profile.mkdir()
        for name in self.new_files:
            (self.profile / Path(name).name).write_bytes(b"candidate")
        installer.source.protected_component_hashes.side_effect = lambda path, inventory: (
            self.old_files if path == old else self.new_files)
        self.assertEqual(installer.purge_files(saved), {str(p): b"candidate" for p in self.profile.iterdir()})
        installer.source.protected_component_hashes.side_effect = lambda path, inventory: self.old_files
        with self.assertRaisesRegex(installer.InstallError, "Changed protected ingress profile"):
            installer.purge_files(saved)

    def test_changed_active_artifact_after_review_does_not_apply(self):
        self.observe.side_effect = [(None, None, None, self.status),
                                    (None, None, None, {**self.status, "artifact": "f" * 64})]
        with redirect_stdout(StringIO()), self.assertRaisesRegex(installer.InstallError, "changed during review"):
            installer.refresh_direct_ingress(self.receipt)
        self.assert_only_profile_retained()

    def test_exact_active_official_profile_must_match_independent_admission(self):
        self.status["direct_profile_files"] = self.old_files
        with self.assertRaisesRegex(installer.InstallError, "independently verified"):
            installer.refresh_direct_ingress(self.receipt)
        self.plan.assert_not_called()
        self.confirm.assert_not_called()
        self.apply.assert_not_called()

    def test_reviewed_refresh_records_exact_official_identity_before_effects(self):
        def apply(state, path):
            record = json.loads(path.read_text())["direct_activation"]
            self.assertEqual(record, state["direct_activation"])
            self.assertEqual(record["previous"], self.previous)
            self.assertEqual(record["profile_files"], self.new_files)
            self.assertEqual(record["refresh_selection"], self.selected.record())
            self.assertEqual(record["refresh_tools"], self.tools)
            return {"complete_inventory_verified": True}
        self.apply.side_effect = apply
        with redirect_stdout(StringIO()):
            installer.refresh_direct_ingress(self.receipt)
        self.apply.assert_called_once()
        self.report.assert_called_once()
        self.retire.assert_called_once_with(self.path, self.selected, self.tools)

    def test_offline_pending_recovery_restores_reviewed_predecessor_when_runtime_unavailable(self):
        pending = {**self.review, "profile_files": self.new_files,
                   "refresh_selection": self.selected.record(), "refresh_tools": self.tools}
        installer.atomic_json(self.path, {**self.state, "direct_activation": pending})
        self.observe.side_effect = OSError("fixture runtime unavailable")
        with redirect_stdout(StringIO()):
            installer.refresh_direct_ingress()
        self.resolve.assert_not_called()
        self.apply.assert_not_called()
        self.rollback.assert_called_once()
        self.retire.assert_called_once_with(self.path, self.selected, self.tools)


@unittest.skipUnless(os.geteuid() == 0 and os.environ.get("ACHRIX_TEST_ROOT_LAYOUT") == "1",
                     "requires explicit disposable root fixture")
class NativePublicationLayoutTests(unittest.TestCase):
    def test_real_separate_runtime_and_reader_permissions_and_restore_parent(self):
        runtime = pwd.getpwnam("nobody")
        reader = pwd.getpwnam("www-data")
        self.assertNotEqual(runtime.pw_uid, reader.pw_uid)
        self.assertNotEqual(runtime.pw_uid, 0)
        self.assertNotEqual(reader.pw_uid, 0)
        def run(account, *argv, check=True):
            return subprocess.run(["runuser", "-u", account.pw_name, "--", *map(str, argv)],
                                  capture_output=True, check=check)
        with tempfile.TemporaryDirectory(prefix="achrix-public-layout-") as tmp:
            base = Path(tmp)
            base.chmod(0o711)
            home = base / "runtime"
            home.mkdir(mode=0o700)
            os.chown(home, runtime.pw_uid, runtime.pw_gid)
            state = {"installation": "10000000-0000-4000-8000-000000000001",
                     "site": "10000000-0000-4000-8000-000000000002",
                     "ingress": "direct", "public_url": "https://site.test/",
                     "management_url": "https://site.test/management",
                     "topology_digest": "fixture-reviewed"}
            with patch.object(installer, "HOME", home), patch.object(
                    installer, "user_run", side_effect=lambda account, argv: run(account, *argv)):
                root = installer.direct_publication_root(state)
                topology = installer.initial_topology(state, {"control": "fixture-control", "site": "fixture-site", "site_runtime": "fixture-runtime"})
                # Simulate interruption just before the root-owned empty
                # staging parent was handed to its runtime account.
                root.parent.parent.mkdir(mode=0o700)
                root.parent.mkdir(mode=0o700)
                installer.prepare_site_roots(state, runtime, topology)
                original = root.stat()
                self.assertEqual(stat.S_IMODE(home.stat().st_mode), 0o700)
                self.assertEqual(stat.S_IMODE(root.parent.parent.stat().st_mode), 0o711)
                self.assertEqual(stat.S_IMODE(root.parent.stat().st_mode), 0o711)
                self.assertEqual(root.parent.stat().st_uid, runtime.pw_uid)
                self.assertEqual(stat.S_IMODE(original.st_mode), 0o755)
                self.assertEqual(stat.S_IMODE((home / "private").stat().st_mode), 0o700)
                run(runtime, sys.executable, "-c",
                    "import pathlib,sys; p=pathlib.Path(sys.argv[1]); p.write_text('public fixture'); p.chmod(0o644)",
                    root / "page.html")
                run(runtime, sys.executable, "-c",
                    "import pathlib,sys; pathlib.Path(sys.argv[1]).write_text('private fixture')",
                    home / "private" / "record")
                self.assertEqual(run(reader, "cat", root / "page.html").stdout, b"public fixture")
                self.assertNotEqual(run(reader, "cat", home / "private" / "record", check=False).returncode, 0)
                self.assertNotEqual(run(reader, "ls", root.parent, check=False).returncode, 0)
                self.assertNotEqual(run(reader, "test", "-w", root, check=False).returncode, 0)
                installer.prepare_site_roots(state, runtime, topology)
                self.assertEqual(root.stat().st_ino, original.st_ino)
                self.assertEqual((root / "page.html").read_text(), "public fixture")
                # Model native same-filesystem staging/rename under the
                # runtime identity; the replacement preserves target mode.
                run(runtime, sys.executable, "-c",
                    "import os,pathlib,stat,sys,tempfile; "
                    "root=pathlib.Path(sys.argv[1]); (root/'page.html').unlink(); "
                    "stage=tempfile.TemporaryDirectory(dir=root.parent); "
                    "candidate=pathlib.Path(stage.name)/'root'; candidate.mkdir(); "
                    "candidate.chmod(stat.S_IMODE(root.stat().st_mode)); "
                    "page=candidate/'page.html'; page.write_text('restored fixture'); page.chmod(0o644); "
                    "os.rename(candidate,root); stage.cleanup()", root)
                self.assertNotEqual(root.stat().st_ino, original.st_ino)
                self.assertEqual(run(reader, "cat", root / "page.html").stdout, b"restored fixture")
                self.assertNotEqual(run(reader, "cat", home / "private" / "record", check=False).returncode, 0)
                # Unknown namespace contents are never silently adopted.
                (root.parent.parent / "unrelated").write_text("preserve")
                with self.assertRaisesRegex(installer.InstallError, "Unowned entries"):
                    installer.prepare_site_roots(state, runtime, topology)
                self.assertEqual((root.parent.parent / "unrelated").read_text(), "preserve")


@unittest.skipUnless(os.geteuid() == 0 and os.environ.get("ACHRIX_TEST_FIRST_USE_ARTIFACT"),
                     "requires a disposable native host with no prior AChrix installation")
class NativeFirstUsePreparationTests(unittest.TestCase):
    def test_actual_preparation_and_retained_native_service(self):
        """Use real optimized bytes and actual host lifecycle, stopping before account setup.

        This is an explicit local qualification input, not a published release
        or a bypass in the official install entrypoint. It retains only its
        disposable installation for boot and subsequent operator qualification.
        """
        import uuid
        artifact = Path(os.environ["ACHRIX_TEST_FIRST_USE_ARTIFACT"]).resolve(strict=True)
        digest = os.environ["ACHRIX_TEST_FIRST_USE_SHA256"]
        commit = os.environ["ACHRIX_TEST_FIRST_USE_SOURCE"]
        build = installer.source.verify(artifact, digest, source=commit)
        self.assertEqual(build["profile"], "release")
        self.assertEqual(build["target"], installer.source.host_target())
        selection = installer.source.Selection("development", "fixture-development-" + commit[:12],
            1, 2, artifact.name, build["target"], build["version"], commit, digest, artifact.stat().st_size)
        installer.source.verify_selection(installer.source.protected_root_artifact(artifact), selection)
        self.assertFalse(installer.HOME.exists())
        self.assertFalse(installer.STATE.exists())
        with self.assertRaises(KeyError):
            pwd.getpwnam(installer.USER)
        state = {"format": "achrix-first-use-v1", "installation": str(uuid.uuid4()),
                 "site": str(uuid.uuid4()), "database": "local", "ingress": "local",
                 "selection": selection.record(), "port": installer.choose_port()}
        state["public_url"] = f"http://127.0.0.1:{state['port']}/"
        state["management_url"] = state["public_url"] + "management"
        # The host must already have the native prerequisites for this fixture.
        # Package provisioning/confirmation is qualified separately.
        discovered = installer.prerequisites.discover("local", "local")
        self.assertEqual(discovered["install"] + discovered["update_candidates"] + discovered["unresolved"], [])
        cluster = installer.cluster_for(state, discovered)
        state["cluster"] = {k: cluster[k] for k in ("name", "version", "port", "owner")}
        def native_status(account, helper):
            result = json.loads(installer.native(account, helper, "status", capture=True))
            self.assertEqual(result["installation"], state["installation"])
            self.assertEqual(result["artifact"], digest)
            self.assertTrue(result["running_exact_artifact"])
            self.assertTrue(result["owned_loopback_listener"])
            self.assertEqual(result["enabled"], "enabled")
            return result
        def unrelated_snapshot():
            packages = subprocess.check_output(["dpkg-query", "-W", "-f=${Package}=${Version}\n"])
            config = Path("/etc/nginx/nginx.conf")
            return (hashlib.sha256(packages).digest(),
                    hashlib.sha256(config.read_bytes()).digest() if config.is_file() else None)
        # Retain a real pre-existing independent database identity and verify
        # its catalog is not touched by the first-use coordinator.
        before = unrelated_snapshot()
        sibling = installer.pg_admin(cluster, "SELECT oid::text || '|' || pg_get_userbyid(datdba) FROM pg_database WHERE datname='postgres';")
        with installer.state_lock() as path:
            installer.atomic_json(path, state)
            account = installer.service_account(state)
            self.assertNotEqual(account.pw_uid, 0)
            helper, receipt = installer.admit_runtime(account, artifact, selection)
            installer.preview_installation(account, helper, receipt, selection, state, path)
            installer.runtime_manager(account)
            def probe(dsn, *, runtime=False):
                return installer.test_db(account, helper, receipt, selection, dsn, runtime=runtime)
            topology, environment = installer.prepare_config(state, account, cluster, path, probe)
            protected = (state["topology_digest"], state["environment_digest"])
            installer.native(account, helper, "configure", "--topology", topology, "--environment", environment,
                             "--port", str(state["port"]))
            def apply():
                plan = json.loads(installer.native(account, helper, "plan", "--release-receipt", receipt, capture=True))
                # The fixture applies only its own reviewed, isolated host plan.
                installer.native(account, helper, "apply", "--release-receipt", receipt, "--yes",
                                 "--expected-review", plan["review_digest"])
                return native_status(account, helper)
            apply()
            unit = "achrix-" + state["installation"] + ".service"
            def invocation():
                return installer.user_run(account, ["systemctl", "--user", "show", unit,
                                                    "-p", "InvocationID", "--value"], capture=True)
            first = invocation()
            self.assertTrue(first.strip())
            # The same prepared identity retains the original configuration
            # and physical owners, rather than recreating either database.
            self.assertEqual(installer.prepare_config(state, account, cluster, path, probe), (topology, environment))
            self.assertEqual((state["topology_digest"], state["environment_digest"]), protected)
            apply()
            self.assertEqual(invocation(), first)
            self.assertEqual(unrelated_snapshot(), before)
            self.assertEqual(installer.pg_admin(cluster, "SELECT oid::text || '|' || pg_get_userbyid(datdba) FROM pg_database WHERE datname='postgres';"), sibling)
            # This is only pre-setup provisioning. No native_prepared flag,
            # administrator creation, authenticated test or public claim.
            print("PASS: real first-use account, separate owned databases, protected configuration, exact native artifact/service, and no-effect reentry")
            print("PREPARED_INSTALLATION=" + state["installation"])
            print("PREPARED_SITE=" + state["site"])
            print("LOCAL_PORT=" + str(state["port"]))


@unittest.skipUnless(os.geteuid() == 0 and os.environ.get("ACHRIX_TEST_FIRST_USE_REENTRY") == "1",
                     "requires the retained disposable first-use preparation fixture")
class NativeFirstUseRetainedTests(unittest.TestCase):
    def test_retained_preparation_boot_and_reinstall(self):
        import urllib.request
        with installer.state_lock() as path:
            state = installer.read_state(path)
            self.assertTrue(state and state["selection"]["tag"].startswith("fixture-development-"))
            self.assertFalse(state.get("native_prepared"))
            previous_boot = os.environ["ACHRIX_TEST_FIRST_USE_PREVIOUS_BOOT"]
            self.assertNotEqual(Path("/proc/sys/kernel/random/boot_id").read_text().strip(), previous_boot)
            account = installer.service_account(state, create=False)
            selection = installer.source.selection_record(state["selection"])
            self.assertEqual(selection.sha256, os.environ["ACHRIX_TEST_FIRST_USE_SHA256"])
            helper = installer.HOME / "downloads" / ("tools-" + selection.sha256) / "host-lifecycle.py"
            receipt = installer.HOME / "downloads" / (selection.name + ".release.json")
            cluster = installer.cluster_for(state, installer.prerequisites.discover("local", "local"))
            def status():
                return json.loads(installer.native(account, helper, "status", capture=True))
            def healthy():
                observed = status()
                self.assertEqual(observed["artifact"], selection.sha256)
                self.assertEqual(observed["installation"], state["installation"])
                self.assertTrue(observed["running_exact_artifact"])
                self.assertTrue(observed["owned_loopback_listener"])
                self.assertEqual(observed["enabled"], "enabled")
                with urllib.request.urlopen(f"http://127.0.0.1:{state['port']}/up", timeout=5) as response:
                    self.assertEqual(response.status, 200)
            def retained():
                names = ["achrix_" + state["installation"].replace("-", "")[:20] + "_" + label
                         for label in ("control", "site")]
                databases = installer.pg_admin(cluster,
                    "SELECT oid::text || '|' || datname || '|' || pg_get_userbyid(datdba) "
                    "FROM pg_database WHERE datname IN (" + ",".join("'" + name + "'" for name in names) + ") ORDER BY datname;")
                self.assertEqual(len(databases.splitlines()), 2)
                configs = tuple(hashlib.sha256(installer.user_read(account, installer.HOME / "config" / name)).digest()
                                for name in ("topology.json", "runtime.env"))
                roots = tuple((installer.HOME / name).stat().st_ino for name in ("private", "publication"))
                return databases, configs, roots
            def sibling():
                return subprocess.check_output(["systemctl", "show", "nginx.service", "postgresql@"+cluster["version"]+"-"+cluster["name"]+".service",
                                                "-p", "InvocationID", "-p", "ActiveState"])
            healthy()
            before, services = retained(), sibling()
            # Ordinary removal is the owning native operation, not a purge.
            installer.native(account, helper, "remove", "--yes")
            self.assertIsNone(status()["artifact"])
            self.assertEqual(retained(), before)
            self.assertEqual(sibling(), services)
            plan = json.loads(installer.native(account, helper, "plan", "--release-receipt", receipt, capture=True))
            installer.native(account, helper, "apply", "--release-receipt", receipt, "--yes",
                             "--expected-review", plan["review_digest"])
            healthy()
            self.assertEqual(retained(), before)
            self.assertEqual(sibling(), services)
            print("PASS: actual VM boot, ordinary native removal/reinstall, same database owners/identity, private configuration and roots; sibling services unchanged")


if __name__ == '__main__':
    unittest.main()
