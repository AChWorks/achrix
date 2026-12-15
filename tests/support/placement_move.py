#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Real populated mixed placement moves and interruption recovery."""
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

app, prefix = sys.argv[1:]
assert os.environ["ACHRIX_TEST_POSTGRES"] == "1"
assert os.environ["ACHRIX_TEST_MIXED"] == "1"
assert prefix.startswith("achrixt_")
a, b = os.environ["SITE_A"], os.environ["SITE_B"]
c = "10000000-0000-4000-8000-000000000004"
topology = json.loads(pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_text())
shared, dedicated, new_dedicated, new_shared = [p["id"] for p in topology["site_data_pools"]]
names = {
    shared: prefix + "_mixed_shared",
    dedicated: prefix + "_mixed_dedicated",
    new_dedicated: prefix + "_mixed_move_dedicated",
    new_shared: prefix + "_mixed_move_shared",
}
control = prefix + "_mixed_control"
base = pathlib.Path(os.environ["FIXTURE_DIR"])
real_psql = shutil.which("psql")
assert real_psql


def sql(database, statement):
    assert database.startswith(prefix + "_")
    return subprocess.check_output(
        [real_psql, "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-d", database, "-c", statement],
        text=True, timeout=30
    ).strip()


def assignment(site):
    return sql(control, f"SELECT data_pool_id||':'||data_epoch FROM sites WHERE id='{site}'")


def snapshot(database, site):
    tables = sql(database, "SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relkind='r' AND c.relforcerowsecurity ORDER BY c.relname").splitlines()
    assert len(tables) >= 20
    return {
        table: sql(database, f"""SELECT count(*)||':'||md5(coalesce(string_agg(to_jsonb(r)::text,E'\\n' ORDER BY to_jsonb(r)::text COLLATE "C"),'')) FROM public."{table}" r WHERE site_id='{site}'""")
        for table in tables
    }


def owned_roots(site):
    binding = next(s for s in topology["sites"] if s["id"] == site)
    result = {}
    locations = [(key, pathlib.Path(binding[key])) for key in ("private_root", "publication_root")]
    if binding.get("media_pool_id"):
        pool = next(p for p in topology["media_pools"] if p["id"] == binding["media_pool_id"])
        locations.append(("media", pathlib.Path(pool["root"]) / "sites" / site))
    for key, root in locations:
        for path in sorted(root.rglob("*")):
            item = path.lstat()
            name = (key, str(path.relative_to(root)))
            if path.is_symlink():
                result[name] = ("link", os.readlink(path), item.st_ino)
            elif path.is_file():
                result[name] = ("file", hashlib.sha256(path.read_bytes()).hexdigest(), item.st_ino)
            else:
                result[name] = ("directory", item.st_ino)
    return result


def command(site, target, operation):
    return [app, "achrix:move-site-placement", "--site", site, "--target-pool", target, "--operation-id", operation]


def run(args, *, env=None, failure=None):
    result = subprocess.run(args, env=env, text=True, capture_output=True, timeout=120)
    if failure is not None:
        assert result.returncode != 0 and failure in result.stdout + result.stderr, result.stdout + result.stderr
        return None
    assert result.returncode == 0, result.stdout + result.stderr
    return result.stdout


def plan(site, target, operation):
    return json.loads(run(command(site, target, operation) + ["--plan"]))


def apply(site, target, operation, review, **kwargs):
    return run(command(site, target, operation) + ["--expected-review", review["review_digest"]], **kwargs)


def runtime(expected):
    env = {**os.environ, "ACHRIX_MOVE_EXPECTED": json.dumps(expected)}
    subprocess.run(["cargo", "test", "--locked", "--lib", "postgres_move_runtime",
                    "--", "--ignored", "--nocapture"], env=env, check=True, timeout=180)


def native_lock(database, site, pool, epoch):
    instance = sql(database, "SELECT instance_id FROM achrix_ownership")
    policy = next(p["placement"] for p in topology["site_data_pools"] if p["id"] == pool)
    return sql(database, f"SELECT public.achrix_lock_site('{site}','{pool}','{topology['installation_id']}','{instance}','{policy}',{epoch},true)")


original_a = snapshot(names[shared], a)
original_b = snapshot(names[shared], b)
original_c = snapshot(names[dedicated], c)
roots = {site: owned_roots(site) for site in [a, b, c]}
binding_a = sql(control, f"SELECT (to_jsonb(s)-'data_pool_id'-'data_epoch')::text FROM sites s WHERE id='{a}'")
assert any(not v.startswith("0:") for v in original_a.values())
assert assignment(a) == f"{shared}:1"
run(command(a, dedicated, str(uuid.uuid4())) + ["--plan"], failure="assigned or reserved to another site")
operation = str(uuid.uuid4())
review = plan(a, new_dedicated, operation)
assert review["phase"] == "planned"
run(command(a, new_dedicated, operation) + ["--expected-review", "0" * 64], failure="review changed")
assert sql(control, "SELECT count(*) FROM site_placement_moves") == "0"

with tempfile.TemporaryDirectory(prefix="move-interrupt-", dir=base) as directory:
    work = pathlib.Path(directory)
    pause = work / "pg_dump"
    pause.write_text("""#!/bin/sh
set -eu
touch "$ACHRIX_MOVE_ENTERED"
for i in $(seq 1 800); do
  if [ -e "$ACHRIX_MOVE_RELEASE" ]; then
    echo 'fixture: native dump interrupted before import' >&2
    exit 42
  fi
  sleep 0.1
done
exit 43
""")
    pause.chmod(0o700)
    entered, release = work / "entered", work / "release"
    env = {**os.environ, "PATH": f"{work}:{os.environ['PATH']}",
           "ACHRIX_MOVE_ENTERED": str(entered), "ACHRIX_MOVE_RELEASE": str(release)}
    with (work / "interrupted.log").open("w+") as log:
        proc = subprocess.Popen(command(a, new_dedicated, operation) + ["--expected-review", review["review_digest"]],
                                env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            until = time.monotonic() + 40
            while not entered.exists():
                if proc.poll() is not None or time.monotonic() > until:
                    log.seek(0)
                    raise AssertionError(f"Move never reached native dump: {log.read()}")
                time.sleep(0.05)
            assert sql(control, f"SELECT NOT committed FROM site_placement_moves WHERE operation_id='{operation}'") == "t"
            assert sql(names[shared], f"SELECT fenced_by_move FROM site_enrollments WHERE site_id='{a}'") == operation
            assert native_lock(names[shared], a, shared, 1) == "f"
            assert assignment(a) == f"{shared}:1"
            runtime({a: "pending", b: names[shared], c: names[dedicated]})
        finally:
            release.touch()
            proc.wait(timeout=90)
        log.seek(0)
        assert proc.returncode != 0 and "native dump interrupted before import" in log.read()
    pause.unlink()
    assert plan(a, new_dedicated, operation)["phase"] == "pending"
    assert sql(names[new_dedicated], "SELECT count(*) FROM site_enrollments") == "0"
    # The local process/lease is now gone. Persistent Control + native
    # source fence must still prevent ordinary admission.
    runtime({a: "pending", b: names[shared], c: names[dedicated]})
    run(command(a, new_shared, str(uuid.uuid4())) + ["--plan"], failure="Another site data move is pending")
    run([app, "achrix:ready", "--site", a], failure="move is pending")
    # Simulate the native transaction committing and its acknowledgement
    # being lost, without an artificial product test flag.
    wrapper = work / "psql"
    wrapper.write_text("""#!/bin/sh
set -eu
case " $* " in
  *" --single-transaction "*)
    "$ACHRIX_REAL_PSQL" "$@"
    echo 'fixture: acknowledgement lost after native commit' >&2
    exit 42 ;;
  *) exec "$ACHRIX_REAL_PSQL" "$@" ;;
esac
""")
    wrapper.chmod(0o700)
    env = {**os.environ, "PATH": f"{work}:{os.environ['PATH']}", "ACHRIX_REAL_PSQL": real_psql}
    apply(a, new_dedicated, operation, review, env=env, failure="acknowledgement lost after native commit")
    assert assignment(a) == f"{shared}:1"
    assert sql(names[new_dedicated], f"SELECT imported_by_move FROM site_enrollments WHERE site_id='{a}'") == operation
    assert snapshot(names[new_dedicated], a) == original_a
    assert plan(a, new_dedicated, operation)["phase"] == "target_imported"
    runtime({a: "pending", b: names[shared], c: names[dedicated]})
    assert json.loads(apply(a, new_dedicated, operation, review))["phase"] == "committed"

assert assignment(a) == f"{new_dedicated}:2"
assert snapshot(names[new_dedicated], a) == original_a
assert snapshot(names[shared], a) == original_a
assert snapshot(names[shared], b) == original_b
assert snapshot(names[dedicated], c) == original_c
assert native_lock(names[shared], a, shared, 1) == "f"
assert native_lock(names[new_dedicated], a, new_dedicated, 2) == "t"
assert json.loads(apply(a, new_dedicated, operation, review))["phase"] == "committed"
runtime({a: names[new_dedicated], b: names[shared], c: names[dedicated]})
print("PASS: actual populated Shared to Dedicated move, interrupted native dump, durable source fence, lost native commit acknowledgement, exact retry and source retention")

# Move populated B to a distinct shared pool while its existing serving-only
# application and authenticated session remain alive.
b_operation = str(uuid.uuid4())
b_review = plan(b, new_shared, b_operation)
env = {**os.environ, "ACHRIX_MOVE_APP": app, "ACHRIX_MOVE_TARGET": new_shared,
       "ACHRIX_MOVE_OPERATION": b_operation, "ACHRIX_MOVE_REVIEW": b_review["review_digest"]}
subprocess.run(["cargo","test","--locked","--test","web_management","postgres_move_serving_session",
                "--","--ignored","--nocapture"],env=env,check=True,timeout=180)
assert assignment(b) == f"{new_shared}:2"
assert snapshot(names[new_shared], b) == original_b
assert snapshot(names[shared], b) == original_b
assert native_lock(names[shared], b, shared, 1) == "f"
print("PASS: actual populated Shared to Shared pool move with running native session and retained source")

# Move A again, now from its populated dedicated pool into the populated
# shared destination. No file roots, site identity or Control policy move.
a_operation = str(uuid.uuid4())
a_review = plan(a, new_shared, a_operation)
assert json.loads(apply(a, new_shared, a_operation, a_review))["phase"] == "committed"
assert assignment(a) == f"{new_shared}:3"
assert snapshot(names[new_shared], a) == original_a
assert snapshot(names[new_shared], b) == original_b
assert snapshot(names[new_dedicated], a) == original_a
assert native_lock(names[new_dedicated], a, new_dedicated, 2) == "f"
assert native_lock(names[new_shared], a, new_shared, 3) == "t"
assert sql(control, f"SELECT (to_jsonb(s)-'data_pool_id'-'data_epoch')::text FROM sites s WHERE id='{a}'") == binding_a
assert roots == {site: owned_roots(site) for site in [a, b, c]}
runtime({a: names[new_shared], b: names[new_shared], c: names[dedicated]})
# Never silently overwrite a retained former source.
run(command(a, shared, str(uuid.uuid4())) + ["--plan"], failure="previously fenced")
assert json.loads(apply(a, new_dedicated, operation, review))["phase"] == "committed"
assert assignment(a) == f"{new_shared}:3"
for site in (a, b, c):
    run([app,"achrix:ready","--site",site])
host = json.loads(run([app,"achrix:host-plan"]))
assert {t["scope"] for t in host["targets"]} == {"control", "site-pool:" + new_shared, "site-pool:" + dedicated}
# Physical maintenance recognizes exact retained moved-from enrollment,
# without silently deleting or admitting it.
for pool in (shared, new_dedicated, new_shared):
    run([app,"migrate","--force"],env={**os.environ,"ACHRIX_MIGRATION_TARGET":"site-pool:"+pool})
assert snapshot(names[shared], a) == original_a
assert snapshot(names[shared], b) == original_b
assert snapshot(names[dedicated], c) == original_c
assert snapshot(names[new_shared], a) == original_a
assert snapshot(names[new_shared], b) == original_b
# Recovery and registration must also resolve committed placement rather than
# re-admitting the original protected topology proposal.
run([app,"achrix:register-site",a,"--public-origin","https://a.example.test","--management-origin","https://manage-a.example.test"])
assert assignment(a) == f"{new_shared}:3"
with tempfile.TemporaryDirectory(prefix="moved-capture-", dir=base) as directory:
    bundle = pathlib.Path(directory) / "site.zip"
    run([app,"achrix:capture-site","--site",a,"--output",str(bundle)])
    checksum = hashlib.sha256(bundle.read_bytes()).hexdigest()
    run([app,"achrix:verify-capture","--bundle",str(bundle),"--sha256",checksum])
assert roots == {site: owned_roots(site) for site in [a, b, c]}
assert sql(control, "SELECT count(*) FROM site_placement_moves WHERE committed") == "3"
print("PASS: actual populated Dedicated to Shared move, repeated epoch, retained source refusal, effective host plan and native migration reentry, exact unchanged roots and siblings")
