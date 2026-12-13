#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""First-use provisioning coordinator for the existing AChrix host lifecycle.

Unqualified development candidate: local-evaluation / externally managed
ingress only. Artifact preparation is wired; the official one-line execution
journey and real host qualification are not complete. The native
application owns migrations, registration, account setup and data. Host
privilege is used for dedicated accounts, native packages and local DBs only.
No binary, setup or maintenance command runs as root.
"""
import argparse
import base64
from contextlib import contextmanager
import fcntl
import getpass
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import pwd
import re
import secrets
import socket
import stat
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit
import uuid
import warnings

sys.dont_write_bytecode = True


def sibling(name, file):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


prerequisites = sibling("installer_prerequisites", "installer-prerequisites.py")
source = sibling("release_source", "release-source.py")

STATE = Path("/var/lib/achrix-installer")
HOME = Path("/var/lib/achrix")
USER = "achrix"
ENV = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C.UTF-8"}


class InstallError(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise InstallError(message)


def execute(argv, *, data=None, stream=None, capture=False, confidential=False, env=None, detached=False):
    options = {"env": env or ENV, "check": False}
    if data is not None:
        options["input"] = data
    if stream is not None:
        options["stdin"] = stream
    if detached:
        options["start_new_session"] = True
    if capture or confidential:
        options["stdout"] = subprocess.PIPE
        options["stderr"] = subprocess.PIPE
    result = subprocess.run([str(a) for a in argv], **options)
    if result.returncode:
        # SQL, DSNs and protected config input must never enter diagnostics.
        raise InstallError(f"{Path(argv[0]).name}: {argv[1]} failed (exit {result.returncode})"
                           + ("; inspect the protected target or credentials" if confidential else ""))
    return result.stdout if capture else None


def confirm(prompt):
    return input(prompt + " [y/N] ").strip().lower() in ("y", "yes")


def secret_input(prompt):
    # getpass can otherwise fall back to echoed stdin on an unsuitable TTY.
    with warnings.catch_warnings():
        warnings.simplefilter("error", getpass.GetPassWarning)
        try:
            return getpass.getpass(prompt)
        except getpass.GetPassWarning:
            raise InstallError("A protected interactive terminal is required for database credentials") from None


def atomic_json(path, value):
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".pending-", delete=False) as tmp:
        temp = Path(tmp.name)
        try:
            tmp.write((json.dumps(value, indent=2, sort_keys=True) + "\n").encode())
            tmp.flush()
            os.fsync(tmp.fileno())
            os.replace(temp, path)
            source.sync_dir(path.parent)
        finally:
            temp.unlink(missing_ok=True)


@contextmanager
def state_lock():
    STATE.mkdir(mode=0o700, exist_ok=True)
    info = STATE.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o077,
            "Installer state must be a protected root-owned directory")
    fd = os.open(STATE / ".lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "rb+") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        yield STATE / "installation.json"


def read_state(path):
    if not path.exists() and not path.is_symlink():
        return None
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o077,
            "Retained installer state is not a protected regular file")
    state = json.loads(path.read_text())
    require(state["format"] == "achrix-first-use-v1", "Unknown retained installer state")
    return state


def service_account(state, *, create=True):
    marker = "AChrix installation " + state["installation"]
    try:
        account = pwd.getpwnam(USER)
    except KeyError:
        require(create, "The retained runtime account is missing; inspect the original installation")
        require(not HOME.exists() and not HOME.is_symlink(),
                f"Unowned directory {HOME}; use the existing manual host profile or resolve the collision")
        execute(["useradd", "--system", "--create-home", "--home-dir", HOME,
                 "--shell", "/usr/sbin/nologin", "--comment", marker, USER])
        account = pwd.getpwnam(USER)
    require(account.pw_uid != 0 and account.pw_dir == str(HOME) and account.pw_gecos == marker,
            f"Existing account {USER} is not owned by this installation")
    info = HOME.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == account.pw_uid
            and not info.st_mode & 0o022, "Service home is not controlled by its dedicated user")
    return account


def user_run(account, argv, *, extra_env=None, **options):
    runtime = f"/run/user/{account.pw_uid}"
    env = {**ENV, "HOME": account.pw_dir, "USER": account.pw_name,
           "LOGNAME": account.pw_name, "XDG_RUNTIME_DIR": runtime,
           "DBUS_SESSION_BUS_ADDRESS": f"unix:path={runtime}/bus", **(extra_env or {})}
    # runuser changes identity before any application/installer file is opened.
    return execute(["runuser", "-u", account.pw_name, "--", *argv], env=env, **options)


# This fixed helper runs ONLY as the dedicated non-root service user.
# It publishes exact immutable input once and refuses differing retained bytes.
USER_FILE = """import hashlib, os, pathlib, stat, sys, tempfile
os.umask(0o077)
path = pathlib.Path(sys.argv[1])
for parent in reversed(path.parents):
    if parent == pathlib.Path.home() or parent.is_relative_to(pathlib.Path.home()):
        parent.mkdir(mode=0o700, exist_ok=True)
        info = parent.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise SystemExit('Unsafe owned directory')
with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
    temp = pathlib.Path(f.name)
    try:
        while chunk := sys.stdin.buffer.read(1024 * 1024):
            f.write(chunk)
        f.flush()
        os.fsync(f.fileno())
        try:
            os.link(temp, path)
        except FileExistsError:
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise SystemExit('Unsafe retained file')
            with path.open('rb') as a, temp.open('rb') as b:
                if hashlib.file_digest(a, 'sha256').digest() != hashlib.file_digest(b, 'sha256').digest():
                    raise SystemExit('Retained file differs')
        fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try: os.fsync(fd)
        finally: os.close(fd)
    finally:
        temp.unlink(missing_ok=True)
"""


def user_file(account, path, data=None, *, stream=None):
    user_run(account, [sys.executable, "-c", USER_FILE, path], data=data,
             stream=stream, confidential=True)


def user_read(account, path):
    # Root never follows paths inside the service user's writable home.
    # The non-root reader enforces file ownership and protection.
    script = ("import os, pathlib, stat, sys;"
              "p=pathlib.Path(sys.argv[1]); m=p.lstat();"
              "assert stat.S_ISREG(m.st_mode) and m.st_uid==os.getuid() and not m.st_mode & 0o077;"
              "sys.stdout.buffer.write(p.read_bytes())")
    return user_run(account, [sys.executable, "-c", script, path], capture=True, confidential=True)


def user_exists(account, path):
    result = subprocess.run(["runuser", "-u", account.pw_name, "--", "test", "-e", str(path)],
                            env=ENV, check=False)
    return result.returncode == 0


def local_urls(state, port):
    result = {}
    for label in ("control", "site"):
        # UUID-derived names are fixed for this durable installation, never
        # chosen from operator text or from another database's inventory.
        name = "achrix_" + state["installation"].replace("-", "")[:20] + "_" + label
        password = secrets.token_urlsafe(32)
        result[label] = f"postgres://{name}:{password}@127.0.0.1:{port}/{name}"
    return result


def choose_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def address(value):
    parts = urlsplit(value)
    require(parts.scheme in ("http", "https") and parts.hostname and
            parts.username is None and parts.password is None and not parts.query and not parts.fragment
            and not any(ord(c) <= 32 or ord(c) == 127 for c in value),
            "Expected an HTTP(S) address without credentials, query or fragment")
    # Trigger urllib's port validation; native Binding owns canonicalization.
    _ = parts.port
    return value


def ask_choice(prompt, choices, default=None):
    while True:
        value = input(prompt).strip().lower() or default
        if value in choices:
            return value
        print("Choose " + " or ".join(choices) + ".")


def ask_address(prompt):
    while True:
        try:
            return address(input(prompt).strip())
        except ValueError:
            print("Enter a valid HTTP(S) address without credentials, query or fragment.")


def collect(selection):
    print("AChrix / First installation")
    print(f"Release: {selection.tag} ({selection.channel})")
    db = ask_choice("Database [local / remote] (local): ", ("local", "remote"), "local")
    profile = ask_choice("Ingress [local / external] (local): ", ("local", "external"), "local")
    port = choose_port()
    if profile == "local":
        public = f"http://127.0.0.1:{port}/"
        management = public + "management"
    else:
        public = ask_address("Website URL: ")
        management = ask_address("Management URL: ")
    return {"format": "achrix-first-use-v1", "installation": str(uuid.uuid4()),
            "site": str(uuid.uuid4()), "selection": selection.record(), "database": db,
            "ingress": profile, "port": port, "public_url": public,
            "management_url": management}


def review(state, plan):
    print("\nReview host preparation")
    print(f"Runtime: dedicated {USER} user, persistent systemd user manager; home {HOME}")
    print("Prerequisites: " + (", ".join(plan["install"] + plan["update_candidates"]) or "reuse available tools"))
    print(f"Database: {state['database']}; separate Control and first-site owners")
    print(f"Management: {state['management_url']}")
    if state["ingress"] == "external":
        print("External ingress/TLS remains operator-managed; it is not provisioned or claimed here.")
    else:
        print("Loopback evaluation only; public static serving is not configured.")
    print("No unrelated packages, roles, databases or services will be adopted.")
    print("Native migrations and first-site setup will use the existing lifecycle.")
    return confirm("Prepare this installation?")


def provision_packages(state, plan):
    # This is the accepted native manager path, not a universal package
    # installer. Never silently substitute an OS upgrade.
    packages = plan["install"] + plan["update_candidates"]
    if packages:
        try:
            transaction = prerequisites.transaction(packages)
        except prerequisites.PrerequisiteError:
            require(confirm("APT simulation could not resolve packages. Refresh package indexes and retry?"),
                    "Package preparation cancelled")
            execute(["apt-get", "update"])
            transaction = prerequisites.transaction(packages)
        print("Native APT transaction:")
        for key in ("install", "upgrade", "remove"):
            print(f"  {key}: " + (", ".join(transaction[key]) or "none"))
        require(not transaction["remove"], "APT proposes removing installed packages; resolve this shared dependency transaction before retry")
        require(confirm("Apply the reviewed native package changes?"), "Package preparation cancelled")
        # Keep APT's native confirmation and no-removal protection, including
        # its own current dependency resolution/locking. No -y/upgrade.
        execute(["apt-get", "install", "--no-install-recommends", "--no-remove", *transaction["packages"]])
    observed = prerequisites.discover(state["database"], state["ingress"])
    require(not observed["install"] and not observed["update_candidates"] and not observed["unresolved"],
            "Required capabilities are still unresolved: " +
            ", ".join(observed["install"] + observed["update_candidates"] + observed["unresolved"]))
    return observed


def cluster_for(state, observed):
    clusters = observed["clusters"]
    online = [c for c in clusters if c["status"].startswith("online")]
    if "cluster" in state:
        match = [c for c in online if all(c[key] == state["cluster"][key] for key in ("name", "version", "port", "owner"))]
        require(len(match) == 1, "Retained PostgreSQL cluster is not online at its reviewed identity")
        return match[0]
    require(online, "No online native PostgreSQL cluster; start the intended compatible cluster or choose an existing remote database")
    if len(online) == 1:
        return online[0]
    for i, cluster in enumerate(online, 1):
        print(f"{i}. PostgreSQL {cluster['version']} / {cluster['name']} / port {cluster['port']}")
    choice = ask_choice("Select the existing PostgreSQL cluster: ",
                        tuple(str(i) for i in range(1, len(online) + 1)))
    return online[int(choice) - 1]


def pg_admin(cluster, sql):
    argv = ["runuser", "-u", cluster["owner"], "--", "psql", "-X", "-qAt", "-w",
            "-h", "/var/run/postgresql", "-p", str(cluster["port"]), "-d", "postgres",
            "-v", "ON_ERROR_STOP=1"]
    return execute(argv, data=(sql + "\n").encode(), capture=True, confidential=True).decode().strip()


def provision_database(state, account, cluster, label, dsn):
    url = urlsplit(dsn)
    role = url.username
    password = url.password
    name = url.path[1:]
    expected = "achrix_" + uuid.UUID(state["installation"]).hex[:20] + "_" + label
    require(label in ("control", "site") and role == name == expected
            and password and re.fullmatch(r"[A-Za-z0-9_-]+", password)
            and url.hostname == "127.0.0.1" and url.port == cluster["port"],
            "Retained local database identity differs from the reviewed target")
    marker = "AChrix installation " + state["installation"]
    role_query = (f"SELECT coalesce(shobj_description(oid,'pg_authid'),'') || '|' || "
                  f"(rolcanlogin AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole "
                  f"AND NOT rolreplication AND NOT rolbypassrls)::text FROM pg_roles WHERE rolname='{role}';")
    existing = pg_admin(cluster, role_query)
    if not existing:
        # The role and ownership comment commit atomically; no passwords
        # are placed in argv, terminal transcript or returned diagnostics.
        pg_admin(cluster, f"BEGIN; CREATE ROLE {role} LOGIN; "
                          f"COMMENT ON ROLE {role} IS '{marker}'; COMMIT;")
    require(pg_admin(cluster, role_query) == marker + "|true",
            "Existing database role does not match this installation")
    database_query = f"SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname='{name}';"
    existing = pg_admin(cluster, database_query)
    if not existing:
        # psql's native password command sends an encrypted verifier, not
        # a plaintext SQL password. The two hidden answers are supplied on
        # private stdin with no controlling terminal or command-line secret.
        # Only a positively owned role without its target DB may be set on
        # reentry; never reset an already-created database owner's password.
        execute(["runuser", "-u", cluster["owner"], "--", "psql", "-X", "-q",
                 "-h", "/var/run/postgresql", "-p", str(cluster["port"]),
                 "-d", "postgres", "-v", "ON_ERROR_STOP=1", "-c", f"\\password {role}"],
                data=(password + "\n" + password + "\n").encode(),
                confidential=True, detached=True)
        pg_admin(cluster, f"CREATE DATABASE {name} OWNER {role};")
    require(pg_admin(cluster, database_query) == role, "Existing database has an unrelated owner")
    pg_admin(cluster, f"REVOKE CONNECT ON DATABASE {name} FROM PUBLIC;")
    # Check actual authentication as the intended owner, not merely the
    # presence of the client binary. Native host-plan checks schema/identity.
    test_db(account, dsn)


def test_db(account, dsn):
    url = urlsplit(dsn)
    require(url.scheme in ("postgres", "postgresql") and url.hostname,
            "Expected a PostgreSQL connection URL")
    # Match the native owner/public-schema contract for existing databases.
    # Generated local roles are independently checked for their exact least-
    # privilege shape; do not reject a compatible existing owner solely for
    # additional role attributes that the native contract does not prohibit.
    query = ("SELECT (d.datdba=r.oid AND r.rolcanlogin AND NOT r.rolsuper "
             "AND current_schema()='public')::text FROM pg_database d JOIN pg_roles r "
             "ON r.rolname=current_user WHERE d.datname=current_database()")
    # The connection URL is operator input, not host authority. Connect only
    # as the dedicated runtime account. Do not expose it in command arguments.
    result = user_run(account, ["psql", "-X", "-qAt", "-w", "-c", query],
                      extra_env={"PGDATABASE": dsn}, capture=True, confidential=True)
    require(result.strip() == b"true", "Database connection must use its non-superuser owner and public schema")


def initial_topology(state, urls):
    return {"installation_id": state["installation"], "control_database_url": urls["control"],
            "trusted_hosts": sorted({"127.0.0.1", urlsplit(state["public_url"]).hostname,
                                     urlsplit(state["management_url"]).hostname}),
            "trusted_proxies": ["127.0.0.1"] if state["ingress"] == "external" else [],
            "sites": [{"id": state["site"], "database_url": urls["site"],
                       "private_root": str(HOME / "private"),
                       "publication_root": str(HOME / "publication")}]}


def topology_bytes(topology):
    return (json.dumps(topology, indent=2, sort_keys=True) + "\n").encode()


def anchored_config(state, account, state_path, path, key, generate):
    # Record exact generated bytes before publishing to a runtime-owned path.
    # The pending copy survives interrupted publication, then is removed.
    # Missing/changed established configuration must never silently rotate
    # database credentials or the application encryption key.
    digest_key, pending_key = key + "_digest", "pending_" + key
    if digest_key not in state:
        require(not user_exists(account, path),
                f"Unowned first-use {key}; inspect retained configuration before proceeding")
        raw = generate()
        state[pending_key] = base64.b64encode(raw).decode("ascii")
        state[digest_key] = hashlib.sha256(raw).hexdigest()
        atomic_json(state_path, state)
    if pending_key in state:
        raw = base64.b64decode(state[pending_key], validate=True)
        require(hashlib.sha256(raw).hexdigest() == state[digest_key],
                f"Protected pending {key} differs from its installation identity")
        user_file(account, path, raw)
    require(user_exists(account, path),
            f"Established {key} is missing; recover the original protected configuration")
    raw = user_read(account, path)
    require(hashlib.sha256(raw).hexdigest() == state[digest_key],
            f"Retained first-use {key} changed; review the existing installation")
    if pending_key in state:
        del state[pending_key]
        atomic_json(state_path, state)
    return raw


def prepare_topology(state, account, cluster, state_path, topology_path):
    def generate():
        if state["database"] == "remote":
            urls = {"control": secret_input("Existing Control database URL (hidden): "),
                    "site": secret_input("Existing site database URL (hidden): ")}
            require(urls["control"] != urls["site"], "Control and site databases must be independent")
            for dsn in urls.values():
                test_db(account, dsn)
        else:
            urls = local_urls(state, cluster["port"])
        return topology_bytes(initial_topology(state, urls))

    raw = anchored_config(state, account, state_path, topology_path, "topology", generate)
    topology = json.loads(raw)
    require(topology["installation_id"] == state["installation"] and
            len(topology["sites"]) == 1 and topology["sites"][0]["id"] == state["site"],
            "Retained first-use topology differs from the installation identity")
    return topology


def prepare_environment(state, account, state_path, environment_path):
    def generate():
        key = base64.b64encode(secrets.token_bytes(32)).decode()
        return f"APP_ENV=production\nAPP_DEBUG=false\nAPP_KEY=base64:{key}\nSESSION_COOKIE=achrix_session\nSESSION_ENCRYPT=true\n".encode()
    anchored_config(state, account, state_path, environment_path, "environment", generate)


def prepare_config(state, account, cluster, state_path):
    config = HOME / "config"
    topology_path = config / "topology.json"
    environment_path = config / "runtime.env"
    topology = prepare_topology(state, account, cluster, state_path, topology_path)
    prepare_environment(state, account, state_path, environment_path)
    user_run(account, [sys.executable, "-c",
                       "import os,pathlib,stat,sys; os.umask(0o077); "
                       "[(p.mkdir(mode=0o700,exist_ok=True), "
                       "stat.S_ISDIR(p.lstat().st_mode) and p.stat().st_uid==os.getuid() "
                       "or sys.exit('Unowned site directory')) for p in map(pathlib.Path,sys.argv[1:])]",
                       HOME / "private", HOME / "publication"])
    if state["database"] == "local":
        for label, dsn in (("control", topology["control_database_url"]),
                           ("site", topology["sites"][0]["database_url"])):
            provision_database(state, account, cluster, label, dsn)
    return topology_path, environment_path


def runtime_manager(account):
    linger = execute(["loginctl", "show-user", str(account.pw_uid), "-p", "Linger", "--value"],
                     capture=True) if Path(f"/run/user/{account.pw_uid}").exists() else b""
    if linger.strip() != b"yes":
        execute(["loginctl", "enable-linger", account.pw_name])
    execute(["systemctl", "start", f"user@{account.pw_uid}.service"])
    user_run(account, ["systemctl", "--user", "show", "--property=Version", "--value"], capture=True)


def admit_runtime(account, archive, selection):
    # The root coordinator independently rechecks the exact public release
    # selection and bytes. Copy only the exact archive and matching native
    # tools; never execute a mutable service-owned file as root.
    with tempfile.TemporaryDirectory(prefix="achrix-installer-admission-") as temp:
        stage = Path(temp) / "tools"
        source.verify_selection(archive, selection, stage, extract_files=source.BOOTSTRAP_TOOLS)
        root = HOME / "downloads"
        artifact = root / selection.name
        receipt = root / (selection.name + ".release.json")
        # A release artifact is bounded by its verified official byte count,
        # but transport is not subject to an artificial product size cap.
        with archive.open("rb") as stream:
            user_file(account, artifact, stream=stream)
        user_file(account, receipt, (json.dumps(selection.record(), sort_keys=True, indent=2) + "\n").encode())
        tools = root / ("tools-" + selection.sha256)
        for name in sorted(source.BOOTSTRAP_TOOLS):
            user_file(account, tools / Path(name).name, (stage / name).read_bytes())
    return tools / "host-lifecycle.py", receipt


def native(account, helper, *args, capture=False):
    return user_run(account, [sys.executable, helper, "--root", HOME / "runtime", *args], capture=capture)


def resolve_receipt(path):
    require(path.is_file() and not path.is_symlink(), "Expected a local release receipt")
    record = json.loads(path.read_text())
    selection = source.resolve(source.GitHub(30), record["channel"], record["tag"], source.host_target())
    require(record == selection.record(), "The local receipt differs from the current exact published release")
    archive = path.parent / selection.name
    require(archive.is_file() and not archive.is_symlink(), "The exact selected release archive is missing")
    source.verify_selection(archive, selection)
    return archive, selection


def existing_management(state):
    # An installation that reached native readiness is no longer a first-use
    # provisioning operation. Do not reconcile its initial topology, packages,
    # database roles or APP_KEY over legitimate native management changes.
    account = service_account(state, create=False)
    digest = state["selection"]["sha256"]
    require(re.fullmatch(source.DIGEST, digest), "Invalid retained release identity")
    helper = HOME / "downloads" / ("tools-" + digest) / "host-lifecycle.py"
    status = json.loads(native(account, helper, "status", capture=True))
    require(status["installation"] == state["installation"],
            "Native installation does not match retained first-use ownership")
    print(f"Existing AChrix installation: {state['installation']}")
    print(f"Native service: {status['service_state']}")
    print("First-use provisioning is not repeated. Manage updates, recovery and retained-data reinstall in the native operations menu.")
    if confirm("Open native installation operations?"):
        native(account, helper, "menu")


def install(receipt):
    require(os.geteuid() == 0, "Host provisioning requires an authorized root operator; native runtime remains non-root")
    with state_lock() as state_path:
        state = read_state(state_path)
        if state is not None and state.get("native_prepared") is True:
            existing_management(state)
            return
        archive, selection = resolve_receipt(receipt)
        if state is not None:
            require(state["selection"] == selection.record(),
                    f"Retained installation uses {state['selection']['tag']}; resume with that exact tag or use native management")
            print(f"Retained installation: {state['installation']}")
        else:
            state = collect(selection)
        plan = prerequisites.discover(state["database"], state["ingress"])
        if not review(state, plan):
            print("Cancelled; no package, account, database or service changes requested.")
            return
        if not state_path.exists():
            require(not HOME.exists() and not HOME.is_symlink(),
                    f"Unowned directory {HOME}; no host preparation was started")
            try:
                pwd.getpwnam(USER)
            except KeyError:
                pass
            else:
                raise InstallError(f"Account {USER} already exists without this installation's ownership")
            # Protect exact identity/selection before creating any resources.
            atomic_json(state_path, state)
        observed = provision_packages(state, plan)
        cluster = None
        if state["database"] == "local":
            cluster = cluster_for(state, observed)
            if "cluster" not in state:
                state["cluster"] = {key: cluster[key] for key in ("name", "version", "port", "owner")}
                atomic_json(state_path, state)
        account = service_account(state)
        runtime_manager(account)
        topology, environment = prepare_config(state, account, cluster, state_path)
        helper, admitted_receipt = admit_runtime(account, archive, selection)
        native(account, helper, "configure", "--topology", topology, "--environment", environment,
               "--port", str(state["port"]))
        plan = json.loads(native(account, helper, "plan", "--release-receipt", admitted_receipt, capture=True))
        print(json.dumps(plan, indent=2))
        require(confirm("Apply this exact native lifecycle plan?"), "Native installation cancelled; resume the retained setup")
        native(account, helper, "apply", "--release-receipt", admitted_receipt, "--yes",
               "--expected-review", plan["review_digest"])
        native(account, helper, "setup", "--site", state["site"], "--public-url", state["public_url"],
               "--management-url", state["management_url"])
        status = json.loads(native(account, helper, "status", capture=True))
        require(status["running_exact_artifact"] and status["owned_loopback_listener"]
                and status["enabled"] == "enabled", "Native service or boot registration not verified")
        diagnostics = json.loads(native(account, helper, "diagnostics", "--site", state["site"],
                                        "--summary-json", capture=True))
        site = diagnostics["selected_site"]
        require(diagnostics["control_ready"] and all(site[key] for key in
                ("site_ready", "private_root_owned", "registered", "enabled", "administrator_observed")),
                "Native setup is incomplete; resume setup before claiming installation readiness")
        state["native_prepared"] = True
        atomic_json(state_path, state)
        print(f"Native service is running. Management: {state['management_url']}")
        print("Verify the site and administrator sign-in. This candidate does not yet claim full installation acceptance.")
        print("Reopen the installer to reach existing native installation operations.")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--receipt", type=Path, required=True)
    args = parser.parse_args()
    try:
        install(args.receipt.absolute())
    except (InstallError, OSError, ValueError, KeyError, TypeError, EOFError, KeyboardInterrupt) as exc:
        raise SystemExit(f"AChrix installer: {exc}") from None


if __name__ == "__main__":
    main()
