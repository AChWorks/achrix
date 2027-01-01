#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Render a reviewed direct HTTPS profile, without host effects.

Use the exact native binding preview, matching publication adapter, existing
TLS material and observed listen addresses. This does not enroll a live Nginx
master, provision certificates, or activate a shared host configuration.
"""
import argparse
from contextlib import ExitStack
import errno
import fcntl
from html.parser import HTMLParser
import hashlib
import http.client
import ipaddress
import json
import re
import shlex
import socket
import os
import stat
import ssl
import subprocess
import tempfile
import sys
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


class DirectBindingError(IngressError):
    """Identify the unresolved input using the renderer's own validation."""
    def __init__(self, field, message):
        super().__init__(message)
        self.field = field


def discovery_paths(base):
    base = base.rstrip('/')
    return (f'/.well-known/oauth-authorization-server{base}/oauth',
            f'/.well-known/oauth-protected-resource{base}/api',
            f'/.well-known/oauth-protected-resource{base}/mcp')


def owns_path(base, path):
    return path == base or path.startswith(base.rstrip('/') + '/')


def binding_groups(bindings, *, control_url=None):
    """Validate and group the canonical native HTTPS claims, without effects."""
    groups = {}
    for channel in ('public', 'management'):
        field = channel + '_url'
        try:
            host, port, path = binding(bindings[field])
        except ValueError as exc:
            raise DirectBindingError(field, str(exc)) from None
        group = groups.setdefault((host, port), {})
        if path in group.values():
            raise DirectBindingError(field, "Public and management direct routes need distinct claims")
        group[channel] = path
    if 'preview_url' in bindings:
        try:
            host, port, path = binding(bindings['preview_url'])
        except ValueError as exc:
            raise DirectBindingError('preview_url', str(exc)) from None
        if path != '/' or len({name.rstrip('.') for name, _ in groups} | {host.rstrip('.')}) != 3:
            raise DirectBindingError('preview_url',
                                     "Use separate website, management and preview hosts and no preview path")
        groups[host, port] = {'preview': '/'}
    if control_url is not None:
        host, port, control = binding(control_url)
        group = groups.get((host, port), {})
        require('management' in group, "Control must use the original management origin")
        management = group['management']
        require(not any(owns_path(control, path) for path in group.values()),
                "Control overlaps an existing direct binding")
        require(not any(owns_path(management.rstrip('/') + endpoint, control)
                        for endpoint in ('/api', '/oauth', '/mcp')),
                "Control overlaps a management endpoint")
        # A discovery URL lives outside its own management prefix. Neither
        # management address may take over the other's metadata.
        require(not any(owns_path(control, path) for path in discovery_paths(management))
                and not any(path == group.get('public')
                            or (management != '/' and owns_path(management, path))
                            or owns_path(control, path) for path in discovery_paths(control)),
                "Control conflicts with an OAuth discovery path")
        group['control'] = control
    return groups


def location(path, content):
    if path == '/':
        return [f'    location / {{\n{content}\n    }}']
    return [f'    location = {literal(path)} {{\n{content}\n    }}',
            f'    location ^~ {literal(path + "/")} {{\n{content}\n    }}']


def redirect_hosts(groups):
    # Do not repurpose an explicit TLS listener on port 80 or infer
    # an HTTP mapping for nonstandard HTTPS ports.
    if any(port == 80 for _, port in groups):
        return []
    return sorted(host for host, port in groups if port == 443)


def private_preview_server():
    # The URL itself is a temporary bearer credential. Inherited access
    # logs and upstream error messages can include the complete URI.
    return ['    access_log off;', '    error_log /dev/null;']


def http_redirects(groups, addresses):
    blocks = []
    for host in redirect_hosts(groups):
        authority = f'[{host}]' if ':' in host else host
        require('$' not in authority, "Expected a literal HTTPS authority")
        target = literal('https://' + authority + '$request_uri')
        guard = literal('^' + re.escape(authority) + '(?::80)?$')
        lines = ['server {']
        for address in addresses:
            endpoint = f'[{address}]' if ':' in address else address
            lines.append(f'    listen {endpoint}:80;')
        lines += [f'    server_name {literal(authority)};',
                  f'    if ($http_host !~* {guard}) {{ return 404; }}']
        if 'preview' in groups[host, 443]:
            # Never reflect a private preview locator into a Location header.
            lines += private_preview_server()
            lines += ['    location / { return 404; }', '}']
            blocks.append('\n'.join(lines))
            continue
        # Location-level returns let Certbot install exact challenge locations.
        for path in groups[host, 443].values():
            lines += location(path, f'        return 308 {target};')
        if '/' not in groups[host, 443].values():
            lines.append('    location / { return 404; }')
        lines.append('}')
        blocks.append('\n'.join(lines))
    return blocks


def gzip_static_available(nginx, *, runner=subprocess.run):
    """Observe the optional built-in module on the selected native binary.

    Missing or unobservable support preserves the existing identity profile.
    Exact candidate/host configuration checks remain authoritative.
    """
    if nginx is None:
        return False
    try:
        result = runner([str(nginx), "-V"], capture_output=True, check=False)
        if result.returncode != 0:
            return False
        for line in ((result.stdout or b"") + b"\n" + (result.stderr or b"")).decode(errors="replace").splitlines():
            if line.startswith("configure arguments:"):
                return "--with-http_gzip_static_module" in shlex.split(line.split(":", 1)[1])
    except (OSError, ValueError):
        pass
    return False


def site_groups(bindings, publication, extra_sites=(), *, control_url=None):
    """Keep each direct site's hostnames, routes and publication tree together."""
    sites, hosts, roots = [], set(), set()
    for claims, root in ((bindings, publication), *extra_sites):
        groups = binding_groups(claims, control_url=control_url if not sites else None)
        names = {host.rstrip('.') for host, _ in groups}
        require(hosts.isdisjoint(names), "Another direct site already owns this hostname")
        root = Path(root)
        require(root not in roots, "Direct sites need distinct publication roots")
        hosts.update(names)
        roots.add(root)
        sites.append((groups, root))
    # The sites share listen addresses. Never mix plain and TLS traffic on
    # :80 or silently drop an existing site's redirect when adding a domain.
    if any(port == 80 for groups, _ in sites for _, port in groups):
        require(not any(redirect_hosts(groups) for groups, _ in sites),
                "A direct TLS listener on port 80 conflicts with an HTTP redirect")
    return sites


def render(bindings, backend_port, publication, profile, certificates, listen_addresses,
           *, gzip_static=False, extra_sites=(), control_url=None):
    """Return an http-context include; all inputs are explicit reviewed data.

    Native registration still owns the binding claims. Longer, segment-bound
    locations own the request, and neither public nor management falls through
    to an unrelated filesystem. No new body-size limit is introduced.
    """
    require(type(backend_port) is int and 0 < backend_port < 65536,
            "Select a valid native loopback service port")
    addresses = tuple(dict.fromkeys(str(ipaddress.ip_address(a)) for a in listen_addresses))
    require(addresses, "Select observed ingress listen addresses")
    profile = Path(profile)
    result = [f'js_import achrix from {path_literal(profile / "publication.js")};']
    for groups, root in site_groups(bindings, publication, extra_sites, control_url=control_url):
        result.extend(site_servers(groups, root, backend_port, profile, certificates, addresses, gzip_static))
        result.extend(http_redirects(groups, addresses))
    return '\n\n'.join(result) + '\n'


def site_servers(groups, publication, backend_port, profile, certificates, addresses, gzip_static):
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
            if gzip_static:
                # Static selection only; no dynamic gzip or change to the
                # host's existing proxied compression policy.
                lines += ['    gzip_static on;', '    gzip_vary on;']
            lines += location(group['public'], public)
            lines.append(f'    include {path_literal(profile / "static-location.conf")};')
        if 'preview' in group:
            lines += private_preview_server()
            # Forward only the preview namespace. It must never inherit a
            # proxy cache or carry management credentials to the application.
            lines += ['    location ^~ /p/ {', proxy,
                      '        proxy_set_header Cookie "";',
                      '        proxy_set_header Authorization "";',
                      '        proxy_hide_header Set-Cookie;',
                      '        proxy_cache off;',
                      '        proxy_buffering off;',
                      '        proxy_intercept_errors off;',
                      '        proxy_hide_header Cache-Control;',
                      '        add_header Cache-Control "private, no-store" always;',
                      '    }', '    location / { return 404; }']
        fallback = False
        for channel in ('management', 'control'):
            if channel not in group:
                continue
            management = group[channel]
            lines += location(management, proxy)
            # Discovery prefixes precede the issuer/resource path (RFC 8414,
            # RFC 9728). Prefer an existing public route on an exact collision.
            if management == '/':
                continue
            for path in discovery_paths(management):
                content = proxy
                if 'public' in group:
                    if path == group['public']:
                        continue
                    if owns_path(group['public'], path):
                        fallback = True
                        content = public + '\n        error_page 404 = @achrix_discovery;'
                lines.append(f'    location = {literal(path)} {{\n{content}\n    }}')
        if fallback:
            lines.append(f'    location @achrix_discovery {{\n{proxy}\n    }}')
        if '/' not in group.values():
            lines.append('    location / { return 404; }')
        lines.append('}')
        yield '\n'.join(lines)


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


def reusable_certificates(hosts, directory=Path("/etc/letsencrypt/live")):
    """Find existing trusted lineages without asking Certbot to renew them."""
    found = {}
    try:
        candidates = sorted(Path(directory).iterdir())
    except FileNotFoundError:
        candidates = []
    for candidate in candidates:
        pair = (candidate / "fullchain.pem", candidate / "privkey.pem")
        if not all(path.is_file() for path in pair):
            continue
        for host in hosts:
            if host not in found and certificate_observation(host, *pair)["state"] == "verified":
                found[host] = [str(path) for path in pair]
    return found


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


def acquire_reader_lease(publication):
    """Hold the actual directory inode before allowing a serving process.

    A blocked opener must not wait on a directory that restore can replace.
    Even a nonblocking acquisition can race replacement before flock().
    Reobserve the pathname after acquiring the lock, while the native
    exclusive maintenance lease is excluded on that exact inode.
    """
    root = Path(publication)
    require(root.is_absolute(), "Use the selected absolute publication root")
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            raise IngressError("Publication maintenance owns the reader lease; retry after the reviewed operation") from None
        opened = os.fstat(fd)
        current = root.lstat()
        require(stat.S_ISDIR(current.st_mode) and
                (opened.st_dev, opened.st_ino) == (current.st_dev, current.st_ino),
                "Publication root changed while acquiring its reader lease")
        return fd
    except BaseException:
        os.close(fd)
        raise


def publication_roots(publication):
    roots = publication if isinstance(publication, (list, tuple)) else (publication,)
    require(roots and all(Path(root).is_absolute() for root in roots),
            "Use absolute publication roots")
    return roots


def reader_start(publication, argv):
    """Acquire every serving lease before starting the master and workers."""
    require(argv and Path(argv[0]).is_absolute(), "Use the observed native executable")
    with ExitStack() as leases:
        for root in publication_roots(publication):
            fd = acquire_reader_lease(root)
            leases.callback(os.close, fd)
            os.set_inheritable(fd, True)
        os.execv(argv[0], argv)


def reader_arguments(publication, launcher):
    first, *others = publication_roots(publication)
    return ["-I", str(launcher), "reader-start",
            *(arg for root in others for arg in ("--also-publication", str(root))),
            str(first), "--"]


def systemd_reader_command(argv, publication, launcher, python=None):
    """Wrap the observed native service start, not a guessed unit command.

    The launcher is the exact root-controlled ingress tool from the admitted
    artifact. No extra service or dependency; exec preserves the original
    native process/daemon semantics and the inherited directory lease.
    """
    python = python or sys.executable
    require(isinstance(argv, (list, tuple)) and argv and
            all(isinstance(value, str) and
                not any(ord(c) < 32 or ord(c) == 127 for c in value) for value in argv),
            "Cannot represent the observed native service command")
    require(all(Path(value).is_absolute() for value in (argv[0], python, launcher)),
            "Use exact observed executable, launcher and publication paths")
    return [str(python), *reader_arguments(publication, launcher), *argv]


def systemd_reader_override(argv, publication, launcher, python=None):
    """Preserve argv boundaries and the original systemd expansion semantics.

    Other native unit properties (Type, PIDFile, ExecStartPre, ExecReload,
    ExecStop, dependencies and policy) remain with their original owner.
    """
    command = systemd_reader_command(argv, publication, launcher, python)
    def word(value, literal_argument=False):
        require(not any(ord(c) < 32 or ord(c) == 127 for c in value),
                "Cannot represent the observed systemd argument")
        if literal_argument:
            value = value.replace('$', '$$')
        return '"' + value.replace('\\', '\\\\').replace('"', '\\"').replace('%', '%%') + '"'
    # ExecStartEx contains the original parsed argv, including any native
    # environment expansion. Only new prefix arguments are literal data.
    return "[Service]\nExecStart=\nExecStart=" + " ".join(
        word(value, index < len(command) - len(argv)) for index, value in enumerate(command)) + "\n"


def unit_start_observation(unit, *, runner=subprocess.run):
    """Read the actual systemd D-Bus argv rather than parse shell-like output.

    The first-use adapter can wrap an ordinary single native ExecStart. For
    special execution flags/alternate argv[0], leave that unit untouched
    and report the unsupported representation for explicit operator review.
    Do not disclose arbitrary existing service arguments in diagnostics.
    """
    base = ["busctl", "--system", "--json=short"]
    service = "org.freedesktop.systemd1"
    def query(args):
        result = runner([*base, *args], capture_output=True, check=False)
        require(result.returncode == 0, "Cannot observe native systemd service command")
        return json.loads(result.stdout)["data"]
    try:
        path = query(["call", service, "/org/freedesktop/systemd1",
                      service + ".Manager", "LoadUnit", "s", unit])
        if isinstance(path, list) and len(path) == 1:
            path = path[0]
        require(isinstance(path, str) and path.startswith("/org/freedesktop/systemd1/unit/"),
                "Cannot resolve native systemd unit identity")
        starts = query(["get-property", service, path, service + ".Service", "ExecStartEx"])
        require(isinstance(starts, list) and len(starts) == 1,
                "Native service does not expose one exact start command")
        executable, argv, flags, *_ = starts[0]
        require(isinstance(executable, str) and Path(executable).is_absolute()
                and isinstance(argv, list) and argv and argv[0] == executable
                and flags == [], "Native service uses execution semantics requiring explicit operator review")
        require(all(isinstance(value, str) for value in argv),
                "Cannot observe exact native command arguments")
        return {"unit": unit, "executable": executable, "argv": argv}
    except (OSError, KeyError, IndexError, TypeError, ValueError) as exc:
        if isinstance(exc, IngressError):
            raise
        raise IngressError("Cannot observe exact native systemd start command") from None


def native_nginx_argv(argv, publication=None, launcher=None):
    """Recognize the native Nginx start representation before config checks.

    A read-only review must never execute an unrelated service command with
    an extra -T argument. Unwrap only our exact selected reader launcher.
    Custom wrappers remain operator-managed until their behavior is reviewed.
    """
    args = list(argv)
    if launcher is not None and publication is not None:
        prefix = reader_arguments(publication, launcher)
        if args[1:1 + len(prefix)] == prefix:
            args = args[1 + len(prefix):]
    require(args and Path(args[0]).is_absolute() and Path(args[0]).name == "nginx",
            "Selected service does not expose an ordinary native Nginx start command")
    index = 1
    while index < len(args):
        arg = args[index]
        if arg == "-q":
            index += 1
            continue
        require(arg[:2] in ("-p", "-c", "-g", "-e"),
                "Selected Nginx start arguments need explicit configuration review")
        if len(arg) == 2:
            index += 1
            require(index < len(args), "Missing native Nginx start option value")
        index += 1
    return args


def nginx_glob(pattern, files):
    # Linux nginx uses libc glob(3), including POSIX character classes.
    # Match only the native dump. Do not reopen mutable sibling files.
    import ctypes
    match = ctypes.CDLL(None).fnmatch
    match.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_int)
    match.restype = ctypes.c_int
    pathname, period = 1, 4  # Linux FNM_PATHNAME | FNM_PERIOD
    for path in files:
        if match(os.fsencode(pattern), os.fsencode(path), pathname | period) == 0:
            yield path


def nginx_directives(files, filename, base, owned, visited):
    """Follow includes in their original context using only the tested -T snapshot."""
    visited.add(filename)
    if filename == owned:
        return
    # Nginx recognizes comments and opening quotes only between arguments.
    # Inside a bare argument quotes, hashes and closing braces are literal.
    words = []
    tokens = re.compile(r"""
        \#[^\n]* | [{};] |
        "(?:[^"\\]|\\.)*" | '(?:[^'\\]|\\.)*' |
        (?: \\. | \$\{ | [^\s{;\\] )+
    """, re.VERBOSE | re.DOTALL)
    for match in tokens.finditer(files[filename]):
        token = match.group()
        if token.startswith("#"):
            continue
        if token not in (";", "{", "}"):
            if token[0] in ("'", '"'):
                token = token[1:-1]
            words.append(re.sub(r"\\([\\'\"])", r"\1", token))
            continue
        if token == ";" and len(words) == 2 and words[0] == "include":
            pattern = os.path.normpath(base / words[1])
            if any(c in pattern for c in "*?["):
                for path in nginx_glob(pattern, files):
                    yield from nginx_directives(files, path, base, owned, visited)
            elif pattern in files:
                yield from nginx_directives(files, pattern, base, owned, visited)
        else:
            yield words, token
        words = []


def dump_directives(dump, main=None, owned=None):
    """Walk only the already checked -T snapshot, following its nested includes."""
    sections = re.split(rb"(?m)^# configuration file (/[^\n]+):\n", dump)
    files = {os.path.normpath(os.fsdecode(path)): os.fsdecode(body)
             for path, body in zip(sections[1::2], sections[2::2])}
    if not files:
        return
    # -g can preload configuration files before the main configuration.
    # Resolve all relative includes against the native configuration prefix.
    base = Path(main or next(iter(files))).parent
    visited = set()
    for filename in files:
        if filename not in visited:
            yield from nginx_directives(files, filename, base, str(owned), visited)


def server_name_matches(name, host):
    if name.startswith("~"):
        # GNU grep -P uses PCRE on the supported Linux hosts. Keep sibling
        # regular expressions out of process arguments and diagnostics.
        pattern = name[1:]
        require(pattern and "\n" not in pattern, "Review the Nginx server name pattern")
        with tempfile.TemporaryFile() as rules:
            rules.write(os.fsencode(pattern) + b"\n")
            rules.seek(0)
            flags = "-Piq" if re.search("[A-Z]", pattern) else "-Pq"
            match = subprocess.run(["/usr/bin/grep", flags, "-f", f"/proc/self/fd/{rules.fileno()}"],
                                   pass_fds=(rules.fileno(),), input=host.encode() + b"\n",
                                   env={"LC_ALL": "C"}, capture_output=True, check=False)
        require(match.returncode in (0, 1), "Check the Nginx server name pattern and PCRE support")
        return match.returncode == 0
    if name == "$hostname":
        name = socket.gethostname()
    name = name.lower().rstrip(".")
    if name.startswith("*."):
        return host.endswith(name[1:])
    if name.startswith("."):
        return host == name[1:] or host.endswith(name)
    if name.endswith(".*"):
        return host.startswith(name[:-1])
    return name == host


def listener_endpoint(endpoint):
    if re.fullmatch(r"[0-9]+(?:-[0-9]+)?", endpoint):
        return "*", endpoint
    if ":" in endpoint and not endpoint.endswith("]"):
        return endpoint.rsplit(":", 1)
    return endpoint, "80"


def http_host_claimed(dump, host, main, *, ports=(80, 443), owned=None):
    """Check server names only on the TCP ports used by the new site."""
    host = host.lower().rstrip(".")
    stack = []
    for fields, mark in dump_directives(dump, main, owned):
        if mark == "{":
            stack.append(fields[0] if fields else "")
            if stack == ["http", "server"]:
                names, listens = [], []
        elif mark == "}":
            if stack == ["http", "server"] and (any(listens) if listens else 80 in ports):
                if any(server_name_matches(name, host) for name in names):
                    return True
            if stack:
                stack.pop()
        elif stack == ["http", "server"]:
            if fields[:1] == ["server_name"]:
                names.extend(fields[1:])
            if fields[:1] == ["listen"] and len(fields) >= 2:
                if fields[1].startswith("unix:") or {"udp", "quic"}.intersection(fields[2:]):
                    listens.append(False)
                    continue
                _, port = listener_endpoint(fields[1])
                start, _, end = port.partition("-")
                listens.append(not start.isdecimal() or any(int(start) <= p <= int(end or start) for p in ports))
    return False


def http_listener_conflicts(dump, owned=None, main=None):
    """Report only socket facts, never sibling config text or certificate paths."""
    stack, wildcard, defaults, conflicts = [], set(), set(), {}
    has_listen = False
    for fields, mark in dump_directives(dump, main, owned):
        if mark == "{":
            stack.append(fields[0] if fields else "")
            if stack == ["http", "server"]:
                has_listen = False
        elif mark == "}":
            if stack == ["http", "server"] and not has_listen:
                wildcard.add("0.0.0.0")
            if stack:
                stack.pop()
        elif (len(stack) == 2 and stack[0] in ("http", "stream", "mail") and stack[1] == "server"
              and fields[:1] == ["listen"] and len(fields) >= 2):
            has_listen = True
            if "udp" in fields[2:] or "quic" in fields[2:]:
                continue
            endpoint = fields[1]
            if endpoint.startswith("unix:"):
                continue
            address, port = listener_endpoint(endpoint)
            start, _, end = port.partition("-")
            if start.isdecimal() and not int(start) <= 80 <= int(end or start):
                continue
            family = "::" if address.startswith("[") else "0.0.0.0"
            if family == "::":
                address = f"[{ipaddress.IPv6Address(address[1:-1])}]"
            if stack[0] != "http":
                conflicts[family] = "non-http"
                if "ipv6only=off" in fields[2:]:
                    conflicts["0.0.0.0"] = "non-http"
            elif {"ssl", "proxy_protocol", "http2", "ipv6only=off"}.intersection(fields[2:]):
                conflicts[family] = "socket-options"
                if "ipv6only=off" in fields[2:]:
                    conflicts["0.0.0.0"] = "socket-options"
            elif address not in ("*", "0.0.0.0", "[::]"):
                conflicts.setdefault(family, "address-specific")
            else:
                wildcard.add(family)
                if {"default", "default_server"}.intersection(fields[2:]):
                    defaults.add(family)
    for family in wildcard - defaults:
        conflicts.setdefault(family, "implicit-default")
    return conflicts


def native_dump(dump):
    """Validate nginx -T boundaries by byte length, without reading sibling files.

    Nginx emits each file verbatim followed by one extra newline. A copied
    '# configuration file ...:' comment in a body must not become an include.
    """
    header = re.compile(rb"(?m)^# configuration file (/[^\n]+):\n")
    position, parts = 0, []
    while position < len(dump):
        marker = header.match(dump, position)
        if not marker:
            raise ValueError("Invalid configuration boundary")
        end = marker.end() + os.stat(marker[1]).st_size
        if dump[end:end+1] != b"\n":
            raise ValueError("Configuration changed during inspection")
        parts.append(marker[0])
        parts.append(header.sub(b"# copied configuration comment\n", dump[marker.end():end+1]))
        position = end + 1
    return b"".join(parts)


def checked_service_configuration(argv, include=None, *, new_host=None, ports=(80, 443),
                                  exclude_owned=False, runner=subprocess.run, parse_dump=native_dump):
    """Check the full observed native configuration and the exact include.

    The complete nginx -T output stays local; unrelated vhosts can contain
    private values. Syntax success or an include on disk is not activation.
    A host claim observation requires shared_configuration_verified.
    """
    claim = {} if new_host is None else {"host_claimed": False}
    argv = native_nginx_argv(argv)
    try:
        # Keep native syntax diagnostics so the root is available even with -g includes.
        flags = []
        options = iter(argv)
        for option in options:
            if option != "-q":
                flags.append(option)
                if option in ("-p", "-c", "-g", "-e"):
                    flags.append(next(options))
        result = runner([*flags, "-T"], capture_output=True, check=False)
    except OSError:
        return {**claim, "state": "check-unavailable", "include_loaded": False,
                "shared_configuration_verified": False, "activation_verified": False}
    observation = configuration_observation(result)
    if observation["state"] == "candidate-config-verified":
        try:
            result.stdout = parse_dump(result.stdout)
        except (OSError, ValueError):
            return {**claim, **observation, "state": "configuration-changed", "include_loaded": False,
                    "activation_verified": False}
    main = next((os.fsdecode(line[len(b"# configuration file "):-1])
                 for line in (result.stdout or b"").splitlines()
                 if line.startswith(b"# configuration file /") and line.endswith(b":")), None)
    root = re.search(rb"(?m)^nginx: the configuration file (/[^\n]+) syntax is ok$", result.stderr or b"")
    if root:
        main = os.fsdecode(root[1])
    loaded = None
    if include is not None:
        expected = os.fsencode(str(Path(include).absolute()))
        loaded = any(line == b"# configuration file " + expected + b":"
                     for line in (result.stdout or b"").splitlines())
        if not loaded and observation["state"] == "candidate-config-verified":
            observation["state"] = "candidate-include-not-loaded"
    verified = observation["state"] == "candidate-config-verified" and loaded is not False
    if verified and new_host is not None:
        hosts = [new_host] if isinstance(new_host, str) else new_host
        claim["host_claimed"] = any(http_host_claimed(result.stdout or b"", host, main, ports=ports,
                                                     owned=include if exclude_owned else None)
                                    for host in hosts)
    return {**claim, **observation,
            "http_conflicts": http_listener_conflicts(result.stdout or b"", include, main) if verified else {},
            "main_config": main, "include_loaded": loaded, "shared_configuration_verified": verified,
            "activation_verified": False}


def native_service_state(unit, *, runner=subprocess.run):
    """Read the actual native unit identity and activation/boot state."""
    result = runner(["systemctl", "show", unit, "-p", "Id", "-p", "LoadState",
                     "-p", "ActiveState", "-p", "UnitFileState"],
                    capture_output=True, check=False)
    require(result.returncode == 0, "Cannot observe selected native service state")
    values = dict(line.split("=", 1) for line in result.stdout.decode().splitlines() if "=" in line)
    require(values.get("LoadState") == "loaded" and values.get("Id") and
            values.get("ActiveState") and values.get("UnitFileState"),
            "Selected native service is not loaded with observable lifecycle state")
    return {"unit": values["Id"], "active": values["ActiveState"],
            "enabled": values["UnitFileState"]}


def unit_process_snapshot(unit, *, cgroups=Path("/sys/fs/cgroup"), proc=Path("/proc"),
                          runner=subprocess.run):
    """Observe all processes in the selected native service cgroup.

    Include descendants and process start times, so a worker replacement
    cannot be mistaken for a stable complete inventory. This does not infer
    ownership of listeners outside the selected systemd unit.
    """
    args = ["systemctl", "show", unit, "-p", "MainPID", "-p", "ControlGroup",
            "-p", "InvocationID", "-p", "ActiveState"]
    try:
        result = runner(args, capture_output=True, check=False)
        if result.returncode:
            return None
        values = dict(line.split("=", 1) for line in result.stdout.decode().splitlines() if "=" in line)
        main = int(values["MainPID"])
        group = values["ControlGroup"]
        relative = Path(group.lstrip("/"))
        if (values["ActiveState"] != "active" or main <= 0 or
                not group.startswith("/") or not relative.parts or ".." in relative.parts):
            return None
        directory = cgroups / relative
        if not directory.is_dir() or directory.resolve() != directory:
            return None
        pids = set()
        def failure(error):
            raise error
        for parent, _, files in os.walk(directory, onerror=failure):
            if "cgroup.procs" not in files:
                return None
            pids.update(map(int, (Path(parent) / "cgroup.procs").read_text().split()))
        if main not in pids:
            return None
        identities = {}
        for pid in pids:
            # /proc stat comm may itself contain spaces or parentheses.
            record = (proc / str(pid) / "stat").read_text()
            identities[pid] = int(record.rsplit(")", 1)[1].split()[19])
        return {"main_pid": main, "cgroup": group, "invocation": values["InvocationID"],
                "processes": identities}
    except (OSError, ValueError, KeyError, IndexError, TypeError):
        return None


def service_reader_observation(publication, unit, *, snapshot=unit_process_snapshot,
                               observe=reader_lease_observation):
    before = snapshot(unit)
    if before is None:
        return {"state": "service-inventory-unverified", "unit": unit,
                "complete_inventory_verified": False}
    roots = publication_roots(publication)
    observations = [observe(root, before["processes"]) for root in roots]
    readers = observations[0] if len(roots) == 1 else {"publications": observations}
    after = snapshot(unit)
    if before != after:
        return {**readers, "state": "service-inventory-changed", "unit": unit,
                "complete_inventory_verified": False}
    verified = all(result["state"] == "selected-readers-observed" for result in observations)
    if verified:
        try:
            for path, result in zip(roots, observations):
                root = Path(path).lstat()
                if result["root"] != {"device": root.st_dev, "inode": root.st_ino}:
                    verified = False
                    break
        except OSError:
            verified = False
    return {**readers, "state": "unit-readers-observed" if verified else "reader-enrollment-unverified",
            "unit": unit, "main_pid": before["main_pid"], "invocation": before["invocation"],
            "complete_inventory_verified": verified, "inventory_scope": "selected-systemd-unit"}


def adapter_observation(profile, manifest=None):
    """Compare the adapter with an already admitted artifact manifest.

    The manifest alone is not an authenticity proof. Report owner/control
    separately from content identity. A privileged host must use a reviewed
    operator-owned adapter, not mutable runtime-owned scripts.
    """
    profile = Path(profile).absolute()
    entries = []
    for name, component in (("publication.js", "profiles/nginx/publication.js"),
                            ("static-location.conf", "profiles/nginx/static-location.conf"),
                            ("installer-ingress.py", "scripts/installer-ingress.py")):
        path = profile / name
        expected = (manifest or {}).get("files", {}).get(component)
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
    missing_njs = any(b'unknown directive "js_import"' in line or
                      b'unknown directive "js_var"' in line or b'unknown directive "js_content"' in line
                      for line in diagnostics)
    # Only native hostname and socket syntax may survive rollback, never raw diagnostics.
    duplicates = sorted({os.fsdecode(name + b" on " + endpoint)
                         for name, endpoint in re.findall(
                             rb'conflicting server name "([a-z0-9.*_:\[\]-]+)" on ([0-9a-f.:\[\]]+), ignored',
                             (result.stderr or b"").lower())})
    return {"state": state, "exit_code": result.returncode, "duplicate_listeners": duplicates,
            "ignored_server_name": ignored_server, "njs_unavailable": missing_njs,
            "shared_configuration_verified": False}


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
         *, expected_dns=(), ca_file=None, reader_pids=(), nginx=None, module=None, manifest=None,
         service_unit=None, include=None):
    """Review direct ingress prerequisites without changing a host."""
    addresses = sorted({str(ipaddress.ip_address(value)) for value in listen_addresses})
    require(addresses, "Select observed ingress listen addresses")
    origins = sorted(binding_groups(bindings))
    dns = [resolve_origin(host, port, expected_dns) for host, port in origins]
    ports = {p for _, p in origins}
    if redirect_hosts(origins):
        ports.add(80)
    listeners = [listen_observation(address, port)
                 for address in addresses for port in sorted(ports)]
    certificates_review = []
    for host in sorted({h for h, _ in origins}):
        material = certificates.get(host)
        certificates_review.append(certificate_observation(host, *material, ca_file=ca_file)
                                   if material else {"host": host, "state": "not-provided"})
    # Distinguish a usable existing certificate from an absent or unverified
    # one. Leave issuance and the actual shared-service review to the owner.
    config = None
    if all(item["state"] == "verified" for item in certificates_review):
        config = render(bindings, backend_port, publication, profile, certificates, addresses,
                        gzip_static=gzip_static_available(nginx))
    config_check = check_rendered_configuration(config, nginx, module) if config and nginx else {"state": "not-checked", "shared_configuration_verified": False}
    service = None
    if service_unit is not None:
        # The complete command may contain operator-private configuration.
        # Return native service identity and safe observations, not argv.
        start = unit_start_observation(service_unit)
        command = native_nginx_argv(start["argv"], publication, Path(profile) / "installer-ingress.py")
        service = {"unit": service_unit, "executable": command[0],
                   "configuration": checked_service_configuration(command, include),
                   "reader_lease": service_reader_observation(publication, service_unit)}
    return {"host_effects": False, "dns": dns, "listeners": listeners,
            "certificates": certificates_review, "configuration": config,
            "reader_lease": reader_lease_observation(publication, reader_pids),
            "adapter": adapter_observation(profile, manifest),
            "candidate_configuration_check": config_check,
            "native_service": service,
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


def probe_connection(url, *, connect_address=None, context=None, timeout=10):
    """Create a connection to the reviewed origin without redirects or credentials.

    No credentials, redirects, cookie reuse or login attempts. An explicitly
    selected connection address permits an isolated TLS fixture with real SNI
    and certificate name checking. The ordinary path uses system DNS/trust.
    """
    parts = urlsplit(url)
    require(parts.scheme in ("http", "https") and parts.hostname
            and parts.username is None and parts.password is None
            and not parts.query and not parts.fragment,
            "Expected a canonical HTTP(S) address")
    port = parts.port if parts.port is not None else (443 if parts.scheme == "https" else 80)
    require(port > 0, "Select a usable HTTP port")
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
    return parts, connection, context


def probe_management(url, *, scope="site", connect_address=None, context=None, timeout=10):
    """Verify the actual unauthenticated management page, not login."""
    require(scope in ("site", "control"), "Expected site or Control management")
    parts, connection, context = probe_connection(url, connect_address=connect_address, context=context, timeout=timeout)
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
                or props.get("scope") != scope or props.get("screen") != "login"):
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


def probe_publication(url, *, connect_address=None, context=None, timeout=10, preview=False):
    """Observe the public adapter at the exact URL, not published content identity."""
    parts, connection, context = probe_connection(url, connect_address=connect_address,
                                                   context=context, timeout=timeout)
    result = {"state": "unverified", "http_status": None, "tls_verified": False}
    try:
        # No real ticket is needed. A valid-shaped, unissued token should
        # reach the preview handler, not a public 404 or a management login.
        path = "/p/" + "0" * 64 + "/" if preview else parts.path or "/"
        connection.request("GET", path, headers={"Host": parts.netloc, "Connection": "close"})
        response = connection.getresponse()
        result["http_status"] = response.status
        result["tls_verified"] = (parts.scheme == "https" and context.verify_mode == ssl.CERT_REQUIRED
                                  and context.check_hostname)
        if preview:
            private = (response.status == 410 and response.getheader("Cache-Control") == "private, no-store"
                       and response.getheader("Set-Cookie") is None)
            return {**result, "state": "preview-route-observed" if private else "unexpected-preview-response"}
        headers = (response.getheader("X-Content-Type-Options") == "nosniff" and
                   response.getheader("Cache-Control") == "no-cache")
        if headers and (200 <= response.status < 400 or response.status in (404, 410)):
            return {**result, "state": "public-route-observed"}
        return {**result, "state": "unexpected-public-response"}
    except ssl.SSLError:
        return {**result, "state": "tls-unverified"}
    except (OSError, http.client.HTTPException):
        return {**result, "state": "unreachable"}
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
    preview.add_argument("--systemd-unit", help="observe the selected native Nginx service and its reader group")
    preview.add_argument("--include", type=Path, help="exact include expected in the selected native configuration")
    probe = commands.add_parser("probe-management", help="observe the actual guest management page, not login")
    probe.add_argument("url")
    control = commands.add_parser("probe-control", help="observe the actual Control guest page, not login")
    control.add_argument("url")
    public = commands.add_parser("probe-publication", help="observe the public adapter response, not content identity")
    public.add_argument("url")
    commands.add_parser("probe-preview", help="check the isolated preview route without a ticket").add_argument("url")
    start = commands.add_parser("reader-start", help="start the selected native serving process with shared directory leases")
    start.add_argument("--also-publication", type=Path, action="append", default=[],
                       help="additional served publication root to lease (repeat before the primary root)")
    start.add_argument("publication", type=Path)
    start.add_argument("argv", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    try:
        if args.command == "reader-start":
            argv = args.argv[1:] if args.argv[:1] == ["--"] else args.argv
            reader_start([args.publication, *args.also_publication], argv)
            return
        if args.command == "plan":
            result = plan(json.loads(args.bindings.read_text()), args.backend_port,
                          args.publication, args.profile,
                          {host: (cert, key) for host, cert, key in args.certificate},
                          args.listen, expected_dns=args.expected_dns, ca_file=args.ca_file,
                          reader_pids=args.reader_pid, nginx=args.nginx, module=args.njs_module,
                          manifest=json.loads(args.manifest.read_text()) if args.manifest else None,
                          service_unit=args.systemd_unit, include=args.include)
        elif args.command in ("probe-publication", "probe-preview"):
            result = probe_publication(args.url, preview=args.command == "probe-preview")
        else:
            result = probe_management(args.url, scope="control" if args.command == "probe-control" else "site")
        print(json.dumps(result, sort_keys=True, indent=2))
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise SystemExit(f"AChrix ingress: {exc}") from None


if __name__ == "__main__":
    main()
