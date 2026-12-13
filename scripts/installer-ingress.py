#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Render a reviewed single-site direct HTTPS profile, without host effects.

Use the exact native binding preview, matching publication adapter, existing
TLS material and observed listen addresses. This does not enroll a live Nginx
master, provision certificates, or activate a shared host configuration.
"""
import argparse
import errno
from html.parser import HTMLParser
import hashlib
import http.client
import ipaddress
import json
import re
import socket
import os
import stat
import ssl
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import unquote, urlsplit


class IngressError(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise IngressError(message)


def literal(value):
    value = str(value)
    require(not any(ord(c) < 32 or ord(c) == 127 for c in value),
            "Nginx configuration values cannot contain control characters")
    return '"' + value.replace('\\', '\\\\').replace('"', '\\"') + '"'


def path_literal(value):
    value = Path(value)
    require(value.is_absolute() and '$' not in str(value),
            "Use an absolute Nginx path representable as a literal")
    return literal(value)


def binding(url):
    value = urlsplit(url)
    require(value.scheme == 'https' and value.hostname and value.username is None
            and value.password is None and not value.query and not value.fragment,
            "The direct TLS profile needs a native HTTPS binding")
    path = unquote(value.path or '/', errors='strict')
    require(path.startswith('/') and (path == '/' or not path.endswith('/')),
            "Use the canonical native binding preview")
    port = value.port if value.port is not None else 443
    require(port > 0, "Select a usable HTTPS listener port")
    return value.hostname, port, path


def location(path, content):
    if path == '/':
        return [f'    location / {{\n{content}\n    }}']
    return [f'    location = {literal(path)} {{\n{content}\n    }}',
            f'    location ^~ {literal(path + "/")} {{\n{content}\n    }}']


def render(bindings, backend_port, publication, profile, certificates, listen_addresses):
    """Return an http-context include; all inputs are explicit reviewed data.

    Native registration still owns the binding claims. Longer, segment-bound
    locations own the request, and neither public nor management falls through
    to an unrelated filesystem. No new body-size limit is introduced.
    """
    require(type(backend_port) is int and 0 < backend_port < 65536,
            "Select a valid native loopback service port")
    addresses = tuple(dict.fromkeys(str(ipaddress.ip_address(a)) for a in listen_addresses))
    require(addresses, "Select observed ingress listen addresses")
    groups = {}
    for channel in ('public', 'management'):
        host, port, path = binding(bindings[channel + '_url'])
        group = groups.setdefault((host, port), {})
        require(path not in group.values(), "Public and management direct routes need distinct claims")
        group[channel] = path
    public = f'''        set $achrix_publication_root {path_literal(publication)};
        add_header Cache-Control "no-cache" always;
        add_header X-Content-Type-Options nosniff always;
        js_content achrix.serve;'''
    proxy = f'''        proxy_pass http://127.0.0.1:{backend_port};
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_set_header Host $http_host;
        proxy_set_header X-Forwarded-Host $http_host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_request_buffering on;
        client_max_body_size 0;'''
    profile = Path(profile)
    result = [f'js_import achrix from {path_literal(profile / "publication.js")};']
    for (host, port), group in sorted(groups.items()):
        require(host in certificates, "No reviewed certificate material for selected origin")
        certificate, key = certificates[host]
        lines = ['server {']
        for address in addresses:
            endpoint = f'[{address}]:{port}' if ':' in address else f'{address}:{port}'
            lines.append(f'    listen {endpoint} ssl;')
        authority = f'[{host}]' if ':' in host else host
        # server_name alone is not an origin boundary: Nginx can select this
        # vhost as the listener's default for an unknown Host. Check the
        # actual HTTPS authority, allowing explicit 443 for the default port.
        host_pattern = '^' + re.escape(authority) + (r'(?::443)?$' if port == 443 else f':{port}$')
        lines += [f'    server_name {literal(authority)};',
                  f'    ssl_certificate {path_literal(certificate)};',
                  f'    ssl_certificate_key {path_literal(key)};',
                  f'    if ($http_host !~* {literal(host_pattern)}) {{ return 404; }}']
        if 'public' in group:
            lines += location(group['public'], public)
            lines.append(f'    include {path_literal(profile / "static-location.conf")};')
        if 'management' in group:
            lines += location(group['management'], proxy)
        if '/' not in group.values():
            lines.append('    location / { return 404; }')
        lines.append('}')
        result.append('\n'.join(lines))
    return '\n\n'.join(result) + '\n'


def resolve_origin(host, port, expected=(), *, resolver=socket.getaddrinfo):
    """Observe system DNS, without assuming interface addresses equal public IPs.

    Expected public addresses are operator-supplied (including NAT if present).
    This observation does not prove external routing or ACME reachability.
    """
    expected = sorted({str(ipaddress.ip_address(value)) for value in expected})
    try:
        addresses = sorted({str(ipaddress.ip_address(item[4][0]))
                            for item in resolver(host, port, type=socket.SOCK_STREAM)})
    except (OSError, ValueError):
        return {"host": host, "port": port, "state": "unresolved",
                "addresses": [], "expected": expected}
    if not addresses:
        state = "unresolved"
    elif not expected:
        state = "observed"
    elif set(addresses) == set(expected):
        state = "matches-expected"
    else:
        state = "differs-from-expected"
    return {"host": host, "port": port, "state": state,
            "addresses": addresses, "expected": expected}


def listen_observation(address, port):
    """Observe a selected local endpoint, not arbitrary ports or remote hosts.

    A successful temporary bind is not a reservation. An occupied endpoint
    is not evidence of an Nginx owner, much less authority to replace it.
    """
    address = ipaddress.ip_address(address)
    try:
        with socket.socket(socket.AF_INET6 if address.version == 6 else socket.AF_INET) as sock:
            if address.version == 6:
                sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
            sock.bind((str(address), port))
    except OSError as exc:
        state = ("occupied" if exc.errno == errno.EADDRINUSE else
                 "permission-unverified" if exc.errno in (errno.EACCES, errno.EPERM) else
                 "unavailable")
        return {"address": str(address), "port": port, "state": state, "errno": exc.errno}
    return {"address": str(address), "port": port, "state": "available-at-probe"}


def certificate_observation(host, certificate, key, *, ca_file=None):
    """Check existing certificate/key pairing, lifetime, chain and exact name.

    Only the supplied existing files are read. No renewal, private key export,
    network certificate issuance, or trust-store modification is performed.
    """
    try:
        certificate = Path(certificate)
        key = Path(key)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        # Do not prompt for or disclose a private-key passphrase during review.
        context.load_cert_chain(str(certificate), str(key), password=lambda: "")
    except (OSError, ValueError, ssl.SSLError):
        return {"host": host, "state": "unusable-certificate-or-key"}
    try:
        ipaddress.ip_address(host)
        option = "-verify_ip"
    except ValueError:
        option = "-verify_hostname"
    args = ["openssl", "verify", "-purpose", "sslserver", option, host]
    if ca_file is not None:
        args += ["-trusted", str(ca_file)]
    # A fullchain may contain the leaf followed by intermediates. Trust comes
    # only from the selected CA store, not from the offered intermediate file.
    args += ["-untrusted", str(certificate), str(certificate)]
    try:
        result = subprocess.run(args, capture_output=True, check=False)
    except OSError:
        return {"host": host, "state": "verification-unavailable"}
    return {"host": host, "state": "verified" if result.returncode == 0
            else "chain-name-or-lifetime-unverified",
            "trust": "explicit-ca" if ca_file is not None else "system-ca"}


def reader_lease_observation(publication, readers):
    """Read-only snapshot of the exact root inode and selected reader PIDs.

    An occupied exclusive flock alone does not identify the serving process.
    Inspect each explicitly identified reader's inherited descriptor instead.
    This is a point-in-time diagnostic, not a complete process inventory or
    a guarantee that a future reload/restart will inherit the same lease.
    """
    root = Path(publication)
    readers = sorted(set(readers))
    require(all(type(pid) is int and pid > 0 for pid in readers),
            "Select observed reader process IDs")
    try:
        info = root.stat()
        if not stat.S_ISDIR(info.st_mode):
            raise OSError("Expected a publication directory")
    except OSError:
        return {"state": "publication-root-unavailable", "readers": []}
    identity = (info.st_dev, info.st_ino)
    observed = []
    for pid in readers:
        proc = Path("/proc") / str(pid)
        leased = False
        incomplete = False
        try:
            entries = list((proc / "fd").iterdir())
        except OSError:
            observed.append({"pid": pid, "state": "unverified"})
            continue
        for entry in entries:
            try:
                descriptor = entry.stat()
                if (descriptor.st_dev, descriptor.st_ino) != identity:
                    continue
                for line in (proc / "fdinfo" / entry.name).read_text().splitlines():
                    fields = line.split()
                    if (len(fields) >= 7 and fields[0] == "lock:" and
                            fields[2:5] == ["FLOCK", "ADVISORY", "READ"]):
                        major, minor, inode = fields[6].split(":")
                        locked = (os.makedev(int(major, 16), int(minor, 16)), int(inode))
                        after = entry.stat()
                        # The same open file description may be inherited
                        # by multiple workers. The acquiring PID can differ
                        # from the reader. Check the lock's exact inode and
                        # reobserve the descriptor to narrow FD reuse races.
                        if locked == identity == (after.st_dev, after.st_ino):
                            leased = True
                            break
                if leased:
                    break
            except (OSError, ValueError):
                incomplete = True
        observed.append({"pid": pid, "state": "shared-lease-observed" if leased else
                         "unverified" if incomplete else "no-shared-lease-observed"})
    try:
        current = root.stat()
        if (current.st_dev, current.st_ino) != identity:
            return {"state": "publication-root-changed", "readers": observed}
    except OSError:
        return {"state": "publication-root-unavailable", "readers": observed}
    return {"state": "selected-readers-observed" if observed and
            all(item["state"] == "shared-lease-observed" for item in observed)
            else "reader-enrollment-unverified",
            "root": {"device": identity[0], "inode": identity[1]},
            "readers": observed, "complete_inventory_verified": False}


def adapter_observation(profile, manifest=None):
    """Compare the adapter with an already admitted artifact manifest.

    The manifest alone is not an authenticity proof. Report owner/control
    separately from content identity. A privileged host must use a reviewed
    operator-owned adapter, not mutable runtime-owned scripts.
    """
    profile = Path(profile).absolute()
    entries = []
    for name in ("publication.js", "static-location.conf"):
        path = profile / name
        expected = (manifest or {}).get("files", {}).get("profiles/nginx/" + name)
        record = {"name": name, "content": "unverified", "owner_uid": None,
                  "root_controlled": False}
        try:
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode):
                record["content"] = "not-regular-file"
            else:
                record["owner_uid"] = info.st_uid
                with path.open("rb") as stream:
                    digest = hashlib.file_digest(stream, "sha256").hexdigest()
                if expected is not None:
                    record["content"] = ("matches-manifest" if expected.get("sha256") == digest
                                         and expected.get("bytes") == info.st_size else "differs-from-manifest")
                controlled = path.resolve() == path and info.st_uid == 0 and not info.st_mode & 0o022
                for parent in path.parents:
                    meta = parent.lstat()
                    controlled = controlled and stat.S_ISDIR(meta.st_mode) and meta.st_uid == 0 and not meta.st_mode & 0o022
                record["root_controlled"] = bool(controlled)
        except OSError:
            record["content"] = "unavailable"
        entries.append(record)
    return {"files": entries, "manifest_identity_verified": False,
            "matches_supplied_manifest": all(item["content"] == "matches-manifest" for item in entries),
            "root_controlled": all(item["root_controlled"] for item in entries)}


def configuration_observation(result):
    """Nginx may exit zero while warning that a conflicting server is ignored.

    Report this native signal, not a generic 'all warnings are errors' rule.
    Do not export the full diagnostic/configuration: existing vhosts may
    contain private configuration. No successful syntax check proves activation.
    """
    diagnostics = (result.stderr or b"").lower().splitlines()
    ignored_server = any(b"conflicting server name" in line and b"ignored" in line
                         for line in diagnostics)
    state = ("candidate-config-conflict" if ignored_server else
             "candidate-config-verified" if result.returncode == 0 else
             "candidate-config-unverified")
    return {"state": state, "exit_code": result.returncode,
            "ignored_server_name": ignored_server, "shared_configuration_verified": False}


def check_rendered_configuration(config, nginx, module=None):
    """Exercise the actual chosen executable/module in a disposable prefix.

    This never loads or replaces the host's active configuration, starts a
    listener, or proves compatibility with unrelated existing vhosts.
    """
    with tempfile.TemporaryDirectory(prefix="achrix-nginx-review-") as temporary:
        root = Path(temporary)
        body = root / "body"
        body.mkdir()
        load = f"load_module {path_literal(module)};" if module is not None else ""
        candidate = root / "nginx.conf"
        candidate.write_text(f"""{load}
daemon off;
pid {path_literal(root / 'nginx.pid')};
error_log {path_literal(root / 'error.log')};
lock_file {path_literal(root / 'lock')};
events {{ worker_connections 64; }}
http {{
    access_log off;
    client_body_temp_path {path_literal(body)};
    proxy_temp_path {path_literal(body)};
    fastcgi_temp_path {path_literal(body)};
    uwsgi_temp_path {path_literal(body)};
    scgi_temp_path {path_literal(body)};
    {config}
}}
""")
        try:
            result = subprocess.run([str(nginx), "-p", str(root), "-c", str(candidate), "-t"],
                                    capture_output=True, check=False)
        except OSError:
            return {"state": "check-unavailable", "shared_configuration_verified": False}
        return configuration_observation(result)


def plan(bindings, backend_port, publication, profile, certificates, listen_addresses,
         *, expected_dns=(), ca_file=None, reader_pids=(), nginx=None, module=None, manifest=None):
    """Review direct ingress prerequisites without changing a host."""
    addresses = sorted({str(ipaddress.ip_address(value)) for value in listen_addresses})
    require(addresses, "Select observed ingress listen addresses")
    origins = sorted({binding(bindings[channel + "_url"])[:2]
                      for channel in ("public", "management")})
    dns = [resolve_origin(host, port, expected_dns) for host, port in origins]
    listeners = [listen_observation(address, port)
                 for address in addresses for port in sorted({p for _, p in origins})]
    certificates_review = []
    for host in sorted({h for h, _ in origins}):
        material = certificates.get(host)
        certificates_review.append(certificate_observation(host, *material, ca_file=ca_file)
                                   if material else {"host": host, "state": "not-provided"})
    # Distinguish a usable existing certificate from an absent or unverified
    # one. Leave issuance and the actual shared-service review to the owner.
    config = None
    if all(item["state"] == "verified" for item in certificates_review):
        config = render(bindings, backend_port, publication, profile, certificates, addresses)
    config_check = check_rendered_configuration(config, nginx, module) if config and nginx else {"state": "not-checked", "shared_configuration_verified": False}
    return {"host_effects": False, "dns": dns, "listeners": listeners,
            "certificates": certificates_review, "configuration": config,
            "reader_lease": reader_lease_observation(publication, reader_pids),
            "adapter": adapter_observation(profile, manifest),
            "candidate_configuration_check": config_check,
            "activation_verified": False,
            "remaining": ["verify actual loaded Nginx/njs configuration and listener ownership",
                          "verify matching operator-owned adapter and worker read/traverse access",
                          "enroll every serving reader in the shared publication directory lease",
                          "review shared-service effects and verify actual HTTPS/site/management response"]}


class ManagementPage(HTMLParser):
    """Extract only the native Inertia page, never report session/CSRF values."""
    def __init__(self):
        super().__init__(convert_charrefs=False)
        self.active = False
        self.pages = []
        self.parts = []

    def handle_starttag(self, tag, attrs):
        values = dict(attrs)
        if tag == "script" and values.get("data-page") == "app" and values.get("type") == "application/json":
            self.active = True
            self.parts = []

    def handle_data(self, data):
        if self.active:
            self.parts.append(data)

    def handle_endtag(self, tag):
        if tag == "script" and self.active:
            self.pages.append("".join(self.parts))
            self.active = False


def probe_management(url, *, connect_address=None, context=None, timeout=10):
    """Verify the actual unauthenticated management page at its exact address.

    No credentials, redirects, cookie reuse or login attempts. An explicitly
    selected connection address permits an isolated TLS fixture with real SNI
    and certificate name checking. The ordinary path uses system DNS/trust.
    """
    parts = urlsplit(url)
    require(parts.scheme in ("http", "https") and parts.hostname
            and parts.username is None and parts.password is None
            and not parts.query and not parts.fragment,
            "Expected a canonical management HTTP(S) address")
    port = parts.port if parts.port is not None else (443 if parts.scheme == "https" else 80)
    require(port > 0, "Select a usable management port")
    address = str(ipaddress.ip_address(connect_address)) if connect_address else parts.hostname
    if parts.scheme == "https":
        context = context or ssl.create_default_context()
        class RoutedHTTPS(http.client.HTTPSConnection):
            def connect(self):
                sock = socket.create_connection((address, port), timeout=self.timeout)
                try:
                    self.sock = context.wrap_socket(sock, server_hostname=parts.hostname)
                except Exception:
                    sock.close()
                    raise
        connection = RoutedHTTPS(parts.hostname, port, timeout=timeout, context=context)
    else:
        connection = http.client.HTTPConnection(address, port, timeout=timeout)
    result = {"state": "unverified", "http_status": None,
              "tls_verified": False, "administrator_login_verified": False}
    try:
        connection.request("GET", parts.path or "/", headers={"Host": parts.netloc,
                           "Accept": "text/html", "Connection": "close"})
        response = connection.getresponse()
        result["http_status"] = response.status
        result["tls_verified"] = parts.scheme == "https" and context.verify_mode == ssl.CERT_REQUIRED and context.check_hostname
        if response.status != 200:
            return {**result, "state": "unexpected-http-status"}
        # Bound this diagnostic read, not product response/traffic. If an
        # unexpectedly large guest page is encountered, report unverified.
        maximum = 1024 * 1024
        raw = response.read(maximum + 1)
        if len(raw) > maximum:
            return {**result, "state": "page-preview-incomplete"}
        page = ManagementPage()
        page.feed(raw.decode("utf-8"))
        if len(page.pages) != 1:
            return {**result, "state": "unexpected-management-page"}
        data = json.loads(page.pages[0])
        props = data["props"]
        if (data.get("component") != "Management" or props.get("address") != url
                or props.get("scope") != "site" or props.get("screen") != "login"):
            return {**result, "state": "unexpected-management-page"}
        return {**result, "state": "guest-management-verified"}
    except ssl.SSLError:
        return {**result, "state": "tls-unverified"}
    except (OSError, http.client.HTTPException):
        return {**result, "state": "unreachable"}
    except (UnicodeError, ValueError, KeyError, TypeError, AttributeError):
        return {**result, "state": "unexpected-management-page"}
    finally:
        connection.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    preview = commands.add_parser("plan", help="read-only direct ingress review")
    preview.add_argument("--bindings", type=Path, required=True, help="native binding preview JSON")
    preview.add_argument("--backend-port", type=int, required=True)
    preview.add_argument("--publication", type=Path, required=True)
    preview.add_argument("--profile", type=Path, required=True)
    preview.add_argument("--certificate", nargs=3, metavar=("HOST", "CERT", "KEY"), action="append", default=[])
    preview.add_argument("--listen", action="append", required=True)
    preview.add_argument("--expected-dns", action="append", default=[])
    preview.add_argument("--ca-file", type=Path)
    preview.add_argument("--manifest", type=Path, help="manifest from the already admitted exact artifact")
    preview.add_argument("--nginx", type=Path, help="observed Nginx executable for isolated candidate syntax check")
    preview.add_argument("--njs-module", type=Path, help="observed compatible dynamic HTTP njs module, if needed")
    preview.add_argument("--reader-pid", type=int, action="append", default=[],
                         help="inspect an explicitly identified serving reader")
    probe = commands.add_parser("probe-management", help="observe the actual guest management page, not login")
    probe.add_argument("url")
    args = parser.parse_args()
    try:
        if args.command == "plan":
            result = plan(json.loads(args.bindings.read_text()), args.backend_port,
                          args.publication, args.profile,
                          {host: (cert, key) for host, cert, key in args.certificate},
                          args.listen, expected_dns=args.expected_dns, ca_file=args.ca_file,
                          reader_pids=args.reader_pid, nginx=args.nginx, module=args.njs_module,
                          manifest=json.loads(args.manifest.read_text()) if args.manifest else None)
        else:
            result = probe_management(args.url)
        print(json.dumps(result, sort_keys=True, indent=2))
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise SystemExit(f"AChrix ingress: {exc}") from None


if __name__ == "__main__":
    main()
