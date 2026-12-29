#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Disposable independently owned destination, using the actual packaged host adapter.

Only called by check-site-capture.sh with its synthetic sites, addresses and DBs.
Nginx TLS activation is an operator-owned fixture, not an automatic DNS or proxy installer.
"""
import fcntl
import http.client
from http.cookies import SimpleCookie
import importlib.util
import json
import os
from pathlib import Path
import re
import socket
import ssl
import subprocess
import sys
import time
from urllib.parse import urlsplit
import uuid

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("checks", Path(__file__).with_name("check-host-lifecycle.py"))
checks = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checks)
host = checks.host
check, command, query, digest = checks.check, checks.command, checks.query, checks.digest
invoke, free_port = checks.invoke, checks.free_port

MANAGE = "https://manage-transfer.example.test"
PUBLIC = "https://exec-transfer.example.test"
PREVIEW = "https://exec-preview.example.test"
OLD = "https://exec-source.example.test"
SIBLING = "https://transfer.example.test"


def request(port, url, cookies=None, payload=None, headers=None, context=None):
    address = urlsplit(url)
    values = {"Host": address.netloc}
    if context is None:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=8)
        values.update({"X-Forwarded-Proto": "https", "X-Forwarded-Host": address.netloc,
                       "X-Forwarded-For": "127.0.0.1"})
    else:
        # Connect to the disposable port but perform actual TLS validation
        # using the configured hostname as SNI and Host.
        class FixtureHTTPS(http.client.HTTPSConnection):
            def connect(self):
                self.sock = context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=8),
                                                server_hostname=address.hostname)
        conn = FixtureHTTPS(address.hostname, context=context, timeout=8)
    if cookies:
        values["Cookie"] = "; ".join(f"{key}={value}" for key, value in cookies.items())
    if payload is not None:
        values["Content-Type"] = "application/json"
    values.update(headers or {})
    path = address.path or "/"
    if address.query:
        path += "?" + address.query
    try:
        conn.request("POST" if payload is not None else "GET", path,
                     body=json.dumps(payload) if payload is not None else None, headers=values)
        response = conn.getresponse()
        if cookies is not None:
            for name, value in response.getheaders():
                if name.lower() == "set-cookie":
                    parsed = SimpleCookie()
                    parsed.load(value)
                    for key, item in parsed.items():
                        cookies[key] = item.coded_value
        return response.status, response.read(), response.headers
    finally:
        conn.close()


def page(port, address, cookies, context=None):
    code, body, _ = request(port, address, cookies, context=context)
    check(code == 200, f"Native management {address}: HTTP {code}")
    match = re.search(rb'<script data-page="app" type="application/json">(.*?)</script>', body, re.S)
    check(match is not None, "Expected actual native management page")
    return json.loads(match.group(1))


def sign_in(port, address, login, password, context=None):
    cookies = {}
    guest = page(port, address, cookies, context)
    props = guest["props"]
    check(props["screen"] == "login", "Expected guest management")
    headers = {"X-CSRF-TOKEN": props["csrf"], "X-Inertia": "true", "X-Inertia-Version": guest["version"],
               "Origin": MANAGE, "Referer": address}
    code, _, _ = request(port, props["navigation"]["sign_in"], cookies,
                         {"login": login, "password": password, "namespace": "local"}, headers, context)
    check(code in (302, 303), f"Native login HTTP {code}")
    check(page(port, address, cookies, context)["props"]["actor"]["login"] == login, "Actual destination login")
    return cookies


def run_fixture(mode, bundle, sha, site):
    check(os.environ.get("ACHRIX_TEST_POSTGRES") == "1", "Disposable PostgreSQL only")
    prefix = os.environ["FIXTURE_PREFIX"]
    check(re.fullmatch(r"achrixt_[0-9a-f]{12}", prefix), "Fixture database prefix")
    root = Path(os.environ["CAPTURE_PROOF"]).resolve(strict=True)
    dest = root / "destination"
    topology = Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).resolve(strict=True)
    config = json.loads(topology.read_text())
    installation = config["installation_id"]
    check(installation == "40000000-0000-4000-8000-000000000001" and
          site == os.environ["CAPTURE_EXECUTABLE_ID"], "Exact independent fixture destination")
    candidate = Path(os.environ["ACHRIX_TEST_HOST_ARTIFACT"]).resolve(strict=True)
    admitted = Path(os.environ["ACHRIX_TEST_ARTIFACT_ROOT"]).resolve(strict=True)
    helper = admitted / "scripts/host-lifecycle.py"
    work = root / ("managed-" + mode)
    work.mkdir(mode=0o700)
    environment = work / "runtime.env"
    values = {"APP_ENV": "local", "APP_DEBUG": "false", "APP_KEY": os.environ["APP_KEY"],
              "BCRYPT_ROUNDS": "4", "SESSION_COOKIE": "achrix_session", "SESSION_ENCRYPT": "true",
              "PATH": os.environ["PATH"]}
    if os.environ.get("LD_LIBRARY_PATH"):
        values["LD_LIBRARY_PATH"] = os.environ["LD_LIBRARY_PATH"]
    environment.write_text("".join(f"{key}={value}\n" for key, value in values.items()))
    environment.chmod(0o600)
    install = work / "host"
    unit = f"achrix-{installation}.service"
    maintenance = unit.removesuffix(".service") + "-maintenance.service"
    check(host.unit_state(unit)["LoadState"] == "not-found", "Destination unit already owned")
    port = free_port()
    other_dbs = [os.environ["CAPTURE_NEW_SITE"], os.environ["CAPTURE_NEW_UNPUBLISHED"]]
    other_roots = [dest / name for name in ("private", "publication", "unpublished")]
    before = [checks.snapshot_database(db) for db in other_dbs]
    files = checks.snapshot_files(other_roots)
    try:
        invoke(helper, install, "configure", "--topology", topology, "--environment", environment,
               "--port", port, "--health-host", "manage-transfer.example.test")
        invoke(helper, install, "apply", *checks.artifact_args(candidate), "--yes")
        if mode == "restore":
            qualify_restore(helper, install, port, unit, root, dest, bundle, sha, site)
        else:
            qualify_ingress(helper, install, port, unit, root, dest, work, admitted)
        check(before == [checks.snapshot_database(db) for db in other_dbs],
              "Other destination site tables and sequences unchanged")
        check(files == checks.snapshot_files(other_roots), "Other destination roots unchanged")
        invoke(helper, install, "remove", "--yes")
        check(host.unit_state(unit)["LoadState"] == "not-found", "Exact destination fixture service removed")
    finally:
        state = host.unit_state(maintenance)
        if state.get("MainPID", "0") != "0":
            command("systemctl", "--user", "stop", maintenance)
        state = host.unit_state(unit)
        if state.get("FragmentPath") and Path(state["FragmentPath"]).resolve() == install / unit:
            command("systemctl", "--user", "stop", unit)
            command("systemctl", "--user", "disable", unit)
            command("systemctl", "--user", "daemon-reload")


def qualify_restore(helper, install, port, unit, root, dest, bundle, sha, site):
    db = os.environ["CAPTURE_NEW_EXECUTABLE"]
    control = os.environ["CAPTURE_NEW_CONTROL"]
    sibling_address = MANAGE + "/ops"
    cookies = sign_in(port, sibling_address, "owner", "synthetic-local-a-password")
    for missing in (False, True):
        pid = host.unit_state(unit)["MainPID"]
        args = ("restore", "--site", site, "--bundle", bundle, "--sha256", sha, "--operation-id", str(uuid.uuid4()))
        plan = json.loads(invoke(helper, install, *args, "--plan", capture=True))
        check(plan["review"]["phase"] == "empty" and plan["resume_service"], "Review exact empty destination and drain")
        check(query(db, "SELECT to_regclass('achrix_ownership') IS NULL") == "t"
              and host.unit_state(unit)["MainPID"] == pid, "No restore or service effect from review")
        invoke(helper, install, *args, "--expected-review", "0" * 64, "--yes", failure="Restore review changed")
        check(host.unit_state(unit)["MainPID"] == pid, "Stale review preserves service")
        pending = install / "transition.json"
        last = install / "last-transition.json"
        # Model a retained prepared intent with no native effects. Cancel
        # through the owning adapter and verify prior service intent.
        with host.Installation(install).locked():
            owned = host.Installation(install).load()
            record = {key: plan[key] for key in ("kind", "operation_id", "site", "bundle", "sha256", "resume_service", "review", "phase")}
            record.update(candidate=owned.active(), configuration=owned.configuration_identity())
            host.write_json(pending, record)
            owned.stop()
        unavailable = bundle.with_suffix(".unavailable")
        if missing:
            bundle.rename(unavailable)
        try:
            invoke(helper, install, *args, "--cancel")
        finally:
            if missing:
                unavailable.rename(bundle)
        check(host.read_json(last)["phase"] == "cancelled"
              and query(db, "SELECT to_regclass('achrix_ownership') IS NULL") == "t",
              "Pre-import exact cancellation retains empty target")
        check(page(port, sibling_address, cookies)["props"]["actor"]["login"] == "owner", "Sibling session retained")
        print(f"PASS: drained restore cancellation, missing bundle={missing}, sibling session retained")
    args = (*args[:-1], str(uuid.uuid4()))
    if os.environ.get("ACHRIX_TEST_WEB_RESTORE") == "1":
        context_site = os.environ["SITE_A"]
        operation, task = args[-1], str(uuid.uuid4())
        actor = int(page(port, sibling_address, cookies)["props"]["actor"]["id"])
        credential = query(os.environ["CAPTURE_NEW_SITE"], f"SELECT local_credential_id FROM accounts WHERE id={actor}")
        principal = {"scope": "site:" + context_site, "account": actor, "credential": str(uuid.UUID(credential))}
        enrollment = install / "web-operations.json"
        host.write_json(enrollment, {"installation": "40000000-0000-4000-8000-000000000001", "tasks": [{
            "id": task, "kind": "restore", "principal": principal, "context_site": context_site,
            "target_site": site, "bundle": str(bundle), "sha256": sha}]})
        enrollment.chmod(0o600)
        worker = unit.removesuffix(".service") + "-web-operation.service"
        def post(action, intent, disconnect=False):
            props = page(port, sibling_address, cookies)["props"]
            ctx = props["editorial_context"]
            headers = {"X-CSRF-TOKEN": props["csrf"], "Accept": "application/json",
                       "Origin": MANAGE, "Referer": sibling_address,
                       "X-AChrix-Workspace-Actor": ctx["actor_key"], "X-AChrix-Workspace-Site": ctx["site"]}
            try:
                status, data, _ = request(port, sibling_address + "?action=host-operation-" + action, cookies,
                    {"draft_json": json.dumps(intent)}, headers)
                return status, json.loads(data) if status == 200 else None
            except (OSError, http.client.HTTPException):
                if disconnect:
                    return None, None
                raise
        try:
            intent = {"task": task, "operation_id": operation}
            status, review = post("review", intent)
            check(status == 200 and review["site"] == site and review["bundle_sha256"] == sha
                  and review["source_installation"] != review["installation"], f"Exact reviewed independent source and target: {status}, {review}")
            check(query(db, "SELECT to_regclass('achrix_ownership') IS NULL") == "t", "Web review has no restore effect")
            status, _ = post("apply", {**intent, "review_digest": "0"*64})
            check(status == 409 and query(db, "SELECT to_regclass('achrix_ownership') IS NULL") == "t",
                  "Web stale restore review has no effect")
            status, _ = post("apply", {**intent, "review_digest": review["review_digest"]}, disconnect=True)
            check(status in (200, None), f"Actual web restore admission: {status}")
            checks.wait_web_receipt(install, operation)
            current = page(port, sibling_address + "?view=operations", cookies)["props"]["operations"]["host"]
            check(current["latest"]["operation_id"] == operation and current["latest"]["phase"] == "verified"
                  and current["latest"]["site"] == site, "Actual verified restore receipt through same enrolled site")
            status, replay = post("review", intent)
            check(status == 200 and replay["phase"] == "verified" and replay["bundle_sha256"] == sha,
                  "Exact enrolled restore reentry without duplicate import")
            print("PASS: actual web restore to independent empty target, exact bundle and scope, stale review refusal, detached native operation and receipt replay")
        finally:
            enrollment.unlink(missing_ok=True)
            if host.unit_state(worker)["ActiveState"] in ("active", "activating"):
                command("systemctl", "--user", "stop", worker)
    else:
        plan = json.loads(invoke(helper, install, *args, "--plan", capture=True))
        invoke(helper, install, *args, "--expected-review", plan["review"]["review_digest"], "--yes")
    result = host.read_json(last)
    check(result["phase"] == "verified" and result["result"]["recovered_from"] == "empty"
          and query(control, f"SELECT count(*) FROM sites WHERE id='{site}'") == "0",
          "Actual managed independent restore verified without registration")
    check(page(port, sibling_address, cookies)["props"]["actor"]["login"] == "owner", "Sibling session survives restore")
    pid = host.unit_state(unit)["MainPID"]
    before = checks.snapshot_database(db)
    files = checks.snapshot_files([dest / "executable-private", dest / "executable-publication"])
    invoke(helper, install, *args, "--yes")
    check(host.unit_state(unit)["MainPID"] == pid, "Completed restore receipt does not restart")
    check(before == checks.snapshot_database(db), "Replay retained authoritative rows")
    # Model the database-committed acknowledgement boundary using the
    # actual imported database and owned roots, not a second import.
    with host.Installation(install).locked():
        owned = host.Installation(install).load()
        receipt = host.read_json(last)
        receipt.pop("result")
        receipt.pop("outcome")
        receipt["phase"] = "restoring"
        host.write_json(pending, receipt)
        owned.stop()
    query(db, f"UPDATE public.site_enrollments SET restore_verified=false WHERE site_id='{site}' AND restore_sha256='{sha}'")
    invoke(helper, install, *args, "--cancel", failure="Restore has committed")
    check(host.unit_state(unit)["MainPID"] == "0", "Committed restore is not undone")
    invoke(helper, install, *args, "--yes")
    recovered = host.read_json(last)
    check(recovered["phase"] == "verified" and recovered["result"]["recovered_from"] == "database_committed",
          "Exact native committed restore recovery")
    check(before == checks.snapshot_database(db) and files == checks.snapshot_files(
        [dest / "executable-private", dest / "executable-publication"]), "Same restored rows and file inodes")
    check(page(port, sibling_address, cookies)["props"]["actor"]["login"] == "owner", "Other site login after recovery")
    print("PASS: real managed independent restore, reviewed empty target, cancellation before import, exact committed recovery, no registration and retained sibling session")


def qualify_ingress(helper, install, backend, unit, root, dest, work, admitted):
    nginx = Path(os.environ["ACHRIX_TEST_NGINX"]).resolve(strict=True)
    module = Path(os.environ["ACHRIX_TEST_NJS_MODULE"]).resolve(strict=True)
    profile = admitted / "profiles/nginx"
    tls_port = free_port()
    key, cert = work / "key.pem", work / "cert.pem"
    names = [urlsplit(value).hostname for value in (MANAGE, PUBLIC, PREVIEW, OLD, SIBLING)]
    command("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            "-subj", "/CN=" + names[0], "-addext", "subjectAltName=" + ",".join("DNS:" + n for n in names),
            "-keyout", key, "-out", cert)
    context = ssl.create_default_context(cafile=str(cert))
    conf = work / "nginx.conf"
    body = work / "body"
    body.mkdir()
    roots = [dest / "publication", dest / "executable-publication", root / "executable-source/publication"]
    fds = []
    process = None

    def static(root):
        return f'''location / {{
            set $achrix_publication_root "{root}";
            js_content achrix.serve;
        }}
        include "{profile / 'static-location.conf'}";'''

    def proxy():
        return f'''location / {{
            proxy_pass http://127.0.0.1:{backend};
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host $http_host;
            proxy_set_header X-Forwarded-Host $http_host;
            proxy_set_header X-Forwarded-Proto $scheme;
            proxy_set_header X-Forwarded-For $remote_addr;
        }}'''

    def server(name, locations):
        return f"server {{ listen 127.0.0.1:{tls_port} ssl; server_name {urlsplit(name).hostname}; {locations} }}"

    def configuration(management, public=False, redirect=False):
        blocked = "" if management else "location = /exec { return 404; } location ^~ /exec/ { return 404; }"
        sibling = "location = /relocated/sibling { return 404; } location ^~ /relocated/sibling/ { return 404; }"
        old_redirect = ""
        if redirect:
            old_redirect = f"""location = /second/active {{ return 308 {PUBLIC}/moved/active; }}
                location = /second/formerly {{ return 308 {PUBLIC}/moved/active; }}"""
        hidden = "location / { return 404; }"
        return f'''load_module "{module}";
daemon off;
master_process on;
worker_processes 2;
pid "{work / 'nginx.pid'}";
error_log "{work / 'nginx.log'}" info;
lock_file "{work / 'lock'}";
events {{ worker_connections 128; }}
http {{
    access_log off;
    client_body_temp_path "{body}";
    proxy_temp_path "{body}";
    fastcgi_temp_path "{body}";
    uwsgi_temp_path "{body}";
    scgi_temp_path "{body}";
    ssl_certificate "{cert}";
    ssl_certificate_key "{key}";
    js_import achrix from "{profile / 'publication.js'}";
    {server(MANAGE, blocked + proxy())}
    {server(PUBLIC, static(roots[1]) if public else hidden)}
    {server(PREVIEW, proxy() if management else hidden)}
    {server(SIBLING, sibling + static(roots[0]))}
    {server(OLD, old_redirect + static(roots[2]))}
}}
'''

    def get(url, expected=None, cookies=None):
        code, data, headers = request(tls_port, url, cookies, context=context)
        if expected is not None:
            check(code == expected, f"Actual TLS {url}: HTTP {code}, expected {expected}")
        return code, data, headers

    staged = work / "candidate.conf"

    def reload_config(value):
        host.write_atomic(staged, value.encode())
        command(nginx, "-p", work, "-c", staged, "-t")
        os.replace(staged, conf)
        host.sync_dir(work)
        command(nginx, "-p", work, "-c", conf, "-s", "reload")

    try:
        for path in roots:
            fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
            fcntl.flock(fd, fcntl.LOCK_SH)
            fds.append(fd)
        conf.write_text(configuration(False))
        command(nginx, "-p", work, "-c", conf, "-t")
        process = subprocess.Popen([str(x) for x in (nginx, "-p", work, "-c", conf)], pass_fds=fds)
        def ready():
            try:
                return get(SIBLING + "/relocated/transfer-active")[0] == 200
            except OSError:
                return False
        checks.wait_until(ready, "Actual TLS static adapter did not start")
        sibling_body = get(SIBLING + "/relocated/transfer-active", 200)[1]
        old_body = get(OLD + "/second/active", 200)[1]
        cookies = sign_in(tls_port, MANAGE + "/ops", "owner", "synthetic-local-a-password", context)
        get(PUBLIC + "/moved/active", 404)
        get(MANAGE + "/exec", 404)
        # An invalid candidate never becomes the loaded configuration.
        before_config = digest(conf)
        host.write_atomic(staged, (configuration(True, public=True) + "\ninvalid_fixture_directive;\n").encode())
        result = subprocess.run([str(x) for x in (nginx, "-p", work, "-c", staged, "-t")],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        check(result.returncode != 0 and digest(conf) == before_config, "Actual invalid staged ingress rejected without changing selected config")
        get(PUBLIC + "/moved/active", 404)
        check(get(SIBLING + "/relocated/transfer-active", 200)[1] == sibling_body, "Sibling remains live")
        # Observe the exact externally reachable effects, not merely the
        # reload acknowledgement from the Nginx master.
        reload_config(configuration(True))
        checks.wait_until(lambda: get(MANAGE + "/exec")[0] == 200, "Management-only activation not observed")
        get(PUBLIC + "/moved/active", 404)
        exec_cookies = sign_in(tls_port, MANAGE + "/exec", "second-owner", "synthetic-guided-password", context)
        props = page(tls_port, MANAGE + "/exec?view=posts", exec_cookies, context)["props"]
        workspace = props["editorial_context"]
        action_headers = {"X-AChrix-Workspace-Actor": workspace["actor_key"], "X-AChrix-Workspace-Site": workspace["site"]}
        code, data, _ = request(tls_port, MANAGE + "/exec?action=publication-review", exec_cookies,
                                headers=action_headers, context=context)
        check(code == 200, "Native publication review through TLS")
        review = json.loads(data)
        check(review["theme_pending"] and review["active_theme"] != review["intended_theme"], "Unpublished theme retained")
        action_headers["X-CSRF-TOKEN"] = props["csrf"]
        code, data, _ = request(tls_port, MANAGE + "/exec?action=theme-preview", exec_cookies,
            {"draft_json": json.dumps({"revision_id": review["intended_theme"], "content_id": None,
                "content_revision": None, "allow_external": False})}, action_headers, context)
        check(code == 200, f"Native TLS preview issuance: {code}")
        locator = json.loads(data)["url"]
        check(locator.startswith(PREVIEW + "/"), "Dedicated preview origin")
        _, _, headers = get(locator, 200)
        check("no-store" in headers.get("Cache-Control", "") and not headers.get_all("Set-Cookie"),
              "Isolated preview cache/cookie behavior")
        check(get(locator + "site.js", 200)[1] == b"document.body.dataset.transferredTheme = 'draft';",
              "Draft script only in authorized preview")
        reload_config(configuration(True, public=True))
        checks.wait_until(lambda: get(PUBLIC + "/moved/active")[0] == 200, "Destination activation not observed")
        _, html, headers = get(PUBLIC + "/moved/active", 200)
        check(b"Executable transfer active" in html and (PUBLIC + "/moved/active").encode() in html,
              "Active canonical content through actual TLS")
        check(not headers.get_all("Set-Cookie"), "Public response has no management cookie")
        match = re.search(rb'https://exec-transfer\.example\.test/moved/_achrix/theme/[^"\s]+/site\.js', html)
        check(match is not None, "Actual active script locator")
        script_url = match.group().decode()
        _, script, headers = get(script_url, 200)
        check(script == b"document.body.dataset.transferredTheme = 'active';" and
              "javascript" in headers["Content-Type"], "Actual active JS bytes and MIME")
        check(get(PUBLIC + "/moved/formerly", 308)[2]["Location"] == PUBLIC + "/moved/active",
              "Canonical redirect on destination")
        get(PUBLIC + "/moved/unpublished", 404)
        get(PUBLIC + "/second/active", 404)
        check(get(OLD + "/second/active", 200)[1] == old_body, "Source route unchanged until explicit operator action")
        # Old-address policy is external operator-owned, exact routes only.
        reload_config(configuration(True, public=True, redirect=True))
        checks.wait_until(lambda: get(OLD + "/second/active")[0] == 308, "Explicit old-address redirect not observed")
        for path in ("/second/active", "/second/formerly"):
            check(get(OLD + path, 308)[2]["Location"] == PUBLIC + "/moved/active", "Exact reviewed old-address redirect")
        get(OLD + "/second/unpublished", 404)
        get(OLD + "/unknown", 404)
        check(get(SIBLING + "/relocated/transfer-active", 200)[1] == sibling_body, "Sibling publication retained")
        # Managed service may be unavailable while independently served
        # immutable roots and their reader leases remain live.
        invoke(helper, install, "stop")
        check(get(PUBLIC + "/moved/active", 200)[1] == html, "Public static output survives managed service drain")
        get(MANAGE + "/exec", 502)
        invoke(helper, install, "restart")
        check(page(tls_port, MANAGE + "/exec", exec_cookies, context)["props"]["actor"]["login"] == "second-owner",
              "Destination session survives owned service restart")
        check(page(tls_port, MANAGE + "/ops", cookies, context)["props"]["actor"]["login"] == "owner",
              "Sibling session survives owned service restart")
        print("PASS: actual managed destination TLS and Nginx static activation, invalid candidate refusal, isolated preview, explicit controlled old-route redirect, static availability and retained logins")
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        for fd in fds:
            os.close(fd)


if __name__ == "__main__":
    os.umask(0o077)
    mode, bundle, sha, site = sys.argv[1:]
    check(mode in ("restore", "ingress"), "Exact fixture mode")
    run_fixture(mode, Path(bundle), sha, site)
