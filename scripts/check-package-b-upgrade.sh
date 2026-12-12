#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Only inside the disposable owner-scoped PostgreSQL fixture.
set -euo pipefail
test "${ACHRIX_TEST_POSTGRES:-}" = 1
[[ "$FIXTURE_PREFIX" =~ ^achrixt_[0-9a-f]{12}$ ]]
app="$(realpath "$1")"
old="$(realpath "$2")"
old_app="$old/target/debug/achrix"
source=cf45667e5acf81723da7fe65640cba7520a8910c
test "$(cat "$old/source-commit")" = "$source"
test -x "$old_app"
test -f "$old/public/build/.vite/manifest.json"
test "$(sha256sum "$old_app" | cut -d' ' -f1)" != "$(sha256sum "$app" | cut -d' ' -f1)"
printf 'Prior source: %s\n' "$source"
sha256sum "$old_app" "$app"
# Reuse the existing locked dependency cache; keep the actual candidate
# executable independent of compilation of the prior source test harness.
checkout="$FIXTURE_DIR/prior-source"
mkdir "$checkout"
git archive "$source" | tar -x -C "$checkout"
cp "$app" "$FIXTURE_DIR/candidate"
mkdir "$FIXTURE_DIR/next-assets"
mv "$FIXTURE_DIR/public/build" "$FIXTURE_DIR/resources/views" "$FIXTURE_DIR/resources/lang" "$FIXTURE_DIR/next-assets/"
cp -a "$old/public/build" "$FIXTURE_DIR/public/"
cp -a "$old/resources/views" "$old/resources/lang" "$FIXTURE_DIR/resources/"
python3 - <<'PY'
import json,os,pathlib
d=pathlib.Path(os.environ["FIXTURE_DIR"])
t=json.loads(pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_text())
t.pop("control_management_url",None)
t["sites"]=[site for site in t["sites"] if site["id"]==os.environ["SITE_A"]]
(d/"prior-single.json").write_text(json.dumps(t))
PY
for target in control "site:$SITE_A" "site:$SITE_B"; do
    ACHRIX_MIGRATION_TARGET="$target" "$old_app" migrate --force
done
"$old_app" achrix:register-site "$SITE_A" --public-origin https://a.example.test --management-origin https://manage-a.example.test
printf 'retained-package-b-private-data\n' >"$FIXTURE_DIR/a/retained.txt"
target_dir="$(realpath target)"
# Reuse third-party compiled dependencies only. The package's generated
# migration metadata is source-specific; a git archive preserves old mtimes
# and must not reuse a newer package's build-script output.
CARGO_TARGET_DIR="$target_dir" cargo clean -p achrix
restore_candidate() {
    cd "$(git rev-parse --show-toplevel)"
    CARGO_TARGET_DIR="$target_dir" cargo clean -p achrix >/dev/null
    mkdir -p "$(dirname "$app")"
    cp "$FIXTURE_DIR/candidate" "$app"
}
trap restore_candidate EXIT
(
    cd "$checkout"
    CARGO_TARGET_DIR="$target_dir" ACHRIX_TOPOLOGY_FILE="$FIXTURE_DIR/prior-single.json" cargo test --locked --offline --test ingress_sessions postgres_initial_site -- --ignored --nocapture
)
"$old_app" achrix:register-site "$SITE_B" --public-origin https://a.example.test --management-origin https://manage-a.example.test --public-base-path /news --management-base-path /team
(
    cd "$checkout"
    CARGO_TARGET_DIR="$target_dir" BCRYPT_ROUNDS=4 cargo test --locked --offline --test accounts postgres_accounts -- --ignored --nocapture
)
for scope in a b; do
    test "$(psql -X -At -d "${FIXTURE_PREFIX}_$scope" -c 'SELECT count(*) FROM migrations')" = 7
    test "$(psql -X -At -d "${FIXTURE_PREFIX}_$scope" -c "SELECT to_regclass('theme_revisions') IS NULL")" = t
done
printf 'public fixture\n' >"$FIXTURE_DIR/public/asset.txt"
export ACHRIX_TEST_UPGRADE_FROM="$old"
ACHRIX_TEST_HTTPS=check bash scripts/check-management-https.sh "$FIXTURE_DIR/candidate"
