#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
set -Eeuo pipefail
umask 077
stage=toolchain
failure_line=0
trap 'failure_line=$LINENO' ERR

# Default remains complete; select independently owned validation profiles.
scope=${1:-full}
if [[ $# -gt 1 || ! $scope =~ ^[a-z][a-z0-9-]*(,[a-z][a-z0-9-]*)*$ ]]; then
  echo 'Usage: scripts/validate.sh [full|component[,component...]|consumer|notes-unit]' >&2; exit 2
fi
selected() { [[ $scope == full || ,$scope, == *,$1,* ]]; }

repository=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repository"
export GOWORK=off
required_go=$(<"$repository/scripts/validation-go-version")
module_names=$(python3 -c 'import sys; sys.path.insert(0,"scripts"); from modules import inventory; print(" ".join(m["name"] for m in inventory()))')
if [[ $scope != full ]]; then
  IFS=, read -ra requested <<< "$scope"
  for name in "${requested[@]}"; do
    if [[ $name != consumer && $name != notes-unit && " $module_names " != *" $name "* ]]; then
      echo "Unknown validation component: $name" >&2; exit 2
    fi
  done
fi
if [[ $(go env GOVERSION) != "go$required_go" ]]; then
  echo "Go $required_go is required for the documented proof" >&2; exit 1
fi
if [[ $(go env GOSUMDB) == off ]]; then
  echo 'Checksum verification must remain enabled' >&2; exit 1
fi
# Retain the already verified toolchain when the dependency module cache becomes
# cold; an older bootstrap Go need not download that identical SDK a second time.
export PATH="$(go env GOROOT)/bin:$PATH"
validation_root=$(mktemp -d /tmp/achrix-validation.XXXXXXXX)
start_attempted=0
cleanup() {
  result=$?
  keep_resources=0
  if [[ $start_attempted == 1 ]]; then
    if pg_ctl -D "$validation_root/database" -m fast -t 10 -w stop >/dev/null; then
      :
    else
      stop_result=$?
      echo "Validation cleanup: PostgreSQL stop exited $stop_result; reconciling stopped state" >&2
      if [[ $result == 0 ]]; then result=$stop_result; stage=postgres_stop; fi
    fi
    # pg_ctl status exit 3 means no running server. Require the owned PID file
    # to be absent too; permission/unknown state or a starting postmaster stays.
    if pg_ctl -D "$validation_root/database" status >/dev/null 2>&1; then
      keep_resources=1
    else
      status_result=$?
      if [[ $status_result != 3 || -e $validation_root/database/postmaster.pid ]]; then keep_resources=1; fi
    fi
    if [[ $keep_resources == 1 && $result == 0 ]]; then result=1; stage=postgres_stop; fi
  fi
  # Go's module cache is intentionally read-only. Use Go's supported cleanup on
  # this exact task-owned cache rather than trying to remove protected files.
  if [[ -d $validation_root/module-cache ]]; then
    if ! GOMODCACHE="$validation_root/module-cache" go clean -modcache; then
      echo "Validation cleanup failed: module cache" >&2
      if [[ $result == 0 ]]; then result=1; stage=module_cache_cleanup; fi
    fi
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
    echo "Validation cleanup failed: task directory removal exited $remove_result; primary exit $result" >&2
    if [[ $result == 0 ]]; then result=$remove_result; stage=workspace_cleanup; fi
    if [[ -d $validation_root ]]; then
      python3 "$repository/scripts/validation_diagnostics.py" "$validation_root" "$stage" "$result" "$failure_line" >&2 || echo "Cleanup evidence capture failed; retained $validation_root" >&2
    fi
  fi
  exit "$result"
}
trap cleanup EXIT
stage=format
scripts/check-gofmt.sh
stage=quality_tools
scripts/setup-quality-tools.sh "$validation_root/quality-tools"
quality_bin="$validation_root/quality-tools/bin"
python3 scripts/modules.py check
mapfile -t module_directories < <(python3 scripts/modules.py directories)
read -ra module_names_array <<< "$module_names"
stage=component_analysis
for index in "${!module_directories[@]}"; do
  module_directory=${module_directories[index]}
  name=${module_names_array[index]}
  selected "$name" || continue
  (
    cd "$repository/$module_directory"
    "$quality_bin/staticcheck" ./...
    "$quality_bin/govulncheck" -test -db https://vuln.go.dev -show version,verbose ./...
    go vet ./...
    go mod verify
  )
done
# In-process modules require no PostgreSQL setup.
for index in "${!module_directories[@]}"; do
  module_directory=${module_directories[index]}
  name=${module_names_array[index]}
  selected "$name" || continue
  case "$name" in audit|identity|media|oauth) continue;; esac
  timeout=90s
  if [[ $name == core ]]; then timeout=30s; fi
  (cd "$repository/$module_directory" && go test -vet=off -race -count=1 -timeout="$timeout" ./...)
done
if selected notes-unit && ! selected consumer; then
  stage=consumer_unit
  (
    cd "$repository/fixtures/notes"
    "$quality_bin/staticcheck" ./internal/... ./cmd/...
    "$quality_bin/govulncheck" -test -db https://vuln.go.dev -show version,verbose ./internal/... ./cmd/...
    go vet ./internal/... ./cmd/...
    go mod verify
    go test -vet=off -race -count=1 -timeout=60s ./internal/... ./cmd/...
  )
fi
if ! selected audit && ! selected identity && ! selected media && ! selected oauth && ! selected consumer; then
  echo "Selected component validation verified: $scope"
  exit 0
fi

stage=postgres_prerequisites
if [[ -n ${ACHRIX_PG_BIN:-} ]]; then export PATH="$ACHRIX_PG_BIN:$PATH"; fi
for tool in initdb pg_ctl psql createdb pg_dump pg_restore; do
  command -v "$tool" >/dev/null
  if [[ $("$tool" --version | awk '{print $3}') != 18.6 ]]; then
    echo 'PostgreSQL 18.6 tools are required for the documented proof' >&2; exit 1
  fi
done
if [[ $(id -u) == 0 ]]; then echo 'Run validation as a non-root user' >&2; exit 1; fi

stage=postgres_start
mkdir "$validation_root/socket"
initdb -D "$validation_root/database" -A trust --no-locale -E UTF8 >/dev/null
# A mode-0700 task-owned directory and Unix socket only; no host DB/service/port is used.
start_attempted=1
pg_ctl -D "$validation_root/database" -l "$validation_root/postgres.log" \
  -o "-k $validation_root/socket -h ''" -w start >/dev/null
export PGHOST="$validation_root/socket" PGPORT=5432 PGUSER
PGUSER=$(id -un)
stage=component_tests
# Preserve each selected persisted component's existing DSN/restore contract.
dsn() { printf 'host=%s port=%s user=%s dbname=%s sslmode=disable' "$PGHOST" "$PGPORT" "$PGUSER" "$1"; }
if selected audit; then
  createdb -T template0 achrix_audit_test
  (cd "$repository/audit" && ACHRIX_AUDIT_TEST_DSN=$(dsn achrix_audit_test) go test -vet=off -race -count=1 -timeout=90s ./...)
fi
if selected identity; then
  createdb -T template0 achrix_identity_test
  createdb -T template0 achrix_admin_test
  (cd "$repository/identity" && ACHRIX_IDENTITY_TEST_DSN=$(dsn achrix_identity_test) ACHRIX_ADMIN_TEST_DSN=$(dsn achrix_admin_test) go test -vet=off -race -count=1 -timeout=90s ./...)
fi
if selected media; then
  createdb -T template0 achrix_media_test
  mkdir -m 0700 "$validation_root/media-module"
  (cd "$repository/media" && ACHRIX_MEDIA_TEST_DSN=$(dsn achrix_media_test) ACHRIX_MEDIA_TEST_ROOT="$validation_root/media-module" go test -vet=off -race -count=1 -timeout=90s ./...)
fi
if selected oauth; then
  createdb -T template0 achrix_oauth_test
  createdb -T template0 achrix_oauth_restore
  export ACHRIX_OAUTH_TEST_ROOT="$validation_root"
  export ACHRIX_OAUTH_TEST_DSN=$(dsn achrix_oauth_test)
  (cd "$repository/oauth" && go test -vet=off -race -count=1 -timeout=90s ./...)
  # Leave a deterministic retained dataset only once, after other tests.
  (cd "$repository/oauth" && ACHRIX_OAUTH_RESTORE_SEED=1 go test -vet=off -race -count=1 -timeout=90s -run '^TestSeedOAuthRetainedStateForRestore$' .)
  unset ACHRIX_OAUTH_TEST_DSN

  stage=oauth_restore
  # Native trusted whole-schema capture after OAuth ingress/tests stop. Never
  # export raw client secrets, browser cookies, codes or refresh credentials.
  pg_dump -Fc -Z0 --no-owner --no-acl -f "$validation_root/oauth.dump" achrix_oauth_test
  (cd "$validation_root" && sha256sum oauth.dump > oauth.dump.sha256 && sha256sum -c oauth.dump.sha256)
  pg_restore --exit-on-error --no-owner --no-acl -d achrix_oauth_restore "$validation_root/oauth.dump"
  for table in grants ceremonies codes access_tokens refresh_tokens schema_migrations; do
    for database in achrix_oauth_test achrix_oauth_restore; do
      PGTZ=UTC psql -XAt -d "$database" -c "SELECT row_to_json(t) FROM oauth.$table t ORDER BY row_to_json(t)::text" > "$validation_root/$database-$table.jsonl"
    done
    cmp "$validation_root/achrix_oauth_test-$table.jsonl" "$validation_root/achrix_oauth_restore-$table.jsonl"
  done
  export ACHRIX_OAUTH_RESTORE_DSN="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_oauth_restore sslmode=disable"
  (cd "$repository/oauth" && go test -vet=off -race -count=1 -timeout=60s -run '^TestVerifiedOAuthRestore$' ./...)
  unset ACHRIX_OAUTH_RESTORE_DSN ACHRIX_OAUTH_TEST_ROOT

fi
if ! selected consumer; then
  echo "Selected persisted component/restore validation verified: $scope"
  exit 0
fi
stage=consumer_databases
for database in achrix_test_notes achrix_test_bridge achrix_test_restore achrix_identity_consumer achrix_identity_restore achrix_media_consumer achrix_media_restore achrix_test_management_a achrix_test_management_b achrix_install_consumer; do
  createdb -T template0 "$database"
done
mkdir -m 0700 "$validation_root/media-source" "$validation_root/media-restored"
createdb -T template0 -E LATIN1 achrix_test_latin1
createdb -T template0 -E SQL_ASCII achrix_test_sqlascii

stage=isolated_consumer
# Copy consumer-owned source only. Foundation source is downloaded as a pinned
# normal Go module into a cold module cache; no replacement/workspace is used.
cp -R fixtures/notes "$validation_root/consumer"
export GOMODCACHE="$validation_root/module-cache"
if [[ ${GITHUB_ACTIONS:-} == true && ${ACHRIX_CONSUMER_CACHE:-} == "${RUNNER_TEMP:?}/achrix-consumer-module-cache" ]]; then
  export GOMODCACHE="$ACHRIX_CONSUMER_CACHE"
fi
cd "$validation_root/consumer"
go mod download
go mod verify
python3 "$repository/scripts/verify_consumer.py" source "$repository" "$validation_root/modules.json"
# Optional remote packages may add module-graph requirements, but direct Core
# and direct Multi-Site/Media/Audit/Identity imports must not compile Bridge/MCP. Inspect the
# independently pinned cold consumer graph, not a local authoring workspace.
python3 - <<'PYDIRECT'
import subprocess
packages = subprocess.check_output([
    "go", "list", "-deps", "github.com/AChWorks/achrix",
    "github.com/AChWorks/achrix/multisite",
    "github.com/AChWorks/achrix/media",
    "github.com/AChWorks/achrix/audit",
    "github.com/AChWorks/achrix/identity"], text=True).splitlines()
for package in packages:
    if (package == "github.com/AChWorks/achrix/bridge"
            or package.startswith("github.com/AChWorks/achrix/bridge/")
            or package.startswith("github.com/modelcontextprotocol/")):
        raise SystemExit("direct domain import acquired optional transport: " + package)
print("Verified direct Core/Multi-Site/Media/Audit/Identity imports omit Bridge/MCP packages")
PYDIRECT
python3 - "$validation_root/modules.json" "$validation_root/foundation.json" <<'PYCORE'
import json,pathlib,sys
modules=json.loads(pathlib.Path(sys.argv[1]).read_text())
pathlib.Path(sys.argv[2]).write_text(json.dumps(modules['github.com/AChWorks/achrix']))
PYCORE
if go mod edit -json | python3 -c 'import json,sys; sys.exit(0 if json.load(sys.stdin).get("Replace") else 1)'; then
  echo 'Local dependency replacements are prohibited in this proof' >&2; exit 1
fi
consumer_packages=(.)
if selected notes-unit; then consumer_packages=(./...); fi
"$quality_bin/staticcheck" "${consumer_packages[@]}"
"$quality_bin/govulncheck" -test -db https://vuln.go.dev -show version,verbose "${consumer_packages[@]}"
go vet "${consumer_packages[@]}"
export NOTES_TEST_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_test_notes sslmode=disable"
export NOTES_BRIDGE_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_test_bridge sslmode=disable"
export NOTES_TEST_LATIN1_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_test_latin1 sslmode=disable"
export NOTES_TEST_SQL_ASCII_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_test_sqlascii sslmode=disable"
export NOTES_IDENTITY_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_identity_consumer sslmode=disable"
export NOTES_MEDIA_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_media_consumer sslmode=disable"
export NOTES_MEDIA_STORAGE_ROOT="$validation_root/media-source"
export NOTES_MANAGEMENT_A_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_test_management_a sslmode=disable"
export NOTES_MANAGEMENT_B_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_test_management_b sslmode=disable"
export NOTES_INSTALL_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_install_consumer sslmode=disable"
stage=consumer_tests
go test -vet=off -race -count=1 -timeout=60s "${consumer_packages[@]}"

stage=restore
# Native trusted logical backup, no compression required. It covers this fixture's
# database/schema/ledger/data only; tokens/config/files/external effects are excluded.
pg_dump -Fc -Z0 --no-owner --no-acl -f "$validation_root/notes.dump" achrix_test_notes
(cd "$validation_root" && sha256sum notes.dump > notes.dump.sha256 && sha256sum -c notes.dump.sha256)
PGTZ=UTC psql -XAt -d achrix_test_notes -c 'SELECT row_to_json(e) FROM notes.entries e ORDER BY id' > "$validation_root/source.jsonl"
pg_restore --exit-on-error --no-owner --no-acl -d achrix_test_restore "$validation_root/notes.dump"
PGTZ=UTC psql -XAt -d achrix_test_restore -c 'SELECT row_to_json(e) FROM notes.entries e ORDER BY id' > "$validation_root/restore.jsonl"
cmp "$validation_root/source.jsonl" "$validation_root/restore.jsonl"
export NOTES_TEST_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_test_restore sslmode=disable"
NOTES_RESTORE_VERIFY=1 go test -vet=off -race -count=1 -timeout=30s -run '^TestTrustedRestore$' .

# The consumer has stopped ingress/Modules before this quiescent native capture.
# Identity and atomic Audit are restored together; neither schema is separately
# restorable. Bearer/CSRF plaintext is never in either dataset. These protected
# dumps are private validation artifacts, not a production backup policy.
pg_dump -Fc -Z0 --no-owner --no-acl -f "$validation_root/identity-audit.dump" achrix_identity_consumer
(cd "$validation_root" && sha256sum identity-audit.dump > identity-audit.dump.sha256 && sha256sum -c identity-audit.dump.sha256)
pg_restore --exit-on-error --no-owner --no-acl -d achrix_identity_restore "$validation_root/identity-audit.dump"
for database in achrix_identity_consumer achrix_identity_restore; do
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(r) FROM audit.records r ORDER BY seq' > "$validation_root/$database-audit.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(a) FROM identity.accounts a ORDER BY id' > "$validation_root/$database-accounts.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(c) FROM identity.credentials c ORDER BY account_id' > "$validation_root/$database-credentials.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(s) FROM identity.sessions s ORDER BY token_hash' > "$validation_root/$database-sessions.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c "SELECT 'identity',version,checksum FROM identity.schema_migrations UNION ALL SELECT 'audit',version,checksum FROM audit.schema_migrations ORDER BY 1,2" > "$validation_root/$database-ledgers.txt"
done
for dataset in audit accounts credentials sessions; do
  cmp "$validation_root/achrix_identity_consumer-$dataset.jsonl" "$validation_root/achrix_identity_restore-$dataset.jsonl"
done
cmp "$validation_root/achrix_identity_consumer-ledgers.txt" "$validation_root/achrix_identity_restore-ledgers.txt"
export NOTES_IDENTITY_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_identity_restore sslmode=disable"
NOTES_IDENTITY_RESTORE_VERIFY=1 go test -vet=off -race -count=1 -timeout=30s -run '^TestIdentityAuditTrustedRestore$' .

# Media consumer ingress and all Modules stopped before this coherent capture.
# This private profile restores the whole participating product database plus the
# exact private asset tree. No live snapshot/off-host/RPO/RTO guarantee is inferred.
pg_dump -Fc -Z0 --no-owner --no-acl -f "$validation_root/media.dump" achrix_media_consumer
python3 - "$validation_root/media-source" "$validation_root/media-files.json" <<'PYMEDIA'
import hashlib,json,os,pathlib,stat,sys
root=pathlib.Path(sys.argv[1])
assert stat.S_IMODE(root.stat().st_mode)==0o700
files={}
for path in sorted(root.rglob('*')):
    info=path.lstat()
    assert not stat.S_ISLNK(info.st_mode), 'private asset capture contains symlink'
    assert stat.S_ISREG(info.st_mode) or stat.S_ISDIR(info.st_mode)
    assert stat.S_IMODE(info.st_mode)&0o077==0, 'private asset capture permissions widened'
    if path.is_file():
        files[str(path.relative_to(root))]=hashlib.sha256(path.read_bytes()).hexdigest()
assert len(files)==5, 'capture must retain PNG/JPEG, PDF, ZIP and private SVG consumer assets'
pathlib.Path(sys.argv[2]).write_text(json.dumps(files,sort_keys=True))
print('Verified quiesced private asset capture:',len(files),'files')
PYMEDIA
tar -cf "$validation_root/media-assets.tar" -C "$validation_root/media-source" .
(cd "$validation_root" && sha256sum media.dump media-assets.tar media-files.json > media-capture.sha256 && sha256sum -c media-capture.sha256)
# The archive was generated from the private, non-symlink task tree above. Inspect
# its paths/types before extracting even this trusted validation artifact.
python3 - "$validation_root/media-assets.tar" <<'PYMEDIA'
import pathlib,sys,tarfile
with tarfile.open(sys.argv[1]) as archive:
    for entry in archive:
        path=pathlib.PurePosixPath(entry.name)
        assert not path.is_absolute() and '..' not in path.parts
        assert entry.isfile() or entry.isdir(), 'private asset archive contains unsafe entry'
PYMEDIA
pg_restore --exit-on-error --no-owner --no-acl -d achrix_media_restore "$validation_root/media.dump"
tar -xf "$validation_root/media-assets.tar" -C "$validation_root/media-restored"
python3 - "$validation_root/media-restored" "$validation_root/media-files.json" <<'PYMEDIA'
import hashlib,json,pathlib,stat,sys
root=pathlib.Path(sys.argv[1]); expected=json.loads(pathlib.Path(sys.argv[2]).read_text()); actual={}
assert stat.S_IMODE(root.stat().st_mode)==0o700
for path in sorted(root.rglob('*')):
    info=path.lstat()
    assert not stat.S_ISLNK(info.st_mode)
    assert stat.S_ISREG(info.st_mode) or stat.S_ISDIR(info.st_mode)
    assert stat.S_IMODE(info.st_mode)&0o077==0
    if path.is_file(): actual[str(path.relative_to(root))]=hashlib.sha256(path.read_bytes()).hexdigest()
assert actual==expected, 'restored private asset identity/hash differs'
print('Verified private asset restore manifest:',len(actual),'files')
PYMEDIA
for database in achrix_media_consumer achrix_media_restore; do
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(a) FROM media.assets a ORDER BY id' > "$validation_root/$database-media.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(r) FROM audit.records r ORDER BY seq' > "$validation_root/$database-audit.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(a) FROM identity.accounts a ORDER BY id' > "$validation_root/$database-accounts.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(c) FROM identity.credentials c ORDER BY account_id' > "$validation_root/$database-credentials.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c 'SELECT row_to_json(s) FROM identity.sessions s ORDER BY token_hash' > "$validation_root/$database-sessions.jsonl"
  PGTZ=UTC psql -XAt -d "$database" -c "SELECT 'media',version,checksum FROM media.schema_migrations UNION ALL SELECT 'identity',version,checksum FROM identity.schema_migrations UNION ALL SELECT 'audit',version,checksum FROM audit.schema_migrations ORDER BY 1,2" > "$validation_root/$database-ledgers.txt"
done
for dataset in media audit accounts credentials sessions; do
  cmp "$validation_root/achrix_media_consumer-$dataset.jsonl" "$validation_root/achrix_media_restore-$dataset.jsonl"
done
cmp "$validation_root/achrix_media_consumer-ledgers.txt" "$validation_root/achrix_media_restore-ledgers.txt"
export NOTES_MEDIA_DATABASE_URL="host=$PGHOST port=$PGPORT user=$PGUSER dbname=achrix_media_restore sslmode=disable"
export NOTES_MEDIA_STORAGE_ROOT="$validation_root/media-restored"
NOTES_MEDIA_RESTORE_VERIFY=1 go test -vet=off -race -count=1 -timeout=30s -run '^TestMediaTrustedRestore$' .

build_identity=$(git -C "$repository" rev-parse HEAD)
if [[ -n $(git -C "$repository" status --porcelain) ]]; then build_identity="$build_identity-dirty"; fi
go build -trimpath -ldflags "-X main.buildIdentity=$build_identity" -o "$validation_root/notes" ./cmd/notes
"$validation_root/notes" -mode identity > "$validation_root/identity.json"
python3 - "$validation_root/foundation.json" "$validation_root/identity.json" <<'PY'
import json,sys
m=json.load(open(sys.argv[1])); b=json.load(open(sys.argv[2]))
assert b['foundation']==m['Version']
assert b['module']=='0.1.0-fixture' and len(b['migrations']['001_notes'])==64
assert b['build']!='development'
print('Verified composed build:',json.dumps(b,sort_keys=True))
PY
# Test binaries omit dependency build information on some Go toolchains. Build
# a real consumer executable so the runtime component identity is compared with
# the independently resolved, checksum-verified tag/pseudo-version above.
go build -trimpath -o "$validation_root/componentidentity" ./cmd/componentidentity
"$validation_root/componentidentity" > "$validation_root/components.json"
python3 "$repository/scripts/verify_consumer.py" components "$validation_root/modules.json" "$validation_root/components.json"
sha256sum "$validation_root/notes"
echo "Selected validation verified ($scope): isolated pinned consumer, PostgreSQL and retained database/assets restore"
