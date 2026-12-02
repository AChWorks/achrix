#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
set -Eeuo pipefail
stage=browser_prerequisites
failure_line=0
trap 'failure_line=$LINENO' ERR
umask 077
scope=${1:-all}
if [[ $# -gt 1 || ( $scope != all && $scope != notes && $scope != oauth ) ]]; then
  echo 'Usage: scripts/validate-admin-browser.sh [all|notes|oauth]' >&2; exit 2
fi
repository=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repository"
export GOWORK=off
original_modcache=$(go env GOMODCACHE)
required_go=$(<"$repository/scripts/validation-go-version")
if [[ $(id -u) == 0 ]]; then echo 'Run browser validation as a non-root user' >&2; exit 1; fi
if [[ $(go env GOVERSION) != "go$required_go" || $(go env GOSUMDB) == off ]]; then echo "Go $required_go with checksum verification is required" >&2; exit 1; fi
# Keep the already verified toolchain when the isolated dependency cache is cold.
export PATH="$(go env GOROOT)/bin:$PATH"
node=${ACHRIX_BROWSER_NODE:-node}
if [[ $("$node" --version) != v24.21.0 ]]; then echo 'Node 24.21.0 is required for this test-only browser profile' >&2; exit 1; fi
: "${ACHRIX_PLAYWRIGHT_MODULE:?set the installed Playwright module directory}"
: "${PLAYWRIGHT_BROWSERS_PATH:?set the installed Playwright browsers directory}"
"$node" -e 'if(require(process.env.ACHRIX_PLAYWRIGHT_MODULE+"/package.json").version!=="1.63.0")process.exit(1)'
if [[ -n ${ACHRIX_PG_BIN:-} ]]; then export PATH="$ACHRIX_PG_BIN:$PATH"; fi
for tool in initdb pg_ctl createdb; do
 if [[ $("$tool" --version | awk '{print $3}') != 18.6 ]]; then echo 'PostgreSQL 18.6 is required' >&2; exit 1; fi
done
validation_root=$(mktemp -d /tmp/achrix-admin-browser.XXXXXXXX)
start_attempted=0
fixture_pid=''
fixture_done=done
cleanup() {
 result=$?
 keep_resources=0
 if [[ -n $fixture_pid ]]; then
  if [[ ! -f $validation_root/$fixture_done ]]; then printf 'FAIL\n' > "$validation_root/$fixture_done"; fi
  if ! wait "$fixture_pid"; then
   if [[ $result == 0 ]]; then result=1; stage=browser_fixture_exit; fi
  fi
  if [[ $result == 0 ]]; then cat "$validation_root/fixture.log"; fi
 fi
 if [[ $start_attempted == 1 ]]; then
  if pg_ctl -D "$validation_root/database" -m fast -t 10 -w stop >/dev/null; then
   :
  else
   stop_result=$?
   echo "Browser validation cleanup: PostgreSQL stop exited $stop_result; reconciling stopped state" >&2
   if [[ $result == 0 ]]; then result=$stop_result; stage=postgres_stop; fi
  fi
  if pg_ctl -D "$validation_root/database" status >/dev/null 2>&1; then
   keep_resources=1
  else
   status_result=$?
   if [[ $status_result != 3 || -e $validation_root/database/postmaster.pid ]]; then keep_resources=1; fi
  fi
  if [[ $keep_resources == 1 && $result == 0 ]]; then result=1; stage=postgres_stop; fi
 fi
 if [[ -d $validation_root/module-cache ]] && ! GOMODCACHE="$validation_root/module-cache" go clean -modcache; then
  if [[ $result == 0 ]]; then result=1; stage=module_cache_cleanup; fi
 fi
 if [[ $result != 0 ]]; then
  if ! python3 "$repository/scripts/validation_diagnostics.py" "$validation_root" "$stage" "$result" "$failure_line" >&2; then
   echo "Failure evidence capture failed; retaining task directory: $validation_root" >&2
   exit "$result"
  fi
 fi
 if [[ $keep_resources == 1 ]]; then
    echo "Task cluster stop is unverified; retained resources: $validation_root" >&2
    exit "$result"
  fi
 if rm -rf -- "$validation_root"; then
  :
 else
  remove_result=$?
  echo "Browser validation cleanup failed: task directory removal exited $remove_result; primary exit $result" >&2
  if [[ $result == 0 ]]; then result=$remove_result; stage=workspace_cleanup; fi
  if [[ -d $validation_root ]]; then
   python3 "$repository/scripts/validation_diagnostics.py" "$validation_root" "$stage" "$result" "$failure_line" >&2 || echo "Cleanup evidence capture failed; retained $validation_root" >&2
  fi
 fi
 exit "$result"
}
trap cleanup EXIT
stage=postgres_start
mkdir "$validation_root/socket"
initdb -D "$validation_root/database" -A trust --no-locale -E UTF8 >/dev/null
start_attempted=1
pg_ctl -D "$validation_root/database" -l "$validation_root/postgres.log" -o "-k $validation_root/socket -h ''" -w start >/dev/null
export PGHOST="$validation_root/socket" PGPORT=5432 PGUSER=$(id -un)
if [[ $scope == all || $scope == notes ]]; then
  createdb -T template0 achrix_admin_test
  stage=isolated_consumer
  # Consumer-owned fixture source only: the complete SDK comes from Go resolution.
  cp -R fixtures/notes "$validation_root/consumer"
  export GOMODCACHE="$validation_root/module-cache"
  if [[ ${GITHUB_ACTIONS:-} == true && ${ACHRIX_CONSUMER_CACHE:-} == "${RUNNER_TEMP:?}/achrix-consumer-module-cache" ]]; then
    export GOMODCACHE="$ACHRIX_CONSUMER_CACHE"
  fi
  cd "$validation_root/consumer"
  go mod download
  go mod verify
  python3 "$repository/scripts/verify_consumer.py" source "$repository" "$validation_root/modules.json"
  # Catalog expectations use the same verified normal module resolution, not
  # a second set of translations or text read back from the browser.
  export ACHRIX_NOTES_ADMIN_CATALOG_DIR="$(go list -m -f '{{.Dir}}' github.com/AChWorks/achrix/admin)/locales"
  export ACHRIX_NOTES_IDENTITY_CATALOG_DIR="$(go list -m -f '{{.Dir}}' github.com/AChWorks/achrix/identity)/admin/locales"
  export ACHRIX_NOTES_MEDIA_CATALOG_DIR="$(go list -m -f '{{.Dir}}' github.com/AChWorks/achrix/media)/admin/locales"
  export NOTES_ADMIN_BROWSER=1 NOTES_ADMIN_BROWSER_ROOT="$validation_root"
  export NOTES_ADMIN_TEST_DSN="host=$validation_root/socket port=5432 user=$(id -un) dbname=achrix_admin_test sslmode=disable"
  stage=browser_fixture
  go test -vet=off -race -count=1 -timeout=240s -run '^TestAdminBrowserFixture$' -v . > "$validation_root/fixture.log" 2>&1 &
  fixture_pid=$!
  for ((attempt=0; attempt<900; attempt++)); do
   if [[ -f $validation_root/fixture.json ]]; then break; fi
   if ! kill -0 "$fixture_pid" 2>/dev/null; then echo "Browser fixture exited before readiness; see retained private evidence" >&2; exit 1; fi
   sleep 0.1
  done
  if [[ ! -f $validation_root/fixture.json ]]; then echo 'Browser fixture startup deadline exceeded' >&2; exit 1; fi
  stage=https_browser
  NODE_EXTRA_CA_CERTS="$validation_root/fixture-ca.pem" "$node" "$repository/scripts/admin_browser.cjs" "$validation_root/fixture.json"
  printf 'PASS\n' > "$validation_root/done"
  wait "$fixture_pid"
  fixture_pid=''
  cat "$validation_root/fixture.log"
  echo 'Actual HTTPS browser/normal SDK/Identity/Media/Admin proof passed'

fi
if [[ $scope == all || $scope == oauth ]]; then
  createdb -T template0 achrix_oauth_test
  # A separate product-composed OAuth issuer uses the same private PostgreSQL
  # cluster, but its own guarded database. The Chrome test does not weaken the
  # no-public-issuer release gate or add Node dependencies to runtime modules.
  export GOMODCACHE="$original_modcache"
  stage=oauth_browser_fixture
  fixture_done=oauth-done
  export ACHRIX_OAUTH_BROWSER=1 ACHRIX_OAUTH_BROWSER_ROOT="$validation_root"
  export ACHRIX_OAUTH_TEST_ROOT="$validation_root"
  export ACHRIX_OAUTH_TEST_DSN="host=$validation_root/socket port=5432 user=$(id -un) dbname=achrix_oauth_test sslmode=disable"
  ( cd "$repository/oauth" && go test -vet=off -race -count=1 -timeout=220s -run '^TestOAuthBrowserFixture$' -v . ) > "$validation_root/oauth-fixture.log" 2>&1 &
  fixture_pid=$!
  for ((attempt=0; attempt<900; attempt++)); do
   if [[ -f $validation_root/oauth-fixture.json ]]; then break; fi
   if ! kill -0 "$fixture_pid" 2>/dev/null; then echo 'OAuth browser fixture exited before readiness; see private evidence' >&2; exit 1; fi
   sleep 0.1
  done
  if [[ ! -f $validation_root/oauth-fixture.json ]]; then echo 'OAuth browser fixture startup deadline exceeded' >&2; exit 1; fi
  stage=oauth_https_browser
  "$node" "$repository/scripts/oauth_browser.cjs" "$validation_root/oauth-fixture.json"
  printf 'PASS\n' > "$validation_root/oauth-done"
  wait "$fixture_pid"
  fixture_pid=''
  cat "$validation_root/oauth-fixture.log"
  echo 'Actual HTTPS Chromium product login/consent/OAuth2/Bridge proof passed'
fi
