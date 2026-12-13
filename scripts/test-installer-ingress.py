#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Direct ingress rendering and optional real isolated TLS/reader fixture."""
import fcntl
import hashlib
import http.client
import http.server
import importlib.util
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
import uuid

spec = importlib.util.spec_from_file_location('ingress', Path(__file__).with_name('installer-ingress.py'))
ingress = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ingress)
PROFILE = Path(__file__).resolve().parent.parent / 'profiles/nginx'


def port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


class RendererTests(unittest.TestCase):
    def test_same_origin_segment_precedence(self):
        value = ingress.render({'public_url': 'https://site.test/',
                                'management_url': 'https://site.test/admin'},
                               8010, '/fixture/publication', PROFILE,
                               {'site.test': ('/fixture/cert', '/fixture/key')}, ['127.0.0.1'])
        self.assertEqual(value.count('server {'), 1)
        self.assertIn('location = "/admin"', value)
        self.assertIn('location ^~ "/admin/"', value)
        self.assertIn('location / {', value)
        self.assertIn('client_max_body_size 0;', value)
        self.assertNotIn('alias ', value)

    def test_separate_origins_and_unclaimed_paths(self):
        value = ingress.render({'public_url': 'https://site.test/news',
                                'management_url': 'https://admin.test/ops'},
                               8010, '/fixture/publication', PROFILE,
                               {'site.test': ('/fixture/cert', '/fixture/key'),
                                'admin.test': ('/fixture/cert2', '/fixture/key2')}, ['127.0.0.1', '::1'])
        self.assertEqual(value.count('server {'), 2)
        self.assertEqual(value.count('location / { return 404; }'), 2)
        self.assertIn('listen [::1]:443 ssl;', value)

    def test_ambiguous_or_unreviewed_ingress_not_rendered(self):
        for bindings in ({'public_url':'https://site.test/', 'management_url':'https://site.test/'},
                         {'public_url':'https://site.test/', 'management_url':'http://site.test/admin'}):
            with self.assertRaises(ingress.IngressError):
                ingress.render(bindings, 8010, '/fixture/pub', PROFILE,
                               {'site.test': ('/fixture/cert', '/fixture/key')}, ['127.0.0.1'])
        with self.assertRaisesRegex(ingress.IngressError, 'certificate'):
            ingress.render({'public_url':'https://site.test/', 'management_url':'https://site.test/admin'},
                           8010, '/fixture/pub', PROFILE, {}, ['127.0.0.1'])

    def test_dns_and_port_observation_are_not_activation(self):
        def resolve(host, port, **kwargs):
            return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("192.0.2.8", port)),
                    (socket.AF_INET6, socket.SOCK_STREAM, 6, "", ("2001:db8::8", port, 0, 0))]
        self.assertEqual(ingress.resolve_origin("site.test", 443, ["192.0.2.8", "2001:db8::8"], resolver=resolve)["state"], "matches-expected")
        self.assertEqual(ingress.resolve_origin("site.test", 443, ["192.0.2.8"], resolver=resolve)["state"], "differs-from-expected")
        self.assertEqual(ingress.resolve_origin("site.test", 443, resolver=resolve)["state"], "observed")
        def failure(*args, **kwargs):
            raise socket.gaierror("fixture not resolved")
        self.assertEqual(ingress.resolve_origin("site.test", 443, resolver=failure)["state"], "unresolved")
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0)); listener.listen()
            selected = listener.getsockname()[1]
            self.assertEqual(ingress.listen_observation("127.0.0.1", selected)["state"], "occupied")
        self.assertEqual(ingress.listen_observation("127.0.0.1", selected)["state"], "available-at-probe")

    def test_plan_explains_missing_certificate_without_claiming_activation(self):
        selected = port()
        report = ingress.plan({"public_url": f"https://127.0.0.1:{selected}/",
                               "management_url": f"https://127.0.0.1:{selected}/management"},
                              8010, "/fixture/publication", PROFILE, {}, ["127.0.0.1"],
                              expected_dns=["127.0.0.1"])
        self.assertFalse(report["host_effects"])
        self.assertFalse(report["activation_verified"])
        self.assertIsNone(report["configuration"])
        self.assertEqual(report["dns"][0]["state"], "matches-expected")
        self.assertEqual(report["certificates"][0]["state"], "not-provided")
        self.assertTrue(report["remaining"])

    def test_nginx_ignored_server_is_not_a_verified_configuration(self):
        conflict = subprocess.CompletedProcess(["nginx", "-t"], 0, b"",
            b'nginx: [warn] conflicting server name "site.test" on 0.0.0.0:443, ignored\n'
            b'nginx: configuration file test is successful\n')
        result = ingress.configuration_observation(conflict)
        self.assertTrue(result["ignored_server_name"])
        self.assertFalse(result["shared_configuration_verified"])
        self.assertEqual(result["state"], "candidate-config-conflict")
        harmless = subprocess.CompletedProcess(["nginx", "-t"], 0, b"",
            b"nginx: [warn] a separate non-conflicting native diagnostic")
        result = ingress.configuration_observation(harmless)
        self.assertEqual(result["state"], "candidate-config-verified")
        self.assertFalse(result["shared_configuration_verified"])

    @unittest.skipUnless(os.environ.get("ACHRIX_TEST_NGINX"),
                         "requires an isolated native Nginx configuration check")
    def test_real_nginx_duplicate_server_warning_is_not_acceptance(self):
        selected = port()
        config = (f"server {{ listen 127.0.0.1:{selected}; server_name conflict.example.test; "
                  "location / { return 200; } }")
        nginx = os.environ["ACHRIX_TEST_NGINX"]
        single = ingress.check_rendered_configuration(config, nginx)
        self.assertEqual(single["state"], "candidate-config-verified", single)
        duplicate = ingress.check_rendered_configuration(config + "\n" + config, nginx)
        self.assertEqual(duplicate["exit_code"], 0, duplicate)
        self.assertEqual(duplicate["state"], "candidate-config-conflict", duplicate)
        self.assertTrue(duplicate["ignored_server_name"])
        self.assertFalse(duplicate["shared_configuration_verified"])

    def test_adapter_review_checks_exact_file_identity_without_claiming_release_trust(self):
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp)
            files = {}
            for name in ("publication.js", "static-location.conf"):
                data = name.encode()
                (profile / name).write_bytes(data)
                files["profiles/nginx/" + name] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
            result = ingress.adapter_observation(profile, {"files": files})
            self.assertTrue(result["matches_supplied_manifest"])
            self.assertFalse(result["manifest_identity_verified"])
            (profile / "publication.js").write_text("changed")
            result = ingress.adapter_observation(profile, {"files": files})
            self.assertFalse(result["matches_supplied_manifest"])
            self.assertEqual(result["files"][0]["content"], "differs-from-manifest")

    def test_reader_diagnostic_distinguishes_selected_process_and_inode(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "publication"; root.mkdir()
            other = Path(tmp) / "other"; other.mkdir()
            fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
            # A stable, owned disposable child avoids self-inspection's
            # transient directory FD while enumerating /proc/self/fd.
            child = subprocess.Popen([sys.executable, "-c",
                                      "import sys; print('ready',flush=True); sys.stdin.read()"],
                                     pass_fds=(fd,), stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, text=True)
            try:
                self.assertEqual(child.stdout.readline().strip(), "ready")
                result = ingress.reader_lease_observation(root, [child.pid])
                self.assertEqual(result["readers"][0]["state"], "no-shared-lease-observed")
                fcntl.flock(fd, fcntl.LOCK_SH)
                result = ingress.reader_lease_observation(root, [child.pid])
                self.assertEqual(result["state"], "selected-readers-observed")
                self.assertFalse(result["complete_inventory_verified"])
                result = ingress.reader_lease_observation(other, [child.pid])
                self.assertEqual(result["readers"][0]["state"], "no-shared-lease-observed")
            finally:
                child.communicate(timeout=5)
                os.close(fd)

    def test_guest_probe_rejects_redirects_wrong_route_and_false_success(self):
        class Guest(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path == "/redirect":
                    self.send_response(302)
                    self.send_header("Location", "/management")
                    self.end_headers()
                    return
                self.send_response(200); self.end_headers()
                if self.path == "/wrong":
                    self.wfile.write(b"<html>not management</html>")
                    return
                props = {"address": f"http://127.0.0.1:{self.server.server_port}/management",
                         "screen": "login", "scope": "site", "csrf": "fixture-secret"}
                self.wfile.write(('<script data-page="app" type="application/json">' +
                                  json.dumps({"component": "Management", "props": props}) +
                                  '</script>').encode())
            def log_message(self, *args):
                pass
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Guest) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True); thread.start()
            try:
                url = f"http://127.0.0.1:{server.server_port}"
                result = ingress.probe_management(url + "/management")
                self.assertEqual(result["state"], "guest-management-verified")
                self.assertFalse(result["administrator_login_verified"])
                self.assertNotIn("fixture-secret", json.dumps(result))
                for path in ("/wrong", "/other"):
                    self.assertEqual(ingress.probe_management(url + path)["state"], "unexpected-management-page")
                self.assertEqual(ingress.probe_management(url + "/redirect")["http_status"], 302)
            finally:
                server.shutdown(); thread.join(timeout=5)

    @unittest.skipUnless(os.environ.get('ACHRIX_TEST_NGINX') and os.environ.get('ACHRIX_TEST_NJS_MODULE'),
                         'requires the isolated Nginx/njs fixture tools')
    def test_real_direct_tls_routes_and_inherited_reader_lease(self):
        class Backend(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                if self.path == "/management/guest":
                    address = "https://" + self.headers["Host"] + self.path
                    self.wfile.write(('<script data-page="app" type="application/json">' +
                                      json.dumps({"component": "Management", "props": {"address": address, "scope": "site", "screen": "login"}}) +
                                      '</script>').encode())
                else:
                    self.wfile.write(('management:' + self.path + ':' + self.headers['X-Forwarded-Proto']).encode())
            def log_message(self, *args):
                pass
        nginx = Path(os.environ['ACHRIX_TEST_NGINX']).resolve(strict=True)
        module = Path(os.environ['ACHRIX_TEST_NJS_MODULE']).resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix='achrix-ingress-fixture-') as tmp:
            work = Path(tmp)
            body = work / 'body'; body.mkdir()
            publication = work / 'publication'; publication.mkdir()
            tree = publication / 'objects' / str(uuid.uuid4()); tree.mkdir(parents=True)
            (publication / 'current').symlink_to(tree.relative_to(publication))
            for route in ('/', '/management', '/management-other'):
                digest = hashlib.sha256(route.encode()).hexdigest()
                leaf = tree / digest[:2] / digest[2:4] / digest
                leaf.parent.mkdir(parents=True, exist_ok=True)
                leaf.with_suffix('.key').write_text(route)
                leaf.with_suffix('.html').write_text('public:' + route)
            cert, key = work / 'cert.pem', work / 'key.pem'
            subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
                            '-subj', '/CN=site.test', '-addext', 'subjectAltName=DNS:site.test,IP:127.0.0.1',
                            '-keyout', str(key), '-out', str(cert)], check=True, capture_output=True)
            context = ssl.create_default_context(cafile=str(cert))
            self.assertEqual(ingress.certificate_observation("site.test", cert, key, ca_file=cert)["state"], "verified")
            self.assertEqual(ingress.certificate_observation("127.0.0.1", cert, key, ca_file=cert)["state"], "verified")
            self.assertEqual(ingress.certificate_observation("other.test", cert, key, ca_file=cert)["state"], "chain-name-or-lifetime-unverified")
            self.assertEqual(ingress.certificate_observation("site.test", cert, key)["state"], "chain-name-or-lifetime-unverified")
            self.assertEqual(ingress.certificate_observation("site.test", cert, work / "missing-key", ca_file=cert)["state"], "unusable-certificate-or-key")
            backend = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Backend)
            thread = threading.Thread(target=backend.serve_forever, daemon=True); thread.start()
            tls = port()
            bindings = {'public_url':f'https://site.test:{tls}/', 'management_url':f'https://site.test:{tls}/management'}
            with patch.object(ingress, "resolve_origin", return_value={"state": "observed"}):
                review = ingress.plan(bindings, backend.server_port, publication, PROFILE,
                                      {"site.test": (cert, key)}, ["127.0.0.1"], ca_file=cert,
                                      nginx=nginx, module=module)
            self.assertFalse(review["activation_verified"])
            self.assertEqual(review["candidate_configuration_check"]["state"], "candidate-config-verified")
            self.assertFalse(review["candidate_configuration_check"]["shared_configuration_verified"])
            self.assertEqual(review["certificates"][0]["state"], "verified")
            self.assertEqual(review["listeners"][0]["state"], "available-at-probe")
            include = review["configuration"]
            self.assertEqual(ingress.check_rendered_configuration(include + "\ninvalid_fixture_directive;", nginx, module)["state"], "candidate-config-unverified")
            conf = work / 'nginx.conf'
            conf.write_text(f'''load_module "{module}";
daemon off; master_process on; worker_processes 2;
pid "{work / 'nginx.pid'}";
error_log "{work / 'error.log'}" info;
lock_file "{work / 'lock'}";
events {{ worker_connections 128; }}
http {{ access_log off;
add_header X-Fixture-Revision first always;
client_body_temp_path "{body}"; proxy_temp_path "{body}"; fastcgi_temp_path "{body}";
uwsgi_temp_path "{body}"; scgi_temp_path "{body}";
{include}
server {{ listen 127.0.0.1:{tls} ssl; server_name unrelated.test;
ssl_certificate "{cert}"; ssl_certificate_key "{key}"; location / {{ return 200 "unrelated"; }} }}
}}''')
            args = [str(nginx), '-p', str(work), '-c', str(conf)]
            child = None
            fd = None
            def get(path, host='site.test', with_revision=False):
                connection = http.client.HTTPSConnection('127.0.0.1', tls, context=context, timeout=2)
                try:
                    connection.request('GET', path, headers={'Host': f'{host}:{tls}'})
                    result = connection.getresponse()
                    value = (result.status, result.read())
                    return (*value, result.getheader("X-Fixture-Revision")) if with_revision else value
                finally:
                    connection.close()
            try:
                subprocess.run([*args, '-t'], check=True, capture_output=True)
                fd = os.open(publication, os.O_RDONLY | os.O_DIRECTORY)
                fcntl.flock(fd, fcntl.LOCK_SH)
                child = subprocess.Popen(args, pass_fds=(fd,), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                os.close(fd); fd = None
                for _ in range(100):
                    try:
                        if get('/') == (200,b'public:/'):
                            break
                    except OSError:
                        pass
                    self.assertIsNone(child.poll())
                    time.sleep(.02)
                else:
                    self.fail('isolated Nginx did not serve the generated profile')
                def reader_snapshot():
                    children_file = Path(f"/proc/{child.pid}/task/{child.pid}/children")
                    readers = [child.pid, *map(int, children_file.read_text().split())]
                    self.assertGreaterEqual(len(readers), 2)
                    observation = ingress.reader_lease_observation(publication, readers)
                    self.assertEqual(observation["state"], "selected-readers-observed", observation)
                    self.assertFalse(observation["complete_inventory_verified"])
                reader_snapshot()
                self.assertEqual(get('/management'), (200,b'management:/management:https'))
                self.assertEqual(get('/management/assets'), (200,b'management:/management/assets:https'))
                guest = ingress.probe_management(f"https://site.test:{tls}/management/guest",
                                                  connect_address="127.0.0.1", context=context)
                self.assertEqual(guest["state"], "guest-management-verified")
                self.assertTrue(guest["tls_verified"])
                self.assertFalse(guest["administrator_login_verified"])
                wrong = ingress.probe_management(f"https://unrelated.test:{tls}/management/guest",
                                                  connect_address="127.0.0.1", context=context)
                self.assertEqual(wrong["state"], "tls-unverified")
                self.assertEqual(get('/management-other'), (200,b'public:/management-other'))
                self.assertEqual(get('/missing')[0], 404)
                self.assertEqual(get('/', 'unrelated.test'), (200,b'unrelated'))
                self.assertEqual(get('/', 'unclaimed.test')[0], 404)
                probe = os.open(publication, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                finally:
                    os.close(probe)
                candidate = work / 'candidate.conf'
                candidate.write_text(conf.read_text().replace('X-Fixture-Revision first', 'X-Fixture-Revision second'))
                subprocess.run([str(nginx), '-p', str(work), '-c', str(candidate), '-t'], check=True, capture_output=True)
                os.replace(candidate, conf)
                subprocess.run([*args, '-s', 'reload'], check=True, capture_output=True)
                for _ in range(100):
                    if get('/', 'unrelated.test', True) == (200,b'unrelated','second'):
                        break
                    time.sleep(.02)
                else:
                    self.fail('new Nginx configuration was not observed after reload')
                self.assertEqual(get('/management'), (200,b'management:/management:https'))
                reader_snapshot()
                probe = os.open(publication, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                finally:
                    os.close(probe)
            finally:
                if fd is not None: os.close(fd)
                if child is not None and child.poll() is None:
                    subprocess.run([*args, '-s', 'quit'], check=False, capture_output=True)
                    try: child.wait(timeout=10)
                    except subprocess.TimeoutExpired: child.terminate(); child.wait(timeout=10)
                backend.shutdown(); backend.server_close(); thread.join(timeout=5)
            probe = os.open(publication, os.O_RDONLY | os.O_DIRECTORY)
            try: fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
            finally: os.close(probe)


if __name__ == '__main__':
    unittest.main()
