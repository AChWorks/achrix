#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Called within check-postgres.sh's owned disposable database/roots.
set -euo pipefail
test "${ACHRIX_TEST_POSTGRES:-}" = 1
: "${FIXTURE_DIR:?Requires check-postgres.sh}"
: "${FIXTURE_PREFIX:?Requires check-postgres.sh}"
[[ "$FIXTURE_PREFIX" =~ ^achrixt_[0-9a-f]{12}$ ]]
app="$(realpath "$1")"
old="$(realpath "$2")"
old_app="$old/target/debug/achrix"
test -x "$old_app"
test -x "$app"
test "$(sha256sum "$old_app" | cut -d' ' -f1)" != "$(sha256sum "$app" | cut -d' ' -f1)"
test "$(cat "$old/source-commit")" = 290d1e0d2c39edb69f23450ea4d5f499fac3de4b
test -f "$old/public/build/.vite/manifest.json"
printf 'Prior source: %s\n' "$(cat "$old/source-commit")"
sha256sum "$old_app" "$app"
python3 - <<'PY'
import json,os,pathlib
d=pathlib.Path(os.environ["FIXTURE_DIR"])
t=json.loads(pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_text())
for site in t["sites"]:
    site.pop("publication_root",None)
(d/"prior-topology.json").write_text(json.dumps(t))
t.pop("control_management_url",None)
t["sites"]=[site for site in t["sites"] if site["id"]==os.environ["SITE_A"]]
(d/"prior-single.json").write_text(json.dumps(t))
PY
# Keep current and previous assets separate until the old process is stopped.
mkdir "$FIXTURE_DIR/next-assets"
mv "$FIXTURE_DIR/public/build" "$FIXTURE_DIR/resources/views" "$FIXTURE_DIR/resources/lang" "$FIXTURE_DIR/next-assets/"
cp -a "$old/public/build" "$FIXTURE_DIR/public/"
cp -a "$old/resources/views" "$old/resources/lang" "$FIXTURE_DIR/resources/"
prior="$FIXTURE_DIR/prior-topology.json"
for target in control "site:$SITE_A" "site:$SITE_B"; do
    ACHRIX_TOPOLOGY_FILE="$prior" ACHRIX_MIGRATION_TARGET="$target" "$old_app" migrate --force
done
ACHRIX_TOPOLOGY_FILE="$prior" "$old_app" achrix:register-site "$SITE_A" --public-origin https://a.example.test --management-origin https://manage-a.example.test
printf 'retained-package-a-private-data\n' >"$FIXTURE_DIR/a/retained.txt"
# Use the prior source's native test harness for protected bootstrap and
# account fixtures; all actual HTTP sessions are then established by the
# independently built prior executable.
(
    cd "$old"
    ACHRIX_TOPOLOGY_FILE="$FIXTURE_DIR/prior-single.json" cargo test --locked --offline --test ingress_sessions postgres_initial_site -- --ignored --nocapture
)
ACHRIX_TOPOLOGY_FILE="$prior" "$old_app" achrix:register-site "$SITE_B" --public-origin https://a.example.test --management-origin https://manage-a.example.test --public-base-path /news --management-base-path /team
(
    cd "$old"
    ACHRIX_TOPOLOGY_FILE="$prior" BCRYPT_ROUNDS=4 cargo test --locked --offline --test accounts postgres_accounts -- --ignored --nocapture
)
for scope in a b; do
    test "$(psql -X -At -d "${FIXTURE_PREFIX}_$scope" -c 'SELECT count(*) FROM migrations')" = 2
    test "$(psql -X -At -d "${FIXTURE_PREFIX}_$scope" -c "SELECT to_regclass('editorial_content') IS NULL")" = t
done
printf 'public fixture\n' >"$FIXTURE_DIR/public/asset.txt"
export ACHRIX_TEST_UPGRADE_FROM="$old"
ACHRIX_TEST_HTTPS=check bash scripts/check-management-https.sh "$app"
