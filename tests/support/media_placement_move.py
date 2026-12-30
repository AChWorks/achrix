#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Exercise populated placement changes through the actual protected command."""
import hashlib
import json
import os
import pathlib
import stat
import subprocess
import sys
import tempfile
import uuid
from urllib.parse import urlsplit

app, prefix = sys.argv[1:3]
mode = sys.argv[3:]
assert mode in ([], ["compatible-capture"], ["managed"])
assert os.environ["ACHRIX_TEST_POSTGRES"] == "1"
assert os.environ["ACHRIX_TEST_MIXED"] == "1"
assert prefix.startswith("achrixt_")
topology = json.loads(pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_text())
base = pathlib.Path(os.environ["FIXTURE_DIR"])
a, b = os.environ["SITE_A"], os.environ["SITE_B"]
c, d = (item["id"] for item in topology["sites"][2:])
bindings = {item["id"]: item for item in topology["sites"]}
pools = {item["id"]: item for item in topology["media_pools"]}
shared, dedicated, fresh_dedicated, fresh_shared = pools
dbs = {item["id"]: urlsplit(item["database_url"]).path.lstrip("/") for item in topology["site_data_pools"]}
combined = topology["site_data_pools"][-1]["id"]
control = prefix + "_mixed_control"


def sql(database, statement):
    assert database.startswith(prefix + "_")
    return subprocess.check_output(
        ["psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-d", database, "-c", statement],
        text=True, timeout=30
    ).strip()


def assignment(site):
    return json.loads(sql(control, f"""SELECT jsonb_build_array(s.data_pool_id,s.data_epoch,m.pool_id,m.epoch)
        FROM sites s JOIN site_media_placements m ON m.site_id=s.id WHERE s.id='{site}'"""))


def snapshot(database, site):
    tables = sql(database, "SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relkind='r' AND c.relforcerowsecurity ORDER BY c.relname").splitlines()
    assert len(tables) >= 20
    return {table: sql(database, f"""SELECT count(*)||':'||md5(coalesce(string_agg(to_jsonb(r)::text,E'\\n' ORDER BY to_jsonb(r)::text COLLATE "C"),'')) FROM public."{table}" r WHERE site_id='{site}'""") for table in tables}


def root(site, pool):
    if pool is None:
        return pathlib.Path(bindings[site]["private_root"])
    return pathlib.Path(pools[pool]["root"]) / "sites" / site


def inventory(path, media=False, exact=False):
    result, links = {}, {}
    for entry in sorted(path.rglob("*")):
        name = str(entry.relative_to(path))
        component = name.split("/")[0] in ("media", ".achrix-media.lock")
        if media != component and media:
            continue
        if not media and component and not exact:
            continue
        item = entry.lstat()
        mode = stat.S_IMODE(item.st_mode)
        if entry.is_symlink():
            value = ("link", os.readlink(entry))
        elif entry.is_file():
            inode = (item.st_dev, item.st_ino)
            value = ("file", hashlib.sha256(entry.read_bytes()).hexdigest(),
                     links.setdefault(inode, name))
        else:
            assert entry.is_dir()
            value = ("dir",)
        result[name] = (mode, value, item.st_ino if exact else None)
    return result


def command(site, media, data=None, operation=None):
    cmd = [app, "achrix:move-site-placement", "--site", site,
           "--target-media-pool", media or "private", "--operation-id", operation or str(uuid.uuid4())]
    if data:
        cmd.extend(["--target-pool", data])
    return cmd


def run(cmd, failure=None, env=None):
    outcome = subprocess.run(cmd, text=True, capture_output=True, timeout=150, env=env)
    if failure:
        assert outcome.returncode and failure in outcome.stdout + outcome.stderr, outcome.stdout + outcome.stderr
        return
    assert outcome.returncode == 0, outcome.stdout + outcome.stderr
    return outcome.stdout


def plan(cmd):
    return json.loads(run(cmd + ["--plan"]))


def apply(cmd, review, **kwargs):
    return run(cmd + ["--expected-review", review["review_digest"]], **kwargs)


def runtime(expected):
    env = {**os.environ, "ACHRIX_MOVE_EXPECTED": json.dumps(expected)}
    subprocess.run(["cargo", "test", "--locked", "--lib", "postgres_move_runtime",
                    "--", "--ignored", "--nocapture"], env=env, check=True, timeout=180)


def compatible_capture():
    """Recover the same real compatible-domain fixture in an independent installation."""
    source = assignment(a)
    source_db = dbs[source[0]]
    source_root = root(a, source[2])
    pool = pathlib.Path(pools[source[2]]["root"])
    assert pools[source[2]]["reuse_domain"]
    history = json.loads((base / "compatible-history.json").read_text())
    historical = str(uuid.UUID(history["historical"]))
    head = str(uuid.UUID(history["head"]))
    media_id = str(uuid.UUID(history["media"]))
    active = str(uuid.UUID(history["active_root"]))
    # Establish the actual authoritative history and physical sharing,
    # not just equality of filenames or a synthetic link fixture.
    assert sql(source_db, f"SELECT head_revision FROM media_assets WHERE site_id='{a}' AND id='{media_id}'") == head
    assert sql(source_db, f"SELECT parent_revision FROM media_sources WHERE site_id='{a}' AND id='{head}'") == historical
    assert sql(source_db, f"SELECT g.root_id FROM publication_state s JOIN publication_generations g ON g.site_id=s.site_id AND g.id=s.active_generation WHERE s.site_id='{a}'") == active
    for namespace in ("originals", "representations"):
        first = next(p for p in (source_root / "media" / namespace / historical).rglob("*") if p.is_file())
        sibling = root(b, assignment(b)[2]) / first.relative_to(source_root)
        assert os.path.samefile(first, sibling)
        assert first.stat().st_nlink >= 3
    for site in (a, b, c):
        run([app, "achrix:reclaim-media", "--site", site])
    run([app, "achrix:reclaim-media-pool", "--pool", source[2]])
    selected = snapshot(source_db, a)
    sibling_rows = {site: snapshot(dbs[assignment(site)[0]], site) for site in (b, c, d)}
    sibling_files = {site: inventory(root(site, assignment(site)[2]), media=True, exact=True)
                     for site in (b, c, d)}
    files = inventory(source_root, media=True)
    publication = pathlib.Path(bindings[a]["publication_root"])
    published = inventory(publication)
    assert published
    private = inventory(pathlib.Path(bindings[a]["private_root"]))
    bundle = base / "compatible-site.zip"
    operation = str(uuid.uuid4())
    capture = [app, "achrix:capture-site", "--site", a, "--output", str(bundle),
               "--operation-id", operation]
    review = json.loads(run(capture + ["--plan"]))
    run(capture + ["--expected-review", review["review_digest"]])
    sha = hashlib.sha256(bundle.read_bytes()).hexdigest()
    run([app, "achrix:verify-capture", "--bundle", str(bundle), "--sha256", sha])
    destination = base.parent / "mixed-copy"
    env = {**os.environ, "ACHRIX_TOPOLOGY_FILE": str(destination / "topology.json")}
    run([app, "migrate", "--force"], env={**env, "ACHRIX_MIGRATION_TARGET": "control"})
    restore = [app, "achrix:restore-site", "--site", a, "--bundle", str(bundle), "--sha256", sha]
    review = json.loads(run(restore + ["--plan"], env=env))
    # Hide only this disposable source physical Media pool while restoring.
    # The destination has no source pool declaration, pin or shared path.
    offline = pool.with_name(pool.name + "-offline")
    assert not offline.exists()
    pool.rename(offline)
    try:
        run(restore + ["--expected-review", review["review_digest"]], env=env)
        first = inventory(destination / "private", media=True, exact=True)
        run(restore, env=env)
        assert inventory(destination / "private", media=True, exact=True) == first
    finally:
        offline.rename(pool)
    target_db = prefix + "_mixed_copy_site"
    assert snapshot(target_db, a) == selected
    assert sql(target_db, "SELECT count(*) FROM site_enrollments") == "1"
    assert inventory(destination / "private", media=True) == files
    assert inventory(destination / "private") == private
    # Capture omits only the host-local path journal. The source keeps it
    # and every other file and hard-link relationship must still match.
    assert inventory(publication) == published
    restored_publication = inventory(destination / "publication")
    assert "missing-paths.log" not in restored_publication
    assert restored_publication == {key: item for key, item in published.items()
                                    if key != "missing-paths.log"}
    assert sql(target_db, f"SELECT g.root_id FROM publication_state s JOIN publication_generations g ON g.site_id=s.site_id AND g.id=s.active_generation WHERE s.site_id='{a}'") == active
    for namespace in ("originals", "representations"):
        old_path = next(p for p in (source_root / "media" / namespace / historical).rglob("*") if p.is_file())
        restored = destination / "private" / old_path.relative_to(source_root)
        assert not os.path.samefile(old_path, restored)
        assert hashlib.sha256(old_path.read_bytes()).digest() == hashlib.sha256(restored.read_bytes()).digest()
    for site in (b, c, d):
        assert snapshot(dbs[assignment(site)[0]], site) == sibling_rows[site]
        assert inventory(root(site, assignment(site)[2]), media=True, exact=True) == sibling_files[site]
    print("PASS: actual compatible-domain published historical and current Media, scoped and pool reclamation, independent native capture/restore/replay with unavailable source pool, exact rows/roots/publication and unchanged siblings", flush=True)


def managed_placement():
    """Qualify real managed relocation of the same populated mixed fixture."""
    import importlib.util

    script = pathlib.Path(__file__).resolve().parents[2] / "scripts/check-host-lifecycle.py"
    spec = importlib.util.spec_from_file_location("host_fixture", script)
    host_fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(host_fixture)
    host = host_fixture.host
    invoke = host_fixture.invoke
    proof = base / "managed-placement-proof"
    proof.mkdir(mode=0o700)
    environment = proof / "runtime.env"
    values = {"APP_ENV": "local", "APP_DEBUG": "false", "APP_KEY": os.environ["APP_KEY"],
              "BCRYPT_ROUNDS": "4", "SESSION_COOKIE": "achrix_session", "SESSION_ENCRYPT": "true",
              "PATH": os.environ["PATH"]}
    if os.environ.get("LD_LIBRARY_PATH"):
        values["LD_LIBRARY_PATH"] = os.environ["LD_LIBRARY_PATH"]
    environment.write_text("".join(f"{key}={value}\n" for key, value in values.items()))
    environment.chmod(0o600)
    candidate = pathlib.Path(os.environ["ACHRIX_TEST_HOST_ARTIFACT"]).resolve(strict=True)
    admitted = pathlib.Path(os.environ["ACHRIX_TEST_ARTIFACT_ROOT"]).resolve(strict=True)
    receipt, helper = host_fixture.prepare_release_fixture(candidate, admitted, proof)
    install = proof / "host"
    unit = f"achrix-{topology['installation_id']}.service"
    maintenance = unit.removesuffix(".service") + "-maintenance.service"
    port = host_fixture.free_port()
    assert host.unit_state(unit)["LoadState"] == "not-found"
    assert host.unit_state(maintenance)["LoadState"] == "not-found"
    identity = json.loads((base / "media-move-fixture.json").read_text())

    def invocation():
        return host_fixture.command("systemctl", "--user", "show", unit, "--property=InvocationID",
                                    "--value", capture=True).strip()

    try:
        invoke(helper, install, "configure", "--topology", os.environ["ACHRIX_TOPOLOGY_FILE"],
               "--environment", environment, "--port", port)
        artifact = host_fixture.artifact_args(candidate, receipt)
        review = json.loads(invoke(helper, install, "plan", *artifact, capture=True))
        invoke(helper, install, "apply", *artifact, "--yes", "--expected-review", review["review_digest"])
        status = json.loads(invoke(helper, install, "status", capture=True))
        assert status["running_exact_artifact"] and status["owned_loopback_listener"]
        pid = host.unit_state(unit)["MainPID"]
        generation = invocation()
        assert int(pid) > 0 and generation
        sessions = {a: ("/", host_fixture.login(port, "/", "synthetic-local-a-password")),
                    b: ("/team", host_fixture.login(port, "/team", "synthetic-local-b-password"))}

        # B's owner was deliberately demoted by the existing native
        # management regression. Keep that actor and verify its denial;
        # use the already enrolled Control administrator for exact reads
        # of all four sites, including B. No fixture grant escalation.
        control_url = urlsplit(topology["control_management_url"])
        control_origin = f"{control_url.scheme}://{control_url.netloc}"
        control_path = control_url.path
        headers = {"Host": control_url.netloc, "X-Forwarded-Host": control_url.netloc,
                   "X-Forwarded-Proto": control_url.scheme}
        control_cookies = {}
        guest = host_fixture.page(port, control_path, control_cookies, headers=headers)
        assert guest["props"]["screen"] == "login"
        action = urlsplit(guest["props"]["navigation"]["sign_in"])
        response, _ = host_fixture.http_page(
            port, action.path + "?" + action.query, control_cookies, "POST",
            json.dumps({"login": "owner", "password": "synthetic-control-password", "namespace": "local"}),
            {**headers, "Content-Type": "application/json", "X-CSRF-TOKEN": guest["props"]["csrf"],
             "X-Inertia": "true", "X-Inertia-Version": guest["version"], "Origin": control_origin,
             "Referer": control_origin + control_path})
        assert response in (302, 303), f"Control login HTTP {response}"
        control_page = host_fixture.page(port, control_path, control_cookies, headers=headers)
        assert control_page["props"]["actor"]["login"] == "owner"

        def verify_live():
            assert host.unit_state(unit)["MainPID"] == pid and invocation() == generation
            assert not (install / "transition.json").exists() and host_fixture.http_ready(port)
            query = f"action=media-original&media={identity['media']}&source={identity['source']}"
            for site, (path, cookies) in sessions.items():
                host_fixture.assert_actor(port, path, cookies)
                response, content = host_fixture.http_page(port, f"{path}?{query}", cookies)
                if site == b:
                    assert response == 403, f"Read-only site B original HTTP {response}"
                else:
                    assert response == 200 and content == bytes(identity["bytes"]), f"Site A original HTTP {response}"
            for site in identity["sites"]:
                response, content = host_fixture.http_page(
                    port, f"{control_path}?site={site}&{query}", control_cookies, headers=headers)
                assert response == 200 and content == bytes(identity["bytes"]), f"Control original {site}: HTTP {response}"

        verify_live()
        # Both sites already have real data and actual persisted sessions.
        # A moves only Media to private placement; B then moves DB + Media
        # into already prepared shared pools. Neither target is its former source.
        for site, media, data in [(a, None, None), (b, shared, combined)]:
            before = {s: assignment(s) for s in bindings}
            rows = {s: snapshot(dbs[before[s][0]], s) for s in bindings}
            files = {s: inventory(root(s, before[s][2]), media=True, exact=True) for s in bindings}
            selected_media = inventory(root(site, before[site][2]), media=True)
            assert any("originals/" in key for key in selected_media)
            publication = {s: inventory(pathlib.Path(bindings[s]["publication_root"]), exact=True)
                           for s in bindings}
            private = {s: inventory(pathlib.Path(bindings[s]["private_root"])) for s in bindings}
            move = ["move-placement", *command(site, media, data)[2:]]
            plan = json.loads(invoke(helper, install, *move, "--plan", capture=True))
            assert plan["native"]["phase"] == "planned"
            count = sql(control, "SELECT count(*) FROM site_placement_moves")
            invoke(helper, install, *move, "--yes", "--expected-review", "0" * 64,
                   failure="Placement review changed")
            assert sql(control, "SELECT count(*) FROM site_placement_moves") == count
            assert {s: assignment(s) for s in bindings} == before
            verify_live()
            applied = json.loads(invoke(helper, install, *move, "--yes",
                                        "--expected-review", plan["review_digest"], capture=True))
            assert applied["native"]["phase"] == "committed"
            old = before[site]
            expected = [data or old[0], old[1] + (data is not None), media, old[3] + 1]
            assert assignment(site) == expected
            assert inventory(root(site, media), media=True) == selected_media
            assert inventory(root(site, old[2]), media=True, exact=True) == files[site]
            assert snapshot(dbs[old[0]], site) == rows[site]
            after_files = inventory(root(site, media), media=True, exact=True)
            repeated = json.loads(invoke(helper, install, *move, "--yes",
                                         "--expected-review", plan["review_digest"], capture=True))
            assert repeated["native"]["phase"] == "committed"
            assert assignment(site) == expected
            assert inventory(root(site, media), media=True, exact=True) == after_files
            assert sql(control, "SELECT count(*) FROM site_placement_moves") == str(int(count) + 1)
            for s, binding in bindings.items():
                db, _, pool, _ = assignment(s)
                assert snapshot(dbs[db], s) == rows[s]
                assert inventory(pathlib.Path(binding["publication_root"]), exact=True) == publication[s]
                assert inventory(pathlib.Path(binding["private_root"])) == private[s]
                if s != site:
                    assert assignment(s) == before[s]
                    assert inventory(root(s, pool), media=True, exact=True) == files[s]
            verify_live()
            print("PASS: real managed " + ("combined DB/Media" if data else "Media-only")
                  + " relocation, stale review refusal, exact replay, same systemd invocation, authenticated original bytes and sibling/site state", flush=True)
        invoke(helper, install, "remove", "--yes")
        assert host.unit_state(unit)["LoadState"] == "not-found"
    finally:
        # Cleanup only this fixture's exact random installation/service.
        if host.unit_state(maintenance).get("MainPID", "0") != "0":
            host_fixture.command("systemctl", "--user", "stop", maintenance)
        state = host.unit_state(unit)
        if state.get("FragmentPath") and pathlib.Path(state["FragmentPath"]).resolve() == install / unit:
            host_fixture.command("systemctl", "--user", "stop", unit)
            host_fixture.command("systemctl", "--user", "disable", unit)
            host_fixture.command("systemctl", "--user", "daemon-reload")


if mode:
    (compatible_capture if mode == ["compatible-capture"] else managed_placement)()
    sys.exit(0)


initial = {site: assignment(site) for site in bindings}
rows = {site: snapshot(dbs[initial[site][0]], site) for site in bindings}
media = {site: inventory(root(site, initial[site][2]), media=True) for site in bindings}
retained = {site: inventory(root(site, initial[site][2]), media=True, exact=True) for site in bindings}
publications = {site: inventory(pathlib.Path(binding["publication_root"]), exact=True)
                for site, binding in bindings.items()}
private = {site: inventory(pathlib.Path(binding["private_root"])) for site, binding in bindings.items()}
assert all(any("originals/" in key for key in entries) for entries in media.values())

# Shared -> external Dedicated, Private -> Shared, Shared -> Shared,
# external Dedicated -> Private. Each only changes the Media epoch.
for site, target in [(a, fresh_dedicated), (b, fresh_shared), (c, fresh_shared), (d, None)]:
    cmd = command(site, target)
    review = plan(cmd)
    assert review["phase"] == "planned"
    assert json.loads(apply(cmd, review))["phase"] == "committed"
    db, epoch, _, media_epoch = initial[site]
    assert assignment(site) == [db, epoch, target, media_epoch + 1]
    assert inventory(root(site, target), media=True) == media[site]
    assert inventory(root(site, initial[site][2]), media=True, exact=True) == retained[site]
    assert snapshot(dbs[db], site) == rows[site]
    assert json.loads(apply(cmd, review))["phase"] == "committed"
    run(command(site, initial[site][2]) + ["--plan"], failure="retains a former source")
# The former external dedicated pool remains reserved even after cutover.
run(command(b, dedicated) + ["--plan"], failure="retained by another site")
print("PASS: four populated Media-only directions, independent epochs, exact inode/link relationships, replay and retained former source protection", flush=True)

# Combined relocation into a populated shared Media pool. Interrupt native
# archive generation after the DB import is durable; neither assignment
# may change until both components are verified and the exact intent commits.
old = assignment(a)
old_root = root(a, old[2])
old_files = inventory(old_root, media=True, exact=True)
target_root = root(a, fresh_shared)
operation = str(uuid.uuid4())
cmd = command(a, fresh_shared, combined, operation)
review = plan(cmd)
with tempfile.TemporaryDirectory(prefix="media-move-", dir=base) as directory:
    wrapper = pathlib.Path(directory) / "tar"
    wrapper.write_text("#!/bin/sh\necho 'fixture: interrupted selected Media archive' >&2\nexit 42\n")
    wrapper.chmod(0o700)
    apply(cmd, review, failure="interrupted selected Media archive",
          env={**os.environ, "PATH": f"{directory}:{os.environ['PATH']}"})
assert assignment(a) == old
assert plan(cmd)["phase"] == "target_imported"
assert sql(dbs[combined], f"SELECT imported_by_move FROM site_enrollments WHERE site_id='{a}'") == operation
assert snapshot(dbs[combined], a) == rows[a]
assert sql(dbs[old[0]], f"SELECT fenced_by_move FROM site_enrollments WHERE site_id='{a}'") == operation
runtime({a: "pending", **{site: dbs[assignment(site)[0]] for site in (b, c, d)}})
run(command(a, fresh_shared) + ["--plan"], failure="move is pending")
run([app, "achrix:ready", "--site", a], failure="move is pending")
# Detect changed source bytes even with the native target already imported.
sample = next(path for path in (old_root / "media/originals").rglob("*") if path.is_file())
original = sample.read_bytes()
try:
    sample.write_bytes(original + b"fixture corruption")
    apply(cmd, review, failure="Retained Media bytes differ")
finally:
    sample.write_bytes(original)
assert assignment(a) == old
# An unrelated file that appears after the pending intent is not overwritten.
obstruction = target_root / "unrelated-fixture.txt"
obstruction.write_text("unrelated target")
apply(cmd, review, failure="not empty or differs")
assert obstruction.read_text() == "unrelated target"
assert assignment(a) == old
obstruction.unlink()
assert json.loads(apply(cmd, review))["phase"] == "committed"
assert assignment(a) == [combined, old[1] + 1, fresh_shared, old[3] + 1]
assert inventory(old_root, media=True, exact=True) == old_files
assert inventory(target_root, media=True) == media[a]
assert snapshot(dbs[combined], a) == snapshot(dbs[old[0]], a) == rows[a]
assert json.loads(apply(cmd, review))["phase"] == "committed"
runtime({site: dbs[assignment(site)[0]] for site in bindings})
for site, binding in bindings.items():
    db, _, pool, _ = assignment(site)
    assert snapshot(dbs[db], site) == rows[site]
    assert inventory(root(site, pool), media=True) == media[site]
    assert inventory(pathlib.Path(binding["publication_root"]), exact=True) == publications[site]
    assert inventory(pathlib.Path(binding["private_root"])) == private[site]
    run([app, "achrix:ready", "--site", site])
    run([app, "achrix:reclaim-media", "--site", site])
print("PASS: combined durable pending/import recovery, actual sibling operations, source integrity, unrelated target refusal, atomic assignment and publication retention", flush=True)
