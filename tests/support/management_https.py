# SPDX-License-Identifier: MPL-2.0
"""Ordinary TLS client journey, only for the disposable shell fixture."""
import http.cookiejar
import json
import os
import pathlib
import ssl
import statistics
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

mode = sys.argv[1]
root = pathlib.Path(os.environ["TLS_FIXTURE_DIR"])
a = os.environ["MANAGEMENT_URL"]
b = a + "/team"
control = os.environ["CONTROL_URL"]
public = os.environ["PUBLIC_URL"]
jar = http.cookiejar.MozillaCookieJar(root / "client.cookies")
if mode == "after":
    jar.load(ignore_discard=True)
client = urllib.request.build_opener(
    urllib.request.ProxyHandler({}),
    urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=root / "cert.pem")),
    urllib.request.HTTPCookieProcessor(jar),
)


def call(url, expected, data=None, token_path=None):
    headers = {"Accept": "application/json"}
    if token_path is not None:
        token = next(c for c in jar if c.name == "XSRF-TOKEN" and c.path == token_path
                     and c.domain == ("127.0.0.1" if url.startswith(control) else "localhost.local"))
        headers["X-XSRF-TOKEN"] = urllib.parse.unquote(token.value)
    payload = None
    if data is not None:
        payload = json.dumps(data).encode()
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(url, data=payload, headers=headers)
    try:
        with client.open(request, timeout=10) as response:
            status, body = response.status, response.read().decode()
    except urllib.error.HTTPError as response:
        status, body = response.code, response.read().decode()
    assert status == expected, f"Unexpected HTTP status {status}, expected {expected} at {url}"
    return body


def who(base, scope, suffix):
    assert call(base + "/who", 200) == f"{scope}:1:owner:{suffix}"


scopes = [
    (a, "site:" + os.environ["SITE_A"], "/", "synthetic-local-a-password", "true:true"),
    (b, "site:" + os.environ["SITE_B"], "/team", "synthetic-local-b-password", "true:false"),
    (control, "control", "/control", "synthetic-control-password", "true:true"),
]
if mode == "before":
    for base, scope, path, password, suffix in scopes:
        assert call(base + "/probe", 200).startswith(scope + ":")
        login = {"login": "owner", "password": password}
        call(base + "/login/local", 403, login)
        assert call(base + "/login/local", 200, login, path) == "1:owner"
        who(base, scope, suffix)
    assert call(public + "/asset.txt", 200).strip() == "asset A"
    assert call(public + "/news/asset.txt", 200).strip() == "asset B"
    assert call(a + "/asset.txt", 200).strip() == "public fixture"
    jar.save(ignore_discard=True)
    print("PASS: trusted test CA, actual reverse proxy, native token fallback, nested scopes and separate static roots")
elif mode == "after":
    samples = []
    for base, scope, path, _, suffix in scopes:
        for _ in range(10):
            started = time.perf_counter()
            who(base, scope, suffix)
            samples.append((time.perf_counter() - started) * 1000)
    call(b + "/logout", 200, {}, "/team")
    call(b + "/who", 401)
    who(a, scopes[0][1], scopes[0][4])
    who(control, scopes[2][1], scopes[2][4])
    print(f"PASS: actual process restart retained three sessions; {len(samples)} sequential HTTPS reads, median {statistics.median(samples):.1f} ms, max {max(samples):.1f} ms")
else:
    raise SystemExit("Unknown fixture mode")
