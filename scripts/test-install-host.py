#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""First-use coordinator state and trust-boundary tests; no host effects."""
import base64
import copy
import hashlib
import importlib.util
import json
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


if __name__ == '__main__':
    unittest.main()
