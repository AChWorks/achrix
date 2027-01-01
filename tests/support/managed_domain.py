# SPDX-License-Identifier: MPL-2.0
"""Disposable shared PostgreSQL domain expansion. Only OS service management is substituted."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import uuid
from unittest.mock import patch

app, resource = map(Path, sys.argv[1:])
assert os.environ["ACHRIX_TEST_POSTGRES"] == "1"
root = resource.parent / "domain-install"
root.mkdir(mode=0o700)
scripts = Path(__file__).resolve().parents[2] / "scripts"


def load(name):
    spec = importlib.util.spec_from_file_location(name, scripts / (name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


host = load("install-host")
lifecycle = load("host-lifecycle")
host.HOME = home = root / "runtime-user"
home.mkdir(mode=0o700)
config = home / "config"
config.mkdir(mode=0o700)
live = config / "topology.json"
env = dict(os.environ, ACHRIX_TOPOLOGY_FILE=str(live))
state = dict(installation=str(uuid.uuid4()), site=str(uuid.uuid4()), public_url="https://first.test",
             management_url="https://first.test/management", ingress="direct")
origin = host.initial_topology(state, json.loads(resource.read_text()))
state["media_pool_id"] = origin["media_pools"][0]["id"]
live.write_bytes(host.topology_bytes(origin))
for location in (*host.site_paths(state, state["site"]), home / "media"):
    location.mkdir(parents=True, mode=0o700)


def invoke(*args, data=None, **settings):
    call = subprocess.run([str(app), *args], input=data, text=True, capture_output=True,
                          env=dict(env, **settings))
    if call.returncode:
        raise RuntimeError(f"{args[0]} failed: " + ("Control route conflict" if "Control route conflict" in call.stderr else "native error"))
    return call


def native_preview(account, command, *, capture):
    assert capture and command[0] == app
    return invoke(*command[1:]).stdout


with patch.object(host, "user_run", native_preview):
    for label, canonical in (("faß.example", "xn--fa-hia.example"), ("وبلاگ.example", "xn--mgbb8fo23c.example")):
        for value in (label, canonical):
            assert host.domain_name(value, None, app.parent / "scripts/host-lifecycle.py") == canonical


for scope in ("control", "site-pool:" + origin["site_data_pools"][0]["id"]):
    invoke("migrate", "--force", ACHRIX_MIGRATION_TARGET=scope)
invoke("achrix:register-site", state["site"], "--public-origin", state["public_url"],
       "--management-origin", state["public_url"], "--management-base-path", "/management")
artifact = "a" * 64
build = json.loads(invoke("--build-info").stdout)
restart = []


class Fixture(lifecycle.Installation):
    def active(self):
        return artifact

    def release(self, digest, verify=True):
        assert digest == artifact
        return app.parent, build

    def owned_unit(self):
        return {"ActiveState": "active"}

    def listener_matches(self, unit, digest):
        return digest == artifact

    def stop(self):
        return {"ActiveState": "inactive", "MainPID": "0"}

    def start_owned(self, digest, timeout, restart=False):
        assert digest == artifact
        globals()["restart"].append(digest)

    def native(self, tree, *args, topology_file=None, input_text=None, **opts):
        return invoke(*args, data=input_text, ACHRIX_TOPOLOGY_FILE=str(topology_file or live))


install = Fixture(home / "runtime")
install.config = {"topology": str(live), "installation": state["installation"]}
install.root.mkdir(mode=0o700)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def propose(domain, route='/control', **profile):
    before = live.read_bytes()
    request = {"site": str(uuid.uuid4()), "domain": domain, "before": sha(before)}
    if not json.loads(before).get("control_management_url"):
        request.update(new_control=True, control_url="https://first.test" + route)
    request.update(profile)
    raw = host.domain_topology(state, request, before)
    return request["site"], domain, artifact, sha(before), sha(raw), raw


with install.locked():
    try:
        install.domain_register(*propose("second.test", "/management"), check=True)
    except RuntimeError as failure:
        assert "Control route conflict" in str(failure)
    else:
        raise AssertionError("Control cannot replace site management")
    args = propose("second.test")
    install.domain_register(*args, check=True)
    assert not restart and sha(live.read_bytes()) == args[3]
    for location in host.site_paths(state, args[0]):
        location.mkdir(parents=True, mode=0o700)
    with patch.object(install, "start_owned", side_effect=InterruptedError):
        try:
            install.domain_register(*args)
        except InterruptedError:
            pass
        else:
            raise AssertionError("Expected interrupted activation")
    assert live.read_bytes() == args[-1]
    install.domain_register(*args)
    assert restart == [artifact]
    records = install.native_plan(app.parent, build)["registered_sites"]
    assert {row["id"] for row in records} == {state["site"], args[0]}
    assert not live.with_name(".achrix-domain-" + args[0]).exists()
    duplicate = propose("first.test")
    for location in host.site_paths(state, duplicate[0]):
        location.mkdir(parents=True, mode=0o700)
    try:
        install.domain_register(*duplicate)
    except RuntimeError as failure:
        assert "achrix:register-site" in str(failure)
    else:
        raise AssertionError("Duplicate domain must not be registered")
    assert live.read_bytes() == args[-1] and restart == [artifact]
    assert install.native_plan(app.parent, build)["registered_sites"] == records
    print("PASS: managed domain, original site retained, interrupted restart and exact retry, duplicate refused")

    profile = dict(management_host="admin.third.test", preview_host="preview.third.test")
    custom = propose("third.test", **profile)
    assert set(json.loads(custom[-1])["trusted_hosts"]) >= {"third.test", *profile.values()}
    install.domain_register(*custom, check=True, **profile)
    assert sha(live.read_bytes()) == custom[3]
    for location in host.site_paths(state, custom[0]):
        location.mkdir(parents=True, mode=0o700)
    install.domain_register(*custom, **profile)
    install.domain_register(*custom, **profile)
    added = install.native_plan(app.parent, build)["registered_sites"]
    assert [r for r in added if r["id"] != custom[0]] == records
    assert next(r for r in added if r["id"] == custom[0]) == {
        "id": custom[0], "enabled": True, "public_url": "https://third.test/",
        "management_url": "https://admin.third.test/management", "preview_url": "https://preview.third.test"}
    for name in ("admin.third.test", "preview.third.test"):
        try:
            install.domain_register(*propose(name), check=True)
        except RuntimeError as failure:
            assert "achrix:register-site" in str(failure)
        else:
            raise AssertionError("Managed domain must not take another site's reserved hostname")
    assert live.read_bytes() == custom[-1]
    assert install.native_plan(app.parent, build)["registered_sites"] == added
    print("PASS: isolated managed Theme domain, exact replay, sibling preservation and exclusive hosts")
