#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""First-use provisioning coordinator for the existing AChrix host lifecycle.

Unqualified development candidate: local-evaluation, externally managed and
reviewed direct HTTPS ingress. Official launcher integration is under development; real host
qualification is not complete. The native
application owns migrations, registration, account setup and data. Host
privilege is used for dedicated accounts, native packages, local DBs and
reviewed native ingress effects only.
No binary, setup or maintenance command runs as root.
"""
import argparse
import base64
import errno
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
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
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
ingress = sibling("installer_ingress", "installer-ingress.py")

STATE = source.INSTALLER_STATE.parent
HOME = source.RUNTIME_HOME
USER = source.RUNTIME_USER
ENV = source.host_environment()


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
    return source.validate_runtime_account(state, account)


def user_run(account, argv, *, extra_env=None, **options):
    env = {**source.runtime_environment(account), **(extra_env or {})}
    # runuser changes identity before any application/installer file is opened.
    return execute(source.runtime_argv(account, argv), env=env, **options)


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
    site = urlsplit(result["site"])
    result["site_runtime"] = f"postgres://{site.username}_runtime:{secrets.token_urlsafe(32)}@127.0.0.1:{port}/{site.path[1:]}"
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


def ask_address(prompt, default=None, *, https=False):
    while True:
        try:
            value = address(field_input(prompt) or default or "")
            require(not https or urlsplit(value).scheme == "https",
                    "Direct public ingress needs HTTPS")
            return value
        except ValueError:
            print("Enter a valid " + ("HTTPS" if https else "HTTP(S)") +
                  " address without credentials, query or fragment.")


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
                values[key] = ask_choice(f"Ingress [local / direct / external] ({default}): ",
                                         ("local", "direct", "external"), default)
                if previous != values[key] and previous == "local":
                    values.pop("public_url", None)
                    values.pop("management_url", None)
            else:
                label = "Website URL" if key == "public_url" else "Management URL"
                direct = values["ingress"] == "direct"
                if direct and key == "management_url" and not default:
                    default = values["public_url"].rstrip("/") + "/management"
                values[key] = ask_address(label + (f" ({default})" if default else "") + ": ", default,
                                          https=direct)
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
    print("Test transient user execution. If the user bus is missing, reload user units and start dbus.socket after any reviewed package repair.")
    print("Prerequisites: " + (", ".join(plan["install"] + plan["update_candidates"]) or "reuse available tools"))
    print(f"Database: {state['database']}; separate Control and first-site owners")
    print(f"Website: {state['public_url']}")
    print(f"Management: {state['management_url']}")
    if state["ingress"] == "external":
        print("External ingress/TLS remains operator-managed; it is not provisioned or claimed here.")
    elif state["ingress"] == "direct":
        print("Direct HTTPS: use the selected native Nginx service and matching publication adapter.")
        print("Certificate and exact service/configuration effects are reviewed before activation.")
    else:
        print("Loopback evaluation only; public static serving is not configured.")
    print("No unrelated packages, roles, databases or services will be adopted.")
    print("Native migrations and first-site setup will use the existing lifecycle.")
    return confirm("Prepare this installation?")


def apply_package_changes(packages):
    # This is the accepted native manager path, not a universal package
    # installer. Never silently substitute an OS upgrade.
    if packages:
        try:
            transaction = prerequisites.transaction(packages)
        except prerequisites.PrerequisiteError:
            if not confirm("APT simulation could not resolve packages. Refresh package indexes and retry?"):
                raise InstallCancelled("Package index refresh declined")
            execute(["apt-get", "update"])
            transaction = prerequisites.transaction(packages)
        print("Native APT transaction:")
        if packages == ["dbus-user-session"]:
            print("  requested: " + transaction["packages"][0])
        for key in ("install", "upgrade", "remove"):
            print(f"  {key}: " + (", ".join(transaction[key]) or "none"))
        require(not transaction["remove"], "APT proposes removing installed packages; resolve this shared dependency transaction before retry")
        if not confirm("Apply the reviewed native package changes?"):
            raise InstallCancelled("Native package transaction declined")
        # Keep APT's native confirmation and no-removal protection, including
        # its own current dependency resolution/locking. No -y/upgrade.
        execute(["apt-get", "install", "--no-install-recommends", "--no-remove", *transaction["packages"]])

def provision_packages(state, plan):
    apply_package_changes(plan["install"] + plan["update_candidates"])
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


def provision_site_runtime(state, cluster, pool, owner_identity, probe):
    url = urlsplit(pool["runtime_database_url"])
    installation = str(uuid.UUID(state["installation"]))
    require(installation == state["installation"], "Expected canonical installation identity")
    database = "achrix_" + uuid.UUID(installation).hex[:20] + "_site"
    role = database + "_runtime"
    password = url.password
    require(url.username == role and url.path == "/" + database
            and url.hostname == "127.0.0.1" and url.port == cluster["port"]
            and not url.query and not url.fragment
            and password and re.fullmatch(r"[A-Za-z0-9_-]+", password),
            "Retained local runtime connection differs from the reviewed target")
    marker = "AChrix installation " + installation + " site runtime"
    observed_owner = pg_admin(cluster, f"SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname='{database}';")
    require(observed_owner == database and owner_identity["role"] == database,
            "Site runtime requires the independently verified site owner")
    role_query = (f"SELECT coalesce(shobj_description(oid,'pg_authid'),'') || '|' || "
                  f"(rolcanlogin AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole "
                  f"AND NOT rolreplication AND NOT rolbypassrls "
                  f"AND NOT EXISTS(SELECT 1 FROM pg_auth_members WHERE member=pg_roles.oid))::text "
                  f"FROM pg_roles WHERE rolname='{role}';")
    if not pg_admin(cluster, role_query):
        # Password and login ownership/CONNECT commit together. An
        # interrupted native transaction leaves no half-created login.
        execute(["runuser", "-u", cluster["owner"], "--", "psql", "-X", "-q",
                 "-h", "/var/run/postgresql", "-p", str(cluster["port"]),
                 "-d", "postgres", "-v", "ON_ERROR_STOP=1",
                 "-c", f"BEGIN; CREATE ROLE {role} LOGIN;",
                 "-c", f"\\password {role}",
                 "-c", f"COMMENT ON ROLE {role} IS '{marker}'; GRANT CONNECT ON DATABASE {database} TO {role}; COMMIT;"],
                data=(password + "\n" + password + "\n").encode(), confidential=True, detached=True)
    require(pg_admin(cluster, role_query) == marker + "|true",
            "Existing site runtime role does not match this installation")
    # Reentry observes the retained login. Never reset its password,
    # grant new memberships, or silently repair external privilege drift.
    runtime = probe(pool["runtime_database_url"], runtime=True)
    require(runtime["role"] == role, "Retained site runtime login differs from the reviewed role")
    verify_site_runtime(owner_identity, runtime)
    return runtime


def test_db(account, helper, receipt, selection, dsn, *, runtime=False):
    # The compiled native connection helper already owns libpq URI handling,
    # private service files and redaction for capture/restore. A URI in
    # PGDATABASE is not expanded by libpq, so do not duplicate that parser.
    archive = receipt.parent / selection.name
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("check-artifact.py"),
                                archive, "--sha256", selection.sha256, "--source", selection.source_commit,
                                "--check-native", "--probe-runtime" if runtime else "--probe-database"],
                       data=dsn.encode(), capture=True, confidential=True)
        result = json.loads(raw)
        source.verify_build(result["build"], selection)
        identity = result["database"]
        require(isinstance(identity, dict) and identity.get("restricted" if runtime else "owned") is True,
                "Database connection does not match its selected owner or restricted runtime role")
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


def verify_site_runtime(owner, runtime, control=None):
    # Compare the actual native server instance and database, not URL
    # spelling or a database OID that may collide across clusters. A
    # server restart during preflight requires a fresh observation.
    fields = ("database", "database_oid", "address", "port", "server_version", "server_started")
    require(runtime["restricted"] is True and runtime["role"] != owner["role"],
            "Site runtime connection must use a separate restricted login")
    require(all(runtime[key] == owner[key] for key in fields),
            "Site runtime connection resolves a different physical database")
    if control is not None:
        same_server = all(runtime[key] == control[key] for key in ("address", "port", "server_started"))
        require(not same_server or runtime["role"] != control["role"],
                "Site runtime login must be independent of the Control owner")


def direct_publication_root(state):
    """Keep publication traversal separate from the protected runtime home.

    The installation UUID names an owned namespace below the same native
    state parent. The runtime owns the immediate parent of the root, so
    native same-filesystem restore can stage and replace the root.
    """
    identity = str(uuid.UUID(state["installation"]))
    require(identity == state["installation"], "Expected canonical installation identity")
    return HOME.with_name(HOME.name + "-public-" + identity) / "site" / "publication"


def publication_root(state):
    return direct_publication_root(state) if state["ingress"] == "direct" else HOME / "publication"


def prepare_direct_parent(state, account):
    """Resume only the namespace already selected by protected topology.

    The container and its parent stay root-controlled. Root never traverses
    into the runtime-owned subtree to change its files.
    """
    root = direct_publication_root(state)
    container = root.parent.parent
    require("topology_digest" in state, "Review the protected topology before preparing publication storage")
    source.protected_root_directory(container.parent)
    container.mkdir(mode=0o700, exist_ok=True)
    source.protected_root_directory(container)
    require(set(os.listdir(container)) <= {"site"}, "Unowned entries in direct publication namespace")
    container.chmod(0o711)
    source.sync_dir(container.parent)
    parent = root.parent
    parent.mkdir(mode=0o700, exist_ok=True)
    fd = os.open(parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        meta = os.fstat(fd)
        require(meta.st_uid in (0, account.pw_uid) and not meta.st_mode & 0o022,
                "Publication staging parent is not owned by this installation")
        if meta.st_uid == 0:
            # A crash between mkdir and handover leaves only an empty owned
            # directory. Never adopt an existing populated root-owned tree.
            require(not os.listdir(fd), "Unowned publication staging parent")
            os.fchown(fd, account.pw_uid, account.pw_gid)
        else:
            require(meta.st_gid == account.pw_gid, "Publication staging parent group differs from the runtime account")
        os.fchmod(fd, 0o711)
        os.fsync(fd)
    finally:
        os.close(fd)
    source.sync_dir(container)
    return root


# Run as the dedicated runtime user, never as root in a user-writable tree.
# The open descriptor protects the permission update against pathname swaps.
USER_SITE_ROOTS = """import os, pathlib, stat, sys
os.umask(0o077)
private, publication = map(pathlib.Path, sys.argv[1:3])
direct = sys.argv[3] == 'direct'
roots = [(private, 0o700), (publication, 0o755 if direct else 0o700)]
roots.extend((pathlib.Path(value), 0o700) for value in sys.argv[4:])
for path, mode in roots:
    try:
        path.mkdir(mode=0o700)
        created = True
    except FileExistsError:
        created = False
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise SystemExit('Unowned site directory')
        # Preserve manually provisioned local/external root modes. Direct
        # first use requires traversable publication and a private data root.
        if created or direct:
            os.fchmod(fd, mode)
        os.fsync(fd)
    finally:
        os.close(fd)
"""


def prepare_site_roots(state, account, topology):
    root = publication_root(state)
    require(topology["sites"][0]["private_root"] == str(HOME / "private")
            and topology["sites"][0]["publication_root"] == str(root),
            "Retained site roots differ from the selected first-use profile")
    if state["ingress"] == "direct":
        prepare_direct_parent(state, account)
    media_roots = [Path(pool["root"]) for pool in topology.get("media_pools", [])]
    require(all(path == HOME / "media" for path in media_roots),
            "Retained Media root differs from the selected first-use profile")
    user_run(account, [sys.executable, "-c", USER_SITE_ROOTS,
                       HOME / "private", root, state["ingress"], *media_roots])


def initial_topology(state, urls):
    pool_id = str(uuid.uuid4())
    pool = {"id": pool_id, "placement": "shared", "database_url": urls["site"],
            "runtime_database_url": urls["site_runtime"]}
    media_id = str(uuid.uuid4())
    media = {"id": media_id, "placement": "shared", "root": str(HOME / "media")}
    return {"installation_id": state["installation"], "control_database_url": urls["control"],
            "trusted_hosts": sorted({"127.0.0.1", *state.get("native_binding_preview", {}).get("hosts",
                                     [urlsplit(state["public_url"]).hostname, urlsplit(state["management_url"]).hostname])}),
            "trusted_proxies": ["127.0.0.1"] if state["ingress"] in ("external", "direct") else [],
            "site_data_pools": [pool], "media_pools": [media],
            "sites": [{"id": state["site"], "data_pool_id": pool_id, "media_pool_id": media_id,
                       "private_root": str(HOME / "private"),
                       "publication_root": str(publication_root(state))}]}

def topology_bytes(topology):
    return (json.dumps(topology, indent=2, sort_keys=True) + "\n").encode()


def anchored_config(state, account, state_path, path, key, generate, *, validate_retained=None):
    # Record exact generated bytes before publishing to a runtime-owned path.
    # The pending copy survives interrupted publication, then is removed.
    # Missing/changed established configuration must never silently rotate
    # database credentials or the application encryption key.
    digest_key, pending_key = key + "_digest", "pending_" + key
    reentry = digest_key in state
    if not reentry:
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
        # An interrupted Remote selection is still an exact protected
        # proposal. Revalidate before publishing it or retiring its only
        # recovery copy, without generating replacement credentials.
        if reentry and validate_retained is not None:
            validate_retained(raw)
        user_file(account, path, raw)
    require(user_exists(account, path),
            f"Established {key} is missing; recover the original protected configuration")
    raw = user_read(account, path)
    require(hashlib.sha256(raw).hexdigest() == state[digest_key],
            f"Retained first-use {key} changed; review the existing installation")
    if pending_key in state:
        del state[pending_key]
        atomic_json(state_path, state)
    elif reentry and validate_retained is not None:
        validate_retained(raw)
    return raw


def collect_remote_urls(probe):
    """Keep all three accepted remote inputs private until they validate."""
    require(probe is not None, "Native database compatibility probe is required")
    urls, identities = {}, {}
    fields = ("control", "site", "site_runtime")
    labels = {"control": "Control", "site": "Site", "site_runtime": "Site runtime"}
    step = 0
    while step < len(fields):
        label = fields[step]
        suffix = " (hidden; Enter retains accepted input)" if label in urls else " (hidden)"
        candidate = secret_input(f"Existing {labels[label]} database URL{suffix}: ")
        if candidate == ":cancel":
            raise InstallCancelled("Remote database selection cancelled")
        if candidate == ":back":
            if not step:
                raise InstallCancelled("Remote database selection cancelled")
            step -= 1
            continue
        candidate = candidate or urls.get(label)
        if not candidate:
            print("Enter the database URL, :back or :cancel.")
            continue
        try:
            if label == "site_runtime":
                require(candidate not in (urls["control"], urls["site"]),
                        "Site runtime must have independent credentials")
                identity = probe(candidate, runtime=True)
                verify_site_runtime(identities["site"], identity, identities["control"])
            else:
                identity = probe(candidate)
                if label == "site":
                    require(candidate != urls["control"], "Control and site databases must be independent")
                    verify_independent_databases(identities["control"], identity)
        except (InstallError, ValueError, KeyError, TypeError):
            # The native check may fail with private connection details.
            # Only the unresolved field is retried; never print the input.
            if label == "site_runtime":
                print("Cannot verify the Site runtime database: use a separate restricted login on the same Site database. Correct that connection or use :back / :cancel.")
            else:
                print(f"Cannot verify the {labels[label]} database as an independent compatible target. Correct that connection or use :back / :cancel.")
            continue
        urls[label], identities[label] = candidate, identity
        step += 1
    return urls


def prepare_topology(state, account, cluster, state_path, topology_path, probe=None):
    def generate():
        if state["ingress"] == "direct":
            container = direct_publication_root(state).parent.parent
            require(not container.exists() and not container.is_symlink(),
                    "Unowned direct publication namespace; inspect before preparing topology")
        if state["database"] == "remote":
            urls = collect_remote_urls(probe)
        else:
            urls = local_urls(state, cluster["port"])
        return topology_bytes(initial_topology(state, urls))

    def decode(raw):
        topology = json.loads(raw)
        require(topology["installation_id"] == state["installation"] and
                len(topology["sites"]) == 1 and topology["sites"][0]["id"] == state["site"],
                "Retained first-use topology differs from the installation identity")
        pool = next(p for p in topology["site_data_pools"] if p["id"] == topology["sites"][0]["data_pool_id"])
        require(bool(pool.get("runtime_database_url")),
                "Retained topology needs its independent Site runtime database URL; recover the reviewed configuration")
        return topology, pool

    def validate_retained(raw):
        topology, pool = decode(raw)
        if state["database"] == "remote":
            require(probe is not None, "Native database compatibility probe is required")
            control = probe(topology["control_database_url"])
            site = probe(pool["database_url"])
            verify_independent_databases(control, site)
            verify_site_runtime(site, probe(pool["runtime_database_url"], runtime=True), control)

    raw = anchored_config(state, account, state_path, topology_path, "topology", generate,
                          validate_retained=validate_retained)
    return decode(raw)[0]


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
    prepare_site_roots(state, account, topology)
    if state["database"] == "local":
        pool = next(p for p in topology["site_data_pools"] if p["id"] == topology["sites"][0]["data_pool_id"])
        control = provision_database(state, cluster, "control", topology["control_database_url"], probe)
        site = provision_database(state, cluster, "site", pool["database_url"], probe)
        verify_independent_databases(control, site)
        provision_site_runtime(state, cluster, pool, site, probe)
    return topology_path, environment_path


def runtime_check(account, argv, *, missing_unit=False):
    # Keep stderr private even for a failed runuser/PAM invocation. Only the
    # specific local transport failure can lead to user bus provisioning.
    phase = "transient execution" if argv[0] == "systemd-run" else argv[2]
    try:
        result = subprocess.run(source.runtime_argv(account, argv), env=source.runtime_environment(account),
                                capture_output=True, timeout=30, check=False)
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise InstallError(f"Runtime {argv[0]} {phase}: {type(exc).__name__}; inspect the user manager before retry") from None
    if missing_unit and result.returncode == 4 and result.stdout.strip() == b"not-found" and not result.stderr:
        return b"not-found"
    if result.returncode:
        reason = "check runtime permissions and user manager logs"
        if result.stderr.strip().endswith(b": Permission denied"):
            reason = "permission denied; check runtime permissions"
        if (argv[0] == "systemd-run" and result.returncode == 1 and
                result.stderr.strip() == b"Failed to connect to user scope bus via local transport: No such file or directory"):
            try:
                Path(f"/run/user/{account.pw_uid}/bus").lstat()
            except FileNotFoundError:
                return None
            reason = "user bus path exists but connection failed; inspect the user bus"
        raise InstallError(f"Runtime {argv[0]} {phase} failed (exit {result.returncode}); {reason} before retry")
    return result.stdout.strip()


def runtime_execution(account):
    # Match the lifecycle's noninteractive maintenance path. Let systemd
    # allocate a fresh unit name, independent of any pending native operation.
    probe = ["systemd-run", "--user", "--quiet", "--wait", "--collect",
             "--expand-environment=no", "--pipe", "/usr/bin/true"]
    if runtime_check(account, probe) is not None:
        return
    print("Runtime systemd-run transient execution failed (exit 1). The runtime user bus is missing.")

    def control(*args, **options):
        return runtime_check(account, ["systemctl", "--user", *args], **options)

    def load_state(unit):
        return control("show", "--property=LoadState", "--value", unit, missing_unit=True)

    # Reentry after APT may only need a reload and socket start.
    control("daemon-reload")
    socket_state = load_state("dbus.socket")
    if socket_state == b"not-found" and load_state("dbus.service") == b"not-found":
        require(prerequisites.apt_manager(),
                "Missing runtime user bus; provision a compatible user bus provider and retry")
        apply_package_changes(["dbus-user-session"])
        control("daemon-reload")
        socket_state = load_state("dbus.socket")
    require(socket_state == b"loaded",
            "Runtime dbus.socket unavailable; inspect existing user units and masking before retry")
    control("start", "dbus.socket")
    require(runtime_check(account, probe) is not None,
            "Runtime systemd-run failed again (exit 1); inspect the missing user bus after socket start before retry")


def runtime_manager(account):
    linger = execute(["loginctl", "show-user", str(account.pw_uid), "-p", "Linger", "--value"],
                     capture=True) if Path(f"/run/user/{account.pw_uid}").exists() else b""
    if linger.strip() != b"yes":
        execute(["loginctl", "enable-linger", account.pw_name])
    execute(["systemctl", "start", f"user@{account.pw_uid}.service"])
    require(execute(["loginctl", "show-user", str(account.pw_uid), "-p", "Linger", "--value"],
                    capture=True).strip() == b"yes", "Runtime linger unavailable; inspect logind before retry")
    try:
        runtime_execution(account)
    except (ValueError, OSError) as exc:
        reason = type(exc).__name__ if isinstance(exc, OSError) else str(exc)
        raise InstallError(f"Runtime preparation: {reason}. Reviewed host changes may remain. "
                           "Inspect the runtime user manager and retry the same release before database setup.") from None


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


def checked_binding_preview(result, selection):
    source.verify_build(result["build"], selection)
    binding = result["bindings"]
    require(isinstance(binding["hosts"], list) and all(isinstance(h, str) for h in binding["hosts"]),
            "Native binding preview did not return hostnames")
    for field in ("public_url", "management_url"):
        address(binding[field])
    return binding


def early_native_preview(archive, selection, state):
    """Preview admitted public executable bytes before avoidable host effects.

    No database inputs or installation data enter this read-only check.
    If a normal non-root preview identity is unavailable, the existing
    dedicated runtime preview remains required before database preparation.
    """
    try:
        account = pwd.getpwnam("nobody")
    except KeyError:
        print("No unprivileged preview account is available; native preview will use the dedicated runtime before other avoidable provisioning.")
        return None
    if account.pw_uid == 0 or account.pw_gid == 0:
        print("No suitable unprivileged preview identity; use the dedicated runtime preview.")
        return None
    temporary_root = Path("/tmp")
    if os.statvfs(temporary_root).f_flag & getattr(os, "ST_NOEXEC", 0):
        print("The temporary filesystem does not support execution; use the dedicated runtime preview.")
        return None
    info = temporary_root.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and
            (not info.st_mode & 0o022 or info.st_mode & stat.S_ISVTX),
            "The host temporary directory is not protected for native preview")
    with tempfile.TemporaryDirectory(prefix="achrix-compatibility-", dir=temporary_root) as temporary:
        root = Path(temporary)
        stage = root / "verified"
        expected = source.verify_selection(archive, selection, stage, extract_files={"achrix"})
        # Only the verified publicly distributed executable is traversable;
        # the temporary directory and executable remain root-controlled.
        stage.chmod(0o755)
        root.chmod(0o755)
        def run(argv, **options):
            return subprocess.run(argv, **options, env={**ENV, "HOME": str(root)},
                                  cwd=root, user=account.pw_uid, group=account.pw_gid,
                                  extra_groups=[])
        result = source.native_preview(stage / "achrix", expected,
                                       bindings=[state["public_url"], state["management_url"]],
                                       runner=run)
        return checked_binding_preview(result, selection)


def native_binding_preview(account, helper, receipt, selection, public_url, management_url):
    archive = receipt.parent / selection.name
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("check-artifact.py"),
                                archive, "--sha256", selection.sha256, "--source", selection.source_commit,
                                "--check-native", "--bindings", public_url, management_url], capture=True)
        result = json.loads(raw)
        return checked_binding_preview(result, selection)
    except (InstallError, ValueError, KeyError, TypeError):
        raise InstallError("Native executable or binding preview failed; inspect the exact artifact/addresses. No new database setup was started in this step.") from None


def validated_binding_preview(state, preview, *, correct=False):
    """Use the same canonical claim validation as the eventual renderer."""
    while True:
        binding = preview(state)
        if binding is None or state["ingress"] != "direct":
            return binding
        try:
            ingress.binding_groups(binding)
            return binding
        except ingress.DirectBindingError as exc:
            if not correct or "topology_digest" in state:
                raise InstallError(str(exc)) from None
            print(f"Direct HTTPS binding: {exc}. Correct the unresolved address.")
            field = exc.field
        while True:
            label = "Website URL" if field == "public_url" else "Management URL"
            try:
                state[field] = ask_address(f"{label} ({state[field]}): ", state[field], https=True)
                break
            except PreviousInput:
                if field == "management_url":
                    field = "public_url"
                else:
                    raise InstallCancelled("Address correction cancelled; review the retained inputs on reentry") from None
        # The old preview is no longer the proposed binding. No topology is
        # anchored and the corrected pair still needs exact native validation.
        state.pop("native_binding_preview", None)


def preview_installation(account, helper, receipt, selection, state, state_path, *, correct_direct=False):
    previous = (state["public_url"], state["management_url"])
    binding = validated_binding_preview(
        state, lambda values: native_binding_preview(
            account, helper, receipt, selection, values["public_url"], values["management_url"]),
        correct=correct_direct)
    if correct_direct and previous != (state["public_url"], state["management_url"]):
        print(f"Website: {binding['public_url']}\nManagement: {binding['management_url']}")
        if not confirm("Use these corrected direct HTTPS addresses?"):
            raise InstallCancelled("Corrected addresses declined; retained preparation can be resumed")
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


def port_busy(port):
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            listener.bind(("127.0.0.1", port))
        except OSError as exc:
            if exc.errno == errno.EADDRINUSE:
                return True
            raise
    return False


def first_port_args(selection, previous, port):
    return ("first-port", "--sha256", selection.sha256,
            "--previous-port", str(previous), "--port", str(port))


def verify_port_result(result, state, selection, port, expected_state):
    require(result.get("installation") == state["installation"]
            and result.get("kind") == "first-port"
            and result.get("candidate") == selection.sha256
            and result.get("previous_port") == state["port"] and result.get("port") == port
            and result.get("state") == expected_state,
            "Native first-use port observation differs from the reviewed installation")


def resume_first_port(state, state_path, account, helper, selection, *, fresh_review=False):
    retained = state["pending_backend_port"]
    require(retained["previous_port"] == state["port"]
            and retained["binding"]["hosts"] == state["native_binding_preview"]["hosts"],
            "Retained backend port review differs from the protected installation")
    port = retained["port"]
    args = first_port_args(selection, state["port"], port)
    result = None
    if not fresh_review:
        status = json.loads(native(account, helper, "status", capture=True))
        require(status.get("installation") == state["installation"],
                "Native installation differs from the retained port review")
        pending = status.get("pending_transition")
        last = status.get("last_transition") or {}
        # A first activation may have recovered on its original port while
        # the coordinator's proposed change was not yet applied. Only
        # discard the unapplied proposal on exact native evidence.
        if (status.get("operation_lock") == "idle"
                and status.get("backend_port") == state["port"]
                and status.get("artifact") == selection.sha256 and not pending
                and (status.get("owned_loopback_listener")
                     or (last.get("kind") == "apply" and last.get("phase") == "verified"
                         and last.get("artifact") == selection.sha256))):
            del state["pending_backend_port"]
            atomic_json(state_path, state)
            print("The original backend activation recovered; the unapplied port proposal is retired.")
            return
        observed = json.loads(native(account, helper, *args, capture=True))
        if observed.get("state") == "configured":
            result = observed
        else:
            verify_port_result(observed, state, selection, port, "review")
            digest = observed.get("review_digest", "")
            require(re.fullmatch(r"[0-9a-f]{64}", digest), "Native first-use port review is unavailable")
            if digest != retained["review_digest"]:
                require(status.get("operation_lock") == "idle"
                        and (pending or {}).get("kind") != "first-port",
                        "The retained native port operation changed; reconcile its exact review")
                print(f"Native state changed before the proposed port {port} was applied.")
                if not confirm("Review and use this first-use backend port again?"):
                    del state["pending_backend_port"]
                    atomic_json(state_path, state)
                    raise InstallCancelled("Updated port review declined; no native port change was requested")
                retained["review_digest"] = digest
                atomic_json(state_path, state)
    if result is None:
        result = json.loads(native(account, helper, *args, "--yes", "--expected-review",
                                   retained["review_digest"], capture=True))
    verify_port_result(result, state, selection, port, "configured")
    state.update(port=port, native_binding_preview=retained["binding"],
                 public_url=retained["binding"]["public_url"],
                 management_url=retained["binding"]["management_url"])
    del state["pending_backend_port"]
    atomic_json(state_path, state)
    print(f"Backend port {port} confirmed; original installation identity and data retained.")


def recover_first_port(state, state_path, account, helper, receipt, selection):
    if not port_busy(state["port"]):
        return False
    status = json.loads(native(account, helper, "status", capture=True))
    require(status.get("installation") == state["installation"],
            "Native installation differs from the retained first-use identity")
    if status.get("owned_loopback_listener"):
        return False
    port = choose_port()
    if port == state["port"]:
        return False
    binding = state["native_binding_preview"]
    if state["ingress"] == "local":
        public = f"http://127.0.0.1:{port}/"
        binding = native_binding_preview(account, helper, receipt, selection, public, public + "management")
        require(binding["hosts"] == state["native_binding_preview"]["hosts"],
                "Port recovery cannot change the protected topology's trusted hosts")
    review = json.loads(native(account, helper, *first_port_args(selection, state["port"], port), capture=True))
    verify_port_result(review, state, selection, port, "review")
    require(re.fullmatch(r"[0-9a-f]{64}", review.get("review_digest", "")),
            "Native first-use port review is unavailable")
    print(f"Backend port {state['port']} is occupied by another listener.")
    print(f"Proposed backend port: {port}; management: {binding['management_url']}")
    print("Retain the reviewed installation, configuration, databases and artifact. The unrelated listener is not changed.")
    if not confirm("Review and use the new first-use backend port?"):
        raise InstallCancelled("Backend port change declined; retained installation can be resumed")
    state["pending_backend_port"] = {"previous_port": state["port"], "port": port,
                                     "binding": binding, "review_digest": review["review_digest"]}
    atomic_json(state_path, state)
    resume_first_port(state, state_path, account, helper, selection, fresh_review=True)
    return True


def resolve_receipt(path, *, timeout=source.DEFAULT_NETWORK_TIMEOUT):
    source.protected_root_directory(path.parent)
    require(path.is_file() and not path.is_symlink(), "Expected a local release receipt")
    record = source.read_receipt(path)
    selection = source.resolve(source.GitHub(timeout), record.channel, record.tag, source.host_target())
    require(record == selection, "The local receipt differs from the current exact published release")
    archive = source.protected_root_artifact(path.parent / selection.name)
    source.verify_selection(archive, selection)
    return archive, selection


operator_command = source.operator_command


def management_command(account, helper):
    return operator_command(account, helper, "--root", HOME / "runtime", "menu")


def observe_management(account, helper, url):
    # Run the exact admitted network diagnostic as the dedicated runtime
    # identity. The guest response may contain a session and CSRF token;
    # only the diagnostic's small structured observation leaves that process.
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("installer-ingress.py"),
                                "probe-management", url], capture=True, confidential=True)
        return source.management_observation(raw)
    except (InstallError, OSError, ValueError, KeyError, TypeError, AttributeError):
        return source.unobserved_management("probe-unavailable")


def observe_publication(account, helper, url):
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("installer-ingress.py"),
                                "probe-publication", url], capture=True, confidential=True)
        result = json.loads(raw)
        require(result["state"] in ("public-route-observed", "unexpected-public-response",
                                   "tls-unverified", "unreachable"), "Invalid public observation")
        status = result["http_status"]
        require(status is None or (type(status) is int and 100 <= status <= 599), "Invalid HTTP observation")
        return {"state": result["state"], "http_status": status, "tls_verified": result["tls_verified"] is True}
    except (InstallError, OSError, ValueError, KeyError, TypeError, AttributeError):
        return {"state": "probe-unavailable", "http_status": None, "tls_verified": False}


def root_owned_file(path, content, *, remove=False, previous=None):
    """Publish, replace or retire only the exact reviewed installer-owned file."""
    path = Path(path)
    source.protected_root_directory(path.parent)
    exists = path.exists() or path.is_symlink()
    if exists:
        source.protected_root_artifact(path)
        current = path.read_bytes()
        if current == content:
            if remove:
                path.unlink()
                source.sync_dir(path.parent)
            return
        require(not remove and previous is not None and current == previous,
                f"Retained ingress configuration changed: {path}; inspect ownership before retry")
    else:
        require(previous is None, f"Retained ingress configuration is missing: {path}")
        if remove:
            return
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".achrix-ingress-", delete=False) as stream:
        temp = Path(stream.name)
        try:
            stream.write(content)
            stream.flush()
            os.fsync(stream.fileno())
            if exists:
                source.protected_root_artifact(path)
                require(path.read_bytes() == previous, f"Ingress configuration changed while replacing: {path}")
                os.replace(temp, path)
            else:
                os.link(temp, path)
            source.sync_dir(path.parent)
        finally:
            temp.unlink(missing_ok=True)


def activation_files(record):
    previous = record.get("previous")
    for path_key, content_key in (("include", "configuration"), ("dropin", "override")):
        path = Path(record[path_key])
        candidate = record[content_key].encode()
        if previous is not None:
            require(previous[path_key] == str(path), "Ingress refresh must retain the owned file identity")
        prior = previous[content_key].encode() if previous is not None else None
        yield path, candidate, prior


def verify_activation_files(record, *, candidate_only=False):
    # Validate both owned files before modifying either. During an exact
    # interrupted refresh either reviewed version is a valid retained state.
    for path, candidate, prior in activation_files(record):
        if path.exists() or path.is_symlink():
            source.protected_root_artifact(path)
            expected = (candidate,) if candidate_only else (candidate, prior)
            require(path.read_bytes() in expected, f"Ingress configuration changed: {path}")
        else:
            require(not candidate_only and prior is None, f"Owned ingress configuration is missing: {path}")


def direct_reader_observation(record):
    observation = ingress.service_reader_observation(record["publication"], record["unit"])
    if observation["complete_inventory_verified"]:
        # A Type=exec service can report active while its launcher is still
        # starting Nginx. Require the native master and at least one worker.
        snapshot = ingress.unit_process_snapshot(record["unit"])
        try:
            native = Path(record["original_argv"][0]).resolve(strict=True)
            processes = snapshot["processes"]
            master = snapshot["main_pid"]
            observed = (master == observation["main_pid"]
                        and snapshot["invocation"] == observation["invocation"]
                        and bool(snapshot["invocation"]) and len(processes) >= 2
                        and all(Path(f"/proc/{pid}/exe").resolve(strict=True) == native for pid in processes))
        except (OSError, KeyError, TypeError, ValueError):
            observed = False
        if not observed:
            return {**observation, "state": "native-readers-not-yet-observed", "complete_inventory_verified": False}
    return observation


def service_readers(record, *, different_from=None):
    # A diagnostic observation window, not a serving or request limit.
    deadline = time.monotonic() + 10
    while True:
        observation = direct_reader_observation(record)
        if observation["complete_inventory_verified"]:
            if different_from is None or observation["invocation"] != different_from:
                return observation
            observation = {**observation, "state": "previous-native-invocation",
                           "complete_inventory_verified": False}
        if time.monotonic() >= deadline or ingress.native_service_state(record["unit"])["active"] in ("failed", "inactive"):
            return observation
        time.sleep(.1)


class MissingNjs(InstallError):
    pass


def direct_activation_plan(state, profile, certificates, addresses, *, unit="nginx.service",
                           include_dir=Path("/etc/nginx/conf.d"),
                           systemd_dir=Path("/etc/systemd/system"), previous=None):
    """Build the exact candidate against the real native service, before effects."""
    start = ingress.unit_start_observation(unit)
    if previous is None:
        native_start = ingress.native_nginx_argv(start["argv"])
    else:
        require(previous["phase"] == "configured" and previous.get("previous") is None
                and start["argv"] == previous["wrapped_argv"],
                "Retained direct service differs from its configured start")
        verify_activation_files(previous, candidate_only=True)
        native_start = ingress.native_nginx_argv(previous["original_argv"])
    source.protected_root_directory(Path(native_start[0]).parent)
    source.protected_root_artifact(Path(native_start[0]).resolve(strict=True))
    status = ingress.native_service_state(unit)
    unit = status["unit"]
    require(status["active"] in ("active", "inactive", "failed"),
            "Wait for the selected native service transition to settle before reviewing activation")
    require(re.fullmatch(r"[A-Za-z0-9_.@:-]+\.service", unit),
            "Cannot represent this native service's drop-in path; use operator-managed ingress")
    original = ingress.checked_service_configuration(native_start, previous["include"] if previous else None)
    require(original["shared_configuration_verified"],
            "Existing native Nginx configuration is not verified; resolve its diagnostic before activation")
    source.protected_root_directory(include_dir)
    source.protected_root_directory(systemd_dir)
    identity = state["installation"]
    publication = publication_root(state)
    launcher = profile / "installer-ingress.py"
    source.protected_root_artifact(launcher)
    include = include_dir / ("achrix-" + identity + ".conf")
    dropin = systemd_dir / (unit + ".d") / ("90-achrix-" + identity + ".conf")
    if previous is None:
        for path in (include, dropin):
            require(not path.exists() and not path.is_symlink(),
                    f"Unowned ingress configuration already exists: {path}")
    else:
        require(previous["unit"] == unit and previous["include"] == str(include)
                and previous["dropin"] == str(dropin) and previous["publication"] == str(publication)
                and previous["addresses"] == list(addresses),
                "Ingress refresh must retain the reviewed native service, publication and listener identities")
    config = ingress.render(state["native_binding_preview"], state["port"], publication,
                            profile, certificates, addresses,
                            gzip_static=ingress.gzip_static_available(native_start[0]))
    record = {"unit": unit, "original_argv": native_start,
              "wrapped_argv": ingress.systemd_reader_command(native_start, publication, launcher),
              "include": str(include), "configuration": config, "dropin": str(dropin),
              "override": ingress.systemd_reader_override(native_start, publication, launcher),
              "publication": str(publication), "prior_active": status["active"],
              "prior_enabled": status["enabled"], "addresses": list(addresses), "phase": "reviewed"}
    if previous is not None:
        record["previous"] = dict(previous)
        snapshot = ingress.unit_process_snapshot(unit) if status["active"] == "active" else None
        require(status["active"] != "active" or snapshot and snapshot.get("invocation"),
                "The reviewed previous native invocation cannot be observed")
        record["prior_invocation"] = snapshot["invocation"] if snapshot else None
    return record


def record_activation_phase(state, state_path, phase):
    state["direct_activation"]["phase"] = phase
    atomic_json(state_path, state)


def rollback_direct_activation(state, state_path):
    """Restore only the reviewed native start/configuration; preserve other vhosts."""
    record = state["direct_activation"]
    previous = record.get("previous")
    requested = record.get("rollback_restart_required",
                           record["phase"] in ("start-requested", "configured", "rollback-required"))
    prior_argv = previous["wrapped_argv"] if previous else record["original_argv"]
    current = ingress.unit_start_observation(record["unit"])["argv"]
    require(current in (prior_argv, record["wrapped_argv"]),
            "Native service start changed outside the reviewed activation; inspect it before recovery")
    verify_activation_files(record)
    if previous is not None and not requested:
        # An external restart during a partially published review could have
        # read candidate files. Reconcile that actual invocation as well.
        modified = any(path.read_bytes() == candidate and candidate != prior
                       for path, candidate, prior in activation_files(record))
        if modified:
            status = ingress.native_service_state(record["unit"])
            snapshot = ingress.unit_process_snapshot(record["unit"]) if status["active"] == "active" else None
            invocation = snapshot.get("invocation") if snapshot else None
            requested = (status["active"] != record["prior_active"]
                         or invocation != record.get("prior_invocation")
                         or status["active"] == "active" and not invocation)
    record["rollback_restart_required"] = requested
    record_activation_phase(state, state_path, "rollback-required")
    for path, content, prior in activation_files(record):
        if prior is not None:
            root_owned_file(path, prior, previous=content)
        elif path.parent.exists():
            root_owned_file(path, content, remove=True)
    execute(["systemctl", "daemon-reload"])
    require(ingress.unit_start_observation(record["unit"])["argv"] == prior_argv,
            "The reviewed prior native service start was not restored")
    if previous is not None:
        verify_activation_files(previous, candidate_only=True)
        require(ingress.checked_service_configuration(record["original_argv"], previous["include"])["shared_configuration_verified"],
                "The reviewed prior Nginx configuration was not restored")
    if requested:
        if record["prior_active"] == "active":
            execute(["systemctl", "restart", record["unit"]])
            require(ingress.native_service_state(record["unit"])["active"] == "active",
                    "Prior active native service was not restored")
        else:
            execute(["systemctl", "stop", record["unit"]])
    if previous is not None:
        if record["prior_active"] == "active":
            require(service_readers(previous)["complete_inventory_verified"],
                    "Prior native reader group was not restored")
        # Do not lose the predecessor on an uncertain durable commit.
        atomic_json(state_path, {**state, "direct_activation": previous})
        state["direct_activation"] = previous
    else:
        record.pop("rollback_restart_required", None)
        record_activation_phase(state, state_path, "rolled-back")


def apply_direct_activation(state, state_path):
    """Activate the reviewed owned files; retain the exact predecessor for refresh.

    Native validation precedes restart. An interrupted refresh must prove a
    new invocation, not mistake the old enrolled reader group for the new one.
    """
    record = state["direct_activation"]
    previous = record.get("previous")
    unit = record["unit"]
    include, dropin = Path(record["include"]), Path(record["dropin"])
    if record["phase"] == "rollback-required":
        rollback_direct_activation(state, state_path)
        if previous is not None:
            return {"state": "previous-profile-restored", "complete_inventory_verified": False}
    prior_argv = previous["wrapped_argv"] if previous else record["original_argv"]
    current = ingress.unit_start_observation(unit)["argv"]
    require(current in (prior_argv, record["wrapped_argv"]),
            "Native service start changed since review; inspect before activation")
    if record["phase"] == "configured":
        verify_activation_files(record, candidate_only=True)
        require(current == record["wrapped_argv"] and
                ingress.checked_service_configuration(record["original_argv"], include)["shared_configuration_verified"],
                "Configured native ingress differs from its reviewed start/configuration")
        observation = direct_reader_observation(record)
        if not observation["complete_inventory_verified"]:
            print("The retained native service is not currently verified; restarting it may affect sibling virtual hosts.")
            if not confirm("Restart the reviewed native service?"):
                raise InstallCancelled("Native ingress restart declined")
            execute(["systemctl", "restart", unit])
            observation = service_readers(record)
        require(observation["complete_inventory_verified"],
                "Configured native reader group is not verified; inspect the retained service")
        return observation
    verify_activation_files(record)
    owned = list(activation_files(record))
    candidate_was_loaded = current == record["wrapped_argv"] and all(
        path.exists() and path.read_bytes() == candidate for path, candidate, _ in owned)
    try:
        root_owned_file(include, owned[0][1], previous=owned[0][2])
        checked = ingress.checked_service_configuration(record["original_argv"], include)
        if checked.get("njs_unavailable"):
            raise MissingNjs("Actual native configuration cannot load the HTTP njs adapter")
        require(checked["shared_configuration_verified"],
                "Native Nginx candidate or exact include was not verified; no configuration will be activated")
        source.protected_root_directory(dropin.parent.parent)
        dropin.parent.mkdir(mode=0o755, exist_ok=True)
        root_owned_file(dropin, owned[1][1], previous=owned[1][2])
        if not candidate_was_loaded:
            execute(["systemctl", "daemon-reload"])
        require(ingress.unit_start_observation(unit)["argv"] == record["wrapped_argv"],
                "The native service did not load the exact reviewed start override")
        verify_activation_files(record, candidate_only=True)
        observation = direct_reader_observation(record)
        acknowledged = (candidate_was_loaded and record["phase"] == "start-requested"
                        and "restart_from_invocation" in record
                        and observation["complete_inventory_verified"]
                        and observation.get("invocation")
                        and observation["invocation"] != record["restart_from_invocation"])
        if not acknowledged:
            current = ingress.native_service_state(unit)
            snapshot = ingress.unit_process_snapshot(unit) if current["active"] == "active" else None
            require(current["active"] != "active" or snapshot and snapshot.get("invocation"),
                    "The existing native invocation cannot be observed before activation")
            record["restart_from_invocation"] = snapshot["invocation"] if snapshot else None
            record_activation_phase(state, state_path, "start-requested")
            execute(["systemctl", "restart" if current["active"] == "active" else "start", unit])
            observation = service_readers(record, different_from=record["restart_from_invocation"])
        require(observation["complete_inventory_verified"],
                "The actual new native service reader group is not enrolled in the current publication inode")
        require(ingress.unit_start_observation(unit)["argv"] == record["wrapped_argv"],
                "Native service start changed during activation")
        verify_activation_files(record, candidate_only=True)
    except (InstallError, OSError, ValueError, KeyError, TypeError) as exc:
        try:
            rollback_direct_activation(state, state_path)
        except (InstallError, OSError, ValueError, KeyError, TypeError) as rollback:
            raise InstallError(f"Direct activation failed: {exc}; recovery is unresolved: {rollback}") from None
        raise
    # Activation already happened. If the durable acknowledgement is lost,
    # the retained start-requested phase and invocation evidence can reconcile
    # it without a second restart or an unnecessary rollback.
    committed = {key: value for key, value in record.items()
                 if key not in ("previous", "refresh_selection", "refresh_tools",
                                "prior_invocation", "restart_from_invocation", "rollback_restart_required")}
    committed["phase"] = "configured"
    if previous is not None:
        committed.update(prior_active=previous["prior_active"], prior_enabled=previous["prior_enabled"])
    atomic_json(state_path, {**state, "direct_activation": committed})
    # Preserve the existing in-memory record identity for first-use callers.
    record.clear()
    record.update(committed)
    return observation


def verified_direct_certificate(host, pair):
    try:
        for entry in pair:
            path = Path(entry)
            require(path.is_absolute(), "Use absolute certificate paths")
            source.protected_root_directory(path.parent)
            source.protected_root_artifact(path.resolve(strict=True))
        return ingress.certificate_observation(host, *pair)["state"] == "verified"
    except (InstallError, OSError, ValueError, TypeError):
        return False


def trusted_existing_certificates(hosts):
    return {host: pair for host, pair in ingress.reusable_certificates(hosts).items()
            if verified_direct_certificate(host, pair)}


def obtain_direct_certificates(state, state_path):
    """Reuse actual trusted certificates or delegate issuance to native Certbot."""
    hosts = sorted({ingress.binding(state["native_binding_preview"][key])[0]
                    for key in ("public_url", "management_url")})
    retained = state.get("direct_certificates")
    if retained is not None:
        require(set(retained) == set(hosts) and all(
            verified_direct_certificate(host, pair) for host, pair in retained.items()),
            "Retained TLS material is not currently valid; renew or recover its original certificate paths")
        return retained
    pending = state.get("pending_certificates")
    if pending is None:
        certificates = trusted_existing_certificates(hosts)
        obtain = []
        for host in hosts:
            if host in certificates:
                continue
            choice = ask_choice(f"Certificate for {host} [obtain / existing] (obtain): ",
                                ("obtain", "existing"), "obtain")
            if choice == "existing":
                while True:
                    pair = [field_input("Certificate fullchain path: "),
                            field_input("Certificate private key path: ")]
                    if verified_direct_certificate(host, pair):
                        certificates[host] = pair
                        break
                    print("The selected root-controlled certificate/key, name or system trust is not verified.")
            else:
                obtain.append(host)
    else:
        certificates = dict(pending["existing"])
        obtain = pending["obtain"]
        require(set(certificates) | set(obtain) == set(hosts) and
                all(verified_direct_certificate(host, pair) for host, pair in certificates.items()),
                "Retained certificate review differs from the current origin or trust")
    # Reobserve lineages before issuance, including after a lost acknowledgement.
    observed = trusted_existing_certificates(obtain)
    if set(observed) != set(obtain):
        for host in obtain:
            dns = ingress.resolve_origin(host, 80)
            require(dns["state"] != "unresolved",
                    f"DNS does not resolve for {host}; configure the public origin before issuance")
            print(f"DNS {host}: " + ", ".join(dns["addresses"]))
        start = ingress.native_nginx_argv(ingress.unit_start_observation("nginx.service")["argv"])
        source.protected_root_artifact(Path(start[0]).resolve(strict=True))
        config = ingress.checked_service_configuration(start)
        require(config["shared_configuration_verified"] and config["main_config"],
                "Verify the selected native Nginx configuration before certificate issuance")
        config_root = Path(config["main_config"]).parent
        source.protected_root_directory(config_root)
        require(Path(config["main_config"]).name == "nginx.conf",
                "This native Certbot Nginx authenticator expects nginx.conf; use an existing certificate for a custom entry file")
        print("Native Certbot Nginx authentication may temporarily change and reload the selected native Nginx configuration.")
        print("The certificate request is for: " + ", ".join(obtain))
        if not confirm("Request these certificates using native Certbot?"):
            raise InstallCancelled("Certificate request declined; native preparation is retained")
        state["pending_certificates"] = {"existing": certificates, "obtain": obtain}
        atomic_json(state_path, state)
        status, plugins = prerequisites.observe(["certbot", "plugins"])
        if status == "missing" or (status == "available" and not re.search(r"(?m)^\* nginx\b", plugins)):
            require(prerequisites.apt_manager(), "Install the compatible native Certbot Nginx authenticator")
            apply_package_changes(["python3-certbot-nginx"])
            status, plugins = prerequisites.observe(["certbot", "plugins"])
        require(status == "available" and re.search(r"(?m)^\* nginx\b", plugins),
                "Native Certbot Nginx authenticator is not available")
        name = "achrix-" + state["installation"]
        # Keep Certbot's own account/terms prompts, challenge, renewal and storage.
        execute(["certbot", "certonly", "--nginx", "--cert-name", name,
                 "--nginx-server-root", config_root, "--nginx-ctl", start[0],
                 *[value for host in obtain for value in ("-d", host)]])
        observed = trusted_existing_certificates(obtain)
    certificates.update(observed)
    require(set(certificates) == set(hosts) and all(
        verified_direct_certificate(host, pair) for host, pair in certificates.items()),
        "Direct HTTPS certificate material was not verified; native preparation is retained")
    state["direct_certificates"] = certificates
    state.pop("pending_certificates", None)
    atomic_json(state_path, state)
    return certificates


def finish_direct_ingress(state, state_path, account, helper, archive, selection):
    profile = source.admit_ingress_profile(archive, selection, STATE)
    certificates = obtain_direct_certificates(state, state_path)
    if "direct_activation" not in state:
        addresses = ["0.0.0.0"]
        if socket.has_ipv6:
            try:
                with socket.socket(socket.AF_INET6) as test:
                    test.bind(("::", 0))
                addresses.append("::")
            except OSError:
                pass
        record = direct_activation_plan(state, profile, certificates, addresses)
        print("\nReview direct HTTPS activation")
        print(f"Native service: {record['unit']} ({record['prior_active']}, {record['prior_enabled']})")
        print(f"Owned include: {record['include']}")
        print(f"Native start override: {record['dropin']}")
        print("Listen addresses: " + ", ".join(addresses))
        for host, pair in certificates.items():
            print(f"TLS {host}: {pair[0]}")
        print("A native service restart may briefly interrupt all its virtual hosts; the prior reviewed configuration will be restored on failure.")
        print("The native service will be enabled for boot if needed.")
        if not confirm("Activate the reviewed direct HTTPS profile?"):
            raise InstallCancelled("Direct HTTPS activation declined; native preparation is retained")
        record["profile_sha256"] = selection.sha256
        record["profile_files"] = source.protected_component_hashes(profile, source.DIRECT_INGRESS_FILES)
        state["direct_activation"] = record
        atomic_json(state_path, state)
    try:
        apply_direct_activation(state, state_path)
    except MissingNjs:
        status, detail = prerequisites.observe(["dpkg-query", "-W", "-f=${db:Status-Abbrev}", "libnginx-mod-http-js"])
        require(prerequisites.apt_manager() and status == "unusable",
                "Native njs module is not loaded; resolve the selected service configuration before retry")
        apply_package_changes(["libnginx-mod-http-js"])
        apply_direct_activation(state, state_path)
    unit = state["direct_activation"]["unit"]
    if ingress.native_service_state(unit)["enabled"] != "enabled":
        execute(["systemctl", "enable", unit])
    require(ingress.native_service_state(unit)["enabled"] == "enabled",
            "Direct Nginx service is configured but boot registration is not verified")
    state["direct_configured"] = True
    atomic_json(state_path, state)
    observation = observe_management(account, helper, state["management_url"])
    state["last_management_observation"] = observation
    public = observe_publication(account, helper, state["public_url"])
    state["direct_ingress_verified"] = (observation["state"] == "guest-management-verified" and observation["tls_verified"]
                                        and public["state"] == "public-route-observed" and public["tls_verified"])
    atomic_json(state_path, state)
    print("Direct HTTPS management: " + observation["state"])
    print("Direct HTTPS publication: " + public["state"])
    if not state["direct_ingress_verified"]:
        print("Native ingress is retained; check DNS, public routing and certificate trust, then repeat the exact installation.")
    print("Administrator sign-in and actual published content require separate verification.")
    print("Management command (authorized host operator): " + management_command(account, helper))


def active_profile_matches(status, selection, files):
    """Require a settled native observation of the independently admitted bytes."""
    if (status.get("artifact") != selection.sha256 or not source.settled_active(status)
            or status.get("direct_profile_files") != files):
        return False
    try:
        source.verify_build(status["build"], selection)
        return True
    except (ValueError, KeyError, TypeError):
        return False


def retire_refresh_tools(state_path, selection, hashes):
    """Retire only the now-unneeded exact protected recovery tools."""
    try:
        retained = read_state(state_path)
        if retained is None or source.pending_ingress_refresh(retained) is not None:
            return
        tools = source.refresh_tools_path(selection)
        require(source.protected_component_hashes(tools, source.INSTALLER_TOOLS) == hashes,
                "Recovery tool bytes changed")
        for name in source.INSTALLER_TOOLS:
            (tools / Path(name).name).unlink()
        tools.rmdir()
        source.sync_dir(tools.parent)
    except (OSError, ValueError, KeyError, TypeError):
        print("Unused protected refresh tools remain retained; inspect their exact ownership before cleanup.")


def report_refreshed_ingress(state, selection):
    # Report current native scope and reachability separately; these probes
    # do not prove administrator login or actual published content identity.
    try:
        account, helper, _, status = source.observe_runtime(state)
        if status.get("artifact") != selection.sha256:
            print("Native application selection changed during the host refresh; reopen management to observe the current adapter.")
            return
        observation = observe_management(account, helper, state["management_url"])
        public = observe_publication(account, helper, state["public_url"])
        print("Direct HTTPS management: " + observation["state"])
        print("Direct HTTPS publication: " + public["state"])
        print("Administrator sign-in and published content require separate verification.")
    except (OSError, ValueError, KeyError, TypeError):
        print("Protected native ingress was activated; current application reachability was not verified.")


def refresh_direct_ingress(receipt=None, *, timeout=source.DEFAULT_NETWORK_TIMEOUT):
    """Explicit host-operator refresh; ordinary runtime updates remain independent."""
    require(os.geteuid() == 0, "Direct ingress refresh needs an authorized root operator")
    with state_lock() as state_path:
        state = read_state(state_path)
        require(source.first_use_complete(state) and state.get("ingress") == "direct",
                "No completed installer-owned direct ingress")
        pending = source.pending_ingress_refresh(state)
        if pending is not None:
            require(receipt is None, "A different ingress review is retained; reopen to recover it first")
            selection = source.selection_record(pending["refresh_selection"])
            hashes = pending["refresh_tools"]
            require(source.protected_component_hashes(source.refresh_tools_path(selection), source.INSTALLER_TOOLS) == hashes,
                    "Retained refresh tools are not verified")
            # Restoration never needs the network or an accessible runtime.
            # Both the predecessor's protected bytes and its owned native
            # configuration must still be exact before restoration.
            source.retained_profile(state, pending["previous"])
            try:
                if pending["phase"] == "rollback-required":
                    rollback_direct_activation(state, state_path)
                    print("Reviewed previous ingress restored.")
                    return
                try:
                    _, _, _, status = source.observe_runtime(state)
                    _, _, files = source.retained_profile(state, pending)
                    matches = active_profile_matches(status, selection, files)
                except (OSError, ValueError, KeyError, TypeError):
                    matches = False
                if not matches:
                    rollback_direct_activation(state, state_path)
                    print("Exact active candidate is no longer verified; reviewed previous ingress restored.")
                    return
                result = apply_direct_activation(state, state_path)
                require(result["complete_inventory_verified"], "Retained candidate activation was not confirmed")
                print("Reviewed protected direct ingress refresh verified.")
                report_refreshed_ingress(state, selection)
            finally:
                retire_refresh_tools(state_path, selection, hashes)
            return
        require(receipt is not None, "No retained ingress refresh to resume")
        archive, selection = resolve_receipt(receipt, timeout=timeout)
        _, _, _, status = source.observe_runtime(state)
        observed = source.observe_direct_profile(state, status)
        if observed["state"] == "profile-bytes-match":
            print("Protected ingress adapter already matches the active artifact; no service change requested.")
            return
        require(observed["state"] == "profile-refresh-needed",
                "Current protected and active adapter evidence must be verified before refresh")
        previous = state["direct_activation"]
        digest, _, files = source.retained_profile(state, previous)
        previous = {**previous, "profile_sha256": digest, "profile_files": files}
        profile = source.admit_ingress_profile(archive, selection, STATE)
        candidate_files = source.protected_component_hashes(profile, source.DIRECT_INGRESS_FILES)
        require(active_profile_matches(status, selection, candidate_files),
                "The independently verified official adapter differs from the settled active artifact")
        if files == candidate_files:
            print("Protected ingress adapter already matches the selected bytes; no service change requested.")
            return
        certificates = state["direct_certificates"]
        def plan():
            return direct_activation_plan(state, profile, certificates, previous["addresses"],
                                          unit=previous["unit"],
                                          include_dir=Path(previous["include"]).parent,
                                          systemd_dir=Path(previous["dropin"]).parent.parent,
                                          previous=previous)
        reviewed = plan()
        print("\nReview protected direct ingress refresh")
        print(f"Exact active release: {selection.tag} ({selection.sha256})")
        print(f"Current protected adapter: {digest}")
        print("Changed adapter components: " + ", ".join(
            name for name in sorted(candidate_files) if candidate_files[name] != files[name]))
        print(f"Native service: {reviewed['unit']} ({reviewed['prior_active']})")
        print(f"Owned include: {reviewed['include']}")
        print(f"Owned start override: {reviewed['dropin']}")
        print("Only these reviewed installer-owned files change. The native service will restart or start; sibling virtual hosts may be briefly affected.")
        print("On failure the exact previous files and native service state will be restored. No application update or database change is requested.")
        if not confirm("Apply the reviewed protected ingress refresh?"):
            raise InstallCancelled("Ingress refresh declined; current native ingress retained")
        # The root installer lock does not block ordinary native updates.
        # Reobserve immediately before the host effect, and diagnose drift
        # rather than imposing a new update restriction.
        _, _, _, current = source.observe_runtime(state)
        require(active_profile_matches(current, selection, candidate_files) and plan() == reviewed,
                "Active artifact or native ingress changed during review; reopen the installer")
        require(source.retained_profile(state, previous)[2] == files,
                "Previous protected adapter changed during review")
        require(source.protected_component_hashes(profile, source.DIRECT_INGRESS_FILES) == candidate_files,
                "Candidate protected adapter changed during review")
        # Retain only the exact small verified coordinator inventory needed
        # to reconcile an interruption offline. Never import runtime files.
        tools = source.materialize_verified_files(archive, selection, source.refresh_tools_path(selection),
                                                 source.INSTALLER_TOOLS, purpose="refresh tool")
        hashes = source.protected_component_hashes(tools, source.INSTALLER_TOOLS)
        reviewed.update(profile_sha256=selection.sha256, profile_files=candidate_files,
                        refresh_selection=selection.record(), refresh_tools=hashes)
        atomic_json(state_path, {**state, "direct_activation": reviewed})
        state["direct_activation"] = reviewed
        try:
            result = apply_direct_activation(state, state_path)
            require(result["complete_inventory_verified"], "Candidate activation was not confirmed")
            print("Reviewed protected direct ingress refresh verified.")
            report_refreshed_ingress(state, selection)
        finally:
            retire_refresh_tools(state_path, selection, hashes)


def verify_native_preparation(state, selection, status, diagnostics):
    """Confirm the observed first-use result against the reviewed target."""
    require(status.get("installation") == state["installation"] and
            status.get("artifact") == selection.sha256,
            "Observed native installation or artifact differs from the reviewed first-use target; inspect native status")
    require(status["running_exact_artifact"] and status["owned_loopback_listener"]
            and status["enabled"] == "enabled", "Native service or boot registration not verified")
    source.verify_build(status["build"], selection)
    site = diagnostics["selected_site"]
    require(diagnostics["installation"] == state["installation"] and
            diagnostics["build"] == status["build"] and isinstance(site, dict) and
            site.get("id") == state["site"],
            "Native diagnostics differ from the reviewed installation, build or site; inspect native status")
    require(diagnostics["control_ready"] and all(site[key] for key in
            ("site_ready", "private_root_owned", "registered", "enabled", "administrator_observed")),
            "Native setup is incomplete; resume setup before claiming installation readiness")


def install(receipt, *, timeout=source.DEFAULT_NETWORK_TIMEOUT):
    require(os.geteuid() == 0, "Host provisioning requires an authorized root operator; native runtime remains non-root")
    with state_lock() as state_path:
        state = read_state(state_path)
        if source.first_use_complete(state):
            source.existing_management(state)
            return
        archive, selection = resolve_receipt(receipt, timeout=timeout)
        if state is not None and state.get("native_prepared") is True:
            require(state["selection"] == selection.record() and state.get("ingress") == "direct",
                    "Retained direct preparation differs from the selected release")
            account = service_account(state, create=False)
            helper = HOME / "downloads" / ("tools-" + selection.sha256) / "host-lifecycle.py"
            finish_direct_ingress(state, state_path, account, helper, archive, selection)
            return
        if state is not None:
            require(state["selection"] == selection.record(),
                    f"Retained installation uses {state['selection']['tag']}; resume with that exact tag or use native management")
            print(f"Retained installation: {state['installation']}")
            if "topology_digest" not in state and confirm("Edit retained first-use inputs?"):
                state = collect(selection, state)
        else:
            state = collect(selection)
        early = validated_binding_preview(
            state, lambda values: early_native_preview(archive, selection, values), correct=True)
        if early is not None:
            if "native_binding_preview" in state:
                require(state["native_binding_preview"] == early,
                        "Native binding preview changed; review retained configuration")
            else:
                require("topology_digest" not in state,
                        "Existing prepared topology needs its original native configuration review")
                state["native_binding_preview"] = early
                state.update(public_url=early["public_url"], management_url=early["management_url"])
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
        # When a transient unprivileged preview was unavailable, create only
        # the reviewed dedicated account and admit its exact inputs before
        # other package/database effects, if native account tools exist.
        account = helper = admitted_receipt = None
        if early is None:
            account_tools = ("useradd", "runuser")
            if not all(shutil.which(tool, path=ENV["PATH"]) for tool in account_tools):
                required = sorted({cap["package"] for cap in plan["capabilities"]
                                   if cap["name"] in ("runtime account creation", "runtime account execution")
                                   and cap["state"] == "missing" and cap.get("package")})
                apply_package_changes(required)
                plan = prerequisites.discover(state["database"], state["ingress"])
            require(all(shutil.which(tool, path=ENV["PATH"]) for tool in account_tools),
                    "Native compatibility preview needs the available non-root runtime account tools; resolve those prerequisites first")
            account = service_account(state)
            helper, admitted_receipt = admit_runtime(account, archive, selection)
            preview_installation(account, helper, admitted_receipt, selection, state, state_path,
                                 correct_direct=True)
        observed = provision_packages(state, plan)
        cluster = None
        if state["database"] == "local":
            cluster = cluster_for(state, observed)
            if "cluster" not in state:
                state["cluster"] = {key: cluster[key] for key in ("name", "version", "port", "owner")}
                atomic_json(state_path, state)
        if account is None:
            account = service_account(state)
            helper, admitted_receipt = admit_runtime(account, archive, selection)
            preview_installation(account, helper, admitted_receipt, selection, state, state_path)
        runtime_manager(account)
        def probe(dsn, *, runtime=False):
            return test_db(account, helper, admitted_receipt, selection, dsn, runtime=runtime)
        topology, environment = prepare_config(state, account, cluster, state_path, probe)
        if "pending_backend_port" in state:
            resume_first_port(state, state_path, account, helper, selection)
        native(account, helper, "configure", "--topology", topology, "--environment", environment,
               "--port", str(state["port"]))
        while True:
            plan = json.loads(native(account, helper, "plan", "--release-receipt", admitted_receipt, capture=True))
            if recover_first_port(state, state_path, account, helper, admitted_receipt, selection):
                continue
            print(json.dumps(plan, indent=2))
            if not confirm("Apply this exact native lifecycle plan?"):
                raise InstallCancelled("Native lifecycle plan declined; resume the retained setup")
            try:
                native(account, helper, "apply", "--release-receipt", admitted_receipt, "--yes",
                       "--expected-review", plan["review_digest"])
                break
            except InstallError:
                if not recover_first_port(state, state_path, account, helper, admitted_receipt, selection):
                    raise
        native(account, helper, "setup", "--site", state["site"], "--public-url", state["public_url"],
               "--management-url", state["management_url"])
        status = json.loads(native(account, helper, "status", capture=True))
        diagnostics = json.loads(native(account, helper, "diagnostics", "--site", state["site"],
                                        "--summary-json", capture=True))
        verify_native_preparation(state, selection, status, diagnostics)
        state["native_prepared"] = True
        atomic_json(state_path, state)
        print(f"Native service is running. Management: {state['management_url']}")
        if state["ingress"] == "direct":
            finish_direct_ingress(state, state_path, account, helper, archive, selection)
            return
        observation = observe_management(account, helper, state["management_url"])
        state["last_management_observation"] = observation
        atomic_json(state_path, state)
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
    parser.add_argument("--receipt", type=Path)
    parser.add_argument("--timeout", type=float, default=source.DEFAULT_NETWORK_TIMEOUT,
                        help="official release network inactivity timeout in seconds")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--refresh-ingress", action="store_true")
    mode.add_argument("--resume-ingress", action="store_true")
    args = parser.parse_args()
    if args.resume_ingress and args.receipt is not None:
        parser.error("A retained ingress recovery does not select another receipt")
    if not args.resume_ingress and args.receipt is None:
        parser.error("--receipt is required")
    try:
        require(0 < args.timeout < float("inf"), "Choose a positive finite network timeout")
        if args.resume_ingress or args.refresh_ingress:
            refresh_direct_ingress(args.receipt.absolute() if args.receipt else None, timeout=args.timeout)
        else:
            install(args.receipt.absolute(), timeout=args.timeout)
    except (InstallCancelled, PreviousInput) as exc:
        print("Cancelled" + (f": {exc}" if str(exc) else "") +
              "; retained preparation, if any, can be resumed.")
    except (InstallError, OSError, ValueError, KeyError, TypeError, EOFError, KeyboardInterrupt) as exc:
        raise SystemExit(f"AChrix installer: {exc}") from None


if __name__ == "__main__":
    main()
