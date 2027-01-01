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
app="$(realpath "${1:?Pass the built AChrix executable}")"
test -x "$app"
mode="${ACHRIX_TEST_HTTPS:-check}"
case "$mode" in check|browser|connections|host-browser) ;; *) echo "Expected HTTPS fixture mode: check, browser, connections or host-browser" >&2; exit 2;; esac
if [[ "$mode" = host-browser ]]; then : "${ACHRIX_TEST_HOST_ARTIFACT:?Pass the exact managed artifact for the focused browser fixture}"; fi
proxy_profile="${ACHRIX_TEST_HTTPS_PROXY:-caddy}"
case "$proxy_profile" in caddy|nginx|nginx-aligned) ;; *) echo "Expected HTTPS fixture proxy: caddy, nginx or nginx-aligned" >&2; exit 2;; esac

themes="${ACHRIX_TEST_THEMES:-0}"
if [[ "$themes" = 1 && ( "$mode" != connections || "$proxy_profile" != nginx-aligned ) ]]; then
    echo 'Use ACHRIX_TEST_HTTPS=connections ACHRIX_TEST_HTTPS_PROXY=nginx-aligned for the three-site Theme fixture' >&2
    exit 2
fi
d="$FIXTURE_DIR/https"
mkdir "$d" "$d/public-a" "$d/public-b"
app_pid= proxy_pid=
catalog_blocked=0
restore_catalog() {
    if [[ "$catalog_blocked" = 1 ]]; then
        psql -X -v ON_ERROR_STOP=1 -d postgres -v db="${FIXTURE_PREFIX}_control" <<'SQL' >/dev/null
ALTER DATABASE :"db" WITH ALLOW_CONNECTIONS true;
SQL
        catalog_blocked=0
    fi
}
stop_app() {
    if [[ -n "$app_pid" ]]; then kill "$app_pid" 2>/dev/null || true; wait "$app_pid" || true; app_pid=; fi
}
stop_proxy() {
    if [[ -n "$proxy_pid" ]]; then kill "$proxy_pid" 2>/dev/null || true; wait "$proxy_pid" || true; proxy_pid=; fi
}
cleanup() {
    stop_app
    stop_proxy
    restore_catalog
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
export PREVIEW_URL="https://127.0.0.3:$tls_port"
export TLS_FIXTURE_DIR="$d"
python3 - <<'PY'
import json,os,pathlib
d=pathlib.Path(os.environ["TLS_FIXTURE_DIR"])
topology=json.loads(pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_text())
topology["control_management_url"]=os.environ["CONTROL_URL"]
if os.environ.get("ACHRIX_TEST_HTTPS") == "connections":
    topology["trusted_proxies"]=["127.0.0.1"]
topology["trusted_hosts"]=["127.0.0.1","localhost","127.0.0.3"]
(d/"topology.json").write_text(json.dumps(topology))
PY
export ACHRIX_TOPOLOGY_FILE="$d/topology.json"
probe="$MANAGEMENT_URL/"
if [[ "$themes" = 1 ]]; then
    probe="$CONTROL_URL"
    python3 -B tests/support/theme_hosts.py prepare "$backend"
elif [[ "$mode" = connections ]]; then
    probe="$MANAGEMENT_URL/team"
    psql -X -v ON_ERROR_STOP=1 -d "${FIXTURE_PREFIX}_kind_control" -v preview="$PREVIEW_URL" -v public="$PUBLIC_URL" -v management="$MANAGEMENT_URL" <<'SQL' >/dev/null
UPDATE sites SET public_origin=:'public', management_origin=:'management', management_base_path='/team', preview_origin=:'preview';
SQL
else
    psql -X -v ON_ERROR_STOP=1 -d "${FIXTURE_PREFIX}_control" -v public="$PUBLIC_URL" -v management="$MANAGEMENT_URL" -v a="$SITE_A" -v b="$SITE_B" <<'SQL' >/dev/null
UPDATE sites SET public_origin=:'public', management_origin=:'management' WHERE id IN (:'a'::uuid,:'b'::uuid);
SQL
fi
# The public fixture uses distinct hosts/roots, not the private application
# serving directory. These static files are not a publication engine.
printf '%s\n' '<!doctype html><html><body>public site A<script>document.body.dataset.fixture="a"</script></body></html>' >"$d/public-a/index.html"
printf '%s\n' '<!doctype html><html><body>public site B<script>document.body.dataset.fixture="b"</script></body></html>' >"$d/public-b/index.html"
printf '%s\n' 'asset A' >"$d/public-a/asset.txt"
printf '%s\n' 'asset B' >"$d/public-b/asset.txt"
if [[ "$mode" = connections ]]; then
    # The CA and key never leave this private disposable directory.
    openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=achrix-fixture-ca -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign,cRLSign' -keyout "$d/ca.key" -out "$d/ca.pem" >/dev/null 2>&1
    openssl req -new -newkey rsa:2048 -nodes -subj /CN=localhost -keyout "$d/key.pem" -out "$d/leaf.csr" >/dev/null 2>&1
    names=DNS:localhost,IP:127.0.0.1,IP:127.0.0.2,IP:127.0.0.3
    if [[ "$themes" = 1 ]]; then names+=',DNS:*.example.test'; fi
    printf '%s\n' 'basicConstraints=critical,CA:FALSE' 'authorityKeyIdentifier=keyid:always' "subjectAltName=$names" >"$d/leaf.ext"
    openssl x509 -req -days 1 -in "$d/leaf.csr" -CA "$d/ca.pem" -CAkey "$d/ca.key" -CAcreateserial -extfile "$d/leaf.ext" -out "$d/cert.pem" >/dev/null 2>&1
    export SSL_CERT_FILE="$d/ca.pem"
    export ACHRIX_FILE_HTTPS="$PUBLIC_URL" ACHRIX_CIMD_HTTPS="$PUBLIC_URL"
else
    openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost -addext 'subjectAltName=DNS:localhost,IP:127.0.0.1,IP:127.0.0.2,IP:127.0.0.3' -keyout "$d/key.pem" -out "$d/cert.pem" >/dev/null 2>&1
fi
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
https://127.0.0.3:$tls_port {
    bind 127.0.0.3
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
export SESSION_COOKIE=achrix_session SESSION_ENCRYPT=true
start_app() {
    "$app" serve >"$d/app.log" 2>&1 & app_pid=$!
    for i in $(seq 1 30); do
        if curl --noproxy '*' -fsS "http://127.0.0.1:$backend/up" >/dev/null 2>&1; then return; fi
        if ! kill -0 "$app_pid" 2>/dev/null; then cat "$d/app.log" >&2; return 1; fi
        sleep 1
    done
    cat "$d/app.log" >&2; return 1
}
start_app
if [[ "$proxy_profile" != caddy ]]; then
    # Optional independent ingress qualification using the existing extracted
    # Nginx toolchain. Its own temporary paths stay in this fixture. The
    # application's configured native budgets remain the owning limits.
    nginx="${ACHRIX_TEST_NGINX:-nginx}"
    command -v "$nginx" >/dev/null
    mkdir "$d/client-body" "$d/proxy-body" "$d/fastcgi-body" "$d/uwsgi-body" "$d/scgi-body"
    nginx_main= nginx_http= nginx_location= nginx_public=
    if [[ "$proxy_profile" = nginx-aligned ]]; then
        module="$(realpath "${ACHRIX_TEST_NJS_MODULE:?Pass the fixture njs module}")"
        budget_js="$(realpath profiles/nginx/transport-budget.js)"
        nginx_main="load_module $module; env ACHRIX_REQUEST_BODY_BYTES; env ACHRIX_UPLOAD_BODY_BYTES;"
        nginx_http="js_import achrixBudget from $budget_js; js_set \$achrix_budget_rejected achrixBudget.rejected;"
        if [[ "$themes" = 1 ]]; then
            nginx_http+=" include $d/themes.conf;"
        elif [[ "$mode" = connections ]]; then
            profile="$(realpath profiles/nginx)"
            nginx_http+=" js_import achrix from $profile/publication.js;"
            nginx_public="location /blog/ { set \$achrix_publication_root \"$FIXTURE_DIR/new-public\"; js_content achrix.serve; }
                include $profile/static-location.conf;"
        fi
        nginx_location='if ($achrix_budget_rejected = 1) { return 413; }'
    fi
    cat >"$d/nginx.conf" <<NGINX
$nginx_main
daemon off;
master_process off;
worker_processes 1;
pid "$d/nginx.pid";
error_log stderr info;
events { worker_connections 256; }
http {
    $nginx_http
    access_log off;
    client_body_temp_path "$d/client-body";
    proxy_temp_path "$d/proxy-body";
    fastcgi_temp_path "$d/fastcgi-body";
    uwsgi_temp_path "$d/uwsgi-body";
    scgi_temp_path "$d/scgi-body";
    client_max_body_size 0;
    ssl_certificate "$d/cert.pem";
    ssl_certificate_key "$d/key.pem";
    server {
        listen 127.0.0.1:$tls_port ssl;
        listen 127.0.0.3:$tls_port ssl;
        server_name localhost 127.0.0.1 127.0.0.3;
        location / {
            $nginx_location
            proxy_pass http://127.0.0.1:$backend;
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host \$http_host;
            proxy_set_header X-Forwarded-Host \$http_host;
            proxy_set_header X-Forwarded-Proto \$scheme;
            proxy_set_header X-Forwarded-For \$remote_addr;
            proxy_request_buffering on;
        }
    }
    server {
        listen 127.0.0.2:$tls_port ssl;
        server_name 127.0.0.2;
        types { text/html html; text/plain txt; application/json json; }
        $nginx_public
        location /news/ { alias "$d/public-b/"; }
        location / { root "$d/public-a"; }
    }
}
NGINX
fi
fixture_trust="$d/cert.pem"
if [[ "$mode" = connections ]]; then fixture_trust="$d/ca.pem"; fi
start_proxy() {
    if [[ "$proxy_profile" = caddy ]]; then
        XDG_CONFIG_HOME="$d/caddy-config" XDG_DATA_HOME="$d/caddy-data" caddy run --config "$d/Caddyfile" --adapter caddyfile >"$d/proxy.log" 2>&1 & proxy_pid=$!
    else
        "$nginx" -p "$d/" -c "$d/nginx.conf" >"$d/proxy.log" 2>&1 & proxy_pid=$!
    fi
    for i in $(seq 1 30); do
        if curl --noproxy '*' --cacert "$fixture_trust" -fsS "$probe" >/dev/null 2>&1; then return; fi
        if ! kill -0 "$proxy_pid" 2>/dev/null; then cat "$d/proxy.log" >&2; return 1; fi
        sleep 1
    done
    cat "$d/proxy.log" >&2; return 1
}
start_proxy
echo "HTTPS management fixture proxy: $proxy_profile"
if [[ "$mode" = connections ]]; then
    export ACHRIX_TEST_CERT_SPKI
    ACHRIX_TEST_CERT_SPKI="$(openssl x509 -in "$d/cert.pem" -pubkey -noout | openssl pkey -pubin -outform DER | openssl dgst -sha256 -binary | base64 -w0)"
    NODE_EXTRA_CA_CERTS="$d/ca.pem" node tests/support/connections_browser.cjs
    if [[ "$themes" = 1 ]]; then
        python3 -B tests/support/theme_hosts.py verify
        exit 0
    fi
    # An offline deadline must fire on restart, without any incoming request.
    stop_app
    [[ "$FIXTURE_PREFIX" =~ ^achrixt_[0-9a-f]{12}$ ]]
    control_db="$FIXTURE_PREFIX"_kind_control
    # Simulate an interrupted encode with the clean fallback committed.
    media_db="$FIXTURE_PREFIX"_kind_site
    source_id=$(psql -XAtq -v ON_ERROR_STOP=1 -d "$media_db" -c "UPDATE media_sources SET optimization_request=gen_random_uuid(),optimized_for=NULL WHERE id=(SELECT id FROM media_sources WHERE filename LIKE 'smart-%.png' ORDER BY created_at LIMIT 1) RETURNING id")
    [[ "$source_id" =~ ^[a-f0-9-]{36}$ ]]
    touch "$FIXTURE_DIR/kind-private/media/.optimization-pending"
    schedule_id=$(psql -XAtq -v ON_ERROR_STOP=1 -d "$control_db" -c "UPDATE scheduled_posts SET next_check=now(),scheduled_at=now() WHERE state='scheduled' RETURNING id")
    [[ "$schedule_id" =~ ^[a-f0-9-]{36}$ ]]
    "$app" serve >"$d/app.log" 2>&1 & app_pid=$!
    for _ in $(seq 1 30); do
        state=$(psql -XAtq -v ON_ERROR_STOP=1 -d "$control_db" -c "SELECT state FROM scheduled_posts WHERE id='$schedule_id'")
        if [[ "$state" = confirmed ]]; then break; fi
        sleep 1
    done
    [[ "$state" = confirmed ]]
    echo "PASS: no-traffic restart delivered the overdue post"
    for _ in $(seq 1 90); do
        ready=$(psql -XAtq -v ON_ERROR_STOP=1 -d "$media_db" -c "SELECT optimization_request IS NULL AND NOT optimization_failed AND optimized_for IS NOT NULL FROM media_sources WHERE id='$source_id'")
        if [[ "$ready" = t ]]; then break; fi
        sleep 1
    done
    [[ "$ready" = t ]]
    echo "PASS: no-traffic restart completed pending image preparation"
    exit 0
fi
# Check the same first-use guest endpoint diagnostic against the real product,
# not the synthetic test backend. Use the fixture CA and normal hostname
# validation; do not report session, CSRF or administrator credentials.
python3 - "$MANAGEMENT_URL/" "$d/cert.pem" <<'PYGUEST'
import importlib.util, pathlib, ssl, sys
spec=importlib.util.spec_from_file_location("installer_ingress", pathlib.Path("scripts/installer-ingress.py"))
ingress=importlib.util.module_from_spec(spec); spec.loader.exec_module(ingress)
result=ingress.probe_management(sys.argv[1], connect_address="127.0.0.1",
                                context=ssl.create_default_context(cafile=sys.argv[2]))
assert result["state"] == "guest-management-verified", result
assert result["tls_verified"] and not result["administrator_login_verified"]
print("PASS: first-use guest diagnostic verified actual native management over TLS without claiming login")
PYGUEST
python3 tests/support/management_https.py before
stop_app
# New optional installed language, deliberately added only after stopping
# the first process. No Rust or browser build occurs during this transition.
cat >"$FIXTURE_DIR/resources/lang/de.ftl" <<'FTL'
language-name = Deutsch
language-direction = ltr
settings = Einstellungen <Test>
FTL
printf 'invalid Fluent catalog\n' >"$FIXTURE_DIR/resources/lang/it.ftl"
export ACHRIX_TEST_INSTALLED_LANGUAGE=de
start_app
python3 tests/support/management_https.py after
if [[ "${ACHRIX_TEST_PUBLICATION_CRASH:-}" = 1 ]]; then
    for phase in stage prepared selected; do
        ACHRIX_TEST_CRASH_PHASE="$phase" ACHRIX_TEST_CRASH_PID="$app_pid" ACHRIX_TEST_CRASH_EXE="$app" python3 tests/support/management_https.py publication-crash
        stop_app
        start_app
        python3 tests/support/management_https.py publication-crash-resume
    done
fi
if [[ "${ACHRIX_TEST_PUBLICATION_CONCURRENCY:-}" = 1 ]]; then
    python3 tests/support/management_https.py publication-concurrency
fi
if [[ "${ACHRIX_TEST_TRANSPORT_BUDGETS:-}" = 1 ]]; then
    stop_budget_transport() {
        if [[ "$proxy_profile" = nginx-aligned ]]; then stop_proxy; fi
        stop_app
    }
    start_budget_transport() {
        start_app
        if [[ "$proxy_profile" = nginx-aligned ]]; then start_proxy; fi
    }
    stop_budget_transport
    ACHRIX_REQUEST_BODY_BYTES=65536 ACHRIX_UPLOAD_BODY_BYTES=1048576 start_budget_transport
    ACHRIX_TEST_BUDGET_PHASE=small python3 tests/support/management_https.py transport-budgets
    stop_budget_transport
    ACHRIX_REQUEST_BODY_BYTES=1048576 ACHRIX_UPLOAD_BODY_BYTES=4194304 start_budget_transport
    ACHRIX_TEST_BUDGET_PHASE=expanded python3 tests/support/management_https.py transport-budgets
    printf 'Expanded-budget fixture application RSS (KiB): %s\n' "$(ps -o rss= -p "$app_pid" | tr -d ' ')"
    stop_budget_transport
    start_budget_transport
fi
printf 'Product application RSS (KiB): %s\n' "$(ps -o rss= -p "$app_pid" | tr -d ' ')"
psql -X -At -v ON_ERROR_STOP=1 -d postgres -v prefix="$FIXTURE_PREFIX" <<'SQL'
SELECT 'Fixture DB connections: ' || replace(datname, :'prefix', '') || '=' || count(*) FROM pg_stat_activity WHERE starts_with(datname, :'prefix' || '_') AND backend_type='client backend' GROUP BY datname ORDER BY datname;
SQL
if [[ "$mode" = browser || "$mode" = host-browser ]]; then
    # Run the actual browser journey in this same owned, retained job.
    # Trust only the generated fixture certificate, not all HTTPS errors.
    export ACHRIX_TEST_CERT_SPKI
    ACHRIX_TEST_CERT_SPKI="$(openssl x509 -in "$d/cert.pem" -pubkey -noout | openssl pkey -pubin -outform DER | openssl dgst -sha256 -binary | base64 -w0)"
fi
if [[ "$mode" = browser ]]; then
    NODE_EXTRA_CA_CERTS="$d/cert.pem" node tests/support/management_browser.js
    echo 'PASS: repository-owned isolated Chromium management and recovery journeys'
    # This change is limited to the synthetic retained fixture. Exercise
    # the second site on a genuinely separate origin after same-host tests.
    export LINKED_DESTINATION_URL="https://127.0.0.1:$tls_port/team"
    psql -X -v ON_ERROR_STOP=1 -d "${FIXTURE_PREFIX}_control" -v origin="https://127.0.0.1:$tls_port" -v b="$SITE_B" <<'SQL' >/dev/null
UPDATE sites SET management_origin=:'origin' WHERE id=:'b'::uuid;
SQL
    ACHRIX_TEST_LINKED_BROWSER=1 node tests/support/management_browser.js
    psql -X -v ON_ERROR_STOP=1 -d "${FIXTURE_PREFIX}_control" -v origin="$MANAGEMENT_URL" -v b="$SITE_B" <<'SQL' >/dev/null
UPDATE sites SET management_origin=:'origin' WHERE id=:'b'::uuid;
SQL
    # Only the disposable fixture changes its public binding for this final
    # scenario. Management, public and preview now have dedicated hostnames.
    psql -X -v ON_ERROR_STOP=1 -d "${FIXTURE_PREFIX}_control" -v origin="https://127.0.0.4:$tls_port" -v b="$SITE_B" <<'SQL' >/dev/null
UPDATE sites SET public_origin=:'origin' WHERE id=:'b'::uuid;
SQL
    "$app" achrix:register-site "$SITE_A" --public-origin "$PUBLIC_URL" --management-origin "$MANAGEMENT_URL" --preview-origin "$PREVIEW_URL"
    node tests/support/theme_browser.js
    psql -X -v ON_ERROR_STOP=1 -d "${FIXTURE_PREFIX}_control" -v public="$PUBLIC_URL" -v a="$SITE_A" -v b="$SITE_B" <<'SQL' >/dev/null
UPDATE sites SET preview_origin=NULL WHERE id=:'a'::uuid;
UPDATE sites SET public_origin=:'public' WHERE id=:'b'::uuid;
SQL
fi
# Qualify the current catalog dependency, without changing valid binding
# ownership. Only this generated disposable Control database is affected.
[[ "$FIXTURE_PREFIX" =~ ^achrixt_[0-9a-f]{12}$ ]]
catalog_blocked=1
psql -X -v ON_ERROR_STOP=1 -d postgres -v db="${FIXTURE_PREFIX}_control" <<'SQL' >/dev/null
ALTER DATABASE :"db" WITH ALLOW_CONNECTIONS false;
SELECT pg_terminate_backend(pid,5000) FROM pg_stat_activity WHERE datname=:'db';
SQL
python3 tests/support/management_https.py catalog-outage
restore_catalog
python3 tests/support/management_https.py catalog-restored
if [[ -s "$d/budget-proxy-failure" ]]; then
    echo 'FAIL: reverse proxy did not preserve the native budget-rejection status' >&2
    cat "$d/budget-proxy-failure" >&2
    exit 1
fi
# Final actual browser host-effect journey: reuse the same TLS proxy and
# populated disposable site, but let the exact installed host own the app.
if [[ ( "$mode" = browser || "$mode" = host-browser ) && -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" ]]; then
    stop_app
    managed="$d/managed"
    captures="$d/managed-captures"
    mkdir -m 700 "$captures"
    helper="$ACHRIX_TEST_ARTIFACT_ROOT/scripts/host-lifecycle.py"
    export ACHRIX_TEST_WEB_HOST_ROOT="$managed" ACHRIX_TEST_WEB_CAPTURE_DIR="$captures"
    export ACHRIX_TEST_WEB_ENV="$d/managed.env"
    python3 - <<'PYWEB'
import os,pathlib
e=os.environ
path=pathlib.Path(e["ACHRIX_TEST_WEB_ENV"])
values={key:e[key] for key in ("APP_ENV","APP_DEBUG","APP_KEY","PATH","SESSION_COOKIE","SESSION_ENCRYPT")}
values["BCRYPT_ROUNDS"]="4"
if e.get("LD_LIBRARY_PATH"):values["LD_LIBRARY_PATH"]=e["LD_LIBRARY_PATH"]
path.write_text("".join(f"{k}={v}\n" for k,v in values.items()))
path.chmod(0o600)
PYWEB
    python3 "$helper" --root "$managed" configure --topology "$ACHRIX_TOPOLOGY_FILE" --environment "$ACHRIX_TEST_WEB_ENV" --port "$backend"
    managed_unit="achrix-$CONTROL_ID.service"
    managed_worker="achrix-$CONTROL_ID-web-operation.service"
    test "$(systemctl --user show "$managed_unit" --property=LoadState --value)" = not-found
    test "$(systemctl --user show "$managed_worker" --property=LoadState --value)" = not-found
    # The exact test-owned unit was configured in this block. Preserve
    # native data even if the browser assertion interrupts qualification.
    cleanup_managed() {
        if systemctl --user is-active --quiet "$managed_worker"; then systemctl --user stop "$managed_worker"; fi
        python3 "$helper" --root "$managed" remove --yes || {
            systemctl --user stop "$managed_unit" || true
            systemctl --user disable "$managed_unit" || true
        }
        cleanup
    }
    trap cleanup_managed EXIT
    python3 "$helper" --root "$managed" apply --artifact "$ACHRIX_TEST_HOST_ARTIFACT" --sha256 "$(sha256sum "$ACHRIX_TEST_HOST_ARTIFACT" | cut -d' ' -f1)" --yes
    python3 - <<'PYWEB'
import json,os,pathlib,subprocess,uuid
e=os.environ
credential,account=subprocess.check_output(["psql","-X","-At","-F",":","-d",e["FIXTURE_PREFIX"]+"_a","-c","SELECT c.id,a.id FROM accounts a JOIN credentials c ON c.id=a.local_credential_id WHERE c.login='owner' AND c.enabled AND a.enabled AND a.administrator"],text=True).strip().split(":")
site=e["SITE_A"]
data={"installation":e["CONTROL_ID"],"tasks":[{"id":str(uuid.uuid4()),"kind":"capture","principal":{"scope":"site:"+site,"account":int(account),"credential":credential},"context_site":site,"directory":e["ACHRIX_TEST_WEB_CAPTURE_DIR"]}]}
path=pathlib.Path(e["ACHRIX_TEST_WEB_HOST_ROOT"])/"web-operations.json"
path.write_text(json.dumps(data))
path.chmod(0o600)
PYWEB
    node tests/support/host_operations_browser.js
    python3 "$helper" --root "$managed" remove --yes
    trap cleanup EXIT
fi
echo 'PASS: isolated HTTPS transport and native process restart qualification'
