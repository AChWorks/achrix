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
        self.account = object()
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

    def test_existing_installation_opens_native_operations_without_reprovisioning(self):
        self.state['native_prepared'] = True
        self.state['selection'] = {'sha256': 'a' * 64}
        observed = {'installation': self.state['installation'], 'service_state': 'inactive'}
        with patch.object(installer, 'service_account', return_value=self.account) as account, \
                patch.object(installer, 'native', return_value=json.dumps(observed).encode()) as native, \
                patch.object(installer, 'confirm', return_value=True), redirect_stdout(StringIO()):
            installer.existing_management(self.state)
        account.assert_called_once_with(self.state, create=False)
        self.assertEqual([call.args[2] for call in native.call_args_list], ['status', 'menu'])

    def test_database_probe_uses_runtime_identity_and_private_connection(self):
        dsn = 'postgres://test:fixture@localhost/test'
        with patch.object(installer, 'user_run', return_value=b'true\n') as run, \
                patch.object(installer, 'execute') as root:
            installer.test_db(self.account, dsn)
            root.assert_not_called()
            self.assertIs(run.call_args.args[0], self.account)
            self.assertNotIn(dsn, run.call_args.args[1])
            self.assertEqual(run.call_args.kwargs['extra_env'], {'PGDATABASE': dsn})
            self.assertTrue(run.call_args.kwargs['confidential'])


if __name__ == '__main__':
    unittest.main()
