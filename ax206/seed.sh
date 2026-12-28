#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Explicitly run against an isolated, disposable PostgreSQL test cluster.
set -euo pipefail
umask 077
: "${ACHRIX_TEST_POSTGRES:?Set ACHRIX_TEST_POSTGRES=1 for a disposable cluster}"
test "$ACHRIX_TEST_POSTGRES" = 1
: "${PGHOST:?Set the disposable PostgreSQL admin host}"
: "${PGPORT:?Set the disposable PostgreSQL port}"
: "${PGUSER:?Set the disposable PostgreSQL admin role}"
app_host="${ACHRIX_TEST_DB_HOST:-127.0.0.1}"
app="$(realpath "${1:-target/debug/achrix}")"
work="$(mktemp -d)"
prefix="achrixt_$(python3 -c 'import uuid; print(uuid.uuid4().hex[:12])')"
control=10000000-0000-4000-8000-000000000001
a=10000000-0000-4000-8000-000000000002
b=10000000-0000-4000-8000-000000000003
pw="$(python3 -c 'import secrets; print(secrets.token_hex(24))')"
runtime_pw="$(python3 -c 'import secrets; print(secrets.token_hex(24))')"
roles=() dbs=() server=
admin() { psql -X -v ON_ERROR_STOP=1 "$@"; }
cleanup() {
    if [[ -n "$server" ]]; then kill "$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; fi
    for db in "${dbs[@]}"; do admin -d postgres -v db="$db" <<'SQL' >/dev/null || true
DROP DATABASE :"db";
SQL
    done
    for role in "${roles[@]}"; do admin -d postgres -v role="$role" <<'SQL' >/dev/null || true
DROP ROLE :"role";
SQL
    done
    rm -rf -- "$work"
}
trap cleanup EXIT
scopes=(control a b guided_control guided_site guided_resume unowned_target placement_control placement_a placement_b mixed_control mixed_shared mixed_dedicated mixed_rebound mixed_move_dedicated mixed_move_shared mixed_fourth mixed_combined)
if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" ]]; then scopes+=(host_control host_site); fi
if [[ "${ACHRIX_TEST_CAPTURE:-}" = 1 ]]; then scopes+=(mixed_copy_control mixed_copy_site); fi
for scope in "${scopes[@]}"; do
    role="${prefix}_$scope"; db="$role"
    admin -d postgres -v role="$role" -v password="$pw" <<'SQL' >/dev/null
CREATE ROLE :"role" LOGIN PASSWORD :'password';
SQL
    roles+=("$role")
    admin -d postgres -v db="$db" -v role="$role" <<'SQL' >/dev/null
CREATE DATABASE :"db" OWNER :"role";
REVOKE CONNECT ON DATABASE :"db" FROM PUBLIC;
GRANT CONNECT ON DATABASE :"db" TO :"role";
SQL
    dbs+=("$db")
done
# Actual product site operations use independent limited logins; the
# disposable owner remains available solely for lifecycle and assertions.
runtime_scopes=(a b guided_site guided_resume placement_a placement_b unowned_target mixed_shared mixed_dedicated mixed_rebound mixed_move_dedicated mixed_move_shared mixed_fourth mixed_combined)
if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" ]]; then runtime_scopes+=(host_site); fi
if [[ "${ACHRIX_TEST_CAPTURE:-}" = 1 ]]; then runtime_scopes+=(mixed_copy_site); fi
for scope in "${runtime_scopes[@]}"; do
    role="${prefix}_${scope}_runtime"
    admin -d postgres -v role="$role" -v password="$runtime_pw" -v db="${prefix}_$scope" <<'SQL' >/dev/null
CREATE ROLE :"role" LOGIN PASSWORD :'password' NOSUPERUSER NOBYPASSRLS;
GRANT CONNECT ON DATABASE :"db" TO :"role";
SQL
    roles+=("$role")
done
mkdir "$work/a" "$work/b" "$work/guided-site" "$work/guided-resume" "$work/publication-a" "$work/publication-b"
export APP_ENV=local APP_DEBUG=false APP_NAME=AChrix APP_BASE_PATH="$work"
export APP_KEY="base64:$(python3 -c 'import base64,secrets;print(base64.b64encode(secrets.token_bytes(32)).decode())')"
export ACHRIX_TOPOLOGY_FILE="$work/topology.json"
export CONTROL_ID="$control" SITE_A="$a" SITE_B="$b" FIXTURE_PREFIX="$prefix" FIXTURE_PW="$pw" FIXTURE_RUNTIME_PW="$runtime_pw" FIXTURE_HOST="$app_host" FIXTURE_DIR="$work"
python3 - <<'PY'
import os,json,pathlib,uuid
e=os.environ; root=pathlib.Path(e['FIXTURE_DIR'])
def url(scope): return f"postgres://{e['FIXTURE_PREFIX']}_{scope}:{e['FIXTURE_PW']}@{e['FIXTURE_HOST']}:{e['PGPORT']}/{e['FIXTURE_PREFIX']}_{scope}"
def runtime_url(scope):
    return f"postgres://{e['FIXTURE_PREFIX']}_{scope}_runtime:{e['FIXTURE_RUNTIME_PW']}@{e['FIXTURE_HOST']}:{e['PGPORT']}/{e['FIXTURE_PREFIX']}_{scope}"
def add_site(topology, identity, scope, private, publication=None):
    pool=str(uuid.uuid4())
    physical={'id':pool,'placement':'dedicated','database_url':url(scope),'runtime_database_url':runtime_url(scope)}
    topology.setdefault('site_data_pools', []).append(physical)
    binding={'id':identity,'data_pool_id':pool,'private_root':str(root/private)}
    if publication is not None: binding['publication_root']=str(root/publication)
    topology.setdefault('sites', []).append(binding)
data={'installation_id':e['CONTROL_ID'],'control_database_url':url('control'),'control_management_url':'https://control.other.test:8443/control','trusted_proxies':['127.0.0.1'],'trusted_hosts':['127.0.0.1','a.example.test','manage-a.example.test','control.other.test','b.example.test','preview-a.example.test']}
add_site(data,e['SITE_A'],'a','a','publication-a')
add_site(data,e['SITE_B'],'b','b','publication-b')
(root/'topology.json').write_text(json.dumps(data))
unbound=json.loads(json.dumps(data)); unbound['sites']=[]
(root/'unbound.json').write_text(json.dumps(unbound))
# Runtime selection must fail before any site schema effect.
for label in ('missing-runtime','owner-runtime','control-owner-runtime','sibling-owner-runtime','foreign-runtime','bad-runtime'):
    invalid=json.loads(json.dumps(data))
    pool=invalid['site_data_pools'][0]
    if label=='missing-runtime':
        del pool['runtime_database_url']
    elif label=='owner-runtime':
        pool['runtime_database_url']=pool['database_url'].replace('postgres://','postgresql://',1)
    elif label in ('control-owner-runtime','sibling-owner-runtime'):
        scope = 'control' if label == 'control-owner-runtime' else 'b'
        pool['runtime_database_url']=url(scope).rsplit('/',1)[0]+'/'+e['FIXTURE_PREFIX']+'_a'
    elif label=='foreign-runtime':
        pool['runtime_database_url']=runtime_url('b')
    else:
        pool['runtime_database_url']=pool['runtime_database_url'].replace(e['FIXTURE_RUNTIME_PW'],'synthetic-invalid-runtime-secret')
    (root/(label+'.json')).write_text(json.dumps(invalid))

wrong=json.loads(json.dumps(data)); wrong['sites'][0]['data_pool_id']=wrong['sites'][1]['data_pool_id']
(root/'wrong.json').write_text(json.dumps(wrong))
rebound=json.loads(json.dumps(data))
rebound['site_data_pools'][0]['database_url']=url('unowned_target')
rebound['site_data_pools'][0]['runtime_database_url']=runtime_url('unowned_target')
(root/'rebound.json').write_text(json.dumps(rebound))
rebound['sites'][1]['data_pool_id']=rebound['sites'][0]['data_pool_id']
(root/'rebound-sibling.json').write_text(json.dumps(rebound))
# Two independently prepared physical targets compete for one as-yet
# unclaimed dedicated pool UUID in the same disposable Control database.
# Separate configuration directories bypass the host-local lock so the
# native Control transaction is actually responsible for serialization.
placement_installation=str(uuid.uuid4())
placement_pool=str(uuid.uuid4())
for label in ('a','b'):
    directory=root/f'placement-{label}'
    (directory/'private').mkdir(parents=True)
    t={'installation_id':placement_installation,
       'control_database_url':url('placement_control'),
       'site_data_pools':[{'id':placement_pool,'placement':'dedicated','database_url':url(f'placement_{label}'),'runtime_database_url':runtime_url(f'placement_{label}')}],
       'sites':[{'id':str(uuid.uuid4()),'data_pool_id':placement_pool,'private_root':str(directory/'private')}]}
    (directory/'topology.json').write_text(json.dumps(t))
# Actual mixed-placement product fixture, not a model schema.
mixed=json.loads(json.dumps(data))
mixed['installation_id']=str(uuid.uuid4())
mixed['control_database_url']=url('mixed_control')
mixed['site_data_pools']=[]; mixed['sites']=[]
mixed['trusted_hosts'].extend(['c.example.test','manage-c.example.test'])
(root/'mixed').mkdir()
for name in ('a','b','c','publication-a','publication-b','publication-c'):
    (root/'mixed'/name).mkdir()
add_site(mixed,e['SITE_A'],'mixed_shared','mixed/a','mixed/publication-a')
mixed['site_data_pools'][0]['placement']='shared'
mixed['sites'].append({'id':e['SITE_B'],'data_pool_id':mixed['site_data_pools'][0]['id'],
                       'private_root':str(root/'mixed/b'),'publication_root':str(root/'mixed/publication-b')})
add_site(mixed,'10000000-0000-4000-8000-000000000004','mixed_dedicated','mixed/c','mixed/publication-c')
# Prepared target pools have no logical site assignment.
for scope,policy in [('mixed_move_dedicated','dedicated'),('mixed_move_shared','shared')]:
    mixed['site_data_pools'].append({'id':str(uuid.uuid4()),'placement':policy,
        'database_url':url(scope),'runtime_database_url':runtime_url(scope)})
media_id=str(uuid.uuid4())
media_root=root/'mixed/media-pool'
media_root.mkdir(mode=0o700)
mixed['media_pools']=[{'id':media_id,'placement':'shared','root':str(media_root)}]
mixed['sites'][0]['media_pool_id']=media_id
mixed['sites'][2]['media_pool_id']=media_id
# A separate external dedicated Media pool for the fourth site.
fourth_media=str(uuid.uuid4())
(root/'mixed/media-dedicated').mkdir(mode=0o700)
mixed['media_pools'].append({'id':fourth_media,'placement':'dedicated','root':str(root/'mixed/media-dedicated')})
(root/'mixed/topology.json').write_text(json.dumps(mixed))
# Fourth site activates only after the existing three-site fixtures and
# DB move assertions have exercised the same baseline contracts.
four=json.loads(json.dumps(mixed))
four['trusted_hosts'].extend(['d.example.test','manage-d.example.test'])
(root/'mixed/d').mkdir()
(root/'mixed/publication-d').mkdir()
add_site(four,'10000000-0000-4000-8000-000000000005','mixed_fourth','mixed/d','mixed/publication-d')
four['sites'][-1]['media_pool_id']=fourth_media
four['site_data_pools'].append({'id':str(uuid.uuid4()),'placement':'shared',
    'database_url':url('mixed_combined'),'runtime_database_url':runtime_url('mixed_combined')})
for label,policy in [('media-move-dedicated','dedicated'),('media-move-shared','shared')]:
    path=root/'mixed'/label
    path.mkdir(mode=0o700)
    four['media_pools'].append({'id':str(uuid.uuid4()),'placement':policy,'root':str(path)})
    if label=='media-move-shared':
        four['media_pools'][-1]['reuse_domain']=str(uuid.uuid4())

(root/'mixed/four.json').write_text(json.dumps(four))
if e.get('ACHRIX_TEST_CAPTURE') == '1':
    # Independent recovery of the actual populated compatible-domain fixture.
    # Reuse the existing disposable native database provisioning and layout.
    destination=json.loads(json.dumps(mixed))
    destination['installation_id']=str(uuid.uuid4())
    destination['control_database_url']=url('mixed_copy_control')
    destination['site_data_pools']=[];destination['sites']=[];destination['media_pools']=[]
    (root/'mixed-copy/private').mkdir(parents=True,mode=0o700)
    (root/'mixed-copy/publication').mkdir(mode=0o700)
    add_site(destination,e['SITE_A'],'mixed_copy_site','mixed-copy/private','mixed-copy/publication')
    (root/'mixed-copy/topology.json').write_text(json.dumps(destination))

domain_drift=json.loads(json.dumps(four))
domain_drift['media_pools'][-1].pop('reuse_domain')
(root/'mixed/media-domain-drift.json').write_text(json.dumps(domain_drift))
conflict=json.loads(json.dumps(four))
(root/'mixed/e').mkdir()
conflict['trusted_hosts'].extend(['e.example.test','manage-e.example.test'])
conflict['sites'].append({'id':'10000000-0000-4000-8000-000000000006','data_pool_id':four['site_data_pools'][3]['id'],'private_root':str(root/'mixed/e'),'media_pool_id':fourth_media})
(root/'mixed/media-conflict.json').write_text(json.dumps(conflict))
# Config proposals cannot silently change retained placement.
media_drift=json.loads(json.dumps(mixed))
media_drift['sites'][0].pop('media_pool_id')
(root/'mixed/media-proposal.json').write_text(json.dumps(media_drift))
# A different, empty root cannot replace a claimed physical instance.
(root/'mixed/media-impostor').mkdir(mode=0o700)
media_rebound=json.loads(json.dumps(mixed))
media_rebound['media_pools'][0]['root']=str(root/'mixed/media-impostor')
(root/'mixed/media-rebound.json').write_text(json.dumps(media_rebound))
single=json.loads(json.dumps(mixed));single['sites']=single['sites'][:1]
single.pop('control_management_url',None)
(root/'mixed/single.json').write_text(json.dumps(single))
rebound=json.loads(json.dumps(mixed))
rebound['site_data_pools'][0]['database_url']=url('mixed_rebound')
rebound['site_data_pools'][0]['runtime_database_url']=runtime_url('mixed_rebound')
(root/'mixed/rebound.json').write_text(json.dumps(rebound))
changed=json.loads(json.dumps(mixed));changed['site_data_pools'][0]['placement']='dedicated'
(root/'mixed/changed-policy.json').write_text(json.dumps(changed))
offline=json.loads(json.dumps(data))
offline['site_data_pools'][1]['database_url']=url('b')+'_missing'
offline['site_data_pools'][1]['runtime_database_url']=runtime_url('b')+'_missing'
offline['sites'][1]['private_root']=str(root/'not-mounted')
(root/'offline.json').write_text(json.dumps(offline))
guided={'installation_id':'20000000-0000-4000-8000-000000000001','control_database_url':url('guided_control'),'trusted_hosts':['guided.example.test','manage.guided.example.test']}
add_site(guided,'20000000-0000-4000-8000-000000000002','guided_site','guided-site')
(root/'guided.json').write_text(json.dumps(guided))
add_site(guided,'20000000-0000-4000-8000-000000000003','guided_resume','guided-resume')
(root/'guided-expanded.json').write_text(json.dumps(guided))
if e.get('ACHRIX_TEST_HOST_ARTIFACT'):
    (root/'host-site').mkdir(mode=0o700)
    host={'installation_id':'30000000-0000-4000-8000-000000000001',
          'control_database_url':url('host_control'),'trusted_proxies':['127.0.0.1'],
          'trusted_hosts':['127.0.0.1','a.example.test','manage-a.example.test']}
    add_site(host,'30000000-0000-4000-8000-000000000002','host_site','host-site')
    host['site_data_pools'][0]['placement']='shared'
    (root/'host-media').mkdir(mode=0o700)
    host['media_pools']=[{'id':str(uuid.uuid4()),'placement':'shared','root':str(root/'host-media')}]
    host['sites'][0]['media_pool_id']=host['media_pools'][0]['id']
    (root/'host-empty.json').write_text(json.dumps(host))
PY
# The configured physical pool identities are distinct from their sites.
read -r pool_a pool_b < <(python3 -c 'import json,sys; print(*(x["data_pool_id"] for x in json.load(open(sys.argv[1]))["sites"]))' "$ACHRIX_TOPOLOGY_FILE")
test "$pool_a" != "$a"
test "$pool_b" != "$b"
unset FIXTURE_PW FIXTURE_RUNTIME_PW
# The actual product UI participates in both one-site and expanded checks.
resources_root="${ACHRIX_TEST_ARTIFACT_ROOT:-.}"
test -f "$resources_root/public/build/.vite/manifest.json"
mkdir -p "$work/public" "$work/resources"
cp -a "$resources_root/public/build" "$work/public/"
cp -a "$resources_root/resources/views" "$resources_root/resources/lang" "$work/resources/"
expect_failure() {
    local scenario="$1" diagnostic="$2"; shift 2
    local log="$work/$scenario.log"
    if "$@" >"$log" 2>&1; then
        echo "FAIL $scenario: expected refusal" >&2; cat "$log" >&2; exit 1
    fi
    if ! grep -Fq -- "$diagnostic" "$log"; then
        echo "FAIL $scenario: expected diagnostic: $diagnostic" >&2
        cat "$log" >&2; exit 1
    fi
    printf 'PASS: %s
' "$scenario"
}
migrate() { ACHRIX_MIGRATION_TARGET="$1" "$app" migrate --force; }
register() { local id="$1" pub="$2" manage="$3"; shift 3; "$app" achrix:register-site "$id" --public-origin "$pub" --management-origin "$manage" "$@"; }
export ACHRIX_TOPOLOGY_FILE="$work/mixed/topology.json"
read -r shared dedicated < <(python3 -c 'import json,sys; print(*(p["id"] for p in json.load(open(sys.argv[1]))["site_data_pools"][:2]))' "$ACHRIX_TOPOLOGY_FILE")
c=10000000-0000-4000-8000-000000000004
migrate control
migrate "site-pool:$shared"
migrate "site-pool:$dedicated"
register "$a" https://a.example.test https://manage-a.example.test
register "$b" https://a.example.test https://manage-a.example.test --public-base-path /news --management-base-path /team
register "$c" https://c.example.test https://manage-c.example.test --management-base-path /ops
for site in "$a" "$b" "$c"; do
 pool=mixed_shared
 if test "$site" = "$c"; then pool=mixed_dedicated; fi
 admin -d "${prefix}_$pool" -v site="$site" <<'SQL'
BEGIN;
INSERT INTO publication_routes(site_id,route,owner_key,status)
SELECT :'site'::uuid,'/route/'||i,:'site'||':'||i,'gone' FROM generate_series(1,12000) i;
INSERT INTO theme_assets(site_id,digest,kind,byte_count)
SELECT :'site'::uuid,:'site'||lpad(i::text,28,'0'),'css',1 FROM generate_series(1,12000) i;
INSERT INTO media_assets(site_id,id,head_revision)
SELECT :'site'::uuid,md5(i::text)::uuid,md5(i::text)::uuid FROM generate_series(1,12000) i;
INSERT INTO media_sources(site_id,id,media_id,filename,format,byte_count,digest,actor_key)
SELECT :'site'::uuid,md5(i::text)::uuid,md5(i::text)::uuid,'probe.png','png',1,:'site'||lpad(i::text,28,'0'),'probe' FROM generate_series(1,12000) i;
COMMIT;
ANALYZE;
SQL
done
python3 "$D/run.py" > "$D/results"
