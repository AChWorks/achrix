#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Render a reviewed single-site direct HTTPS profile, without host effects.

Use the exact native binding preview, matching publication adapter, existing
TLS material and observed listen addresses. This does not enroll a live Nginx
master, provision certificates, or activate a shared host configuration.
"""
import ipaddress
import re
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
    return value.hostname, value.port or 443, path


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
