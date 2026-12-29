# SPDX-License-Identifier: MPL-2.0
# Sourced by check-postgres.sh in its own disposable subshell.
set -euo pipefail
[[ "$ACHRIX_TEST_POSTGRES" = 1 && "$prefix" =~ ^achrixt_[0-9a-f]{12}$ ]]
test "$work" = "$FIXTURE_DIR"
test -f "$work/capture-proof/site.zip"
source_app="$app"
# An archive of the candidate keeps test migrations out of production builds.
mkdir "$work/evolution"
git archive HEAD | tar -x -C "$work/evolution"
declare -A probe
for kind in control site; do
    files=("$work/evolution/database/migrations/$kind/"*.rs)
    printf -v "probe[$kind]" '%04d_physical_probe' "$((${#files[@]} + 1))"
    file="$work/evolution/database/migrations/$kind/${probe[$kind]}.rs"
    test ! -e "$file"
    cat >"$file" <<'RS'
// SPDX-License-Identifier: MPL-2.0
use laravel::db::Transaction;
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE INDEX evolution_first ON public.achrix_ownership(instance_id)").statement().await?;
    tx.query("CREATE INDEX evolution_second ON public.achrix_ownership(installation_id)").statement().await?;
    Ok(())
}
RS
done
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
# Keep the installed test executable and ordinary build outputs separate.
cat >>"$work/evolution/Cargo.toml" <<'TOML'

[[bin]]
name = "achrix-evolution"
path = "src/main.rs"
TOML
(cd "$work/evolution" && unset ACHRIX_BUILD_SOURCE && cargo build --locked --bin achrix-evolution --config 'profile.dev.package.achrix.codegen-units=117')
app="$CARGO_TARGET_DIR/debug/achrix-evolution"
test "$source_app" != "$app"
plan() {
    "$app" achrix:host-plan | python3 -c '
import json,sys
targets=json.load(sys.stdin)["targets"]
count,control,site,a,b=sys.argv[1:]
expected={"control":[control] if int(count)==3 else [],
          "site-pool:"+a:[site] if int(count)>=2 else [],
          "site-pool:"+b:[site] if int(count)>=1 else []}
assert len(targets)==3 and {t["scope"]:t["pending"] for t in targets}==expected' \
        "$1" "${probe[control]}" "${probe[site]}" "$pool_a" "$pool_b"
}
check_history() {
    local scope=$1 kind=$2 batch=$3 expected
    expected="$(migration_names "$kind" | sed 's/$/:1/')"
    if [[ "$batch" != pending ]]; then
        expected+=$'\n'"${probe[$kind]}:$batch"
    fi
    test "$(admin -At -d "${prefix}_$scope" -c "SELECT migration || ':' || batch FROM migrations ORDER BY id")" = "$expected"
}
schema() {
    pg_dump --schema-only --no-owner --no-privileges -d "${prefix}_$1" |
        sed -E '/^\\(un)?restrict /d;s/'"${prefix}_$1"'/FIXTURE/g'
}
plan 3
expect_failure pending-control "incompatible migration history" "$app" achrix:ready
expect_failure pending-control-pool "Complete Control migration" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
migrate control
plan 2
migrate "site-pool:$pool_a"
plan 1
"$app" achrix:ready --site "$a"
admin -d "${prefix}_b" -c 'CREATE INDEX evolution_second ON public.achrix_ownership(installation_id)' >/dev/null
expect_failure interrupted-pool "evolution_second" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_b" "$app" migrate --force
check_history b site pending
test "$(admin -At -d "${prefix}_b" -c "SELECT to_regclass('public.evolution_first') IS NULL")" = t
admin -d "${prefix}_b" -c 'DROP INDEX public.evolution_second' >/dev/null
plan 1
migrate "site-pool:$pool_b"
migrate "site-pool:$pool_a"
migrate control
plan 0
check_history control control 2
for scope in a b; do check_history "$scope" site 2; done
"$app" achrix:ready --site "$b"
expect_failure older-binary "incompatible migration history" "$source_app" achrix:ready
export ACHRIX_TOPOLOGY_FILE="$work/fresh.json"
migrate control
bundle="$work/capture-proof/site.zip"
restore_old() { "$app" achrix:restore-site --site "$a" --bundle "$bundle" --sha256 "$(sha256sum "$bundle"|cut -d' ' -f1)"; }
restore_old
restore_old
check_history fresh_control control 1
check_history fresh_site site 1
schema control >"$work/upgraded-control"
schema fresh_control >"$work/fresh-control"
schema a >"$work/upgraded-site"
schema fresh_site >"$work/fresh-site"
cmp "$work/upgraded-control" "$work/fresh-control"
cmp "$work/upgraded-site" "$work/fresh-site"
cmp "$work/a/avatars/1" "$work/fresh-private/avatars/1"
test -n "$(find "$work/fresh-private/media/originals" -type f -print -quit)"
echo 'PASS: fresh/upgrade schema equivalence, interrupted physical pool rollback and exact resume, previous capture, Media and avatar'

(cd "$work/evolution" && unset ACHRIX_BUILD_SOURCE &&
    GUIDED_TOPOLOGY_FILE="$work/guided.json" BCRYPT_ROUNDS=4 cargo test --locked --config 'profile.test.package.achrix.codegen-units=117' --test guided_setup postgres_guided_evolution -- --ignored --nocapture)
