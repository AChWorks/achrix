#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Explicitly run against an isolated, disposable PostgreSQL test cluster.
set -euo pipefail
umask 077
: "${ACHRIX_TEST_POSTGRES:?Set ACHRIX_TEST_POSTGRES=1 for a disposable cluster}"
test "$ACHRIX_TEST_POSTGRES" = 1
: "${PGHOST:?Set the disposable PostgreSQL admin host}"
: "${PGPORT:?Set the disposable PostgreSQL port}"
: "${PGUSER:?Set the disposable PostgreSQL admin role}"
app_host="${ACHRIX_TEST_DB_HOST:-127.0.0.1}"
app="$(realpath "${1:-target/debug/achrix}")"
work="$(mktemp -d)"
prefix="achrixt_$(python3 -c 'import uuid; print(uuid.uuid4().hex[:12])')"
control=10000000-0000-4000-8000-000000000001
a=10000000-0000-4000-8000-000000000002
b=10000000-0000-4000-8000-000000000003
pw="$(python3 -c 'import secrets; print(secrets.token_hex(24))')"
roles=() dbs=() server=
admin() { psql -X -v ON_ERROR_STOP=1 "$@"; }
cleanup() {
    if [[ -n "$server" ]]; then kill "$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; fi
    for db in "${dbs[@]}"; do admin -d postgres -v db="$db" <<'SQL' >/dev/null || true
DROP DATABASE :"db";
SQL
    done
    for role in "${roles[@]}"; do admin -d postgres -v role="$role" <<'SQL' >/dev/null || true
DROP ROLE :"role";
SQL
    done
    rm -rf -- "$work"
}
trap cleanup EXIT
for scope in control a b; do
    role="${prefix}_$scope"; db="$role"
    admin -d postgres -v role="$role" -v password="$pw" <<'SQL' >/dev/null
CREATE ROLE :"role" LOGIN PASSWORD :'password';
SQL
    roles+=("$role")
    admin -d postgres -v db="$db" -v role="$role" <<'SQL' >/dev/null
CREATE DATABASE :"db" OWNER :"role";
REVOKE CONNECT ON DATABASE :"db" FROM PUBLIC;
GRANT CONNECT ON DATABASE :"db" TO :"role";
SQL
    dbs+=("$db")
done
mkdir "$work/a" "$work/b"
export APP_ENV=local APP_DEBUG=false APP_NAME=AChrix APP_BASE_PATH="$work"
export APP_KEY="base64:$(python3 -c 'import base64,secrets;print(base64.b64encode(secrets.token_bytes(32)).decode())')"
export ACHRIX_TOPOLOGY_FILE="$work/topology.json"
export CONTROL_ID="$control" SITE_A="$a" SITE_B="$b" FIXTURE_PREFIX="$prefix" FIXTURE_PW="$pw" FIXTURE_HOST="$app_host" FIXTURE_DIR="$work"
python3 - <<'PY'
import os,json,pathlib
e=os.environ; root=pathlib.Path(e['FIXTURE_DIR'])
def url(scope): return f"postgres://{e['FIXTURE_PREFIX']}_{scope}:{e['FIXTURE_PW']}@{e['FIXTURE_HOST']}:{e['PGPORT']}/{e['FIXTURE_PREFIX']}_{scope}"
data={'installation_id':e['CONTROL_ID'],'control_database_url':url('control'),'sites':[
    {'id':e['SITE_A'],'database_url':url('a'),'private_root':str(root/'a')},
    {'id':e['SITE_B'],'database_url':url('b'),'private_root':str(root/'b')}]}
(root/'topology.json').write_text(json.dumps(data))
wrong=json.loads(json.dumps(data)); wrong['sites'][0]['database_url']=url('b')
(root/'wrong.json').write_text(json.dumps(wrong))
offline=json.loads(json.dumps(data)); offline['sites'][1]['database_url']=url('b')+'_missing'
offline['sites'][1]['private_root']=str(root/'not-mounted')
(root/'offline.json').write_text(json.dumps(offline))
PY
unset FIXTURE_PW
expect_failure() {
    if "$@" >"$work/expected-failure.log" 2>&1; then
        echo "Expected failure did not occur: $1" >&2; exit 1
    fi
}
migrate() { ACHRIX_MIGRATION_TARGET="$1" "$app" migrate --force; }
expect_failure "$app" achrix:ready
expect_failure "$app" migrate --force
ACHRIX_MIGRATION_TARGET=control "$app" migrate:status
# The two processes must serialize the initial native migration.
migrate control >"$work/migrate-first.log" 2>&1 & first=$!
migrate control >"$work/migrate-second.log" 2>&1 & second=$!
wait "$first" || { cat "$work/migrate-first.log"; exit 1; }
wait "$second" || { cat "$work/migrate-second.log"; exit 1; }
cat "$work/migrate-first.log" "$work/migrate-second.log"
# Wrong native database option cannot select another configured binding.
expect_failure env ACHRIX_MIGRATION_TARGET=control "$app" migrate --database "site:$a" --force
# Unowned retained data is never adopted as a blank site.
admin -d "${prefix}_a" -c "CREATE TABLE foreign_state (value text); INSERT INTO foreign_state VALUES ('retained')" >/dev/null
expect_failure env ACHRIX_MIGRATION_TARGET="site:$a" "$app" migrate --force
test "$(admin -At -d "${prefix}_a" -c 'SELECT value FROM foreign_state')" = retained
admin -d "${prefix}_a" -c 'DROP TABLE foreign_state' >/dev/null
migrate "site:$a"
migrate "site:$b"
for scope in control a b; do
    expected=1; target="site:$a"
    if [[ "$scope" = control ]]; then expected=2; target=control; elif [[ "$scope" = b ]]; then target="site:$b"; fi
    migrate "$target"
    test "$(admin -At -d "${prefix}_$scope" -c 'SELECT count(*) FROM migrations')" = "$expected"
done
test "$(admin -At -d "${prefix}_a" -c 'SELECT identity FROM achrix_ownership')" = "$a"
test "$(admin -At -d "${prefix}_b" -c 'SELECT identity FROM achrix_ownership')" = "$b"
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.sites') IS NULL")" = t
# Actual role separation with distinct database ownership and grants.
expect_failure env PGPASSWORD="$pw" psql -X -h "$app_host" -p "$PGPORT" -U "${prefix}_a" -d "${prefix}_b" -c 'SELECT 1'
register() { "$app" achrix:register-site "$1" --public-origin "$2" --management-origin "$3"; }
printf 'retained' >"$work/a/retained.txt"
expect_failure register "$a" https://a.example.test https://manage-a.example.test
test "$(cat "$work/a/retained.txt")" = retained
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 0
rm "$work/a/retained.txt"
register "$a" https://a.example.test https://manage-a.example.test
printf 'site-data' >"$work/a/retained.txt"
register "$b" https://b.example.test https://manage-b.example.test
register "$a" https://a.example.test https://manage-a.example.test
expect_failure "$app" achrix:register-site "$a" --public-origin https://changed.example.test --management-origin https://manage-a.example.test
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 2
test "$(cat "$work/a/.achrix-site-owner")" = "$a"
test "$(cat "$work/a/retained.txt")" = site-data
test "$(cat "$work/b/.achrix-site-owner")" = "$b"
"$app" achrix:ready
"$app" achrix:ready --site "$a"
"$app" achrix:ready --site "$b"
expect_failure env ACHRIX_TOPOLOGY_FILE="$work/wrong.json" "$app" achrix:ready --site "$a"
expect_failure env ACHRIX_TOPOLOGY_FILE="$work/wrong.json" ACHRIX_MIGRATION_TARGET="site:$a" "$app" migrate --force
ACHRIX_TOPOLOGY_FILE="$work/offline.json" "$app" achrix:site "$b"
expect_failure env ACHRIX_TOPOLOGY_FILE="$work/offline.json" "$app" achrix:ready --site "$b"
# Repeated startup with an actual native HTTP server; health is boot readiness,
# not a claim that management auth or the external TLS profile is implemented.
for attempt in 1 2; do
    port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
    SERVER_HOST=127.0.0.1 SERVER_PORT="$port" "$app" >"$work/server.log" 2>&1 & server=$!
    ok=0
    for i in $(seq 1 30); do
        if curl --noproxy '*' -fsS "http://127.0.0.1:$port/up" >/dev/null 2>&1; then ok=1; break; fi
        if ! kill -0 "$server" 2>/dev/null; then cat "$work/server.log" >&2; exit 1; fi
        sleep 1
    done
    test "$ok" = 1
    test "$(admin -At -d postgres -c "SELECT count(*) FROM pg_stat_activity WHERE datname IN ('${prefix}_a','${prefix}_b') AND backend_type='client backend'")" = 0
    kill "$server"; wait "$server" || true; server=
done
echo 'PASS: PostgreSQL ownership, native migration targeting/reentry, retained-data refusal, independent grants, catalog retry, root identity, offline-site catalog, restart and HTTP health'
