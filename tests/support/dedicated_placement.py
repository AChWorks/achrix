# SPDX-License-Identifier: MPL-2.0
"""Prove competing dedicated registrations at the actual Control row lock."""
import json
import os
import pathlib
import re
import subprocess
import sys
import time

assert os.environ.get("ACHRIX_TEST_POSTGRES") == "1"
prefix = os.environ["FIXTURE_PREFIX"]
assert re.fullmatch(r"achrixt_[0-9a-f]{12}", prefix)
root = pathlib.Path(os.environ["FIXTURE_DIR"])
app = sys.argv[1]
configs = [root / f"placement-{label}" / "topology.json" for label in ("a", "b")]
topologies = [json.loads(path.read_text()) for path in configs]
sites = [topology["sites"][0]["id"] for topology in topologies]
pool = topologies[0]["sites"][0]["data_pool_id"]
assert topologies[1]["sites"][0]["data_pool_id"] == pool
assert sites[0] != sites[1]
psql = ["psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-d", prefix + "_placement_control"]


def sql(query):
    return subprocess.check_output(psql + ["-c", query], text=True, timeout=15).strip()


def environment(index, **extra):
    return {**os.environ, "ACHRIX_TOPOLOGY_FILE": str(configs[index]), **extra}


def run(index, args, **extra):
    result = subprocess.run([app, *args], env=environment(index, **extra),
                            text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            timeout=45)
    assert result.returncode == 0, result.stdout
    return result.stdout


def registration(index):
    label = ("a", "b")[index]
    return ["achrix:register-site", sites[index], "--public-origin",
            f"https://placement-{label}.example.test", "--management-origin",
            f"https://manage-placement-{label}.example.test"]


def wait_for(predicate, name):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(f"Native registration checkpoint not observed: {name}")


def send(process, statement):
    process.stdin.write(statement + "\n")
    process.stdin.flush()


run(0, ["migrate", "--force"], ACHRIX_MIGRATION_TARGET="control")
for index in range(len(sites)):
    run(index, ["migrate", "--force"], ACHRIX_MIGRATION_TARGET=f"site-pool:{pool}")
assert sql("SELECT count(*) FROM sites") == "0"
for label in ("a", "b"):
    prepared = subprocess.check_output(
        [*psql[:-1], prefix + f"_placement_{label}", "-c",
         "SELECT count(*) FROM site_enrollments"], text=True, timeout=15).strip()
    assert prepared == "0"
# Both candidates have a ready physical schema without logical enrollment
# or a retained assignment. Hold the Control owner row and observe both actual CLI
# processes waiting there after their outside-transaction admission.
holder = subprocess.Popen(psql, env={**os.environ, "PGAPPNAME": "achrix-placement-holder"},
                          text=True, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
processes = []
try:
    send(holder, "BEGIN; SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE;")
    wait_for(lambda: sql("""SELECT EXISTS(SELECT 1 FROM pg_stat_activity
        WHERE datname=current_database() AND application_name='achrix-placement-holder'
        AND state='idle in transaction')""") == "t", "Control row held")
    for index in range(2):
        processes.append(subprocess.Popen([app, *registration(index)], env=environment(index),
                         text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT))
    wait_for(lambda: sql("""SELECT count(*) FROM pg_stat_activity
        WHERE datname=current_database() AND wait_event_type='Lock'
        AND query LIKE 'SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE%'""") == "2",
        "both actual registrations waiting on the Control lock")
    assert sql("SELECT count(*) FROM sites") == "0"
    assert all(not any((path.parent / "private").iterdir()) for path in configs)
    send(holder, "COMMIT;")
    send(holder, "\\q")
    assert holder.wait(timeout=15) == 0
    results = [process.communicate(timeout=45)[0] for process in processes]
    statuses = [process.returncode for process in processes]
    assert statuses.count(0) == 1, (statuses, results)
    winner = statuses.index(0)
    loser = 1 - winner
    assert (f"Dedicated data pool {pool} is already assigned to site {sites[winner]}" in results[loser]
            or "Physical pool ownership instance differs" in results[loser]), results
    assert sql("SELECT id||':'||data_pool_id||':'||data_epoch FROM sites") == f"{sites[winner]}:{pool}:1"
    assert (configs[winner].parent / "private" / ".achrix-site-owner").read_text().strip() == sites[winner]
    assert not any((configs[loser].parent / "private").iterdir())
    # Exact winner retry is an ordinary, usable registration, not a
    # compensating write to the losing target or a new Control assignment.
    run(winner, registration(winner))
    run(winner, ["achrix:ready", "--site", sites[winner]])
    run(winner, ["migrate", "--force"], ACHRIX_MIGRATION_TARGET=f"site-pool:{pool}")
    assert sql("SELECT count(*) FROM sites") == "1"
    for index, label in enumerate(("a", "b")):
        row = subprocess.check_output(
            [*psql[:-1], prefix + f"_placement_{label}", "-c",
             "SELECT site_id||':'||placement_epoch FROM site_enrollments"],
            text=True, timeout=15).strip()
        assert row == (f"{sites[index]}:1" if index == winner else "")
    print("PASS: competing native registrations waited on one Control lock; one exact claim committed, loser root and unenrolled pool unchanged, exact winner enrollment retained")
finally:
    if holder.poll() is None:
        holder.kill()
        holder.wait(timeout=15)
    for process in processes:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=15)
