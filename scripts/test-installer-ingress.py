#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Direct ingress rendering and optional real isolated TLS/reader fixture."""
import fcntl
import hashlib
import http.client
import http.server
import importlib.util
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import unittest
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

    @unittest.skipUnless(os.environ.get('ACHRIX_TEST_NGINX') and os.environ.get('ACHRIX_TEST_NJS_MODULE'),
                         'requires the isolated Nginx/njs fixture tools')
    def test_real_direct_tls_routes_and_inherited_reader_lease(self):
        class Backend(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()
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
            backend = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Backend)
            thread = threading.Thread(target=backend.serve_forever, daemon=True); thread.start()
            tls = port()
            bindings = {'public_url':f'https://site.test:{tls}/', 'management_url':f'https://site.test:{tls}/management'}
            include = ingress.render(bindings, backend.server_port, publication, PROFILE,
                                     {'site.test':(cert,key)}, ['127.0.0.1'])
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
                self.assertEqual(get('/management'), (200,b'management:/management:https'))
                self.assertEqual(get('/management/assets'), (200,b'management:/management/assets:https'))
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
