#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Optional transport qualification, called only inside check-postgres.sh.
# Synthetic retained rows are re-bound to loopback test origins; this is
# fixture preparation, not a product binding-change operation.
set -euo pipefail
umask 077
test "${ACHRIX_TEST_POSTGRES:-}" = 1
: "${FIXTURE_DIR:?Requires check-postgres.sh}"
: "${FIXTURE_PREFIX:?Requires check-postgres.sh}"
mode="${ACHRIX_TEST_HTTPS:-check}"
case "$mode" in check|browser) ;; *) echo "Expected HTTPS fixture mode: check or browser" >&2; exit 2;; esac
if [[ "$mode" = browser ]]; then
    test -f public/build/.vite/manifest.json
    mkdir -p "$FIXTURE_DIR/public" "$FIXTURE_DIR/resources"
    cp -a public/build "$FIXTURE_DIR/public/"
    cp -a resources/views resources/lang "$FIXTURE_DIR/resources/"
fi
d="$FIXTURE_DIR/https"
mkdir "$d" "$d/public-a" "$d/public-b"
app_pid= proxy_pid=
stop_app() {
    if [[ -n "$app_pid" ]]; then kill "$app_pid" 2>/dev/null || true; wait "$app_pid" || true; app_pid=; fi
}
cleanup() {
    stop_app
    if [[ -n "$proxy_pid" ]]; then kill "$proxy_pid" 2>/dev/null || true; wait "$proxy_pid" || true; fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM
read -r backend tls_port < <(python3 - <<'PY'
import socket
with socket.socket() as a, socket.socket() as b:
    a.bind(("127.0.0.1",0)); b.bind(("127.0.0.1",0))
    print(a.getsockname()[1],b.getsockname()[1])
PY
)
export MANAGEMENT_URL="https://localhost:$tls_port"
export CONTROL_URL="https://127.0.0.1:$tls_port/control"
export PUBLIC_URL="https://127.0.0.2:$tls_port"
export TLS_FIXTURE_DIR="$d"
python3 - <<'PY'
import json,os,pathlib
d=pathlib.Path(os.environ["TLS_FIXTURE_DIR"])
topology=json.loads(pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_text())
topology["control_management_url"]=os.environ["CONTROL_URL"]
topology["trusted_hosts"]=["127.0.0.1","localhost"]
(d/"topology.json").write_text(json.dumps(topology))
PY
export ACHRIX_TOPOLOGY_FILE="$d/topology.json"
psql -X -v ON_ERROR_STOP=1 -d "${FIXTURE_PREFIX}_control" -v public="$PUBLIC_URL" -v management="$MANAGEMENT_URL" -v a="$SITE_A" -v b="$SITE_B" <<'SQL' >/dev/null
UPDATE sites SET public_origin=:'public', management_origin=:'management' WHERE id IN (:'a'::uuid,:'b'::uuid);
SQL
# The public fixture uses distinct hosts/roots, not the private application
# serving directory. These static files are not a publication engine.
printf '%s\n' '<!doctype html><html><body>public site A<script>document.body.dataset.fixture="a"</script></body></html>' >"$d/public-a/index.html"
printf '%s\n' '<!doctype html><html><body>public site B<script>document.body.dataset.fixture="b"</script></body></html>' >"$d/public-b/index.html"
printf '%s\n' 'asset A' >"$d/public-a/asset.txt"
printf '%s\n' 'asset B' >"$d/public-b/asset.txt"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost -addext 'subjectAltName=DNS:localhost,IP:127.0.0.1,IP:127.0.0.2' -keyout "$d/key.pem" -out "$d/cert.pem" >/dev/null 2>&1
cat >"$d/Caddyfile" <<CADDY
{
    admin off
    auto_https off
}
https://localhost:$tls_port, https://127.0.0.1:$tls_port {
    bind 127.0.0.1
    tls $d/cert.pem $d/key.pem
    reverse_proxy 127.0.0.1:$backend
}
https://127.0.0.2:$tls_port {
    bind 127.0.0.2
    tls $d/cert.pem $d/key.pem
    handle_path /news/* {
        root * $d/public-b
        file_server
    }
    handle {
        root * $d/public-a
        file_server
    }
}
CADDY
export APP_URL="$MANAGEMENT_URL" SERVER_PORT="$backend" SERVER_HOST=127.0.0.1
cargo build --locked --example management-fixture
start_app() {
    target/debug/examples/management-fixture serve >"$d/app.log" 2>&1 & app_pid=$!
    for i in $(seq 1 30); do
        if curl --noproxy '*' -fsS "http://127.0.0.1:$backend/up" >/dev/null 2>&1; then return; fi
        if ! kill -0 "$app_pid" 2>/dev/null; then cat "$d/app.log" >&2; return 1; fi
        sleep 1
    done
    cat "$d/app.log" >&2; return 1
}
start_app
XDG_CONFIG_HOME="$d/caddy-config" XDG_DATA_HOME="$d/caddy-data" caddy run --config "$d/Caddyfile" --adapter caddyfile >"$d/proxy.log" 2>&1 & proxy_pid=$!
for i in $(seq 1 30); do
    if curl --noproxy '*' --cacert "$d/cert.pem" -fsS "$MANAGEMENT_URL/probe" >/dev/null 2>&1; then break; fi
    if ! kill -0 "$proxy_pid" 2>/dev/null; then cat "$d/proxy.log" >&2; exit 1; fi
    sleep 1
done
python3 tests/support/management_https.py before
stop_app
start_app
python3 tests/support/management_https.py after
printf 'Fixture application RSS (KiB): %s\n' "$(ps -o rss= -p "$app_pid" | tr -d ' ')"
psql -X -At -v ON_ERROR_STOP=1 -d postgres -v prefix="$FIXTURE_PREFIX" <<'SQL'
SELECT 'Fixture DB connections: ' || replace(datname, :'prefix', '') || '=' || count(*) FROM pg_stat_activity WHERE starts_with(datname, :'prefix' || '_') AND backend_type='client backend' GROUP BY datname ORDER BY datname;
SQL
if [[ "$mode" = browser ]]; then
    printf 'BROWSER_FIXTURE_READY management=%s control=%s public=%s completion=%s\n' "$MANAGEMENT_URL" "$CONTROL_URL" "$PUBLIC_URL" "$d/complete"
    while [[ ! -e "$d/complete" ]]; do
        kill -0 "$app_pid" "$proxy_pid" || exit 1
        sleep 1
    done
fi
echo 'PASS: isolated HTTPS transport and native process restart qualification'
