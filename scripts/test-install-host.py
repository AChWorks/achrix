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


class FirstUseTests(unittest.TestCase):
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
                                                  "https://site.test/", ""]), \
                patch.object(installer, "choose_port", return_value=8010), redirect_stdout(StringIO()):
            state = installer.collect(selection)
        self.assertEqual(state["ingress"], "direct")
        self.assertEqual(state["public_url"], "https://site.test/")
        self.assertEqual(state["management_url"], "https://site.test/management")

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

    def test_declined_package_review_is_cancellation_not_failed_install(self):
        plan = {"install": ["postgresql"], "update_candidates": []}
        transaction = {"packages": ["postgresql"], "install": ["postgresql"],
                       "upgrade": [], "remove": []}
        with patch.object(installer.prerequisites, "transaction", return_value=transaction), \
                patch.object(installer, "confirm", return_value=False), \
                patch.object(installer, "execute") as execute, \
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
                patch.object(installer, "execute") as execute:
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
                self.assertEqual(run.call_args.args[1][-3:], [private, root, "direct"])
                topology["sites"][0]["publication_root"] = str(private)
                with self.assertRaisesRegex(installer.InstallError, "Retained site roots"):
                    installer.prepare_site_roots(self.state, self.account, topology)
        self.state["ingress"] = "local"
        topology = installer.initial_topology(self.state, installer.local_urls(self.state, 5432))
        self.assertEqual(topology["sites"][0]["publication_root"], str(installer.HOME / "publication"))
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
                topology = installer.initial_topology(state, {"control": "fixture-control", "site": "fixture-site"})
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
            def probe(dsn):
                return installer.test_db(account, helper, receipt, selection, dsn)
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
