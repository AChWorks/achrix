#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Capability-driven first-use prerequisite planning for the native host adapter.

Inspection is read-only. The installer must review the actual native package
transaction before applying it, then re-observe the requested capabilities.
This is not a distro upgrader or a database/proxy replacement mechanism.
"""
from dataclasses import dataclass, asdict
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


class PrerequisiteError(ValueError):
    pass


@dataclass(frozen=True)
class Capability:
    name: str
    state: str
    detail: str
    package: str | None = None


def observe(argv, *, timeout=10):
    try:
        env = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin"} if argv[0] in ("apt-get", "dpkg-query") else os.environ
        result = subprocess.run(argv, text=True, capture_output=True, timeout=timeout,
                                check=False, env={**env, "LC_ALL": "C"})
    except FileNotFoundError:
        return "missing", ""
    except (OSError, subprocess.TimeoutExpired) as exc:
        return "unknown", type(exc).__name__
    return ("available" if result.returncode == 0 else "unusable",
            (result.stdout + result.stderr).strip())


def command_capability(name, argv, package=None, required_text=None, *, observer=observe):
    state, detail = observer(argv)
    if state == "available" and required_text is not None and required_text not in detail:
        state = "incompatible"
    # Do not treat a failed/unknown probe as proof that reinstalling is useful.
    return Capability(name, state, detail.splitlines()[0] if detail else state, package)


def apt_manager():
    return shutil.which("apt-get") is not None and shutil.which("dpkg-query") is not None


def local_clusters(*, observer=observe):
    state, output = observer(["pg_lsclusters", "--no-header"])
    if state != "available":
        return state, []
    clusters = []
    for line in output.splitlines():
        fields = line.split()
        if len(fields) < 5 or not fields[2].isdigit():
            raise PrerequisiteError("Cannot interpret the observed PostgreSQL cluster inventory")
        clusters.append({"version": fields[0], "name": fields[1], "port": int(fields[2]),
                         "status": fields[3], "owner": fields[4]})
    return state, clusters


def discover(database="local", ingress="external", *, observer=observe, manager=None):
    if database not in ("local", "remote") or ingress not in ("local", "external", "direct"):
        raise PrerequisiteError("Select a database and ingress profile")
    apt = apt_manager() if manager is None else manager
    caps = []
    def check(name, argv, package=None, required_text=None):
        caps.append(command_capability(name, argv, package if apt else None, required_text,
                                       observer=observer))
    check("systemd user service launcher", ["systemd-run", "--help"], "systemd",
          "--expand-environment")
    check("systemd user manager controls", ["loginctl", "--version"], "systemd")
    check("systemd service controls", ["systemctl", "--version"], "systemd")
    check("runtime account creation", ["useradd", "--help"], "passwd")
    check("runtime account execution", ["runuser", "--version"], "util-linux")
    check("native capture archive tool", ["tar", "--version"], "tar")
    for tool in ("psql", "pg_dump", "pg_restore"):
        check(tool, [tool, "--version"], "postgresql-client")
    clusters = []
    if database == "local":
        state, clusters = local_clusters(observer=observer)
        if state == "missing":
            # A provider outside Debian's native cluster manager may already
            # exist. Offer explicit pre-provisioned/remote DB selection rather
            # than infer that installing another server is always safe.
            caps.append(Capability("local PostgreSQL cluster discovery", "missing",
                                   "No native cluster inventory; select a compatible existing DB or provision a local cluster",
                                   "postgresql" if apt else None))
        elif state != "available":
            caps.append(Capability("local PostgreSQL cluster discovery", state,
                                   "Cannot observe the native cluster inventory"))
        elif not clusters:
            caps.append(Capability("local PostgreSQL cluster", "unconfigured",
                                   "Cluster manager is available but no cluster is configured"))
        else:
            caps.append(Capability("local PostgreSQL cluster discovery", "available",
                                   f"{len(clusters)} observed cluster(s); select and test the actual target"))
    if ingress == "direct":
        check("TLS certificate verification", ["openssl", "version"], "openssl")
        check("Nginx executable", ["nginx", "-v"], "nginx")
        if apt and caps[-1].state == "missing":
            # The clean native-package path needs both the server and its
            # public adapter module. For an existing server, do not infer
            # missing njs from a package name or install a second server.
            caps.append(Capability("native HTTP njs module", "missing",
                                   "Needed with newly provisioned native Nginx; test actual module loading after install",
                                   "libnginx-mod-http-js"))
        # Existing modules still require an actual profile config test.
        # Package/file presence alone is not proof of loaded compatibility.
    packages = sorted({c.package for c in caps if c.package and c.state == "missing"})
    # Debian's native server metapackage already depends on the matching
    # client tools. Avoid installing a redundant client metapackage.
    if "postgresql" in packages and "postgresql-client" in packages:
        packages.remove("postgresql-client")
    updates = sorted({c.package for c in caps if c.package and c.state == "incompatible"} - set(packages))
    unresolved = [c.name for c in caps if c.state != "available"
                  and not (c.package and c.state in ("missing", "incompatible"))]
    return {"package_manager": "apt" if apt else None,
            "database": database, "ingress": ingress,
            "capabilities": [asdict(c) for c in caps],
            "clusters": clusters, "install": packages, "update_candidates": updates,
            "unresolved": unresolved,
            "note": "Package candidates are not an approved transaction; inspect real dependencies, test database/ingress and re-observe capabilities before use."}


def transaction(packages, *, observer=None):
    packages = sorted(set(packages))
    if not packages:
        return {"packages": [], "install": [], "upgrade": [], "remove": [], "summary": ""}
    if any(p not in {"systemd", "passwd", "util-linux", "tar", "postgresql-client",
                     "postgresql", "openssl", "nginx", "libnginx-mod-http-js",
                     "python3-certbot-nginx", "dbus-user-session"} for p in packages):
        raise ValueError("Invalid native package name")
    if "dbus-user-session" not in packages:
        return _simulate(packages, observer)
    if packages != ["dbus-user-session"]:
        raise ValueError("Review user bus recovery separately")

    # Debian builds the user socket and daemon together. Only use an exact
    # version from configured native packages, never a caller's APT selector.
    state, inventory = (observer or observe)([
        "dpkg-query", "-W", "-f=${Package} ${Status} ${Version}\n", "dbus*"])
    if state != "available" or not inventory.strip():
        raise ValueError("Cannot verify installed D-Bus packages; inspect dpkg before retry")
    version = None
    for line in inventory.splitlines():
        fields = line.split()
        if not fields or not fields[0].startswith("dbus") or len(fields) < 4:
            raise ValueError("Cannot interpret D-Bus package inventory; inspect dpkg before retry")
        if fields[0] not in ("dbus-daemon", "dbus-user-session"):
            continue
        if fields[1:4] in (["deinstall", "ok", "config-files"], ["unknown", "ok", "not-installed"]):
            continue
        if (len(fields) != 5 or fields[1] not in ("install", "hold") or fields[2:4] != ["ok", "installed"]
                or not re.fullmatch(r"(?:[0-9]+:)?[0-9][A-Za-z0-9.+~-]*", fields[4])):
            raise ValueError("Uncertain D-Bus package state; inspect dpkg before retry")
        if fields[0] == "dbus-user-session":
            raise ValueError("User session package already installed; inspect missing user units before retry")
        if version is not None:
            raise ValueError("Ambiguous installed D-Bus daemon; inspect dpkg before retry")
        version = fields[4]

    requests = [packages]
    if version:
        requests.insert(0, [f"dbus-user-session={version}"])
    candidates = []
    for request in requests:
        try:
            plan = _simulate(request, observer)
        except PrerequisiteError:
            continue
        if plan["remove"] or "dbus-user-session" in plan["install"]:
            if not plan["remove"] and not plan["upgrade"]:
                return plan
            candidates.append(plan)
    if not candidates:
        raise PrerequisiteError("No installable user bus transaction without removals; inspect APT dependencies")
    return min(candidates, key=lambda plan: (bool(plan["remove"]), len(plan["upgrade"]), len(plan["install"])))


def _simulate(packages, observer):
    argv = ["apt-get", "-s", "install", "--no-install-recommends", *packages]
    # Dependency solving is not a short capability probe. Let the native
    # read-only simulation finish (or be interrupted by the operator) rather
    # than interpreting a slow host as stale or unavailable package indexes.
    state, text = observe(argv, timeout=None) if observer is None else observer(argv)
    if state != "available":
        raise PrerequisiteError("Native APT simulation failed; inspect package indexes/dependency availability")
    changes = {"packages": packages, "install": [], "upgrade": [], "remove": [], "summary": text}
    configurations = []
    for line in text.splitlines():
        match = re.match(r"^(Inst|Remv|Purg|Conf) (\S+)(?: \[([^]]+)\])?", line)
        if match:
            action, name, installed = match.groups()
            if not re.fullmatch(r"[a-z0-9][a-z0-9.+:-]*", name):
                raise ValueError("Unexpected APT package name. Check repository metadata.")
            if action == "Conf":
                configurations.append(name)
                continue
            changes["remove" if action != "Inst" else "upgrade" if installed else "install"].append(name)
    installed = set(changes["install"] + changes["upgrade"])
    changes["configure"] = [name for name in dict.fromkeys(configurations) if name not in installed]
    return changes


def main():
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database", choices=("local", "remote"), default="local")
    parser.add_argument("--ingress", choices=("local", "external", "direct"), default="external")
    args = parser.parse_args()
    try:
        print(json.dumps(discover(args.database, args.ingress), indent=2))
    except PrerequisiteError as exc:
        raise SystemExit(f"AChrix prerequisites: {exc}") from None


if __name__ == "__main__":
    main()
