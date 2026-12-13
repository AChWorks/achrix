#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""First-use provisioning coordinator for the existing AChrix host lifecycle.

Unqualified development candidate: local-evaluation / externally managed
ingress only. Official launcher integration is under development; real host
qualification is not complete. The native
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
import shlex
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

STATE = source.INSTALLER_STATE.parent
HOME = Path("/var/lib/achrix")
USER = "achrix"
ENV = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C.UTF-8"}


class InstallError(ValueError):
    pass


class InstallCancelled(Exception):
    pass


class PreviousInput(Exception):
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
    return source.read_installer_state(path)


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


def field_input(prompt):
    value = input(prompt).strip()
    if value == ":cancel":
        raise InstallCancelled()
    if value == ":back":
        raise PreviousInput()
    return value


def ask_choice(prompt, choices, default=None):
    while True:
        value = field_input(prompt).lower() or default
        if value in choices:
            return value
        print("Choose " + " or ".join(choices) + ".")


def ask_address(prompt, default=None):
    while True:
        try:
            return address(field_input(prompt) or default or "")
        except ValueError:
            print("Enter a valid HTTP(S) address without credentials, query or fragment.")


def collect(selection, retained=None):
    print("AChrix / First installation")
    print(f"Release: {selection.tag} ({selection.channel})")
    print("Use :back to review the previous input or :cancel to stop.")
    values = dict(retained or {})
    values.setdefault("database", "local")
    values.setdefault("ingress", "local")
    if "port" not in values:
        values["port"] = choose_port()
    fields = ["database", "ingress", "public_url", "management_url"]
    step = 0
    while step < len(fields):
        key = fields[step]
        if step >= 2 and values["ingress"] == "local":
            public = f"http://127.0.0.1:{values['port']}/"
            values.update(public_url=public, management_url=public + "management")
            break
        default = values.get(key)
        try:
            if key == "database":
                values[key] = ask_choice(f"Database [local / remote] ({default}): ", ("local", "remote"), default)
            elif key == "ingress":
                previous = default
                values[key] = ask_choice(f"Ingress [local / external] ({default}): ", ("local", "external"), default)
                if previous != values[key] and previous == "local":
                    values.pop("public_url", None)
                    values.pop("management_url", None)
            else:
                label = "Website URL" if key == "public_url" else "Management URL"
                values[key] = ask_address(label + (f" ({default})" if default else "") + ": ", default)
        except PreviousInput:
            if step == 0:
                raise InstallCancelled() from None
            step -= 1
            continue
        step += 1
    values.setdefault("format", "achrix-first-use-v1")
    values.setdefault("installation", str(uuid.uuid4()))
    values.setdefault("site", str(uuid.uuid4()))
    values["selection"] = selection.record()
    if values["database"] != "local":
        values.pop("cluster", None)
    values.pop("native_binding_preview", None)
    return values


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
    try:
        choice = ask_choice("Select the existing PostgreSQL cluster: ",
                            tuple(str(i) for i in range(1, len(online) + 1)))
    except PreviousInput:
        raise InstallCancelled() from None
    return online[int(choice) - 1]


def pg_admin(cluster, sql):
    argv = ["runuser", "-u", cluster["owner"], "--", "psql", "-X", "-qAt", "-w",
            "-h", "/var/run/postgresql", "-p", str(cluster["port"]), "-d", "postgres",
            "-v", "ON_ERROR_STOP=1"]
    return execute(argv, data=(sql + "\n").encode(), capture=True, confidential=True).decode().strip()


def provision_database(state, cluster, label, dsn, probe):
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
    return probe(dsn)


def test_db(account, helper, receipt, selection, dsn):
    # The compiled native connection helper already owns libpq URI handling,
    # private service files and redaction for capture/restore. A URI in
    # PGDATABASE is not expanded by libpq, so do not duplicate that parser.
    archive = receipt.parent / selection.name
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("check-artifact.py"),
                                archive, "--sha256", selection.sha256, "--source", selection.source_commit,
                                "--check-native", "--probe-database"],
                       data=dsn.encode(), capture=True, confidential=True)
        result = json.loads(raw)
        source.verify_build(result["build"], selection)
        identity = result["database"]
        require(isinstance(identity, dict) and identity.get("owned") is True,
                "Database connection must use its non-superuser owner and public schema")
        return identity
    except (InstallError, ValueError, KeyError, TypeError):
        raise InstallError("Cannot verify the selected PostgreSQL database and native client tools; check endpoint, authentication, ownership and pg_dump/pg_restore compatibility") from None


def verify_independent_databases(control, site):
    # Equal observed server endpoints and database/role identities cannot
    # satisfy the separate owner/resource contract. Native ownership admission
    # still checks the actual targets and retained schema before migrations.
    same_endpoint = (control["address"] is not None and control["port"] is not None
                     and (control["address"], control["port"]) == (site["address"], site["port"]))
    require(not same_endpoint or (control["database_oid"] != site["database_oid"] and
                                  control["role"] != site["role"]),
            "Control and site must have independent databases and owners")


def initial_topology(state, urls):
    return {"installation_id": state["installation"], "control_database_url": urls["control"],
            "trusted_hosts": sorted({"127.0.0.1", *state.get("native_binding_preview", {}).get("hosts",
                                     [urlsplit(state["public_url"]).hostname, urlsplit(state["management_url"]).hostname])}),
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


def prepare_topology(state, account, cluster, state_path, topology_path, probe=None):
    def generate():
        if state["database"] == "remote":
            urls = {"control": secret_input("Existing Control database URL (hidden): "),
                    "site": secret_input("Existing site database URL (hidden): ")}
            require(urls["control"] != urls["site"], "Control and site databases must be independent")
            require(probe is not None, "Native database compatibility probe is required")
            verify_independent_databases(probe(urls["control"]), probe(urls["site"]))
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


def prepare_config(state, account, cluster, state_path, probe):
    config = HOME / "config"
    topology_path = config / "topology.json"
    environment_path = config / "runtime.env"
    topology = prepare_topology(state, account, cluster, state_path, topology_path, probe)
    prepare_environment(state, account, state_path, environment_path)
    user_run(account, [sys.executable, "-c",
                       "import os,pathlib,stat,sys; os.umask(0o077); "
                       "[(p.mkdir(mode=0o700,exist_ok=True), "
                       "stat.S_ISDIR(p.lstat().st_mode) and p.stat().st_uid==os.getuid() "
                       "or sys.exit('Unowned site directory')) for p in map(pathlib.Path,sys.argv[1:])]",
                       HOME / "private", HOME / "publication"])
    if state["database"] == "local":
        identities = [provision_database(state, cluster, label, dsn, probe)
                      for label, dsn in (("control", topology["control_database_url"]),
                                         ("site", topology["sites"][0]["database_url"]))]
        verify_independent_databases(*identities)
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
        runtime_tools = source.BOOTSTRAP_TOOLS | {"scripts/installer-ingress.py"}
        source.verify_selection(archive, selection, stage, extract_files=runtime_tools)
        root = HOME / "downloads"
        artifact = root / selection.name
        receipt = root / (selection.name + ".release.json")
        # A release artifact is bounded by its verified official byte count,
        # but transport is not subject to an artificial product size cap.
        with archive.open("rb") as stream:
            user_file(account, artifact, stream=stream)
        user_file(account, receipt, (json.dumps(selection.record(), sort_keys=True, indent=2) + "\n").encode())
        tools = root / ("tools-" + selection.sha256)
        for name in sorted(runtime_tools):
            user_file(account, tools / Path(name).name, (stage / name).read_bytes())
    return tools / "host-lifecycle.py", receipt


def preview_installation(account, helper, receipt, selection, state, state_path):
    archive = receipt.parent / selection.name
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("check-artifact.py"),
                                archive, "--sha256", selection.sha256, "--source", selection.source_commit,
                                "--check-native", "--bindings", state["public_url"], state["management_url"]], capture=True)
        result = json.loads(raw)
        source.verify_build(result["build"], selection)
        binding = result["bindings"]
        require(isinstance(binding["hosts"], list) and all(isinstance(h, str) for h in binding["hosts"]),
                "Native binding preview did not return hostnames")
        for field in ("public_url", "management_url"):
            address(binding[field])
    except (InstallError, ValueError, KeyError, TypeError):
        raise InstallError("Native executable or binding preview failed; inspect the exact artifact/addresses. No new database setup was started in this step.") from None
    if "native_binding_preview" in state:
        require(state["native_binding_preview"] == binding,
                "Native binding preview changed; review retained configuration")
    else:
        require("topology_digest" not in state,
                "Existing prepared topology needs its original native configuration review")
        state["native_binding_preview"] = binding
        state.update(public_url=binding["public_url"], management_url=binding["management_url"])
        atomic_json(state_path, state)
    return binding


def native(account, helper, *args, capture=False):
    return user_run(account, [sys.executable, helper, "--root", HOME / "runtime", *args], capture=capture)


def resolve_receipt(path):
    source.protected_root_directory(path.parent)
    require(path.is_file() and not path.is_symlink(), "Expected a local release receipt")
    record = source.read_receipt(path)
    selection = source.resolve(source.GitHub(30), record.channel, record.tag, source.host_target())
    require(record == selection, "The local receipt differs from the current exact published release")
    archive = path.parent / selection.name
    require(archive.is_file() and not archive.is_symlink(), "The exact selected release archive is missing")
    parent = path.parent.lstat()
    info = archive.lstat()
    require(stat.S_ISDIR(parent.st_mode) and parent.st_uid == 0 and not parent.st_mode & 0o022
            and info.st_uid == 0 and not info.st_mode & 0o022,
            "Use the official root-operated launcher to prepare exact artifacts in a protected directory")
    source.verify_selection(archive, selection)
    return archive, selection


def operator_command(account, script, *args):
    runtime = f"/run/user/{account.pw_uid}"
    return shlex.join(["runuser", "-u", account.pw_name, "--", "env",
                       f"HOME={account.pw_dir}", f"XDG_RUNTIME_DIR={runtime}",
                       f"DBUS_SESSION_BUS_ADDRESS=unix:path={runtime}/bus",
                       sys.executable, "-I", str(script), *map(str, args)])


def management_command(account, helper):
    return operator_command(account, helper, "--root", HOME / "runtime", "menu")


def observe_management(account, helper, url):
    # Run the exact admitted network diagnostic as the dedicated runtime
    # identity. The guest response may contain a session and CSRF token;
    # only the diagnostic's small structured observation leaves that process.
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("installer-ingress.py"),
                                "probe-management", url], capture=True, confidential=True)
        result = json.loads(raw)
        state = result.get("state")
        if state not in ("guest-management-verified", "unexpected-http-status",
                         "unexpected-management-page", "page-preview-incomplete",
                         "tls-unverified", "unreachable") or result.get("administrator_login_verified") is not False:
            raise ValueError("Invalid guest management observation")
        status = result.get("http_status")
        if status is not None and (type(status) is not int or not 100 <= status <= 599):
            raise ValueError("Invalid HTTP status observation")
        return {"state": state, "http_status": status,
                "tls_verified": result.get("tls_verified") is True,
                "administrator_login_verified": False}
    except (InstallError, OSError, ValueError, KeyError, TypeError, AttributeError):
        return {"state": "probe-unavailable", "http_status": None,
                "tls_verified": False, "administrator_login_verified": False}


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
    print("Offline management command (authorized host operator): " + management_command(account, helper))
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
            if "topology_digest" not in state and confirm("Edit retained first-use inputs?"):
                state = collect(selection, state)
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
        else:
            # Persist reviewed edits only before any topology is anchored.
            atomic_json(state_path, state)
        observed = provision_packages(state, plan)
        cluster = None
        if state["database"] == "local":
            cluster = cluster_for(state, observed)
            if "cluster" not in state:
                state["cluster"] = {key: cluster[key] for key in ("name", "version", "port", "owner")}
                atomic_json(state_path, state)
        account = service_account(state)
        helper, admitted_receipt = admit_runtime(account, archive, selection)
        preview_installation(account, helper, admitted_receipt, selection, state, state_path)
        runtime_manager(account)
        def probe(dsn):
            return test_db(account, helper, admitted_receipt, selection, dsn)
        topology, environment = prepare_config(state, account, cluster, state_path, probe)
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
        observation = observe_management(account, helper, state["management_url"])
        print("Management endpoint: " + observation["state"])
        if observation["state"] != "guest-management-verified":
            print("The management page could not be verified. Native service preparation is retained; check the selected ingress.")
            print("Retry the guest endpoint check: " + operator_command(
                account, helper.with_name("installer-ingress.py"), "probe-management", state["management_url"]))
        elif observation["tls_verified"]:
            print("The exact guest management page and HTTPS certificate were observed.")
        else:
            print("The exact guest management page was observed; public HTTPS is not verified.")
        print("Administrator sign-in and public site serving require separate verification.")
        print("Management command (authorized host operator): " + management_command(account, helper))


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--receipt", type=Path, required=True)
    args = parser.parse_args()
    try:
        install(args.receipt.absolute())
    except (InstallCancelled, PreviousInput):
        print("Cancelled; retained preparation, if any, can be resumed.")
    except (InstallError, OSError, ValueError, KeyError, TypeError, EOFError, KeyboardInterrupt) as exc:
        raise SystemExit(f"AChrix installer: {exc}") from None


if __name__ == "__main__":
    main()
