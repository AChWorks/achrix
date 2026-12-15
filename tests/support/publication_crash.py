# SPDX-License-Identifier: MPL-2.0
"""Real process-death checkpoints in the owned disposable HTTPS/PG fixture.

PostgreSQL fixture triggers block only the exact synthetic operation; the
installed product contains no fault-injection endpoint or pause mechanism.
"""
import hashlib
import json
import os
import pathlib
import re
import signal
import subprocess
import time
import uuid
from concurrent.futures import ThreadPoolExecutor

assert os.environ.get("ACHRIX_TEST_POSTGRES") == "1"
prefix = os.environ["FIXTURE_PREFIX"]
assert re.fullmatch(r"achrixt_[0-9a-f]{12}", prefix)
publication = pathlib.Path(os.environ["FIXTURE_DIR"]) / "publication-a"
def command(scope="a"):
    assert scope in ("a","control")
    return ["psql", "-X", "-At", "-v", "ON_ERROR_STOP=1", "-d", prefix+"_"+scope]


def sql(query, scope="a"):
    return subprocess.check_output(command(scope)+["-c",query], text=True, timeout=15).strip()


def wait_for(predicate, label):
    deadline = time.monotonic()+15
    while time.monotonic()<deadline:
        if predicate():
            return
        time.sleep(.03)
    raise AssertionError("Fixture checkpoint not observed: "+label)


def lock_wait(key, granted):
    return sql(f"""SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory'
        AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
        AND classid=163 AND objid={key} AND granted IS {str(granted).upper()})""") == "t"


def session(name, scope="a"):
    return subprocess.Popen(command(scope)+["-q"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
        text=True, env={**os.environ,"PGAPPNAME":name})


def send(process, query):
    process.stdin.write(query+"\n")
    process.stdin.flush()


def close(process):
    if process is not None:
        try:
            send(process, "\\q")
            process.wait(timeout=15)
        except (BrokenPipeError, subprocess.TimeoutExpired):
            process.kill()
            process.wait(timeout=15)


def pointer():
    return os.readlink(publication/"current")


def observation(op):
    row = sql(f"""SELECT o.state||'|'||o.generation::text||'|'||g.root_id::text
        FROM publication_operations o JOIN publication_generations g ON g.id=o.generation
        WHERE o.id='{op}'::uuid""")
    return row.split("|") if row else None


def active_generation():
    return sql("SELECT active_generation::text FROM publication_state")


def create_pause(op, phase):
    op = str(uuid.UUID(op))
    assert phase in ("stage","prepared","selected")
    event = "INSERT" if phase != "selected" else "UPDATE"
    condition = "" if event == "INSERT" else "AND NEW.state='confirmed'"
    sql(f"""CREATE FUNCTION fixture_pause_publication() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN IF NEW.id='{op}'::uuid {condition} THEN
            PERFORM pg_advisory_xact_lock(163,164);
        END IF; RETURN NEW; END $$;
        CREATE TRIGGER fixture_pause_publication BEFORE {event} ON publication_operations
        FOR EACH ROW EXECUTE FUNCTION fixture_pause_publication()""")


def drop_pause():
    sql("DROP TRIGGER fixture_pause_publication ON publication_operations; DROP FUNCTION fixture_pause_publication()")


def interrupt(root, phase, action, operation):
    assert phase in ("stage","prepared","selected")
    op = str(uuid.UUID(operation["operation_id"]))
    previous = operation["expected_generation"]
    assert previous == active_generation()
    old_root = pointer()
    before = set((publication/"objects-v2").iterdir())
    count = int(sql("SELECT count(*) FROM publication_generations"))
    pid = int(os.environ["ACHRIX_TEST_CRASH_PID"])
    executable = pathlib.Path(os.environ["ACHRIX_TEST_CRASH_EXE"]).resolve(strict=True)
    assert pathlib.Path(f"/proc/{pid}/exe").resolve(strict=True) == executable
    create_pause(op,phase)
    locker = gate = None
    pool = ThreadPoolExecutor(max_workers=1)
    future = None
    try:
        locker = session("achrix-crash-holder")
        send(locker,"SELECT pg_advisory_lock(163,164);")
        wait_for(lambda:lock_wait(164,True),"fixture lock acquired")
        future = pool.submit(action,"publication-apply",operation)
        wait_for(lambda:lock_wait(164,False),"actual operation reached database trigger")
        assert active_generation()==previous
        if phase == "prepared":
            # Hold the Control ownership row exclusively while persistence
            # is paused in the site database. Reconciliation takes this row
            # FOR SHARE before selecting the root. Unlike queueing a site
            # row waiter, this checkpoint does not depend on lock fairness.
            gate = session("achrix-crash-gate", "control")
            send(gate,"BEGIN; SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE; SELECT pg_advisory_lock(163,165);")
            wait_for(lambda:sql("""SELECT EXISTS(SELECT 1 FROM pg_stat_activity a
                JOIN pg_locks l ON l.pid=a.pid WHERE a.datname=current_database()
                AND a.application_name='achrix-crash-gate' AND l.granted
                AND l.locktype='advisory' AND l.classid=163 AND l.objid=165)""",
                "control")=="t","Control ownership gate acquired")
            send(locker,"SELECT pg_advisory_unlock(163,164);")
            wait_for(lambda:(observation(op) or [None])[0]=="prepared" and
                sql("""SELECT EXISTS(SELECT 1 FROM pg_stat_activity a
                WHERE a.datname=current_database() AND a.wait_event_type='Lock'
                AND a.query LIKE 'SELECT singleton FROM achrix_ownership WHERE singleton FOR SHARE%')""",
                "control")=="t","durably committed stage awaiting Control ownership")
        observed = observation(op)
        if phase == "stage":
            assert observed is None and pointer()==old_root
            assert set((publication/"objects-v2").iterdir())-before
        else:
            assert observed and observed[0]=="prepared"
            if phase == "prepared":
                assert pointer()==old_root
            else:
                assert pointer()=="objects-v2/"+observed[2] and pointer()!=old_root
        assert active_generation()==previous
        (root/"publication-crash.json").write_text(json.dumps({"phase":phase,"operation":operation,
            "old_root":old_root,"observed":observed,"count":count}))
        # Only the exact already verified child of the disposable shell.
        assert pathlib.Path(f"/proc/{pid}/exe").resolve(strict=True)==executable
        os.kill(pid,signal.SIGKILL)
        try:
            future.result(timeout=15)
        except Exception as error:
            assert not isinstance(error, TimeoutError), "Apply did not disconnect after process death"
        else:
            raise AssertionError("Apply unexpectedly acknowledged before process death")
        print("PASS: actual AChrix process death at "+phase+" checkpoint")
    finally:
        close(locker)
        close(gate)
        pool.shutdown(wait=True)
        drop_pause()


def resume(root, action):
    checkpoint=json.loads((root/"publication-crash.json").read_text())
    phase=checkpoint["phase"]
    operation=checkpoint["operation"]
    observed=checkpoint["observed"]
    op=str(uuid.UUID(operation["operation_id"]))
    assert active_generation()==operation["expected_generation"]
    assert observation(op)==observed
    assert pointer()==("objects-v2/"+observed[2] if phase=="selected" else checkpoint["old_root"])
    if observed:
        review=action("publication-review")
        assert review["resume_operation"]==operation
    result=action("publication-apply",operation)
    assert result["state"]=="confirmed"
    assert result==action("publication-apply",operation)
    final=observation(op)
    assert final[0]=="confirmed" and final[1]==result["generation"]==active_generation()
    assert pointer()=="objects-v2/"+final[2]
    if observed:
        assert final[1:]==observed[1:]
    assert int(sql("SELECT count(*) FROM publication_generations"))==checkpoint["count"]+1
    route="/crash-"+phase
    digest=hashlib.sha256(route.encode()).hexdigest()
    leaf=publication/"current"/digest[:2]/digest[2:4]
    assert (leaf/(digest+".record")).read_text()=="html\n"+route
    assert "Process death "+phase in (leaf/(digest+".html")).read_text()
    print("PASS: "+phase+" exact operation retry after real restart; complete active artifact and one confirmed generation")
