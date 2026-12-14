# SPDX-License-Identifier: MPL-2.0
"""Run the actual installer DB operations against the disposable PG cluster.

Only runuser/socket transport is replaced by the isolated test admin
connection. Real psql password commands, transactions, role grants, native
binary probes and retained reentry execute. No system account or service
is provisioned by this fixture.
"""
import importlib.util
import json
import os
from pathlib import Path
from contextlib import redirect_stdout
from io import StringIO
import subprocess
import sys
from unittest.mock import patch
from urllib.parse import urlsplit, urlunsplit
import uuid

assert os.environ.get("ACHRIX_TEST_POSTGRES") == "1"
assert os.environ.get("FIXTURE_PREFIX", "").startswith("achrixt_")
sys.dont_write_bytecode = True
root = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("installer", root / "scripts/install-host.py")
installer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(installer)
binary = str(Path(sys.argv[1]).resolve())
port = int(os.environ["PGPORT"])
# The root coordinator only generates loopback connections for local
# provisioning. CI also uses a loopback-forwarded isolated PG instance.
assert os.environ["PGHOST"] == "127.0.0.1"
cluster = {"owner": "postgres", "port": port}
execute = installer.execute
mutations = []
interrupt_runtime = False


def transport(argv, **kwargs):
    assert argv[:4] == ["runuser", "-u", "postgres", "--"]
    args = list(argv[4:])
    assert args[0] == "psql"
    args[args.index("-h") + 1] = "127.0.0.1"
    # Only count native password operations; never retain private input.
    if any(str(arg).startswith("\\password ") for arg in args):
        mutations.append("password")
        if interrupt_runtime and any(str(arg).startswith("BEGIN; CREATE ROLE ") for arg in args):
            # Close the native client after password setup but before the
            # ownership marker, CONNECT grant and COMMIT. The server must
            # roll back the uncommitted role, not expose a half-ready login.
            assert args[-2] == "-c" and args[-1].endswith("COMMIT;")
            args = args[:-2]
    kwargs["env"] = dict(os.environ)
    return execute(args, **kwargs)


def probe(dsn, *, runtime=False):
    result = subprocess.run([binary, "--probe-install-runtime" if runtime else "--probe-install-database"],
                            input=dsn, text=True, capture_output=True, check=False)
    if result.returncode:
        assert dsn not in result.stderr and urlsplit(dsn).password not in result.stderr
        raise installer.InstallError("Native disposable credential probe refused")
    identity = json.loads(result.stdout)
    assert dsn not in result.stdout and urlsplit(dsn).password not in result.stdout
    return identity


def state():
    return {"installation": str(uuid.uuid4()), "site": str(uuid.uuid4()),
            "public_url": "https://fixture.test/", "management_url": "https://fixture.test/admin",
            "database": "local", "ingress": "local"}


with patch.object(installer, "execute", side_effect=transport):
    installation = state()
    urls = installer.local_urls(installation, port)
    pool = installer.initial_topology(installation, urls)["site_data_pools"][0]
    names = [urlsplit(urls[key]).username for key in ("site_runtime", "site", "control")]
    dbs = [urlsplit(urls[key]).path[1:] for key in ("site", "control")]
    # Only exact freshly generated resource identities may be cleaned.
    assert installer.pg_admin(cluster, f"SELECT count(*) FROM pg_roles WHERE rolname IN ({','.join(repr(x) for x in names)})") == "0"
    assert installer.pg_admin(cluster, f"SELECT count(*) FROM pg_database WHERE datname IN ({','.join(repr(x) for x in dbs)})") == "0"
    try:
        control = installer.provision_database(installation, cluster, "control", urls["control"], probe)
        site = installer.provision_database(installation, cluster, "site", urls["site"], probe)
        installer.verify_independent_databases(control, site)
        interrupt_runtime = True
        try:
            installer.provision_site_runtime(installation, cluster, pool, site, probe)
        except installer.InstallError:
            pass
        else:
            raise AssertionError("An interrupted role creation was accepted")
        finally:
            interrupt_runtime = False
        assert installer.pg_admin(cluster, f"SELECT count(*) FROM pg_roles WHERE rolname='{names[0]}'") == "0"
        assert len(mutations) == 3, mutations
        runtime = installer.provision_site_runtime(installation, cluster, pool, site, probe)
        assert runtime["restricted"] and runtime["database_oid"] == site["database_oid"]
        assert len(mutations) == 4, mutations
        assert installer.provision_site_runtime(installation, cluster, pool, site, probe) == runtime
        assert len(mutations) == 4
        parts = urlsplit(pool["runtime_database_url"])
        wrong = {**pool, "runtime_database_url": urlunsplit((parts.scheme,
                 f"{parts.username}:synthetic-wrong-credential@{parts.hostname}:{parts.port}",
                 parts.path, "", ""))}
        try:
            installer.provision_site_runtime(installation, cluster, wrong, site, probe)
        except installer.InstallError:
            pass
        else:
            raise AssertionError("Incorrect retained credential was accepted")
        assert probe(pool["runtime_database_url"], runtime=True) == runtime
        assert len(mutations) == 4
        print("PASS: native local installer rolls back interrupted runtime creation; retry creates separate login; same database preflight, exact reentry and bad credential never reset passwords")
        # Use the actual Remote collector against independent PostgreSQL
        # logins. Only the hidden terminal answers are scripted.
        unrelated = json.loads(Path(os.environ["GUIDED_TOPOLOGY_FILE"]).read_text())["site_data_pools"][0]["runtime_database_url"]
        owner_alias = urls["site"].replace("postgres://", "postgresql://", 1)
        inputs = [urls["control"], urls["site"], owner_alias, unrelated, wrong["runtime_database_url"], ":back", "", urls["site_runtime"]]
        with patch.object(installer, "secret_input", side_effect=inputs) as ask, redirect_stdout(StringIO()) as output:
            retained = installer.collect_remote_urls(probe)
        assert retained == urls
        assert ask.call_count == len(inputs)
        for value in urls.values():
            assert value not in output.getvalue() and urlsplit(value).password not in output.getvalue()
        assert len(mutations) == 4
        assert probe(urls["site_runtime"], runtime=True) == runtime
        print("PASS: actual Remote installer retains accepted owners, refuses owner alias, unrelated restricted target and bad password; back/retry verifies separate runtime without role effects")

    finally:
        for db in dbs:
            installer.pg_admin(cluster, f"DROP DATABASE IF EXISTS {db};")
        for name in names:
            installer.pg_admin(cluster, f"DROP ROLE IF EXISTS {name};")
