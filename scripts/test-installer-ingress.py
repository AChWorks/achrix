#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Direct ingress rendering and optional real isolated TLS/reader fixture."""
import fcntl
import gzip
import hashlib
import http.client
import http.server
import importlib.util
import json
import os
import pwd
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
    def test_http_ranges_and_protocols(self):
        for value, expected in (("443 quic", {}), ("8000-8010", {}), ("*:8080-8081", {}),
                                ("79-81", {"0.0.0.0": "implicit-default"}),
                                ("80 default_server proxy_protocol", {"0.0.0.0": "socket-options"}),
                                ("[::]:80 default_server ipv6only=off",
                                 {"0.0.0.0": "socket-options", "::": "socket-options"})):
            dump = "# configuration file /nginx.conf:\nhttp { server { listen " + value + "; } }"
            self.assertEqual(ingress.http_listener_conflicts(dump.encode()), expected, value)

    def test_tcp_owners_outside_http(self):
        for context in ("mail", "stream"):
            dump = "# configuration file /nginx.conf:\n" + context + " { server { listen 80; } }"
            self.assertEqual(ingress.http_listener_conflicts(dump.encode()), {"0.0.0.0": "non-http"})

    def test_listener_scope_and_included_listen(self):
        dump = b"""# configuration file /etc/nginx/nginx.conf:
stream { server { listen 127.0.0.1:80 udp; } }
mail { server { listen 25; } }
http { server { listen 8080; return 301 https://other.test/it's#intro; }
include sites/*; }
# configuration file /etc/nginx/sites/site:
server { include ports; location / { return 200 '}; # listen 80;'; } }
server { listen unix:/tmp/nginx.sock; }
server { listen [::]:80; listen 0.0.0.0:80 default_server; }
# configuration file /etc/nginx/ports:
listen 8443; # listen 80;
"""
        self.assertEqual(ingress.http_listener_conflicts(dump), {"::": "implicit-default"})
        self.assertEqual(ingress.http_listener_conflicts(dump.replace(b"8443", b"[::]:80 default")), {})
        self.assertEqual(ingress.http_listener_conflicts(dump.replace(b"8443", b"127.0.0.1")),
                         {"::": "implicit-default", "0.0.0.0": "address-specific"})

    @unittest.skipUnless(os.environ.get("ACHRIX_TEST_NGINX"), "requires isolated nginx")
    def test_real_http_defaults_before_and_after_staging(self):
        nginx = str(Path(os.environ["ACHRIX_TEST_NGINX"]).resolve())
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            main, owned, sibling = (root / name for name in ("nginx.conf", "owned", "10-blog.conf"))
            args = [nginx, "-p", tmp, "-c", str(main), "-e", "stderr"]
            globals_dir = root / "global"
            globals_dir.mkdir()
            (globals_dir / "pre.conf").write_text("# loaded before the main file")
            args += ["-q", "-g", f"include {globals_dir}/pre.conf;"]
            generated, = ingress.http_redirects({("site.test", 443): {"public": "/news"}}, ["0.0.0.0"])
            # nginx -T actually binds sockets. Use a high port and normalize
            # just these listen directives in the real dump for the root profile.
            clear = port()
            stream = ""
            stream_port = port()
            if module := os.environ.get("ACHRIX_TEST_STREAM_MODULE"):
                stream = (f'load_module "{Path(module).resolve()}"; '
                          f'stream {{ server {{ listen 127.0.0.1:{stream_port}; return ok; }} }}')
            def check(command, **kwargs):
                result = subprocess.run(command, **kwargs)
                self.assertEqual(result.returncode, 0, result.stderr)
                result.stdout = ingress.native_dump(result.stdout).replace(f":{clear}".encode(), b":80")
                if stream:
                    tcp = result.stdout.replace(f":{stream_port}".encode(), b":80")
                    self.assertEqual(ingress.http_listener_conflicts(tcp, owned)["0.0.0.0"], "non-http")
                return result

            for first in (True, False):
                order = [owned, sibling] if first else [sibling, owned]
                for listen, risk in ((f"listen *:{clear};", "implicit-default"), ("", "implicit-default"),
                                     (f"listen *:{clear} default_server;", None),
                                     (f"listen 127.0.0.1:{clear};", "address-specific"),
                                     ("listen 8080;", None)):
                    sibling.write_text("# configuration file /etc/nginx/sites-enabled/blog:\nserver { listen 8081; return 301 https://other.test/it's#intro; }\n"
                                       "server { " + listen + " server_name sibling.test; return 200 'ok'; }")
                    for staged in (False, True):
                        owned.write_text(generated.replace(":80;", f":{clear};") if staged else "# not staged")
                        includes = " ".join(('include "' + str(path if path == owned else root / "[[:digit:]]*.conf") + '";') for path in order)
                        main.write_text(f"""{stream}
events {{}} error_log stderr; pid {root}/pid;
http {{ access_log off; client_body_temp_path {root}; proxy_temp_path {root};
fastcgi_temp_path {root}; scgi_temp_path {root}; uwsgi_temp_path {root}; {includes} }}""")
                        result = ingress.checked_service_configuration(args, owned if staged else None, runner=check, parse_dump=lambda data: data)
                        self.assertEqual(result["main_config"], str(main))
                        self.assertTrue(result["shared_configuration_verified"], result)
                        self.assertEqual(result["http_conflicts"], {"0.0.0.0": risk} if risk else {},
                                         (first, listen, staged))

    @unittest.skipUnless(os.environ.get("ACHRIX_TEST_NGINX"), "requires isolated nginx")
    def test_real_sibling_default_routing_in_both_orders(self):
        nginx = str(Path(os.environ["ACHRIX_TEST_NGINX"]).resolve())
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            clear = port()
            generated, = ingress.http_redirects({("site.test", 443): {"public": "/news"}}, ["127.0.0.1"])
            (root / "owned").write_text(generated.replace(":80;", f":{clear};"))
            def observe(order):
                includes = " ".join(f"include {name};" for name in order)
                (root / "nginx.conf").write_text(f"""daemon off; master_process off;
events {{}} error_log stderr; pid {root}/pid;
http {{ access_log off; client_body_temp_path {root}; proxy_temp_path {root};
fastcgi_temp_path {root}; scgi_temp_path {root}; uwsgi_temp_path {root}; {includes} }}""")
                with subprocess.Popen([nginx, "-p", tmp, "-c", "nginx.conf", "-e", "stderr"]) as child:
                    try:
                        def status(host):
                            conn = http.client.HTTPConnection("127.0.0.1", clear, timeout=2)
                            try:
                                conn.request("GET", "/news", headers={"Host": host})
                                return conn.getresponse().status
                            finally:
                                conn.close()
                        for _ in range(100):
                            self.assertIsNone(child.poll())
                            try:
                                return [status(host) for host in ("unknown.test", "sibling.test", "site.test")]
                            except ConnectionRefusedError:
                                time.sleep(.01)
                        self.fail("Nginx did not start")
                    finally:
                        child.terminate()

            for option in ("", " default_server"):
                (root / "sibling").write_text(
                    f"server {{ listen 127.0.0.1:{clear}{option}; server_name sibling.test; return 204; }}")
                self.assertEqual(observe(["sibling"]), [204, 204, 204])
                self.assertEqual(observe(["sibling", "owned"]), [204, 204, 308])
                # Demonstrate why implicit defaults cannot be relied on across include orders.
                self.assertEqual(observe(["owned", "sibling"]), [204 if option else 404, 204, 308])

    def test_same_origin_segment_precedence(self):
        value = ingress.render({'public_url': 'https://site.test/',
                                'management_url': 'https://site.test/admin'},
                               8010, '/fixture/publication', PROFILE,
                               {'site.test': ('/fixture/cert', '/fixture/key')}, ['127.0.0.1'])
        self.assertEqual(value.count('server {'), 2)
        self.assertIn('location = "/admin"', value)
        self.assertIn('location ^~ "/admin/"', value)
        self.assertIn('location / {', value)
        self.assertIn('client_max_body_size 0;', value)
        self.assertNotIn('alias ', value)

    def test_control_uses_only_the_original_management_origin(self):
        first = dict(public_url="https://site.test/", management_url="https://admin.test/manage")
        second = dict(public_url="https://blog.test/", management_url="https://blog.test/admin")
        certs = {host: ("/cert/" + host, "/key/" + host) for host in ("site.test", "admin.test", "blog.test")}
        def render(control=None):
            return ingress.render(first, 8010, "/srv/one", PROFILE, certs, ["127.0.0.1"],
                                  extra_sites=[(second, "/srv/two")], control_url=control)
        self.assertNotIn('location = "/control"', render())
        config = render("https://admin.test:443/control")
        servers = [server for server in config.split('server {') if 'location = "/control"' in server]
        self.assertEqual(len(servers), 2)
        https, http = servers
        for server in servers:
            self.assertIn('server_name "admin.test";', server)
            self.assertIn('location = "/control"', server)
            self.assertIn('location ^~ "/control/"', server)
            self.assertIn('location = "/manage"', server)
        self.assertIn('return 308 "https://admin.test$request_uri";', http)
        self.assertIn('location = "/.well-known/oauth-protected-resource/control/mcp"', https)
        self.assertNotIn('@achrix_discovery', https)
        for origin in ("https://site.test", "https://admin.test:8443", "https://blog.test", "http://admin.test"):
            with self.subTest(origin=origin), self.assertRaises(ingress.IngressError):
                render(origin + "/control")

    def test_control_keeps_reserved_claims_and_segment_boundaries(self):
        origin = "https://admin.test"
        def check(path, management="/panel/login", public="/news/archive"):
            return ingress.binding_groups(dict(public_url=origin + public, management_url=origin + management),
                                          control_url=origin + path)
        for path in ("/", "/panel", "/panel/login", "/news", "/news/archive", "/panel/login/api",
                     "/panel/login/mcp/action", "/panel/login/oauth/token", "/.well-known",
                     "/.well-known/oauth-protected-resource/panel/login/mcp"):
            with self.subTest(path=path), self.assertRaises(ingress.IngressError):
                check(path)
        for endpoint in ("/api", "/oauth/token", "/mcp"):
            with self.assertRaises(ingress.IngressError):
                check(endpoint, management="/")
        with self.assertRaises(ingress.IngressError):
            check("/control", public="/.well-known/oauth-authorization-server/control/oauth")
        with self.assertRaises(ingress.IngressError):
            check("/control", management="/.well-known/oauth-protected-resource")
        for path in ("/panel/login-other", "/news/archive/control", "/panel/login/api-admin"):
            self.assertEqual(check(path)[("admin.test", 443)]["control"], path)
        self.assertEqual(check("/control", management="/")[("admin.test", 443)]["control"], "/control")

    def test_independent_domains_share_only_the_adapter_and_listeners(self):
        first = dict(public_url="https://site.test/", management_url="https://site.test/admin")
        second = dict(public_url="https://blog.test/", management_url="https://editor.test/manage")
        certs = {host: ("/cert/" + host, "/key/" + host) for host in ("site.test", "blog.test", "editor.test")}
        def render(*sites):
            return ingress.render(first, 8010, "/srv/one", PROFILE, certs, ["0.0.0.0", "::"],
                                  extra_sites=iter(sites))
        config = render((second, "/srv/two"))
        self.assertTrue(config.startswith(render()))
        self.assertEqual(config.count('js_import achrix from'), 1)
        for family in ("0.0.0.0", "[::]"):
            self.assertEqual(config.count(f"listen {family}:443 ssl;"), 3)
            self.assertEqual(config.count(f"listen {family}:80;"), 3)
        for host in certs:
            self.assertIn(f'ssl_certificate "/cert/{host}";', config)
            self.assertIn(f'return 308 "https://{host}$request_uri";', config)
        self.assertIn('set $achrix_publication_root "/srv/two";', config)
        for url, message in (("https://SITE.test:8443/panel", "hostname"),
                             ("https://site.test./panel", "hostname"),
                             ("https://editor.test:80/manage", "port 80"),
                             ("https://missing.test/manage", "certificate")):
            with self.subTest(url=url), self.assertRaisesRegex(ingress.IngressError, message):
                render(({**second, "management_url": url}, "/srv/two"))
        with self.assertRaisesRegex(ingress.IngressError, "publication roots"):
            render((second, Path("/srv/one")))
        with self.assertRaisesRegex(ingress.IngressError, "hostname"):
            render((second, "/srv/two"), (second, "/srv/three"))

    def test_custom_theme_profile_preflight(self):
        site = dict(public_url='https://site.test/', management_url='https://admin.test/management',
                    preview_url='https://preview.test')
        certs = {host: ('/cert/' + host, '/key/' + host) for host in ('site.test', 'admin.test', 'preview.test')}
        config = ingress.render(site, 8010, '/site', PROFILE, certs, ['127.0.0.1'])
        self.assertEqual(config.count('server_name "preview.test";'), 2)
        self.assertEqual(config.count("access_log off;"), 2)
        self.assertEqual(config.count("error_log /dev/null;"), 2)
        self.assertNotIn('return 308 "https://preview.test', config)
        self.assertNotIn('proxy_cache on;', config)
        for changed in (dict(preview_url='https://admin.test:8443'),
                        dict(preview_url='https://preview.test/path'),
                        dict(management_url='https://site.test/management')):
            with self.subTest(changed=changed), self.assertRaises(ingress.DirectBindingError):
                ingress.binding_groups({**site, **changed})
        other = dict(public_url='https://second.test/', management_url='https://preview.test/admin')
        with self.assertRaisesRegex(ingress.IngressError, 'another direct site|Another direct site'):
            ingress.site_groups(site, '/site', [(other, '/second')])

    def test_separate_origins_and_unclaimed_paths(self):
        value = ingress.render({'public_url': 'https://site.test/news',
                                'management_url': 'https://admin.test/ops'},
                               8010, '/fixture/publication', PROFILE,
                               {'site.test': ('/fixture/cert', '/fixture/key'),
                                'admin.test': ('/fixture/cert2', '/fixture/key2')}, ['127.0.0.1', '::1'])
        self.assertEqual(value.count('server {'), 4)
        self.assertEqual(value.count('location / { return 404; }'), 4)
        self.assertIn('listen [::1]:443 ssl;', value)

    def test_redirect_scope_and_explicit_tls_ports(self):
        groups = ingress.binding_groups(dict(public_url="https://site.test/news",
                                             management_url="https://site.test:8443/manage"))
        block, = ingress.http_redirects(groups, ["::1"])
        self.assertIn("listen [::1]:80;", block)
        self.assertIn('return 308 "https://site.test$request_uri";', block)
        self.assertNotIn("/manage", block)
        self.assertNotIn("default_server", block)
        self.assertNotIn("$host", block)
        self.assertEqual(ingress.redirect_hosts([("site.test", 8443)]), [])
        self.assertEqual(ingress.redirect_hosts([("site.test", 80), ("site.test", 443)]), [])

    def test_optional_native_gzip_static_observation_and_scope(self):
        def result(args, **kwargs):
            self.assertEqual(args, ["/fixture/nginx", "-V"])
            return subprocess.CompletedProcess(args, 0, b"",
                b"nginx version: nginx/fixture\nconfigure arguments: --with-http_ssl_module --with-http_gzip_static_module")
        self.assertTrue(ingress.gzip_static_available("/fixture/nginx", runner=result))
        for args in (b"--with-http_ssl_module", b"--with-http_gzip_static_module-extra", b"'unterminated"):
            def unavailable(command, **kwargs):
                return subprocess.CompletedProcess(command, 0, b"", b"configure arguments: " + args)
            self.assertFalse(ingress.gzip_static_available("/fixture/nginx", runner=unavailable))
        self.assertFalse(ingress.gzip_static_available(None))
        def broken(command, **kwargs):
            raise FileNotFoundError()
        self.assertFalse(ingress.gzip_static_available("/fixture/nginx", runner=broken))
        bindings = {'public_url': 'https://site.test/', 'management_url': 'https://admin.test/ops'}
        certificates = {'site.test': ('/fixture/cert', '/fixture/key'),
                        'admin.test': ('/fixture/cert2', '/fixture/key2')}
        args = (bindings, 8010, '/fixture/publication', PROFILE, certificates, ['127.0.0.1'])
        identity = ingress.render(*args)
        self.assertNotIn('gzip_static', identity)
        self.assertNotIn('gzip_vary', identity)
        enabled = ingress.render(*args, gzip_static=True)
        self.assertEqual(enabled.count('gzip_static on;'), 1)
        self.assertEqual(enabled.count('gzip_vary on;'), 1)
        self.assertNotIn('gzip on;', enabled)
        self.assertNotIn('gzip_proxied', enabled)
        self.assertNotIn('gzip_static', enabled.split('server_name "admin.test";')[1].split('server {')[0])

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
        self.assertEqual(result["duplicate_listeners"], ["site.test on 0.0.0.0:443"])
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

    def test_exact_native_start_and_literal_new_paths(self):
        argv = ["/usr/sbin/nginx", "-g", "daemon on; master_process on;", "-c", "/etc/nginx/my config"]
        result = ingress.systemd_reader_command(argv, "/srv/site publication", "/opt/ingress.py", "/usr/bin/python3")
        self.assertEqual(result, ["/usr/bin/python3", "-I", "/opt/ingress.py", "reader-start",
                                  "/srv/site publication", "--", *argv])
        override = ingress.systemd_reader_override(argv, "/srv/site publication", "/opt/ingress.py", "/usr/bin/python3")
        self.assertEqual(override.count("ExecStart="), 2)
        self.assertIn('"daemon on; master_process on;"', override)
        self.assertIn('"/etc/nginx/my config"', override)
        override = ingress.systemd_reader_override(
            ["/usr/sbin/nginx", "-g", "value $FOO %literal"], "/srv/$site%", "/opt/ingress.py", "/usr/bin/python3")
        self.assertIn('"/srv/$$site%%"', override)
        self.assertIn('"value $FOO %%literal"', override)

    def test_multiple_reader_roots_preserve_exact_argv(self):
        original = ["/usr/sbin/nginx", "-g", "value $FOO %literal"]
        launcher = "/opt/ingress.py"
        roots = [Path("/srv/$one"), "/srv/two % $", "/srv/three"]
        command = ingress.systemd_reader_command(original, roots, launcher)
        self.assertEqual(ingress.native_nginx_argv(command, tuple(roots), launcher), original)
        for wrong in (roots[0], roots[:-1], list(reversed(roots))):
            with self.assertRaises(ingress.IngressError):
                ingress.native_nginx_argv(command, wrong, launcher)
        override = ingress.systemd_reader_override(original, roots, launcher)
        self.assertIn('"/srv/$$one"', override)
        self.assertIn('"/srv/two %% $$"', override)
        self.assertIn('"value $FOO %%literal"', override)
        for invalid in ([], ["/absolute", "relative"]):
            with self.assertRaises(ingress.IngressError):
                ingress.systemd_reader_command(original, invalid, launcher)

    def test_busy_second_root_prevents_exec_and_releases_first(self):
        with tempfile.TemporaryDirectory() as tmp:
            first, second = Path(tmp) / "first", Path(tmp) / "second"
            first.mkdir()
            second.mkdir()
            busy = os.open(second, os.O_RDONLY | os.O_DIRECTORY)
            probe = os.open(first, os.O_RDONLY | os.O_DIRECTORY)
            try:
                fcntl.flock(busy, fcntl.LOCK_EX | fcntl.LOCK_NB)
                with patch.object(ingress.os, "execv") as execute:
                    with self.assertRaisesRegex(ingress.IngressError, "maintenance owns"):
                        ingress.reader_start([first, second], ["/usr/sbin/nginx"])
                    execute.assert_not_called()
                fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
            finally:
                os.close(busy)
                os.close(probe)

    def test_acquisition_refuses_busy_or_replaced_directory_inode(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "publication"
            root.mkdir()
            fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                with self.assertRaisesRegex(ingress.IngressError, "maintenance owns"):
                    ingress.acquire_reader_lease(root)
            finally:
                os.close(fd)
            native_flock = fcntl.flock
            def replace_before_lock(fd, flags):
                root.rename(root.with_name("old-publication"))
                root.mkdir()
                return native_flock(fd, flags)
            with patch.object(ingress.fcntl, "flock", side_effect=replace_before_lock):
                with self.assertRaisesRegex(ingress.IngressError, "root changed"):
                    ingress.acquire_reader_lease(root)
            new = ingress.acquire_reader_lease(root)
            try:
                self.assertEqual(os.fstat(new).st_ino, root.stat().st_ino)
            finally:
                os.close(new)


    def test_native_service_argv_is_observed_not_guessed(self):
        args = ["/usr/sbin/nginx", "-g", "daemon on; master_process on;"]
        replies = [{"data": ["/org/freedesktop/systemd1/unit/nginx_2eservice"]},
                   {"data": [[args[0], args, [], 0, 0, 0, 0, 0, 0, 0]]}]
        def completed(payload):
            return subprocess.CompletedProcess([], 0, json.dumps(payload).encode(), b"")
        runner = lambda argv, **kwargs: completed(replies.pop(0))
        observed = ingress.unit_start_observation("nginx.service", runner=runner)
        self.assertEqual(observed["argv"], args)
        replies = [{"data": ["/org/freedesktop/systemd1/unit/nginx_2eservice"]},
                   {"data": [[args[0], args, ["ignore-failure"], 0, 0, 0, 0, 0, 0, 0]]}]
        with self.assertRaisesRegex(ingress.IngressError, "explicit operator review"):
            ingress.unit_start_observation("nginx.service", runner=runner)

    def test_read_only_configuration_never_executes_other_service_commands(self):
        original = ["/usr/sbin/nginx", "-g", "daemon on; master_process on;"]
        wrapped = ingress.systemd_reader_command(original, "/srv/publication", "/opt/ingress.py")
        self.assertEqual(ingress.native_nginx_argv(wrapped, "/srv/publication", "/opt/ingress.py"), original)
        for invalid in (["/bin/sh", "-c", "anything"], ["/usr/sbin/nginx", "-s", "reload"],
                        ["/usr/sbin/nginx", "-g"], wrapped):
            with patch.object(ingress.subprocess, "run") as run:
                with self.assertRaises(ingress.IngressError):
                    ingress.checked_service_configuration(invalid, "/fixture/include")
                run.assert_not_called()

    def test_full_config_needs_selected_include_and_native_success(self):
        include = Path("/fixture/achrix.conf")
        command = ["/usr/sbin/nginx", "-g", "daemon on; master_process on;"]
        def native(stdout, stderr=b"", code=0):
            def run(argv, **kwargs):
                self.assertEqual(argv, [*command, "-T"])
                return subprocess.CompletedProcess(argv, code, stdout, stderr)
            return run
        observation = ingress.checked_service_configuration(
            command, include, parse_dump=lambda data: data, runner=native(b"# configuration file /fixture/achrix.conf:\n"))
        self.assertTrue(observation["shared_configuration_verified"])
        self.assertFalse(observation["activation_verified"])
        observation = ingress.checked_service_configuration(
            command, include, parse_dump=lambda data: data, runner=native(b"# configuration file /fixture/other.conf:\n"))
        self.assertEqual(observation["state"], "candidate-include-not-loaded")
        self.assertFalse(observation["shared_configuration_verified"])
        observation = ingress.checked_service_configuration(
            command, include, parse_dump=lambda data: data, runner=native(b"# configuration file /fixture/achrix.conf:\n",
                                            b"conflicting server name site.test ignored"))
        self.assertFalse(observation["shared_configuration_verified"])

    def test_new_host_checks_native_names_including_owned_and_nested_http_servers(self):
        dump = b"""# configuration file /fixture/nginx.conf:
http {
    include owned.conf;
    server { listen 80; include names.conf; }
    server { listen [::]:443 ssl; server_name .apex.test; }
    server { server_name only.other.test; listen 8443; }
    server { server_name *.wild.test; return 200 "server_name text.test;"; }
}
stream { server { listen 5000; server_name stream.test; } }
# configuration file /fixture/owned.conf:
server { listen 443 ssl; server_name "owned.test"; }
# configuration file /fixture/names.conf:
# server_name comment.test;
server_name first.test 'Neighbor.test' retained.test.;
"""
        def inspect(**options):
            return ingress.checked_service_configuration(
                ["/usr/sbin/nginx"], "/fixture/owned.conf", parse_dump=lambda data: data,
                runner=lambda *args, **kwargs: subprocess.CompletedProcess(args, 0, dump, b""), **options)
        self.assertNotIn("host_claimed", inspect())
        for host in ("owned.test", "first.test", "NEIGHBOR.TEST", "retained.test", "apex.test", "sub.apex.test",
                     "another.sub.wild.test"):
            with self.subTest(host=host):
                result = inspect(new_host=host)
                self.assertTrue(result["shared_configuration_verified"])
                self.assertTrue(result["include_loaded"])
                self.assertTrue(result["host_claimed"])
                self.assertNotIn("Neighbor.test", json.dumps(result))
        for host in ("wild.test", "text.test", "stream.test", "comment.test", "other.test", "only.other.test"):
            self.assertFalse(inspect(new_host=host)["host_claimed"], host)

    def test_service_reader_inventory_checks_all_pids_and_stable_invocation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            info = root.stat()
            before = {"main_pid": 100, "cgroup": "/system.slice/nginx.service",
                      "invocation": "first", "processes": {100: 1000, 101: 1001}}
            observed = {"state": "selected-readers-observed",
                        "root": {"device": info.st_dev, "inode": info.st_ino}, "readers": []}
            def observe(path, pids):
                self.assertEqual(path, root)
                self.assertEqual(set(pids), {100, 101})
                return observed
            result = ingress.service_reader_observation(
                root, "nginx.service", snapshot=lambda unit: before, observe=observe)
            self.assertTrue(result["complete_inventory_verified"])
            self.assertEqual(result["inventory_scope"], "selected-systemd-unit")
            snapshots = iter([before, {**before, "invocation": "second"}])
            result = ingress.service_reader_observation(
                root, "nginx.service", snapshot=lambda unit: next(snapshots), observe=observe)
            self.assertEqual(result["state"], "service-inventory-changed")
            self.assertFalse(result["complete_inventory_verified"])
            result = ingress.service_reader_observation(
                root, "nginx.service", snapshot=lambda unit: before,
                observe=lambda path, pids: {**observed, "state": "reader-enrollment-unverified"})
            self.assertFalse(result["complete_inventory_verified"])


    def test_service_requires_every_root_on_the_same_readers(self):
        with tempfile.TemporaryDirectory() as tmp:
            roots = [Path(tmp) / name for name in ("one", "two")]
            for root in roots:
                root.mkdir()
            def observe():
                return ingress.service_reader_observation(roots, "nginx.service", snapshot=lambda unit: {
                    "main_pid": os.getpid(), "invocation": "first", "processes": [os.getpid()]})
            leases = []
            try:
                for root in roots:
                    self.assertFalse(observe()["complete_inventory_verified"])
                    leases.append(ingress.acquire_reader_lease(root))
                self.assertTrue(observe()["complete_inventory_verified"])
                roots[-1].rename(Path(tmp) / "old")
                roots[-1].mkdir()
                self.assertFalse(observe()["complete_inventory_verified"])
            finally:
                for fd in leases:
                    os.close(fd)

    def test_adapter_review_checks_exact_file_identity_without_claiming_release_trust(self):
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp)
            files = {}
            for name, path in (("publication.js", "profiles/nginx/publication.js"),
                               ("static-location.conf", "profiles/nginx/static-location.conf"),
                               ("installer-ingress.py", "scripts/installer-ingress.py")):
                data = name.encode()
                (profile / name).write_bytes(data)
                files[path] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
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
                control = self.path == "/control"
                path = "/control" if control else "/management"
                props = {"address": f"http://127.0.0.1:{self.server.server_port}{path}",
                         "screen": "login", "scope": "control" if control else "site", "csrf": "fixture-secret"}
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
                for path, state in (("/control", "guest-management-verified"), ("/management", "unexpected-management-page")):
                    raw = subprocess.check_output([sys.executable, "-I", ingress.__file__, "probe-control", url + path])
                    self.assertEqual(json.loads(raw)["state"], state)
                    self.assertNotIn(b"fixture-secret", raw)
                for path in ("/wrong", "/other", "/control"):
                    self.assertEqual(ingress.probe_management(url + path)["state"], "unexpected-management-page")
                self.assertEqual(ingress.probe_management(url + "/redirect")["http_status"], 302)
            finally:
                server.shutdown(); thread.join(timeout=5)

    @unittest.skipUnless(os.environ.get('ACHRIX_TEST_NGINX') and os.environ.get('ACHRIX_TEST_NJS_MODULE'),
                         'requires the isolated Nginx/njs fixture tools')
    def test_real_direct_tls_routes_and_inherited_reader_lease(self):
        class Backend(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path.startswith("/p/"):
                    self.send_response(410 if self.path == "/p/" + "0" * 64 + "/" else 200)
                    self.send_header("Cache-Control", "public")
                    self.send_header("Set-Cookie", "untrusted=fixture")
                    self.end_headers()
                    self.wfile.write(str(("Cookie" in self.headers, "Authorization" in self.headers)).encode())
                    return
                self.send_response(200)
                self.end_headers()
                if self.path in ("/management/guest", "/control"):
                    scope = "control" if self.path == "/control" else "site"
                    address = "https://" + self.headers["Host"] + self.path
                    self.wfile.write(('<script data-page="app" type="application/json">' +
                                      json.dumps({"component": "Management", "props": {"address": address, "scope": scope, "screen": "login"}}) +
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
            root_fixture = os.geteuid() == 0
            user_directive = ""
            if root_fixture:
                # The real root master must serve through a distinct non-root
                # worker and the actual installer publication layout.
                work.chmod(0o711)
                runtime = pwd.getpwnam("nobody")
                reader = pwd.getpwnam("www-data")
                self.assertNotEqual(runtime.pw_uid, reader.pw_uid)
                user_directive = "user " + reader.pw_name + ";"
                home = work / "runtime"
                home.mkdir(mode=0o700)
                os.chown(home, runtime.pw_uid, runtime.pw_gid)
                installer_spec = importlib.util.spec_from_file_location(
                    "install_host_fixture", Path(__file__).with_name("install-host.py"))
                installer = importlib.util.module_from_spec(installer_spec)
                installer_spec.loader.exec_module(installer)
                state = {"installation": str(uuid.uuid4()), "site": str(uuid.uuid4()),
                         "ingress": "direct", "public_url": "https://site.test/",
                         "management_url": "https://site.test/management", "topology_digest": "fixture-reviewed"}
                def runtime_run(account, argv):
                    return subprocess.run(["runuser", "-u", account.pw_name, "--", *map(str, argv)],
                                          capture_output=True, check=True)
                with patch.object(installer, "HOME", home), patch.object(installer, "user_run", runtime_run):
                    topology = installer.initial_topology(state, {"control": "fixture-control", "site": "fixture-site", "site_runtime": "fixture-runtime"})
                    installer.prepare_site_roots(state, runtime, topology)
                    publication = installer.direct_publication_root(state)
                runtime_run(runtime, [sys.executable, "-c",
                    "import pathlib,sys; pathlib.Path(sys.argv[1]).write_text('private fixture')",
                    home / "private" / "record"])
                self.assertNotEqual(subprocess.run(["runuser", "-u", reader.pw_name, "--",
                    "cat", str(home / "private" / "record")], capture_output=True).returncode, 0)
            else:
                publication = work / 'publication'
                publication.mkdir()
            make_tree = """import gzip, hashlib, os, pathlib, sys
os.umask(0o022)
publication = pathlib.Path(sys.argv[1])
tree = publication / 'objects-v3' / sys.argv[2]
tree.mkdir(parents=True)
(publication / 'current').symlink_to(tree.relative_to(publication))
for route in ('/', '/management', '/management-other', '/gone-fixture', '/redirect-fixture',
              '/invalid-directory', '/invalid-stat', '/invalid-missing-body',
              '/invalid-record', '/invalid-kind', '/invalid-svg-policy', '/invalid-redirect', '/wrong-key',
              '/.well-known/oauth-protected-resource/management/api', '/compressed-fixture',
              '/.well-known/oauth-protected-resource/control/api', '/control-other'):
    digest = hashlib.sha256(route.encode()).hexdigest()
    leaf = tree / digest[:2] / digest[2:4] / digest
    leaf.parent.mkdir(parents=True, exist_ok=True)
    record = 'html\\n' + route
    if route == '/gone-fixture':
        record = 'gone\\n' + route
    elif route == '/redirect-fixture':
        record = 'redirect\\n' + route + '\\nhttps://site.test/'
    elif route == '/invalid-directory':
        leaf.with_suffix('.html').mkdir()
    elif route == '/invalid-stat':
        source = leaf.with_suffix('.record')
        leaf.with_suffix('.html').symlink_to(source.name + '/child')
    elif route == '/invalid-record':
        record = 'no-delimiter'
    elif route == '/invalid-kind':
        record = 'unknown\\n' + route
    elif route == '/invalid-svg-policy':
        record = 'svg\\n' + route
        leaf.with_suffix('.svg').write_text('<svg/>')
    elif route == '/invalid-redirect':
        record = 'redirect\\n' + route + '\\ninvalid'
    elif route == '/compressed-fixture':
        body = b'<html>published public text</html>' * 512
        leaf.with_suffix('.html').write_bytes(body)
        leaf.with_suffix('.html.gz').write_bytes(gzip.compress(body, mtime=0))
    elif route == '/wrong-key':
        record = 'html\\n/different'
    elif route != '/invalid-missing-body':
        leaf.with_suffix('.html').write_text(sys.argv[3] + route)
    leaf.with_suffix('.record').write_text(record)
"""
            # Give a separate SNI identity its own content at the same URL
            # path and on the very same listener.
            second = work / "second publication"
            second.mkdir(mode=0o755)
            if root_fixture:
                os.chown(second, runtime.pw_uid, runtime.pw_gid)
                second.chmod(0o755)
            roots = [publication, second]
            for root, label in ((publication, "public:"), (second, "second:")):
                argv = [sys.executable, "-c", make_tree, root, str(uuid.uuid4()), label]
                if root_fixture:
                    runtime_run(runtime, argv)
                else:
                    subprocess.run(list(map(str, argv)), check=True)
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
            cert2, key2 = work / 'blog-cert.pem', work / 'blog-key.pem'
            subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
                            '-subj', '/CN=blog.test', '-addext', 'subjectAltName=DNS:blog.test,DNS:editor.test,DNS:preview.test',
                            '-keyout', str(key2), '-out', str(cert2)], check=True, capture_output=True)
            blog_context = ssl.create_default_context(cafile=str(cert2))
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
            blog = dict(public_url=f'https://blog.test:{tls}/', management_url=f'https://editor.test:{tls}/management',
                        preview_url=f'https://preview.test:{tls}')
            control = f"https://site.test:{tls}/control"
            include = ingress.render(bindings, backend.server_port, publication, PROFILE,
                                     {"site.test": (cert, key), "blog.test": (cert2, key2),
                                      "editor.test": (cert2, key2), "preview.test": (cert2, key2)}, ["127.0.0.1"],
                                     gzip_static=ingress.gzip_static_available(nginx),
                                     extra_sites=[(blog, second)], control_url=control)
            self.assertNotIn('location = "/control"', review["configuration"])
            self.assertEqual(include.count('location @achrix_discovery '), 1)
            # Use an unprivileged socket for the real port-80 server block.
            clear = port()
            private_http, = ingress.http_redirects({("preview.test", 443): {"preview": "/"}}, ["127.0.0.1"])
            private_http = private_http.replace("127.0.0.1:80;", f"127.0.0.1:{clear};")
            groups = ingress.binding_groups(dict(public_url="https://site.test/news",
                                                 management_url="https://site.test/manage"),
                                             control_url="https://site.test/control")
            redirect, = ingress.http_redirects(groups, ["127.0.0.1"])
            redirect = redirect.replace("127.0.0.1:80;", f"127.0.0.1:{clear};")
            redirect = redirect[:-1] + "location = /.well-known/acme-challenge/check { return 200; } }"
            self.assertEqual(ingress.check_rendered_configuration(include + "\ninvalid_fixture_directive;", nginx, module)["state"], "candidate-config-unverified")
            conf = work / 'nginx.conf'
            include_path = work / "achrix.conf"
            include_path.write_text(include + private_http + "\n")
            conf.write_text(f'''load_module "{module}";
{user_directive}
daemon off; master_process on; worker_processes 2;
pid "{work / 'nginx.pid'}";
error_log "{work / 'error.log'}" info;
lock_file "{work / 'lock'}";
events {{ worker_connections 128; }}
http {{ access_log "{work / 'requests.log'}";
add_header X-Fixture-Revision first always;
client_body_temp_path "{body}"; proxy_temp_path "{body}"; fastcgi_temp_path "{body}";
uwsgi_temp_path "{body}"; scgi_temp_path "{body}";
include "{include_path}";
{redirect}
server {{ listen 127.0.0.1:{clear} default_server; server_name sibling.test; return 204; }}
server {{ listen 127.0.0.1:{tls} ssl; server_name unrelated.test *.wild.test .apex.test office.* ~^staff[0-9]+[.]test$;
ssl_certificate "{cert}"; ssl_certificate_key "{key}"; location / {{ return 200 "unrelated"; }} }}
}}''')
            args = [str(nginx), '-p', str(work), '-c', str(conf)]
            child = None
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
                def check_name(host, **options):
                    return ingress.checked_service_configuration(args, include_path, new_host=host,
                                                                 ports=(clear, tls), **options)
                full = check_name("unrelated.test")
                self.assertTrue(full["host_claimed"], full)
                self.assertTrue(full["shared_configuration_verified"], full)
                self.assertTrue(check_name("blog.test")["host_claimed"])
                self.assertTrue(check_name(["unused.test", "preview.test"])["host_claimed"])
                self.assertFalse(check_name(["editor.test", "preview.test"], exclude_owned=True)["host_claimed"])
                self.assertFalse(check_name("blog.test", exclude_owned=True)["host_claimed"])
                for unused in ("unused.test", "wild.test", "staff.test", "notapex.test", "officer.test"):
                    self.assertFalse(check_name(unused)["host_claimed"])
                self.assertTrue(full["include_loaded"], full)
                self.assertFalse(full["activation_verified"])
                self.assertFalse(ingress.checked_service_configuration(
                    args, work / "not-loaded.conf")["shared_configuration_verified"])
                launcher = Path(__file__).with_name("installer-ingress.py").resolve()
                command = ingress.systemd_reader_command(args, roots, launcher)
                child = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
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
                def blog_home():
                    _, connection, _ = ingress.probe_connection(
                        blog["public_url"], connect_address="127.0.0.1", context=blog_context, timeout=2)
                    try:
                        connection.request("GET", "/")
                        response = connection.getresponse()
                        return response.status, response.read()
                    finally:
                        connection.close()
                self.assertEqual(blog_home(), (200, b'second:/'))
                self.assertEqual(get('/'), (200, b'public:/'))
                for name in ("sub.wild.test", "apex.test", "sub.apex.test", "office.example.test", "staff5.test"):
                    self.assertTrue(check_name(name, exclude_owned=True)["host_claimed"], name)
                    self.assertEqual(get("/", name), (200, b"unrelated"))
                guest = ingress.probe_management(blog["management_url"] + "/guest",
                                                 connect_address="127.0.0.1", context=blog_context)
                self.assertEqual(guest["state"], "guest-management-verified")
                self.assertTrue(guest["tls_verified"])
                def http_status(path, host="site.test", method="GET"):
                    conn = http.client.HTTPConnection("127.0.0.1", clear, timeout=3)
                    try:
                        conn.request(method, path, headers={"Host": host})
                        response = conn.getresponse()
                        return response.status, response.getheader("Location")
                    finally:
                        conn.close()
                self.assertEqual(get('/management', 'preview.test')[0], 404)
                self.assertEqual(get('/', 'preview.test')[0], 404)
                probe = ingress.probe_publication(blog['preview_url'], preview=True,
                                                  connect_address='127.0.0.1', context=blog_context)
                self.assertEqual(probe, dict(state='preview-route-observed', tls_verified=True, http_status=410))
                self.assertNotEqual(ingress.probe_publication(blog['public_url'], preview=True,
                                    connect_address='127.0.0.1', context=blog_context)['state'], 'preview-route-observed')
                ticket = '/p/not-an-actual-preview-credential/'
                self.assertEqual(http_status(ticket, 'preview.test'), (404, None))
                _, connection, _ = ingress.probe_connection(
                    blog['preview_url'], connect_address='127.0.0.1', context=blog_context, timeout=2)
                try:
                    connection.request('GET', ticket, headers={"Cookie": "account=site", "Authorization": "test"})
                    response = connection.getresponse()
                    self.assertEqual(response.status, 200)
                    self.assertEqual(response.read(), b'(False, False)')
                    self.assertEqual(response.getheader('Cache-Control'), 'private, no-store')
                    self.assertIsNone(response.getheader('Set-Cookie'))
                finally:
                    connection.close()
                self.assertIn('GET /', (work / 'requests.log').read_text())
                for log in ('requests.log', 'error.log'):
                    self.assertNotIn(ticket, (work / log).read_text())
                path = "/news/item%20one?a=1&b=%2F"
                self.assertEqual(http_status(path, "SITE.TEST:80", "POST"), (308, "https://site.test" + path))
                self.assertEqual(http_status("/manage"), (308, "https://site.test/manage"))
                self.assertEqual(http_status("/control?view=sites"), (308, "https://site.test/control?view=sites"))
                self.assertEqual(http_status("/control-other"), (404, None))
                self.assertEqual(http_status("/newsroom"), (404, None))
                self.assertEqual(http_status("/news", "unknown.test"), (204, None))
                self.assertEqual(http_status("/news", "sibling.test"), (204, None))
                self.assertEqual(http_status("/.well-known/acme-challenge/check"), (200, None))

                def reader_snapshot():
                    children_file = Path(f"/proc/{child.pid}/task/{child.pid}/children")
                    readers = [child.pid, *map(int, children_file.read_text().split())]
                    self.assertGreaterEqual(len(readers), 2)
                    if root_fixture:
                        for pid in readers[1:]:
                            uid_line = next(line for line in Path(f"/proc/{pid}/status").read_text().splitlines()
                                            if line.startswith("Uid:"))
                            self.assertEqual(int(uid_line.split()[2]), reader.pw_uid)
                    for root in roots:
                        observation = ingress.reader_lease_observation(root, readers)
                        self.assertEqual(observation["state"], "selected-readers-observed", observation)
                        self.assertFalse(observation["complete_inventory_verified"])
                        probe = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
                        try:
                            with self.assertRaises(BlockingIOError):
                                fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        finally:
                            os.close(probe)
                reader_snapshot()
                def encoded(path, encoding, method='GET', extra=None):
                    connection = http.client.HTTPSConnection('127.0.0.1', tls, context=context, timeout=2)
                    try:
                        headers = {'Host': f'site.test:{tls}', 'Accept-Encoding': encoding}
                        headers.update(extra or {})
                        connection.request(method, path, headers=headers)
                        response = connection.getresponse()
                        return response.status, response.read(), {k.lower(): v for k, v in response.getheaders()}
                    finally:
                        connection.close()
                identity = b'<html>published public text</html>' * 512
                observed = ingress.gzip_static_available(nginx)
                self.assertEqual('gzip_static on;' in include, observed)
                for coding in ('identity', 'gzip;q=0', 'br'):
                    status, data, headers = encoded('/compressed-fixture', coding)
                    self.assertEqual((status, data), (200, identity))
                    self.assertNotIn('content-encoding', headers)
                    if observed:
                        self.assertIn('accept-encoding', headers['vary'].lower())
                status, data, headers = encoded('/compressed-fixture', 'gzip')
                self.assertEqual(status, 200)
                self.assertEqual(headers['cache-control'], 'no-cache')
                tag = headers['etag']
                self.assertRegex(tag, r'^W/"[0-9a-f]{64}"$')
                self.assertNotIn('last-modified', headers)
                for coding, method in [('identity', 'GET'), ('gzip', 'GET'), ('gzip', 'HEAD')]:
                    status, cached, repeat = encoded('/compressed-fixture', coding, method,
                        extra={'If-None-Match': '"unrelated,tag", ' + tag})
                    self.assertEqual((status, cached), (304, b''))
                    self.assertEqual(repeat['etag'], tag)
                    self.assertEqual(repeat['cache-control'], 'no-cache')
                    self.assertEqual(repeat['x-content-type-options'], 'nosniff')
                    self.assertIn('accept-encoding', repeat['vary'].lower())
                    self.assertNotIn('content-length', repeat)
                for route, expected in [('/', 200), ('/missing', 404), ('/gone-fixture', 410),
                                        ('/redirect-fixture', 308), ('/invalid-missing-body', 503)]:
                    status, _, other = encoded(route, 'identity', extra={'If-None-Match': tag})
                    self.assertEqual(status, expected)
                    self.assertNotEqual(other.get('etag'), tag)
                status, complete, _ = encoded('/compressed-fixture', 'identity',
                    extra={'If-Range': tag, 'Range': 'bytes=5-42'})
                self.assertEqual((status, complete), (200, identity))
                if observed:
                    self.assertEqual(headers['content-encoding'], 'gzip')
                    self.assertIn('accept-encoding', headers['vary'].lower())
                    self.assertEqual(gzip.decompress(data), identity)
                    status, portion, ranged = encoded('/compressed-fixture', 'gzip',
                        extra={'Range': 'bytes=5-42'})
                    self.assertEqual((status, portion), (206, data[5:43]))
                    self.assertEqual(ranged['content-range'], f'bytes 5-42/{len(data)}')
                    self.assertEqual(ranged['content-encoding'], 'gzip')
                    status, head, headers = encoded('/compressed-fixture', 'gzip', 'HEAD')
                    self.assertEqual((status, head, int(headers['content-length'])), (200, b'', len(data)))
                else:
                    self.assertEqual(data, identity)
                status, data, headers = encoded('/compressed-fixture', 'identity',
                    extra={'Range': 'bytes=5-42'})
                self.assertEqual((status, data), (206, identity[5:43]))
                self.assertEqual(headers['content-range'], f'bytes 5-42/{len(identity)}')
                status, data, headers = encoded('/management', 'gzip')
                self.assertEqual((status, data), (200, b'management:/management:https'))
                self.assertNotIn('content-encoding', headers)
                self.assertEqual(get('/management'), (200,b'management:/management:https'))
                guest = ingress.probe_management(control, scope="control", connect_address="127.0.0.1", context=context)
                self.assertEqual(guest["state"], "guest-management-verified")
                self.assertTrue(guest["tls_verified"])
                wrong = ingress.probe_management(control, connect_address="127.0.0.1", context=context)
                self.assertEqual(wrong["state"], "unexpected-management-page")
                self.assertEqual(get('/control-other'), (200, b'public:/control-other'))
                self.assertEqual(get('/control', 'blog.test')[0], 404)
                self.assertEqual(get('/control/mcp', 'blog.test')[0], 404)
                self.assertEqual(get('/.well-known/oauth-protected-resource/control/mcp', 'blog.test')[0], 404)
                for path in ('/.well-known/oauth-authorization-server/management/oauth',
                             '/.well-known/oauth-protected-resource/management/mcp',
                             '/control/mcp', '/control/oauth/token', '/control/api/openapi.json',
                             '/.well-known/oauth-authorization-server/control/oauth',
                             '/.well-known/oauth-protected-resource/control/mcp'):
                    self.assertEqual(get(path), (200, f'management:{path}:https'.encode()))
                for base in ('management', 'control'):
                    collision = f'/.well-known/oauth-protected-resource/{base}/api'
                    self.assertEqual(get(collision), (200, f'public:{collision}'.encode()))
                    self.assertEqual(get(collision+'-other')[0], 404)
                self.assertEqual(get('/.well-known/acme-challenge/other')[0], 404)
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
                self.assertEqual(get('/wrong-key')[0], 404)
                self.assertEqual(get('/gone-fixture')[0], 410)
                self.assertEqual(get('/redirect-fixture')[0], 308)
                for path in ('/invalid-directory', '/invalid-stat', '/invalid-missing-body',
                             '/invalid-record', '/invalid-kind', '/invalid-svg-policy', '/invalid-redirect'):
                    with self.subTest(path=path):
                        self.assertEqual(get(path)[0], 503)
                original = os.readlink(publication / "current")
                for invalid in ("objects-v2/" + str(uuid.uuid4()), "objects-v3/" + str(uuid.uuid4())):
                    if root_fixture:
                        runtime_run(runtime, [sys.executable, "-c",
                            "import pathlib,sys; p=pathlib.Path(sys.argv[1]); q=p.with_name('fixture-next'); q.symlink_to(sys.argv[2]); q.replace(p)",
                            publication / "current", invalid])
                    else:
                        temporary_pointer = publication / "fixture-next"
                        temporary_pointer.symlink_to(invalid)
                        temporary_pointer.replace(publication / "current")
                    self.assertEqual(get('/missing')[0], 503)
                if root_fixture:
                    runtime_run(runtime, [sys.executable, "-c",
                        "import pathlib,sys; p=pathlib.Path(sys.argv[1]); q=p.with_name('fixture-next'); q.symlink_to(sys.argv[2]); q.replace(p)",
                        publication / "current", original])
                else:
                    temporary_pointer = publication / "fixture-next"
                    temporary_pointer.symlink_to(original)
                    temporary_pointer.replace(publication / "current")
                self.assertEqual(get('/'), (200,b'public:/'))
                self.assertEqual(get('/', 'unrelated.test'), (200,b'unrelated'))
                self.assertEqual(get('/', 'unclaimed.test')[0], 404)
                self.assertEqual(blog_home(), (200, b'second:/'))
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
                self.assertEqual(blog_home(), (200, b'second:/'))
            finally:
                if child is not None and child.poll() is None:
                    subprocess.run([*args, '-s', 'quit'], check=False, capture_output=True)
                    try: child.wait(timeout=10)
                    except subprocess.TimeoutExpired: child.terminate(); child.wait(timeout=10)
                backend.shutdown(); backend.server_close(); thread.join(timeout=5)
            for root in roots:
                probe = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
                try: fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                finally: os.close(probe)


@unittest.skipUnless(os.geteuid() == 0 and os.environ.get("ACHRIX_TEST_SYSTEMD_READER") == "1",
                     "requires explicit disposable systemd fixture")
class NativeServiceReaderTests(unittest.TestCase):
    def test_actual_native_unit_dropin_reader_restart_and_drain(self):
        # Use a new transient test-owned service only, not the host's Nginx.
        # Native systemd parses the real generated drop-in; the child process
        # models inheritance by the actual foreground/forked reader group.
        unit = "achrix-reader-fixture-" + uuid.uuid4().hex + ".service"
        unit_path = Path("/run/systemd/system") / unit
        dropin = unit_path.with_name(unit + ".d")
        override = dropin / "10-achrix-reader.conf"
        launcher = Path(__file__).with_name("installer-ingress.py").resolve()
        def ctl(*args):
            return subprocess.run(["systemctl", *args], check=True, capture_output=True)
        def observe(root, previous=None):
            for _ in range(100):
                snapshot = ingress.unit_process_snapshot(unit)
                if snapshot and len(snapshot["processes"]) >= 2 and snapshot["invocation"] != previous:
                    observation = ingress.service_reader_observation(root, unit)
                    if observation["complete_inventory_verified"]:
                        return snapshot, observation
                time.sleep(.05)
            self.fail("native unit did not yield a stable enrolled reader group")
        with tempfile.TemporaryDirectory(prefix="achrix-systemd-reader-") as temporary:
            root = Path(temporary) / "publication"
            root.mkdir()
            try:
                with unit_path.open("x") as output:
                    output.write('[Service]\nType=exec\nExecStart=/bin/sh -c "sleep 120 & wait"\n')
                ctl("daemon-reload")
                original = ingress.unit_start_observation(unit)["argv"]
                self.assertEqual(original, ["/bin/sh", "-c", "sleep 120 & wait"])
                dropin.mkdir()
                with override.open("x") as output:
                    output.write(ingress.systemd_reader_override(original, root, launcher))
                ctl("daemon-reload")
                self.assertEqual(ingress.unit_start_observation(unit)["argv"],
                                 ingress.systemd_reader_command(original, root, launcher))
                ctl("start", unit)
                first, result = observe(root)
                self.assertEqual(result["main_pid"], first["main_pid"])
                fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                finally:
                    os.close(fd)
                ctl("restart", unit)
                second, _ = observe(root, first["invocation"])
                ctl("stop", unit)
                fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    attempt = subprocess.run(ingress.systemd_reader_command(
                        ["/usr/bin/true"], root, launcher), capture_output=True, timeout=5)
                    self.assertNotEqual(attempt.returncode, 0)
                finally:
                    os.close(fd)
                # Recreate the publication inode after a verified drain.
                old = root.stat().st_ino
                root.rename(root.with_name("prior-publication"))
                root.mkdir()
                self.assertNotEqual(root.stat().st_ino, old)
                ctl("start", unit)
                _, new = observe(root, second["invocation"])
                self.assertEqual(new["root"]["inode"], root.stat().st_ino)
                self.assertFalse(ingress.service_reader_observation(root.with_name("prior-publication"),
                                                                  unit)["complete_inventory_verified"])
            finally:
                subprocess.run(["systemctl", "stop", unit], check=False, capture_output=True)
                override.unlink(missing_ok=True)
                if dropin.exists():
                    dropin.rmdir()
                unit_path.unlink(missing_ok=True)
                ctl("daemon-reload")


@unittest.skipUnless(os.geteuid() == 0 and os.environ.get("ACHRIX_TEST_SYSTEMD_READER") == "1"
                     and os.environ.get("ACHRIX_TEST_NGINX") and os.environ.get("ACHRIX_TEST_NJS_MODULE"),
                     "requires disposable root systemd and native Nginx fixture")
class NativeActivationTests(unittest.TestCase):
    def test_native_activation_validation_rollback_and_exact_reentry(self):
        import copy
        import shutil
        spec = importlib.util.spec_from_file_location("activation_installer",
                                                        Path(__file__).with_name("install-host.py"))
        installer = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(installer)
        nginx = Path(os.environ["ACHRIX_TEST_NGINX"]).resolve()
        module = Path(os.environ["ACHRIX_TEST_NJS_MODULE"]).resolve()
        unit = "achrix-ingress-fixture-" + uuid.uuid4().hex + ".service"
        unit_root = Path("/run/systemd/system")
        unit_path = unit_root / unit
        dropin = unit_root / (unit + ".d")
        def ctl(*args):
            return subprocess.run(["systemctl", *args], check=True, capture_output=True)
        with tempfile.TemporaryDirectory(prefix="achrix-activation-") as temporary:
            work = Path(temporary)
            work.chmod(0o711)
            home = work / "runtime"
            profile = work / "profile"
            profile.mkdir(mode=0o700)
            for name in ("publication.js", "static-location.conf"):
                shutil.copyfile(PROFILE / name, profile / name)
            shutil.copyfile(Path(__file__).with_name("installer-ingress.py"), profile / "installer-ingress.py")
            includes = work / "conf.d"
            includes.mkdir()
            cert, key = work / "cert.pem", work / "key.pem"
            subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                            "-subj", "/CN=site.test", "-addext", "subjectAltName=DNS:site.test,IP:127.0.0.1",
                            "-keyout", str(key), "-out", str(cert)], check=True, capture_output=True)
            context = ssl.create_default_context(cafile=str(cert))
            sibling = port()
            tls = port()
            backend = port()
            state = {"installation": str(uuid.uuid4()), "site": str(uuid.uuid4()), "ingress": "direct",
                     "port": backend, "native_binding_preview": {
                         "public_url": f"https://127.0.0.1:{tls}/",
                         "management_url": f"https://127.0.0.1:{tls}/management"}}
            state_path = work / "installation.json"
            conf = work / "nginx.conf"
            body = work / "body"
            body.mkdir()
            conf.write_text(f"""load_module "{module}";
user www-data;
daemon off; master_process on; worker_processes 2;
pid "{work / 'nginx.pid'}";
error_log "{work / 'error.log'}" info;
lock_file "{work / 'lock'}";
events {{ worker_connections 64; }}
http {{
access_log off;
client_body_temp_path "{body}"; proxy_temp_path "{body}"; fastcgi_temp_path "{body}";
uwsgi_temp_path "{body}"; scgi_temp_path "{body}";
include "{includes}/*.conf";
server {{ listen 127.0.0.1:{sibling}; server_name sibling.test;
location / {{ return 200 "sibling"; }} }}
}}""")
            def sibling_response():
                conn = http.client.HTTPConnection("127.0.0.1", sibling, timeout=1)
                try:
                    conn.request("GET", "/", headers={"Host": "sibling.test"})
                    response = conn.getresponse()
                    return response.status, response.read()
                finally:
                    conn.close()
            def wait_sibling():
                for _ in range(100):
                    try:
                        if sibling_response() == (200, b"sibling"):
                            return
                    except OSError:
                        pass
                    time.sleep(.05)
                self.fail("sibling response was not restored")
            with patch.object(installer, "HOME", home):
                publication = installer.publication_root(state)
                publication.mkdir(parents=True)
                for folder in (publication.parent.parent, publication.parent, publication):
                    folder.chmod(0o755)
                try:
                    # Six deliberate starts (including the occupied-port failure and
                    # recovery) may fit in the host's default rate-limit window.
                    # Size only this disposable fixture's burst for the scenario.
                    unit_path.write_text(f'[Unit]\nStartLimitBurst=8\n[Service]\nType=exec\nExecStart={nginx} -p {work} -c {conf}\n')
                    ctl("daemon-reload")
                    ctl("start", unit)
                    wait_sibling()
                    before = ingress.unit_process_snapshot(unit)
                    plan = installer.direct_activation_plan(state, profile, {"127.0.0.1": (cert, key)},
                                                           ["127.0.0.1"], unit=unit, include_dir=includes,
                                                           systemd_dir=unit_root)
                    bad = copy.deepcopy(plan)
                    bad["configuration"] += "\ninvalid_fixture_directive;\n"
                    state["direct_activation"] = bad
                    with self.assertRaisesRegex(installer.InstallError, "candidate"):
                        installer.apply_direct_activation(state, state_path)
                    self.assertEqual(bad["phase"], "rolled-back")
                    self.assertFalse(Path(bad["include"]).exists())
                    self.assertFalse(Path(bad["dropin"]).exists())
                    self.assertEqual(ingress.unit_process_snapshot(unit)["invocation"], before["invocation"])
                    wait_sibling()
                    # A real occupied listener makes start fail after native syntax validation.
                    state["direct_activation"] = copy.deepcopy(plan)
                    with socket.socket() as occupied:
                        occupied.bind(("127.0.0.1", tls))
                        occupied.listen()
                        with self.assertRaises((installer.InstallError, OSError, ValueError)):
                            installer.apply_direct_activation(state, state_path)
                    self.assertEqual(state["direct_activation"]["phase"], "rolled-back")
                    self.assertFalse(Path(plan["include"]).exists())
                    self.assertFalse(Path(plan["dropin"]).exists())
                    wait_sibling()
                    # The exact retained candidate can now succeed without touching the sibling.
                    observation = installer.apply_direct_activation(state, state_path)
                    self.assertTrue(observation["complete_inventory_verified"], observation)
                    wait_sibling()
                    for _ in range(100):
                        public = ingress.probe_publication(state["native_binding_preview"]["public_url"], context=context)
                        if public["state"] == "public-route-observed":
                            break
                        time.sleep(.05)
                    self.assertEqual(public["state"], "public-route-observed", public)
                    self.assertTrue(public["tls_verified"])
                    self.assertEqual(public["http_status"], 404)
                    self.assertEqual(state["direct_activation"]["phase"], "configured")
                    active = ingress.unit_process_snapshot(unit)
                    installer.apply_direct_activation(state, state_path)
                    self.assertEqual(ingress.unit_process_snapshot(unit)["invocation"], active["invocation"])
                    self.assertEqual(json.loads(state_path.read_text())["direct_activation"]["phase"], "configured")
                    # Refresh the actual configured native reader group, not
                    # a second independent installation. These are explicitly
                    # synthetic changed fixture bytes, not official releases.
                    previous = copy.deepcopy(state["direct_activation"])
                    next_profile = work / "next-profile"
                    shutil.copytree(profile, next_profile)
                    with (next_profile / "publication.js").open("a") as stream:
                        stream.write("\n// Native refresh fixture identity.\n")
                    def refresh_plan():
                        return installer.direct_activation_plan(
                            state, next_profile, {"127.0.0.1": (cert, key)}, ["127.0.0.1"],
                            unit=unit, include_dir=includes, systemd_dir=unit_root, previous=previous)
                    reviewed = refresh_plan()
                    bad_refresh = copy.deepcopy(reviewed)
                    bad_refresh["configuration"] += "\ninvalid_refresh_fixture_directive;\n"
                    state["direct_activation"] = bad_refresh
                    installer.atomic_json(state_path, state)
                    with self.assertRaisesRegex(installer.InstallError, "candidate"):
                        installer.apply_direct_activation(state, state_path)
                    self.assertEqual(state["direct_activation"], previous)
                    self.assertEqual(ingress.unit_process_snapshot(unit)["invocation"], active["invocation"])
                    wait_sibling()
                    self.assertEqual(Path(previous["include"]).read_text(), previous["configuration"])
                    self.assertEqual(Path(previous["dropin"]).read_text(), previous["override"])
                    state["direct_activation"] = refresh_plan()
                    installer.atomic_json(state_path, state)
                    durable = installer.atomic_json
                    def interrupted(path, value):
                        if value["direct_activation"]["phase"] == "configured":
                            raise OSError("fixture lost activation acknowledgement")
                        durable(path, value)
                    with patch.object(installer, "atomic_json", side_effect=interrupted):
                        with self.assertRaisesRegex(OSError, "lost activation acknowledgement"):
                            installer.apply_direct_activation(state, state_path)
                    refreshed = ingress.unit_process_snapshot(unit)
                    self.assertNotEqual(refreshed["invocation"], active["invocation"])
                    state = json.loads(state_path.read_text())
                    self.assertEqual(state["direct_activation"]["phase"], "start-requested")
                    self.assertTrue(installer.apply_direct_activation(state, state_path)["complete_inventory_verified"])
                    self.assertEqual(ingress.unit_process_snapshot(unit)["invocation"], refreshed["invocation"])
                    self.assertNotIn("previous", state["direct_activation"])
                    self.assertIn(str(next_profile / "publication.js"), Path(previous["include"]).read_text())
                    wait_sibling()
                    public = ingress.probe_publication(state["native_binding_preview"]["public_url"], context=context)
                    self.assertEqual(public["state"], "public-route-observed", public)
                    self.assertTrue(public["tls_verified"])
                    self.assertEqual(public["http_status"], 404)
                    installer.rollback_direct_activation(state, state_path)
                    wait_sibling()
                    self.assertEqual(ingress.unit_start_observation(unit)["argv"], plan["original_argv"])
                    self.assertFalse(Path(plan["include"]).exists())
                    self.assertFalse(Path(plan["dropin"]).exists())
                finally:
                    subprocess.run(["systemctl", "stop", unit], check=False, capture_output=True)
                    if dropin.exists():
                        for path in dropin.iterdir():
                            path.unlink()
                        dropin.rmdir()
                    unit_path.unlink(missing_ok=True)
                    ctl("daemon-reload")


@unittest.skipUnless(os.geteuid() == 0 and os.environ.get("ACHRIX_TEST_INSTALLED_NGINX") == "1"
                     and os.environ.get("ACHRIX_TEST_FIRST_USE_ARTIFACT"),
                     "requires explicit disposable installed-Nginx fixture")
class InstalledNativeIngressTests(unittest.TestCase):
    def test_installed_native_service_exact_artifact_activation_and_reentry(self):
        """Use the actual package-owned Nginx unit, not a replacement service.

        Exercise the verified protected artifact adapter with a locally
        trusted TLS fixture and restore the original native configuration.
        Never run this opt-in fixture on a shared or production server.
        """
        spec = importlib.util.spec_from_file_location("installed_ingress_installer",
                                                        Path(__file__).with_name("install-host.py"))
        installer = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(installer)
        artifact = installer.source.protected_root_artifact(
            Path(os.environ["ACHRIX_TEST_FIRST_USE_ARTIFACT"]))
        digest = os.environ["ACHRIX_TEST_FIRST_USE_SHA256"]
        commit = os.environ["ACHRIX_TEST_FIRST_USE_SOURCE"]
        build = installer.source.verify(artifact, digest, source=commit)
        self.assertEqual(build["profile"], "release")
        selection = installer.source.Selection("development", "fixture-development-" + commit[:12],
            1, 2, artifact.name, build["target"], build["version"], commit, digest, artifact.stat().st_size)
        installer.source.verify_selection(artifact, selection)
        unit = "nginx.service"
        original = ingress.unit_start_observation(unit)["argv"]
        self.assertEqual(ingress.native_nginx_argv(original), original)
        before = ingress.native_service_state(unit)
        self.assertEqual(before["active"], "active")
        self.assertTrue(ingress.checked_service_configuration(original)["shared_configuration_verified"])
        # The stock Debian site is the pre-existing independent vhost in this fixture.
        def sibling():
            connection = http.client.HTTPConnection("127.0.0.1", 80, timeout=5)
            try:
                connection.request("GET", "/", headers={"Host": "localhost"})
                response = connection.getresponse()
                return response.status, hashlib.sha256(response.read()).digest()
            finally:
                connection.close()
        prior_response = sibling()
        self.assertEqual(prior_response[0], 200)
        def inventory():
            # Exact prior vhost/config file contents, excluding only the
            # temporary installation's owned include during its lifetime.
            return {str(path): hashlib.sha256(path.read_bytes()).digest()
                    for path in Path("/etc/nginx").rglob("*")
                    if path.is_file() and not path.is_symlink()}
        prior_inventory = inventory()
        with tempfile.TemporaryDirectory(prefix="achrix-installed-ingress-") as temporary:
            work = Path(temporary)
            work.chmod(0o711)
            protected = work / "installer"
            protected.mkdir(mode=0o700)
            profile = installer.source.admit_ingress_profile(artifact, selection, protected)
            home = work / "runtime"
            home.mkdir(mode=0o700)
            account = pwd.getpwnam("nobody")
            reader = pwd.getpwnam("www-data")
            self.assertNotEqual(account.pw_uid, reader.pw_uid)
            os.chown(home, account.pw_uid, account.pw_gid)
            cert, key = work / "cert.pem", work / "key.pem"
            subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                            "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
                            "-keyout", str(key), "-out", str(cert)], check=True, capture_output=True)
            context = ssl.create_default_context(cafile=str(cert))
            tls, backend = port(), port()
            public_url = f"https://127.0.0.1:{tls}/"
            state = {"installation": str(uuid.uuid4()), "site": str(uuid.uuid4()), "ingress": "direct",
                     "port": backend, "public_url": public_url, "management_url": public_url + "management",
                     "native_binding_preview": {"public_url": public_url, "management_url": public_url + "management"},
                     "topology_digest": "fixture-reviewed"}
            state_path = protected / "installation.json"
            def runtime_run(account, argv):
                return subprocess.run(["runuser", "-u", account.pw_name, "--", *map(str, argv)],
                                      capture_output=True, check=True)
            with patch.object(installer, "HOME", home), patch.object(installer, "user_run", runtime_run):
                topology = installer.initial_topology(state, {"control": "fixture-control", "site": "fixture-site", "site_runtime": "fixture-runtime"})
                installer.prepare_site_roots(state, account, topology)
                publication = installer.publication_root(state)
                plan = installer.direct_activation_plan(state, profile, {"127.0.0.1": (cert, key)},
                                                       ["127.0.0.1"])
                dropin_parent = Path(plan["dropin"]).parent
                had_dropin_parent = dropin_parent.exists()
                state["direct_activation"] = plan
                installer.atomic_json(state_path, state)
                try:
                    observation = installer.apply_direct_activation(state, state_path)
                    self.assertTrue(observation["complete_inventory_verified"], observation)
                    self.assertEqual(sibling(), prior_response)
                    public = ingress.probe_publication(public_url, context=context)
                    self.assertEqual(public["state"], "public-route-observed", public)
                    self.assertTrue(public["tls_verified"])
                    self.assertEqual(public["http_status"], 404)
                    selected = ingress.unit_process_snapshot(unit)
                    installer.apply_direct_activation(state, state_path)
                    self.assertEqual(ingress.unit_process_snapshot(unit)["invocation"], selected["invocation"])
                    subprocess.run(["systemctl", "restart", unit], check=True, capture_output=True)
                    self.assertTrue(installer.service_readers(plan)["complete_inventory_verified"])
                    self.assertNotEqual(ingress.unit_process_snapshot(unit)["invocation"], selected["invocation"])
                    self.assertEqual(sibling(), prior_response)
                    self.assertEqual(ingress.probe_publication(public_url, context=context)["state"],
                                     "public-route-observed")
                    # Keep the exact initial artifact evidence separate from
                    # the deliberately changed native refresh fixture profile.
                    import shutil
                    previous = dict(state["direct_activation"])
                    next_profile = protected / "refresh-fixture-profile"
                    shutil.copytree(profile, next_profile)
                    with (next_profile / "publication.js").open("a") as stream:
                        stream.write("\n// Native installed-unit refresh fixture.\n")
                    state["direct_activation"] = installer.direct_activation_plan(
                        state, next_profile, {"127.0.0.1": (cert, key)}, ["127.0.0.1"], previous=previous)
                    installer.atomic_json(state_path, state)
                    before_refresh = ingress.unit_process_snapshot(unit)
                    self.assertTrue(installer.apply_direct_activation(state, state_path)["complete_inventory_verified"])
                    refreshed = ingress.unit_process_snapshot(unit)
                    self.assertNotEqual(refreshed["invocation"], before_refresh["invocation"])
                    self.assertEqual(sibling(), prior_response)
                    self.assertIn(str(next_profile / "publication.js"), Path(previous["include"]).read_text())
                    self.assertEqual(ingress.probe_publication(public_url, context=context)["state"],
                                     "public-route-observed")
                    self.assertTrue(installer.apply_direct_activation(state, state_path)["complete_inventory_verified"])
                    self.assertEqual(ingress.unit_process_snapshot(unit)["invocation"], refreshed["invocation"])
                finally:
                    if state["direct_activation"].get("previous") is not None:
                        installer.rollback_direct_activation(state, state_path)
                    if state["direct_activation"]["phase"] not in ("reviewed", "rolled-back"):
                        installer.rollback_direct_activation(state, state_path)
                    if not had_dropin_parent and dropin_parent.is_dir() and not any(dropin_parent.iterdir()):
                        dropin_parent.rmdir()
                self.assertEqual(ingress.unit_start_observation(unit)["argv"], original)
                self.assertEqual(ingress.native_service_state(unit), before)
                self.assertEqual(sibling(), prior_response)
                self.assertEqual(inventory(), prior_inventory)
                self.assertFalse(Path(plan["include"]).exists())
                self.assertFalse(Path(plan["dropin"]).exists())
                print("PASS: actual installed Nginx native unit, protected exact adapter, TLS, all readers, restart and original vhost/configuration recovery")


if __name__ == '__main__':
    unittest.main()
