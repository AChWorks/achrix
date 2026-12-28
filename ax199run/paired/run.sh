#!/usr/bin/env bash
set -euo pipefail
umask 077
here="$(cd "$(dirname "$0")" && pwd)"
workspace="$(dirname "$here")"
repo="$(dirname "$workspace")/achrix-inspect-20261029"
tools="$(dirname "$workspace")/achrix-laravel-assessment-20261211"
if ! grep -qx 'server stopped' "$workspace/repeat.log"; then
    echo "BLOCKED: repeat.log has no server stopped marker"
    exit 1
fi
cd "$here/source"
mkdir -p "$here/tmp" "$here/cargo"
export TMPDIR="$here/tmp" CARGO_HOME="$here/cargo" CARGO_NET_OFFLINE=true
export CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0
export PATH="$tools/pg-portable/root/usr/lib/postgresql/17/bin:$PATH"
export LD_LIBRARY_PATH="$tools/pg-portable/root/usr/lib/x86_64-linux-gnu"
export ACHRIX_TEST_NGINX="$tools/nginx-portable.7zQYt5tY/root/usr/sbin/nginx"
export ACHRIX_TEST_NJS_MODULE="$tools/nginx-portable.7zQYt5tY/root/usr/lib/nginx/modules/ngx_http_js_module.so"
test -f "$ACHRIX_TEST_NJS_MODULE"
initdb -V
"$ACHRIX_TEST_NGINX" -v
cp -a --reflink=auto "$HOME/.cargo/registry" "$CARGO_HOME/"
cp -a --reflink=auto "$repo/target" ./target
cargo build --locked --offline
cargo test --locked --offline --test accounts --test ingress_sessions --test web_management --no-run
pgdir="$(mktemp -d "$here/tmp/pg.XXXXXXXX")"
cleanup_pg() {
    if [[ -f "$pgdir/data/PG_VERSION" ]] && pg_ctl -D "$pgdir/data" status >/dev/null 2>&1; then
        if pg_ctl -D "$pgdir/data" -m fast -w stop; then
            rm -rf -- "$pgdir"
            echo "PAIRED PostgreSQL stopped and owned cluster removed"
        else
            echo "ERROR: owned PostgreSQL did not stop; retained $pgdir"
            return 1
        fi
    else
        rm -rf -- "$pgdir"
    fi
}
trap cleanup_pg EXIT
export PGHOST=127.0.0.1 PGPORT="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')" PGUSER=postgres PGPASSWORD="$(openssl rand -hex 24)"
printf '%s\n' "$PGPASSWORD" >"$pgdir/pass"
initdb -U postgres -D "$pgdir/data" -A scram-sha-256 --pwfile="$pgdir/pass" --locale=C -E UTF8
pg_ctl -D "$pgdir/data" -o "-k $pgdir -h 127.0.0.1 -p $PGPORT" -l "$pgdir/server.log" -w start
ACHRIX_TEST_POSTGRES=1 ACHRIX_TEST_PUBLICATION_GROWTH=1 bash "$here/focused.sh"
