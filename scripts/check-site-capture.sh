#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Called only within the disposable check-postgres.sh fixture.
set -euo pipefail
umask 077
test "${ACHRIX_TEST_POSTGRES:-}" = 1
[[ "$FIXTURE_PREFIX" =~ ^achrixt_[0-9a-f]{12}$ ]]
: "${FIXTURE_DIR:?}" "${FIXTURE_HOST:?}" "${SITE_A:?}"
app="$(realpath "$1")"
d="$FIXTURE_DIR/capture-proof"
mkdir "$d"
backend=
new_control="${FIXTURE_PREFIX}_transfer_control"
new_site="${FIXTURE_PREFIX}_transfer_site"
new_unpublished="${FIXTURE_PREFIX}_transfer_unpublished"
new_executable="${FIXTURE_PREFIX}_transfer_executable"
shared_control="${FIXTURE_PREFIX}_shared_transfer_ctl"
shared_pool="${FIXTURE_PREFIX}_shared_transfer_pool"
copy_control="${FIXTURE_PREFIX}_shared_copy_ctl"
copy_pool="${FIXTURE_PREFIX}_shared_copy_pool"
executable_id=20000000-0000-4000-8000-000000000003
unpublished_id=20000000-0000-4000-8000-000000000002
new_password="$(python3 -c 'import secrets; print(secrets.token_hex(24))')"
dbs=() roles=()
admin() { psql -X -v ON_ERROR_STOP=1 "$@"; }
cleanup() {
    if [[ -n "$backend" ]]; then kill "$backend" 2>/dev/null || true; wait "$backend" 2>/dev/null || true; fi
    for db in "${dbs[@]}"; do admin -d postgres -v db="$db" <<'SQL' >/dev/null || true
DROP DATABASE :"db";
SQL
    done
    for role in "${roles[@]}"; do admin -d postgres -v role="$role" <<'SQL' >/dev/null || true
DROP ROLE :"role";
SQL
    done
}
trap cleanup EXIT
expect_failure() {
    local name="$1" message="$2"; shift 2
    if "$@" >"$d/$name.log" 2>&1 || ! grep -Fq -- "$message" "$d/$name.log"; then
        echo "FAIL: $name" >&2; cat "$d/$name.log" >&2; exit 1
    fi
    printf 'PASS: %s\n' "$name"
}
cargo test --locked --test web_management postgres_transfer_source -- --ignored --nocapture
source_prepared="$(admin -At -d "${FIXTURE_PREFIX}_a" -c "SELECT id FROM publication_operations WHERE state='prepared'")"
test -n "$source_prepared"
# A real running native application holds the shared installation lease.
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
SERVER_HOST=127.0.0.1 SERVER_PORT="$port" "$app" >"$d/server.log" 2>&1 & backend=$!
ok=0
for i in $(seq 1 30); do
    if curl --noproxy '*' -fsS "http://127.0.0.1:$port/up" >/dev/null 2>&1; then ok=1; break; fi
    if ! kill -0 "$backend" 2>/dev/null; then cat "$d/server.log" >&2; exit 1; fi
    sleep 1
done
test "$ok" = 1
# A genuinely enrolled native process must still exclude offline migration
# in another process. This is distinct from the selected-site capture fence.
expect_failure offline-migration-busy "Installation writers are active" \
    env ACHRIX_MIGRATION_TARGET=control ACHRIX_OFFLINE_MIGRATION=1 "$app" migrate --force
# The running installation itself no longer prevents capture. A selected
# site's actual operation lease must still prevent a new snapshot.
site_lease="$(dirname "$ACHRIX_TOPOLOGY_FILE")/.achrix-site-$SITE_A.lock"
test -f "$site_lease"
expect_failure capture-busy "site operations are active" flock --shared "$site_lease" "$app" achrix:capture-site --site "$SITE_A" --output "$d/busy.zip"
test ! -e "$d/busy.zip"
plan_op="$(python3 -c 'import uuid; print(uuid.uuid4())')"
"$app" achrix:capture-site --site "$SITE_A" --output "$d/plan.zip" --operation-id "$plan_op" --plan >"$d/capture-plan.json"
python3 - "$d/capture-plan.json" "$SITE_A" "$plan_op" <<'PYPLAN'
import json,sys
p=json.load(open(sys.argv[1]))
assert p["site"]==sys.argv[2] and p["capture_operation"]==sys.argv[3]
assert len(p["review_digest"])==64 and p["retained"] is None
PYPLAN
test ! -e "$d/plan.zip"
echo 'PASS: read-only exact capture review while enrolled source writers are active'
expect_failure capture-stale-review "Capture review changed" "$app" achrix:capture-site --site "$SITE_A" --output "$d/plan.zip" --operation-id "$plan_op" --expected-review "$(printf '%064d' 0)"
test ! -e "$d/plan.zip"
expect_failure capture-public-output "outside site and public serving roots" "$app" achrix:capture-site --site "$SITE_A" --output "$FIXTURE_DIR/public/private.zip"
expect_failure capture-private-output "outside site and public serving roots" "$app" achrix:capture-site --site "$SITE_A" --output "$FIXTURE_DIR/a/private.zip"
# Keep the native adapter's path-only journal moving while tar reads
# the immutable publication. This writer belongs to the disposable fixture.
python3 - "$app" "$SITE_A" "$d/site.zip" "$FIXTURE_DIR/publication-a/missing-paths.log" <<'PY'
import subprocess,sys,time
_,app,site,archive,journal = sys.argv
with open(journal, 'ab', buffering=0) as stream:
    stream.write(b'/capture-miss\n')
    with subprocess.Popen([app,'achrix:capture-site','--site',site,'--output',archive]) as capture:
        while capture.poll() is None:
            stream.write(b'/capture-miss\n')
            time.sleep(.005)
        assert capture.returncode == 0
PY
curl --noproxy '*' -fsS "http://127.0.0.1:$port/up" >/dev/null
kill -0 "$backend"
echo 'PASS: actual selected-site capture completes while enrolled service remains running'
kill "$backend"; wait "$backend" || true; backend=
env ACHRIX_MIGRATION_TARGET=control ACHRIX_OFFLINE_MIGRATION=1 "$app" migrate --force
echo 'PASS: native offline migration acquires the installation lease after the enrolled service exits'
test "$(stat -c %a "$d/site.zip")" = 600
sha="$(sha256sum "$d/site.zip" | cut -d' ' -f1)"
"$app" achrix:verify-capture --bundle "$d/site.zip" --sha256 "$sha"
expect_failure capture-wrong-identity "SHA-256 differs" "$app" achrix:verify-capture --bundle "$d/site.zip" --sha256 "$(printf '%064d' 0)"
expect_failure capture-no-clobber "Capture output exists" "$app" achrix:capture-site --site "$SITE_A" --output "$d/site.zip"
test "$(sha256sum "$d/site.zip" | cut -d' ' -f1)" = "$sha"
# Verify a newly hashed archive with altered component bytes is refused as
# well. Only our generated, already verified fixture is extracted here.
export CAPTURE_PROOF="$d"
python3 - <<'PY'
import json,os,pathlib,shutil,subprocess,tarfile,tempfile,zipfile
d=pathlib.Path(os.environ['CAPTURE_PROOF'])
with zipfile.ZipFile(d/'site.zip') as z:
    with z.open('publication.tar.gz') as public, tarfile.open(fileobj=public,mode='r|gz') as entries:
        assert not any(pathlib.PurePosixPath(e.name).as_posix() == 'missing-paths.log' for e in entries)
    print('PASS: host-local missing path journal excluded from publication capture')
    m=json.loads(z.read('manifest.json'))
    assert set(z.namelist())=={'manifest.json','site.dump','private.tar.gz','media.tar.gz','publication.tar.gz'}
    assert m['site']==os.environ['SITE_A'] and m['source_installation']==os.environ['CONTROL_ID']
    assert m['format']=='achrix-site-capture-v13' and m['session_idle_minutes']==480
    assert set(m['components'])=={'site.dump','private.tar.gz','media.tar.gz','publication.tar.gz'}
    assert 'database_url' not in json.dumps(m) and 'APP_KEY' not in json.dumps(m)
    with tempfile.NamedTemporaryFile(dir=d) as dump:
        with z.open('site.dump') as src:
            shutil.copyfileobj(src,dump)
        dump.flush()
        entries=[line.split() for line in subprocess.check_output(
            ['pg_restore','--list',dump.name],text=True).splitlines()
            if line.strip() and not line.startswith(';')]
    assert all(entry[3:6]==['TABLE','DATA','public'] for entry in entries)
    names=[entry[6] for entry in entries]
    assert len(names)==len(set(names))
    assert sorted(names)==[relation['name'] for relation in m['relations']]
    assert not {'achrix_ownership','site_enrollments','migrations'} & set(names)
    assert 'account_identity' in names

    with zipfile.ZipFile(d/'tampered.zip','w',allowZip64=True) as bad:
        for name in z.namelist():
            with z.open(name) as src,bad.open(name,'w',force_zip64=True) as out:
                shutil.copyfileobj(src,out)
                if name=='private.tar.gz': out.write(b'changed')
(d/'manifest.json').write_text(json.dumps(m))
PY
expect_failure capture-component-mismatch "component identity differs" "$app" achrix:verify-capture --bundle "$d/tampered.zip" --sha256 "$(sha256sum "$d/tampered.zip" | cut -d' ' -f1)"
# Reuse the genuinely unpublished guided-setup source. Its inherited
# session policy and absence of a publication component are authoritative.
env ACHRIX_TOPOLOGY_FILE="$FIXTURE_DIR/guided.json" "$app" achrix:capture-site --site "$unpublished_id" --output "$d/unpublished.zip"
unpublished_sha="$(sha256sum "$d/unpublished.zip" | cut -d' ' -f1)"
python3 - "$d/unpublished.zip" <<'PYUNPUBLISHED'
import json,sys,zipfile
with zipfile.ZipFile(sys.argv[1]) as z:
    assert set(z.namelist())=={'manifest.json','site.dump','private.tar.gz','media.tar.gz'}
    assert json.loads(z.read('manifest.json'))['session_idle_minutes'] is None
PYUNPUBLISHED
# Reuse the other independently owned guided fixture, not the primary
# source or its sibling. Configure its deliberately different, dedicated
# executable profile before the source publication is created.
mkdir "$d/executable-source" "$d/executable-source/publication"
python3 - <<'PYEXEC_SOURCE'
import json, os, pathlib
d=pathlib.Path(os.environ['CAPTURE_PROOF'])
t=json.loads((pathlib.Path(os.environ['FIXTURE_DIR'])/'guided-expanded.json').read_text())
t['trusted_hosts']+=['exec-source.example.test','preview-source.example.test']
t['sites'][1]['publication_root']=str(d/'executable-source/publication')
p=d/'executable-source/topology.json';p.write_text(json.dumps(t));p.chmod(0o600)
PYEXEC_SOURCE
# The earlier guided qualification deliberately disabled the second local
# credential and used a retained shared identity. Restore only that
# synthetic fixture credential for this separate source journey.
admin -d "${FIXTURE_PREFIX}_guided_resume" -c 'UPDATE credentials SET enabled=true' >/dev/null
admin -d "${FIXTURE_PREFIX}_guided_control" -c "UPDATE sites SET public_origin='https://exec-source.example.test' WHERE id='$executable_id'" >/dev/null
env ACHRIX_TOPOLOGY_FILE="$d/executable-source/topology.json" "$app" achrix:register-site "$executable_id" --public-origin https://exec-source.example.test --public-base-path /second --management-origin https://manage.guided.example.test --management-base-path /second --preview-origin https://preview-source.example.test
env ACHRIX_TOPOLOGY_FILE="$d/executable-source/topology.json" cargo test --locked --test web_management postgres_transfer_executable_source -- --ignored --nocapture
exec_source_generation="$(admin -At -d "${FIXTURE_PREFIX}_guided_resume" -c 'SELECT active_generation FROM publication_state')"
exec_source_root="$(readlink "$d/executable-source/publication/current")"
exec_op="$(python3 -c 'import uuid; print(uuid.uuid4())')"
exec_capture() {
    env ACHRIX_TOPOLOGY_FILE="$d/executable-source/topology.json" "$app" achrix:capture-site --site "$executable_id" --output "$d/executable.zip" --operation-id "$exec_op" "$@"
}
exec_review="$(exec_capture --plan | python3 -c 'import json,sys; print(json.load(sys.stdin)["review_digest"])')"
exec_capture --expected-review "$exec_review" --json >"$d/executable-capture.json"
exec_sha="$(sha256sum "$d/executable.zip" | cut -d' ' -f1)"
exec_inode="$(stat -c %i "$d/executable.zip")"
exec_capture --expected-review "$exec_review" --json >"$d/executable-replay.json"
test "$(sha256sum "$d/executable.zip" | cut -d' ' -f1)" = "$exec_sha"
test "$(stat -c %i "$d/executable.zip")" = "$exec_inode"
"$app" achrix:verify-capture --bundle "$d/executable.zip" --sha256 "$exec_sha" --json >"$d/executable-verify.json"
python3 - "$d" "$exec_op" "$exec_sha" <<'PYEXEC_RECEIPT'
import json,pathlib,sys
d=pathlib.Path(sys.argv[1])
a,b,c=(json.loads((d/n).read_text()) for n in ("executable-capture.json","executable-replay.json","executable-verify.json"))
assert not a["retained_match"] and b["retained_match"] and c["retained_match"]
for r in (a,b,c):
    assert r["capture_operation"]==sys.argv[2] and r["sha256"]==sys.argv[3]
PYEXEC_RECEIPT
expect_failure capture-operation-conflict "does not match this exact" env ACHRIX_TOPOLOGY_FILE="$d/executable-source/topology.json" "$app" achrix:capture-site --site "$executable_id" --output "$d/executable.zip" --operation-id "$(python3 -c 'import uuid; print(uuid.uuid4())')"
echo 'PASS: native exact capture receipt, integrity verification and replay preserve original file'
python3 - "$d/executable.zip" "$exec_op" <<'PYEXEC_MANIFEST'
import json,sys,zipfile
with zipfile.ZipFile(sys.argv[1]) as z:
    m=json.loads(z.read('manifest.json'))
    assert m['capture_operation']==sys.argv[2]
    assert m['preview_address']=='https://preview-source.example.test/'
    assert m['public_address']=='https://exec-source.example.test/second'
    assert set(z.namelist())=={'manifest.json','site.dump','private.tar.gz','media.tar.gz','publication.tar.gz'}
PYEXEC_MANIFEST
# New, independent, non-superuser database owners; no source Control DB,
# configuration, key or sessions are restored.
for name in "$new_control" "$new_site" "$new_unpublished" "$new_executable" "$shared_control" "$shared_pool" "$copy_control" "$copy_pool"; do
    admin -d postgres -v role="$name" -v password="$new_password" <<'SQL' >/dev/null
CREATE ROLE :"role" LOGIN PASSWORD :'password';
SQL
    roles+=("$name")
    admin -d postgres -v db="$name" -v role="$name" <<'SQL' >/dev/null
CREATE DATABASE :"db" OWNER :"role";
REVOKE CONNECT ON DATABASE :"db" FROM PUBLIC;
SQL
    dbs+=("$name")
done
# These logins belong solely to the disposable destination databases.
for name in "$new_site" "$new_unpublished" "$new_executable" "$shared_pool" "$copy_pool"; do
    runtime="${name}_runtime"
    admin -d postgres -v role="$runtime" -v password="$new_password" -v db="$name" <<'SQL' >/dev/null
CREATE ROLE :"role" LOGIN PASSWORD :'password' NOSUPERUSER NOBYPASSRLS;
GRANT CONNECT ON DATABASE :"db" TO :"role";
SQL
    roles+=("$runtime")
done
mkdir "$d/destination" "$d/destination/private" "$d/destination/publication" "$d/destination/unpublished" "$d/destination/executable-private" "$d/destination/executable-publication"
export CAPTURE_SHARED_CONTROL="$shared_control" CAPTURE_SHARED_POOL="$shared_pool" CAPTURE_COPY_CONTROL="$copy_control" CAPTURE_COPY_POOL="$copy_pool"
export CAPTURE_NEW_CONTROL="$new_control" CAPTURE_NEW_SITE="$new_site" CAPTURE_NEW_UNPUBLISHED="$new_unpublished" CAPTURE_UNPUBLISHED_ID="$unpublished_id" CAPTURE_NEW_EXECUTABLE="$new_executable" CAPTURE_EXECUTABLE_ID="$executable_id" CAPTURE_NEW_PASSWORD="$new_password"
python3 - <<'PY'
import os,json,pathlib,uuid
d=pathlib.Path(os.environ['CAPTURE_PROOF'])
e=os.environ
def url(name):return f"postgres://{name}:{e['CAPTURE_NEW_PASSWORD']}@{e['FIXTURE_HOST']}:{e['PGPORT']}/{name}"
source=json.loads(pathlib.Path(e['ACHRIX_TOPOLOGY_FILE']).read_text())
t={'installation_id':'40000000-0000-4000-8000-000000000001',
   'control_database_url':url(e['CAPTURE_NEW_CONTROL']),
   'control_management_url':'https://control-transfer.example.test/',
   'trusted_proxies':['127.0.0.1'],
   'trusted_hosts':source['trusted_hosts']+['transfer.example.test','manage-transfer.example.test','control-transfer.example.test','control-transfer-next.example.test','exec-transfer.example.test','exec-preview.example.test'],
   'site_data_pools':[], 'sites':[]}
def add_site(identity, db, private, publication=None):
    pool=str(uuid.uuid4())
    t['site_data_pools'].append({'id':pool,'placement':'dedicated','database_url':url(db),
       'runtime_database_url':f"postgres://{db}_runtime:{e['CAPTURE_NEW_PASSWORD']}@{e['FIXTURE_HOST']}:{e['PGPORT']}/{db}"})
    binding={'id':identity,'data_pool_id':pool,'private_root':str(d/private)}
    if publication is not None: binding['publication_root']=str(d/publication)
    t['sites'].append(binding)
add_site(e['SITE_A'],e['CAPTURE_NEW_SITE'],'destination/private','destination/publication')
add_site(e['CAPTURE_UNPUBLISHED_ID'],e['CAPTURE_NEW_UNPUBLISHED'],'destination/unpublished')
add_site(e['CAPTURE_EXECUTABLE_ID'],e['CAPTURE_NEW_EXECUTABLE'],'destination/executable-private','destination/executable-publication')
p=d/'destination/topology.json';p.write_text(json.dumps(t));p.chmod(0o600)
# Independent shared destination and independent dedicated copy of a
# later shared-source capture, using the same actual transfer mechanism.
import copy
original=copy.deepcopy(t)
for profile,control,pool_db,mode,sites in (
    ('shared-destination','CAPTURE_SHARED_CONTROL','CAPTURE_SHARED_POOL','shared',[
        (e['CAPTURE_UNPUBLISHED_ID'],False),(e['SITE_A'],True)]),
    ('shared-copy','CAPTURE_COPY_CONTROL','CAPTURE_COPY_POOL','dedicated',[(e['SITE_A'],True)]),
):
    t=copy.deepcopy(original)
    t['installation_id']=str(uuid.uuid4())
    t['control_database_url']=url(e[control])
    t['sites']=[];t['site_data_pools']=[]
    (d/profile).mkdir()
    pool=str(uuid.uuid4())
    t['site_data_pools'].append({'id':pool,'placement':mode,'database_url':url(e[pool_db]),
        'runtime_database_url':f"postgres://{e[pool_db]}_runtime:{e['CAPTURE_NEW_PASSWORD']}@{e['FIXTURE_HOST']}:{e['PGPORT']}/{e[pool_db]}"})
    for identity,publication in sites:
        base=d/profile/identity;base.mkdir()
        (base/'private').mkdir()
        binding={'id':identity,'data_pool_id':pool,'private_root':str(base/'private')}
        if publication:
            (base/'publication').mkdir();binding['publication_root']=str(base/'publication')
        t['sites'].append(binding)
    if profile=='shared-destination':
        media_id=str(uuid.uuid4())
        media_root=d/profile/'media-pool'
        media_root.mkdir(mode=0o700)
        t['media_pools']=[{'id':media_id,'placement':'shared','root':str(media_root)}]
        for binding in t['sites']:
            binding['media_pool_id']=media_id
    (d/profile/'topology.json').write_text(json.dumps(t))
t=original

# Try an actual portable capture for a different, unregistered site on
# the source Control's already claimed pool identity rebound to an empty
# destination database. Source and destination Installation IDs differ.
source_pool=next(x['data_pool_id'] for x in source['sites'] if x['id']==e['SITE_A'])
next(x for x in source['site_data_pools'] if x['id']==source_pool)['database_url']=url(e['CAPTURE_NEW_UNPUBLISHED'])
source['sites'].append({'id':e['CAPTURE_UNPUBLISHED_ID'],'data_pool_id':source_pool,'private_root':str(d/'destination/unpublished')})
(d/'source-rebound.json').write_text(json.dumps(source))
PY
unset CAPTURE_NEW_PASSWORD
# R185-01: both read-only review and execution must refuse before any
# native restore or destination root effect. Use the same real capture
# and empty target that will subsequently restore on an independent pool.
source_claim="$(admin -At -d "${FIXTURE_PREFIX}_control" -c "SELECT to_jsonb(s)::text FROM sites s WHERE id='$SITE_A'")"
source_pool="$(admin -At -d "${FIXTURE_PREFIX}_control" -c "SELECT data_pool_id FROM sites WHERE id='$SITE_A'")"
source_database="$(admin -At -d "${FIXTURE_PREFIX}_a" -c "SELECT to_jsonb(o)::text FROM achrix_ownership o")"
diagnostic="Dedicated data pool $source_pool is already assigned to site $SITE_A"
expect_failure restore-rebound-sibling-plan "$diagnostic" env ACHRIX_TOPOLOGY_FILE="$d/source-rebound.json" "$app" achrix:restore-site --site "$unpublished_id" --bundle "$d/unpublished.zip" --sha256 "$unpublished_sha" --plan
expect_failure restore-rebound-sibling-apply "$diagnostic" env ACHRIX_TOPOLOGY_FILE="$d/source-rebound.json" "$app" achrix:restore-site --site "$unpublished_id" --bundle "$d/unpublished.zip" --sha256 "$unpublished_sha"
test "$(admin -At -d "$new_unpublished" -c "SELECT to_regclass('public.achrix_ownership') IS NULL AND to_regclass('public.site_enrollments') IS NULL AND to_regclass('public.migrations') IS NULL")" = t
test -z "$(ls -A "$d/destination/unpublished")"
test "$(admin -At -d "${FIXTURE_PREFIX}_control" -c "SELECT to_jsonb(s)::text FROM sites s WHERE id='$SITE_A'")" = "$source_claim"
test "$(admin -At -d "${FIXTURE_PREFIX}_a" -c "SELECT to_jsonb(o)::text FROM achrix_ownership o")" = "$source_database"
"$app" achrix:ready --site "$SITE_A"
echo 'PASS: dedicated pool conflict refuses independent restore before effects; original owner remains usable'
export ACHRIX_TOPOLOGY_FILE="$d/destination/topology.json"
export APP_KEY="base64:$(python3 -c 'import base64,secrets;print(base64.b64encode(secrets.token_bytes(32)).decode())')"
ACHRIX_MIGRATION_TARGET=control "$app" migrate --force
restore() { "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha"; }
expect_failure restore-wrong-digest "SHA-256 differs" "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$(printf '%064d' 0)"
test "$(admin -At -d "$new_site" -c "SELECT to_regclass('achrix_ownership') IS NULL")" = t
# An intact outer digest cannot authorize unrelated native archive entries.
pg_dump --format=custom --data-only --table=public.migrations --file="$d/foreign.dump" --dbname="${FIXTURE_PREFIX}_a"
python3 - <<'PYFOREIGN'
import hashlib,json,os,pathlib,zipfile
d=pathlib.Path(os.environ["CAPTURE_PROOF"])
data=(d/"foreign.dump").read_bytes()
with zipfile.ZipFile(d/"site.zip") as source, zipfile.ZipFile(d/"foreign.zip","w") as target:
    manifest=json.loads(source.read("manifest.json"))
    manifest["components"]["site.dump"]={"sha256":hashlib.sha256(data).hexdigest(),"bytes":len(data)}
    target.writestr("manifest.json",json.dumps(manifest))
    target.writestr("site.dump",data)
    for name in ("private.tar.gz","media.tar.gz","publication.tar.gz"):
        target.writestr(name,source.read(name))
PYFOREIGN
test "$(admin -At -d "$new_site" -c "SELECT to_regclass('achrix_ownership') IS NULL")" = t
test -z "$(ls -A "$d/destination/private")"
test -z "$(ls -A "$d/destination/publication")"
printf 'unrelated destination fixture\n' >"$d/destination/private/unrelated.txt"
expect_failure restore-nonempty-root "Restore target root is not empty" restore
test "$(cat "$d/destination/private/unrelated.txt")" = "unrelated destination fixture"
test "$(admin -At -d "$new_site" -c "SELECT to_regclass('achrix_ownership') IS NULL")" = t
rm "$d/destination/private/unrelated.txt"
restore_plan="$("$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha" --plan)"
restore_review="$(printf '%s' "$restore_plan" | python3 -c 'import json,sys; p=json.load(sys.stdin); assert p["phase"]=="empty"; assert p["source_installation"]!=p["installation"]; print(p["review_digest"])')"
test "$(admin -At -d "$new_site" -c "SELECT to_regclass('achrix_ownership') IS NULL")" = t
test -z "$(ls -A "$d/destination/private")"
expect_failure restore-stale-review "Restore review changed" "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha" --expected-review "$(printf '%064d' 0)"
# The adapter may lose access to the bundle while the service is stopped.
cancel_digest="$(printf '%s' "$restore_plan" | python3 -c 'import json,sys; print(json.load(sys.stdin)["cancellation_digest"])')"
cancel_check() {
    "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha" --expected-review "$cancel_digest" --check-cancel
}
mv "$d/site.zip" "$d/unavailable.zip"
touch "$d/destination/private/drift"
expect_failure cancel-drift "not empty" cancel_check
rm "$d/destination/private/drift"
cancel_check
test "$(admin -At -d "$new_site" -c "SELECT to_regclass('achrix_ownership') IS NULL")" = t
mv "$d/unavailable.zip" "$d/site.zip"
# The malformed native component is refused during staging, after
# reserve() has committed the first placement but before pool migration.
test "$(admin -At -d "$new_control" -c "SELECT count(*) FROM site_media_placements WHERE site_id='$SITE_A'")" = 0
expect_failure restore-unsafe-native-entry "Native archive contains an unexpected non-site or duplicate data entry" "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/foreign.zip" --sha256 "$(sha256sum "$d/foreign.zip" | cut -d' ' -f1)"
test "$(admin -At -d "$new_control" -c "SELECT count(*) FROM site_media_placements WHERE site_id='$SITE_A'")" = 1
test "$(admin -At -d "$new_site" -c "SELECT to_regclass('achrix_ownership') IS NULL")" = t
test -z "$(ls -A "$d/destination/private")"
test -z "$(ls -A "$d/destination/publication")"
expect_failure cancel-after-reserve "Restore has committed" cancel_check
# An enrolled destination reader blocks restore before the database
# transaction, using the same directory lease as the actual static adapter.
expect_failure restore-reader-busy "Drain destination publication readers" flock --shared "$d/destination/publication" "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha"
test "$(admin -At -d "$new_site" -c "SELECT to_regclass('achrix_ownership') IS NULL")" = t
# An independently prepared pool keeps its own native history, grants
# and sequence state; an empty logical site can restore without reinitializing it.
destination_pool="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["sites"][0]["data_pool_id"])' "$ACHRIX_TOPOLOGY_FILE")"
ACHRIX_MIGRATION_TARGET="site-pool:$destination_pool" "$app" migrate --force
test "$(admin -At -d "$new_site" -c 'SELECT count(*) FROM site_enrollments')" = 0
test "$(admin -At -d "$new_site" -c 'SELECT count(*) FROM account_identity')" = 0
pool_state() {
    admin -At -d "$new_site" -c "SELECT jsonb_build_object('owner',(SELECT to_jsonb(o) FROM achrix_ownership o),'history',(SELECT jsonb_agg(to_jsonb(m) ORDER BY id) FROM migrations m),'sequences',(SELECT jsonb_agg(to_jsonb(s) ORDER BY sequencename) FROM pg_sequences s WHERE schemaname='public'),'grants',(SELECT jsonb_agg(jsonb_build_array(relname,relacl) ORDER BY relname) FROM pg_class WHERE relnamespace='public'::regnamespace))"
}
admin -d "$new_site" -c 'ALTER TABLE account_identity ADD CONSTRAINT fixture_projection_drift CHECK(last_id>=0)' >/dev/null
expect_failure restore-schema-drift "Destination portable schema differs from capture" restore
test "$(admin -At -d "$new_site" -c 'SELECT count(*) FROM site_enrollments')" = 0
admin -d "$new_site" -c 'ALTER TABLE account_identity DROP CONSTRAINT fixture_projection_drift' >/dev/null
# Independent partial unique indexes are not pg_constraint rows.
for index in editorial_primary_term editorial_one_edit_lock publication_one_prepared; do
    definition="$(admin -At -d "$new_site" -c "SELECT pg_get_indexdef('public.$index'::regclass)")"
    admin -d "$new_site" -c "DROP INDEX $index"
    expect_failure "missing-$index" "portable unique index" restore
    admin -d "$new_site" -c "${definition/CREATE UNIQUE INDEX/CREATE INDEX}"
    expect_failure "changed-$index" "portable unique index" restore
    admin -d "$new_site" -c "DROP INDEX $index; $definition"
    test "$(admin -At -d "$new_site" -c 'SELECT count(*) FROM site_enrollments')" = 0
    test -z "$(ls -A "$d/destination/private")"
done
# The first registration below commits only the Control pool claim
# before the competing receipt prevents logical enrollment.
cancel_digest="$("$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha" --plan | python3 -c 'import json,sys; print(json.load(sys.stdin)["cancellation_digest"])')"
cancel_check
# Model the durable receipt arriving after registration's initial review:
# wait until the actual CLI is blocked by the physical owner gate, commit
# a pending enrollment, and ensure it cannot claim either filesystem root.
python3 - "$app" <<'PYLATE'
import os,pathlib,subprocess,sys,time
e=os.environ; app=sys.argv[1]; site=e["SITE_A"]
db=e["CAPTURE_NEW_SITE"]; control=e["CAPTURE_NEW_CONTROL"]
root=pathlib.Path(e["CAPTURE_PROOF"])/"destination"
psql=["psql","-X","-qAt","-v","ON_ERROR_STOP=1","-d",db]
def sql(statement):
    return subprocess.check_output([*psql,"-c",statement],text=True,timeout=10).strip()
def wait_for(predicate,description):
    deadline=time.monotonic()+15
    while time.monotonic()<deadline:
        if predicate(): return
        time.sleep(0.1)
    raise AssertionError(description)
def send(process,statement):
    process.stdin.write(statement+"\n"); process.stdin.flush()
holder=subprocess.Popen(psql,env={**e,"PGAPPNAME":"achrix-late-receipt-holder"},
                        text=True,stdin=subprocess.PIPE,stdout=subprocess.DEVNULL)
registration=None
try:
    send(holder,"BEGIN; SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE;")
    wait_for(lambda:sql("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND application_name='achrix-late-receipt-holder' AND state='idle in transaction')")=="t","physical owner gate held")
    registration=subprocess.Popen([app,"achrix:register-site",site,"--public-origin","https://a.example.test","--management-origin","https://manage-a.example.test"],text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
    wait_for(lambda:sql("SELECT EXISTS(SELECT 1 FROM pg_stat_activity a WHERE a.datname=current_database() AND a.wait_event_type='Lock' AND a.query LIKE 'SELECT singleton FROM public.achrix_ownership WHERE singleton FOR UPDATE%' AND EXISTS(SELECT 1 FROM pg_stat_activity b WHERE b.pid=ANY(pg_blocking_pids(a.pid)) AND b.application_name='achrix-late-receipt-holder'))")=="t","actual registration waiting on physical gate")
    # The Control reservation is already durable while native enrollment
    # is blocked, even if the remaining registration is interrupted.
    assert subprocess.check_output(["psql","-X","-qAt","-d",control,"-c","SELECT instance_id||':'||placement FROM site_data_pools"],text=True,timeout=10).strip()==sql("SELECT instance_id||':'||placement FROM achrix_ownership")
    send(holder,f"INSERT INTO site_enrollments(site_id,placement_epoch,restore_sha256) VALUES ('{site}',1,repeat('a',64)); COMMIT;")
    send(holder,r"\q")
    assert holder.wait(timeout=15)==0
    output=registration.communicate(timeout=30)[0]
    assert registration.returncode!=0 and "Independent restore is not verified for registration or its receipt changed" in output,output
    assert not any((root/"private").iterdir()) and not any((root/"publication").iterdir())
    assert subprocess.check_output(["psql","-X","-qAt","-d",control,"-c","SELECT count(*) FROM sites"],text=True,timeout=10).strip()=="0"
    assert sql(f"SELECT restore_verified FROM site_enrollments WHERE site_id='{site}'")=="f"
    assert sql("SELECT count(*) FROM account_identity")=="0"
    sql(f"DELETE FROM site_enrollments WHERE site_id='{site}' AND restore_sha256=repeat('a',64) AND NOT restore_verified")
    print("PASS: registration reobserves a late pending restore receipt before root or singleton claims")
finally:
    for process in (holder,registration):
        if process is not None and process.poll() is None:
            process.kill(); process.wait(timeout=10)
PYLATE
expect_failure cancel-after-pool-claim "Restore has committed" cancel_check
pool_before="$(pool_state)"
"$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha" --expected-review "$restore_review" --json >"$d/restore-result.json"
test "$(pool_state)" = "$pool_before"
echo 'PASS: data-only restore preserves destination owner, native history, sequences and grants'
python3 - "$d/restore-result.json" "$sha" "$restore_review" <<'PYRESTORE'
import json,sys
p=json.load(open(sys.argv[1]))
assert p["sha256"]==sys.argv[2] and p["review_digest"]==sys.argv[3]
assert p["recovered_from"]=="empty" and p["source_installation"]!=p["installation"]
PYRESTORE
destination_pool="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["sites"][0]["data_pool_id"])' "$ACHRIX_TOPOLOGY_FILE")"
test "$(admin -At -d "$new_site" -c 'SELECT identity FROM achrix_ownership')" = "$destination_pool"
test "$(admin -At -d "$new_site" -c 'SELECT installation_id FROM achrix_ownership')" = 40000000-0000-4000-8000-000000000001
test "$(admin -At -d "$new_site" -c 'SELECT site_id||chr(58)||placement_epoch FROM site_enrollments')" = "$SITE_A:1"
echo 'PASS: exact native restore review, stale review refusal, reader drain before database effect and structured completion'
test "$(admin -At -d "$new_control" -c 'SELECT count(*) FROM sites')" = 0
test "$(admin -At -d "$new_site" -c "SELECT restore_sha256||':'||restore_verified::text||':'||restore_session_idle_minutes FROM site_enrollments WHERE site_id='$SITE_A'")" = "$sha:true:480"
test "$(admin -At -d "$new_site" -c "SELECT obj_description('public.achrix_ownership'::regclass,'pg_class') IS NULL")" = t
restore
# Model the durable boundary after database/private commit and before
# publication-root installation. Move only our disposable restored fixture.
mv "$d/destination/publication" "$d/destination/interrupted-publication"
mkdir "$d/destination/publication"
admin -d "$new_site" -c "UPDATE site_enrollments SET restore_verified=false WHERE site_id='$SITE_A' AND restore_sha256='$sha'" >/dev/null
expect_failure cancel-committed "Restore has committed" cancel_check
expect_failure restore-incomplete-registration "Independent restore is not verified" "$app" achrix:register-site "$SITE_A" --public-origin https://a.example.test --management-origin https://manage-a.example.test
test "$(admin -At -d "$new_control" -c 'SELECT count(*) FROM sites')" = 0
test ! -e "$d/destination/publication/.achrix-publication-owner"
cc -Wall -Werror -shared -fPIC tests/fail-parent-sync.c -o "$d/sync.so"
fault_restore() {
    env LD_PRELOAD="$d/sync.so" FIXTURE_SYNC_PARENT="$d/destination" \
        FIXTURE_SYNC_MARKER="$d/destination/publication/.achrix-publication-owner" \
        "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha"
}
receipt_xmin="$(admin -At -d "$new_site" -c "SELECT xmin FROM site_enrollments WHERE site_id='$SITE_A'")"
for attempt in rename retained; do
    expect_failure "sync-$attempt" "os error 5" fault_restore
    test "$(admin -At -d "$new_site" -c "SELECT xmin FROM site_enrollments WHERE site_id='$SITE_A' AND NOT restore_verified")" = "$receipt_xmin"
done
installed="$(stat -c %i "$d/destination/publication")"
restore
test "$(stat -c %i "$d/destination/publication")" = "$installed"
test -e "$d/destination/publication/.achrix-publication-owner"
printf 'retained unrelated retry fixture\n' >"$d/destination/private/unrelated.txt"
expect_failure restore-drifted-root "differs from the exact committed capture" restore
test "$(cat "$d/destination/private/unrelated.txt")" = "retained unrelated retry fixture"
rm "$d/destination/private/unrelated.txt"
echo 'PASS: native product restore transaction receipt, unregistered target, exact retry, resumed filesystem installation and refusal to overwrite drift'
# The fixture verifies equality before new login creates any destination session.
python3 - <<'PY'
import collections,gzip,hashlib,os,pathlib,stat,subprocess
d=pathlib.Path(os.environ['CAPTURE_PROOF']); source=pathlib.Path(os.environ['FIXTURE_DIR'])
def query(database,sql):
    return subprocess.check_output(['psql','-X','-At','-v','ON_ERROR_STOP=1','-d',database,'-c',sql],text=True).strip()
a=os.environ['FIXTURE_PREFIX']+'_a'; b=os.environ['CAPTURE_NEW_SITE']
tables=query(a,"SELECT tablename FROM pg_tables WHERE schemaname='public' ORDER BY tablename").splitlines()
assert tables==query(b,"SELECT tablename FROM pg_tables WHERE schemaname='public' ORDER BY tablename").splitlines()
# Physical ownership, enrollment and native history belong to the
# destination; their unchanged state is verified independently above.
assert query(a,"SELECT identity FROM achrix_ownership") != query(b,"SELECT identity FROM achrix_ownership")
assert query(a,"SELECT installation_id FROM achrix_ownership") != query(b,"SELECT installation_id FROM achrix_ownership")
portable_tables=[table for table in tables if table not in ('achrix_ownership','site_enrollments','migrations')]
for table in portable_tables:
    ident='"'+table.replace('"','""')+'"'
    sql=f"SELECT md5(coalesce(string_agg(to_jsonb(t)::text, E'\\n' ORDER BY to_jsonb(t)::text),'')) FROM public.{ident} t"
    assert query(a,sql)==query(b,sql),table
assert query(b,"SELECT string_agg(migration,',' ORDER BY id) FROM migrations")==os.environ['ACHRIX_TEST_SITE_HISTORY']
for name in ('editorial_revisions','media_sources','theme_revisions','publication_generations','accounts'):
    assert int(query(a,f'SELECT count(*) FROM {name}'))>0,name
assert query(b,"SELECT to_regclass('interactive_sessions') IS NULL AND to_regclass('shared_credentials') IS NULL")=='t'
def inspect(root):
    entries={}; links=collections.defaultdict(list)
    for folder,dirs,files in os.walk(root,followlinks=False):
        for name in dirs+files:
            p=pathlib.Path(folder)/name; k=p.relative_to(root).as_posix(); info=p.lstat()
            if stat.S_ISLNK(info.st_mode): entries[k]=('link',os.readlink(p))
            elif stat.S_ISDIR(info.st_mode): entries[k]=('dir',)
            elif stat.S_ISREG(info.st_mode):
                with p.open('rb') as f: entries[k]=('file',hashlib.file_digest(f,'sha256').hexdigest())
                links[(info.st_dev,info.st_ino)].append(k)
            else: raise AssertionError(k)
    return entries,sorted(sorted(paths) for paths in links.values() if len(paths)>1)
assert not (d/'destination/publication/missing-paths.log').exists()
for old,new in [('a','private'),('publication-a','publication')]:
    entries,links=inspect(source/old)
    if old=='publication-a':
        entries.pop('missing-paths.log',None)
    assert (entries,links)==inspect(d/'destination'/new),old
# Require a real selected compressed route, rather than an empty set of
# optional encodings passing the complete retained-tree comparison.
route=hashlib.sha256(b'/transfer-active').hexdigest()
for root in (source/'publication-a',d/'destination'/'publication'):
    body=root/'current'/route[:2]/route[2:4]/(route+'.html')
    identity=body.read_bytes()
    encoded=body.with_suffix('.html.gz').read_bytes()
    assert b'Transfer active body' in identity
    assert gzip.decompress(encoded)==identity
print('PASS: selected public gzip survives independent native capture and restore with exact identity')
print(f'PASS: product independent restore, {len(portable_tables)} exact portable table snapshots, destination-local physical identity, native history and sequence state, owned file bytes, symbolic and hard-link relations')
PY
readarray -t bindings < <(python3 - <<'PY'
import json,os,pathlib
m=json.loads((pathlib.Path(os.environ['CAPTURE_PROOF'])/'manifest.json').read_text())
print(m['public_address']); print(m['management_address']);print(m['preview_address'] or '')
PY
)
# The original binding is used only for the returning-link guard below.
args=()
if [[ -n "${bindings[2]}" ]]; then args+=(--preview-origin "${bindings[2]%/}"); fi
# Model a returning historical link using only the disposable restored
# fixture. The capture stays intact; registration must not treat provenance
# matching the destination installation as current authority.
# Reserve the avatar fixture for explicit foreign-account reassociation below.
picture_account="$(cat "$FIXTURE_DIR/expected-shared-id")"
[[ "$picture_account" =~ ^[0-9]+$ ]]
returning_account="$(admin -At -d "$new_site" -c "SELECT min(id) FROM accounts WHERE shared_installation_id='$CONTROL_ID'::uuid AND id<>$picture_account")"
test -n "$returning_account"
admin -d "$new_site" -v account="$returning_account" <<'SQL' >/dev/null
UPDATE accounts SET shared_installation_id='40000000-0000-4000-8000-000000000001'::uuid WHERE id=:'account'::bigint;
SQL
expect_failure restore-returning-shared-link "Restored historical shared links refer to this destination" "$app" achrix:register-site "$SITE_A" --public-origin "${bindings[0]%/}" --management-origin "${bindings[1]%/}" "${args[@]}"
test "$(admin -At -d "$new_control" -c 'SELECT count(*) FROM sites')" = 0
test "$(admin -At -d "$new_site" -c "SELECT shared_installation_id FROM accounts WHERE id=$returning_account")" = 40000000-0000-4000-8000-000000000001
# Reconcile through the reviewed protected product operation, preserving the
# exact former identity without automatically admitting it to the destination.
review="$("$app" achrix:reconcile-transferred-links --site "$SITE_A" 2>&1)"
link_digest="$(printf '%s\n' "$review" | python3 -c 'import json,sys; print(json.loads(next(s.split("Returning-link review: ",1)[1] for s in sys.stdin if "Returning-link review: " in s))["digest"])')"
expect_failure reconcile-stale-review "Returning-link review changed" "$app" achrix:reconcile-transferred-links --site "$SITE_A" --expected-links "$(printf '%064d' 0)"
"$app" achrix:reconcile-transferred-links --site "$SITE_A" --expected-links "$link_digest"
"$app" achrix:reconcile-transferred-links --site "$SITE_A" --expected-links "$link_digest"
test "$(admin -At -d "$new_site" -c "SELECT count(*) FROM account_shared_link_history WHERE account_id=$returning_account AND transfer_review='$link_digest' AND reason='transfer_returning'")" = 1
test "$(admin -At -d "$new_site" -c "SELECT count(*) FROM accounts WHERE id=$returning_account AND shared_installation_id IS NULL AND shared_credential_id IS NULL")" = 1
cargo test --locked --test web_management postgres_transfer_access_preparation -- --ignored --nocapture
target_args=(--public-origin https://transfer.example.test --public-base-path /relocated
             --management-origin https://manage-transfer.example.test --management-base-path /ops)
old_generation="$(admin -At -d "$new_site" -c 'SELECT active_generation FROM publication_state')"
operation="$(python3 -c 'import uuid; print(uuid.uuid4())')"
prepare() {
    "$app" achrix:prepare-transferred-publication --site "$SITE_A" "${target_args[@]}"         --operation-id "$operation" --expected-generation "$old_generation"
}
expect_failure restore-stale-binding "requires active-only regeneration" "$app" achrix:register-site "$SITE_A" "${target_args[@]}"
"$app" achrix:status --site "$SITE_A" >"$d/prepared-status.log" 2>&1
grep -Fq "$old_generation" "$d/prepared-status.log"
grep -Fq 'site session override: 480' "$d/prepared-status.log"
# Model an acknowledgement failure in the actual owning operation, after
# the immutable pointer is selected but before the SQL transaction commits.
# The disposable trigger is never installed by the product or in real data.
old_root="$(readlink "$d/destination/publication/current")"
admin -d "$new_site" <<'SQL' >/dev/null
CREATE FUNCTION fixture_stop_publication_confirmation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'fixture publication acknowledgement interrupted'; END
$$;
CREATE TRIGGER fixture_stop_publication_confirmation BEFORE UPDATE OF active_generation ON publication_state
FOR EACH ROW EXECUTE FUNCTION fixture_stop_publication_confirmation();
SQL
expect_failure transfer-selected-interruption "fixture publication acknowledgement interrupted" prepare
test "$(admin -At -d "$new_site" -c 'SELECT active_generation FROM publication_state')" = "$old_generation"
test "$(admin -At -d "$new_site" -c "SELECT state FROM publication_operations WHERE id='$operation'")" = prepared
selected_root="$(readlink "$d/destination/publication/current")"
test "$selected_root" != "$old_root"
expect_failure transfer-pending-registration "Complete the exact prepared destination publication operation" "$app" achrix:register-site "$SITE_A" "${target_args[@]}"
"$app" achrix:status --site "$SITE_A" >"$d/interrupted-status.log" 2>&1
grep -Fq "$operation" "$d/interrupted-status.log"
grep -Fq 'https://manage-transfer.example.test/ops' "$d/interrupted-status.log"
grep -Fq '"selected":true' "$d/interrupted-status.log"
another_operation="$(python3 -c 'import uuid; print(uuid.uuid4())')"
expect_failure transfer-selected-unrelated "retry its exact reviewed operation" "$app" achrix:prepare-transferred-publication --site "$SITE_A" "${target_args[@]}" --operation-id "$another_operation" --expected-generation "$old_generation"
test "$(readlink "$d/destination/publication/current")" = "$selected_root"
# Recreate the earlier pre-selection boundary with the exact product-created
# prepared receipt and immutable root. Only the disposable pointer changes.
python3 - "$d/destination/publication" "$old_root" <<'PYBOUNDARY'
import os, pathlib, sys
root=pathlib.Path(sys.argv[1])
temporary=root/'fixture-pointer'
temporary.symlink_to(sys.argv[2])
temporary.replace(root/'current')
fd=os.open(root,os.O_DIRECTORY)
try: os.fsync(fd)
finally: os.close(fd)
PYBOUNDARY
expect_failure transfer-prepared-unrelated "retry its exact reviewed operation" "$app" achrix:prepare-transferred-publication --site "$SITE_A" "${target_args[@]}" --operation-id "$another_operation" --expected-generation "$old_generation"
test "$(readlink "$d/destination/publication/current")" = "$old_root"
expect_failure transfer-changed-review "publication_operation_conflict" "$app" achrix:prepare-transferred-publication --site "$SITE_A" --public-origin https://transfer.example.test --public-base-path /different --management-origin https://manage-transfer.example.test --management-base-path /ops --operation-id "$operation" --expected-generation "$old_generation"
# An actual independent unpublished site becomes a sibling claim while
# the first prepared root is still unselected. Its own data and the
# source are not touched by the destination regeneration.
"$app" achrix:restore-site --site "$unpublished_id" --bundle "$d/unpublished.zip" --sha256 "$unpublished_sha"
"$app" achrix:register-site "$unpublished_id" --public-origin https://transfer.example.test --public-base-path /relocated/sibling --management-origin https://manage-transfer.example.test --management-base-path /sibling
test "$(admin -At -d "$new_unpublished" -c 'SELECT active_generation IS NULL FROM publication_state')" = t
test "$(admin -At -d "$new_control" -c "SELECT session_idle_minutes IS NULL FROM sites WHERE id='$unpublished_id'")" = t
test "$(admin -At -d "$new_unpublished" -c 'SELECT count(*) FROM publication_operations')" = 0
prepare >"$d/stale-preparation.log" 2>&1
grep -Fq 'stale' "$d/stale-preparation.log"
test "$(admin -At -d "$new_site" -c "SELECT state FROM publication_operations WHERE id='$operation'")" = stale
test "$(readlink "$d/destination/publication/current")" = "$old_root"
prepare
test "$(admin -At -d "$new_site" -c 'SELECT active_generation FROM publication_state')" = "$old_generation"
operation="$another_operation"
expect_failure transfer-reselected-interruption "fixture publication acknowledgement interrupted" prepare
selected_root="$(readlink "$d/destination/publication/current")"
test "$selected_root" != "$old_root"
echo 'PASS: actual independently restored unpublished sibling remains unpublished and inherits destination policy; changed claims make unselected preparation stale without selecting it'
test "$(readlink "$d/destination/publication/current")" = "$selected_root"
admin -d "$new_site" <<'SQL' >/dev/null
DROP TRIGGER fixture_stop_publication_confirmation ON publication_state;
DROP FUNCTION fixture_stop_publication_confirmation();
SQL
prepare
new_generation="$(admin -At -d "$new_site" -c 'SELECT active_generation FROM publication_state')"
test "$new_generation" != "$old_generation"
test "$(readlink "$d/destination/publication/current")" = "$selected_root"
prepare
expect_failure transfer-registration-changed-management "requires active-only regeneration" "$app" achrix:register-site "$SITE_A" --public-origin https://transfer.example.test --public-base-path /relocated --management-origin https://manage-transfer.example.test --management-base-path /different
echo 'PASS: actual selected/acknowledgement failure, modeled pre-selection boundary, exact operation recovery, changed-target and unrelated-operation refusal, retained destination addresses'
test "$(admin -At -d "$new_site" -c 'SELECT active_generation FROM publication_state')" = "$new_generation"
test "$(admin -At -d "$new_control" -c 'SELECT count(*) FROM sites')" = 1
test "$(admin -At -d "${FIXTURE_PREFIX}_a" -c 'SELECT active_generation FROM publication_state')" = "$old_generation"
test "$(admin -At -d "${FIXTURE_PREFIX}_a" -c "SELECT state FROM publication_operations WHERE id='$source_prepared'")" = prepared
test "$(admin -At -d "$new_site" -c "SELECT state FROM publication_operations WHERE id='$source_prepared'")" = stale
echo 'PASS: native unselected prepared source operation is retained as stale only in destination, without selecting its draft output'
python3 - <<'PY2'
import os, subprocess
def query(db, sql):
    return subprocess.check_output(['psql','-X','-At','-v','ON_ERROR_STOP=1','-d',db,'-c',sql],text=True).strip()
source=os.environ['FIXTURE_PREFIX']+'_a'
target=os.environ['CAPTURE_NEW_SITE']
for sql in [
    'SELECT content_id,kind,bucket,intended_revision,active_revision,first_published_at,first_published_on,archive_page,dirty FROM publication_content ORDER BY content_id',
    'SELECT intent_version FROM publication_state',
    'SELECT theme_revision,settings_revision FROM publication_generations WHERE id=(SELECT active_generation FROM publication_state)',
]:
    assert query(source,sql)==query(target,sql),sql
print('PASS: active-only generation preserves intent, active revisions and selection history')
PY2
"$app" achrix:register-site "$SITE_A" "${target_args[@]}"
"$app" achrix:ready --site "$SITE_A"
test "$(admin -At -d "$new_control" -c "SELECT session_idle_minutes FROM sites WHERE id='$SITE_A'::uuid")" = 480
test "$(admin -At -d "$new_control" -c 'SELECT count(*) FROM interactive_sessions')" = 0
test "$(admin -At -d "$new_control" -c 'SELECT count(*) FROM shared_credentials')" = 0
test "$(admin -At -d "$new_control" -c 'SELECT count(*) FROM shared_site_candidates')" = 0
# The destination must resolve pictures without access to either source namespace.
mv "$FIXTURE_DIR/a/avatars" "$d/source-pictures"
mv "$APP_BASE_PATH/storage/avatars" "$d/source-installation-pictures"
cargo test --locked --test web_management postgres_transferred_site -- --ignored --nocapture
mv "$d/source-pictures" "$FIXTURE_DIR/a/avatars"
mv "$d/source-installation-pictures" "$APP_BASE_PATH/storage/avatars"
echo 'PASS: independent local photo, reassociated shared preset and sibling isolation'
expect_failure restore-registered "Restore target is already registered" restore
test "$(admin -At -d "$new_unpublished" -c 'SELECT active_generation IS NULL FROM publication_state')" = t
test "$(admin -At -d "$new_unpublished" -c 'SELECT count(*) FROM publication_operations')" = 0
echo 'PASS: selected local account signs in under new installation/key, foreign shared links are not automatically admitted; registration remains a distinct operation'

# Independent executable-profile transfer. The code-free site and the
# unpublished sibling are already registered and remain intact.
if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" ]]; then
    python3 scripts/check-managed-transfer.py restore "$d/executable.zip" "$exec_sha" "$executable_id"
else
    "$app" achrix:restore-site --site "$executable_id" --bundle "$d/executable.zip" --sha256 "$exec_sha"
fi
exec_old_root="$(readlink "$d/destination/executable-publication/current")"
exec_generation="$(admin -At -d "$new_executable" -c 'SELECT active_generation FROM publication_state')"
test "$exec_generation" = "$exec_source_generation"
export CAPTURE_APP="$app" CAPTURE_EXEC_GENERATION="$exec_generation"
cargo test --locked --test web_management postgres_transfer_executable_reader -- --ignored --nocapture
exec_args=(--public-origin https://exec-transfer.example.test --public-base-path /moved
           --management-origin https://manage-transfer.example.test --management-base-path /exec
           --preview-origin https://exec-preview.example.test)
exec_operation="$(python3 -c 'import uuid; print(uuid.uuid4())')"
exec_prepare() {
    "$app" achrix:prepare-transferred-publication --site "$executable_id" "${exec_args[@]}" --operation-id "$exec_operation" --expected-generation "$exec_generation"
}
expect_failure transfer-exec-missing-preview "theme_isolated_profile_required" "$app" achrix:prepare-transferred-publication --site "$executable_id" "${exec_args[@]:0:8}" --operation-id "$exec_operation" --expected-generation "$exec_generation"
expect_failure transfer-exec-shared-public "exclusively owned distinct public and preview hostnames" "$app" achrix:prepare-transferred-publication --site "$executable_id" --public-origin https://transfer.example.test --public-base-path /executable --management-origin https://manage-transfer.example.test --management-base-path /exec --preview-origin https://exec-preview.example.test --operation-id "$exec_operation" --expected-generation "$exec_generation"
expect_failure transfer-exec-shared-preview "exclusively owned distinct public and preview hostnames" "$app" achrix:prepare-transferred-publication --site "$executable_id" "${exec_args[@]:0:8}" --preview-origin https://manage-transfer.example.test --operation-id "$exec_operation" --expected-generation "$exec_generation"
test "$(readlink "$d/destination/executable-publication/current")" = "$exec_old_root"
# Actual selected/acknowledgement failure, then a modeled unselected
# boundary. The different protected Control management address changes
# executable-profile identity, not the retained transfer addresses.
admin -d "$new_executable" <<'SQL' >/dev/null
CREATE FUNCTION fixture_stop_publication_confirmation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'fixture executable acknowledgement interrupted'; END
$$;
CREATE TRIGGER fixture_stop_publication_confirmation BEFORE UPDATE OF active_generation ON publication_state
FOR EACH ROW EXECUTE FUNCTION fixture_stop_publication_confirmation();
SQL
expect_failure transfer-exec-first-interruption "fixture executable acknowledgement interrupted" exec_prepare
exec_selected="$(readlink "$d/destination/executable-publication/current")"
test "$exec_selected" != "$exec_old_root"
python3 - "$d/destination/executable-publication" "$exec_old_root" "$ACHRIX_TOPOLOGY_FILE" <<'PYEXEC_BOUNDARY'
import json,os,pathlib,sys
root=pathlib.Path(sys.argv[1])
p=root/'fixture-pointer';p.symlink_to(sys.argv[2]);p.replace(root/'current')
fd=os.open(root,os.O_DIRECTORY)
try: os.fsync(fd)
finally: os.close(fd)
old=pathlib.Path(sys.argv[3])
t=json.loads(old.read_text());t['control_management_url']='https://control-transfer-next.example.test/'
next=old.with_name('profile-changed.json');next.write_text(json.dumps(t));next.chmod(0o600)
PYEXEC_BOUNDARY
original_topology="$ACHRIX_TOPOLOGY_FILE"
export ACHRIX_TOPOLOGY_FILE="$d/destination/profile-changed.json"
exec_prepare
test "$(admin -At -d "$new_executable" -c "SELECT state FROM publication_operations WHERE id='$exec_operation'")" = stale
test "$(readlink "$d/destination/executable-publication/current")" = "$exec_old_root"
export ACHRIX_TOPOLOGY_FILE="$original_topology"
exec_operation="$(python3 -c 'import uuid; print(uuid.uuid4())')"
expect_failure transfer-exec-second-interruption "fixture executable acknowledgement interrupted" exec_prepare
exec_selected="$(readlink "$d/destination/executable-publication/current")"
test "$exec_selected" != "$exec_old_root"
export ACHRIX_TOPOLOGY_FILE="$d/destination/profile-changed.json"
admin -d "$new_executable" <<'SQL' >/dev/null
DROP TRIGGER fixture_stop_publication_confirmation ON publication_state;
DROP FUNCTION fixture_stop_publication_confirmation();
SQL
exec_prepare
test "$(readlink "$d/destination/executable-publication/current")" = "$exec_selected"
test "$(admin -At -d "$new_executable" -c "SELECT state FROM publication_operations WHERE id='$exec_operation'")" = confirmed
expect_failure transfer-exec-profile-registration "requires active-only regeneration for the proposed Theme profile" "$app" achrix:register-site "$executable_id" "${exec_args[@]}"
exec_generation="$(admin -At -d "$new_executable" -c 'SELECT active_generation FROM publication_state')"
exec_operation="$(python3 -c 'import uuid; print(uuid.uuid4())')"
exec_prepare
"$app" achrix:register-site "$executable_id" "${exec_args[@]}"
"$app" achrix:ready --site "$executable_id"
test "$(admin -At -d "$new_control" -c "SELECT count(*) FROM theme_previews WHERE site_id='$executable_id'")" = 0
cargo test --locked --test web_management postgres_transferred_executable_site -- --ignored --nocapture
test "$(admin -At -d "${FIXTURE_PREFIX}_guided_resume" -c 'SELECT active_generation FROM publication_state')" = "$exec_source_generation"
test "$(readlink "$d/executable-source/publication/current")" = "$exec_source_root"
test "$(admin -At -d "$new_site" -c 'SELECT active_generation FROM publication_state')" = "$new_generation"
test "$(admin -At -d "$new_unpublished" -c 'SELECT active_generation IS NULL FROM publication_state')" = t
echo 'PASS: executable profile drift before and after selection; exact reconciliation, independently usable destination, unchanged source and other destination sites'

if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" && -n "${ACHRIX_TEST_NGINX:-}" ]]; then
    python3 scripts/check-managed-transfer.py ingress "$d/executable.zip" "$exec_sha" "$executable_id"
fi

# Restore into a populated shared product pool, then capture the selected
# site from that pool and independently restore it to a dedicated pool.
# The same actual portable relations, native schema and root contracts apply.
(
export ACHRIX_TOPOLOGY_FILE="$d/shared-destination/topology.json"
ACHRIX_MIGRATION_TARGET=control "$app" migrate --force
"$app" achrix:restore-site --site "$unpublished_id" --bundle "$d/unpublished.zip" --sha256 "$unpublished_sha"
"$app" achrix:register-site "$unpublished_id" --public-origin https://transfer.example.test --public-base-path /relocated/sibling --management-origin https://manage-transfer.example.test --management-base-path /sibling
snapshot() {
    python3 - "$1" "$2" <<'PYSNAPSHOT'
import hashlib,subprocess,sys,uuid
db,site=sys.argv[1:];site=str(uuid.UUID(site))
def query(sql):
    return subprocess.check_output(['psql','-X','-At','-v','ON_ERROR_STOP=1','-d',db,'-c',sql],text=True).strip()
tables=query("""SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
 WHERE n.nspname='public' AND c.relkind='r' AND EXISTS(SELECT 1 FROM pg_attribute a
 WHERE a.attrelid=c.oid AND a.attname='site_id' AND NOT a.attisdropped)
 AND c.relname<>'site_enrollments' ORDER BY c.relname""").splitlines()
for name in tables:
    assert name.replace('_','').isalnum()
    print(name,hashlib.sha256(query(f"""SELECT coalesce(string_agg(to_jsonb(t)::text,chr(10) ORDER BY to_jsonb(t)::text),'') FROM public."{name}" t WHERE site_id='{site}'::uuid""").encode()).hexdigest())
PYSNAPSHOT
}
snapshot "$shared_pool" "$unpublished_id" >"$d/shared-sibling-before.txt"
sibling_enrollment="$(admin -At -d "$shared_pool" -c "SELECT to_jsonb(e)::text FROM site_enrollments e WHERE site_id='$unpublished_id'")"
pool_snapshot="$(admin -At -d "$shared_pool" -c "SELECT jsonb_build_array((SELECT to_jsonb(o) FROM achrix_ownership o),(SELECT jsonb_agg(to_jsonb(m) ORDER BY migration) FROM migrations m),(SELECT jsonb_agg(jsonb_build_array(relname,relacl) ORDER BY relname) FROM pg_class WHERE relnamespace='public'::regnamespace))")"
"$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha"
"$app" achrix:restore-site --site "$SITE_A" --bundle "$d/site.zip" --sha256 "$sha"
snapshot "${FIXTURE_PREFIX}_a" "$SITE_A" >"$d/shared-source-before.txt"
snapshot "$shared_pool" "$SITE_A" >"$d/shared-restored.txt"
cmp "$d/shared-source-before.txt" "$d/shared-restored.txt"
test "$(admin -At -d "$shared_pool" -c "SELECT jsonb_build_array((SELECT to_jsonb(o) FROM achrix_ownership o),(SELECT jsonb_agg(to_jsonb(m) ORDER BY migration) FROM migrations m),(SELECT jsonb_agg(jsonb_build_array(relname,relacl) ORDER BY relname) FROM pg_class WHERE relnamespace='public'::regnamespace))")" = "$pool_snapshot"
test "$(admin -At -d "$shared_pool" -c "SELECT to_jsonb(e)::text FROM site_enrollments e WHERE site_id='$unpublished_id'")" = "$sibling_enrollment"
snapshot "$shared_pool" "$unpublished_id" >"$d/shared-sibling-after.txt"
cmp "$d/shared-sibling-before.txt" "$d/shared-sibling-after.txt"
test "$(admin -At -d "$shared_pool" -c 'SELECT count(*) FROM site_enrollments')" = 2
"$app" achrix:ready --site "$unpublished_id"
generation="$(admin -At -d "$shared_pool" -c "SELECT active_generation FROM publication_state WHERE site_id='$SITE_A'")"
"$app" achrix:prepare-transferred-publication --site "$SITE_A" "${target_args[@]}" --operation-id "$(python3 -c 'import uuid; print(uuid.uuid4())')" --expected-generation "$generation"
"$app" achrix:register-site "$SITE_A" "${target_args[@]}"
"$app" achrix:ready --site "$SITE_A"
"$app" achrix:ready --site "$unpublished_id"
media_namespace="$d/shared-destination/media-pool/sites/$SITE_A"
test -d "$media_namespace/media/originals"
test ! -e "$d/shared-destination/$SITE_A/private/media"
test "$(cat "$media_namespace/.achrix-media-owner")" = "$SITE_A"
test "$(cat "$d/shared-destination/media-pool/sites/$unpublished_id/.achrix-media-owner")" = "$unpublished_id"
"$app" achrix:capture-site --site "$SITE_A" --output "$d/shared-site.zip"
shared_sha="$(sha256sum "$d/shared-site.zip" | cut -d' ' -f1)"
"$app" achrix:verify-capture --bundle "$d/shared-site.zip" --sha256 "$shared_sha"
snapshot "$shared_pool" "$SITE_A" >"$d/shared-source-selected.txt"
snapshot "$shared_pool" "$unpublished_id" >"$d/shared-sibling-final.txt"
cmp "$d/shared-sibling-before.txt" "$d/shared-sibling-final.txt"
export ACHRIX_TOPOLOGY_FILE="$d/shared-copy/topology.json"
ACHRIX_MIGRATION_TARGET=control "$app" migrate --force
# The independent archive must carry actual Media bytes, not a path or a
# link to the source shared pool. Hide only our disposable source pool
# during restore, then compare the verified per-site exact bytes.
(
    mv "$d/shared-destination/media-pool" "$d/shared-destination/media-pool-offline"
    trap 'mv "$d/shared-destination/media-pool-offline" "$d/shared-destination/media-pool"' EXIT
    "$app" achrix:restore-site --site "$SITE_A" --bundle "$d/shared-site.zip" --sha256 "$shared_sha"
)
python3 - "$media_namespace/media" "$d/shared-copy/$SITE_A/private/media" <<'PYMEDIA'
import pathlib,sys,hashlib,collections
def inspect(root):
    root=pathlib.Path(root)
    files={}
    links=collections.defaultdict(list)
    for p in root.rglob('*'):
        if p.is_file():
            assert not p.is_symlink()
            key=p.relative_to(root).as_posix()
            with p.open('rb') as f: files[key]=hashlib.file_digest(f,'sha256').hexdigest()
            info=p.stat()
            links[(info.st_dev,info.st_ino)].append(key)
    assert files
    return files,sorted(sorted(paths) for paths in links.values() if len(paths)>1)
assert inspect(sys.argv[1])==inspect(sys.argv[2])
print('PASS: independent selected Media component restores exact bytes and site-local hard links with the source physical pool unavailable')
PYMEDIA
snapshot "$copy_pool" "$SITE_A" >"$d/shared-copy-selected.txt"
cmp "$d/shared-source-selected.txt" "$d/shared-copy-selected.txt"
test "$(admin -At -d "$copy_pool" -c 'SELECT count(*) FROM site_enrollments')" = 1
test "$(admin -At -d "$copy_pool" -c "SELECT count(*) FROM account_identity WHERE site_id='$unpublished_id'")" = 0
echo 'PASS: populated shared destination and shared source, exact portable rows, independent dedicated recovery, sibling enrollment/rows and destination native ownership/history/grants retained'
)
