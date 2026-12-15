#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Real disposable systemd user-service/installed-build qualification.

Called only by check-postgres.sh, with its independently owned test DBs.
Optional prior artifacts are exact retained development builds, not releases.
"""
from concurrent.futures import ThreadPoolExecutor
import errno
import fcntl
import hashlib
import http.client
from http.cookies import SimpleCookie
import importlib.util
import json
import os
from pathlib import Path
import re
import pty
import select
import shlex
import shutil
import socket
import statistics
import struct
import subprocess
import sys
import termios
import time
from urllib.parse import urlsplit
import uuid

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("host", Path(__file__).with_name("host-lifecycle.py"))
host = importlib.util.module_from_spec(spec)
spec.loader.exec_module(host)


def check(condition, label):
    if not condition:
        raise AssertionError(label)


def command(*args, capture=False, failure=None):
    result = subprocess.run([str(arg) for arg in args], text=True,
                            stdout=subprocess.PIPE if capture or failure else None,
                            stderr=subprocess.STDOUT if failure else None)
    if failure:
        check(result.returncode != 0 and failure in result.stdout, f"Expected failure: {failure}")
        print("PASS: " + failure)
    else:
        check(result.returncode == 0, f"Command failed: {Path(args[0]).name} ({result.returncode})")
    return result.stdout


def query(database, sql):
    return command("psql", "-X", "-At", "-v", "ON_ERROR_STOP=1", "-d", database, "-c", sql, capture=True).strip()


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def http_page(port, path, cookies, method="GET", body=None, headers=None, management=True):
    values = {"Host": "manage-a.example.test" if management else "127.0.0.1"}
    if management:
        values.update({"X-Forwarded-Proto": "https", "X-Forwarded-Host": "manage-a.example.test",
                       "X-Forwarded-For": "127.0.0.1"})
    if cookies:
        values["Cookie"] = "; ".join(f"{k}={v}" for k, v in cookies.items())
    values.update(headers or {})
    with_http = http.client.HTTPConnection("127.0.0.1", port, timeout=8)
    try:
        with_http.request(method, path, body=body, headers=values)
        result = with_http.getresponse()
        for name, value in result.getheaders():
            if name.lower() == "set-cookie":
                jar = SimpleCookie()
                jar.load(value)
                for key, item in jar.items():
                    cookies[key] = item.coded_value
        return result.status, result.read()
    finally:
        with_http.close()


def page(port, path, cookies, headers=None):
    status, body = http_page(port, path, cookies, headers=headers)
    check(status == 200, f"Management GET {path}: HTTP {status}")
    match = re.search(rb'<script data-page="app" type="application/json">(.*?)</script>', body, re.S)
    check(match is not None, "Expected actual native Inertia page")
    return json.loads(match.group(1))


def login(port, path, password):
    cookies = {}
    guest = page(port, path, cookies)
    check(guest["props"]["screen"] == "login", "Expected guest login screen")
    action = urlsplit(guest["props"]["navigation"]["sign_in"])
    status, _ = http_page(port, action.path + "?" + action.query, cookies, "POST",
                          json.dumps({"login": "owner", "password": password, "namespace": "local"}),
                          {"Content-Type": "application/json", "X-CSRF-TOKEN": guest["props"]["csrf"],
                           "X-Inertia": "true", "X-Inertia-Version": guest["version"],
                           "Origin": "https://manage-a.example.test",
                           "Referer": "https://manage-a.example.test" + path})
    check(status in (302, 303), f"Actual login response: HTTP {status}")
    assert_actor(port, path, cookies)
    return cookies


def assert_actor(port, path, cookies):
    props = page(port, path, cookies)["props"]
    # The ordinary management regression deliberately demotes the second
    # site's owner before this fixture. Preserve its exact current grants.
    expected = {"administrator": path == "/", "content_read": True,
                "draft_edit": path == "/", "theme_author": path == "/"}
    check(props.get("actor", {}).get("login") == "owner"
          and props["actor"]["grants"] == expected, "Retained actual account session and current grants")


def snapshot_database(database):
    tables = query(database, "SELECT tablename FROM pg_tables WHERE schemaname='public' ORDER BY tablename").splitlines()
    result = {}
    for table in tables:
        check(re.fullmatch(r"[a-z_][a-z0-9_]*", table) is not None, "Unexpected fixture table")
        result[table] = query(database, f"SELECT md5(coalesce(string_agg(to_jsonb(t)::text,E'\\n' ORDER BY to_jsonb(t)::text),'')) FROM public.{table} t")
    result["sequences"] = query(database, "SELECT coalesce(string_agg(sequencename||':'||coalesce(last_value::text,'null'),',' ORDER BY sequencename),'') FROM pg_sequences WHERE schemaname='public'")
    return result


def snapshot_files(roots):
    result = {}
    for root in roots:
        for path in sorted(root.rglob("*")):
            if path.is_symlink():
                result[str(path)] = ("link", os.readlink(path))
            elif path.is_file():
                info = path.stat()
                result[str(path)] = ("file", digest(path), info.st_dev, info.st_ino)
            elif path.is_dir():
                result[str(path)] = ("directory",)
            else:
                raise AssertionError("Unexpected fixture entry")
    return result


def artifact_args(path, receipt=None):
    if receipt is not None:
        return ["--release-receipt", receipt]
    return ["--artifact", path, "--sha256", digest(path)]


def prepare_release_fixture(candidate, admitted, root):
    # A published release does not exist before its separate Owner gate.
    # For an actual optimized local build, exercise the entire metadata ->
    # bootstrap -> receipt and exact helper -> native host lifecycle path using a labeled,
    # disposable fixture transport. The real bytes are not synthetic.
    build = json.loads((admitted / "artifact.json").read_text())["build"]
    if build["profile"] != "release":
        return None, admitted / "scripts/host-lifecycle.py"
    source = host.release_module()
    tag = "fixture-development-" + build["source_commit"][:12]
    release_id, asset_id = 1, 2
    artifact_sha = digest(candidate)

    class LocalRelease:
        def releases(self, channel, exact_tag):
            check(channel == "development" and exact_tag == tag, "Exact fixture release selection")
            return [{"id": release_id, "tag_name": tag, "draft": False,
                     "prerelease": True, "published_at": "2026-12-12T00:00:00Z"}]

        def commit(self, exact_tag):
            check(exact_tag == tag, "Exact fixture release tag")
            return build["source_commit"]

        def assets(self, selected_release):
            check(selected_release == release_id, "Exact fixture release identity")
            return [{"id": asset_id, "name": candidate.name, "state": "uploaded",
                     "size": candidate.stat().st_size, "digest": "sha256:" + artifact_sha}]

        def download(self, selected_asset):
            check(selected_asset == asset_id, "Exact fixture asset identity")
            return candidate.open("rb")

    api = LocalRelease()
    selection = source.resolve(api, "development", tag, build["target"])
    output = source.bootstrap(api, selection, root / "release-fixture")
    helper = Path(output["host_helper"])
    check(not output["host_effects"] and helper.parent != admitted / "scripts",
          "Standalone admission does not run or configure the service")
    check(set(p.name for p in helper.parent.iterdir()) == {Path(name).name for name in source.BOOTSTRAP_TOOLS},
          "Exact bootstrap tools, no second executable tree")
    for name in source.BOOTSTRAP_TOOLS:
        check(digest(helper.parent / Path(name).name) == digest(admitted / name), "Exact matching operator helper")
    check(source.bootstrap(api, selection, root / "release-fixture") == output,
          "Exact bootstrap reentry")
    print("PASS: standalone bootstrap admits actual optimized artifact and exact operator tools through synthetic official metadata (not a published Release)")
    return Path(output["receipt"]), helper


def assert_release_transition(install, receipt):
    if receipt is not None:
        state = json.loads((install / "last-transition.json").read_text())
        expected = host.release_module().read_receipt(receipt).record()
        check(state["selected_release"] == expected, "Verified transition retains exact local release receipt")


def invoke(helper, root, *args, **options):
    return command(sys.executable, helper, "--root", root, *args, **options)


def wait_prior(port, unit, executable):
    for _ in range(60):
        state = host.unit_state(unit)
        pid = int(state.get("MainPID", 0))
        if pid and Path(f"/proc/{pid}/exe").resolve() == executable:
            try:
                if http_page(port, "/up", {}, management=False)[0] == 200:
                    return
            except OSError:
                pass
        time.sleep(0.25)
    raise AssertionError("Exact prior service did not reach health")


def setup_first_site(helper, install, password):
    """Exercise the actual task menu and owning interactive native setup."""
    prompts = [(b"Choose task: ", b"1"),
               (b"Website URL (HTTP or HTTPS)", b"https://a.example.test/"),
               (b"Management URL (HTTP or HTTPS)", b"https://manage-a.example.test/"),
               (b"Administrator username", b"owner"),
               (b"Administrator password", password.encode()),
               (b"Confirm password", password.encode()),
               (b"Apply this setup plan?", b"y"),
               (b"Choose task: ", b"0")]
    transcript = terminal_journey(helper, install, prompts, password)
    check(b"Local health: verified (local only)" in transcript
          and b"Management address: https://manage-a.example.test/" in transcript,
          "Menu reports observed local health and registered management address")
    print("PASS: actual PTY menu setup, confirmed native registration, observed local health and site address")

def terminal_journey(helper, install, prompts, secret=None, site=None, resizes=None):
    argv = [sys.executable, str(helper), "--root", str(install), "menu"]
    if site:
        argv += ["--site", site]
    pid, fd = pty.fork()
    if pid == 0:
        os.environ.setdefault("TERM", "xterm-256color")
        os.execv(sys.executable, argv)
    transcript, buffer, index = b"", b"", 0
    resizes = resizes or {}
    resized = {}
    try:
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
        deadline = time.monotonic() + 180
        eof = False
        while time.monotonic() < deadline:
            if not eof and select.select([fd], [], [], 0.2)[0]:
                try:
                    chunk = os.read(fd, 16384)
                except OSError as exc:
                    if exc.errno != errno.EIO:
                        raise
                    chunk = b""
                if not chunk:
                    eof = True
                else:
                    transcript += chunk
                    buffer += chunk
                    if index < len(prompts) and prompts[index][0] in buffer:
                        time.sleep(0.12)
                        answer = prompts[index][1]
                        if index in resizes:
                            # Resize a live foreground PTY after partially
                            # entering an answer, not only before launch.
                            split = len(answer) // 2
                            if split:
                                os.write(fd, answer[:split])
                            before = struct.unpack("HHHH", fcntl.ioctl(fd, termios.TIOCGWINSZ, b"\0" * 8))[:2]
                            rows, columns = resizes[index]
                            check(before != (rows, columns), "Actual terminal size must change")
                            fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
                            after = struct.unpack("HHHH", fcntl.ioctl(fd, termios.TIOCGWINSZ, b"\0" * 8))[:2]
                            check(after == (rows, columns), "Live PTY reports the requested size")
                            resized[index] = (before, after)
                            answer = answer[split:]
                        os.write(fd, answer + b"\r")
                        index += 1
                        buffer = b""
            if eof:
                time.sleep(0.05)
            child, code = os.waitpid(pid, os.WNOHANG)
            if child:
                pid = None
                diagnostic = transcript.decode(errors="replace")
                if secret:
                    diagnostic = diagnostic.replace(secret, "[fixture password]")
                check(os.waitstatus_to_exitcode(code) == 0 and index == len(prompts),
                      "Managed terminal journey failed: " + diagnostic[-1800:])
                if secret:
                    check(secret.encode() not in transcript, "Native setup echoed the password")
                check(set(resized) == set(resizes), "Every requested live PTY resize was observed")
                if resized:
                    print("PASS: actual live PTY size changes " + json.dumps(list(resized.values())))
                return transcript
        diagnostic = transcript.decode(errors="replace")
        if secret:
            diagnostic = diagnostic.replace(secret, "[fixture password]")
        raise AssertionError("Managed terminal journey did not complete; prompt " + str(index) + ": " + diagnostic[-1600:])
    finally:
        os.close(fd)
        if pid:
            try:
                os.kill(pid, 15)
                os.waitpid(pid, 0)
            except (ProcessLookupError, ChildProcessError):
                pass


def sample_managed(unit, port, scopes, databases, label):
    """Small comparable live management workload, not production capacity."""
    pid = int(host.unit_state(unit)["MainPID"])
    check(pid > 0, "Expected actual managed PID")
    root = Path("/proc") / str(pid)

    def ticks():
        fields = (root / "stat").read_text().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])

    def memory():
        fields = dict(line.split(":", 1) for line in (root / "status").read_text().splitlines() if ":" in line)
        return {key: int(fields[key].split()[0]) for key in ("VmRSS", "VmHWM")}

    for path, cookies in scopes:
        assert_actor(port, path, cookies)
    initial_memory = memory()
    begin_cpu = ticks()
    begin = time.perf_counter()
    times = []
    for i in range(60):
        path, cookies = scopes[i % len(scopes)]
        started = time.perf_counter()
        assert_actor(port, path, cookies)
        times.append((time.perf_counter() - started) * 1000)
    elapsed = time.perf_counter() - begin
    cpu = (ticks() - begin_cpu) / os.sysconf("SC_CLK_TCK")
    after_memory = memory()
    check(int(host.unit_state(unit)["MainPID"]) == pid, "Sample uses one actual process")
    connections = {}
    for db in databases:
        check(re.fullmatch(r"achrixt_[0-9a-f]{12}_[a-z_]+", db) is not None, "Exact fixture database")
        connections[db.rsplit("_", 1)[-1]] = int(query("postgres",
            f"SELECT count(*) FROM pg_stat_activity WHERE datname='{db}' AND backend_type='client backend'"))
    print("PASS: measured managed profile " + json.dumps({
        "profile": label, "authenticated_reads": len(times),
        "median_ms": round(statistics.median(times), 2), "p95_ms": round(sorted(times)[56], 2),
        "wall_seconds": round(elapsed, 3), "app_cpu_ms_per_read": round(cpu * 1000 / len(times), 3),
        "app_rss_before_kib": initial_memory["VmRSS"], "app_rss_after_kib": after_memory["VmRSS"],
        "app_peak_rss_kib": after_memory["VmHWM"], "db_connections_after": connections,
        "observation": "sequential loopback management, warm authenticated sessions; not capacity"
    }), flush=True)


def fresh_fixture(root, prefix, candidate, helper, environment, receipt):
    fresh = root / "fresh"
    fresh.mkdir(mode=0o700)
    config = fresh / "config"
    config.mkdir(mode=0o700)
    topology = config / "topology.json"
    topology.write_bytes((Path(os.environ["FIXTURE_DIR"]) / "host-empty.json").read_bytes())
    topology.chmod(0o600)
    install = fresh / "host"
    unit = "achrix-30000000-0000-4000-8000-000000000001.service"
    database = prefix + "_host_control"
    site_database = prefix + "_host_site"
    port = free_port()
    check(host.unit_state(unit)["LoadState"] == "not-found", "Fresh fixture unit already owned")
    try:
        invoke(helper, install, "configure", "--topology", topology, "--environment", environment, "--port", port)
        invoke(helper, install, "plan", *artifact_args(candidate, receipt))
        check(query(database, "SELECT to_regclass('public.migrations') IS NULL") == "t", "Plan does not migrate")
        fd = os.open(config, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_SH)
            invoke(helper, install, "apply", *artifact_args(candidate, receipt), "--yes", failure="Installation writers are active")
            check(query(database, "SELECT to_regclass('public.migrations') IS NULL") == "t", "Busy migration must leave DB empty")
            check((install / "transition.json").is_file(), "Durable pending transition")
        finally:
            os.close(fd)
        invoke(helper, install, "apply", *artifact_args(candidate, receipt), "--yes")
        state = json.loads(invoke(helper, install, "status", capture=True))
        check(state["running_exact_artifact"] and state["owned_loopback_listener"] and state["enabled"] == "enabled",
              "Fresh exact service and listener")
        check(query(database, "SELECT count(*) FROM migrations") == "8", "Actual initial native migrations")
        assert_release_transition(install, receipt)
        check(query(site_database, "SELECT to_regclass('public.migrations') IS NULL") == "t",
              "Install does not silently initialize unregistered site")
        password = "synthetic-host-single-password"
        setup_first_site(helper, install, password)
        check(query(database, "SELECT count(*) FROM sites") == "1"
              and query(database, "SELECT count(*) FROM accounts") == "0",
              "Actual single-site setup requires no separate Control administrator")
        cookies = login(port, "/", password)
        pid = host.unit_state(unit)["MainPID"]
        plan = json.loads(invoke(helper, install, "plan", *artifact_args(candidate, receipt), capture=True))
        invoke(helper, install, "apply", *artifact_args(candidate, receipt), "--yes", "--expected-review", "0"*64,
               failure="Update review changed")
        check(host.unit_state(unit)["MainPID"] == pid and not (install / "transition.json").exists(),
              "Stale review refused before drain or pending receipt")
        args = [(b"Choose task: ", b"99"), (b"Choose task: ", b"4")]
        if receipt:
            args += [(b"Enter to return): ", b"1"), (b"Trusted release receipt", str(receipt).encode())]
        else:
            args += [(b"Enter to return): ", b"2"), (b"Trusted local artifact", str(candidate).encode()),
                     (b"Expected SHA256", digest(candidate).encode())]
        review_index = len(args)
        args += [(b"Apply this exact update plan", b"n"), (b"Choose task: ", b"4")]
        field = b"Trusted release receipt" if receipt else b"Trusted local artifact"
        choice = b"1" if receipt else b"2"
        # Back out of the retained field, then use its still-retained value.
        args += [(b"Enter to return): ", choice), (field, b":back"), (b"Choose task: ", b"4"),
                 (b"Enter to return): ", choice), (field, b"")]
        if not receipt:
            args += [(b"Expected SHA256", b"")]
        args += [(b"Apply this exact update plan", b"y"), (b"Choose task: ", b"7"),
                 (b"Remove the reviewed owned artifacts", b"n"), (b"Choose task: ", b"0")]
        # First shrink during entry of the selected artifact/receipt path;
        # then expand during the active review before cancellation/reentry.
        transcript = terminal_journey(helper, install, args, resizes={3: (24, 64), review_index: (40, 132)})
        check(b"Choose one of the listed tasks." in transcript
              and b"Apply not requested" in transcript
              and b"Exact active artifact and local service health reverified" in transcript
              and plan["review_digest"].encode() in transcript,
              "Actual keyboard validation, reviewed cancel, retained inputs, exact apply and removal review")
        check(host.unit_state(unit)["MainPID"] == pid and not (install / "transition.json").exists(),
              "Review cancellation and exact same-build replay keep running service")
        assert_actor(port, "/", cookies)
        print("PASS: actual PTY resize during partial input and active review, back, invalid input, retained inputs, exact update/reentry and removal cancellation")
        sample_managed(unit, port, [("/", cookies)], [database, site_database], "single-site fresh")
        # Explicit activation via the enabled unit is a real manager-start
        # observation, not an operating-system boot or reboot claim.
        invoke(helper, install, "stop")
        command("systemctl", "--user", "start", unit)
        wait_until(lambda: http_ready(port), "Enabled unit did not regain actual health")
        assert_actor(port, "/", cookies)
        print("PASS: enabled single-site systemd unit starts directly and retains ordinary login (not OS reboot)")
        invoke(helper, install, "remove", "--yes")
        check(host.unit_state(unit)["LoadState"] == "not-found", "Fresh owned unit removed")
        check(query(database, "SELECT count(*) FROM migrations") == "8", "Ordinary removal keeps migrated DB")
        check(query(site_database, "SELECT count(*) FROM accounts") == "1", "Removal retains actual site administrator")
        print("PASS: fresh managed install, actual writer-busy refusal, exact retry, native migrations and retained removal")
    finally:
        maintenance = unit.removesuffix(".service") + "-maintenance.service"
        if host.unit_state(maintenance).get("MainPID", "0") != "0":
            command("systemctl", "--user", "stop", maintenance)
        state = host.unit_state(unit)
        if state.get("FragmentPath") and Path(state["FragmentPath"]).resolve() == install / unit:
            command("systemctl", "--user", "stop", unit)
            command("systemctl", "--user", "disable", unit)
            command("systemctl", "--user", "daemon-reload")


def http_ready(port):
    try:
        return http_page(port, "/up", {}, management=False)[0] == 200
    except OSError:
        return False


def wait_until(predicate, label, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.15)
    raise AssertionError(label)


def qualify_managed_capture(helper, install, root, prefix, unit):
    """Actual installed adapter, native capture and systemd service recovery."""
    site = os.environ["SITE_A"]
    pending_path = install / "transition.json"
    last_path = install / "last-transition.json"
    maintenance = unit.removesuffix(".service") + "-maintenance.service"

    def capture_args(output, operation):
        return ("capture", "--site", site, "--output", output, "--operation-id", operation)

    def status():
        return json.loads(invoke(helper, install, "status", capture=True))

    def activate(*args):
        # Deliberately exercise actual default systemd rate limiting rather
        # than weakening its unit settings or sleeping away the failure.
        result = subprocess.run([str(x) for x in (sys.executable, helper, "--root", install, *args)],
                                text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        print(result.stdout, end="")
        if result.returncode:
            check("Owned service start limit reached" in result.stdout,
                  "Unexpected service activation failure")
            observed = status()
            check(observed["service_result"] == "start-limit-hit"
                  and host.unit_state(unit)["MainPID"] == "0",
                  "Exact observed start-limit failure")
            if args[0] == "capture":
                check(observed["last_transition"]["phase"] == "activation_pending",
                      "Failed activation retains verified/cancelled capture intent")
            invoke(helper, install, *args)
            print("PASS: explicit retry recovers owned start-limit failure without changing systemd protection")

    output = root / "managed-capture.zip"
    operation = str(uuid.uuid4())
    args = capture_args(output, operation)
    pid = host.unit_state(unit)["MainPID"]
    review = json.loads(invoke(helper, install, *args, "--plan", capture=True))
    check(review["site"] == site and review["operation_id"] == operation and review["resume_service"],
          "Review identifies exact site and installation-wide drain")
    check(not output.exists() and not pending_path.exists() and host.unit_state(unit)["MainPID"] == pid,
          "Capture review has no service or file effect")
    invoke(helper, install, *args, failure="Review the plan")
    activate(*args, "--yes")
    observed = status()
    record = host.read_json(last_path)
    result = observed["last_transition"]["capture_result"]
    identity = (digest(output), output.stat().st_ino)
    check(result["sha256"] == identity[0] and result["bytes"] == output.stat().st_size
          and result["capture_operation"] == operation and record["phase"] == "verified"
          and observed["running_exact_artifact"] and observed["owned_loopback_listener"]
          and not pending_path.exists(), "Managed capture commit and restored service")
    pid = host.unit_state(unit)["MainPID"]
    activate(*args, "--yes")
    check((digest(output), output.stat().st_ino) == identity and host.unit_state(unit)["MainPID"] == pid,
          "Verified replay must not recapture or restart")
    print("PASS: native managed capture, exact receipt, resume previously running service and replay")

    # Stop the controller only after the native capture has admitted the
    # selected site and launched its dump component. A table lock taken
    # before admission can also block schema inventory introspection.
    # The fixture-only client wrapper gates just the real custom dump;
    # it executes the unmodified native client when released.
    interrupted = root / "interrupted-capture.zip"
    interrupted_op = str(uuid.uuid4())
    interrupted_args = capture_args(interrupted, interrupted_op)
    gate = root / "dump-gate"
    arm, entered, release = (gate / name for name in ("arm", "entered", "release"))
    controller = None
    try:
        arm.touch()
        log_path = root / "interrupted-controller.log"
        with log_path.open("wb") as log:
            controller = subprocess.Popen([str(x) for x in (sys.executable, helper, "--root", install,
                                                           *interrupted_args, "--yes")],
                                          stdout=log, stderr=log)
            def dumping():
                if controller.poll() is not None:
                    raise AssertionError("Capture controller exited before dump: " + log_path.read_text())
                return (entered.exists() and pending_path.exists()
                        and host.read_json(pending_path)["phase"] == "capturing")
            wait_until(dumping, "Native capture never reached the fixture dump gate")
            busy = status()
            check(busy["operation_lock"] == "busy" and busy["running_exact_artifact"] is None
                  and busy["pending_transition"]["operation_id"] == interrupted_op
                  and busy["pending_transition"]["phase"] == "capturing"
                  and busy["maintenance_service_state"] == "active"
                  and host.unit_state(unit)["MainPID"] == "0",
                  "Busy status reports actual capture without claiming stable process")
            probe = subprocess.run(["psql", "-X", "-At", "-v", "ON_ERROR_STOP=1",
                "-d", prefix + "_a", "-c",
                f"SELECT placement_epoch FROM site_enrollments WHERE site_id='{site}'::uuid FOR UPDATE NOWAIT"],
                text=True, capture_output=True, timeout=10)
            check(probe.returncode != 0 and "could not obtain lock" in probe.stderr,
                  "Native capture holds the selected enrollment fence")
            controller.terminate()
            controller.wait(timeout=10)
            command("systemctl", "--user", "start", unit)
            check(host.unit_state(unit)["MainPID"] == "0", "Pending capture prevents premature restart")
        release.touch()
        wait_until(lambda: host.unit_state(maintenance)["MainPID"] == "0",
                   "Fixture native maintenance did not finish")
        check(pending_path.exists() and host.read_json(pending_path)["operation_id"] == interrupted_op,
              "Controller disconnect retains exact pending intent")
        retained = (digest(interrupted), interrupted.stat().st_ino) if interrupted.exists() else None
        activate(*interrupted_args, "--yes")
        check(status()["last_transition"]["phase"] == "verified" and host.unit_state(unit)["MainPID"] != "0",
              "Exact interrupted capture recovery")
        if retained:
            check((digest(interrupted), interrupted.stat().st_ino) == retained,
                  "Recovery after native commit preserves exact bytes and file")
        print("PASS: actual controller disconnect at native dump component, selected enrollment fence, observed pending state and recovered service"
              + (" with retained committed bundle" if retained else " by completing uncommitted capture"))
    finally:
        release.touch()
        arm.unlink(missing_ok=True)
        if controller is not None and controller.poll() is None:
            controller.terminate()
            controller.wait(timeout=10)
        # A failure must not leave the exact fixture maintenance unit running.
        state = host.unit_state(maintenance)
        if state["MainPID"] != "0":
            command("systemctl", "--user", "stop", maintenance)

    # Model the durable boundary after capture verification using actual
    # committed bytes. A missing recorded file must not be recreated.
    record = host.read_json(last_path)
    with host.Installation(install).locked():
        owned = host.Installation(install).load()
        record["phase"] = "capture_verified"
        record.pop("outcome", None)
        host.write_json(owned.pending, record)
        owned.stop()
    displaced = interrupted.with_suffix(".held")
    interrupted.rename(displaced)
    try:
        invoke(helper, install, *interrupted_args, "--yes", failure="failed (exit")
        check(not interrupted.exists() and host.unit_state(unit)["MainPID"] == "0",
              "Missing known capture must not be silently recreated")
    finally:
        displaced.rename(interrupted)
    retained = (digest(interrupted), interrupted.stat().st_ino)
    activate(*interrupted_args, "--yes")
    check((digest(interrupted), interrupted.stat().st_ino) == retained,
          "Verified-boundary recovery preserves file")
    print("PASS: modeled committed receipt boundary refuses missing result and recovers original capture")

    # The receipt was committed before service activation acknowledgement.
    # Another operation must not erase the unresolved exact transition.
    with host.Installation(install).locked():
        owned = host.Installation(install).load()
        record = host.read_json(last_path)
        record["phase"] = "activation_pending"
        host.write_json(owned.last, record)
        owned.stop()
    invoke(helper, install, "restart", failure="A transition is pending")
    invoke(helper, install, *capture_args(root / "other-capture.zip", str(uuid.uuid4())), "--yes",
           failure="Capture service activation is pending")
    invoke(helper, install, *interrupted_args, failure="Review the retained operation")
    check(host.unit_state(unit)["MainPID"] == "0", "Review cannot activate the service")
    activate(*interrupted_args, "--yes")
    check(status()["last_transition"]["phase"] == "verified"
          and (digest(interrupted), interrupted.stat().st_ino) == retained
          and host.unit_state(unit)["MainPID"] != "0", "Exact activation acknowledgement recovery")
    print("PASS: modeled activation acknowledgement boundary, competing operation and review refused")

    cancelled = root / "cancelled-capture.zip"
    cancel_op = str(uuid.uuid4())
    cancel_args = capture_args(cancelled, cancel_op)
    review = json.loads(invoke(helper, install, *cancel_args, "--plan", capture=True))
    with host.Installation(install).locked():
        owned = host.Installation(install).load()
        record = {key: review[key] for key in ("operation_id", "site", "output", "resume_service", "review", "phase")}
        record.update({"kind": "capture", "candidate": owned.active(), "configuration": owned.configuration_identity()})
        host.write_json(owned.pending, record)
        owned.stop()
    invoke(helper, install, *capture_args(cancelled, str(uuid.uuid4())), "--cancel",
           failure="differs from the exact retained operation")
    activate(*cancel_args, "--cancel")
    check(not cancelled.exists() and status()["last_transition"]["outcome"] == "cancelled"
          and host.unit_state(unit)["MainPID"] != "0", "Exact cancel restores prior service without creating a bundle")
    invoke(helper, install, *cancel_args, "--yes", failure="operation was cancelled")
    print("PASS: modeled drained capture cancellation, mismatched operation refused and no file created")

    # A capture of a deliberately stopped service must leave it stopped.
    invoke(helper, install, "stop")
    stopped = root / "stopped-capture.zip"
    invoke(helper, install, *capture_args(stopped, str(uuid.uuid4())), "--yes")
    check(stopped.is_file() and host.unit_state(unit)["MainPID"] == "0"
          and not status()["last_transition"]["resume_service"], "Previously stopped service remains stopped")
    activate("restart")
    print("PASS: managed capture respects previously stopped service")


def web_post(port, action, intent, cookies, address="/", disconnect=False):
    current = page(port, address, cookies)["props"]
    ctx = current["editorial_context"]
    headers = {"Content-Type": "application/json", "X-CSRF-TOKEN": current["csrf"],
               "Accept": "application/json", "Origin": "https://manage-a.example.test",
               "Referer": "https://manage-a.example.test" + address,
               "X-AChrix-Workspace-Actor": ctx["actor_key"], "X-AChrix-Workspace-Site": ctx["site"]}
    payload = json.dumps({"draft_json": json.dumps(intent)})
    try:
        status, data = http_page(port, address + "?action=host-operation-" + action, cookies, "POST", payload, headers)
    except (OSError, http.client.HTTPException):
        if disconnect:
            return None, None
        raise
    return status, json.loads(data) if status == 200 else None


def wait_web_receipt(install, operation, timeout=90, capture_recovery=None):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if (install / "last-transition.json").exists():
            last = host.read_json(install / "last-transition.json")
            if last.get("web", {}).get("operation_id") == operation:
                if last["phase"] == "verified":
                    return last
                if (capture_recovery and last["kind"] == "capture" and
                        last["phase"] == "activation_pending" and last.get("outcome") == "verified"):
                    helper, unit, output = capture_recovery
                    worker = unit.removesuffix(".service") + "-web-operation.service"
                    state = host.unit_state(unit)
                    if (state.get("Result") == "start-limit-hit" and state.get("MainPID") == "0" and
                            host.unit_state(worker)["ActiveState"] in ("inactive", "failed")):
                        # The browser cannot reconnect to a stopped service.
                        # Exercise the explicit local operator recovery of the
                        # already committed capture; never reset protection or
                        # retry an unknown failure from the fixture.
                        check(Path(last["output"]) == output and last["operation_id"] == operation
                              and last["result"]["sha256"] == digest(output), "Exact committed capture and retained web admission")
                        before = (digest(output), output.stat().st_ino)
                        invoke(helper, install, "capture", "--site", last["site"], "--output", output,
                               "--operation-id", operation, "--expected-review", last["review"]["review_digest"], "--yes")
                        after = host.read_json(install / "last-transition.json")
                        check(after["phase"] == "verified" and after["web"] == last["web"]
                              and before == (digest(output), output.stat().st_ino),
                              "Explicit protected terminal recovery retained capture bytes, inode and web identity")
                        print("PASS: web capture committed before actual start-limit-hit; explicit terminal reentry restored service without weakening systemd protection")
                        capture_recovery = None
        time.sleep(.25)
    pending = install / "transition.json"
    raise AssertionError(f"Web operation did not verify; retained phase: {host.read_json(pending).get('phase') if pending.exists() else 'none'}")


def occupy_update_port(blocker, install, operation, candidate, port):
    """Disposable external listener, after the owning adapter drains and checks its port."""
    end = time.monotonic() + 30
    pending = install / "transition.json"
    while time.monotonic() < end:
        if not pending.exists():
            time.sleep(.002)
            continue
        try:
            record = host.read_json(pending)
        except (FileNotFoundError, host.HostError):
            if pending.exists():
                raise
            time.sleep(.002)
            continue
        if (record.get("web", {}).get("operation_id") == operation and
                record["candidate"] == candidate and record["phase"] == "migrating"):
            # 'migrating' is durably written only after available_port()
            # and the post-drain native plan. No product failure hooks.
            blocker.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            blocker.bind(("127.0.0.1", port))
            blocker.listen(1)
            return
        time.sleep(.002)
    raise AssertionError("Did not observe the exact drained update boundary")


def failed_update_activation(state):
    # The real service can terminate with exit-code or exhaust the
    # manager's existing start limit. Both are failed activation evidence;
    # neither should be manufactured by another start in the fixture.
    return (state["ActiveState"] == "failed" and state["MainPID"] == "0"
            and state.get("Result") in ("exit-code", "start-limit-hit"))


def recover_failed_update(helper, install, unit, port, principal, site, task, operation, old, candidate, receipt, cookies):
    last = install / "last-transition.json"
    pending = install / "transition.json"
    retained_bytes = last.read_bytes()
    retained = json.loads(retained_bytes)
    expected = digest(candidate)
    check(retained["kind"] == "apply" and retained["phase"] == "activation_pending"
          and retained["previous"] == old and retained["candidate"] == expected
          and retained["web"]["operation_id"] == operation
          and retained["selected_release"] == host.release_module().read_receipt(receipt).record()
          and not pending.exists(), "Exact accepted post-switch update and provenance retained")
    check((install / "current").resolve() == install / "releases" / expected / "tree",
          "Distinct build actually selected before failed activation")
    state = host.unit_state(unit)
    check(failed_update_activation(state), "Observed actual failed activation of the owned app")
    print("PASS: actual distinct-build web update selected its candidate but failed owned service activation because of a fixture loopback collision; systemd Result=" + state["Result"])

    def unchanged():
        check(last.read_bytes() == retained_bytes and not pending.exists()
              and (install / "current").resolve() == install / "releases" / expected / "tree"
              and host.unit_state(unit)["MainPID"] == "0",
              "Competing/reviewed operation must preserve exact unresolved receipt, selection and service")

    observed = json.loads(invoke(helper, install, "status", capture=True))
    check(observed["last_transition"]["phase"] == "activation_pending"
          and observed["last_transition"]["operation_id"] == operation
          and observed["last_transition"]["previous_artifact"] == old
          and not observed["running_exact_artifact"], "Protected status exposes the exact unresolved update")
    message = "Update service activation is pending"
    competing = ["--artifact", install.parent / "not-admitted.tar.gz", "--sha256", old]
    for mode in ("plan", "apply"):
        invoke(helper, install, mode, *competing, *(["--yes"] if mode == "apply" else []), failure=message)
        unchanged()
    for kind, resource in (("capture", ["--output", install.parent / "competing.zip"]),
                           ("restore", ["--bundle", install.parent / "competing.zip", "--sha256", "0"*64])):
        for mode in ("--plan", "--yes"):
            invoke(helper, install, kind, "--site", site, "--operation-id", str(uuid.uuid4()), *resource, mode, failure=message)
            unchanged()
    invoke(helper, install, "setup", "--site", site, failure="Resume the pending transition before setup")
    unchanged()
    invoke(helper, install, "restart", failure="A transition is pending")
    unchanged()
    invoke(helper, install, "remove", "--yes", failure=message)
    unchanged()
    web_args = ["--scope", principal["scope"], "--account", principal["account"],
                "--credential", principal["credential"], "--site", site, "--task", task]
    invoke(helper, install, "web-review", *web_args, "--operation-id", str(uuid.uuid4()),
           failure="A different retained operation requires protected recovery")
    unchanged()
    web_review = json.loads(invoke(helper, install, "web-review", *web_args, "--operation-id", operation, capture=True))
    check(web_review["phase"] == "activation_pending" and web_review["artifact"] == expected
          and web_review["previous_artifact"] == old and web_review["operation_id"] == operation,
          "Web and terminal observe the same unresolved update")
    unchanged()

    # Exact protected recovery also refuses protected configuration drift,
    # before service or receipt changes. Only fixture configuration bytes
    # are temporarily changed; restore them before any real activation.
    topology = Path(host.read_json(install / "host.json")["topology"])
    original = topology.read_bytes()
    try:
        topology.write_bytes(original + b"\n")
        invoke(helper, install, "plan", *artifact_args(candidate, receipt),
               failure="different or drifted transition")
        unchanged()
    finally:
        topology.write_bytes(original)

    # Exact staged identity is sufficient; the original archive need not
    # be present for post-switch activation. Preserve the trusted selection
    # and exact native plan rather than replacing the receipt with a new one.
    staged = ["--artifact", install.parent / "not-admitted.tar.gz", "--sha256", expected]
    review = json.loads(invoke(helper, install, "plan", *staged, capture=True))
    check(review["retained_transition"]["phase"] == "activation_pending"
          and review["retained_transition"]["operation_id"] == operation
          and review["selected_release"] == retained["selected_release"]
          and not any(target["pending"] for target in review["native_plan"]["targets"]),
          "Review exact staged update, original release and completed native migrations")
    unchanged()
    invoke(helper, install, "apply", *staged, "--yes", "--expected-review", "0"*64,
           failure="Update review changed")
    unchanged()
    invoke(helper, install, "apply", *staged, "--yes", "--expected-review", review["review_digest"])
    verified = {**retained, "phase": "verified"}
    check(host.read_json(last) == verified and not pending.exists(), "Only the exact retained activation phase changed")
    observed = json.loads(invoke(helper, install, "status", capture=True))
    check(observed["running_exact_artifact"] and observed["owned_loopback_listener"] and http_ready(port),
          "Actual selected service and local health verified after exact terminal recovery")
    print("PASS: unresolved update blocks competing CLI/web operations and drift, exact terminal recovery preserves original native plan, release, web principal and operation identity")

    # Model only the later acknowledgement boundary on the actual healthy
    # selected build. The current native helper must reconcile through real
    # HTTP review/dispatch without restarting or selecting another artifact.
    pid = host.unit_state(unit)["MainPID"]
    with host.Installation(install).locked():
        host.write_json(last, retained)
    intent = {"task": task, "operation_id": operation}
    status, web_review = web_post(port, "review", intent, cookies)
    check(status == 200 and web_review["phase"] == "activation_pending", "Actual web recovery review")
    status, _ = web_post(port, "apply", {**intent, "review_digest": web_review["review_digest"]}, cookies)
    check(status == 200, "Actual web recovery dispatch of the exact retained intent")
    check(wait_web_receipt(install, operation) == verified and host.unit_state(unit)["MainPID"] == pid,
          "Exact healthy update acknowledgement recovery does not restart or replace the receipt")
    worker = unit.removesuffix(".service") + "-web-operation.service"
    wait_until(lambda: host.unit_state(worker)["ActiveState"] in ("inactive", "failed"),
               "Exact update coordinator did not finish")
    print("PASS: modeled lost update activation acknowledgement on real healthy build; actual web recovery preserves receipt and PID")


def qualify_distinct_web_update(helper, install, prefix, unit, port, cookies_a, cookies_b, receipt, candidate):
    """Real previous managed build -> trusted distinct candidate through web."""
    check(receipt is not None, "Exact trusted candidate release receipt required")
    site = os.environ["SITE_A"]
    prior = page(port, "/?view=operations", cookies_a)["props"]
    actor = prior["actor"]["id"]
    credential = query(prefix + "_a", f"SELECT local_credential_id FROM accounts WHERE id={int(actor)}")
    principal = {"scope": "site:" + site, "account": int(actor), "credential": str(uuid.UUID(credential))}
    task, op = str(uuid.uuid4()), str(uuid.uuid4())
    enrollment = install / "web-operations.json"
    host.write_json(enrollment, {"installation": os.environ["CONTROL_ID"], "tasks": [{
        "id": task, "kind": "update", "principal": principal, "context_site": site, "receipt": str(receipt)}]})
    enrollment.chmod(0o600)
    worker = unit.removesuffix(".service") + "-web-operation.service"
    try:
        before = page(port, "/?view=operations", cookies_a)["props"]["operations"]
        old = before["host"]["artifact"]
        expected = digest(candidate)
        pid = host.unit_state(unit)["MainPID"]
        check(old != expected and before["host"]["local_health_verified"], "Healthy distinct previous artifact")
        intent = {"task": task, "operation_id": op}
        status, review = web_post(port, "review", intent, cookies_a)
        check(status == 200 and review["artifact"] == expected and review["phase"] == "review_required",
              f"Exact trusted distinct-build review: {status}, {review}")
        payload = {**intent, "review_digest": review["review_digest"]}
        if os.environ.get("ACHRIX_TEST_UPDATE_ACTIVATION_FAILURE") == "1":
            with socket.socket() as blocker, ThreadPoolExecutor(max_workers=1) as pool:
                waiting = pool.submit(occupy_update_port, blocker, install, op, expected, port)
                status, _ = web_post(port, "apply", payload, cookies_a, disconnect=True)
                check(status in (None, 200), f"Actual distinct update dispatch: {status}")
                waiting.result()
                def failed():
                    if not (install / "last-transition.json").exists():
                        return False
                    record = host.read_json(install / "last-transition.json")
                    state = host.unit_state(unit)
                    return (record.get("web", {}).get("operation_id") == op
                            and record["phase"] == "activation_pending"
                            and failed_update_activation(state)
                            and host.unit_state(worker)["ActiveState"] in ("inactive", "failed"))
                wait_until(failed, "Actual post-switch activation failure was not observed", timeout=60)
            recover_failed_update(helper, install, unit, port, principal, site, task, op, old, candidate, receipt, cookies_a)
        else:
            status, _ = web_post(port, "apply", payload, cookies_a, disconnect=True)
            check(status in (None, 200), f"Actual distinct update dispatch: {status}")
        result = wait_web_receipt(install, op)
        check(result["previous"] == old and result["candidate"] == expected, "Retained previous and candidate identity")
        check(result["selected_release"] == host.release_module().read_receipt(receipt).record(), "Trusted release identity retained")
        after = page(port, "/?view=operations", cookies_a)["props"]["operations"]
        check(after["host"]["artifact"] == expected and after["host"]["local_health_verified"]
              and after["host"]["latest"]["operation_id"] == op
              and after["build"]["source_commit"] == result["plan"]["build"]["source_commit"]
              and host.unit_state(unit)["MainPID"] != pid, "Distinct installed executable, restart and exact receipt verified")
        assert_actor(port, "/", cookies_a)
        assert_actor(port, "/team", cookies_b)
        status, replay = web_post(port, "review", intent, cookies_a)
        check(status == 200 and replay["phase"] == "verified" and replay["site"] is None
              and replay["previous_artifact"] == old, "Exact completed update replay and true installation scope")
        print("PASS: actual distinct trusted web update, exact selected release, application restart, native sessions and retained review scope")
    finally:
        enrollment.unlink(missing_ok=True)
        if host.unit_state(worker)["ActiveState"] in ("active", "activating"):
            command("systemctl", "--user", "stop", worker)


def qualify_web_operations(helper, install, root, prefix, unit, port, cookies_a, cookies_b, receipt):
    """Actual management HTTP admission, independent systemd dispatch and retained result."""
    site = os.environ["SITE_A"]
    path = "/?view=operations"
    initial = page(port, path, cookies_a)["props"]
    check("host" not in initial["operations"], "Ordinary administrator has no implicit host authority")
    actor = initial["actor"]["id"]
    check(actor.isdecimal(), "Native principal account ID")
    credential = query(prefix + "_a", f"SELECT local_credential_id FROM accounts WHERE id={actor}")
    principal = {"scope": "site:" + site, "account": int(actor), "credential": str(uuid.UUID(credential))}
    task = str(uuid.uuid4())
    op = str(uuid.uuid4())
    capture = root / "web-captures"
    capture.mkdir(mode=0o700)
    enrollment = install / "web-operations.json"

    def post(action, intent, cookies=cookies_a, address="/", disconnect=False):
        return web_post(port, action, intent, cookies, address, disconnect)

    intent = {"task": task, "operation_id": op}
    status, _ = post("review", intent)
    check(status == 403, f"No opt-in must refuse direct operation: HTTP {status}")
    tasks = [{"id": task, "kind": "capture", "principal": principal, "context_site": site,
              "directory": str(capture)}]
    update_task = str(uuid.uuid4())
    if receipt is not None:
        tasks.append({"id": update_task, "kind": "update", "principal": principal, "context_site": site,
                      "receipt": str(receipt)})
    host.write_json(enrollment, {"installation": os.environ["CONTROL_ID"], "tasks": tasks})
    enrollment.chmod(0o600)
    try:
        current = page(port, path, cookies_a)["props"]["operations"].get("host")
        check(current and current["local_health_verified"] is True, "Enrolled operator and actual local health")
        check({t["id"] for t in current["tasks"]} == {t["id"] for t in tasks}, "Only explicitly enrolled tasks")
        other_status, _ = post("review", intent, cookies_b, "/team")
        check(other_status == 403, f"Other site/member cannot admit enrolled operation: HTTP {other_status}")
        status, review = post("review", intent)
        check(status == 200 and review["site"] == site and review["phase"] == "review_required",
              f"Exact capture review: HTTP {status}, {review}")
        before = host.unit_state(unit)["MainPID"]
        status, _ = post("apply", {**intent, "review_digest": "0"*64})
        check(status == 409 and host.unit_state(unit)["MainPID"] == before
              and not (install / "transition.json").exists(), "Stale reviewed digest refused before drain")
        status, result = post("apply", {**intent, "review_digest": review["review_digest"]}, disconnect=True)
        check(status in (200, None), f"Actual HTTP dispatch: {status}, {result}")
        # The application may already be stopping before the HTTP reply.
        # Independently observe the exact retained native receipt and service.
        wait_web_receipt(install, op, capture_recovery=(helper, unit, capture / (op + ".zip")))
        check((capture / (op + ".zip")).is_file(), "Exact retained capture file")
        check(host.unit_state(unit)["MainPID"] != before, "Actual managed application drained and restarted")
        assert_actor(port, "/", cookies_a)
        assert_actor(port, "/team", cookies_b)
        current = page(port, path, cookies_a)["props"]["operations"]["host"]
        check(current["latest"]["operation_id"] == op and current["latest"]["phase"] == "verified",
              "Fresh management reentry observes verified exact native receipt")
        status, replay = post("review", intent)
        check(status == 200 and replay["phase"] == "verified", "Exact reviewed operation reentry is not a new capture")
        check(len(list(capture.glob("*.zip"))) == 1, "No duplicate capture on reentry")
        print("PASS: explicit exact web enrollment, denied cross-site/member, stale review refusal, actual detached native capture, restarted service and verified receipt reentry")
        if receipt is not None:
            update = {"task": update_task, "operation_id": str(uuid.uuid4())}
            status, review = post("review", update)
            check(status == 200 and review["site"] is None and review["registered_sites"] == 2
                  and review["candidate_version"] and review["candidate_source"]
                  and review["pending_migrations"] == 0, f"Enrolled trusted installation-wide update review: {status}, {review}")
            before = host.unit_state(unit)["MainPID"]
            status, result = post("apply", {**update, "review_digest": review["review_digest"]})
            check(status == 200 and result["phase"] == "verified"
                  and host.unit_state(unit)["MainPID"] == before, f"Same exact build reverified without drain: {status}, {result}")
            current = page(port, path, cookies_a)["props"]["operations"]["host"]
            check(current["latest"]["operation_id"] == update["operation_id"] and current["latest"]["phase"] == "verified",
                  "No-op update has durable exact receipt")
            print("PASS: actual authorized web update review, exact no-op verification and durable receipt")
    finally:
        enrollment.unlink(missing_ok=True)
        state = host.unit_state(unit.removesuffix(".service") + "-web-operation.service")
        if state["ActiveState"] in ("active", "activating"):
            # Only our dedicated disposable fixture coordinator.
            command("systemctl", "--user", "stop", unit.removesuffix(".service") + "-web-operation.service")


def fixture():
    check(os.environ.get("ACHRIX_TEST_POSTGRES") == "1", "Disposable PostgreSQL required")
    prefix = os.environ["FIXTURE_PREFIX"]
    check(re.fullmatch(r"achrixt_[0-9a-f]{12}", prefix) is not None, "Fixture-owned DB prefix required")
    root = Path(os.environ["FIXTURE_DIR"]).resolve() / "host-lifecycle"
    root.mkdir(mode=0o700)
    config = root / "config"
    config.mkdir(mode=0o700)
    topology = config / "topology.json"
    topology.write_bytes(Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_bytes())
    environment = config / "runtime.env"
    # Use the exact fixture key/credential policy across both builds.
    values = {"APP_ENV": "local", "APP_DEBUG": "false", "APP_KEY": os.environ["APP_KEY"],
              "BCRYPT_ROUNDS": "4", "SESSION_COOKIE": "achrix_session", "SESSION_ENCRYPT": "true",
              "PATH": os.environ["PATH"]}
    if os.environ.get("LD_LIBRARY_PATH"):
        values["LD_LIBRARY_PATH"] = os.environ["LD_LIBRARY_PATH"]
    # Only this fixture's managed environment uses the deterministic dump
    # gate, inactive except during its controller-disconnect scenario.
    gate = root / "dump-gate"
    gate.mkdir(mode=0o700)
    real_dump = shutil.which("pg_dump")
    check(real_dump is not None, "Native pg_dump required")
    wrapper = gate / "pg_dump"
    wrapper.write_text(
        "#!/bin/sh\nset -eu\n"
        + "gate=" + shlex.quote(str(gate)) + "\n"
        + "for arg do\n"
        + '  if [ "$arg" = "--format=custom" ] && [ -e "$gate/arm" ]; then\n'
        + '    touch "$gate/entered"\n'
        + '    while [ ! -e "$gate/release" ]; do sleep 0.05; done\n'
        + '    break\n  fi\ndone\n'
        + "exec " + shlex.quote(real_dump) + ' "$@"\n'
    )
    wrapper.chmod(0o700)
    values["PATH"] = str(gate) + ":" + values["PATH"]
    environment.write_text("".join(f"{key}={value}\n" for key, value in values.items()))
    topology.chmod(0o600); environment.chmod(0o600)
    configuration = (digest(topology), digest(environment))
    install = root / "host"
    unit = f"achrix-{os.environ['CONTROL_ID']}.service"
    check(host.unit_state(unit)["LoadState"] == "not-found", "Fixture unit name already owned")
    port = free_port()
    candidate = Path(os.environ["ACHRIX_TEST_HOST_ARTIFACT"]).resolve(strict=True)
    admitted = Path(os.environ["ACHRIX_TEST_ARTIFACT_ROOT"]).resolve(strict=True)
    receipt, helper = prepare_release_fixture(candidate, admitted, root)
    previous_path = os.environ.get("ACHRIX_TEST_HOST_PRIOR_ARTIFACT")
    prior_c = os.environ.get("ACHRIX_TEST_HOST_PRIOR_C")
    prior_unit = None
    prior_executable = None
    cookies_a = cookies_b = None
    fresh_fixture(root, prefix, candidate, helper, environment, receipt)
    try:
        if prior_c:
            prior = Path(prior_c).resolve(strict=True)
            prior_executable = prior / "target/debug/achrix"
            check((prior / "source-commit").read_text().strip() == os.environ["ACHRIX_TEST_HOST_PRIOR_C_SOURCE"],
                  "Exact retained Package C source")
            check(digest(prior_executable) == os.environ["ACHRIX_TEST_HOST_PRIOR_C_SHA256"],
                  "Exact retained Package C binary")
            check(digest(prior / "public/build/.vite/manifest.json") == os.environ["ACHRIX_TEST_HOST_PRIOR_C_UI_SHA256"],
                  "Exact retained Package C management assets")
            prior_unit = "achrix-fixture-c-" + str(uuid.uuid4()) + ".service"
            check(host.unit_state(prior_unit)["LoadState"] == "not-found", "Prior fixture unit already exists")
            command("systemd-run", "--user", "--quiet", "--collect", "--expand-environment=no",
                    f"--unit={prior_unit}", "--property=Type=exec", f"--property=EnvironmentFile={environment}",
                    f"--property=WorkingDirectory={prior}", "/usr/bin/env",
                    f"APP_BASE_PATH={prior}", f"ACHRIX_TOPOLOGY_FILE={topology}",
                    "SERVER_HOST=127.0.0.1", f"SERVER_PORT={port}", prior_executable)
            wait_prior(port, prior_unit, prior_executable)
            cookies_a = login(port, "/", "synthetic-local-a-password")
            cookies_b = login(port, "/team", "synthetic-local-b-password")
            # C predates this managed host adapter. Stop only our exact
            # fixture service before the first managed install over its data.
            command("systemctl", "--user", "stop", prior_unit)
            check(host.unit_state(prior_unit)["MainPID"] == "0", "Prior C service drain")
            print("PASS: exact retained C process and both actual account sign-ins with current grants; prior service drained")
        before = {scope: snapshot_database(prefix + "_" + scope) for scope in ("a", "b")}
        files = snapshot_files([Path(os.environ["FIXTURE_DIR"]) / name for name in
                                ("a", "b", "publication-a", "publication-b")])
        check(int(query(prefix + "_a", "SELECT count(*) FROM editorial_revisions")) > 0
              and int(query(prefix + "_a", "SELECT count(*) FROM theme_revisions")) > 0, "Populated retained site")
        invoke(helper, install, "configure", "--topology", topology, "--environment", environment, "--port", port)
        if previous_path:
            previous = Path(previous_path).resolve(strict=True)
            old_helper = Path(os.environ["ACHRIX_TEST_HOST_PRIOR_HELPER"]).resolve(strict=True)
            invoke(old_helper, install, "apply", *artifact_args(previous), "--yes")
            if cookies_a:
                assert_actor(port, "/", cookies_a)
                assert_actor(port, "/team", cookies_b)
                print("PASS: exact C sessions survive first managed D installation")
        else:
            invoke(helper, install, "apply", *artifact_args(candidate, receipt), "--yes")
        if cookies_a is None:
            cookies_a = login(port, "/", "synthetic-local-a-password")
            cookies_b = login(port, "/team", "synthetic-local-b-password")
            before = {scope: snapshot_database(prefix + "_" + scope) for scope in ("a", "b")}
        if previous_path and os.environ.get("ACHRIX_TEST_WEB_UPGRADE") == "1":
            qualify_distinct_web_update(helper, install, prefix, unit, port, cookies_a, cookies_b, receipt, candidate)
        elif previous_path:
            # Create only a disposable modeled durable boundary using the
            # same actual candidate stage/native plan. No product failpoint.
            with host.Installation(install).locked():
                owned = host.Installation(install).load()
                new_digest = digest(candidate)
                selected = host.release_module().read_receipt(receipt) if receipt is not None else None
                tree, build = owned.stage(candidate, new_digest, selected)
                plan = owned.native_plan(tree, build)
                pending = {"kind": "apply", "candidate": new_digest,
                    "previous": owned.active(), "configuration": owned.configuration_identity(),
                    "plan": plan, "phase": "prepared"}
                if selected is not None:
                    pending["selected_release"] = selected.record()
                host.write_json(owned.pending, pending)
                owned.stop()
                command("systemctl", "--user", "start", unit)
                check(host.unit_state(unit)["MainPID"] == "0", "Pending transition must inhibit service restart")
            print("PASS: actual persistent systemd condition blocks restart at modeled drained transition boundary")
        invoke(helper, install, "apply", *artifact_args(candidate, receipt), "--yes")
        assert_release_transition(install, receipt)
        observed = json.loads(invoke(helper, install, "status", capture=True))
        check(observed["artifact"] == digest(candidate) and observed["running_exact_artifact"]
              and observed["owned_loopback_listener"] and observed["enabled"] == "enabled",
              "Exact candidate process, listener and persistent unit")
        assert_actor(port, "/", cookies_a)
        assert_actor(port, "/team", cookies_b)
        print("PASS: actual managed build transition retains both native account sessions and current grants")
        sample_managed(unit, port, [("/", cookies_a), ("/team", cookies_b)],
                       [prefix + "_control", prefix + "_a", prefix + "_b"], "two populated sites")
        check(before == {scope: snapshot_database(prefix + "_" + scope) for scope in ("a", "b")},
              "All authoritative site tables and sequences unchanged")
        check(files == snapshot_files([Path(os.environ["FIXTURE_DIR"]) / name for name in
              ("a", "b", "publication-a", "publication-b")]), "Owned private/public bytes and inodes unchanged")
        check(configuration == (digest(topology), digest(environment)), "Protected configuration unchanged")
        (install / "storage/retained.txt").write_text("retained native storage")
        pid = host.unit_state(unit)["MainPID"]
        invoke(helper, install, "apply", *artifact_args(candidate, receipt), "--yes")
        check(host.unit_state(unit)["MainPID"] == pid, "Exact reentry must not restart a healthy same build")
        invoke(helper, install, "restart")
        assert_actor(port, "/", cookies_a)
        qualify_managed_capture(helper, install, root, prefix, unit)
        qualify_web_operations(helper, install, root, prefix, unit, port, cookies_a, cookies_b, receipt)
        assert_actor(port, "/", cookies_a)
        assert_actor(port, "/team", cookies_b)
        # Refuse unknown release files before any service effect.
        unknown = install / "current" / "unrelated-fixture.txt"
        unknown.write_text("retained")
        pid = host.unit_state(unit)["MainPID"]
        invoke(helper, install, "remove", "--yes", failure="Unknown retained release file")
        check(unknown.read_text() == "retained" and host.unit_state(unit)["MainPID"] == pid,
              "Unknown retained file and active service preserved")
        unknown.unlink()
        invoke(helper, install, "remove", "--yes")
        check(host.unit_state(unit)["LoadState"] == "not-found" and not (install / "current").exists(),
              "Actual service and executable removal")
        check((install / "storage/retained.txt").read_text() == "retained native storage",
              "Ordinary removal retains native storage")
        invoke(helper, install, "apply", *artifact_args(candidate, receipt), "--yes")
        assert_release_transition(install, receipt)
        assert_actor(port, "/", cookies_a)
        assert_actor(port, "/team", cookies_b)
        check(configuration == (digest(topology), digest(environment)), "Retained environment and topology")
        check(before == {scope: snapshot_database(prefix + "_" + scope) for scope in ("a", "b")},
              "Site tables/sequence state retained through removal/reinstall")
        check(files == snapshot_files([Path(os.environ["FIXTURE_DIR"]) / name for name in
              ("a", "b", "publication-a", "publication-b")]), "Site files/links retained through reinstall")
        invoke(helper, install, "remove", "--yes")
        print(f"PASS: {sum(len(v)-1 for v in before.values())} exact populated site tables, files, links, sessions, service restart, ordinary removal and reinstall")
    finally:
        # Only the exact disposable fixture service can be cleaned here.
        state = host.unit_state(unit)
        if state.get("FragmentPath") and Path(state["FragmentPath"]).resolve() == install / unit:
            command("systemctl", "--user", "stop", unit)
            command("systemctl", "--user", "disable", unit)
            command("systemctl", "--user", "daemon-reload")
        if prior_unit:
            state = host.unit_state(prior_unit)
            pid = int(state.get("MainPID", 0))
            if pid and Path(f"/proc/{pid}/exe").resolve() == prior_executable:
                command("systemctl", "--user", "stop", prior_unit)


if __name__ == "__main__":
    os.umask(0o077)
    fixture()
