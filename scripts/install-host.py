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
from contextlib import ExitStack, contextmanager
import fcntl
import getpass
import hashlib
import importlib.util
import json
import ipaddress
import os
from pathlib import Path
import pwd
import re
import select
import secrets
import shutil
import socket
import stat
import subprocess
import sys
import tarfile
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


class ControlConflict(InstallError):
    pass


class IncompleteSetup(InstallError):
    def __init__(self, checks):
        self.checks = checks
        missing = [label for label, observed in checks.items() if observed is not True]
        super().__init__("Native setup is incomplete. Check " + ", ".join(missing) + " and resume setup.")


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
    if capture or confidential or argv[0] == "systemctl":
        options["stdout"] = subprocess.PIPE
        options["stderr"] = subprocess.PIPE
    result = subprocess.run([str(a) for a in argv], **options)
    if result.returncode:
        # SQL, DSNs and protected config input must never enter diagnostics.
        command = Path(argv[0]).name
        if confidential:
            raise InstallError(f"{command} failed (exit {result.returncode}). Inspect the protected target or credentials")
        reason = ""
        if capture and result.stderr:
            # Do not forward arbitrary child stderr across the privilege boundary.
            if (b"Artifact verification failed: Native binding validation failed" in result.stderr
                    and "--bindings" in argv):
                raise source.InvalidBindings("Native binding validation failed. Review the addresses.")
            if b"Control route conflict" in result.stderr and "domain-register" in argv:
                raise ControlConflict("Control route conflict. Repeat setup with a different Control path.")
            if b"Failed to connect to user scope bus" in result.stderr:
                reason = " Check the runtime user session bus."
            elif b"Permission denied" in result.stderr:
                reason = " Permission denied. Inspect ownership and access."
            elif b"Host lifecycle:" in result.stderr:
                reason = " Inspect native status and the retained operation."
        raise InstallError(f"{command} failed (exit {result.returncode}).{reason}")
    return result.stdout if capture else None


def confirm(prompt, *, details=None):
    answer = source.confirmation_answer(prompt, details=details)
    if answer == ":cancel":
        raise InstallCancelled()
    if answer == ":back":
        raise PreviousInput()
    return answer in ("y", "yes")


def secret_input(prompt):
    # getpass can otherwise fall back to echoed stdin on an unsuitable TTY.
    with warnings.catch_warnings():
        warnings.simplefilter("error", getpass.GetPassWarning)
        try:
            return getpass.getpass(prompt)
        except getpass.GetPassWarning:
            raise InstallError("A protected interactive terminal is required for database credentials") from None


def atomic_json(path, value):
    temp = source.reconcile_json_stage(path)
    with os.fdopen(os.open(temp, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as tmp:
        tmp.write((json.dumps(value, indent=2, sort_keys=True) + "\n").encode())
        tmp.flush()
        os.fsync(tmp.fileno())
    os.replace(temp, path)
    source.sync_dir(path.parent)


@contextmanager
def state_lock():
    STATE.mkdir(mode=0o700, exist_ok=True)
    info = STATE.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o077,
            "Installer state must be a protected root-owned directory")
    fd = os.open(STATE / ".lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "rb+") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        path = STATE / "installation.json"
        source.reconcile_json_stage(path)
        yield path


def read_state(path):
    return source.read_installer_state(path)


def service_account(state, *, create=True, state_path=None):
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
    account = source.validate_runtime_account(state, account)
    if state_path is not None:
        home = HOME.lstat()
        identity = [account.pw_uid, account.pw_gid, home.st_dev, home.st_ino]
        if "runtime_identity" not in state:
            state["runtime_identity"] = identity
            atomic_json(state_path, state)
        require(state["runtime_identity"] == identity, "Retained runtime identity changed")
    return account


def user_run(account, argv, *, extra_env=None, **options):
    env = {**source.runtime_environment(account), **(extra_env or {})}
    # runuser changes identity before any application/installer file is opened.
    return execute(source.runtime_argv(account, argv), env=env, **options)


# This fixed helper runs ONLY as the dedicated non-root service user.
# It publishes exact immutable input once and refuses differing retained bytes.
def runtime_stage(path):
    return path.with_name(f".{path.name}.achrix-pending")


USER_FILE = """import hashlib, os, pathlib, stat, sys
os.umask(0o077)
path = pathlib.Path(sys.argv[1])
for parent in reversed(path.parents):
    if parent == pathlib.Path.home() or parent.is_relative_to(pathlib.Path.home()):
        parent.mkdir(mode=0o700, exist_ok=True)
        info = parent.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise SystemExit('Unsafe owned directory')
temp = pathlib.Path(sys.argv[2])
try:
    fd = os.open(temp, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
except FileExistsError:
    fd = os.open(temp, os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK)
with os.fdopen(fd, 'r+b') as f:
    info = os.fstat(fd)
    linked = info.st_nlink == 2 and os.path.samestat(info, path.lstat())
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
            or stat.S_IMODE(info.st_mode) != 0o600 or not (info.st_nlink == 1 or linked)):
        raise SystemExit('Unsafe runtime staging file')
    # Resume only a prefix of the same input. A crash after link leaves
    # two names for the complete file, which must never be extended.
    while chunk := f.read(1024 * 1024):
        if sys.stdin.buffer.read(len(chunk)) != chunk:
            raise SystemExit('Runtime staging file differs')
    while chunk := sys.stdin.buffer.read(1024 * 1024):
        if linked:
            raise SystemExit('Retained file differs')
        f.write(chunk)
    # Loss of the coordinator also closes stdin. Never publish short input.
    if f.tell() != int(sys.argv[3]):
        raise SystemExit('Incomplete runtime input')
    f.flush()
    os.fsync(fd)
    try:
        os.link(temp, path)
    except FileExistsError:
        retained = path.lstat()
        if not stat.S_ISREG(retained.st_mode) or retained.st_uid != os.getuid() or retained.st_mode & 0o077:
            raise SystemExit('Unsafe retained file')
        f.seek(0)
        with path.open('rb') as a:
            if hashlib.file_digest(a, 'sha256').digest() != hashlib.file_digest(f, 'sha256').digest():
                raise SystemExit('Retained file differs')
    if not os.path.samestat(info, temp.lstat()):
        raise SystemExit('Runtime staging file changed')
    temp.unlink()
    parent = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try: os.fsync(parent)
    finally: os.close(parent)
"""


def user_file(account, path, data=None, *, stream=None):
    size = len(data) if stream is None else os.fstat(stream.fileno()).st_size
    user_run(account, [sys.executable, "-c", USER_FILE, path, runtime_stage(path), str(size)], data=data,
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
    value = input(source.style(prompt, "choice")).strip()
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


def custom_themes(enabled=False):
    print("Choose custom for isolated Theme previews and custom HTML or JavaScript. "
          "It needs two more hostnames for management and preview. Simple uses no extra hosts by default.")
    default = "custom" if enabled else "simple"
    return ask_choice(f"Theme hosting [simple / custom] ({default}): ", ("simple", "custom"), default) == "custom"


def suggested_url(public, key):
    host = urlsplit(public).hostname
    try:
        ipaddress.ip_address(host)
        return None
    except ValueError:
        return ("https://admin." + host + "/management" if key == "management_url"
                else "https://preview." + host)


ADDRESS_LABELS = {"public_url": "Website URL", "management_url": "Management URL",
                  "preview_url": "Preview origin (no path)"}


def collect(selection, retained=None):
    source.heading("AChrix / Installation")
    print(f"Release: {source.brief(selection.tag)} ({selection.channel})")
    print("Use :back to review the previous input or :cancel to stop.")
    values = dict(retained or {})
    values.setdefault("database", "local")
    values.setdefault("ingress", "local")
    if "port" not in values:
        values["port"] = choose_port()
    fields = ["database", "ingress", "public_url"]
    custom = bool(values.get("preview_url"))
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
                print("Local runs management on this host only. Direct sets up public HTTPS with Nginx.")
                print("External uses a website and management address served by your own proxy.")
                previous = default
                values[key] = ask_choice(f"Ingress [local / direct / external] ({default}): ",
                                         ("local", "direct", "external"), default)
                if values[key] != "direct":
                    values.pop("preview_url", None)
                    custom = False
                if previous != values[key] and previous == "local":
                    values.pop("public_url", None)
                    values.pop("management_url", None)
            elif key == "theme":
                selected = custom_themes(custom)
                if selected != custom:
                    values.pop("management_url", None)
                    values.pop("preview_url", None)
                custom = selected
                fields[step + 1:] = ["management_url", "preview_url"] if custom else ["management_url"]
            else:
                direct = values["ingress"] == "direct"
                if direct and key != "public_url" and not default:
                    default = (suggested_url(values["public_url"], key) if custom else
                               values["public_url"].rstrip("/") + "/management")
                values[key] = ask_address(ADDRESS_LABELS[key] + (f" ({default})" if default else "") + ": ",
                                          default, https=direct)
                if key == "public_url":
                    fields[step + 1:] = ["theme"] if direct else ["management_url"]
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


def review_native_plan(plan):
    source.heading("Review native lifecycle plan")
    source.show_plan(plan)
    return confirm("Apply this exact native lifecycle plan?", details=plan)


def review(state, plan):
    source.heading("Preflight / Host tools")
    ready = sum(cap["state"] == "available" for cap in plan["capabilities"])
    print(f"{ready} of {len(plan['capabilities'])} host checks passed.")
    for capability in plan["capabilities"]:
        if capability["state"] == "available":
            continue
        if capability["state"] == "missing" and capability.get("package") == "postgresql":
            print("Local PostgreSQL: cluster inventory will be checked after package installation.")
            continue
        print(source.style("[ACTION] " + source.brief(capability["name"]) + ": " + source.brief(capability["state"]), "warning"))
    source.heading("Review prerequisite changes")
    print(f"Runtime: dedicated {USER} user, persistent systemd user manager; home {HOME}")
    print("Test transient user execution. If the user bus is missing, reload user units and start the user bus socket after any reviewed package repair.")
    print("Package candidates: " + (", ".join(plan["install"] + plan["update_candidates"]) or "none"))
    if plan["unresolved"]:
        print(source.style("[ACTION] Unresolved: " + ", ".join(plan["unresolved"]), "warning"))
    print(f"Database: {state['database']}; separate Control and first-site owners")
    if state["ingress"] != "local":
        print("Website: " + source.safe_text(state["public_url"]))
    print("Management: " + source.safe_text(state["management_url"]))
    if state.get("preview_url"):
        print("Theme preview: " + source.safe_text(state["preview_url"]))
        print("Point the website, management and preview DNS records to this server.")
    if state["ingress"] == "external":
        print("External ingress/TLS remains operator-managed; it is not provisioned or claimed here.")
    elif state["ingress"] == "direct":
        print("Direct HTTPS: use the selected native Nginx service and matching publication adapter.")
        print("Certificate and exact service/configuration effects are reviewed before activation.")
    else:
        print("Loopback evaluation only; public static serving is not configured.")
    print("No unrelated packages, roles, databases or services will be adopted.")
    print("Native migrations and first-site setup will use the existing lifecycle.")
    return confirm("Prepare this installation?", details={
        "installation": state.get("installation"), "site": state.get("site"),
        "host checks": {cap["name"]: cap["state"] for cap in plan["capabilities"]}})


def apt_output(stream):
    # dpkg and debconf can write a message and newline separately. Join those
    # writes, but flush unterminated prompts promptly even while APT waits.
    pending = b""
    while True:
        if pending and not select.select([stream], [], [], 0.08)[0]:
            yield pending
            pending = b""
        data = stream.read1(65536)
        if not data:
            if pending:
                yield pending
            return
        lines = (pending + data).splitlines(keepends=True)
        pending = b""
        if not lines[-1].endswith((b"\r", b"\n")) and len(lines[-1]) < 65536:
            pending = lines.pop()
        yield from lines


def apt_run(action, *args, reviewed=(), verbose=False):
    # Preserve native input, unknown messages and failure status.
    args = ["apt-get", action, *args, "-q=1", "-o", "APT::Get::Assume-Yes=false", "-o", "quiet::NoUpdate=true", "-o", "Dpkg::Use-Pty=false"]
    listing = None
    bootstrap = "postgresql" in args and not shutil.which("pg_lsclusters")
    native = re.compile(
        rb"^(?:Adding 'diversion of |update-alternatives: using |Created symlink '|Creating config file |"
        rb"Building PostgreSQL dictionaries |Removing obsolete dictionary files:|Moving old data out of the way|"
        rb"/usr/lib/postgresql/\d+/bin/initdb |The files belonging to this database |This user must also own |"
        rb"The database cluster will be initialized |The default (?:database encoding|text search configuration) |"
        rb"Data page checksums are |selecting (?:default|dynamic) |.* \.\.\. ok$|Preconfiguring packages \.\.\.)")

    progress = re.compile(rb"^(?:Reading (?:package lists|state information)|Building dependency tree|Get:\d+ |Hit:\d+ |Selecting previously unselected package |Preparing to unpack |"
                          rb"Unpacking |Setting up |Processing triggers for |\(Reading database )")
    with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env={**ENV, "LC_ALL": "C"}) as process:
        waiting_for_result = False
        for line in apt_output(process.stdout):
            if not verbose and line.rstrip() in (b"running bootstrap script ...", b"performing post-bootstrap initialization ...",
                                                 b"syncing data to disk ...", b"creating subdirectories ..."):
                waiting_for_result = True
                continue
            if waiting_for_result:
                waiting_for_result = False
                if line.strip() == b"ok":
                    continue
            if not verbose and line in (b"Reading package lists...", b"Building dependency tree...", b"Reading state information..."):
                continue
            if not verbose and line.endswith((b"\r", b"\n")):
                if line.rstrip() in (b"Suggested packages:", b"Recommended packages:",
                                     b"The following additional packages will be installed:",
                                     b"The following NEW packages will be installed:"):
                    listing = "transaction" if line.startswith(b"The following") else "suggestions"
                    continue
                if listing and re.fullmatch(rb"  [a-z0-9.+: |\-]+\r?\n", line):
                    if listing == "transaction":
                        extra = [name for name in line.decode("ascii").split() if name not in reviewed]
                        if extra:
                            print("APT added packages outside the review. Decline and retry: " + ", ".join(extra), flush=True)
                    continue
                listing = None
                if bootstrap and re.fullmatch(rb"/var/cache/debconf/tmp\.ci/postgresql\.config\.\w+: \d+: pg_lsclusters: not found\r?\n", line):
                    continue
                if progress.match(line) or native.match(line.rstrip()) or not line.strip():
                    continue
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
        if process.wait():
            raise InstallError(f"APT {action} declined or failed (exit {process.returncode}). "
                               "Check package sources, locks and dpkg --audit before retrying.")


def apply_package_changes(packages):
    if not packages:
        return
    source.heading("Review APT prerequisites")
    print("Checking dependencies…", flush=True)
    try:
        transaction = prerequisites.transaction(packages)
    except prerequisites.PrerequisiteError:
        if not confirm("APT simulation failed. Refresh package indexes and retry?"):
            raise InstallCancelled("Package index refresh declined")
        print("Refreshing package indexes…", flush=True)
        apt_run("update")
        transaction = prerequisites.transaction(packages)
    print("Requested: " + source.brief(", ".join(transaction["packages"])))
    details = {"requested": transaction["packages"]}
    # Expose versions without echoing repository URLs or maintainer output.
    versions = re.findall(r"^Inst ([a-z0-9.+:-]+) (?:\[([a-zA-Z0-9.+:~-]+)\] )?\(([a-zA-Z0-9.+:~-]+)",
                          transaction.get("summary", ""), re.MULTILINE)
    if versions:
        details["versions"] = {name: f"{old} → {new}" if old else new for name, old, new in versions}
    if transaction.get("configure"):
        details["configure"] = transaction["configure"]
        print("Also configure previously unpacked packages: " + source.safe_text(", ".join(transaction["configure"])))
    for key in ("install", "upgrade", "remove"):
        changes = transaction[key]
        details[key] = changes
        if key == "install":
            print(f"  New packages: {len(changes)} (including dependencies)")
            continue
        names = ", ".join(changes[:6]) + (" …" if len(changes) > 6 else "")
        line = f"  {key} ({len(changes)}): " + source.brief(names or "none")
        print(source.style(line, "warning" if key != "install" else "choice") if changes else line)
    require(not transaction["remove"], "APT proposes removals. Resolve shared dependencies before retrying.")
    print("Check the totals if APT asks again. Full review includes the package log.")
    output = {"reviewed": set(transaction["install"] + transaction["upgrade"])}

    def show_packages():
        output["verbose"] = True
        source.show_details(details)

    if not confirm("Continue to APT?", details=show_packages):
        raise InstallCancelled("Native package transaction declined")
    if "postgresql" in transaction["packages"] and not shutil.which("pg_lsclusters"):
        print("The installer will verify PostgreSQL cluster inventory after APT finishes.")
    print("Starting native APT installation…", flush=True)
    apt_run("install", "--no-install-recommends", "--no-remove", *transaction["packages"], **output)


def provision_packages(state, plan):
    apply_package_changes(plan["install"] + plan["update_candidates"])
    observed = prerequisites.discover(state["database"], state["ingress"])
    require(not observed["install"] and not observed["update_candidates"] and not observed["unresolved"],
            "Required capabilities are still unresolved: " +
            ", ".join(observed["install"] + observed["update_candidates"] + observed["unresolved"]))
    if "postgresql" in plan["install"] and observed.get("clusters"):
        print(source.style("[OK] PostgreSQL cluster inventory verified after package setup.", "ok"))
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


def local_inventory_query(state):
    """Bind the generated names to the local cluster, ownership markers and catalog OIDs."""
    prefix = "achrix_" + uuid.UUID(state["installation"]).hex[:20]
    control, site = prefix + "_control", prefix + "_site"
    runtime = site + "_runtime"
    marker = "AChrix installation " + str(uuid.UUID(state["installation"]))
    pending = "FALSE"
    if "database_intent" in state:
        intent = state["database_intent"]
        prior = state["local_inventory"]
        name, oid, owner = intent["name"], intent["oid"], intent["owner"]
        require(name in (control, site) and type(oid) is int and 16384 <= oid < 2**32
                and type(owner) is int and owner == prior["objects"].get("ROLE " + name)
                and intent["system"] == prior["system"] and prior["system"].isdigit(),
                "Invalid PostgreSQL creation intent")
        # CREATE DATABASE cannot share a transaction with COMMENT. Only the
        # exact preselected, closed database can bridge that commit boundary.
        pending = f"""datname='{name}' AND oid={oid}::oid AND datdba={owner}::oid
            AND (pg_control_system()).system_identifier::text='{prior["system"]}'
            AND NOT datallowconn AND datacl IS NULL
            AND shobj_description(oid,'pg_database') IS NULL"""
    # Reject shared roles, foreign grants, templates and privilege drift. Never
    # terminate other sessions, reassign objects or cascade into other databases.
    return f"""
    WITH roles AS (
      SELECT oid, rolname, rolcanlogin AND NOT (rolsuper OR rolcreatedb OR rolcreaterole
        OR rolreplication OR rolbypassrls) AND
        shobj_description(oid,'pg_authid') = '{marker}' ||
          CASE WHEN rolname='{runtime}' THEN ' site runtime'
          ELSE ' ' || (pg_control_system()).system_identifier::text || ' ' || oid::text END
        AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member=r.oid OR roleid=r.oid)
        AS owned FROM pg_roles r WHERE rolname IN ('{control}','{site}','{runtime}')
    ), dbs AS (
      SELECT oid, datname, NOT datistemplate AND pg_get_userbyid(datdba)=datname
        AND ((datallowconn AND shobj_description(oid,'pg_database')='{marker}')
             OR ({pending}))
        AND NOT EXISTS (SELECT FROM aclexplode(datacl) a
          WHERE a.grantee<>datdba AND NOT (datname='{site}' AND
            a.grantee IS NOT DISTINCT FROM (SELECT oid FROM roles WHERE rolname='{runtime}'))
          AND (a.grantee<>0 OR a.privilege_type='CONNECT')) AS owned
      FROM pg_database WHERE datname IN ('{control}','{site}')
    ), objects AS (
      SELECT 'DATABASE '||datname AS target, oid, owned FROM dbs
      UNION ALL SELECT 'ROLE '||rolname, oid, owned AND NOT EXISTS (
        SELECT FROM pg_shdepend s WHERE s.refclassid='pg_authid'::regclass
          AND s.refobjid=roles.oid AND NOT (s.dbid IN (SELECT oid FROM dbs)
          OR (s.classid='pg_database'::regclass AND s.objid IN (SELECT oid FROM dbs))))
      FROM roles
    )
    SELECT jsonb_build_object('system', (pg_control_system()).system_identifier::text,
        'objects', coalesce(jsonb_object_agg(target, CASE WHEN owned THEN oid::bigint END),
                            '{{}}'::jsonb)) AS inventory FROM objects"""


def local_inventory(state, cluster, drop=None):
    query = local_inventory_query(state)
    if drop is not None:
        prefix = "achrix_" + uuid.UUID(state["installation"]).hex[:20]
        control, site = prefix + "_control", prefix + "_site"
        runtime = site + "_runtime"
        # Re-evaluate the whole reviewed predicate on the very connection
        # performing DDL. Identifiers come only from the fixed UUID grammar.
        target, expected = drop
        require(target in {f"DATABASE {control}", f"DATABASE {site}", f"ROLE {control}",
                           f"ROLE {site}", f"ROLE {runtime}"}, "Unexpected PostgreSQL target")
        pg_admin(cluster, f"SELECT 'DROP {target}' FROM ({query}) q WHERE inventory = "
                          f"'{json.dumps(expected)}'::jsonb \\gexec")
        return
    inventory = json.loads(pg_admin(cluster, query + ";"))
    require(inventory["system"].isdigit() and all(type(oid) is int and oid > 0
            for oid in inventory["objects"].values()),
            "Unmarked, changed or shared PostgreSQL resource; reconcile local ownership first")
    intent = state.get("database_intent")
    recorded = state.get("local_inventory", {}).get("objects", {})
    for key in inventory["objects"]:
        if key.startswith("DATABASE ") and key not in recorded:
            require(intent and key == "DATABASE " + intent["name"],
                    "Unexpected PostgreSQL database without creation intent")
    if intent:
        objects = inventory["objects"]
        target = "DATABASE " + intent["name"]
        require(inventory["system"] == intent["system"]
                and (target not in objects or
                     (objects[target] == intent["oid"] and
                      objects.get("ROLE " + intent["name"]) == intent["owner"])),
                "PostgreSQL creation identity changed")
    return inventory


def record_local_inventory(state, cluster, path):
    observed = local_inventory(state, cluster)
    prior = state.get("local_inventory")
    if prior is None:
        require(not observed["objects"], "Local PostgreSQL names already in use; cannot establish ownership")
    else:
        require(observed["system"] == prior["system"]
                and prior["objects"].items() <= observed["objects"].items(),
                "Retained PostgreSQL cluster or object identity changed")
    if prior != observed:
        state["local_inventory"] = observed
        atomic_json(path, state)


def provision_database(state, cluster, label, dsn, probe, path):
    url = urlsplit(dsn)
    role = url.username
    password = url.password
    name = url.path[1:]
    expected = "achrix_" + uuid.UUID(state["installation"]).hex[:20] + "_" + label
    require(label in ("control", "site") and role == name == expected
            and password and re.fullmatch(r"[A-Za-z0-9_-]+", password)
            and url.hostname == "127.0.0.1" and url.port == cluster["port"],
            "Retained local database identity differs from the reviewed target")
    marker = "AChrix installation " + str(uuid.UUID(state["installation"]))
    target = "DATABASE " + name
    owner = "ROLE " + role
    record_local_inventory(state, cluster, path)
    prior = state["local_inventory"]
    if owner not in prior["objects"]:
        # Commit the password and a marker bound to the creating cluster
        # and role OID together. A lost acknowledgement needs no reset.
        execute(["runuser", "-u", cluster["owner"], "--", "psql", "-X", "-q", "-w",
                 "-h", "/var/run/postgresql", "-p", str(cluster["port"]),
                 "-d", "postgres", "-v", "ON_ERROR_STOP=1",
                 "-c", f"""BEGIN; DO $$ BEGIN
                    IF (pg_control_system()).system_identifier::text <> '{prior["system"]}' THEN
                        RAISE EXCEPTION 'PostgreSQL cluster changed';
                    END IF;
                    END $$; CREATE ROLE {role} LOGIN;""",
                 "-c", f"\\password {role}",
                 "-c", f"""DO $$ BEGIN
                    EXECUTE format('COMMENT ON ROLE {role} IS %L',
                        '{marker} ' || (pg_control_system()).system_identifier::text || ' ' ||
                        ('{role}'::regrole)::oid::text);
                    END $$; COMMIT;"""],
                data=(password + "\n" + password + "\n").encode(),
                confidential=True, detached=True)
        record_local_inventory(state, cluster, path)
        prior = state["local_inventory"]
    require(owner in prior["objects"], "Cannot verify local PostgreSQL owner")
    intent = state.get("database_intent")
    if target not in prior["objects"] and intent is None:
        intent = {"name": name, "system": prior["system"], "owner": prior["objects"][owner],
                  "oid": 16384 + secrets.randbelow(2**32 - 16384)}
        state["database_intent"] = intent
        atomic_json(path, state)
    if intent and intent["name"] == name:
        # Keep the inventory predicate on the DDL connection as for DROP.
        query = local_inventory_query(state)
        if target not in prior["objects"]:
            pg_admin(cluster, f"SELECT 'CREATE DATABASE {name} OWNER {role} OID {intent['oid']} "
                              f"ALLOW_CONNECTIONS false' FROM ({query}) q WHERE inventory = "
                              f"'{json.dumps(prior)}'::jsonb \\gexec")
            record_local_inventory(state, cluster, path)
            prior = state["local_inventory"]
        require(prior["objects"].get(target) == intent["oid"], "Cannot verify created database")
        # A single generated statement group commits all three effects or
        # none. Reentry after commit skips an already marked database.
        pg_admin(cluster, f"""SELECT 'REVOKE CONNECT ON DATABASE {name} FROM PUBLIC;
            COMMENT ON DATABASE {name} IS ''{marker}'';
            ALTER DATABASE {name} ALLOW_CONNECTIONS true'
            FROM ({query}) q WHERE inventory = '{json.dumps(prior)}'::jsonb
            AND EXISTS (SELECT FROM pg_database WHERE datname='{name}' AND NOT datallowconn)
            \\gexec""")
        completed = state.copy()
        del completed["database_intent"]
        require(local_inventory(completed, cluster) == prior, "Cannot verify database ownership marker")
        del state["database_intent"]
        atomic_json(path, state)
    require(target in prior["objects"], "Unexpected pending PostgreSQL creation")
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


def site_paths(state, site):
    require(str(uuid.UUID(site)) == site, "Expected a canonical site identity")
    if site == state["site"]:
        return HOME / "private", publication_root(state)
    container = direct_publication_root(state).parent.parent
    return HOME / ("private-" + site), container / ("site-" + site) / "publication"


def prepare_direct_parent(state, account, *, site=None):
    """Resume only the namespace already selected by protected topology.

    The container and its parent stay root-controlled. Root never traverses
    into the runtime-owned subtree to change its files.
    """
    root = direct_publication_root(state) if site is None else site_paths(state, site)[1]
    container = root.parent.parent
    require("topology_digest" in state, "Review the protected topology before preparing publication storage")
    source.protected_root_directory(container.parent)
    container.mkdir(mode=0o700, exist_ok=True)
    source.protected_root_directory(container)
    known = {"site", root.parent.name}
    for entry in state.get("direct_activation", {}).get("domains", {}).values():
        known.add(site_paths(state, entry["site"])[1].parent.name)
    require(set(os.listdir(container)) <= known, "Unowned entries in direct publication namespace")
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
                                     [urlsplit(url).hostname for url in binding_urls(state)])}),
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
        require(not user_exists(account, path) and not user_exists(account, runtime_stage(path)),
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
        base = f"APP_ENV=production\nAPP_DEBUG=false\nAPP_KEY=base64:{key}\nSESSION_COOKIE=achrix_session\nSESSION_ENCRYPT=true\n".encode()
        return source.connection_environment(base, dict.fromkeys(source.CONNECTION_KEYS, "off"))
    anchored_config(state, account, state_path, environment_path, "environment", generate)


def prepare_config(state, account, cluster, state_path, probe):
    config = HOME / "config"
    topology_path = config / "topology.json"
    environment_path = config / "runtime.env"
    topology = prepare_topology(state, account, cluster, state_path, topology_path, probe)
    media_id = topology["sites"][0]["media_pool_id"]
    if "media_pool_id" not in state:
        state["media_pool_id"] = media_id
        atomic_json(state_path, state)
    require(state["media_pool_id"] == media_id, "Protected Media placement changed")
    if state["database"] == "local":
        record_local_inventory(state, cluster, state_path)
    prepare_environment(state, account, state_path, environment_path)
    prepare_site_roots(state, account, topology)
    if state["database"] == "local":
        pool = next(p for p in topology["site_data_pools"] if p["id"] == topology["sites"][0]["data_pool_id"])
        control = provision_database(state, cluster, "control", topology["control_database_url"], probe, state_path)
        record_local_inventory(state, cluster, state_path)
        site = provision_database(state, cluster, "site", pool["database_url"], probe, state_path)
        verify_independent_databases(control, site)
        record_local_inventory(state, cluster, state_path)
        for identity in (control, site):
            require(identity["database"] == identity["role"] and
                    str(state["local_inventory"]["objects"]["DATABASE " + identity["database"]]) == str(identity["database_oid"]),
                    "Native connection differs from the provisioned local database")
        provision_site_runtime(state, cluster, pool, site, probe)
        record_local_inventory(state, cluster, state_path)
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
    print(source.style("[ACTION] Runtime systemd-run transient execution failed (exit 1). The runtime user bus is missing.", "warning"))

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


def binding_urls(config):
    return [config["public_url"], config["management_url"], *([config["preview_url"]] if config.get("preview_url") else [])]


def checked_binding_preview(result, selection):
    source.verify_build(result["build"], selection)
    binding = result["bindings"]
    require(isinstance(binding["hosts"], list) and all(isinstance(h, str) for h in binding["hosts"]),
            "Native binding preview did not return hostnames")
    for url in binding_urls(binding):
        address(url)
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
                                       bindings=binding_urls(state),
                                       runner=run)
        return checked_binding_preview(result, selection)


def native_binding_preview(account, helper, receipt, selection, public_url, management_url, preview_url=None):
    archive = receipt.parent / selection.name
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("check-artifact.py"),
                                archive, "--sha256", selection.sha256, "--source", selection.source_commit,
                                "--check-native", "--bindings", public_url, management_url,
                                *([preview_url] if preview_url else [])], capture=True)
        result = json.loads(raw)
        return checked_binding_preview(result, selection)
    except source.InvalidBindings:
        raise
    except (InstallError, ValueError, KeyError, TypeError):
        raise InstallError("Native executable or binding preview failed; inspect the exact artifact/addresses. No new database setup was started in this step.") from None


def validated_binding_preview(state, preview, *, correct=False):
    """Use the same canonical claim validation as the eventual renderer."""
    while True:
        try:
            binding = preview(state)
        except source.InvalidBindings as exc:
            if not correct or "topology_digest" in state or state["ingress"] == "local":
                raise
            print(source.style(source.diagnostic(exc), "warning"))
            direct = state["ingress"] == "direct"
            while True:
                state["public_url"] = ask_address(f"Website URL ({state['public_url']}): ", state["public_url"], https=direct)
                try:
                    state["management_url"] = ask_address(f"Management URL ({state['management_url']}): ",
                                                          state["management_url"], https=direct)
                    if state.get("preview_url"):
                        state["preview_url"] = ask_address(f"Preview origin ({state['preview_url']}): ",
                                                          state["preview_url"], https=True)
                    break
                except PreviousInput:
                    continue
            state.pop("native_binding_preview", None)
            continue
        if binding is None or state["ingress"] != "direct":
            return binding
        try:
            require(bool(binding.get("preview_url")) == bool(state.get("preview_url")),
                    "The selected build did not confirm the requested preview profile")
            ingress.binding_groups(binding)
            return binding
        except ingress.DirectBindingError as exc:
            if not correct or "topology_digest" in state:
                raise InstallError(str(exc)) from None
            print(f"Direct HTTPS binding: {source.diagnostic(exc)}. Correct the unresolved address.")
            field = exc.field
        while True:
            label = ADDRESS_LABELS[field]
            try:
                state[field] = ask_address(f"{label} ({state[field]}): ", state[field], https=True)
                break
            except PreviousInput:
                if field == "preview_url":
                    field = "management_url"
                elif field == "management_url":
                    field = "public_url"
                else:
                    raise InstallCancelled("Address correction cancelled; review the retained inputs on reentry") from None
        # The old preview is no longer the proposed binding. No topology is
        # anchored and the corrected pair still needs exact native validation.
        state.pop("native_binding_preview", None)


def preview_installation(account, helper, receipt, selection, state, state_path, *, correct_direct=False):
    previous = binding_urls(state)
    binding = validated_binding_preview(
        state, lambda values: native_binding_preview(
            account, helper, receipt, selection, *binding_urls(values)),
        correct=correct_direct)
    if correct_direct and previous != binding_urls(state):
        print(f"Website: {source.safe_text(binding['public_url'])}\nManagement: {source.safe_text(binding['management_url'])}")
        if binding.get("preview_url"):
            print("Theme preview: " + source.safe_text(binding["preview_url"]))
        if not confirm("Use these corrected addresses?"):
            raise InstallCancelled("Corrected addresses declined; retained preparation can be resumed")
    if "native_binding_preview" in state:
        require(state["native_binding_preview"] == binding,
                "Native binding preview changed; review retained configuration")
    else:
        require("topology_digest" not in state,
                "Existing prepared topology needs its original native configuration review")
        state["native_binding_preview"] = binding
        state.update({k: binding[k] for k in ADDRESS_LABELS if k in binding})
        atomic_json(state_path, state)
    return binding


def native(account, helper, *args, capture=False):
    try:
        return user_run(account, [sys.executable, helper, "--root", HOME / "runtime", *args], capture=capture)
    except InstallError as exc:
        raise InstallError(f"Native {args[0]}: {exc}") from None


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
    print(f"Proposed backend port: {port}; management: {source.safe_text(binding['management_url'])}")
    print("Retain the reviewed installation, configuration, databases and artifact. The unrelated listener is not changed.")
    if not confirm("Review and use the new first-use backend port?"):
        raise InstallCancelled("Backend port change declined; retained installation can be resumed")
    state["pending_backend_port"] = {"previous_port": state["port"], "port": port,
                                     "binding": binding, "review_digest": review["review_digest"]}
    atomic_json(state_path, state)
    resume_first_port(state, state_path, account, helper, selection, fresh_review=True)
    return True


launcher_bytes = source.launcher_bytes
publish_launcher = source.publish_launcher


def operator_files(state):
    """Exact purge inventory. Never infer ownership from a conventional name."""
    if "operator" not in state:
        return []
    record = state["operator"]
    selection = source.selection_record(state["selection"])
    directory = source.operator_directory(state)
    tools = directory / "tools"
    archive = directory / selection.name
    receipt = directory / (selection.name + ".release.json")
    require(set(directory.iterdir()) == {archive, receipt, tools},
            "Unexpected retained operator inventory")
    require(source.protected_component_hashes(tools, source.INSTALLER_TOOLS) == record["tools"],
            "Retained operator tools changed")
    source.protected_root_artifact(receipt)
    require(hashlib.sha256(receipt.read_bytes()).hexdigest() == record["receipt"] and
            source.read_receipt(receipt) == selection, "Retained operator receipt changed")
    source.protected_root_artifact(archive)
    with archive.open("rb") as stream:
        require(archive.stat().st_size == selection.size and
                hashlib.file_digest(stream, "sha256").hexdigest() == selection.sha256,
                "Retained operator archive changed")
    files = [archive, receipt, *sorted(tools.iterdir())]
    require(all(path.stat().st_nlink == 1 for path in files), "Unexpected operator file hard link")
    launcher = source.OPERATOR
    if launcher.exists() or launcher.is_symlink():
        source.protected_root_artifact(launcher)
        require(stat.S_IMODE(launcher.stat().st_mode) == 0o755 and
                hashlib.sha256(launcher.read_bytes()).hexdigest() == record["launcher"],
                f"Unowned or changed command at {launcher}")
        # A power loss between link and unlink can leave both names. Only
        # accept this installation's staging name pointing at that same inode.
        if record["pending"] and launcher.stat().st_nlink == 2:
            aliases = [path for path in launcher.parent.glob(f".{directory.name}-*")
                       if stat.S_ISREG(path.lstat().st_mode) and path.samefile(launcher)]
            require(len(aliases) == 1, "Unexpected operator command hard link")
            files.append(aliases[0])
        else:
            require(launcher.stat().st_nlink == 1, "Unexpected operator command hard link")
        files.append(launcher)
    else:
        require(record["pending"], f"Missing installed command at {launcher}")
    return files


def retain_operator(state, state_path, archive, selection):
    """Publish a complete private bundle, then journal command creation before linking."""
    if "operator" not in state:
        path = source.OPERATOR
        source.protected_root_directory(path.parent)
        require(not path.exists() and not path.is_symlink(), f"Unowned command at {path}; left unchanged")
        source.protected_root_directory(STATE)
        # Preserve the reviewed identity even if copying the archive fails.
        atomic_json(state_path, state)
        with tempfile.TemporaryDirectory(prefix=".operator-", dir=STATE) as tmp:
            directory = STATE / ("operator-" + secrets.token_hex(16))
            stage = Path(tmp) / directory.name
            stage.mkdir(mode=0o700)
            retained = stage / selection.name
            with archive.open("rb") as src, retained.open("xb") as dst:
                shutil.copyfileobj(src, dst)
                dst.flush()
                os.fsync(dst.fileno())
            tools = source.materialize_verified_files(retained, selection, stage / "tools", source.INSTALLER_TOOLS)
            receipt = stage / (selection.name + ".release.json")
            atomic_json(receipt, selection.record())
            state["operator"] = {"directory": directory.name, "pending": True,
                                 "receipt": hashlib.sha256(receipt.read_bytes()).hexdigest(),
                                 "tools": source.protected_component_hashes(tools, source.INSTALLER_TOOLS),
                                 "launcher": hashlib.sha256(launcher_bytes(stage)).hexdigest()}
            require(not directory.exists() and not directory.is_symlink(), "Operator directory collision")
            stage.rename(directory)
            source.sync_dir(STATE)
    atomic_json(state_path, state)
    if state["operator"]["pending"]:
        complete_operator(state, state_path)


def complete_operator(state, state_path):
    record = state["operator"]
    files = operator_files(state)
    if record["pending"]:
        directory = source.operator_directory(state)
        if source.OPERATOR not in files:
            require(hashlib.sha256(launcher_bytes(directory)).hexdigest() == record["launcher"],
                    "Retained operator command identity changed")
            publish_launcher(directory)
            operator_files(state)
        else:
            for path in files:
                if path.parent == source.OPERATOR.parent and path.name.startswith(f".{directory.name}-"):
                    require(path.samefile(source.OPERATOR), "Command staging identity changed")
                    path.unlink()
            source.sync_dir(source.OPERATOR.parent)
        record["pending"] = False
        atomic_json(state_path, state)


def resolve_receipt(path, *, timeout=source.DEFAULT_NETWORK_TIMEOUT):
    source.protected_root_directory(path.parent)
    require(path.is_file() and not path.is_symlink(), "Expected a local release receipt")
    record = source.read_receipt(path)
    selection = source.resolve(source.GitHub(timeout), record.channel, record.tag, source.host_target())
    require(record == selection, "The local receipt differs from the current exact published release")
    archive = source.protected_root_artifact(path.parent / selection.name)
    source.verify_selection(archive, selection)
    return archive, selection


def observe_management(account, helper, url, *, control=False):
    # Run the exact admitted network diagnostic as the dedicated runtime
    # identity. The guest response may contain a session and CSRF token;
    # only the diagnostic's small structured observation leaves that process.
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("installer-ingress.py"),
                                "probe-control" if control else "probe-management", url], capture=True, confidential=True)
        return source.management_observation(raw)
    except (InstallError, OSError, ValueError, KeyError, TypeError, AttributeError):
        return source.unobserved_management("probe-unavailable")


def observe_publication(account, helper, url, *, preview=False):
    try:
        raw = user_run(account, [sys.executable, "-I", helper.with_name("installer-ingress.py"),
                                "probe-preview" if preview else "probe-publication", url], capture=True, confidential=True)
        result = json.loads(raw)
        require(result["state"] in ("public-route-observed", "unexpected-public-response",
                                   "preview-route-observed", "unexpected-preview-response",
                                   "tls-unverified", "unreachable"), "Invalid public observation")
        status = result["http_status"]
        require(status is None or (type(status) is int and 100 <= status <= 599), "Invalid HTTP observation")
        return {"state": result["state"], "http_status": status, "tls_verified": result["tls_verified"] is True}
    except (InstallError, OSError, ValueError, KeyError, TypeError, AttributeError):
        return {"state": "probe-unavailable", "http_status": None, "tls_verified": False}


def preview_verified(account, helper, urls):
    if not urls.get("preview_url"):
        return True
    result = observe_publication(account, helper, urls["preview_url"], preview=True)
    print("Theme preview: " + source.safe_text(urls["preview_url"]) + "  " + result["state"])
    return result["state"] == "preview-route-observed" and result["tls_verified"]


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
    roots = record.get("publications", record["publication"])
    observation = ingress.service_reader_observation(roots, record["unit"])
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


def ingress_details(record, certificates):
    details = {key: record[key] for key in ("unit", "include", "dropin", "addresses", "profile_sha256") if key in record}
    details["certificates"] = [{"hostname": host, "fullchain": str(pair[0])} for host, pair in certificates.items()]
    return details


def review_http_redirects(state):
    bindings = state["native_binding_preview"]
    groups = ingress.binding_groups(bindings)
    for host in ingress.redirect_hosts(groups):
        if "preview" in groups[host, 443]:
            print(f"Preview: {host} rejects plain HTTP requests.")
            continue
        print(f"HTTP redirect: {host} on port 80 to HTTPS on port 443 (308, configured paths only)")


def check_http_owners(unit, configuration, *, proc=Path("/proc")):
    """Only the selected master may already own a requested HTTP socket."""
    listeners = set()
    try:
        for address, table in (("0.0.0.0", "tcp"), ("[::]", "tcp6")):
            if f"    listen {address}:80;" not in configuration.splitlines():
                continue
            for line in (proc / "net" / table).read_text().splitlines()[1:]:
                fields = line.split()
                if fields[3] == "0A" and fields[1].endswith(":0050"):
                    listeners.add("socket:[" + fields[9] + "]")
        if not listeners:
            return
        snapshot = ingress.unit_process_snapshot(unit)
        if snapshot:
            for fd in (proc / str(snapshot["main_pid"]) / "fd").iterdir():
                try:
                    listeners.discard(os.readlink(fd))
                except FileNotFoundError:
                    continue
    except (OSError, IndexError):
        raise InstallError("Cannot verify port 80 ownership. Check /proc/net and the selected "
                           "Nginx service before retrying direct activation.") from None
    require(not listeners, f"TCP port 80 has a listener outside the verified {unit} master. "
            "Identify it with ss -ltnp 'sport = :80'. Preserve the existing service and use "
            "external ingress, or coordinate freeing the port before retrying.")


def check_http_redirects(observation, configuration):
    if observation.get("ignored_server_name"):
        affected = ", ".join(observation.get("duplicate_listeners", []))
        raise InstallError("Nginx ignored a duplicate server_name" + (": " + affected if affected else "") +
                           ". Inspect nginx -T for the existing route and use nginx -t to verify the "
                           "conflicting hostname and listener. Reconcile the existing virtual host "
                           "with its owner or select external ingress. Retry after nginx -t is clear.")
    # Only the plain wildcard listen directives emitted by http_redirects
    # depend on sibling HTTP defaults. TLS :80 and custom ports are separate.
    listeners = {line.strip() for line in configuration.splitlines()}
    for family, conflict in observation.get("http_conflicts", {}).items():
        socket_name = "[::]:80" if family == "::" else "0.0.0.0:80"
        if f"listen {socket_name};" not in listeners:
            continue
        if conflict == "implicit-default":
            remedy = (f"An existing HTTP server relies on the implicit default for {socket_name}. "
                      f"Mark the intended existing default with 'listen {socket_name} default_server;' "
                      "(add default_server to its existing listen directive if present, keeping its options).")
        elif conflict == "non-http":
            remedy = (f"A stream or mail service already owns TCP port 80 on {socket_name}. "
                      "Preserve its listener and route HTTP using external ingress, or coordinate a port change.")
        elif conflict == "socket-options":
            remedy = (f"The existing port 80 listener conflicts with plain HTTP on {socket_name}. "
                      "Check nginx -T for ssl, http2, proxy_protocol or dual-stack ipv6only=off. "
                      "Keep required socket options and use external ingress for this proxy.")
        else:
            remedy = (f"An address-specific HTTP listener takes precedence over {socket_name}. "
                      "Inspect the HTTP server blocks with nginx -T. Adding default_server alone cannot fix this. "
                      f"Only if safe, consolidate on listen {socket_name} with one explicit default_server. "
                      "Otherwise keep address isolation and manage routing separately.")
        raise InstallError(f"Automatic HTTP redirect activation paused. {remedy} "
                           "Test with nginx -t and retry the same operation. Installation settings are retained.")


def direct_activation_plan(state, profile, certificates, addresses, *, unit="nginx.service",
                           include_dir=Path("/etc/nginx/conf.d"),
                           systemd_dir=Path("/etc/systemd/system"), previous=None, domains=None, control_url=None):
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
    check_http_redirects(original, "")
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
    domains = (previous or {}).get("domains", {}) if domains is None else domains
    control_url = control_url or (previous or {}).get("control_url")
    extras = []
    certificates = dict(certificates)
    if domains and not state.get("pending_domain"):
        verify_retained_certificates(state, domains)
    for hostname, item in sorted(domains.items()):
        extras.append((domain_bindings(hostname, item), site_paths(state, item["site"])[1]))
        certificates.update(item["certificates"])
    roots = [str(publication), *(str(root) for _, root in extras)] if extras else publication
    options = {"extra_sites": extras, "control_url": control_url} if extras else {}
    config = ingress.render(state["native_binding_preview"], state["port"], publication,
                            profile, certificates, addresses, gzip_static=ingress.gzip_static_available(native_start[0]),
                            **options)
    check_http_redirects(original, config)
    check_http_owners(unit, config)
    record = {"unit": unit, "original_argv": native_start,
              "wrapped_argv": ingress.systemd_reader_command(native_start, roots, launcher),
              "include": str(include), "configuration": config, "dropin": str(dropin),
              "override": ingress.systemd_reader_override(native_start, roots, launcher),
              "publication": str(publication), "prior_active": status["active"],
              "prior_enabled": status["enabled"], "addresses": list(addresses), "phase": "reviewed"}
    if extras:
        record.update(domains=domains, publications=roots, control_url=control_url)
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
    removed = []
    for path, content, prior in activation_files(record):
        if prior is not None:
            root_owned_file(path, prior, previous=content)
        elif path.exists() or path.is_symlink():
            root_owned_file(path, content, remove=True)
            removed.append((path, content))
    if previous is None and requested and record["prior_active"] == "active":
        # Test the remaining vhosts before changing the loaded unit or stopping workers.
        try:
            require(ingress.checked_service_configuration(prior_argv)["shared_configuration_verified"],
                    "Remaining Nginx configuration failed validation; service left running")
        except Exception:
            for path, content in removed:
                root_owned_file(path, content)
            raise
    execute(["systemctl", "daemon-reload"])
    require(ingress.unit_start_observation(record["unit"])["argv"] == prior_argv,
            "The reviewed prior native service start was not restored")
    if previous is not None:
        verify_activation_files(previous, candidate_only=True)
        require(ingress.checked_service_configuration(record["original_argv"], previous["include"])["shared_configuration_verified"],
                "The reviewed prior Nginx configuration was not restored")
    if requested:
        if record["prior_active"] == "active":
            if previous is not None and state.get("pending_domain"):
                # Recovery reloads only the predecessor. A failed new lineage
                # must never prevent restoration of the surviving hosts.
                verify_retained_certificates(state, previous.get("domains", {}))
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
        def verify_configured_service():
            verify_activation_files(record, candidate_only=True)
            checked = ingress.checked_service_configuration(record["original_argv"], include)
            check_http_redirects(checked, record["configuration"])
            require(ingress.unit_start_observation(unit)["argv"] == record["wrapped_argv"]
                    and checked["shared_configuration_verified"],
                    "Configured native ingress differs from its reviewed start/configuration")

        verify_configured_service()
        observation = direct_reader_observation(record)
        if not observation["complete_inventory_verified"]:
            print("The retained native service is not currently verified; restarting it may affect sibling virtual hosts.")
            if not confirm("Restart the reviewed native service?"):
                raise InstallCancelled("Native ingress restart declined")
            verify_configured_service()
            check_http_owners(unit, record["configuration"])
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
        # A retained review can be resumed long after the original observation.
        if not include.exists() or include.read_bytes() == owned[0][2]:
            before = ingress.checked_service_configuration(record["original_argv"], include if previous else None)
            check_http_redirects(before, record["configuration"])
            require(before["shared_configuration_verified"], "Existing Nginx configuration failed revalidation")
        root_owned_file(include, owned[0][1], previous=owned[0][2])
        request = state.get("pending_domain")
        options = {}
        if request:
            options = {"new_host": domain_hosts(request["domain"], request), "exclude_owned": True}
        elif state.get("preview_url") and not previous:
            options = {"new_host": direct_hosts(state), "exclude_owned": True,
                       "ports": direct_ports(state)}
        checked = ingress.checked_service_configuration(record["original_argv"], include, **options)
        require(not checked.get("host_claimed"), "Another Nginx server now claims the reviewed domain")
        check_http_redirects(checked, record["configuration"])
        if checked.get("njs_unavailable"):
            raise MissingNjs("Actual native configuration cannot load the HTTP njs adapter")
        require(checked["shared_configuration_verified"],
                "Native Nginx candidate or exact include was not verified; no configuration will be activated")
        check_http_owners(unit, record["configuration"])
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
            raise InstallError(f"Direct activation failed: {source.diagnostic(exc)}. "
                               f"Recovery is unresolved: {source.diagnostic(rollback)}") from None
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


def certificate_choice(host):
    pair = ["", ""]
    while True:
        choice = ask_choice(f"Certificate for {host} [obtain / existing] (obtain): ",
                            ("obtain", "existing"), "obtain")
        if choice == "obtain":
            return None
        index = 0
        while index >= 0:
            label = ("Certificate fullchain path", "Certificate private key path")[index]
            prior = pair[index]
            try:
                value = field_input(label + (f" [{source.brief(prior)}]" if prior else "") + ": ") or prior
                if not Path(value).is_absolute() or not Path(value).is_file():
                    print("Enter an absolute path to an existing file.")
                    continue
            except PreviousInput:
                index -= 1
                continue
            except (OSError, ValueError):
                print("Cannot inspect that path. Check the file and permissions.")
                continue
            pair[index] = value
            if index == 0:
                index += 1
            elif verified_direct_certificate(host, pair):
                return pair
            else:
                print("Certificate/key, name or system trust not verified. Check both paths or use :back.")
                index = 0


def issue_certificates(obtain, name, config_root, executable):
    status, plugins = prerequisites.observe(["certbot", "plugins"])
    if status == "missing" or (status == "available" and not re.search(r"(?m)^\* nginx\b", plugins)):
        require(prerequisites.apt_manager(), "Install the compatible native Certbot Nginx authenticator")
        apply_package_changes(["python3-certbot-nginx"])
        status, plugins = prerequisites.observe(["certbot", "plugins"])
    require(status == "available" and re.search(r"(?m)^\* nginx\b", plugins),
            "Native Certbot Nginx authenticator is not available")
    # Keep Certbot's own account/terms prompts, challenge, renewal and storage.
    execute(["certbot", "certonly", "--nginx", "--cert-name", name,
             "--nginx-server-root", config_root, "--nginx-ctl", executable,
             *[value for host in obtain for value in ("-d", host)]])


def direct_hosts(state):
    return {ingress.binding(url)[0] for url in binding_urls(state["native_binding_preview"])}


def direct_ports(state):
    return {80} | {ingress.binding(url)[1] for url in binding_urls(state["native_binding_preview"])}


def check_theme_hosts(state):
    if not state.get("preview_url") or "direct_activation" in state:
        return
    # Reject conflicting names before anchoring a fresh topology and again
    # before certificate issuance. No shared host is reconfigured here.
    argv = ingress.unit_start_observation("nginx.service")["argv"]
    checked = ingress.checked_service_configuration(argv, new_host=direct_hosts(state), ports=direct_ports(state))
    require(checked["shared_configuration_verified"] and not checked["host_claimed"],
            "Check Nginx for website, management or preview hostname conflicts")


def verify_retained_certificates(state, domains):
    pairs = dict(state["direct_certificates"])
    require(set(pairs) == direct_hosts(state), "Check the retained certificates for the original site")
    for host, row in domains.items():
        extra = row["certificates"]
        require(set(extra) == set(domain_hosts(host, row)) and set(pairs).isdisjoint(extra),
                "Check the retained domain certificates for " + host)
        pairs.update(extra)
    for name, pair in pairs.items():
        require(verified_direct_certificate(name, pair),
                f"Retained TLS material is not currently valid for {name}. Renew or recover the original certificate paths.")


def obtain_direct_certificates(state, state_path):
    """Reuse actual trusted certificates or delegate issuance to native Certbot."""
    hosts = sorted(direct_hosts(state))
    retained = state.get("direct_certificates")
    if retained is not None:
        verify_retained_certificates(state, {})
        return retained
    pending = state.get("pending_certificates")
    if pending is None:
        certificates = trusted_existing_certificates(hosts)
        obtain = []
        for host in hosts:
            if host in certificates:
                continue
            pair = certificate_choice(host)
            if pair:
                certificates[host] = pair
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
        issue_certificates(obtain, "achrix-" + state["installation"], config_root, start[0])
        observed = trusted_existing_certificates(obtain)
    certificates.update(observed)
    require(set(certificates) == set(hosts) and all(
        verified_direct_certificate(host, pair) for host, pair in certificates.items()),
        "Direct HTTPS certificate material was not verified; native preparation is retained")
    state["direct_certificates"] = certificates
    state.pop("pending_certificates", None)
    atomic_json(state_path, state)
    return certificates


def domain_name(value, account, helper):
    domain = re.sub(r"^https://", "", value.strip(), flags=re.I).removesuffix("/").removesuffix(".")
    if not domain.isascii():
        # Use the same WHATWG conversion as the panel. Python's built-in
        # IDNA 2003 codec would silently turn ß into a different DNS name.
        require(not re.search(r"[\s\\/?#@%:\x00-\x1f\x7f]", domain), "Enter only the domain name")
        url = "https://" + domain
        try:
            preview = json.loads(user_run(account, [helper.parent.parent / "achrix",
                                      "--validate-install-bindings", url, url + "/management"], capture=True))
            domain, = preview["hosts"]
            require(isinstance(domain, str) and domain.isascii(), "Invalid domain")
        except (ValueError, KeyError, TypeError):
            raise InstallError("Enter a valid domain, for example blog.example.org") from None
    domain = domain.lower()
    labels = domain.split(".")
    require(len(labels) > 1 and len(domain) <= 253 and not labels[-1].isdigit() and
            all(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", part) for part in labels),
            "Enter a domain without a port or path, for example blog.example.org")
    return domain


def domain_hosts(domain, request):
    if "preview_host" not in request and "management_host" not in request:
        return [domain]
    hosts = [domain, request["management_host"], request["preview_host"]]
    require(len(set(hosts)) == 3, "Use separate website, management and preview domains")
    return hosts


def domain_bindings(host, request=None):
    hosts = domain_hosts(host, request or {})
    urls = {"public_url": "https://" + host, "management_url": "https://" + host + "/management"}
    if len(hosts) == 3:
        urls.update(management_url="https://" + hosts[1] + "/management", preview_url="https://" + hosts[2])
    return urls


def choose_domain_profile(request, account, helper):
    if not custom_themes():
        return
    domain = request["domain"]
    for field, label, prefix in (("management_host", "Management", "admin"), ("preview_host", "Preview", "preview")):
        default = prefix + "." + domain
        value = field_input(f"{label} domain [{default}]: ") or default
        request[field] = domain_name(value, account, helper)


def domain_dns(state, domain, *, website=None):
    # A shared address is a useful suggestion, not proof of routing. The
    # original host may itself be proxied, load balanced or behind NAT.
    primary = urlsplit(state["public_url"]).hostname
    observed = ingress.resolve_origin(domain, 443)
    reference = ingress.resolve_origin(primary, 443)["addresses"]
    print("DNS for " + domain + ": " + (", ".join(observed["addresses"]) or "not resolved"))
    if not reference or set(observed["addresses"]) - set(reference) or not observed["addresses"]:
        print("Point A / AAAA records to this server's public IPv4 / IPv6 addresses. "
              "Verify proxy and NAT settings. DNS records will not be edited.")
        for address in reference:
            kind = "AAAA" if ipaddress.ip_address(address).version == 6 else "A"
            print(f"  {domain}  {kind}  {address}  (observed for {primary}, verify before use)")
    require(observed["addresses"], f"Wait for DNS to resolve, then run achrix --add-site {website or domain} again")
    return observed["addresses"]


def domain_topology(state, request, raw):
    digest = hashlib.sha256(raw).hexdigest()
    if digest == request.get("after"):
        return raw
    require(digest == request["before"], "Protected topology changed. Inspect the retained installation.")
    topology = json.loads(raw)
    original = next((row for row in topology["sites"] if row["id"] == state["site"]), None)
    require(topology["installation_id"] == state["installation"] and original
            and original.get("media_pool_id") == state["media_pool_id"]
            and any(p["placement"] == "shared" and p["id"] == original["data_pool_id"]
                    for p in topology["site_data_pools"])
            and any(p["placement"] == "shared" and p["id"] == original["media_pool_id"]
                    for p in topology["media_pools"]), "Check the managed installation's shared storage")
    site = request["site"]
    private, publication = site_paths(state, site)
    require(all(row["id"] != site for row in topology["sites"]), "Site identity is already in use")
    if request.get("new_control"):
        topology["control_management_url"] = request["control_url"]
    topology["sites"].append({"id": site, "data_pool_id": original["data_pool_id"],
                              "media_pool_id": original["media_pool_id"],
                              "private_root": str(private), "publication_root": str(publication)})
    topology["trusted_hosts"] = sorted(set(topology["trusted_hosts"]) | set(domain_hosts(request["domain"], request)))
    candidate = topology_bytes(topology)
    require("after" not in request or hashlib.sha256(candidate).hexdigest() == request["after"],
            "The retained domain request differs from the current topology")
    return candidate


def domain_nginx(previous, hosts):
    verify_activation_files(previous, candidate_only=True)
    require(ingress.unit_start_observation(previous["unit"])["argv"] == previous["wrapped_argv"],
            "The retained Nginx service start has changed")
    start = ingress.native_nginx_argv(previous["original_argv"])
    source.protected_root_artifact(Path(start[0]).resolve(strict=True))
    checked = ingress.checked_service_configuration(start, previous["include"], new_host=hosts)
    require(checked["shared_configuration_verified"], "Verify the existing Nginx configuration first")
    require(not checked["host_claimed"], "Nginx already claims a selected hostname. Review the existing virtual hosts first.")
    return start, checked


def review_domain_listeners(state, previous, request, checked):
    # Validate the combined listener set before Certbot or site enrollment.
    # An existing site can use a custom TLS port, including port 80.
    extras = []
    for name, row in previous.get("domains", {}).items():
        extras.append((domain_bindings(name, row), site_paths(state, row["site"])[1]))
    extras.append((domain_bindings(request["domain"], request), site_paths(state, request["site"])[1]))
    sites = ingress.site_groups(state["native_binding_preview"], publication_root(state), extras,
                                control_url=request["control_url"])
    redirects = "\n".join(block for groups, _ in sites
                          for block in ingress.http_redirects(groups, previous["addresses"]))
    check_http_redirects(checked, redirects)
    check_http_owners(previous["unit"], redirects)


def domain_certificates(state, request, hosts):
    existing = request.get("certificates", {})
    pairs = {}
    for host in hosts:
        pair = existing.get(host)
        if pair and verified_direct_certificate(host, pair):
            pairs[host] = pair
        else:
            require(not state["direct_activation"].get("previous"),
                    "Recover the reviewed certificate for " + host + " before resuming")
    missing = [host for host in hosts if host not in pairs]
    if missing:
        observed = trusted_existing_certificates(missing)
        for host in missing:
            pair = observed.get(host) or certificate_choice(host)
            if pair:
                pairs[host] = pair
    return pairs


def complete_domain_certificates(state, request, hosts, pairs):
    obtain = [host for host in hosts if host not in pairs]
    if obtain:
        start, checked = domain_nginx(state["direct_activation"], hosts)
        require(checked.get("main_config") and Path(checked["main_config"]).name == "nginx.conf",
                "The Certbot Nginx plugin needs a standard nginx.conf. Choose an existing certificate.")
        directory = Path(checked["main_config"]).parent
        source.protected_root_directory(directory)
        # A new site always gets its own lineage, never another site's.
        issue_certificates(obtain, "achrix-" + state["installation"] + "-" + request["site"], directory, start[0])
        pairs.update(trusted_existing_certificates(obtain))
    for host in hosts:
        require(host in pairs, "Certbot finished without a verified certificate for " + host)
        require(verified_direct_certificate(host, pairs[host]), "Certificate changed for " + host)
    request["certificates"] = pairs


def register_domain(account, helper, request, proposed, *, check=False):
    command = [sys.executable, "-I", helper, "--root", HOME / "runtime", "domain-register",
               "--site", request["site"], "--domain", request["domain"], "--artifact", request["artifact"]]
    if request.get("preview_host"):
        command.extend(("--management-host", request["management_host"], "--preview-host", request["preview_host"]))
    if check:
        command.append("--check")
    data = json.dumps({"before": request["before"], "after": request["after"],
                       "topology": proposed.decode()}).encode()
    user_run(account, command, data=data, capture=True)


def review_control(state, request, raw):
    retained = json.loads(raw).get("control_management_url")
    if retained:
        require(retained == state["direct_activation"].get("control_url"),
                "Check the existing Control endpoint and its proxy configuration")
        request["control_url"] = retained
        return
    admin = urlsplit(state["native_binding_preview"]["management_url"])
    origin = "https://" + admin.netloc
    print("Control uses a separate administrator for all sites. Existing site logins are unchanged.")
    route = field_input(f"Control path on {origin} [/control]: ") or "/control"
    require(re.fullmatch(r"(?:/[a-zA-Z0-9_-]+)+", route),
            "Use a path such as /control or /network/control")
    control = origin + route
    ingress.binding_groups(state["native_binding_preview"], control_url=control)
    print("Network administration: " + control)
    if not confirm("Enable Control here and initialize its first administrator in this terminal?"):
        raise InstallCancelled("Control setup declined. Existing sites are unchanged")
    request.update(new_control=True, control_url=control)


def verify_domain(account, helper, domain, control_url, row):
    urls = domain_bindings(domain, row)
    management = observe_management(account, helper, urls["management_url"])
    public = observe_publication(account, helper, urls["public_url"])
    print("Website: " + urls["public_url"] + "  " + public["state"])
    print("Management: " + urls["management_url"] + "  " + management["state"])
    require(management["state"] == "guest-management-verified" and management["tls_verified"]
            and public["state"] == "public-route-observed" and public["tls_verified"],
            "Routing not confirmed. Check DNS, TLS and the two addresses, then repeat this command.")
    require(preview_verified(account, helper, urls), "Check the preview hostname, TLS and proxy. Repeat this command.")
    control = observe_management(account, helper, control_url, control=True)
    print("Control: " + control_url + "  " + control["state"])
    require(control["state"] == "guest-management-verified" and control["tls_verified"],
            "Check the Control URL, DNS and certificate. Repeat this command to verify again.")
    print("HTTPS routes verified. Open Control → Sites to manage the site. No content was published by setup.")


def add_domain(value):
    require(os.geteuid() == 0, "Use the installed achrix command as the server administrator")
    with state_lock() as path:
        state = read_state(path)
        require(source.first_use_complete(state) and "operator" in state and "purge" not in state and
                state.get("ingress") == "direct" and state.get("direct_configured"),
                "Use a completed Direct HTTPS installation. For external routing, prepare storage and use Control → Sites.")
        setup_domain(state, path, value)


def setup_domain(state, path, value):
    account, helper, _, status = source.observe_runtime(state)
    domain = domain_name(value, account, helper)
    pending = state.get("pending_domain")
    current = state["direct_activation"]
    if pending:
        require(pending["domain"] == domain, "Resume achrix --add-site " + pending["domain"] + " first")
    else:
        require(current["phase"] == "configured" and not current.get("previous"),
                "Finish the existing direct HTTPS setup first")
    require(source.settled_active(status) and status.get("artifact") and status["backend_port"] == state["port"],
            "Check the active application version, port and pending operations")
    previous = current.get("previous", current)
    digest, profile, hashes = source.retained_profile(state, previous)
    require(status["direct_profile_files"] == hashes, "Refresh the protected ingress profile before adding a domain")
    known = current.get("domains", {})
    if current["phase"] == "configured" and domain in known:
        verify_retained_certificates(state, known)
        if pending:
            require(known[domain]["site"] == pending["site"], "Retained domain identity changed")
            state.pop("pending_domain")
            atomic_json(path, state)
        print("Already registered. Checking the existing routes.")
        return verify_domain(account, helper, domain, current["control_url"], known[domain])
    request = pending or {"domain": domain, "site": str(uuid.uuid4()), "artifact": status["artifact"],
                          "before": state["topology_digest"]}
    if not pending:
        choose_domain_profile(request, account, helper)
    hosts = domain_hosts(domain, request)
    require(direct_hosts(state).isdisjoint(hosts), "A hostname belongs to the original installation")
    site = request["site"]
    require(request["artifact"] == status["artifact"], "Active build changed during domain setup")
    if current.get("previous"):
        require(current.get("domains", {}).get(domain, {}).get("site") == site and request.get("registered"),
                "Pending ingress differs from the reviewed site")
        if current["phase"] == "rollback-required":
            rollback_direct_activation(state, path)
            raise InstallError("Previous Nginx configuration restored. Repeat this command to resume.")
    else:
        _, checked = domain_nginx(previous, hosts)
    resolved = {name: domain_dns(state, name, website=domain) for name in hosts}
    topology = HOME / "config/topology.json"
    raw = user_read(account, topology)
    reviewing = not pending or pending.get("choose_control")
    if reviewing:
        request = dict(request)
        request.pop("after", None)
        request.pop("choose_control", None)
        require(hashlib.sha256(raw).hexdigest() == request["before"],
                "The protected topology changed. Check the existing installation.")
        review_control(state, request, raw)
    verify_retained_certificates(state, known)
    if not current.get("previous"):
        review_domain_listeners(state, previous, request, checked)
    proposed = domain_topology(state, request, raw)
    request["after"] = hashlib.sha256(proposed).hexdigest()
    private, publication = site_paths(state, site)
    if not pending:
        require(not os.path.lexists(publication.parent) and not user_exists(account, private),
                "An existing site directory cannot be adopted")
    if reviewing:
        register_domain(account, helper, request, proposed, check=True)
    pairs = domain_certificates(state, request, hosts)
    source.heading("Review HTTPS site" if not pending else "Resume HTTPS site")
    urls = domain_bindings(domain, request)
    if urls.get("preview_url"):
        print("Theme preview: " + urls["preview_url"])
    print("Website: " + urls["public_url"])
    print("Management: " + urls["management_url"])
    print("Control: " + request["control_url"])
    print("Shared database and Media pools, separate site directories. Existing accounts stay unchanged.")
    print("Control administrators and existing network connections retain their approved access to new sites.")
    for host in hosts:
        print(f"TLS for {host}: " + ("reuse " + source.safe_text(str(pairs[host][0])) if host in pairs else
              "request a certificate using Certbot. Its Nginx plugin may temporarily reload the service."))
    print("The application and Nginx may restart, briefly interrupting other sites. No content will be published.")
    if not confirm("Continue with this domain?", details={"site": site, "ingress": previous["include"],
                                                          "private": str(private), "publication": str(publication)}):
        raise InstallCancelled("Domain setup declined")
    for name in hosts:
        require(set(ingress.resolve_origin(name, 443)["addresses"]) == set(resolved[name]),
                "DNS changed. Review the domain again.")
    verify_retained_certificates(state, known)
    complete_domain_certificates(state, request, hosts, pairs)
    if not current.get("previous"):
        _, checked = domain_nginx(previous, hosts)
        verify_retained_certificates(state, known)
        review_domain_listeners(state, previous, request, checked)
    state["pending_domain"] = request
    atomic_json(path, state)
    if not request.get("registered"):
        prepare_direct_parent(state, account, site=site)
        user_run(account, [sys.executable, "-I", "-c", USER_SITE_ROOTS, private, publication, "direct"])
        try:
            register_domain(account, helper, request, proposed)
        except ControlConflict:
            if request.get("new_control") and user_read(account, topology) == raw and raw != proposed:
                request["choose_control"] = True
                atomic_json(path, state)
            raise
        require(user_read(account, topology) == proposed, "Site topology acknowledgement is missing. Retry this command.")
        request["registered"] = True
        state["topology_digest"] = request["after"]
        atomic_json(path, state)
    if request.get("new_control") and not request.get("admin_ready"):
        native(account, helper, "domain-admin", "--artifact", request["artifact"],
               "--control-url", request["control_url"])
        request["admin_ready"] = True
        atomic_json(path, state)
    _, _, _, observed = source.observe_runtime(state)
    require(source.settled_active(observed) and observed["artifact"] == request["artifact"]
            and observed["running_exact_artifact"] and observed["owned_loopback_listener"]
            and observed["direct_profile_files"] == hashes and observed["backend_port"] == state["port"]
            and source.retained_profile(state, previous)[2] == hashes and user_read(account, topology) == proposed,
            "Application or topology changed. Check the service before resuming this domain.")
    if not current.get("previous"):
        record = {key: request[key] for key in ("site", "certificates", "management_host", "preview_host")
                  if key in request}
        domains = {**known, domain: record}
        candidate = direct_activation_plan(state, profile, state["direct_certificates"], previous["addresses"],
                                           unit=previous["unit"], include_dir=Path(previous["include"]).parent,
                                           systemd_dir=Path(previous["dropin"]).parent.parent,
                                           previous=previous, domains=domains, control_url=request["control_url"])
        candidate.update(profile_sha256=digest, profile_files=hashes)
        state["direct_activation"] = candidate
        atomic_json(path, state)
    verify_retained_certificates(state, state["direct_activation"]["domains"])
    result = apply_direct_activation(state, path)
    require(result["complete_inventory_verified"], "Previous Nginx configuration restored. Retry this command.")
    state.pop("pending_domain")
    atomic_json(path, state)
    verify_domain(account, helper, domain, request["control_url"], state["direct_activation"]["domains"][domain])


def installation_summary(state, account, helper, observation, *, checks, public=None):
    native_verified = bool(checks) and all(value is True for value in checks.values())
    guest = observation["state"] == "guest-management-verified"
    tls = observation["tls_verified"]
    complete = native_verified and guest and (not state["management_url"].startswith("https:") or tls)
    if state["ingress"] == "direct":
        complete = complete and tls and public and public["state"] == "public-route-observed" and public["tls_verified"]
    print()
    print(source.style("[OK] Installation complete", "ok") if complete else
          source.style("[ACTION] Installation partially verified", "warning"))
    print("Release: " + source.brief(state["selection"]["tag"]))
    if state["ingress"] == "local":
        print("Local evaluation only. Public website serving is not configured.")
    else:
        print("Website: " + source.safe_text(state["public_url"]))
        print("Before the first publication the website may return 404. Sign in and publish your first post or page.")
    print(source.style("Management: " + source.safe_text(state["management_url"]), "heading"))
    if not checks:
        print(source.style("[ACTION] Native readiness unavailable. Inspect status and diagnostics.", "warning"))
    elif native_verified:
        print(source.style(f"[OK] All {len(checks)} native readiness checks passed.", "ok"))
    else:
        for label, observed in checks.items():
            result = source.style("[OK] Verified", "ok") if observed is True else source.style("[ACTION] Not confirmed", "warning")
            print(f"{label}: {result}")
    source.show_endpoint("Management", observation)
    if public:
        source.show_endpoint("Public route", public)
    print(source.style("[ACTION] Authenticated login: not verified", "warning"))
    print(source.style("[ACTION] Published content and Media: not verified", "warning"))
    if guest and native_verified:
        print("Sign in with your administrator account. Your password is never included in this summary.")
    if "operator" in state:
        print("Manage this installation as root: achrix")
    else:
        print("Reopen the original launcher for management and offline command details.")


def retain_ingress_profile(state, state_path, archive, selection):
    """Record admitted files for uninstall independently of activation approval."""
    profile = source.admit_ingress_profile(archive, selection, STATE)
    hashes = source.protected_component_hashes(profile, source.DIRECT_INGRESS_FILES)
    if state.setdefault("ingress_profiles", {}).get(selection.sha256) != hashes:
        require(selection.sha256 not in state["ingress_profiles"], "Changed ingress profile")
        state["ingress_profiles"][selection.sha256] = hashes
        atomic_json(state_path, state)
    return profile, hashes


def finish_direct_ingress(state, state_path, account, helper, archive, selection):
    profile, hashes = retain_ingress_profile(state, state_path, archive, selection)
    check_theme_hosts(state)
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
        source.heading("Review direct HTTPS activation")
        review_http_redirects(state)
        print(f"Nginx: {record['prior_active']}, {record['prior_enabled']}. Install the owned include and start override.")
        print("Listen addresses: " + ", ".join(addresses))
        for host in certificates:
            print("TLS certificate for " + source.safe_text(host))
        print("A native service restart may briefly interrupt all its virtual hosts; the prior reviewed configuration will be restored on failure.")
        print("The native service will be enabled for boot if needed.")
        if not confirm("Activate the reviewed direct HTTPS profile?", details=ingress_details(record, certificates)):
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
    preview_ok = preview_verified(account, helper, state)
    state["direct_ingress_verified"] = (preview_ok and observation["state"] == "guest-management-verified" and observation["tls_verified"]
                                        and public["state"] == "public-route-observed" and public["tls_verified"])
    atomic_json(state_path, state)
    # Ingress work can span a separate invocation. A retained flag is not a
    # current observation of the service, database, site or administrator.
    try:
        checks = observe_native_preparation(state, selection, account, helper)
    except IncompleteSetup as exc:
        checks = exc.checks
    except (OSError, ValueError, KeyError, TypeError) as exc:
        checks = {}
        print(source.style("[ACTION] Native recheck: " + source.diagnostic(exc), "warning"))
    if state.get("preview_url") and checks:
        checks["Preview HTTPS route"] = preview_ok
    installation_summary(state, account, helper, observation, checks=checks, public=public)
    if not state["direct_ingress_verified"]:
        print("Native ingress is retained. Check DNS, public routing and certificate trust, then repeat the exact installation.")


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
        source.show_endpoint("Management", observation)
        source.show_endpoint("Public route", public)
        preview_verified(account, helper, state)
        print("Administrator sign-in and published content require separate verification.")
    except (OSError, ValueError, KeyError, TypeError):
        print("Protected native ingress was activated; current application reachability was not verified.")


def refresh_direct_ingress(receipt=None, *, timeout=source.DEFAULT_NETWORK_TIMEOUT):
    """Explicit host-operator refresh; ordinary runtime updates remain independent."""
    require(os.geteuid() == 0, "Direct ingress refresh needs an authorized root operator")
    with ExitStack() as locks:
        state_path = locks.enter_context(state_lock())
        state = read_state(state_path)
        require(not state or "purge" not in state, "Full uninstall pending; resume uninstall first")
        require(source.first_use_complete(state) and state.get("ingress") == "direct",
                "No completed installer-owned direct ingress")
        require(not state.get("pending_domain"), "Resume the pending domain setup first")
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
        profile, candidate_files = retain_ingress_profile(state, state_path, archive, selection)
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
        source.heading("Review protected direct ingress refresh")
        review_http_redirects(state)
        print("Active release: " + source.brief(selection.tag))
        print("Management: " + source.safe_text(state["native_binding_preview"]["management_url"]))
        print("Changed adapter components: " + ", ".join(
            name for name in sorted(candidate_files) if candidate_files[name] != files[name]))
        print(f"Nginx: {reviewed['prior_active']}. Refresh the owned include and start override.")
        print("Only these reviewed installer-owned files change. The native service will restart or start; sibling virtual hosts may be briefly affected.")
        print("On failure the exact previous files and native service state will be restored. No application update or database change is requested.")
        if not confirm("Apply the reviewed protected ingress refresh?", details={
                **ingress_details(reviewed, certificates), "active_release": selection.record(), "previous_adapter": digest}):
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
        state["ingress_profiles"][digest] = files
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
    source.verify_build(status["build"], selection)
    site = diagnostics["selected_site"]
    require(diagnostics["installation"] == state["installation"] and
            diagnostics["build"] == status["build"] and isinstance(site, dict) and
            site.get("id") == state["site"],
            "Native diagnostics differ from the reviewed installation, build or site; inspect native status")
    checks = {"Control database": diagnostics["control_ready"], "Site database": site["site_ready"],
              "Private root ownership": site["private_root_owned"], "Site registration": site["registered"],
              "Site enabled": site["enabled"], "Administrator account": site["administrator_observed"],
              "Service running exact artifact": status["running_exact_artifact"],
              "Owned loopback listener": status["owned_loopback_listener"], "Start at boot": status["enabled"] == "enabled"}
    if state.get("preview_url"):
        checks["Theme profile"] = any(row.get("id") == state["site"] and
                                      row.get("management_address") == state["management_url"] and
                                      row.get("preview_address", "").rstrip("/") == state["preview_url"]
                                      for row in diagnostics["sites"])
    if any(value is not True for value in checks.values()):
        raise IncompleteSetup(checks)
    return checks


def observe_native_preparation(state, selection, account, helper):
    status = json.loads(native(account, helper, "status", capture=True))
    diagnostics = json.loads(native(account, helper, "diagnostics", "--site", state["site"],
                                    "--summary-json", capture=True))
    return verify_native_preparation(state, selection, status, diagnostics)


@contextmanager
def purge_fd(parent, name, flags=os.O_PATH):
    fd = os.open(name, flags | os.O_NOFOLLOW, dir_fd=parent)
    try:
        yield fd
    finally:
        os.close(fd)


def reviewed_first_apply(inventory):
    for name in ("transition.json", "last-transition.json"):
        proof = inventory.get(str(HOME / "runtime" / name), [])
        if len(proof) == 3:
            return proof[2]
    return ""


def runtime_inventory(state, uid, *, remove=False, reviewed=None):
    """Walk only fixed first-use namespaces, without following a runtime link."""
    selection = source.selection_record(state["selection"])
    unit = "achrix-" + state["installation"] + ".service"
    tools = "tools-" + selection.sha256
    storage = HOME / "runtime/storage"
    allowed = {
        HOME: {"downloads", ".bashrc", ".bash_logout", ".profile", ".config"},
        HOME / ".config": {"systemd"},
        HOME / ".config/systemd": {"user"},
        HOME / ".config/systemd/user": {unit, "default.target.wants"},
        HOME / ".config/systemd/user/default.target.wants": {unit},
        HOME / "downloads": {selection.name, selection.name + ".release.json", tools},
        HOME / "downloads" / tools: {Path(p).name for p in source.BOOTSTRAP_TOOLS | {"scripts/installer-ingress.py"}},
        HOME / "config": {"topology.json", "runtime.env", ".achrix-lifecycle.lock",
                          ".achrix-site-" + state["site"] + ".lock"},
        HOME / "runtime": {".host.lock", "host.json", "storage", "current", unit, "releases",
                           ".removing-releases", "transition.json", "last-transition.json", "web-operations.json", "staging.json"},
        # Laravel may create its local disk roots. AChrix stores site data
        # separately and owns no files on these default disks.
        storage: {"app"},
        storage / "app": {"private", "public"},
        storage / "app/private": set(),
        storage / "app/public": set(),
    }
    # Reserve only destinations of user_file for this release or a
    # protected, still-pending configuration publication.
    stages = {}
    for directory in (HOME / "downloads", HOME / "downloads" / tools):
        for name in allowed[directory] - {tools}:
            stages[runtime_stage(directory / name)] = directory / name
    for name, key in (("topology.json", "topology"), ("runtime.env", "environment")):
        if "pending_" + key in state:
            target = HOME / "config" / name
            stages[runtime_stage(target)] = target
    for stage in stages:
        allowed[stage.parent].add(stage.name)
    media = HOME / "media"
    markers = {media: ".achrix-media-pool"}
    allowed[media] = {markers[media], "sites"}
    allowed[media / "sites"] = set()
    roots = [HOME]
    owners, publications, assets, objects, contents, private_dirs = {}, set(), set(), set(), set(), set()
    if "topology_digest" in state:
        allowed[HOME].update(("config", "media", "runtime"))
        if state["ingress"] == "direct":
            roots.append(direct_publication_root(state).parent.parent)
            allowed[roots[-1]] = set()
    sites = [state["site"], *(row["site"] for row in state.get("direct_activation", {}).get("domains", {}).values())]
    for site in sites:
        private, publication = site_paths(state, site)
        site_media = media / "sites" / site
        content = site_media / "media"
        owners.update({private: site, publication: site, site_media: site})
        markers.update({private: ".achrix-site-owner", publication: ".achrix-publication-owner",
                        site_media: ".achrix-media-owner"})
        allowed[HOME / "config"].add(".achrix-site-" + site + ".lock")
        if "topology_digest" in state:
            allowed[HOME].add(private.name)
            if state["ingress"] == "direct":
                allowed[roots[-1]].add(publication.parent.name)
                allowed[publication.parent] = {"publication"}
            else:
                allowed[HOME].add(publication.name)
        allowed[media / "sites"].add(site)
        allowed[private] = {markers[private], "themes"}
        allowed[private / "themes"] = {"assets"}
        allowed[publication] = {markers[publication], ".achrix-publication.lock", "current", "objects-v3"}
        allowed[site_media] = {markers[site_media], ".achrix-media.lock", "media"}
        allowed[content] = {"originals", "representations", "staging", ".optimization-pending"}
        allowed[content / "staging"] = set()
        private_dirs.update((private, site_media))
        publications.add(publication)
        assets.add(private / "themes/assets")
        objects.add(publication / "objects-v3")
        contents.add(content)
    data_dirs = assets | objects | {p / name for p in contents for name in ("originals", "representations")}
    slots = {HOME / "runtime" / name for name in ("releases", ".removing-releases")}
    inventory = {}
    transitions = []
    scratch = {}
    private_roots = set()

    def visit(parent, name, path, mount):
        with purge_fd(parent, name) as pin:
            meta = os.fstat(pin)
            directory = stat.S_ISDIR(meta.st_mode)
            require(source.mount_id(pin) == mount, f"Unexpected mount at {path!r}")
            staging = path in roots[1:] or path.parent in roots[1:]
            require(meta.st_uid == uid or (staging and meta.st_uid == 0),
                    f"Unexpected owner at {path!r}")
            if scratch.get(path) == "write":
                require(stat.S_ISREG(meta.st_mode) and stat.S_IMODE(meta.st_mode) == 0o600 and meta.st_nlink == 1,
                        "Unsafe pending native write")
            if scratch.get(path) == "link":
                require(stat.S_ISLNK(meta.st_mode) and os.readlink(name, dir_fd=parent) ==
                        f"releases/{selection.sha256}/tree", "Unexpected pending artifact switch")
            if path in stages:
                target = stages[path]
                require(stat.S_ISREG(meta.st_mode) and stat.S_IMODE(meta.st_mode) == 0o600
                        and (meta.st_nlink == 1 or (meta.st_nlink == 2 and os.path.samestat(
                            meta, os.stat(target.name, dir_fd=parent, follow_symlinks=False)))),
                        "Unsafe runtime staging file")
                if target.parent == HOME / "config":
                    key = "topology" if target.name == "topology.json" else "environment"
                    raw = base64.b64decode(state["pending_" + key], validate=True)
                    with open(f"/proc/self/fd/{pin}", "rb") as stream:
                        require(hashlib.sha256(raw).hexdigest() == state.get(key + "_digest")
                                and raw.startswith(stream.read(len(raw) + 1)), "Runtime staging file differs")
            if directory:
                # A systemd user manager may use umask 0002. Directories
                # created below the site's 0700 boundary remain private.
                if path in private_dirs and stat.S_IMODE(meta.st_mode) == 0o700:
                    private_roots.add(path)
                if meta.st_mode & 0o022:
                    owner = state.get("runtime_identity", [])
                    require(not meta.st_mode & 0o002 and owner[:2] == [uid, meta.st_gid]
                            and any(root in path.parents for root in private_roots),
                            f"Shared writable directory at {path!r}")
            if name == markers.get(path.parent):
                require(stat.S_ISREG(meta.st_mode), f"Invalid native marker at {path!r}")
            if path in roots[1:]:
                require(meta.st_uid == 0, "Direct publication container ownership changed")
            if path in roots or path in allowed or path in slots or path in data_dirs:
                require(directory, f"Unsafe managed directory {path!r}")
            elif path.parent in allowed:
                require(not directory, f"Unexpected directory at {path!r}")
            if path.parent in allowed:
                require(name in allowed[path.parent], f"Unrecognized entry {path!r}; preserve it separately first")
            if path.parent in contents and name == ".optimization-pending":
                require(stat.S_ISREG(meta.st_mode) and meta.st_size == 0,
                        f"Invalid Media optimization marker at {path!r}")
            if path.parent in assets:
                require(stat.S_ISREG(meta.st_mode) and re.fullmatch(source.DIGEST, name),
                        f"Unknown Theme asset at {path!r}")
            if object_root := next((p for p in path.parents if p in objects), None):
                parts = path.relative_to(object_root).parts
                require(str(uuid.UUID(parts[0])) == parts[0] and (
                        (len(parts) == 1 and directory) or
                        (len(parts) == 2 and (
                            (stat.S_ISLNK(meta.st_mode) and re.fullmatch(r"[0-9a-f]{2}", name)) or
                            (stat.S_ISREG(meta.st_mode) and re.fullmatch(
                                source.DIGEST + r"\.(record|html|xml|txt|css|js|png|jpeg|svg|webp|avif|woff2?|json)(\.gz)?", name))))),
                        f"Unknown publication object at {path!r}")
            if (content := next((p for p in path.parents if p in contents), None)) and path.parent != content:
                parts = path.relative_to(content).parts
                depth = 3 if parts[0] == "originals" else 4
                require(str(uuid.UUID(parts[1])) == parts[1] and
                        (depth == 3 or len(parts) == 2 or parts[2] == "clean-image-v1") and
                        ((len(parts) < depth and directory) or
                         (len(parts) == depth and stat.S_ISREG(meta.st_mode)
                          and re.fullmatch(source.DIGEST + r"\.(png|jpeg|webp|avif|svg)", name))),
                        f"Unknown Media object at {path!r}")
            if path.parent in publications and name == "current":
                require(stat.S_ISLNK(meta.st_mode), "Unknown publication pointer")
            if path.parent in slots:
                require(directory and (re.fullmatch(source.DIGEST, name) or
                        (path.parent.name == "releases" and re.fullmatch(r"\.achrix-stage-[a-f0-9]{32}", name))),
                        "Unknown native release slot")
            if path in roots or path.parent in allowed or path.parent in slots:
                key = str(path)
                inventory[key] = [meta.st_dev, meta.st_ino]
                if reviewed is not None:
                    native_change = (state.get("purge", {}).get("phase") == "native" and
                                     (scratch.get(path) == "write"
                                      or path.parent == HOME / "runtime" and name in
                                      (".removing-releases", "transition.json", "last-transition.json")
                                      or path.parent.name == ".removing-releases" and
                                      reviewed.get(str(HOME / "runtime/releases" / name)) == inventory[key]))
                    require(native_change or reviewed.get(key, [])[:2] == inventory[key],
                            f"Reviewed object changed at {path!r}")
            if directory:
                with purge_fd(pin, ".", os.O_RDONLY | os.O_DIRECTORY) as fd:
                    children = os.listdir(fd)
                    if path == HOME / "runtime" and ".host.lock" in children:
                        lock = os.stat(".host.lock", dir_fd=fd, follow_symlinks=False)
                        require(stat.S_ISREG(lock.st_mode) and lock.st_uid == uid and lock.st_nlink == 1,
                                "Unexpected native lock identity")
                        write, link = source.native_scratch_names(lock)
                        scratch.update({path / write: "write", path / link: "link"})
                        allowed[path].update((write, link))
                        children.remove(".host.lock")
                        children.append(".host.lock")
                    if staging and path.parent in roots[1:] and meta.st_uid == 0:
                        require(not children, "Unadmitted direct publication tree")
                    # Keep each native ownership marker until its last child
                    # is gone, including after a partially completed walk.
                    marker = markers.get(path)
                    if marker and children:
                        require(marker in children, f"Unmarked nonempty root at {path!r}")
                        children.remove(marker)
                        children.append(marker)
                    for child in children:
                        visit(fd, child, path / child, mount)
                    if remove:
                        os.fsync(fd)
            elif stat.S_ISLNK(meta.st_mode):
                require((any(p in publications for p in path.parents) and name != markers.get(path.parent))
                        or path == HOME / "runtime/current" or scratch.get(path) == "link" or
                        (path.name == unit and path.is_relative_to(HOME / ".config")) or
                        (path.name == "storage" and path.parent.name == "tree" and path.parents[2] in slots),
                        f"Unexpected symbolic link at {path!r}")
            else:
                require(stat.S_ISREG(meta.st_mode), f"Unexpected special file at {path!r}")
                if name == markers.get(path.parent):
                    with open(f"/proc/self/fd/{pin}", "rb") as stream:
                        if path.parent == media:
                            owner = json.load(stream)
                            require(owner["installation"] == state["installation"]
                                    and owner["pool"] == state.get("media_pool_id") and owner["placement"] == "shared",
                                    "Media pool ownership differs")
                        else:
                            require(stream.read() == (owners[path.parent] + "\n").encode(), "Site root ownership differs")
                if path == HOME / "downloads" / selection.name:
                    with open(f"/proc/self/fd/{pin}", "rb") as stream:
                        require(meta.st_size == selection.size and
                                hashlib.file_digest(stream, "sha256").hexdigest() == selection.sha256,
                                "Runtime archive differs from the retained selection")
                if path.parent == HOME / "downloads" / tools:
                    with open(f"/proc/self/fd/{pin}", "rb") as stream:
                        inventory[str(path)].append(hashlib.file_digest(stream, "sha256").hexdigest())
                    require(reviewed is None or reviewed.get(str(path)) == inventory[str(path)],
                            "Retained runtime tools changed")
                if not any(path.is_relative_to(root) for root in slots) and path != HOME / "downloads" / selection.name:
                    require(not name.lower().endswith((".zip", ".dump", ".sql", ".sql.gz", ".bak", ".tar.gz")),
                            f"Possible independent backup at {path!r}; retain it separately first")
                if not any(path.is_relative_to(root) for root in slots | set(markers)):
                    # Capture outputs may be named without a ZIP extension.
                    with open(f"/proc/self/fd/{pin}", "rb") as stream:
                        require(stream.read(4) != b"PK\x03\x04", f"Retain the archive at {path!r} separately first")
                if path.parent == HOME / "runtime" and name in ("host.json", "transition.json", "last-transition.json"):
                    with open(f"/proc/self/fd/{pin}", "rb") as stream:
                        data = stream.read()
                        record = json.loads(data)
                    if name == "host.json":
                        require(record.get("installation") == state["installation"]
                                and record.get("topology") == str(HOME / "config/topology.json")
                                and record.get("environment") == str(HOME / "config/runtime.env"),
                                "Native configuration differs from the protected installation")
                    else:
                        transitions.append(record.get("kind"))
                    if ((name == "transition.json" and record.get("kind") != "remove")
                            or (name == "last-transition.json" and record.get("phase") == "activation_pending")):
                        require(not remove and not state.get("native_prepared") and "pending_backend_port" not in state
                                and record.get("kind") == "apply" and record.get("selected_release") == state["selection"]
                                and record.get("candidate") == selection.sha256,
                                "Reconcile pending native work before uninstall")
                        # Bind the locked native review to these exact first-use bytes.
                        inventory[str(path)].append(hashlib.sha256(data).hexdigest())
                digest = {"topology.json": "topology_digest", "runtime.env": "environment_digest"}.get(name)
                if digest and path.parent == HOME / "config":
                    with open(f"/proc/self/fd/{pin}", "rb") as stream:
                        require(hashlib.file_digest(stream, "sha256").hexdigest() == state.get(digest),
                                "Retained configuration changed; reconcile ownership first")
            if remove:
                require(os.path.samestat(meta, os.stat(name, dir_fd=parent, follow_symlinks=False)),
                        "Managed object changed during removal")
                if path.parent in contents and name == ".optimization-pending":
                    require(os.fstat(pin).st_size == 0, "Media optimization marker changed during removal")
                (os.rmdir if directory else os.unlink)(name, dir_fd=parent)

    source.protected_root_directory(HOME.parent)
    with purge_fd(None, HOME.parent, os.O_RDONLY | os.O_DIRECTORY) as parent:
        for root in roots:
            if os.path.lexists(root):
                visit(parent, root.name, root, source.mount_id(parent))
        if remove:
            os.fsync(parent)
    recovery = reviewed_first_apply(inventory)
    if recovery:
        require(transitions == ["apply"] and (reviewed is None or recovery == reviewed_first_apply(reviewed))
                and all(str(HOME / "config" / filename) in inventory for filename in ("topology.json", "runtime.env")),
                "First-use transition changed or conflicts with other work")
    elif reviewed and reviewed_first_apply(reviewed):
        require(transitions == ["remove"], "Reviewed first-use transition changed before removal")
    return inventory


def purge_account(state, *, home=True):
    try:
        account = pwd.getpwnam(USER)
    except KeyError:
        require(not os.path.lexists(HOME), "Runtime home has no verified account")
        return None
    require(account.pw_name == USER and account.pw_uid > 0 and account.pw_dir == str(HOME)
            and account.pw_gecos == "AChrix installation " + state["installation"]
            and account.pw_shell == "/usr/sbin/nologin"
            and [p.pw_name for p in pwd.getpwall() if p.pw_uid == account.pw_uid] == [USER],
            "Unverified or shared runtime identity")
    if "runtime_identity" in state:
        identity = state["runtime_identity"]
        require(identity[:2] == [account.pw_uid, account.pw_gid], "Retained account changed")
        if os.path.lexists(HOME):
            meta = HOME.lstat()
            require(identity[2:] == [meta.st_dev, meta.st_ino], "Retained home changed")
    if home:
        source.validate_runtime_account(state, account)
    return account


def purge_databases(state, path=None):
    if "database_intent" in state:
        require(state["database"] == "local" and "local_inventory" in state,
                "Missing local PostgreSQL creation proof")
    if state["database"] == "remote":
        require("local_inventory" not in state, "Conflicting database ownership")
        return {}
    if "local_inventory" not in state:
        require("environment_digest" not in state and not state.get("native_prepared"),
                "No protected proof of local provisioning; reconcile PostgreSQL ownership first")
        return {}
    require("cluster" in state, "Missing local cluster identity")
    cluster = cluster_for(state, {"clusters": prerequisites.local_clusters()[1]})
    current = local_inventory(state, cluster)
    prior = state["local_inventory"]
    require(current["system"] == prior["system"], "PostgreSQL system identifier changed")
    if path is None:
        require(prior["objects"].items() <= current["objects"].items(),
                "Provisioned PostgreSQL objects changed")
        return dict(current["objects"])
    plan = state["purge"]
    remaining = plan["databases"]
    # Only the single in-flight DROP may already be absent after a lost
    # acknowledgement. Refuse unexplained disappearances of later targets.
    pending = plan.get("dropping")
    if pending and pending not in current["objects"]:
        del remaining[pending]
    require(current["objects"] == remaining, "Reviewed PostgreSQL identity changed")
    for target in sorted(remaining):
        plan["dropping"] = target
        atomic_json(path, state)
        local_inventory(state, cluster, (target, current))
        del current["objects"][target]
        require(local_inventory(state, cluster) == current, f"Could not verify removal of {target}")
        del remaining[target]
    plan.pop("dropping", None)
    return {}


def purge_ingress(state, path=None):
    record = state.get("direct_activation")
    if record is None:
        return []
    identity = state["installation"]
    require(state["ingress"] == "direct" and record["unit"] == "nginx.service"
            and record["include"] == f"/etc/nginx/conf.d/achrix-{identity}.conf"
            and record["dropin"] == f"/etc/systemd/system/nginx.service.d/90-achrix-{identity}.conf"
            and record["publication"] == str(direct_publication_root(state)),
            "Unexpected direct ingress identity")
    require(record["phase"] in ("reviewed", "configured", "start-requested", "rollback-required", "rolled-back"),
            "Unknown ingress recovery phase")
    previous = record.get("previous")
    prior = previous["wrapped_argv"] if previous else record["original_argv"]
    require(ingress.unit_start_observation(record["unit"])["argv"] in (prior, record["wrapped_argv"]),
            "Native ingress service start changed")
    verify_activation_files(record)
    if path is not None:
        # A refresh or a previous failed rollback may predate sibling vhosts.
        # Preserve the state observed now on every level of the rollback.
        if record["phase"] != "rolled-back":
            active = ingress.native_service_state(record["unit"])["active"]
            require(active in ("active", "inactive"), "Wait for Nginx to settle before uninstall")
            record["prior_active"] = active
            record["rollback_restart_required"] = active == "active"
            rollback_direct_activation(state, path)
            if previous is not None:
                return purge_ingress(state, path)
        require(all(not os.path.lexists(p) for p, _, _ in activation_files(record))
                and ingress.unit_start_observation(record["unit"])["argv"] == record["original_argv"],
                "Ingress rollback is incomplete")
    return [record["include"], record["dropin"]]


def purge_files(state):
    paths = list(map(Path, operator_files(state)))
    profiles = dict(state.get("ingress_profiles", {}))
    record = state.get("direct_activation")
    while record:
        digest, directory, hashes = source.retained_profile(state, record)
        profiles[digest] = hashes
        if "refresh_selection" in record:
            tools = source.refresh_tools_path(source.selection_record(record["refresh_selection"]))
            require(source.protected_component_hashes(tools, source.INSTALLER_TOOLS) == record["refresh_tools"],
                    "Changed ingress recovery tools")
            paths.extend(tools.iterdir())
        record = record.get("previous")
    for digest, expected in profiles.items():
        require(re.fullmatch(source.DIGEST, digest), "Invalid ingress profile identity")
        directory = STATE / "ingress-profiles" / digest
        require(source.protected_component_hashes(directory, source.DIRECT_INGRESS_FILES) == expected,
                "Changed protected ingress profile")
        paths.extend(directory.iterdir())
    return {str(p): source.purge_file_identity(p) for p in paths}



# Use the existing lifecycle lock, transition reconciliation, exact release
# validation and owned-unit checks. All native imports run after dropping root.
USER_REMOVE = """import importlib.util, json, pathlib, sys
helper, root, installation, recovery, slots, action = sys.argv[1:]
spec = importlib.util.spec_from_file_location('lifecycle', helper)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
host = module.Installation(pathlib.Path(root))
with host.locked():
    host.load()
    host.maintenance_idle()
    recovery = recovery or None
    plan = host.removal_plan(json.loads(slots), first_apply=recovery)
    if plan['installation'] != installation:
        raise SystemExit('Native removal differs from reviewed installation')
    if action == 'remove':
        host.remove(True, plan['review_digest'], first_apply=recovery)
"""


def purge_native(state, account, inventory, *, preview=False, current=None):
    root = HOME / "runtime"
    if str(root / "host.json") not in inventory:
        require(not state.get("native_prepared") and all(Path(p).name == ".host.lock" or Path(p).name.startswith(".achrix-write-")
                for p in inventory if Path(p).parent == root), "Missing native host identity")
        return
    if not all(str(root / d) in inventory for d in ("storage", "releases")):
        require(not state.get("native_prepared") and all(Path(p).name in
                ("host.json", ".host.lock", "storage", "releases") for p in inventory if Path(p).parent == root)
                and not any(Path(p).parent == root / "releases" for p in inventory),
                "Incomplete native configuration with unexpected artifacts")
        return
    helper = HOME / "downloads" / ("tools-" + state["selection"]["sha256"]) / "host-lifecycle.py"
    slots = {}
    # On retry the checked inventory may omit already deleted slots.
    for path, identity in (inventory if current is None else current).items():
        slot = Path(path)
        if slot.parent in (root / "releases", root / ".removing-releases"):
            require(slot.name not in slots, "Duplicate native release slot")
            slots[slot.name] = identity
    recovery = reviewed_first_apply(inventory if current is None else current)
    user_run(account, [sys.executable, "-IB", "-c", USER_REMOVE, helper, root,
                       state["installation"], recovery, json.dumps(slots), "preview" if preview else "remove"], confidential=True)
    if preview:
        return
    observed = runtime_inventory(state, account.pw_uid, reviewed=inventory)
    require(not any(Path(p).parent == root / "releases" or Path(p) == root / "current" or Path(p).name in
                    ("staging.json", "transition.json", ".removing-releases", f"achrix-{state['installation']}.service")
                    for p in observed), "Native service or artifact removal was not verified")
    return observed


def stop_runtime(uid):
    linger = Path("/var/lib/systemd/linger") / USER
    if os.path.lexists(linger):
        execute(["loginctl", "disable-linger", USER])
    require(not os.path.lexists(linger), "Runtime linger removal was not verified")
    manager = f"user@{uid}.service"
    execute(["systemctl", "stop", manager])
    require(execute(["systemctl", "show", manager, "-p", "ActiveState", "--value"],
                    capture=True).strip() == b"inactive", "Runtime user manager still active")
    for task in Path("/proc").glob("[0-9]*/status"):
        try:
            line = next(line for line in task.read_text(errors="replace").splitlines() if line.startswith("Uid:"))
        except (FileNotFoundError, ProcessLookupError):
            continue
        require(str(uid) not in line.split()[1:], "Runtime processes remain; stop owned work before retry")


def purge_review(state):
    account = purge_account(state)
    uid = account.pw_uid if account else None
    require(account or not (state.get("native_prepared") or "topology_digest" in state or "runtime_identity" in state),
            "Prepared installation has no verified runtime identity")
    runtime = runtime_inventory(state, uid) if account else {}
    files = purge_files(state)
    if str(HOME / "runtime/host.json") in runtime:
        tools = HOME / "downloads" / ("tools-" + state["selection"]["sha256"])
        for name in source.BOOTSTRAP_TOOLS:
            filename = Path(name).name
            identity = runtime.get(str(tools / filename))
            require(identity and any(Path(p).name == filename and proof[-1] == identity[-1]
                                     for p, proof in files.items()),
                    f"Recover the exact admitted runtime tool {filename} before uninstall")
    if state.get("native_prepared"):
        require(all(str(p) in runtime for p in (HOME / "runtime/host.json", HOME / "config/topology.json",
                                              HOME / "config/runtime.env")),
                "Prepared native configuration is missing; reconcile the installation first")
    if account:
        purge_native(state, account, runtime, preview=True)
    return {"uid": uid, "runtime": runtime,
            "ingress": purge_ingress(state), "databases": purge_databases(state),
            "files": files, "phase": "native"}


def purge_installation():
    require(os.geteuid() == 0, "Full uninstall requires an authorized root operator")
    require(sys.stdin.isatty() and sys.stdout.isatty(), "Full uninstall requires an interactive terminal")
    source.protected_root_directory(STATE)
    with state_lock() as path:
        state = read_state(path)
        require(state and all(str(uuid.UUID(state[k])) == state[k] for k in ("installation", "site"))
                and state["database"] in ("remote", "local") and state["ingress"] in ("local", "external", "direct"),
                "No verified first-use installation")
        source.check_legacy_stages(path.parent)
        require(not state.get("pending_domain"), "Resume the pending domain setup before reviewing removal")
        plan = state.get("purge") or purge_review(state)
        phases = ("native", "ingress", "databases", "runtime", "account", "recovery")
        require(plan["phase"] in phases, "Unknown uninstall checkpoint")
        uid = plan["uid"]
        source.heading("Review full uninstall")
        print("Management: " + source.safe_text(state.get("management_url", "not configured")))
        print("First-use release: " + source.brief(state["selection"]["tag"]))
        print("Permanent removal from phase", plan["phase"], "including configuration, keys, Media and publication data")
        if uid is not None:
            print(f"Remove dedicated account {USER}, linger, user manager and application service.")
        if plan["ingress"]:
            print("Restore Nginx start and remove owned configuration. Restarting active Nginx briefly affects all vhosts.")
        if plan["databases"]:
            cluster = state["cluster"]
            print(f"Local PostgreSQL {source.brief(cluster['version'])} / {source.brief(cluster['name'])} / port {cluster['port']}")
            databases = sum(target.startswith("DATABASE ") for target in plan["databases"])
            roles = len(plan["databases"]) - databases
            print(f"Permanently delete {databases} owned databases and {roles} database roles. Use :details for names.")
        paths = [*plan["runtime"], *plan["ingress"], *plan["files"], str(path)]
        print(f"Remove {len(paths)} reviewed entries including owned runtime data under {HOME} and recovery files under {STATE}.")
        if str(source.OPERATOR) in plan["files"]:
            print("Remove the achrix management command.")
        print("Shared providers, external databases, DNS, certificates and independent backups remain.")
        print("Recovery files and installer state are removed last.")
        details = {"installation": state["installation"], "site": state["site"],
                   "remove": paths, "databases": plan["databases"],
                   "database_system": state.get("local_inventory", {}).get("system"),
                   "cluster": state.get("cluster"), "runtime_uid": uid}
        try:
            approved = source.uninstall_confirm(details)
        except (EOFError, KeyboardInterrupt):
            raise InstallCancelled("Full uninstall cancelled") from None
        if not approved:
            raise InstallCancelled("Full uninstall cancelled")

        def checkpoint(phase):
            plan["phase"] = phase
            state["purge"] = plan
            atomic_json(path, state)

        require(read_state(path) == state, "Protected installation changed during review")
        if "purge" not in state:
            require(purge_review(state) == plan, "Removal inventory changed; review again")
            checkpoint("native")
        if plan["phase"] != "recovery":
            for file, identity in plan["files"].items():
                require(source.purge_file_identity(Path(file)) == identity, "Protected recovery inventory changed")
        if uid is not None and plan["phase"] not in ("account", "recovery"):
            account = purge_account(state, home=plan["phase"] != "runtime")
            require(account and account.pw_uid == uid, "Runtime account changed")
            current_runtime = runtime_inventory(state, uid, reviewed=plan["runtime"])
        if plan["phase"] == "native":
            if uid is not None:
                observed = purge_native(state, account, plan["runtime"], current=current_runtime)
                if observed is not None:
                    plan["runtime"] = observed
            checkpoint("ingress")
        if plan["phase"] == "ingress":
            purge_ingress(state, path)
            checkpoint("databases")
        if plan["phase"] in ("databases", "runtime"):
            if uid is not None:
                stop_runtime(uid)
                runtime_inventory(state, uid, reviewed=plan["runtime"])
            if plan["phase"] == "databases":
                purge_databases(state, path)
                checkpoint("runtime")
            if uid is not None:
                runtime_inventory(state, uid, remove=True, reviewed=plan["runtime"])
                require(not runtime_inventory(state, uid), "Runtime removal was not verified")
            checkpoint("account")
        if plan["phase"] == "account":
            if uid is not None:
                require(not runtime_inventory(state, uid), "Unexpected runtime material before deleting account")
                account = purge_account(state, home=False)
                if account:
                    require(account.pw_uid == uid and not os.path.lexists(HOME), "Runtime ownership changed")
                    execute(["userdel", USER])
                require(purge_account(state, home=False) is None, "Runtime account removal was not verified")
            checkpoint("recovery")
        try:
            source.finish_uninstall(plan["files"])
        except ValueError as exc:
            raise InstallError(str(exc)) from None


def install(receipt, *, timeout=source.DEFAULT_NETWORK_TIMEOUT, resume=None):
    require(os.geteuid() == 0, "Host provisioning requires an authorized root operator; native runtime remains non-root")
    with ExitStack() as locks:
        state_path = locks.enter_context(state_lock())
        state = read_state(state_path)
        require(not state or "purge" not in state, "Full uninstall pending; resume uninstall first")
        if resume is not None:
            require(state == resume, "Retained installation changed; reopen achrix")
            selection = source.selection_record(state["selection"])
            archive = source.operator_directory(state) / selection.name
            operator_files(state)
            source.verify_selection(archive, selection)
        else:
            if source.first_use_complete(state):
                locks.close()
                source.existing_management(state)
                return
            archive, selection = resolve_receipt(receipt, timeout=timeout)
        if state is not None:
            source.heading("AChrix / Resume installation")
            print("Management: " + source.safe_text(state.get("management_url", "not configured")))
            print("Retained release: " + source.brief(state["selection"]["tag"]))
            print("Native preparation: " + ("previously verified" if state.get("native_prepared") else "incomplete"))
            print("Use :cancel to stop. Retained identity and configuration will be checked before reuse.")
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
            if "topology_digest" not in state and confirm("Edit retained first-use inputs?"):
                state = collect(selection, state)
        else:
            state = collect(selection)
        while True:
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
                    state.update({k: early[k] for k in ADDRESS_LABELS if k in early})
            plan = prerequisites.discover(state["database"], state["ingress"])
            if "operator" not in state:
                print(f"Retain verified installer and release in {STATE} and install {source.OPERATOR}")
            try:
                approved = review(state, plan)
                break
            except PreviousInput:
                if "topology_digest" in state:
                    raise InstallCancelled("Prepared topology is anchored. Use native management to inspect it") from None
                state = collect(selection, state)
        if not approved:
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
        retain_operator(state, state_path, archive, selection)
        print(f"Resume or manage this installation with {source.OPERATOR}")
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
            account = service_account(state, state_path=state_path)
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
            account = service_account(state, state_path=state_path)
            helper, admitted_receipt = admit_runtime(account, archive, selection)
            preview_installation(account, helper, admitted_receipt, selection, state, state_path)
        check_theme_hosts(state)
        source.heading("Prerequisite verification / Runtime user manager")
        runtime_manager(account)
        print(source.style("[OK] Transient user unit executed and collected", "ok"))
        source.heading("Database and protected configuration")
        def probe(dsn, *, runtime=False):
            return test_db(account, helper, admitted_receipt, selection, dsn, runtime=runtime)
        topology, environment = prepare_config(state, account, cluster, state_path, probe)
        if "pending_backend_port" in state:
            resume_first_port(state, state_path, account, helper, selection)
        native(account, helper, "configure", "--topology", topology, "--environment", environment,
               "--port", str(state["port"]), capture=True)
        while True:
            plan = json.loads(native(account, helper, "plan", "--release-receipt", admitted_receipt, capture=True))
            if recover_first_port(state, state_path, account, helper, admitted_receipt, selection):
                continue
            if not review_native_plan(plan):
                raise InstallCancelled("Native lifecycle plan declined; resume the retained setup")
            try:
                native(account, helper, "apply", "--human", "--release-receipt", admitted_receipt, "--yes",
                       "--expected-review", plan["review_digest"])
                break
            except InstallError:
                if not recover_first_port(state, state_path, account, helper, admitted_receipt, selection):
                    raise
        source.heading("First site and administrator setup")
        native(account, helper, "setup", "--site", state["site"], "--public-url", state["public_url"],
               "--management-url", state["management_url"],
               *(["--preview-origin", state["preview_url"]] if state.get("preview_url") else []))
        try:
            checks = observe_native_preparation(state, selection, account, helper)
        except IncompleteSetup as exc:
            installation_summary(state, account, helper, source.unobserved_management(), checks=exc.checks)
            raise
        state["native_prepared"] = True
        atomic_json(state_path, state)
        if state["ingress"] == "direct":
            finish_direct_ingress(state, state_path, account, helper, archive, selection)
            return
        observation = observe_management(account, helper, state["management_url"])
        state["last_management_observation"] = observation
        atomic_json(state_path, state)
        installation_summary(state, account, helper, observation, checks=checks)
        if observation["state"] != "guest-management-verified":
            print("Native preparation is retained. Check the selected ingress.")
            print("Reopen achrix and choose Native management to check the guest endpoint again.")


def reinstallable(status, selection):
    if not status or status.get("operation_lock") != "idle":
        return False
    transition = status.get("pending_transition") or status.get("last_transition") or {}
    if transition.get("artifact") != selection.sha256:
        return False  # Never silently downgrade an installation updated since first use.
    if transition.get("kind") == "remove":
        return (not status.get("pending_transition") and transition["phase"] == "removed"
                and status.get("artifact") is None)
    if transition.get("kind") != "apply" or transition.get("operation_id"):
        return False
    if transition.get("phase") == "activation_pending":
        return status.get("artifact") == selection.sha256
    return bool(status.get("pending_transition") and "previous_artifact" in transition
                and transition["previous_artifact"] is None and
                (status.get("artifact") is None or
                 (transition.get("phase") == "switching" and status["artifact"] == selection.sha256)))


def reinstall_retained(state, selection):
    with state_lock() as path:
        require(read_state(path) == state, "Retained installation changed; reopen achrix")
        operator_files(state)
        account, _, _, status = source.observe_runtime(state)
        require(reinstallable(status, selection), "Native removal or recovery state changed; reopen achrix")
        archive = source.operator_directory(state) / selection.name
        helper, receipt = admit_runtime(account, archive, selection)
        args = ("--release-receipt", receipt)
        plan = json.loads(native(account, helper, "plan", *args, capture=True))
        require(plan["installation"] == state["installation"] and
                plan["candidate_artifact"] == selection.sha256 and
                plan["selected_release"] == selection.record() and
                plan["active_artifact"] == status["artifact"], "Reinstall plan changed; inspect native state")
    source.heading("Review retained reinstall")
    print("Management: " + source.safe_text(state.get("management_url", "not configured")))
    source.show_plan(plan)
    if confirm("Apply this exact retained release without repeating site setup?", details=plan):
        with state_lock() as path:
            require(read_state(path) == state, "Retained installation changed; reopen achrix")
            operator_files(state)
            native(account, helper, "apply", "--human", *args, "--yes", "--expected-review", plan["review_digest"])


def reviewed_connections(account, helper, base, current):
    source.heading("Connection policies (HTTPS) · all sites and Control")
    print("Enter keeps the current setting. Use off, public, or comma-separated HTTPS origins")
    print("such as https://files.example.org,https://cdn.example.org:8443. Use :cancel to return.")
    print("Public allows any public HTTPS destination. A listed IP may allow access to a private service.")
    print("Manual registration and direct uploads stay available. This does not enable connections or grant access.")
    labels = {"cimd_https": "Client metadata (CIMD)", "file_https": "Temporary file downloads"}
    while True:
        values = {key: field_input(f"{label} [{current[key]}]: ") or current[key] for key, label in labels.items()}
        if values == current:
            return
        try:
            result = user_run(account, [helper.parent.parent / "achrix", "achrix:check-connections"],
                              data=json.dumps(values).encode(), capture=True)
            proposed = json.loads(result)
            raw = source.connection_environment(base, proposed)
        except InstallError:
            print("Could not validate the policies. Check the active build and use exact HTTPS origins"
                  " without credentials, paths, wildcards or queries.")
            continue
        if proposed == current:
            return
        source.heading("Review connection policies")
        for key, label in labels.items():
            print(f"{label}: {current[key]} → {proposed[key]}")
        print("The application will restart briefly for all sites. If verification fails, the installer"
              " will try to restore and check the previous settings.")
        if confirm("Apply and restart?"):
            return proposed, hashlib.sha256(raw).hexdigest()
        return


def setup_connections(state, path):
    account, helper, _, status = source.observe_runtime(state)
    artifact = status.get("artifact")
    require(source.settled_active(status) and artifact and status["backend_port"] == state["port"],
            "Check the active application version, port and pending operations")
    environment = HOME / "config/runtime.env"
    before = state["environment_digest"]
    pending = state.get("pending_connections")

    def activate(values, previous, target, *, restore=False):
        command = [sys.executable, "-I", helper, "--root", HOME / "runtime", "connection-policy",
                   "--artifact", artifact]
        request = {"environment": str(environment), "before": previous, "after": target,
                   "values": values, "restore": restore}
        user_run(account, command, data=json.dumps(request).encode(), capture=True)
        require(hashlib.sha256(user_read(account, environment)).hexdigest() == target,
                "Could not verify the protected environment after restart")

    if pending:
        source.heading("Recover connection policies")
        if pending["artifact"] != artifact:
            print("The active build changed. Recovery will use the current build and check the exact environment.")
        source.show_details(pending["previous"])
        if not confirm("Restore these previous policies and verify the service? All sites may restart."):
            return
    else:
        require(status["running_exact_artifact"] and status["owned_loopback_listener"],
                "Verify the running application before changing connection policies")
        raw = user_read(account, environment)
        require(hashlib.sha256(raw).hexdigest() == before, "Protected environment changed since setup")
        base, current = source.split_connection_environment(raw)
        review = reviewed_connections(account, helper, base, current)
        if not review:
            print("Connection policies unchanged.")
            return
        proposed, after = review
        # Preserve only the previous two settings. The root anchor stays on
        # the original bytes until the new file and live service are verified.
        pending = state["pending_connections"] = {"artifact": artifact, "previous": current, "after": after}
        atomic_json(path, state)
        try:
            activate(proposed, before, after)
        except (OSError, ValueError, KeyboardInterrupt) as exc:
            print("Change not confirmed. Restoring previous policies. " + source.diagnostic(exc))
        else:
            state["environment_digest"] = after
            del state["pending_connections"]
            atomic_json(path, state)
            print("Connection policies applied. Restart and local service health verified.")
            return
    try:
        activate(pending["previous"], pending["after"], before, restore=True)
    except (OSError, ValueError, KeyboardInterrupt) as exc:
        raise InstallError("Recovery not confirmed. Check service diagnostics and reopen achrix → "
                           "Recover connection policies. " + source.diagnostic(exc)) from None
    del state["pending_connections"]
    atomic_json(path, state)
    print("Previous connection policies restored and verified.")


def operator_menu(*, timeout=source.DEFAULT_NETWORK_TIMEOUT, refresh_channel=None, refresh_tag=None):
    require(os.geteuid() == 0, "AChrix management requires an authorized root operator")
    with state_lock() as path:
        state = read_state(path)
        require(state and "operator" in state, "No retained operator installation")
        selection = source.selection_record(state["selection"])
        require(selection.target == source.host_target(), "Retained target differs from this host")
        identity = state["installation"]
        require("purge" not in state, "Full uninstall pending. Run achrix --purge to review remaining work.")
        complete_operator(state, path)
    # No lock across interactive dispatch. Each privileged operation takes
    # its own lock and rechecks the retained state before performing effects.
    while True:
        state = read_state(path)
        if not state:
            return
        require(state.get("selection") == selection.record() and state.get("installation") == identity
                and "operator" in state,
                "Retained installation changed; reopen achrix")
        require("purge" not in state, "Full uninstall pending. Reopen achrix to review remaining work.")
        source.heading("AChrix / Management")
        print("First-use release: " + source.brief(selection.tag))
        print("Management address: " + source.safe_text(state["management_url"]))
        prepared = state.get("native_prepared") is True
        status = None
        if prepared or "environment_digest" in state:
            try:
                if prepared:
                    _, _, _, status = source.observe_runtime(state)
                else:
                    # Configuration may have succeeded before apply or site setup.
                    account = source.existing_runtime_account(state)
                    helper = HOME / "downloads" / ("tools-" + selection.sha256) / "host-lifecycle.py"
                    status = source.runtime_action(account, helper, "status", capture=True)
                    source.validate_runtime_status(status, identity)
                source.show_status(status, first_setup=not prepared)
            except (OSError, ValueError, KeyError, TypeError) as exc:
                status = None
                print(f"Native status unavailable: {source.diagnostic(exc)}")
        if prepared:
            print("1. Native management (diagnostics, setup, sites, updates, capture, restore, restart, retained-data removal)")
        if not source.first_use_complete(state):
            if prepared:
                print("Direct ingress pending")
            elif "environment_digest" in state:
                print("Configuration retained. Native activation or site setup is unconfirmed.")
            elif "topology_digest" in state:
                print("Database topology recorded. Configuration is incomplete.")
            else:
                print("First-use host preparation incomplete")
            print("2. Resume exact setup")
        if prepared and reinstallable(status, selection):
            print("3. Review reinstall or activation of the retained release")
        print("4. Review full uninstall of verified owned resources")
        managed = source.first_use_complete(state) and state.get("ingress") == "direct"
        if managed:
            pending = state.get("pending_domain")
            print("5. " + ("Resume setup for " + pending["domain"] if pending else "Add an HTTPS site"))
        if source.first_use_complete(state):
            print("6. " + ("Recover connection policies" if state.get("pending_connections")
                           else "Connection policies (HTTPS)"))
        print("0. Exit")
        choice = input(source.style("Choose an operation (:details for status): ", "choice")).strip()
        if choice in ("", "0"):
            return
        if choice == ":details":
            source.show_details({"installation": identity, "first_use": selection.record(), "status": status})
            continue
        if choice == "6" and source.first_use_complete(state):
            try:
                with state_lock() as locked:
                    require(read_state(locked) == state, "Retained installation changed; reopen achrix")
                    setup_connections(state, locked)
            except (InstallCancelled, PreviousInput):
                print("Cancelled.")
            continue
        if choice == "5" and managed:
            domain = pending["domain"] if pending else field_input("New domain (example.org): ")
            if domain:
                add_domain(domain)
            continue
        if choice == "4":
            return purge_installation()
        if choice == "1" and prepared:
            source.existing_management(state, source.GitHub(timeout), refresh_channel or selection.channel, refresh_tag)
        elif choice == "2" and not source.first_use_complete(state):
            install(None, timeout=timeout, resume=state)
        elif choice == "3" and prepared and reinstallable(status, selection):
            reinstall_retained(state, selection)
        else:
            print("Choose a displayed operation.")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--receipt", type=Path)
    parser.add_argument("--refresh-channel", choices=("development", "stable"))
    parser.add_argument("--refresh-tag")
    parser.add_argument("--timeout", type=float, default=source.DEFAULT_NETWORK_TIMEOUT,
                        help="official release network inactivity timeout in seconds")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--operator", action="store_true")
    mode.add_argument("--purge", action="store_true")
    mode.add_argument("--add-site", metavar="DOMAIN")
    mode.add_argument("--refresh-ingress", action="store_true")
    mode.add_argument("--resume-ingress", action="store_true")
    args = parser.parse_args()
    if (args.refresh_channel is not None or args.refresh_tag is not None) and not (
            args.operator and args.refresh_channel and args.refresh_tag):
        parser.error("An explicit ingress locator requires operator mode, channel and tag")
    retained = args.resume_ingress or args.operator or args.purge or args.add_site is not None
    if retained and args.receipt is not None:
        parser.error("Retained operations do not select another receipt")
    if not retained and args.receipt is None:
        parser.error("--receipt is required")
    try:
        require(sys.stdin.isatty() and sys.stdout.isatty(), "Host preparation requires a visible interactive terminal")
        require(0 < args.timeout < float("inf"), "Choose a positive finite network timeout")
        if args.purge:
            require(os.geteuid() == 0, "Full uninstall requires an authorized root operator")
            purge_installation()
        elif args.add_site is not None:
            add_domain(args.add_site)
        elif args.operator:
            operator_menu(timeout=args.timeout, refresh_channel=args.refresh_channel, refresh_tag=args.refresh_tag)
        elif args.resume_ingress or args.refresh_ingress:
            refresh_direct_ingress(args.receipt.absolute() if args.receipt else None, timeout=args.timeout)
        else:
            install(args.receipt.absolute(), timeout=args.timeout)
    except (InstallCancelled, PreviousInput) as exc:
        print("Cancelled" + (f": {source.diagnostic(exc)}" if str(exc) else "") +
              ". Inspect retained preparation before resuming the same selection.")
    except (EOFError, KeyboardInterrupt):
        raise SystemExit("\nCancelled. Inspect retained state and any in-progress effects before resuming the exact release.") from None
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
        print(source.style("[FAILED] Installation paused", "error"), file=sys.stderr)
        raise SystemExit(f"AChrix installer: {source.diagnostic(exc)}\n"
                         "Inspect retained state and any partial effects before retrying the same selection.") from None


if __name__ == "__main__":
    main()
