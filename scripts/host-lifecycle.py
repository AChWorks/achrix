#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Protected local systemd user-service adapter for exact AChrix artifacts.

Native AChrix owns schema, setup and account/data operations. This adapter
owns artifact staging, the selected service, durable transition intent and
activation. Explicit menu downloads use the official release adapter.
"""
import argparse
from contextlib import contextmanager, redirect_stdout
import fcntl
import hashlib
import http.client
import importlib.util
import io
import json
import os
import platform
from pathlib import Path
import re
import shutil
import socket
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import uuid

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("artifact_check", Path(__file__).with_name("check-artifact.py"))
artifact_check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(artifact_check)
terminal = artifact_check.release_source
UPDATE_PARENT = Path("/var/tmp")


class HostError(Exception):
    pass


class ControlRouteConflict(HostError):
    pass


class WebDenied(HostError):
    pass


def require(condition, message):
    if not condition:
        raise HostError(message)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def native_scratch(root):
    lock = root / ".host.lock"
    meta = lock.lstat()
    require(stat.S_ISREG(meta.st_mode) and meta.st_uid == os.getuid() and meta.st_nlink == 1,
            "Unexpected native lock identity")
    return tuple(root / name for name in terminal.native_scratch_names(meta))


def write_atomic(path, data, *, lock_root=None):
    # All installation writes run under the native lock, including receipt
    # writes in nested release slots. Never leave temporary files in a slot.
    root = path.parents[2] if path.name == "receipt.json" and path.parent.parent.name == "releases" else path.parent
    if lock_root is not None or os.path.lexists(root / ".host.lock"):
        temp, _ = native_scratch(lock_root or root)
        if lock_root is not None:
            temp = path.parent / temp.name
        if os.path.lexists(temp):
            meta = temp.lstat()
            require(stat.S_ISREG(meta.st_mode) and meta.st_uid == os.getuid()
                    and stat.S_IMODE(meta.st_mode) == 0o600 and meta.st_nlink == 1,
                    "Unsafe pending native write")
            temp.unlink()
        stream = os.fdopen(os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb")
    else:
        stream = tempfile.NamedTemporaryFile(dir=path.parent, delete=False)
        temp = Path(stream.name)
    with stream:
        try:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
            os.replace(temp, path)
            sync_dir(path.parent)
            if root != path.parent:
                sync_dir(root)
        finally:
            temp.unlink(missing_ok=True)


def write_json(path, value):
    write_atomic(path, (json.dumps(value, sort_keys=True, indent=2) + "\n").encode())


def read_json(path):
    require(path.is_file() and not path.is_symlink(), f"Expected an owned regular file: {path}")
    return json.loads(path.read_text())


def read_transition(path):
    receipt = read_json(path)
    require(isinstance(receipt, dict)
            and receipt.get("kind") in ("apply", "capture", "restore", "remove", "first-port"),
            "Unrecognized retained transition; inspect it with its matching build")
    return receipt


def exact_digest(value):
    require(bool(re.fullmatch(r"[0-9a-f]{64}", value)), "Expected an exact SHA-256 artifact identity")
    return value


def private_file(path):
    require(path.is_file() and not path.is_symlink(), f"Expected a protected regular file: {path}")
    meta = path.stat()
    require(meta.st_uid == os.getuid() and not meta.st_mode & 0o077,
            f"Protect the operator-owned configuration file (mode 0600): {path}")
    return path


def owned_dir(path):
    require(path.is_dir() and not path.is_symlink(), f"Expected an owned directory: {path}")
    meta = path.stat()
    require(meta.st_uid == os.getuid() and not meta.st_mode & 0o022,
            f"Directory must be controlled by the selected service user: {path}")


def release_inventory(slot):
    """Record exact relative names without following the external storage link."""
    entries = {}

    def visit(directory):
        for path in directory.iterdir():
            name = path.relative_to(slot).as_posix()
            meta = path.lstat()
            identity = [meta.st_dev, meta.st_ino, meta.st_mode]
            if stat.S_ISDIR(meta.st_mode):
                visit(path)
            elif stat.S_ISREG(meta.st_mode):
                identity.append(sha(path))
            else:
                require(stat.S_ISLNK(meta.st_mode) and name == "tree/storage",
                        f"Unexpected release entry: {path}")
                identity.append(os.readlink(path))
            entries[name] = identity

    visit(slot)
    return entries


def check_release_inventory(slot, expected, *, detached):
    observed = release_inventory(slot)
    require(isinstance(expected, dict) and (detached or observed == expected)
            and all(expected.get(name) == identity for name, identity in observed.items()),
            f"Release contents changed during removal: {slot}")
    return observed


def disjoint(a, b):
    return not a.is_relative_to(b) and not b.is_relative_to(a)


def run(args, *, capture=False, allow_failure=False, operation=None, input_text=None):
    result = subprocess.run([str(x) for x in args], text=True, input=input_text,
                            stdout=subprocess.PIPE if capture else None, stderr=subprocess.PIPE if operation else None, check=False)
    if not allow_failure and result.returncode:
        if operation:
            if operation == "achrix:register-site" and "Control route conflict" in (result.stderr or "").splitlines():
                raise ControlRouteConflict("Control route conflict")
            # Native output can contain credentials and SQL. Only translate
            # known diagnostic categories, never forward the child payload.
            message = ((result.stderr or "") + " " + (result.stdout or "")).lower()
            cause = next((hint for pattern, hint in (
                ("permission denied", "Check file ownership and database privileges."),
                ("authentication failed", "Check the configured database credentials."),
                ("connection refused", "Check database availability and connection settings."),
                ("no space left", "Free disk space before retrying."),
                ("timed out", "Check database connectivity and locks."),
            ) if pattern in message), "Check the service journal and database logs.")
            stage = "Database migration" if operation == "migrate" else terminal.brief(operation)
            recovery = (" Keep the retained operation. After correction reopen achrix. For first setup choose Resume exact setup, for updates choose Native management → Update / install → Resume."
                        if operation == "migrate" else " Review Status & diagnostics before retrying.")
            raise HostError(f"{stage} failed (exit {result.returncode}). {cause}{recovery}")
        raise HostError(f"{Path(args[0]).name}: {args[1]} failed (exit {result.returncode})")
    return result


def systemctl(*args, capture=False, allow_failure=False):
    return run(["systemctl", "--user", *args], capture=capture, allow_failure=allow_failure)


def unit_state(name):
    result = systemctl("show", name, "--no-pager", "--property=LoadState,ActiveState,MainPID,FragmentPath,DropInPaths,UnitFileState,Result",
                       capture=True, allow_failure=True)
    fields = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
    require("LoadState" in fields and "ActiveState" in fields,
            "Cannot inspect the systemd user manager; connect the selected service user's manager first")
    require(not result.returncode or fields["LoadState"] == "not-found",
            f"systemd could not inspect {name}")
    return fields


def systemd_string(value):
    value = str(value)
    require(not any(ord(c) < 32 or ord(c) == 127 for c in value),
            "Systemd paths and arguments must not contain control characters")
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"').replace("%", "%%") + '"'


def systemd_path(value):
    # These directives consume a single path, not an ExecStart argv.
    value = str(value)
    systemd_string(value)  # reject nonrepresentable control characters
    require(value == value.rstrip(), "Systemd path has trailing whitespace")
    return value.replace("%", "%%")


class Installation:
    def __init__(self, root):
        self.root = root
        self.human = False
        self.config_file = root / "host.json"
        self.releases = root / "releases"
        self.storage = root / "storage"
        self.current = root / "current"
        self.staging = root / "staging.json"
        self.pending = root / "transition.json"
        self.last = root / "last-transition.json"
        self.config = None

    @contextmanager
    def locked(self):
        owned_dir(self.root)
        with (self.root / ".host.lock").open("a+b") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    @contextmanager
    def observation_lock(self):
        """Status must remain observable while an owned operation runs."""
        owned_dir(self.root)
        with (self.root / ".host.lock").open("a+b") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                yield False
            else:
                yield True

    def load(self):
        self.config = read_json(self.config_file)
        require(self.config["format"] == "achrix-systemd-user-v1", "Unsupported host configuration")
        topology = self.topology()
        require(str(uuid.UUID(topology["installation_id"])) == self.config["installation"],
                "Protected topology installation identity changed")
        for site in topology.get("sites", []):
            for key in ("private_root", "publication_root"):
                if site.get(key):
                    require(disjoint(self.root, Path(site[key]).resolve()),
                            f"Host artifact root overlaps site-owned {key}")
        for pool in topology.get("media_pools", []):
            require(disjoint(self.root, Path(pool["root"]).resolve()),
                    "Host artifact root overlaps a Media pool")
        private_file(self.environment)
        owned_dir(self.releases)
        owned_dir(self.storage)
        return self

    @property
    def environment(self):
        return Path(self.config["environment"])

    @property
    def topology_path(self):
        return Path(self.config["topology"])

    def topology(self):
        return read_json(private_file(self.topology_path))

    @property
    def unit(self):
        return f"achrix-{self.config['installation']}.service"

    @property
    def maintenance_unit(self):
        return f"achrix-{self.config['installation']}-maintenance.service"

    @property
    def unit_path(self):
        return self.root / self.unit

    def configure(self, topology, environment, port, health_host):
        # EnvironmentFile accepts glob patterns; a literal protected file
        # must not accidentally load a different file or additional secrets.
        require(not any(c in str(environment) for c in "*?[]"),
                "Choose a literal EnvironmentFile path without glob metacharacters")
        config = {
            "format": "achrix-systemd-user-v1",
            "installation": str(uuid.UUID(read_json(private_file(topology))["installation_id"])),
            "topology": str(topology), "environment": str(private_file(environment)),
            "port": port, "health_host": health_host,
        }
        require(disjoint(self.root, topology) and disjoint(self.root, environment),
                "Keep topology and environment files outside the managed artifact root")
        for site in read_json(topology).get("sites", []):
            for key in ("private_root", "publication_root"):
                if site.get(key):
                    require(disjoint(self.root, Path(site[key]).resolve()),
                            f"Host artifact root overlaps site-owned {key}")
        for pool in read_json(topology).get("media_pools", []):
            require(disjoint(self.root, Path(pool["root"]).resolve()),
                    "Host artifact root overlaps a Media pool")
        if self.config_file.exists():
            require(read_json(self.config_file) == config, "Retained host configuration differs; no changes made")
        else:
            scratch, _ = native_scratch(self.root)
            require(set(p.name for p in self.root.iterdir()) <= {".host.lock", scratch.name},
                    "Select a dedicated empty host artifact directory; unrelated files are not adopted")
            write_json(self.config_file, config)
        # The durable exact configuration precedes creation of its owned
        # subdirectories, so a lost response is a normal configure retry.
        for path in (self.releases, self.storage):
            path.mkdir(mode=0o700, exist_ok=True)
            owned_dir(path)
        sync_dir(self.root)
        self.load()
        print(f"Configured {self.unit}; data and protected environment remain external")

    def configuration_identity(self):
        # Protected internal precondition only; do not print hashes of secrets.
        return {"topology": sha(self.topology_path), "environment": sha(self.environment),
                "host": sha(self.config_file)}

    def release(self, digest, verify=True):
        exact_digest(digest)
        slot = self.releases / digest
        owned_dir(slot)
        require(set(p.name for p in slot.iterdir()) == {"tree", "receipt.json"},
                f"Unknown retained release material: {slot}")
        receipt = read_json(slot / "receipt.json")
        tree = slot / "tree"
        owned_dir(tree)
        manifest_path = tree / "artifact.json"
        require(receipt["archive_sha256"] == digest and sha(manifest_path) == receipt["manifest_sha256"],
                "Retained release manifest differs from staged identity")
        manifest = read_json(manifest_path)
        require(manifest["build"] == receipt["build"], "Retained build identity differs")
        if verify:
            expected = manifest["files"]
            expected_dirs = {str(parent) for name in expected
                             for parent in Path(name).parents if parent != Path(".")}
            observed = set()
            for folder, dirs, files in os.walk(tree, followlinks=False):
                for name in dirs[:]:
                    path = Path(folder) / name
                    if path.is_symlink():
                        require(path == tree / "storage" and path.resolve() == self.storage,
                                f"Unknown retained release link: {path}")
                        dirs.remove(name)
                    else:
                        require(stat.S_ISDIR(path.lstat().st_mode) and path.relative_to(tree).as_posix() in expected_dirs,
                                f"Unknown retained release directory: {path}")
                for name in files:
                    path = Path(folder) / name
                    rel = path.relative_to(tree).as_posix()
                    require(not path.is_symlink() and path.is_file(), f"Unexpected release entry: {rel}")
                    if rel == "artifact.json":
                        continue
                    require(rel in expected, f"Unknown retained release file: {rel}")
                    meta = path.stat()
                    record = expected[rel]
                    require(meta.st_size == record["bytes"] and sha(path) == record["sha256"]
                            and stat.S_IMODE(meta.st_mode) == (0o755 if rel == "achrix" else 0o644),
                            f"Retained release bytes or mode differ: {rel}")
                    observed.add(rel)
            require(observed == set(expected), "Retained release inventory is incomplete")
            require((tree / "storage").is_symlink() and (tree / "storage").resolve() == self.storage,
                    "Retained release storage binding differs")
        return tree, receipt["build"]

    def active(self):
        if not self.current.is_symlink():
            require(not self.current.exists(), "Current artifact is not an owned link")
            return None
        target = Path(os.readlink(self.current))
        require(not target.is_absolute() and len(target.parts) == 3 and target.parts[0] == "releases"
                and target.parts[2] == "tree", "Current artifact link is not an owned release")
        digest = exact_digest(target.parts[1])
        self.release(digest, verify=False)
        return digest

    def recover_stage(self, *, preview=False):
        """Under the native lock, reclaim only the recorded private extraction workspace."""
        if not os.path.lexists(self.staging):
            return
        record = read_json(private_file(self.staging))
        require(isinstance(record, dict) and isinstance(record.get("name"), str)
                and re.fullmatch(r"\.achrix-stage-[a-f0-9]{32}", record["name"]),
                "Invalid native staging journal")
        slot = self.releases / record["name"]
        if os.path.lexists(slot):
            owned_dir(slot)
            meta = slot.lstat()
            creating = "identity" not in record
            require(stat.S_IMODE(meta.st_mode) == 0o700 and
                    (not any(slot.iterdir()) if creating else [meta.st_dev, meta.st_ino] == record["identity"]),
                    "Native staging identity changed")
            if creating:
                record["identity"] = [meta.st_dev, meta.st_ino]
            # Only extraction paths from the admitted archive may survive.
            entries = release_inventory(slot)
            files = set(record.get("files", []))
            folders = {str(parent) for name in files for parent in Path(name).parents}
            for name, identity in entries.items():
                head, _, tail = name.partition("/")
                if head in ("tree", record.get("temporary")):
                    valid = (tail in files if stat.S_ISREG(identity[2]) else
                             stat.S_ISDIR(identity[2]) and (tail in folders or not tail))
                    valid |= name == "tree/storage" and stat.S_ISLNK(identity[2]) and identity[3] == str(self.storage)
                else:
                    valid = stat.S_ISREG(identity[2]) and (name == "receipt.json" or
                            re.fullmatch(r"\.achrix-pending-[a-z0-9_]{8}", name))
                require(valid, f"Unexpected staging material: {name}")
            if preview:
                return record
            for name, identity in entries.items():
                path = slot / name
                path.rmdir() if stat.S_ISDIR(identity[2]) else path.unlink()
            slot.rmdir()
        if preview:
            return record
        # A completed rename leaves only the journal. Never clean the
        # published digest path, even if it has the recorded inode.
        sync_dir(self.releases)
        self.staging.unlink()
        sync_dir(self.root)

    def record_selection(self, digest, selection):
        if selection is None:
            return
        path = self.releases / digest / "receipt.json"
        receipt = read_json(path)
        if receipt.get("selected_release") != selection:
            receipt["selected_release"] = selection
            write_json(path, receipt)

    def stage(self, archive, digest, release=None):
        digest = exact_digest(digest)
        self.recover_stage()
        destination = self.releases / digest
        if destination.exists() or destination.is_symlink():
            tree, build = self.release(digest)
            if release is not None:
                release_module().verify_build(build, release)
                require(release.sha256 == digest, "Selected release differs from staged artifact")
                # Offline candidates can be staged before approval. An active
                # slot also determines the live channel, even for identical bytes.
                if digest != self.active():
                    self.record_selection(digest, release.record())
            return tree, build
        slot = self.releases / (".achrix-stage-" + uuid.uuid4().hex)
        require(not os.path.lexists(slot), "Staging path already occupied")
        write_json(self.staging, {"name": slot.name})
        slot.mkdir(mode=0o700)
        meta = slot.lstat()
        try:
            record = {"name": slot.name, "identity": [meta.st_dev, meta.st_ino]}
            write_json(self.staging, record)
        except Exception:
            slot.rmdir()
            raise
        try:
            tree = slot / "tree"
            def admit(temporary, names):
                write_json(self.staging, {**record, "temporary": temporary, "files": sorted(names)})
            build = artifact_check.verify(archive, digest, tree, before_extract=admit)
            if release is not None:
                release_module().verify_build(build, release)
                require(release.sha256 == digest, "Selected release differs from staged artifact")
            # Only execute the selected artifact after exact trusted digest
            # and inventory verification; check actual native compatibility.
            release_module().native_build_info(tree / "achrix", build)
            require(not (tree / "storage").exists(), "Artifact must not contain mutable application storage")
            (tree / "storage").symlink_to(self.storage, target_is_directory=True)
            for folder, _, files in os.walk(tree, topdown=False, followlinks=False):
                for name in files:
                    with (Path(folder) / name).open("rb") as stream:
                        os.fsync(stream.fileno())
                sync_dir(Path(folder))
            receipt = {"archive_sha256": digest, "manifest_sha256": sha(tree / "artifact.json"),
                       "build": build}
            if release is not None:
                receipt["selected_release"] = release.record()
            write_json(slot / "receipt.json", receipt)
            require(not destination.exists(), "Release appeared during staging; inspect the retained target")
            os.rename(slot, destination)
        finally:
            self.recover_stage()
        return self.release(digest, verify=False)

    def argv(self, tree, *, port=None, topology_file=None):
        return ["/usr/bin/env", "-u", "ACHRIX_MIGRATION_TARGET", "-u", "ACHRIX_EXPECT_TOPOLOGY_REVISION",
                "-u", "ACHRIX_OFFLINE_MIGRATION", f"APP_BASE_PATH={tree}",
                f"ACHRIX_TOPOLOGY_FILE={topology_file or self.topology_path}", "SERVER_HOST=127.0.0.1",
                f"SERVER_PORT={self.config['port'] if port is None else port}"]

    def maintenance_idle(self):
        state = unit_state(self.maintenance_unit)
        require(state["LoadState"] == "not-found" or
                (state["ActiveState"] in ("inactive", "failed") and state.get("MainPID", "0") == "0"),
                f"Previous native operation still active: {self.maintenance_unit}; inspect before retry")

    def native(self, tree, *args, migration=None, topology_revision=None, database_identity=None,
               capture=False, interactive=False, topology_file=None, input_text=None):
        self.maintenance_idle()
        argv = self.argv(tree, topology_file=topology_file)
        argv[1:1] = ["-u", "ACHRIX_EXPECT_DATABASE_IDENTITY"]
        if migration:
            argv += [f"ACHRIX_MIGRATION_TARGET={migration}", "ACHRIX_OFFLINE_MIGRATION=1",
                     f"ACHRIX_EXPECT_TOPOLOGY_REVISION={topology_revision}",
                     f"ACHRIX_EXPECT_DATABASE_IDENTITY={database_identity}"]
        if "NO_COLOR" in os.environ or os.environ.get("TERM") in (None, "", "dumb"):
            # Native messages and interactive prompt widgets use different
            # color controls. Neither inherits the caller's environment via systemd.
            argv += ["NO_COLOR=1", "CLICOLOR=0", "CLICOLOR_FORCE=0"]
        argv += [str(tree / "achrix"), *args]
        return run(["systemd-run", "--user", "--quiet", "--wait", "--collect", "--expand-environment=no",
                    "--pty" if interactive else "--pipe", f"--unit={self.maintenance_unit}",
                    f"--property=EnvironmentFile={self.environment}",
                    f"--property=WorkingDirectory={tree}", *argv], capture=capture, input_text=input_text,
                   operation=args[0] if capture and (self.human or input_text is not None) else None)

    def native_plan(self, tree, build):
        result = json.loads(self.native(tree, "achrix:host-plan", capture=True).stdout)
        require(result["installation"] == self.config["installation"] and result["build"] == build,
                "Native plan differs from selected installation/build")
        return result

    def unit_bytes(self, *, port=None):
        tree = self.current
        argv = self.argv(tree, port=port) + [tree / "achrix"]
        # ':' disables systemd environment substitution in this fixed argv.
        command = " ".join(systemd_string(a) for a in argv[1:])
        return ("[Unit]\n"
                f"Description=AChrix {self.config['installation']}\n"
                f"ConditionPathExists=!{systemd_path(self.pending)}\n"
                "After=network.target\n\n[Service]\n"
                "Type=exec\n"
                f"WorkingDirectory={systemd_path(tree)}\n"
                f"EnvironmentFile={systemd_path(self.environment)}\n"
                f"ExecStart=:/usr/bin/env {command}\n"
                "Restart=on-failure\n"
                "KillMode=control-group\n\n[Install]\nWantedBy=default.target\n").encode()

    def owned_unit(self):
        state = unit_state(self.unit)
        if self.unit_path.exists() or self.unit_path.is_symlink():
            require(not self.unit_path.is_symlink() and self.unit_path.read_bytes() == self.unit_bytes(),
                    "Retained service definition differs; inspect before changing the service")
        if state["LoadState"] != "not-found":
            require(state.get("FragmentPath") and Path(state["FragmentPath"]).resolve() == self.unit_path
                    and not state.get("DropInPaths"), "A different service definition or override owns this unit name")
            require(self.unit_path.is_file(), "Owned service definition is missing")
        return state

    def ensure_unit(self):
        state = self.owned_unit()
        if not self.unit_path.exists():
            write_atomic(self.unit_path, self.unit_bytes())
            # Unit metadata is non-secret and may be read by the user manager.
            self.unit_path.chmod(0o644)
        if state["LoadState"] == "not-found" or state["UnitFileState"] not in ("enabled", "enabled-runtime"):
            systemctl("enable", *(["--quiet"] if self.human else []), str(self.unit_path))
        systemctl("daemon-reload")
        state = self.owned_unit()
        require(state["UnitFileState"] == "enabled", "Persistent user service was not enabled")

    def stop(self):
        state = self.owned_unit()
        if state["LoadState"] != "not-found":
            if state["ActiveState"] == "active":
                digest = self.active()
                require(digest is not None and self.pid_matches(state, digest),
                        "Running process does not match the owned active artifact")
            systemctl("stop", self.unit)
        state = self.owned_unit()
        require(state["ActiveState"] in ("inactive", "failed") and state.get("MainPID", "0") == "0",
                "Owned service has not drained")
        return state

    def pid_matches(self, state, digest):
        try:
            pid = int(state.get("MainPID", "0"))
            return pid > 0 and Path(f"/proc/{pid}/exe").resolve(strict=True) == self.release(digest, verify=False)[0] / "achrix"
        except (OSError, ValueError):
            return False

    def listener_matches(self, state, digest):
        if not self.pid_matches(state, digest):
            return False
        # Local Linux proof of actual socket ownership, not merely an HTTP
        # response from some process on the selected port.
        try:
            proc = Path("/proc") / state["MainPID"]
            sockets = set()
            for fd in (proc / "fd").iterdir():
                try:
                    target = os.readlink(fd)
                except FileNotFoundError:
                    continue
                if target.startswith("socket:[") and target.endswith("]"):
                    sockets.add(target[8:-1])
            endpoint = f"0100007F:{self.config['port']:04X}"
            return any(row[1] == endpoint and row[3] == "0A" and row[9] in sockets
                       for row in (line.split() for line in (proc / "net/tcp").read_text().splitlines()[1:])
                       if len(row) > 9)
        except (OSError, KeyError, ValueError):
            return False

    def activation_diagnostic(self, state):
        if state.get("Result") == "start-limit-hit" and state.get("MainPID", "0") == "0":
            raise HostError(f"Owned service start limit reached; inspect systemctl --user status {self.unit} and its journal, then explicitly retry the exact operation. Automatic restart protection remains enabled.")

    def start_owned(self, digest, timeout, restart=False):
        # Only a new explicitly authorized activation may clear this owned
        # unit's already-observed start-limit failure. Never retry in a loop
        # or weaken systemd's automatic crash-loop protection.
        require(not self.pending.exists(), "Cannot activate while a transition still inhibits service start")
        state = self.owned_unit()
        if state.get("Result") == "start-limit-hit" and state.get("MainPID", "0") == "0":
            print("Retrying the exact owned service after its retained start-limit failure", file=sys.stderr)
            systemctl("reset-failed", self.unit)
        try:
            systemctl("restart" if restart else "start", self.unit)
        except HostError:
            self.activation_diagnostic(self.owned_unit())
            raise
        self.health(digest, timeout)

    def health(self, digest, timeout):
        until = time.monotonic() + timeout
        error = "No healthy response observed"
        while True:
            state = self.owned_unit()
            self.activation_diagnostic(state)
            if state["ActiveState"] == "active" and self.listener_matches(state, digest):
                conn = http.client.HTTPConnection("127.0.0.1", self.config["port"], timeout=2)
                try:
                    conn.request("GET", "/up", headers={"Host": self.config["health_host"]})
                    response = conn.getresponse()
                    if response.status == 200:
                        # Confirm the same active process still owns this build.
                        again = self.owned_unit()
                        if again["MainPID"] == state["MainPID"] and self.listener_matches(again, digest):
                            return
                    error = f"Loopback /up returned HTTP {response.status}"
                except OSError as exc:
                    error = f"Loopback health unavailable: {exc}"
                finally:
                    conn.close()
            if time.monotonic() >= until:
                raise HostError(f"{error}; inspect systemctl --user status {self.unit} and retry exact activation")
            time.sleep(0.4)

    def switch(self, digest):
        self.active()
        _, link = native_scratch(self.root)
        target = Path("releases") / exact_digest(digest) / "tree"
        if os.path.lexists(link):
            require(link.is_symlink() and link.readlink() == target, "Unrecognized pending artifact switch")
        else:
            link.symlink_to(target, target_is_directory=True)
        os.replace(link, self.current)
        sync_dir(self.root)

    def available_port(self):
        try:
            with socket.socket() as listener:
                listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                listener.bind(("127.0.0.1", self.config["port"]))
        except OSError as exc:
            raise HostError(f"Selected loopback port is still occupied after drain: {exc}") from None

    def first_port(self, digest, previous_port, port, *, yes=False, expected_review=None):
        """Review or resume a port change before the first verified activation.

        The existing native transition file retains the original migration
        receipt and exact config/unit change. No data or artifact is removed.
        """
        exact_digest(digest)
        require(1 <= previous_port <= 65535 and 1 <= port <= 65535 and previous_port != port,
                "Choose two distinct valid backend ports")
        request = {"kind": "first-port", "candidate": digest,
                   "previous_port": previous_port, "port": port}
        tree, build = self.release(digest)
        pending = read_transition(self.pending) if self.pending.exists() else None
        last = read_transition(self.last) if self.last.exists() else None
        configuration = self.configuration_identity()
        # The coordinator may have lost the acknowledgement after the port
        # change committed, while an independent native activation finished.
        # Recognize the settled exact configuration before testing whether
        # a *new* first-use port change would be permitted. No native write,
        # migration, start or database plan is necessary to acknowledge it.
        if (self.config["port"] == port and pending is None and last is not None
                and last["kind"] == "apply" and last["phase"] == "verified"):
            require(last["previous"] is None and last["candidate"] == digest
                    and last["configuration"] == configuration and not last.get("web")
                    and last["plan"]["installation"] == self.config["installation"]
                    and last["plan"]["build"] == build and self.active() == digest,
                    "Verified activation differs from the retained first-use port proposal")
            self.owned_unit()
            require(self.unit_path.is_file(), "Verified first-use service definition is missing")
            print(json.dumps({**request, "installation": self.config["installation"],
                              "state": "configured"}))
            return
        plan = self.native_plan(tree, build)
        require(not plan["registered_sites"] and plan["configured_sites"] == 1
                and plan["installation"] == self.config["installation"],
                "First-use port recovery requires the original unregistered single-site installation")
        require(self.active() in (None, digest), "First-use artifact differs from the selected build")
        if pending is not None and pending.get("kind") == "first-port":
            record = pending
            require(all(record[key] == value for key, value in request.items()),
                    "Resume the exact retained first-use port change")
        else:
            require(not (pending is not None and last is not None),
                    "Resolve the existing native transition before port recovery")
            prior = pending if pending is not None else last
            location = "pending" if pending is not None else "last" if last is not None else None
            if prior is not None:
                require(prior["kind"] == "apply" and prior["previous"] is None
                        and prior["candidate"] == digest and prior["configuration"] == configuration
                        and not prior.get("web")
                        and prior["phase"] in ("prepared", "migrating", "switching", "activation_pending")
                        and (location != "last" or prior["phase"] == "activation_pending"),
                        "Port recovery is available only before a verified first activation; retain the existing installation and resolve its port")
                self.validate_update_plan(prior, plan, complete=prior["phase"] == "activation_pending")
            else:
                require(self.active() is None and not self.unit_path.exists(),
                        "Existing native activation has no first-use recovery record")
            unit = self.owned_unit()
            if self.config["port"] == port:
                # A completed native change can precede its coordinator's
                # durable acknowledgement. Observe it without another write.
                print(json.dumps({**request, "installation": self.config["installation"],
                                  "state": "configured"}))
                return
            require(self.config["port"] == previous_port, "Retained backend port differs from the review")
            require(not self.listener_matches(unit, digest),
                    "The owned service already has its listener; finish the exact first activation")
            record = {**request, "phase": "prepared", "configuration": configuration,
                      "config": self.config, "native_plan": plan, "prior": prior,
                      "prior_location": location, "unit_present": self.unit_path.exists()}
        old_config = record["config"]
        new_config = {**old_config, "port": port}
        new_host = hashlib.sha256((json.dumps(new_config, sort_keys=True, indent=2) + "\n").encode()).hexdigest()
        new_identity = {**record["configuration"], "host": new_host}
        require(old_config["port"] == previous_port and self.config in (old_config, new_config)
                and configuration in (record["configuration"], new_identity)
                and plan == record["native_plan"],
                "Protected first-use configuration or physical native plan changed during port recovery")
        prior = record["prior"]
        location = record["prior_location"]
        updated = {**prior, "configuration": new_identity} if prior is not None else None
        if location == "last":
            require(last in (prior, updated), "Retained first activation receipt changed")
        else:
            require(last is None, "Unexpected native activation receipt during port recovery")
        review = hashlib.sha256(json.dumps(record, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        if not yes:
            print(json.dumps({**request, "installation": self.config["installation"],
                              "state": "review", "review_digest": review}))
            return
        require(expected_review == review, "First-use port review changed; inspect the exact plan")
        if pending != record:
            write_json(self.pending, record)
        # The pending-file service condition inhibits starts across this
        # change. Check both exact unit images on interrupted reentry.
        self.maintenance_idle()
        unit = unit_state(self.unit)
        if record["unit_present"]:
            require(not self.unit_path.is_symlink() and self.unit_path.is_file()
                    and self.unit_path.read_bytes() in (self.unit_bytes(port=previous_port), self.unit_bytes(port=port)),
                    "Retained first-use service definition changed during port recovery")
        else:
            require(not self.unit_path.exists() and not self.unit_path.is_symlink()
                    and unit["LoadState"] == "not-found", "Unexpected first-use service definition")
        if unit["LoadState"] != "not-found":
            require(unit.get("FragmentPath") and Path(unit["FragmentPath"]).resolve() == self.unit_path
                    and not unit.get("DropInPaths"), "A different service owns the selected unit")
            if unit.get("MainPID", "0") != "0":
                require(self.pid_matches(unit, digest), "Running service does not match the first-use artifact")
            if unit["ActiveState"] not in ("inactive", "failed") or unit.get("MainPID", "0") != "0":
                systemctl("stop", self.unit)
            unit = unit_state(self.unit)
            require(unit["ActiveState"] in ("inactive", "failed") and unit.get("MainPID", "0") == "0",
                    "Owned first-use service has not drained")
        if self.config != new_config:
            write_json(self.config_file, new_config)
            self.config = new_config
        require(self.configuration_identity() == new_identity, "First-use port configuration was not confirmed")
        if record["unit_present"]:
            content = self.unit_bytes()
            if self.unit_path.read_bytes() != content:
                write_atomic(self.unit_path, content)
            self.unit_path.chmod(0o644)
            systemctl("daemon-reload")
        self.owned_unit()
        if location == "pending":
            write_json(self.pending, updated)
        else:
            if location == "last":
                write_json(self.last, updated)
            self.pending.unlink()
            sync_dir(self.root)
        print(json.dumps({**request, "installation": self.config["installation"], "state": "configured"}))

    def report(self, record):
        if self.human:
            if "native_plan" in record:
                terminal.show_plan(record)
            elif "review" not in record:
                print(terminal.brief(f"{record.get('kind', 'capture').capitalize()}: {record.get('phase', 'already verified')}"))
                if "capture_result" in record:
                    print("Keep the private bundle and its SHA-256 from Status & diagnostics for restore.")
        else:
            print(json.dumps(record, indent=2), flush=True)

    def preview(self, digest, plan):
        return {"installation": self.config["installation"], "service": self.unit,
                "active_artifact": self.active(), "candidate_artifact": digest,
                "native_plan": plan,
                "effects": "Stage selected artifact; stop owned service; apply listed native migrations; activate and probe loopback. Retain external configuration and site data."}

    def pending_activation(self):
        """A selected native effect still awaits owned service verification."""
        if not self.last.exists():
            return None
        receipt = read_transition(self.last)
        return receipt if receipt["phase"] == "activation_pending" else None

    @staticmethod
    def activation_message(receipt):
        kind = receipt["kind"]
        label = "Update" if kind == "apply" else kind.capitalize()
        return f"{label} service activation is pending; reconcile that operation first"

    def validate_update_plan(self, receipt, plan, complete=False):
        prior = receipt["plan"]
        require(prior["installation"] == plan["installation"] and prior["build"] == plan["build"]
                and prior["registered_sites"] == plan["registered_sites"]
                and prior["configured_sites"] == plan["configured_sites"],
                "Retained build or site inventory changed since the transition was reviewed")
        previous_targets = {target["scope"]: target for target in prior["targets"]}
        require(set(previous_targets) == {target["scope"] for target in plan["targets"]},
                "Retained migration targets changed since review")
        for target in plan["targets"]:
            prior_target = previous_targets[target["scope"]]
            require(prior_target["database_identity"] == target["database_identity"],
                    "Physical PostgreSQL target changed since the transition was reviewed")
            pending, remaining = prior_target["pending"], target["pending"]
            require(len(remaining) <= len(pending) and pending[len(pending) - len(remaining):] == remaining,
                    "Native initialization no longer matches the reviewed plan")
            if complete:
                require(not remaining, "Selected update still has pending native migrations")

    def activate_update(self, receipt, timeout):
        # The same exact receipt survives the pending-to-last rename and
        # any interruption of service activation, including a healthy
        # process whose acknowledgement was lost. Never reselect a build.
        digest = receipt["candidate"]
        self.maintenance_idle()
        require(self.active() == digest and self.configuration_identity() == receipt["configuration"],
                "Protected installation changed during update activation")
        self.ensure_unit()
        receipt["phase"] = "activation_pending"
        if self.pending.exists():
            write_json(self.pending, receipt)
            os.replace(self.pending, self.last)
            sync_dir(self.root)
        else:
            require(self.pending_activation() == receipt,
                    "Exact retained update activation receipt changed")
        self.start_owned(digest, timeout)
        require(self.active() == digest and self.configuration_identity() == receipt["configuration"],
                "Protected installation changed during update activation")
        self.record_selection(digest, receipt.get("selected_release"))
        receipt["phase"] = "verified"
        write_json(self.last, receipt)
        label = terminal.build_label({**receipt["plan"], "selected_release": receipt.get("selected_release")}) if self.human else digest
        print(f"Verified active artifact {label}; registered database/root readiness and local service health passed. External ingress and administrator login require separate verification.")

    def apply(self, archive, digest, yes, timeout, plan_only=False, release=None, expected_review=None, prepare_web=None):
        digest = exact_digest(digest)
        activation = self.pending_activation()
        pending = self.pending.exists()
        if activation:
            require(not pending and activation["kind"] == "apply"
                    and activation["candidate"] == digest, self.activation_message(activation))
        retained = activation or (read_transition(self.pending) if pending else None)
        configuration = self.configuration_identity()
        previous = self.active()
        if retained is not None:
            require(retained["kind"] == "apply",
                    "A different lifecycle transition is pending; reconcile it before staging an update")
            require(retained["candidate"] == digest and retained["configuration"] == configuration
                    and previous in (retained["previous"], digest),
                    "A different or drifted transition is pending; reconcile its exact retained identity first")
            if retained["phase"] == "activation_pending":
                require(previous == digest, "Retained selected update differs from the active artifact")
            if release is not None and retained.get("selected_release") is not None:
                require(release.record() == retained["selected_release"],
                        "Trusted release selection differs from the exact retained update")
            if prepare_web is not None:
                require(retained.get("web") == prepare_web, "Retained web admission differs")
            # The durable receipt proves staging already happened. Do not
            # restage from another archive or depend on the original download.
            tree, build = self.release(digest)
        else:
            tree, build = self.stage(archive, digest, release)
        self.owned_unit()
        plan = self.native_plan(tree, build)
        require(configuration == self.configuration_identity(), "Protected configuration changed while planning; review again")
        if retained is not None:
            self.validate_update_plan(retained, plan, complete=retained["phase"] == "activation_pending")
        preview = self.preview(digest, plan)
        selection = release.record() if release is not None else None
        if retained is not None:
            selection = retained.get("selected_release")
        if selection is not None:
            preview["selected_release"] = selection
        if retained is not None:
            preview["retained_transition"] = self.transition_summary(retained)
            if retained["phase"] == "activation_pending":
                preview["effects"] = "Verify the selected artifact and native readiness; resume only the exact owned service activation. No new update or migration."
        review = {"preview": preview, "configuration": configuration}
        if retained is not None:
            review["retained"] = retained
        preview["review_digest"] = hashlib.sha256(json.dumps(
            review,
            sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        # Guided installation already displayed and confirmed this exact digest.
        if plan_only or not (self.human and yes and expected_review is not None):
            self.report(preview)
        if plan_only:
            return preview
        require(yes, "Review the plan and repeat with --yes to authorize these local effects")
        require(expected_review is None or exact_digest(expected_review) == preview["review_digest"],
                "Update review changed; inspect the current plan before applying")
        if retained is not None and retained["phase"] == "activation_pending":
            if prepare_web is not None:
                return {"phase": retained["phase"], "artifact": digest}
            self.activate_update(retained, timeout)
            return
        if retained is None and previous == digest and self.last.exists():
            receipt = read_transition(self.last)
            if (((receipt["kind"] == "apply" and receipt["phase"] == "verified")
                 or (receipt.get("kind") in ("capture", "restore") and receipt["phase"] in ("verified", "cancelled")))
                    and receipt["candidate"] == digest and receipt.get("configuration") == configuration
                    and not any(target["pending"] for target in plan["targets"])):
                if prepare_web is not None:
                    # A reviewed healthy same-build operation is a no-op.
                    # Do not drain/restart from the admission request.
                    try:
                        self.health(digest, 0)
                    except HostError:
                        pass
                    else:
                        verified = {"kind": "apply", "candidate": digest, "previous": digest,
                                    "configuration": configuration, "plan": plan, "phase": "verified",
                                    "web": prepare_web}
                        if release is not None:
                            verified["selected_release"] = release.record()
                        self.record_selection(digest, selection)
                        write_json(self.last, verified)
                        return {"phase": "verified", "artifact": digest}
                else:
                    self.ensure_unit()
                    self.start_owned(digest, timeout)
                    self.record_selection(digest, selection)
                    if receipt["kind"] == "apply":
                        if selection is not None:
                            receipt["selected_release"] = selection
                        receipt["phase"] = "verified"
                        write_json(self.last, receipt)
                    print("Exact active artifact and local service health reverified without another migration or restart")
                    return
        if retained is not None:
            receipt = retained
        else:
            receipt = {"kind": "apply", "candidate": digest, "previous": previous, "configuration": configuration,
                       "plan": plan, "phase": "prepared"}
            if release is not None:
                receipt["selected_release"] = release.record()
            if prepare_web is not None:
                receipt["web"] = prepare_web
            write_json(self.pending, receipt)
        if prepare_web is not None:
            require(receipt.get("web") == prepare_web, "Retained web admission differs")
            return {"phase": receipt["phase"], "artifact": digest}
        self.stop()
        self.available_port()
        # Reobserve after drain. The persistent unit condition prevents its
        # accidental restart before activation; enrolled native migrations
        # separately acquire the existing exclusive runtime lease.
        drained = self.native_plan(tree, build)
        require(drained == plan and self.configuration_identity() == configuration,
                "Native state changed while draining; review the retained transition before retry")
        receipt["phase"] = "migrating"
        write_json(self.pending, receipt)
        for target in plan["targets"]:
            if target["pending"]:
                require(self.configuration_identity() == configuration, "Protected configuration changed during migration")
                self.native(tree, "migrate", "--force", migration=target["scope"],
                            topology_revision=configuration["topology"], database_identity=target["database_identity"], capture=self.human)
        ready = self.native_plan(tree, build)
        self.validate_update_plan(receipt, ready, complete=True)
        require(self.configuration_identity() == configuration,
                "Protected configuration changed before update selection")
        receipt["phase"] = "switching"
        write_json(self.pending, receipt)
        self.switch(digest)
        self.activate_update(receipt, timeout)

    @staticmethod
    def transition_summary(receipt):
        value = {"kind": receipt["kind"], "artifact": receipt.get("candidate"),
                 "phase": receipt["phase"]}
        if value["kind"] == "first-port":
            value.update(previous_port=receipt["previous_port"], port=receipt["port"])
        if value["kind"] == "apply":
            value["previous_artifact"] = receipt["previous"]
            if receipt.get("web"):
                value["operation_id"] = receipt["web"]["operation_id"]
        if value["kind"] in ("capture", "restore"):
            keys = ("operation_id", "site", "resume_service")
            keys += ("output",) if value["kind"] == "capture" else ("bundle", "sha256")
            value.update({key: receipt[key] for key in keys})
            if receipt.get("outcome"):
                value["outcome"] = receipt["outcome"]
            if receipt.get("result"):
                value[value["kind"] + "_result"] = receipt["result"]
        return value

    def active_release_locator(self, digest, build):
        # A local archive remains a valid native update without an official
        # release locator. Do not turn optional provenance into an update gate.
        try:
            receipt = read_json(self.releases / digest / "receipt.json")
            record = receipt.get("selected_release")
            if record is None and self.last.exists():
                last = read_transition(self.last)
                if last.get("candidate") == digest and last["kind"] == "apply":
                    record = last.get("selected_release")
            if record is None:
                return None
            selection = release_module().selection_record(record)
            release_module().verify_build(build, selection)
            return selection.record() if selection.sha256 == digest else None
        except (OSError, KeyError, TypeError, ValueError, HostError):
            return None

    def direct_profile_files(self, tree):
        """Return only observed exact public adapter hashes; no host authority."""
        try:
            expected = read_json(tree / "artifact.json")["files"]
            actual = {}
            for name in release_module().DIRECT_INGRESS_FILES:
                path = tree / name
                record = expected[name]
                if path.is_symlink() or not path.is_file() or path.stat().st_size != record["bytes"]:
                    return None
                digest = sha(path)
                if digest != record["sha256"]:
                    return None
                actual[name] = digest
            return actual
        except (OSError, KeyError, TypeError, ValueError, HostError):
            return None


    def observe(self, stable=True):
        # A busy observation does not claim the current link and running
        # executable are an atomic pair during a switch or removal.
        recovering_port = stable and self.pending.exists() and read_transition(self.pending).get("kind") == "first-port"
        verified = stable and not recovering_port
        digest = self.active() if verified else None
        state = self.owned_unit() if verified else unit_state(self.unit)
        value = {"installation": self.config["installation"], "unit": self.unit, "artifact": digest,
                 "backend_port": self.config["port"] if verified else None,
                 "operation_lock": "idle" if stable else "busy",
                 "service_state": state["ActiveState"], "service_result": state.get("Result"),
                 "enabled": state.get("UnitFileState"),
                 "running_exact_artifact": bool(digest and self.pid_matches(state, digest)) if verified else None,
                 "owned_loopback_listener": bool(digest and self.listener_matches(state, digest)) if verified else None}
        if digest:
            tree, build = self.release(digest, verify=False)
            value["build"] = build
            value["direct_profile_files"] = self.direct_profile_files(tree)
            value["active_release"] = self.active_release_locator(digest, build)
        value["maintenance_service_state"] = unit_state(self.maintenance_unit)["ActiveState"]
        for path, field in ((self.pending, "pending_transition"), (self.last, "last_transition")):
            if not path.exists():
                continue
            try:
                value[field] = self.transition_summary(read_transition(path))
            except (FileNotFoundError, HostError):
                # An atomic pending-to-last rename can race a busy read.
                # Never suppress malformed or unexpected retained state.
                if stable or path.exists() or path.is_symlink():
                    raise
                continue
            break
        return value

    def status(self, stable=True):
        print(json.dumps(self.observe(stable), indent=2))

    def check_capture_result(self, result, receipt, build, expected=None):
        require(result["site"] == receipt["site"] and result["source_installation"] == self.config["installation"]
                and result["capture_operation"] == receipt["operation_id"]
                and result["path"] == receipt["output"] and result["build"] == build,
                "Native capture result does not match the reviewed source/operation/output/build")
        exact_digest(result["sha256"])
        require(isinstance(result["bytes"], int) and result["bytes"] > 0, "Invalid native capture byte count")
        if expected:
            require(result["sha256"] == expected["sha256"] and result["bytes"] == expected["bytes"],
                    "Retained capture bytes differ from the recorded result")
        return result

    def finish_site_operation(self, receipt, timeout, outcome):
        # No writer restart until native maintenance is finished and the
        # exact result (or explicit cancellation) has been durably recorded.
        self.maintenance_idle()
        require(self.active() == receipt["candidate"] and self.configuration_identity() == receipt["configuration"],
                "Protected installation changed during site operation recovery")
        receipt["outcome"] = outcome
        receipt["phase"] = "activation_pending" if receipt["resume_service"] else outcome
        if self.pending.exists():
            write_json(self.pending, receipt)
            os.replace(self.pending, self.last)
            sync_dir(self.root)
        else:
            write_json(self.last, receipt)
        if receipt["resume_service"]:
            self.ensure_unit()
            self.start_owned(receipt["candidate"], timeout)
        receipt["phase"] = outcome
        write_json(self.last, receipt)
        self.report(self.transition_summary(receipt))

    def cancel_site_operation(self, kind, pending, receipt, tree, args, timeout):
        require(pending or (receipt["phase"] == "activation_pending" and receipt.get("outcome") == "cancelled"),
                f"No pending {kind} to cancel")
        if kind == "restore" and receipt.get("outcome") != "cancelled":
            self.maintenance_idle()
            # Only a native observation of the still-empty target
            # permits abandoning intent. Never roll back an import.
            retained = receipt["review"]
            review = json.loads(self.native(tree, *args, "--check-cancel", "--expected-review",
                                            retained["cancellation_digest"], capture=True).stdout)
            require(review["review_digest"] == retained["review_digest"]
                    and review["phase"] == retained["phase"] == "empty"
                    and review["pool_pending_migrations"] == retained["pool_pending_migrations"]
                    and not receipt.get("result"),
                    "Restore has committed or target changed; retry the exact restore, not cancellation")
        self.finish_site_operation(receipt, timeout, "cancelled")

    def verify_site_result(self, kind, pending, receipt, tree, args, path, build, timeout):
        if kind == "capture":
            # A known capture is never recreated if its file is lost.
            observed = json.loads(self.native(tree, "achrix:verify-capture", "--bundle", path,
                "--sha256", receipt["result"]["sha256"], "--json", capture=True).stdout)
            self.check_capture_result(observed, receipt, build, receipt["result"])
        elif pending:
            # At a known restore boundary, re-run the owning exact
            # native verification under the stopped service.
            self.stop()
            observed = json.loads(self.native(tree, *args, "--expected-review",
                receipt["review"]["review_digest"], "--json", capture=True).stdout)
            self.check_restore_result(observed, receipt)
        # Completed restore receipt is historical, not a claim that
        # current target files/bindings still equal the old capture.
        if pending or receipt["phase"] == "activation_pending":
            self.finish_site_operation(receipt, timeout, "verified")
        else:
            require(receipt.get("outcome") == "verified", f"Retained {kind} result is not terminal")
            self.report(self.transition_summary(receipt))

    def site_operation(self, kind, site, path, operation_id, mode, timeout, sha256=None, expected_review=None, prepare_web=None):
        site, operation_id = str(uuid.UUID(site)), str(uuid.UUID(operation_id))
        path = path.absolute()
        require(bool(path.name), "Select a bundle file")
        if kind == "capture":
            # A retained intent must remain reviewable and cancellable even
            # if its output directory was removed during the drain.
            path = path.parent.resolve() / path.name
            require(not path.is_relative_to(self.releases) and path not in
                    (self.pending, self.last, self.config_file, self.current, self.unit_path, self.root / ".host.lock"),
                    "Capture output must not occupy owned host artifact or transition metadata")
            request = {"output": str(path)}
            args = ["achrix:capture-site", "--site", site, "--output", str(path), "--operation-id", operation_id]
        else:
            # Resolve the reviewed bundle without opening it in the adapter.
            # Native admission owns exact byte identity and target admission.
            path = path.resolve()
            request = {"bundle": str(path), "sha256": exact_digest(sha256)}
            args = ["achrix:restore-site", "--site", site, "--bundle", str(path), "--sha256", sha256]
        digest = self.active()
        require(digest is not None, "Install an exact artifact first")
        tree, build = self.release(digest)
        configuration = self.configuration_identity()
        state = self.owned_unit()
        receipt = None
        pending = self.pending.exists()
        activating = self.pending_activation()
        require(not activating or (activating["kind"] == kind and activating["operation_id"] == operation_id),
                self.activation_message(activating) if activating else "")
        if pending:
            receipt = read_transition(self.pending)
            require(receipt.get("kind") == kind, "A different lifecycle transition is pending")
        elif self.last.exists():
            last = read_transition(self.last)
            if last.get("kind") == kind and last["operation_id"] == operation_id:
                receipt = last
        if receipt is not None:
            require(receipt["operation_id"] == operation_id and receipt["site"] == site
                    and all(receipt.get(key) == value for key, value in request.items())
                    and receipt["candidate"] == digest and receipt["configuration"] == configuration,
                    f"{kind.capitalize()} request differs from the exact retained operation; inspect status")
            require(expected_review is None or receipt["review"]["review_digest"] == expected_review,
                    f"{kind.capitalize()} review changed; inspect the retained operation")
            if prepare_web is not None:
                require(receipt.get("web") == prepare_web, "Retained web admission differs")
                return self.transition_summary(receipt)
            if mode in ("plan", "review"):
                preview = {**self.transition_summary(receipt), "review": receipt["review"]}
                self.report(preview)
                if mode == "review":
                    raise HostError("Review the retained operation and repeat with --yes or --cancel")
                return preview
            if mode == "cancel":
                return self.cancel_site_operation(kind, pending, receipt, tree, args, timeout)
            require(receipt.get("outcome") != "cancelled",
                    f"{kind.capitalize()} operation was cancelled; use a new operation")
            if receipt.get("result") is not None:
                return self.verify_site_result(kind, pending, receipt, tree, args, path, build, timeout)
            require(pending, f"Retained {kind} has no verified result; inspect status")
        require(mode != "cancel", f"No exact pending {kind} to cancel")
        if kind == "capture":
            require(path.parent.is_dir(), "Capture output parent directory is missing")
        review = json.loads(self.native(tree, *args, "--plan", capture=True).stdout)
        if kind == "capture":
            require(review["site"] == site and review["source_installation"] == self.config["installation"]
                    and review["capture_operation"] == operation_id and review["output"] == str(path),
                    "Capture source/output changed during review")
            effects = "Capture only the selected site; drain all enrolled installation writers. Resume the previously running owned service. No source retirement or registration."
        else:
            require(review["site"] == site and review["installation"] == self.config["installation"]
                    and review["bundle"] == str(path) and review["sha256"] == sha256,
                    "Restore source/target changed during review")
            effects = "Restore only the selected unregistered independent site; drain all enrolled destination writers. Resume the previously running owned service. No registration, binding change, source retirement or activation of ingress."
        require(configuration == self.configuration_identity(), "Protected configuration changed during review")
        require(expected_review is None or review["review_digest"] == expected_review,
                f"{kind.capitalize()} review changed; inspect the current source and target")
        if receipt is None:
            require(state["ActiveState"] in ("active", "inactive", "failed"),
                    "Owned service is transitioning; inspect status and retry review")
            resume_service = state["ActiveState"] == "active"
            if resume_service:
                require(self.pid_matches(state, digest), "Running service does not match the selected artifact")
            receipt = {"kind": kind, "operation_id": operation_id, "site": site,
                       **request, "candidate": digest, "configuration": configuration,
                       "review": {key: value for key, value in review.items() if key != "retained"},
                       "resume_service": resume_service, "phase": "prepared"}
        else:
            require(receipt["review"]["review_digest"] == review["review_digest"],
                    f"Reviewed {kind} source/target changed; inspect the retained operation")
        preview = {**self.transition_summary(receipt), "review": receipt["review"], "effects": effects}
        self.report(preview)
        if mode == "plan":
            return preview
        require(mode == "apply", f"Review the plan and repeat with --yes to authorize the local {kind}/drain")
        if kind == "capture" and not pending and review.get("retained") is not None:
            observed = review["retained"]
            require(observed["site"] == site and observed["source_installation"] == self.config["installation"]
                    and observed["capture_operation"] == operation_id and observed["path"] == str(path),
                    "Retained capture identity differs")
            self.report({"capture_result": observed, "new_capture": False, "service_changed": False})
            if prepare_web is not None:
                receipt.update({"web": prepare_web, "result": observed, "phase": "verified", "outcome": "verified"})
                write_json(self.last, receipt)
                return {"phase": "verified"}
            return None
        if prepare_web is not None:
            # Reuse the exact native prepared receipt. No drain or native
            # write occurs until the independently owned coordinator runs.
            receipt["web"] = prepare_web
            write_json(self.pending, receipt)
            return self.transition_summary(receipt)
        if not pending:
            write_json(self.pending, receipt)
        self.stop()
        require(configuration == self.configuration_identity(), "Protected configuration changed while draining")
        receipt["phase"] = "capturing" if kind == "capture" else "restoring"
        write_json(self.pending, receipt)
        result = json.loads(self.native(tree, *args, "--expected-review", review["review_digest"], "--json", capture=True).stdout)
        if kind == "capture":
            receipt["result"] = self.check_capture_result(result, receipt, build, receipt.get("result"))
        else:
            receipt["result"] = self.check_restore_result(result, receipt)
        receipt["phase"] = kind + "_verified"
        write_json(self.pending, receipt)
        self.finish_site_operation(receipt, timeout, "verified")

    def move_placement(self, site, operation_id, target_pool, target_media_pool, yes, expected_review):
        """One protected native operation; Control owns durable placement state.

        Do not use the installation-wide offline transition marker for a
        site-scoped move. The existing host lock and maintenance unit
        serialize managed host operations; the native operation owns its
        persistent selected-site fence and exact retry, even after this
        adapter or its systemd invocation has exited.
        """
        require(not self.pending.exists() and not self.pending_activation(),
                "Resume the pending installation transition before placement relocation")
        require(target_pool is not None or target_media_pool is not None,
                "Select at least one placement component to move")
        site, operation_id = str(uuid.UUID(site)), str(uuid.UUID(operation_id))
        if target_pool is not None:
            target_pool = str(uuid.UUID(target_pool))
        if target_media_pool is not None and target_media_pool != "private":
            target_media_pool = str(uuid.UUID(target_media_pool))
        digest = self.active()
        require(digest is not None, "Install an exact artifact first")
        tree, _ = self.release(digest)
        configuration = self.configuration_identity()
        state = self.owned_unit()
        require(state["ActiveState"] in ("active", "inactive", "failed"),
                "Owned service is transitioning; inspect status and retry review")
        if state["ActiveState"] == "active":
            require(self.pid_matches(state, digest), "Running service does not match the selected artifact")
        args = ["achrix:move-site-placement", "--site", site, "--operation-id", operation_id]
        if target_pool is not None:
            args.extend(["--target-pool", target_pool])
        if target_media_pool is not None:
            args.extend(["--target-media-pool", target_media_pool])

        def verified(result):
            move = result["move"]
            require(move["site"] == site and move["operation"] == operation_id
                    and (move["target_pool"] if move["source_pool"] != move["target_pool"] else None) == target_pool
                    and ((move["target_media_pool"] or "private") if move["source_media_epoch"] is not None else None) == target_media_pool,
                    "Native placement receipt differs from the exact selected operation")
            require(exact_digest(result["review_digest"]) == move["review_digest"],
                    "Native placement review digest differs from its operation")
            return result

        plan = verified(json.loads(self.native(tree, *args, "--plan", capture=True).stdout))
        require(configuration == self.configuration_identity() and self.active() == digest,
                "Protected installation changed during placement review")
        review = hashlib.sha256(json.dumps({
            "installation": self.config["installation"], "artifact": digest,
            "configuration": configuration, "native_review": plan["review_digest"],
        }, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        preview = {"artifact": digest, "review_digest": review, "native": plan,
                   "effects": "Move selected site placements under native scoped fencing; do not stop the installation or retire a source."}
        if not yes:
            print(json.dumps(preview, indent=2))
            return preview
        require(expected_review == review, "Placement review changed; inspect --plan and supply its exact --expected-review")
        if plan["phase"] != "committed":
            result = verified(json.loads(self.native(tree, *args, "--expected-review",
                plan["review_digest"], capture=True).stdout))
            require(result["phase"] == "committed" and result["review_digest"] == plan["review_digest"],
                    "Native placement outcome not confirmed; inspect the exact operation")
        else:
            result = plan
        require(configuration == self.configuration_identity() and self.active() == digest,
                "Installation changed during relocation; inspect the exact native operation for its committed outcome")
        preview["native"] = result
        print(json.dumps(preview, indent=2))
        return preview

    def check_restore_result(self, result, receipt):
        require(result["site"] == receipt["site"] and result["installation"] == self.config["installation"]
                and result["source_installation"] == receipt["review"]["source_installation"]
                and result["bundle"] == receipt["bundle"] and result["sha256"] == receipt["sha256"]
                and result["review_digest"] == receipt["review"]["review_digest"],
                "Native restore result does not match the reviewed source/target")
        return result

    def domain_register(self, site, domain, artifact, before, after, raw, check=False, *,
                        management_host=None, preview_host=None):
        """Apply one operator-reviewed addition under the host lock.

        Only the locked native command can promote the staged configuration.
        A failed command may have committed enrollment or the rename. The
        exact protected operator intent supplies the same request on retry.
        """
        hosts = {domain}
        if management_host is not None or preview_host is not None:
            hosts.update((management_host, preview_host))
            require(len(hosts) == 3 and None not in hosts, "Use three distinct hosts for custom Themes")
        require(str(uuid.UUID(site)) == site and uuid.UUID(site).int
                and all(re.fullmatch("[a-z0-9](?:[a-z0-9-]*[a-z0-9])?", label)
                        for host in hosts for label in host.split(".")), "Expected a canonical site UUID and domains")
        require(not os.path.lexists(self.pending) and not self.pending_activation(),
                "Resume the pending transition before domain registration")
        require(self.active() == exact_digest(artifact), "Active artifact changed since domain review")
        tree, build = self.release(artifact)
        live = private_file(self.topology_path)
        owned_dir(live.parent)
        require(live == live.resolve(strict=True) and live.stat().st_nlink == 1,
                "Expected the protected installation topology")
        previous = live.read_bytes()
        revision = hashlib.sha256(previous).hexdigest()
        require(exact_digest(before) != exact_digest(after) and revision in (before, after)
                and hashlib.sha256(raw).hexdigest() == after,
                "Protected topology changed since domain review")
        proposal = json.loads(raw)
        require(isinstance(proposal, dict) and isinstance(proposal.get("sites"), list)
                and proposal["sites"], "Expected a domain installation topology")
        added = proposal["sites"][-1]
        require(added["id"] == site and set(added) == {
                    "id", "data_pool_id", "media_pool_id", "private_root", "publication_root"}
                and hosts.issubset(proposal["trusted_hosts"])
                and all(peer["id"] != site for peer in proposal["sites"][:-1]),
                "Site or domain differs from the reviewed addition")
        activate = False
        if revision == before:
            expected = json.loads(previous)
            if expected.get("control_management_url") is None and proposal.get("control_management_url"):
                expected["control_management_url"] = proposal["control_management_url"]
                activate = True
            expected["sites"].append(added)
            expected["trusted_hosts"] = sorted(set(expected["trusted_hosts"]) | hosts)
            require(proposal == expected, "Domain setup cannot change unrelated topology")
        for key, section in (("data_pool_id", "site_data_pools"), ("media_pool_id", "media_pools")):
            require(any(pool["id"] == added[key] and pool["placement"] == "shared"
                        for pool in proposal[section]), "Domain setup needs existing shared pools")
        for key in ("private_root", "publication_root"):
            path = Path(added[key])
            if not check:
                owned_dir(path)
            require(path == path.resolve(strict=not check) and disjoint(self.root, path)
                    and disjoint(live.parent, path), "Unsafe domain storage layout")
        origin = "https://" + domain
        management = "https://" + (management_host or domain)
        args = ["achrix:register-site", site, "--public-origin", origin,
                "--management-origin", management, "--management-base-path", "/management", "--managed-domain"]
        expected_site = {"id": site, "enabled": True, "public_url": origin + "/",
                         "management_url": management + "/management"}
        if preview_host:
            expected_site["preview_url"] = "https://" + preview_host
            args.extend(("--preview-origin", expected_site["preview_url"]))
        review = {"live": str(live), "before": before, "after": after}
        if check:
            # The native review uses the current operator configuration. The
            # new site's directories need not exist yet. No stage is created.
            review["check"] = raw.decode()
            self.native(tree, *args, topology_file=live, input_text=json.dumps(review), capture=True)
            require(self.active() == artifact and sha(private_file(live)) == revision,
                    "Installation changed during domain review")
            return
        stage = live.with_name(".achrix-domain-" + site)
        interrupted = revision == after or (activate and os.path.lexists(stage) and sha(private_file(stage)) == after)
        state = self.owned_unit()
        require((state["ActiveState"] == "active" and self.listener_matches(state, artifact))
                or (interrupted and state["ActiveState"] in ("failed", "inactive")
                    and state.get("MainPID", "0") == "0"),
                "Expected the owned active service or an interrupted domain restart")

        # Staging beside the live file preserves the native lock directory
        # and atomic rename boundary. Never adopt unrelated or linked files.
        selected = live
        if revision == before:
            selected = stage
            fd = os.open(selected, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
            with os.fdopen(fd, "r+b") as stream:
                meta = os.fstat(fd)
                require(stat.S_ISREG(meta.st_mode) and meta.st_uid == os.getuid()
                        and stat.S_IMODE(meta.st_mode) == 0o600 and meta.st_nlink == 1,
                        "Unsafe domain staging file")
                retained = stream.read(len(raw) + 1)
                require(raw.startswith(retained), "Domain staging file differs from the reviewed addition")
                stream.write(raw[len(retained):])
                stream.flush()
                os.fsync(fd)
            sync_dir(live.parent)
        try:
            if activate:
                # A process with the old Control routing table must not
                # publish a conflicting route between admission and restart.
                args.append("--activate-control")
                self.stop()
            self.native(tree, *args, topology_file=selected, input_text=json.dumps(review), capture=True)
            require(sha(private_file(live)) == after, "Native domain topology publication was not confirmed")
            plan = self.native_plan(tree, build)
            require(expected_site in plan["registered_sites"],
                    "Native domain registration was not confirmed")
            require(self.active() == artifact and sha(private_file(live)) == after,
                    "Installation changed before domain restart")
        except BaseException as exc:
            if activate and self.active() == artifact and sha(private_file(live)) in (before, after):
                self.start_owned(artifact, 30)
                # Only this explicit pre-registration refusal permits a new
                # Control path. Ambiguous failures retain their exact stage.
                if (isinstance(exc, ControlRouteConflict) and sha(private_file(live)) == before
                        and os.path.samestat(meta, private_file(stage).stat()) and sha(stage) == after):
                    stage.unlink()
                    sync_dir(live.parent)
            raise
        self.start_owned(artifact, 30, restart=True)
        require(self.active() == artifact and sha(private_file(live)) == after,
                "Installation changed during domain restart")

    def domain_admin(self, artifact, control_url):
        """A separate interactive operation. The native command owns credentials."""
        require(not os.path.lexists(self.pending) and not self.pending_activation()
                and self.active() == exact_digest(artifact), "Expected the reviewed active installation")
        tree, _ = self.release(artifact)
        require(self.topology().get("control_management_url") == control_url,
                "Control address changed since review")
        self.native(tree, "achrix:bootstrap-admin", "control", "--managed-control-url", control_url,
                    interactive=True)
        require(self.active() == artifact and self.topology().get("control_management_url") == control_url,
                "Installation changed during Control administrator setup")

    def setup(self, site=None, public_url=None, management_url=None, preview_origin=None):
        require(not self.pending.exists() and not self.pending_activation(),
                "Resume the pending transition before setup")
        digest = self.active()
        require(digest is not None, "Install an exact artifact first")
        tree, _ = self.release(digest)
        args = ["achrix:setup"]
        for key, value in (("--site", site), ("--public-url", public_url),
                           ("--management-url", management_url), ("--preview-origin", preview_origin)):
            if value is not None:
                args.extend((key, value))
        self.native(tree, *args, interactive=True)

    def diagnostics(self, site=None, summary=False):
        digest = self.active()
        require(digest is not None, "Install an exact artifact first")
        tree, build = self.release(digest)
        args = ["achrix:status", *(["--site", site] if site else [])]
        if not summary:
            self.native(tree, *args)
            return
        result = json.loads(self.native(tree, *args, "--summary-json", capture=True).stdout)
        require(result["installation"] == self.config["installation"] and result["build"] == build,
                "Native status differs from selected installation/build")
        return result

    def connection_policy(self, artifact, request):
        """Change only the reviewed managed suffix under the native lifecycle lock."""
        require(not os.path.lexists(self.pending) and not self.pending_activation()
                and self.active() == exact_digest(artifact), "Expected the reviewed active installation")
        self.maintenance_idle()
        self.release(artifact)
        live = private_file(self.environment)
        owned_dir(live.parent)
        require(live == live.resolve(strict=True) == Path(request["environment"]) and live.stat().st_nlink == 1,
                "Expected the protected managed environment")
        raw = live.read_bytes()
        revision = hashlib.sha256(raw).hexdigest()
        before, after = exact_digest(request["before"]), exact_digest(request["after"])
        restore = request["restore"] is True
        require(before != after and (revision == before or restore and revision == after),
                "Protected environment changed since review")
        base, _ = terminal.split_connection_environment(raw)
        values = request["values"]
        proposed = terminal.connection_environment(base, values)
        require(hashlib.sha256(proposed).hexdigest() == after, "Expected only the reviewed HTTPS settings")

        def running_with_settings():
            state = self.owned_unit()
            if state["ActiveState"] != "active" or not self.listener_matches(state, artifact):
                return False
            entries = (Path("/proc") / state["MainPID"] / "environ").read_bytes().split(b"\0")
            return all(f"{name}={values[key]}".encode() in entries
                       for key, name in terminal.CONNECTION_KEYS.items())

        state = self.owned_unit()
        require((state["ActiveState"] == "active" and self.pid_matches(state, artifact))
                or (restore and state["ActiveState"] in ("failed", "inactive", "activating")
                    and state.get("MainPID", "0") == "0"),
                "Expected the owned service or an interrupted policy restart")
        require(self.active() == artifact and sha(private_file(live)) == revision,
                "Installation changed before the policy restart")
        if revision != after or os.path.lexists(live.parent / native_scratch(self.root)[0].name):
            write_atomic(live, proposed, lock_root=self.root)
        if restore and revision == after and running_with_settings():
            self.health(artifact, 30)
        else:
            self.start_owned(artifact, 30, restart=True)
        require(self.active() == artifact and sha(private_file(live)) == after and running_with_settings(),
                "Could not verify the live HTTPS policies after restart")

    def restart(self, timeout):
        require(not self.pending.exists() and not self.pending_activation(),
                "A transition is pending; resume it instead of restarting")
        digest = self.active()
        require(digest is not None, "No managed artifact is installed")
        self.release(digest)
        self.owned_unit()
        self.start_owned(digest, timeout, restart=True)
        print("Verified restart and local service health")

    def check_first_apply(self, expected):
        # Full uninstall only. A failed migration may make a fresh SQL plan impossible.
        pending = os.path.lexists(self.pending)
        path = self.pending if pending else self.last
        require(pending != os.path.lexists(self.last) and not os.path.lexists(self.staging),
                "Conflicting first-use lifecycle work")
        record = read_transition(path)
        plan = record.get("plan", {})
        digest = record.get("candidate")
        phase = record.get("phase")
        active = self.active()
        require(sha(path) == expected and record["kind"] == "apply" and "web" not in record
                and "previous" in record and record["previous"] is None
                and record.get("configuration") == self.configuration_identity()
                and record.get("selected_release", {}).get("sha256") == digest
                and plan.get("installation") == self.config["installation"]
                and plan.get("registered_sites") == [] and plan.get("configured_sites") == 1
                and [t["scope"] for t in plan.get("targets", [])] == ["control"]
                and ((pending and phase in ("prepared", "migrating") and active is None)
                     or (pending and phase == "switching" and active in (None, digest))
                     or (phase == "activation_pending" and active == digest))
                and {p.name for p in self.releases.iterdir()} == {digest}
                and plan.get("build") == self.release(digest, verify=False)[1]
                and read_json(self.releases / digest / "receipt.json").get("selected_release") == record["selected_release"],
                "Reconcile ambiguous first-use apply before uninstall")

    def removal_receipt(self, *, first_apply=None):
        staging = self.recover_stage(preview=True)
        if first_apply is not None:
            self.check_first_apply(first_apply)
        else:
            activation = self.pending_activation()
            require(not activation, self.activation_message(activation) if activation else "")
        retired = self.root / ".removing-releases"
        if self.pending.exists() and first_apply is None:
            receipt = read_transition(self.pending)
            require(receipt.get("kind") == "remove", "A different lifecycle transition is pending; reconcile its recovery state first")
        else:
            require(not retired.exists() and not retired.is_symlink(),
                    "Unrecognized retained removal stage; inspect it before removal")
            slots = {}
            inventories = {}
            # Preflight every owned release before stopping any service.
            for slot in self.releases.iterdir():
                if staging and slot.name == staging["name"]:
                    continue
                self.release(slot.name)
                meta = slot.stat()
                slots[slot.name] = [meta.st_dev, meta.st_ino]
                inventories[slot.name] = release_inventory(slot)
            receipt = {"kind": "remove", "candidate": self.active(), "slots": slots,
                       "inventories": inventories, "staging": staging, "phase": "prepared"}
            if first_apply is not None:
                receipt["first_apply"] = first_apply
        return receipt

    def remaining_slots(self, receipt):
        slots = receipt.get("slots")
        phase = receipt.get("phase")
        inventories = receipt.get("inventories")
        require(isinstance(slots, dict) and isinstance(inventories, dict) and inventories.keys() == slots.keys()
                and phase in ("prepared", "removing", "removed"),
                "Invalid removal receipt")
        for digest, identity in slots.items():
            exact_digest(digest)
            require(isinstance(identity, list) and len(identity) == 2
                    and all(type(value) is int and value >= 0 for value in identity),
                    "Invalid removal slot identity")
        retired = self.root / ".removing-releases"
        remaining = {}
        for directory in (self.releases, retired):
            if directory == retired:
                if not os.path.lexists(retired):
                    continue
                require(phase == "removing", "Unexpected removal stage")
                owned_dir(retired)
            for slot in directory.iterdir():
                require(slot.name in slots and slot.name not in remaining and phase != "removed",
                        "Unexpected release during removal")
                owned_dir(slot)
                meta = slot.stat()
                require([meta.st_dev, meta.st_ino] == slots[slot.name],
                        "Owned release identity changed during removal")
                if directory == self.releases:
                    self.release(slot.name)
                check_release_inventory(slot, inventories[slot.name], detached=directory == retired)
                remaining[slot.name] = slots[slot.name]
        require(phase != "prepared" or remaining == slots, "Missing release before removal")
        return remaining

    def removal_plan(self, reviewed_slots=None, *, first_apply=None):
        self.owned_unit()
        receipt = self.removal_receipt(first_apply=first_apply)
        remaining = self.remaining_slots(receipt) if self.pending.exists() else receipt["slots"]
        if reviewed_slots is not None:
            staged = receipt.get("staging")
            if staged and staged["name"] in reviewed_slots:
                require(reviewed_slots.pop(staged["name"]) == staged["identity"], "Staging identity changed")
            require(remaining == reviewed_slots, "Native releases differ from reviewed inventory")
        preview = {"installation": self.config["installation"], "unit": self.unit,
                   "phase": receipt["phase"], "candidate": receipt["candidate"],
                   "owned_artifacts": sorted(remaining),
                   "effects": "Remove owned executable releases and service; retain all configuration, keys, databases, storage and site roots. No purge."}
        preview["review_digest"] = hashlib.sha256(json.dumps(
            {"receipt": receipt, "remaining": remaining, "configuration": self.configuration_identity()},
            sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        return preview

    def remove(self, yes, expected_review=None, *, first_apply=None):
        require(yes, "Ordinary removal retains all configuration/data; repeat with --yes")
        require(first_apply is None or expected_review is not None, "Review first-use uninstall before removal")
        receipt = self.removal_receipt(first_apply=first_apply)
        if expected_review is not None:
            require(self.removal_plan(first_apply=first_apply)["review_digest"] == expected_review,
                    "Removal review changed; inspect the current plan")
        self.recover_stage()
        retired = self.root / ".removing-releases"
        if first_apply is not None:
            # Reverse the activation rename first. A crash leaves either the
            # exact pending apply or a resumable remove, never both receipts.
            if self.last.exists():
                os.replace(self.last, self.pending)
                sync_dir(self.root)
            write_json(self.pending, receipt)
        elif self.pending.exists():
            self.remaining_slots(receipt)
        else:
            write_json(self.pending, receipt)
        # The same pending-operation condition prevents accidental restart.
        state = self.stop()
        if state["LoadState"] != "not-found":
            systemctl("disable", *(["--quiet"] if self.human else []), self.unit)
        self.unit_path.unlink(missing_ok=True)
        systemctl("daemon-reload")
        require(unit_state(self.unit)["LoadState"] == "not-found", "Service removal was not confirmed")
        if self.active():
            self.current.unlink()
            sync_dir(self.root)
        receipt["phase"] = "removing"
        write_json(self.pending, receipt)
        retired.mkdir(mode=0o700, exist_ok=True)
        owned_dir(retired)
        require(set(p.name for p in self.releases.iterdir()) <= set(receipt["slots"])
                and set(p.name for p in retired.iterdir()) <= set(receipt["slots"]),
                "Unknown material appeared during removal; retained unchanged")
        for digest, identity in receipt["slots"].items():
            exact_digest(digest)
            slot, stage = self.releases / digest, retired / digest
            if slot.exists() or slot.is_symlink():
                self.release(digest)
                meta = slot.stat()
                require([meta.st_dev, meta.st_ino] == identity and not stage.exists() and not stage.is_symlink(),
                        "Owned release identity changed during removal")
                os.rename(slot, stage)
                sync_dir(self.releases)
                sync_dir(retired)
            if stage.exists() or stage.is_symlink():
                owned_dir(stage)
                meta = stage.stat()
                require([meta.st_dev, meta.st_ino] == identity, "Removal stage identity changed")
                # Validate the entire surviving subset before deleting even one
                # entry. Postorder removal never sweeps up unlisted children.
                entries = check_release_inventory(stage, receipt["inventories"][digest], detached=True)
                for name, identity in entries.items():
                    path = stage / name
                    if stat.S_ISDIR(identity[2]):
                        path.rmdir()
                    else:
                        path.unlink()
                stage.rmdir()
                sync_dir(retired)
        retired.rmdir()
        receipt["phase"] = "removed"
        write_json(self.pending, receipt)
        os.replace(self.pending, self.last)
        sync_dir(self.root)
        print("Removed verified executable releases and owned service; retained host configuration, storage, topology, keys, databases and site roots")


def release_module():
    return artifact_check.release_source


def selected_artifact(archive, digest, receipt):
    if receipt is None:
        require(archive is not None and digest is not None,
                "Choose --artifact and --sha256, or a trusted local --release-receipt")
        return archive, exact_digest(digest), None
    require(digest is None, "Choose either --sha256 or --release-receipt")
    selection = release_module().read_receipt(receipt)
    return archive if archive is not None else receipt.parent / selection.name, selection.sha256, selection


def probe_host(timeout):
    """Observe local capabilities only; never install, start or alter them."""
    def observe(args):
        executable = shutil.which(args[0])
        if executable is None:
            return {"state": "missing"}
        try:
            completed = subprocess.run([executable, *args[1:]], text=True, capture_output=True,
                                       timeout=timeout, check=False)
        except (OSError, subprocess.TimeoutExpired) as exc:
            return {"state": "unknown", "path": executable, "diagnostic": type(exc).__name__}
        return {"state": "observed" if completed.returncode == 0 else "nonzero",
                "path": executable, "exit_code": completed.returncode,
                "output": (completed.stdout + completed.stderr).strip()}
    try:
        libc = os.confstr("CS_GNU_LIBC_VERSION")
    except (OSError, ValueError, AttributeError):
        libc = None
    tools = {name: observe([name, "--version"]) for name in ("psql", "pg_dump", "pg_restore", "tar", "systemd-run")}
    tools["nginx"] = observe(["nginx", "-v"])
    manager = observe(["systemctl", "--user", "show", "--property=Version", "--value"])
    manager["state_observation"] = observe(["systemctl", "--user", "is-system-running"])
    linger = observe(["loginctl", "show-user", str(os.getuid()), "--property=Linger", "--value"])
    return {
        "platform": {"system": platform.system(), "architecture": platform.machine(), "libc": libc,
                     "python": platform.python_version()},
        "user_manager": manager, "linger": linger, "tools": tools,
        "qualification": "Read-only host discovery. A visible executable or running manager does not prove database ownership, native compatibility, boot persistence, ingress, panel support or authority.",
    }


class WebOperations:
    """Optional, locally enrolled typed tasks; never a browser command API.

    The existing unprivileged installation owner supplies all resource paths
    and exact principals. The browser supplies only task/operation UUIDs and
    the reviewed digest. Accepted intent is the native lifecycle receipt.
    """

    def __init__(self, install):
        self.install = install
        self.file = install.root / "web-operations.json"
        self.unit = install.unit.removesuffix(".service") + "-web-operation.service"

    def tasks(self, principal, context_site):
        if not self.file.exists():
            return []
        config = read_json(private_file(self.file))
        require(set(config) == {"installation", "tasks"} and
                config["installation"] == self.install.config["installation"],
                "Invalid protected web operation configuration")
        require(isinstance(config["tasks"], list), "Invalid protected task inventory")
        result, seen = [], set()
        configured = {str(uuid.UUID(site["id"])) for site in self.install.topology().get("sites", [])}
        for task in config["tasks"]:
            kind = task.get("kind")
            fields = {"id", "kind", "principal", "context_site"}
            fields |= {"receipt"} if kind == "update" else {"directory"} if kind == "capture" else {"target_site", "bundle", "sha256"} if kind == "restore" else set()
            require(kind in ("update", "capture", "restore") and set(task) == fields,
                    "Invalid protected typed task")
            identity = str(uuid.UUID(task["id"]))
            require(identity == task["id"] and identity not in seen, "Duplicate or invalid task UUID")
            seen.add(identity)
            owner = task["principal"]
            require(set(owner) == {"scope", "account", "credential"} and
                    isinstance(owner["account"], int) and owner["account"] > 0 and
                    str(uuid.UUID(owner["credential"])) == owner["credential"],
                    "Invalid exact principal in protected task")
            scope = owner["scope"]
            require(isinstance(scope, str), "Invalid principal scope")
            require(scope == "control" or
                    (scope.startswith("site:") and scope[5:] in configured),
                    "Invalid principal scope in protected task")
            require(task["context_site"] in configured, "Task context is not a configured site")
            if kind == "restore":
                require(task["target_site"] in configured and task["target_site"] != task["context_site"],
                        "Restore target must be a different configured independent site")
                exact_digest(task["sha256"])
            if owner == principal and task["context_site"] == context_site:
                result.append(task)
        return result

    def latest(self):
        for path in (self.install.pending, self.install.last):
            if path.exists():
                try:
                    return read_transition(path)
                except (FileNotFoundError, HostError):
                    if path.exists() or path.is_symlink():
                        raise
        return None

    def worker_active(self):
        state = unit_state(self.unit)
        return state["ActiveState"] in ("active", "activating", "reloading", "deactivating")

    @staticmethod
    def matches(receipt, principal, task, operation=None):
        web = receipt.get("web", {}) if receipt else {}
        return (web.get("principal") == principal and web.get("task") == task["id"]
                and web.get("context_site") == task["context_site"]
                and (operation is None or web.get("operation_id") == operation))

    @staticmethod
    def review_scope(kind, site, artifact, native, previous=None):
        # The owning native plan is the source of truth for the effect.
        # Project only operator-relevant identity, never physical paths,
        # database connection information or raw protected receipts.
        value = {"artifact": artifact}
        if kind == "update":
            build = native["build"]
            value.update({"site": None, "previous_artifact": previous,
                          "candidate_version": build["version"],
                          "candidate_source": build.get("source_commit"),
                          "registered_sites": len(native["registered_sites"]),
                          "pending_migrations": sum(len(t["pending"]) for t in native["targets"])})
        elif kind == "capture":
            value.update({"site": site, "public_address": native["public_address"],
                          "management_address": native["management_address"]})
        else:
            value.update({"site": site, "source_installation": native["source_installation"],
                          "bundle_sha256": native["sha256"],
                          "public_address": native["source_public_address"],
                          "management_address": native["source_management_address"]})
        return value

    def project(self, receipt, principal, tasks):
        if not receipt or not any(self.matches(receipt, principal, task) for task in tasks):
            return None
        result = self.install.transition_summary(receipt)
        kind = "update" if result["kind"] == "apply" else result["kind"]
        return {
            "kind": kind, "phase": result["phase"], "outcome": result.get("outcome"),
            **self.review_scope(kind, result.get("site"), result["artifact"],
                                receipt["plan"] if kind == "update" else receipt["review"],
                                receipt.get("previous")),
            "installation": self.install.config["installation"],
            "drains_installation": True,
            "operation_id": receipt["web"]["operation_id"], "task": receipt["web"]["task"]}

    def status(self, principal, context_site, stable):
        tasks = self.tasks(principal, context_site)
        if not tasks:
            return None
        observed = self.install.observe(stable)
        receipt = self.latest()
        busy = not stable or self.worker_active()
        local_health = None
        if not busy and observed["artifact"]:
            try:
                self.install.health(observed["artifact"], 0)
                local_health = True
            except HostError:
                local_health = False
        return {"installation": observed["installation"],
                "service_state": observed["service_state"],
                "artifact": observed["artifact"],
                "running_exact_artifact": observed["running_exact_artifact"],
                "owned_loopback_listener": observed["owned_loopback_listener"],
                "local_health_verified": local_health,
                "busy": busy,
                "recovery_required": bool(self.install.pending.exists() or
                                          (receipt and receipt.get("phase") == "activation_pending")),
                "tasks": [{"id": task["id"], "kind": task["kind"],
                           "target_site": None if task["kind"] == "update" else task.get("target_site", task["context_site"])} for task in tasks],
                "latest": self.project(receipt, principal, tasks)}

    def selected(self, principal, context_site, task_id):
        tasks = self.tasks(principal, context_site)
        task = next((item for item in tasks if item["id"] == task_id), None)
        if task is None:
            raise WebDenied("Web operation not enrolled for the current principal/site")
        return task

    def arguments(self, task, operation):
        kind = task["kind"]
        if kind == "update":
            receipt = Path(task["receipt"])
            require(receipt.is_absolute(), "Configure an absolute trusted release receipt")
            private_file(receipt)
            archive, digest, release = selected_artifact(None, None, receipt)
            return (archive, digest, release)
        if kind == "capture":
            directory = Path(task["directory"])
            require(directory.is_absolute(), "Configure an absolute protected capture directory")
            owned_dir(directory)
            require(stat.S_IMODE(directory.stat().st_mode) & 0o077 == 0,
                    "Capture directory must be private to the installation owner")
            return (task["context_site"], directory.resolve() / (operation + ".zip"), None)
        bundle = Path(task["bundle"])
        require(bundle.is_absolute(), "Configure an absolute trusted restore bundle")
        private_file(bundle)
        return (task["target_site"], bundle, exact_digest(task["sha256"]))

    def review(self, principal, context_site, task_id, operation):
        task = self.selected(principal, context_site, task_id)
        receipt = self.latest()
        recovering = bool(self.install.pending.exists() or self.install.pending_activation())
        require(not self.worker_active(), "Installation operation is already running; refresh status")
        if recovering:
            require(self.matches(receipt, principal, task, operation),
                    "A different retained operation requires protected recovery")
            preview = self.project(receipt, principal, [task])
            preview["review_digest"] = self.review_digest(task, receipt)
            return preview, None, None
        if self.matches(receipt, principal, task, operation):
            require(receipt["phase"] in ("verified", "cancelled"), "Inspect the exact retained outcome")
            return self.project(receipt, principal, [task]), None, None
        args = self.arguments(task, operation)
        # Existing native previews contain private physical identities/paths.
        # Keep the original protected diagnostics local; project only the
        # exact reviewed identities and consequences needed by this operator.
        with redirect_stdout(io.StringIO()):
            if task["kind"] == "update":
                archive, digest, release = args
                native = self.install.apply(archive, digest, False, 30, True, release)
                candidate = digest
                scope = self.review_scope("update", None, candidate, native["native_plan"], native["active_artifact"])
            else:
                target, path, digest = args
                native = self.install.site_operation(task["kind"], target, path, operation, "plan", 30, digest)
                scope = self.review_scope(task["kind"], target, native["artifact"], native["review"])
        preview = {"kind": task["kind"], "phase": "review_required", "task": task["id"],
                   "operation_id": operation, **scope,
                   "installation": self.install.config["installation"],
                   "drains_installation": True}
        preview["review_digest"] = self.review_digest(task, {"native": native, "operation": operation})
        return preview, native, args

    def review_digest(self, task, reviewed):
        return hashlib.sha256(json.dumps(
            {"task": task, "review": reviewed, "configuration": self.install.configuration_identity()},
            sort_keys=True, separators=(",", ":")).encode()).hexdigest()

    def dispatch(self, principal, context_site, task_id, operation, expected):
        preview, native, args = self.review(principal, context_site, task_id, operation)
        if preview["phase"] in ("verified", "cancelled"):
            return preview
        require(preview["review_digest"] == exact_digest(expected),
                "Web operation review changed; review the current target again")
        task = self.selected(principal, context_site, task_id)
        if native is not None:
            require(self.review_digest(task, {"native": native, "operation": operation}) == expected,
                    "Protected task changed since review")
            meta = {"principal": principal, "context_site": context_site,
                    "task": task_id, "operation_id": operation}
            with redirect_stdout(io.StringIO()):
                if task["kind"] == "update":
                    archive, digest, release = args
                    # The admitted staged tree owns the exact retained build,
                    # not a mutable browser path or network response.
                    meta["archive"] = str(archive)
                    state = self.install.apply(archive, digest, True, 30, False, release,
                                               native["review_digest"], prepare_web=meta)
                else:
                    site, path, digest = args
                    state = self.install.site_operation(task["kind"], site, path, operation, "apply", 30,
                        digest, native["review"]["review_digest"], prepare_web=meta)
            if state["phase"] == "verified":
                return {**preview, "phase": "verified"}
        # The exact accepted intent is durable before independent execution.
        # A failed launch leaves the existing prepared receipt for reentry.
        receipt = self.latest()
        require(self.matches(receipt, principal, task, operation), "Web intent was not retained")
        run(["systemd-run", "--user", "--quiet", "--no-block", "--collect", "--expand-environment=no",
             f"--unit={self.unit}", "--property=Type=exec",
             f"--property=EnvironmentFile={self.install.environment}",
             sys.executable, str(Path(__file__).resolve()), "--root", self.install.root,
             "web-run", "--operation-id", operation])
        return {**preview, "phase": "in_progress"}

    def resume(self, operation):
        receipt = self.latest()
        require(receipt and receipt.get("web", {}).get("operation_id") == operation,
                "Exact accepted web intent is missing")
        require(receipt["phase"] not in ("verified", "cancelled"),
                "Retained web operation is already terminal")
        require(receipt["configuration"] == self.install.configuration_identity(),
                "Protected installation changed; use protected recovery")
        kind = receipt["kind"]
        if kind == "apply":
            self.install.apply(Path(receipt["web"]["archive"]), receipt["candidate"], True, 30)
        elif kind in ("capture", "restore"):
            path = Path(receipt["output" if kind == "capture" else "bundle"])
            self.install.site_operation(kind, receipt["site"], path, receipt["operation_id"], "apply", 30,
                                        receipt.get("sha256"), receipt["review"]["review_digest"])
        else:
            raise HostError("Unsupported retained web operation")


class ReturnToMenu(Exception):
    pass


def version_order(value):
    # A release tag can advance while the compiled Cargo version stays fixed.
    match = re.fullmatch(r"v?(\d+)\.(\d+)\.(\d+)(?:-([A-Za-z0-9.-]+))?(?:\+[A-Za-z0-9.-]+)?", value)
    require(match, "Cannot establish release order. Review the exact release using a local receipt.")
    pre = match[4]
    parts = tuple((0, int(x)) if x.isdecimal() else (1, x) for x in pre.split(".")) if pre else ()
    return tuple(map(int, match.groups()[:3])), pre is None, parts


class OperatorMenu:
    """Keyboard-first protected terminal over the same installation owner.

    No new persistent state or execution path: review and apply acquire the
    existing host lock independently; the owning operation rechecks the review.
    """

    def __init__(self, install, site=None):
        self.install = install
        self.install.human = True
        self.site = str(uuid.UUID(site)) if site else None
        self.inputs = {}
        self.operation_ids = {}
        self.observed = {}

    def call(self, function):
        with self.install.locked():
            self.install.load()
            return function()

    def observation(self):
        with self.install.observation_lock() as stable:
            self.install.load()
            self.observed = self.install.observe(stable)
        return self.observed

    def choose_site(self):
        configured = self.call(lambda: [str(uuid.UUID(x["id"])) for x in self.install.topology().get("sites", [])])
        if self.site not in configured:
            self.site = configured[0] if len(configured) == 1 else None
        if not configured:
            print("No sites configured. Prepare the protected topology first.")
            return
        labels = {}
        if self.observed.get("artifact"):
            try:
                sites = self.call(lambda: self.install.diagnostics(summary=True))["sites"]
                labels = {item["id"]: terminal.safe_text(item["management_address"]) for item in sites}
            except (HostError, OSError, ValueError, KeyError, TypeError):
                pass
        for index, site in enumerate(configured, 1):
            label = labels.get(site, f"Configured site {index}")
            print(f"  {index}. {label}" + (" (selected)" if site == self.site else ""))
        answer = self.choice("Site number (:details for IDs, Enter to keep / back): ",
                             [str(i) for i in range(1, len(configured) + 1)], configured)
        if answer:
            self.site = configured[int(answer) - 1]

    def selected_site(self):
        if self.site is None:
            self.choose_site()
        if self.site is None:
            raise ReturnToMenu()
        return self.site

    @staticmethod
    def choice(prompt, choices, details=None):
        while True:
            answer = input(terminal.style(prompt, "choice")).strip().lower()
            if answer in (":back", ":cancel"):
                raise ReturnToMenu()
            if answer == ":details" and details is not None:
                terminal.show_details(details)
                continue
            if not answer or answer in choices:
                return answer
            print(terminal.style("Choose one of the listed tasks.", "warning"))

    def field(self, name, label, *, digest=False, output=False, staged=False):
        prior = self.inputs.get(name)
        while True:
            prompt = label + (f" [{terminal.brief(prior)}]" if prior else "") + " (:back to return): "
            answer = input(terminal.style(prompt, "choice"))
            if answer.strip() == ":back" and digest:
                return None
            if answer.strip() in (":back", ":cancel"):
                raise ReturnToMenu()
            value = answer or prior
            try:
                require(value and value.strip(), "Enter a value or use :back.")
                if digest:
                    value = exact_digest(value.strip())
                else:
                    path = Path(value)
                    if output:
                        require(path.parent.is_dir() and not path.is_dir(), "Enter a capture file path in an existing directory.")
                    elif not staged:
                        require(path.is_file(), "Choose an existing file.")
            except (HostError, OSError, ValueError) as exc:
                print(terminal.style(terminal.diagnostic(exc), "warning"))
                continue
            self.inputs[name] = value
            return value

    def confirm(self, prompt, details=None):
        answer = terminal.confirmation_answer(prompt, details=details)
        if answer in (":back", ":cancel"):
            raise ReturnToMenu()
        return answer in ("y", "yes")

    def home(self):
        terminal.heading("AChrix / Management")
        try:
            with self.install.observation_lock() as stable:
                self.install.load()
                observed = self.install.observe(stable)
                self.observed = observed
                terminal.show_status(observed)
                health = "not verified"
                if stable and observed.get("owned_loopback_listener"):
                    try:
                        self.install.health(observed["artifact"], 0)
                        health = "verified (local only)"
                    except HostError:
                        pass
                print(terminal.style(f"Local health: {health}", "ok" if health.startswith("verified") else "warning"))
                configured = [str(uuid.UUID(x["id"])) for x in self.install.topology().get("sites", [])]
                if self.site not in configured:
                    self.site = configured[0] if len(configured) == 1 else None
                print(f"Sites: {len(configured)}  |  Selected: {configured.index(self.site) + 1 if self.site else 'none'}")
                address = "not observed"
                if stable and observed.get("artifact") and self.site:
                    try:
                        summary = self.install.diagnostics(self.site, summary=True)
                        selected = next((site for site in summary["sites"] if site["id"] == self.site), None)
                        if selected:
                            address = selected["management_address"] + ("" if selected["enabled"] else " (disabled)")
                        else:
                            address = "not registered"
                    except (HostError, OSError, ValueError, KeyError, TypeError):
                        pass
                print(terminal.style("Management address: " + terminal.safe_text(address), "heading"))
        except (HostError, OSError, ValueError, KeyError, TypeError) as exc:
            self.observed = {}
            print(terminal.style("[ACTION] Status unavailable: " + terminal.diagnostic(exc), "warning"))
        tasks = ("Setup / continue setup", "Select site", "Status & diagnostics", "Update / install",
                 "Capture / restore / transfer", "Restart service", "Remove application (retain data and recovery)")
        for number, task in enumerate(tasks, 1):
            print(terminal.style(f"  {number}. ", "choice") + task)
        print(terminal.style("  0. Exit", "choice"))

    def update(self):
        choice = self.choice(
            "1. Trusted local release receipt\n2. Local artifact and digest\n"
            "3. Check for updates (official GitHub releases)\n"
            "4. Resume pending update or review a staged release offline\n"
            "Choose an update source (Enter to return): ", ("1", "2", "3", "4"))
        if choice == "3":
            return self.check_updates()
        if choice == "4":
            return self.resume_update()
        if not choice:
            return
        if choice == "1":
            while True:
                receipt = Path(self.field("update_receipt", "Trusted release receipt"))
                try:
                    archive, digest, release = selected_artifact(None, None, receipt)
                    break
                except (ValueError, KeyError, TypeError, OSError) as exc:
                    print(terminal.style(terminal.diagnostic(exc), "warning"))
        else:
            # A staged digest remains resumable without the original archive.
            while True:
                archive = Path(self.field("update_artifact", "Trusted local artifact", staged=True))
                digest = self.field("update_digest", "Expected SHA256", digest=True)
                if digest is None:
                    continue
                if (self.install.releases / digest).exists() or archive.is_file():
                    break
                print("No staged release for this digest. Choose an existing artifact file.")
            release = None
        self.review_update(archive, digest, release)

    def review_update(self, archive, digest, release, start=None):
        def apply(approved=False, review=None):
            if archive is None:
                require((self.install.releases / digest).is_dir(), "Staged build disappeared. Review status again.")
            if start is not None:
                self.check_start(start, self.install.observe())
            return self.install.apply(archive, digest, approved, 30, not approved, release, review)

        terminal.heading("Review update / installation")
        preview = self.call(apply)
        if start is not None:
            require(preview["active_artifact"] == start["artifact"] and preview["candidate_artifact"] == digest,
                    "Update preview changed. Check for updates again.")
        print("Back up all sites first. Protected ingress requires separate review after updating.")
        if self.confirm("Apply this update and restart the service?", preview):
            self.call(lambda: apply(True, preview["review_digest"]))
            print("Reopen management to check ingress, then verify sign-in and published pages.")
        elif preview.get("retained_transition"):
            print("Apply declined. Use option 4 to resume the pending update.")
        elif preview["active_artifact"] != digest:
            print("Apply declined. Use option 4 to review the staged release offline.")
        elif release is not None:
            print("Apply declined. Use option 1 to select the trusted release receipt again.")
        else:
            print("Apply declined. Use option 2 to enter the local artifact and digest again.")

    def resume_update(self):
        def inventory():
            pending = (read_transition(self.install.pending) if self.install.pending.exists()
                       else self.install.pending_activation())
            if pending:
                require(pending["kind"] == "apply", "Resume the other retained operation first. Check status.")
                return [(pending["candidate"], pending.get("selected_release"), "pending")]
            active = self.install.active()
            slots = []
            for slot in sorted(self.install.releases.iterdir()):
                if slot.name != active and re.fullmatch(terminal.DIGEST, slot.name):
                    _, build = self.install.release(slot.name, verify=False)
                    slots.append((slot.name, self.install.active_release_locator(slot.name, build), build["version"]))
            return slots

        slots = self.call(inventory)
        if not slots:
            print("No pending update or other staged release. Use Check for updates or select a local file.")
            return
        print("Offline recovery can select an older local build. Verify the exact identity and database compatibility.")
        for index, (_, record, version) in enumerate(slots, 1):
            print(f"  {index}. {terminal.brief((record or {}).get('tag', version))}")
        choice = self.choice("Review release number (:details for identities, Enter to return): ",
                             [str(i + 1) for i in range(len(slots))],
                             [record or {"artifact": digest} for digest, record, _ in slots])
        if choice:
            digest, record, _ = slots[int(choice) - 1]
            self.review_update(None, digest, terminal.selection_record(record) if record else None)

    @staticmethod
    def check_start(start, current):
        require(current["operation_lock"] == "idle", "Lifecycle busy. Retry when the operation finishes.")
        require(not current.get("pending_transition") and
                (current.get("last_transition") or {}).get("phase") != "activation_pending",
                "Resume the pending operation first. For an update use option 4 offline.")
        require(current.get("artifact"), "No active build. Use local installation or retained reinstall.")
        require(all(current.get(key) == start.get(key) for key in
                    ("installation", "artifact", "build", "active_release")),
                "Active installation changed. Check for updates again.")

    def check_updates(self):
        require(os.getuid() == os.geteuid() != 0, "Check for updates as the non-root runtime account.")
        start = self.observation()
        self.check_start(start, start)
        target = terminal.host_target()
        build = start["build"]
        require(build["target"] == target, "Active build differs from the native host target.")
        current = start.get("active_release")
        if current:
            retained = terminal.selection_record(current)
            terminal.verify_build(build, retained)
            require(retained.sha256 == start["artifact"], "Active release identity changed. Inspect status.")
            channel = retained.channel
        else:
            print("No official channel recorded. The local build may be newer than a published release.")
            answer = self.choice("1. Stable (full releases)  2. Development (prereleases)  Enter to cancel: ", ("1", "2"))
            if not answer:
                return
            channel = "stable" if answer == "1" else "development"
        label = "Stable (full releases)" if channel == "stable" else "Development (prereleases)"
        print(f"Checking {label} on GitHub / {terminal.REPOSITORY} for {terminal.build_label(start)}…", flush=True)
        github = terminal.GitHub(terminal.DEFAULT_NETWORK_TIMEOUT)
        candidate = terminal.resolve(github, channel, None, target)
        latest = self.observation()
        self.check_start(start, latest)
        if candidate.sha256 == start["artifact"]:
            terminal.verify_build(build, candidate)
            if latest.get("running_exact_artifact") and latest.get("service_state") == "active":
                print("Already running this build. No download or service change.")
            else:
                print("Already installed. Running version not verified. Check Status & diagnostics before restarting.")
            return
        print(f"Available: {terminal.brief(candidate.tag)}"
              f"  |  Download: {candidate.size:,} bytes")
        if channel == "stable":
            require(version_order(candidate.tag)[1] and version_order(candidate.version)[1],
                    "Stable metadata identifies a prerelease. Verify the official publication before retrying.")
        require(version_order(candidate.version) >= version_order(build["version"]),
                "Published build is older. Keeping the installed version.")
        if current:
            require(version_order(candidate.tag) > version_order(retained.tag),
                    "Published tag is not newer. Keeping the installed release.")
        elif candidate.version == build["version"]:
            print("Same version, different package. Without a recorded tag the release order is unknown.")
        details = {"installed": current or build, "available": candidate.record()}
        if not self.confirm("Download and verify this release for review (no service change)", details):
            return
        print("Downloading and verifying…", flush=True)
        parent = UPDATE_PARENT
        info = parent.lstat()
        require(stat.S_ISDIR(info.st_mode) and info.st_uid in (0, os.getuid()) and
                (not info.st_mode & 0o022 or info.st_mode & stat.S_ISVTX),
                "Check ownership and sticky permissions on /var/tmp before downloading.")
        with tempfile.TemporaryDirectory(prefix="achrix-update-", dir=parent) as tmp:
            directory = Path(tmp).resolve()
            require(disjoint(directory, self.install.root) and disjoint(directory, terminal.RUNTIME_HOME)
                    and disjoint(directory, terminal.INSTALLER_STATE.parent), "Choose a separate private download area.")
            result = terminal.fetch(github, candidate, directory)
            self.review_update(Path(result["artifact"]), candidate.sha256, candidate, start)

    def transfer(self):
        choice = self.choice("1. Capture site  2. Restore independent site  (Enter to return): ", ("1", "2"))
        if choice not in ("1", "2"):
            return
        kind = "capture" if choice == "1" else "restore"
        observed = self.observation()
        retained = observed.get("pending_transition") or observed.get("last_transition")
        recovering = (retained and retained.get("kind") == kind and
                      (observed.get("pending_transition") or retained["phase"] == "activation_pending"))
        if recovering:
            terminal.heading("Retained operation")
            print(f"{kind.capitalize()} / {terminal.brief(retained['phase'])}")
            if not self.confirm("Review the exact retained operation", retained):
                return
            site, operation = retained["site"], retained["operation_id"]
            path = Path(retained["output" if kind == "capture" else "bundle"])
            digest = retained.get("sha256") if kind == "restore" else None
        else:
            site = self.selected_site()
            digest = None
            while True:
                label = "Private capture output" if kind == "capture" else "Trusted capture bundle"
                path = Path(self.field(f"{kind}:{site}:path", label, output=kind == "capture")).absolute()
                if kind == "capture":
                    break
                digest = self.field(f"{kind}:{site}:sha", "Expected bundle SHA256", digest=True)
                if digest:
                    break
            key = (kind, site, str(path), digest)
            operation = self.operation_ids.setdefault(key, str(uuid.uuid4()))
        self.site = site
        preview = self.call(lambda: self.install.site_operation(kind, site, path, operation, "plan", 30, digest))
        native = preview["review"]
        review = native["review_digest"]
        prefix = "" if kind == "capture" else "source_"
        terminal.heading("Review site " + kind)
        print("Website: " + terminal.safe_text(native[prefix + "public_address"]))
        print("Management: " + terminal.safe_text(native[prefix + "management_address"]))
        print("Bundle: " + terminal.brief(path))
        if kind == "restore":
            print(f"Destination: {terminal.brief(native['private_root'])}  |  Pending pool migrations: {len(native['pool_pending_migrations'])}")
        print(terminal.brief(preview.get("effects", "Resume the retained site operation and reconcile service activation.")))
        answer = self.choice("Apply / resume [a]" + (" or cancel retained intent [c]" if recovering else "")
                             + " (Enter to return): ", ("a", "c") if recovering else ("a",))
        if answer == "a" and self.confirm("Apply the exact reviewed site operation (drains the installation)", preview):
            self.call(lambda: self.install.site_operation(kind, site, path, operation, "apply", 30, digest, review))
            self.operation_ids.pop((kind, site, str(path), digest), None)
        elif answer == "c" and recovering and self.confirm("Cancel only if the native retained state permits it", preview):
            self.call(lambda: self.install.site_operation(kind, site, path, operation, "cancel", 30, digest, review))

    def run(self):
        print("Protected local operator. Direct CLI commands remain available. Enter 0 to exit. Use :back or :cancel to leave a task.")
        while True:
            try:
                self.home()
                choice = input(terminal.style("Choose task: ", "choice")).strip()
                if choice in ("0", ":back", ":cancel"):
                    return
                if choice == "1":
                    site = self.selected_site()
                    self.call(lambda: self.install.setup(site))
                elif choice == "2":
                    self.choose_site()
                elif choice == "3":
                    observed = self.observation()
                    terminal.show_status(observed)
                    print("Running exact build: " + ("yes" if observed.get("running_exact_artifact") else "not verified"))
                    print("Owned local listener: " + ("yes" if observed.get("owned_loopback_listener") else "not verified"))
                    if self.choice("Enter to return or :details for diagnostics: ", (":details",)):
                        terminal.show_details(observed)
                        if observed.get("artifact"):
                            self.call(lambda: self.install.diagnostics(self.site))
                elif choice == "4":
                    self.update()
                elif choice == "5":
                    self.transfer()
                elif choice == "6":
                    def restart_review():
                        self.install.owned_unit()
                        return (self.install.active(), self.install.configuration_identity())
                    identity = self.call(restart_review)
                    require(identity[0] is not None, "No managed artifact is installed")
                    print("Restart the application for all sites. Management will briefly go offline.")
                    if self.confirm("Restart this exact owned service", {"unit": self.install.unit, "artifact": identity[0]}):
                        def restart():
                            require(restart_review() == identity, "Active installation changed; review again")
                            self.install.restart(30)
                        self.call(restart)
                elif choice == "7":
                    preview = self.call(self.install.removal_plan)
                    terminal.heading("Review application removal")
                    print(f"Executable releases: {len(preview.get('owned_artifacts', []))}. " + terminal.brief(preview["effects"]))
                    print("All sites lose application service. Reinstall a compatible release to resume.")
                    if self.confirm("Remove the reviewed owned artifacts from this installation", preview):
                        self.call(lambda: self.install.remove(True, preview["review_digest"]))
                elif choice:
                    print("Choose one of the listed tasks.")
            except ReturnToMenu:
                print("Returned to management. No further changes requested.")
            except EOFError:
                print("\nTerminal input ended. Inspect retained status before retrying any unconfirmed operation.")
                return
            except KeyboardInterrupt:
                print("\nInterrupted. Inspect the retained operation and actual service before retrying. Update option 4 reopens staged releases offline.")
            except http.client.HTTPException:
                print("Official release transfer interrupted. Check connectivity and retry, or use a local receipt.")
            except (HostError, OSError, ValueError, KeyError, TypeError, tarfile.TarError, AttributeError) as exc:
                print(terminal.style("[FAILED] Operation not confirmed: " + terminal.diagnostic(exc), "error"))
                print("Review Status & diagnostics before retrying. For staged or pending updates use option 4 offline.")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, help="dedicated protected artifact/state directory (not needed for probe)")
    sub = parser.add_subparsers(dest="command", required=True)
    probe = sub.add_parser("probe")
    probe.add_argument("--timeout", type=float, default=10, help="per-command observation timeout in seconds")
    configure = sub.add_parser("configure")
    configure.add_argument("--topology", type=Path, required=True)
    configure.add_argument("--environment", type=Path, required=True)
    configure.add_argument("--port", type=int, required=True)
    configure.add_argument("--health-host", default="127.0.0.1")
    first_port = sub.add_parser("first-port", help="review or resume a first-use backend port change")
    first_port.add_argument("--sha256", required=True)
    first_port.add_argument("--previous-port", type=int, required=True)
    first_port.add_argument("--port", type=int, required=True)
    first_port.add_argument("--yes", action="store_true")
    first_port.add_argument("--expected-review")
    for name in ("plan", "apply"):
        operation = sub.add_parser(name)
        operation.add_argument("--artifact", type=Path)
        identity = operation.add_mutually_exclusive_group(required=True)
        identity.add_argument("--sha256")
        identity.add_argument("--release-receipt", type=Path,
                              help="operator-trusted receipt from official release-source fetch")
        if name == "apply":
            operation.add_argument("--human", action="store_true", help="show a readable review")
            operation.add_argument("--yes", action="store_true")
            operation.add_argument("--expected-review", help="exact digest returned by the reviewed plan")
            operation.add_argument("--health-timeout", type=float, default=30)
    sub.add_parser("status")
    for name in ("web-status", "web-review", "web-dispatch"):
        web = sub.add_parser(name)
        web.add_argument("--scope", required=True)
        web.add_argument("--account", type=int, required=True)
        web.add_argument("--credential", required=True)
        web.add_argument("--site", required=True)
        if name != "web-status":
            web.add_argument("--task", required=True)
            web.add_argument("--operation-id", required=True)
        if name == "web-dispatch":
            web.add_argument("--expected-review", required=True)
    worker = sub.add_parser("web-run")
    worker.add_argument("--operation-id", required=True)
    menu = sub.add_parser("menu", help="protected task-oriented terminal")
    menu.add_argument("--site")
    for kind in ("capture", "restore"):
        operation = sub.add_parser(kind)
        operation.add_argument("--site", required=True)
        if kind == "capture":
            operation.add_argument("--output", type=Path, required=True)
        else:
            operation.add_argument("--bundle", type=Path, required=True)
            operation.add_argument("--sha256", required=True)
        operation.add_argument("--operation-id", required=True)
        operation.add_argument("--expected-review")
        mode = operation.add_mutually_exclusive_group()
        mode.add_argument("--plan", action="store_true")
        mode.add_argument("--yes", action="store_true")
        mode.add_argument("--cancel", action="store_true")
        operation.add_argument("--health-timeout", type=float, default=30)
    move = sub.add_parser("move-placement", help="protected selected-site DB and/or Media relocation")
    move.add_argument("--site", required=True)
    move.add_argument("--operation-id", required=True)
    move.add_argument("--target-pool")
    move.add_argument("--target-media-pool")
    move.add_argument("--expected-review")
    move_mode = move.add_mutually_exclusive_group()
    move_mode.add_argument("--plan", action="store_true")
    move_mode.add_argument("--yes", action="store_true")
    sub.add_parser("stop")
    policy = sub.add_parser("connection-policy", help="apply the operator-reviewed HTTPS policies")
    policy.add_argument("--artifact", required=True)
    restart = sub.add_parser("restart")
    restart.add_argument("--health-timeout", type=float, default=30)
    admin = sub.add_parser("domain-admin", allow_abbrev=False)
    admin.add_argument("--artifact", required=True)
    admin.add_argument("--control-url", required=True)
    register = sub.add_parser("domain-register", allow_abbrev=False)
    register.add_argument("--check", action="store_true")
    for name in ("site", "domain", "artifact"):
        register.add_argument("--" + name, required=True)
    register.add_argument("--management-host")
    register.add_argument("--preview-host")
    setup = sub.add_parser("setup")
    setup.add_argument("--site")
    setup.add_argument("--public-url")
    setup.add_argument("--management-url")
    setup.add_argument("--preview-origin")
    diagnostics = sub.add_parser("diagnostics")
    diagnostics.add_argument("--site")
    diagnostics.add_argument("--summary-json", action="store_true")
    remove = sub.add_parser("remove")
    remove.add_argument("--yes", action="store_true")
    args = parser.parse_args()
    try:
        if args.command == "probe":
            require(0 < args.timeout < float("inf"), "Choose a positive finite observation timeout")
            print(json.dumps(probe_host(args.timeout), indent=2))
            return
        require(args.root is not None, "Select the dedicated protected installation --root")
        root = args.root.absolute()
        require(not root.is_symlink(), "Host root must not be a symbolic link")
        if args.command == "configure":
            root.mkdir(mode=0o700, parents=True, exist_ok=True)
        root = root.resolve(strict=True)
        install = Installation(root)
        install.human = getattr(args, "human", False)
        if args.command in ("menu", "setup", "domain-admin"):
            require(sys.stdin.isatty() and sys.stdout.isatty(), "Use a visible interactive terminal for this task")
        if args.command == "menu":
            OperatorMenu(install, args.site).run()
            return
        if args.command in ("status", "web-status"):
            with install.observation_lock() as stable:
                install.load()
                if args.command == "status":
                    install.status(stable)
                else:
                    principal = {"scope": args.scope, "account": args.account,
                                 "credential": str(uuid.UUID(args.credential))}
                    print(json.dumps(WebOperations(install).status(principal, str(uuid.UUID(args.site)), stable)))
            return
        lock = install.observation_lock() if args.command in ("web-review", "web-dispatch") else install.locked()
        with lock as stable:
            if args.command in ("web-review", "web-dispatch"):
                require(stable, "Installation operation is busy; refresh status")
            if args.command == "configure":
                require(1 <= args.port <= 65535, "Choose a valid TCP listening port")
                require(args.health_host and not any(ord(c) <= 32 or ord(c) == 127 for c in args.health_host),
                        "Choose a valid trusted health Host header")
                install.configure(args.topology.absolute(), args.environment.absolute(), args.port, args.health_host)
                return
            install.load()
            if args.command in ("apply", "restart", "capture", "restore"):
                require(args.health_timeout > 0 and args.health_timeout < float("inf"), "Health observation timeout must be positive and finite")
            if args.command in ("web-review", "web-dispatch", "web-run"):
                web = WebOperations(install)
                operation = str(uuid.UUID(args.operation_id))
                if args.command == "web-run":
                    web.resume(operation)
                else:
                    principal = {"scope": args.scope, "account": args.account,
                                 "credential": str(uuid.UUID(args.credential))}
                    site, task = str(uuid.UUID(args.site)), str(uuid.UUID(args.task))
                    result = web.review(principal, site, task, operation)[0] if args.command == "web-review" else web.dispatch(
                        principal, site, task, operation, args.expected_review)
                    print(json.dumps(result))
            elif args.command == "first-port":
                install.first_port(args.sha256, args.previous_port, args.port,
                                   yes=args.yes, expected_review=args.expected_review)
            elif args.command in ("plan", "apply"):
                archive, digest, release = selected_artifact(args.artifact, args.sha256, args.release_receipt)
                install.apply(archive, digest, getattr(args, "yes", False),
                              getattr(args, "health_timeout", 30), args.command == "plan", release,
                              getattr(args, "expected_review", None))
            elif args.command == "domain-register":
                review = json.load(sys.stdin.buffer)
                require(isinstance(review, dict) and set(review) == {"before", "after", "topology"}
                        and all(isinstance(item, str) for item in review.values()),
                        "Expected the reviewed domain configuration on standard input")
                install.domain_register(args.site, args.domain, args.artifact, review["before"], review["after"],
                                        review["topology"].encode(), check=args.check,
                                        management_host=args.management_host, preview_host=args.preview_host)
            elif args.command == "domain-admin":
                install.domain_admin(args.artifact, args.control_url)
            elif args.command == "setup":
                install.setup(args.site, args.public_url, args.management_url, args.preview_origin)
            elif args.command == "diagnostics":
                result = install.diagnostics(args.site, args.summary_json)
                if args.summary_json:
                    print(json.dumps(result))
            elif args.command in ("capture", "restore"):
                mode = "plan" if args.plan else "cancel" if args.cancel else "apply" if args.yes else "review"
                install.site_operation(args.command, args.site,
                    args.output if args.command == "capture" else args.bundle,
                    args.operation_id, mode, args.health_timeout,
                    getattr(args, "sha256", None), args.expected_review)
            elif args.command == "move-placement":
                install.move_placement(args.site, args.operation_id, args.target_pool,
                                       args.target_media_pool, args.yes, args.expected_review)
            elif args.command == "connection-policy":
                install.connection_policy(args.artifact, json.load(sys.stdin.buffer))
            elif args.command == "restart":
                install.restart(args.health_timeout)
            elif args.command == "stop":
                install.stop()
                print("Owned service stopped")
            elif args.command == "remove":
                install.remove(args.yes)
    except WebDenied as exc:
        print(f"AChrix: {exc}", file=sys.stderr)
        raise SystemExit(3)
    except (HostError, OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
        raise SystemExit(f"Host lifecycle: {terminal.diagnostic(exc)}") from None


if __name__ == "__main__":
    main()
