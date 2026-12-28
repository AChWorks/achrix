set -euo pipefail
umask 077
base=$(realpath ../achrix-laravel-assessment-20261211)
export PATH="$base/pg-portable/root/usr/lib/postgresql/17/bin:$PATH" LD_LIBRARY_PATH="$base/pg-portable/root/usr/lib/x86_64-linux-gnu"
export ACHRIX_TEST_NGINX=$(echo "$base"/nginx-portable.*/root/usr/sbin/nginx)
export ACHRIX_TEST_NJS_MODULE=$(echo "$base"/nginx-portable.*/root/usr/lib/nginx/modules/ngx_http_js_module.so)
initdb -V
"$ACHRIX_TEST_NGINX" -v
test -f "$ACHRIX_TEST_NJS_MODULE"
test "$(git rev-parse HEAD)" = 8e3549638a4b5ddbfff83d969c8e8c8d48a900de
git diff --exit-code HEAD
export CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0
cargo test --locked --lib
cargo build --locked
cargo test --locked --tests --no-run
d=$(mktemp -d)
export PGHOST=127.0.0.1 PGPORT=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])') PGUSER=postgres PGPASSWORD=$(openssl rand -hex 24)
printf '%s\n' "$PGPASSWORD" >"$d/pass"
initdb -U postgres -D "$d/data" -A scram-sha-256 --pwfile="$d/pass" --locale=C -E UTF8
pg_ctl -D "$d/data" -o "-k $d -h 127.0.0.1 -p $PGPORT" -l "$d/server.log" -w start
trap 'pg_ctl -D "$d/data" -m fast -w stop && rm -rf -- "$d"' EXIT
ACHRIX_TEST_POSTGRES=1 ACHRIX_TEST_PUBLICATION_GROWTH=1 bash scripts/check-postgres.sh
echo PASS-selection
