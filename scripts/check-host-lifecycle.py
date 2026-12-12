#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Real disposable systemd user-service/installed-build qualification.

Called only by check-postgres.sh, with its independently owned test DBs.
Optional prior artifacts are exact retained development builds, not releases.
"""
import fcntl
import hashlib
import http.client
from http.cookies import SimpleCookie
import importlib.util
import json
import os
from pathlib import Path
import re
import select
import socket
import subprocess
import sys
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


def page(port, path, cookies):
    status, body = http_page(port, path, cookies)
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
    # fetch -> receipt -> native host lifecycle path using only a labeled,
    # disposable fixture transport. The real bytes are not synthetic.
    build = json.loads((admitted / "artifact.json").read_text())["build"]
    if build["profile"] != "release":
        return None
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
    output = source.fetch(api, selection, root / "release-fixture")
    print("PASS: exact optimized native artifact admitted through synthetic official metadata transport (not a published Release)")
    return Path(output["receipt"])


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
    check(host.unit_state(unit)["LoadState"] == "not-found", "Fresh fixture unit already owned")
    try:
        invoke(helper, install, "configure", "--topology", topology, "--environment", environment, "--port", free_port())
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
        invoke(helper, install, "remove", "--yes")
        check(host.unit_state(unit)["LoadState"] == "not-found", "Fresh owned unit removed")
        check(query(database, "SELECT count(*) FROM migrations") == "8", "Ordinary removal keeps migrated DB")
        print("PASS: fresh managed install, actual writer-busy refusal, exact retry, native migrations and retained removal")
    finally:
        state = host.unit_state(unit)
        if state.get("FragmentPath") and Path(state["FragmentPath"]).resolve() == install / unit:
            command("systemctl", "--user", "stop", unit)
            command("systemctl", "--user", "disable", unit)
            command("systemctl", "--user", "daemon-reload")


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

    # Hold a fixture-owned table lock until the actual pg_dump is waiting.
    # Terminate only the client controller, not the systemd maintenance
    # unit. The actual native outcome may complete or be interrupted.
    interrupted = root / "interrupted-capture.zip"
    interrupted_op = str(uuid.uuid4())
    interrupted_args = capture_args(interrupted, interrupted_op)
    blocker = subprocess.Popen(["psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-d", prefix + "_a"],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    controller = None
    try:
        blocker.stdin.write("BEGIN; LOCK TABLE public.account_shared_link_history IN ACCESS EXCLUSIVE MODE; SELECT 'locked';\n")
        blocker.stdin.flush()
        check(bool(select.select([blocker.stdout], [], [], 10)[0])
              and blocker.stdout.readline().strip() == "locked", "Fixture capture lock acquired")
        with (root / "interrupted-controller.log").open("wb") as log:
            controller = subprocess.Popen([str(x) for x in (sys.executable, helper, "--root", install,
                                                           *interrupted_args, "--yes")],
                                          stdout=log, stderr=log)
            def dumping():
                return (controller.poll() is None and pending_path.exists()
                        and host.read_json(pending_path)["phase"] == "capturing"
                        and query(prefix + "_a", "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND application_name='pg_dump' AND wait_event_type='Lock'") != "0")
            wait_until(dumping, "Actual native pg_dump never reached the fixture lock")
            busy = status()
            check(busy["operation_lock"] == "busy" and busy["running_exact_artifact"] is None
                  and busy["pending_transition"]["operation_id"] == interrupted_op
                  and busy["pending_transition"]["phase"] == "capturing"
                  and busy["maintenance_service_state"] == "active"
                  and host.unit_state(unit)["MainPID"] == "0",
                  "Busy status reports actual capture without claiming stable process")
            controller.terminate()
            controller.wait(timeout=10)
            command("systemctl", "--user", "start", unit)
            check(host.unit_state(unit)["MainPID"] == "0", "Pending capture prevents premature restart")
        blocker.stdin.write("ROLLBACK;\n\\q\n")
        blocker.stdin.flush()
        blocker.wait(timeout=10)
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
        print("PASS: actual controller disconnect during native pg_dump; observed pending state and recovered service"
              + (" with retained committed bundle" if retained else " by completing uncommitted capture"))
    finally:
        if controller is not None and controller.poll() is None:
            controller.terminate()
            controller.wait(timeout=10)
        if blocker.poll() is None:
            blocker.terminate()
            blocker.wait(timeout=10)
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
    environment.write_text("".join(f"{key}={value}\n" for key, value in values.items()))
    topology.chmod(0o600); environment.chmod(0o600)
    configuration = (digest(topology), digest(environment))
    install = root / "host"
    unit = f"achrix-{os.environ['CONTROL_ID']}.service"
    check(host.unit_state(unit)["LoadState"] == "not-found", "Fixture unit name already owned")
    port = free_port()
    candidate = Path(os.environ["ACHRIX_TEST_HOST_ARTIFACT"]).resolve(strict=True)
    admitted = Path(os.environ["ACHRIX_TEST_ARTIFACT_ROOT"]).resolve(strict=True)
    helper = admitted / "scripts/host-lifecycle.py"
    receipt = prepare_release_fixture(candidate, admitted, root)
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
        if previous_path:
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
