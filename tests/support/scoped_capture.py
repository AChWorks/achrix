#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Exercise the actual scoped capture fence and sibling admission in the disposable mixed fixture."""
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time

app, prefix = sys.argv[1:]
site = os.environ["SITE_A"]
base = pathlib.Path(os.environ["FIXTURE_DIR"])
assert os.environ["ACHRIX_TEST_POSTGRES"] == "1"
assert prefix.startswith("achrixt_")
with tempfile.TemporaryDirectory(prefix="scoped-capture-", dir=base) as directory:
    work = pathlib.Path(directory)
    real = shutil.which("pg_dump")
    assert real
    wrapper = work / "pg_dump"
    wrapper.write_text("""#!/bin/sh
set -eu
touch "$ACHRIX_CAPTURE_ENTERED"
while [ ! -e "$ACHRIX_CAPTURE_RELEASE" ]; do sleep 0.05; done
exec "$ACHRIX_REAL_PG_DUMP" "$@"
""")
    wrapper.chmod(0o700)
    entered, release = work / "entered", work / "release"
    output = work / "site.zip"
    env = {**os.environ, "PATH": f"{work}:{os.environ['PATH']}",
           "ACHRIX_CAPTURE_ENTERED": str(entered), "ACHRIX_CAPTURE_RELEASE": str(release),
           "ACHRIX_REAL_PG_DUMP": real}
    # The source capture output is outside all site-owned roots.
    with (work / "capture.log").open("w+") as log:
        capture = subprocess.Popen([app, "achrix:capture-site", "--site", site,
                                    "--output", str(output)], env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            until = time.monotonic() + 30
            while not entered.exists():
                if capture.poll() is not None or time.monotonic() > until:
                    log.seek(0)
                    raise AssertionError(f"Capture never reached native dump: {log.read()}")
                time.sleep(0.05)
            # The actual selected physical row must be locked by capture.
            probe = subprocess.run(["psql", "-X", "-At", "-v", "ON_ERROR_STOP=1",
                "-d", prefix + "_mixed_shared", "-c",
                f"SELECT placement_epoch FROM site_enrollments WHERE site_id='{site}'::uuid FOR UPDATE NOWAIT"],
                text=True, capture_output=True, timeout=10)
            assert probe.returncode != 0 and "could not obtain lock" in probe.stderr, probe.stderr
            subprocess.run(["cargo", "test", "--locked", "--lib", "postgres_scoped_capture_admission",
                            "--", "--ignored", "--nocapture"], check=True, timeout=120)
            assert capture.poll() is None and not output.exists()
            release.touch()
            assert capture.wait(timeout=45) == 0
            assert output.is_file()
            print("PASS: actual portable capture keeps native selected-site fence through archive and allows sibling work")
        finally:
            release.touch()
            if capture.poll() is None:
                try:
                    capture.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    capture.kill()
                    capture.wait(timeout=10)
            log.seek(0)
            print(log.read(), end="")
