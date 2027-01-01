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
scopes=(domains_control domains_site kind_control kind_site control a b guided_control guided_site guided_resume unowned_target placement_control placement_a placement_b mixed_control mixed_shared mixed_dedicated mixed_rebound mixed_move_dedicated mixed_move_shared mixed_fourth mixed_combined)
if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" ]]; then scopes+=(host_control host_site); fi
if [[ "${ACHRIX_TEST_CAPTURE:-}" = 1 ]]; then scopes+=(mixed_copy_control mixed_copy_site); fi
if [[ "${ACHRIX_TEST_EVOLUTION:-}" = 1 ]]; then
    test "${ACHRIX_TEST_CAPTURE:-}" = 1
    scopes+=(fresh_control fresh_site)
fi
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
runtime_scopes=(domains_site kind_site a b guided_site guided_resume placement_a placement_b unowned_target mixed_shared mixed_dedicated mixed_rebound mixed_move_dedicated mixed_move_shared mixed_fourth mixed_combined)
if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" ]]; then runtime_scopes+=(host_site); fi
if [[ "${ACHRIX_TEST_CAPTURE:-}" = 1 ]]; then runtime_scopes+=(mixed_copy_site); fi
if [[ "${ACHRIX_TEST_EVOLUTION:-}" = 1 ]]; then runtime_scopes+=(fresh_site); fi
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
(root/'domains.json').write_text(json.dumps({'control': url('domains_control'), 'site': url('domains_site'),
                                             'site_runtime': runtime_url('domains_site')}))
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
guided={'installation_id':'20000000-0000-4000-8000-000000000001','control_database_url':url('guided_control'),'trusted_hosts':['guided.example.test','manage.guided.example.test','first.guided.example.test','preview.guided.example.test']}
add_site(guided,'20000000-0000-4000-8000-000000000002','guided_site','guided-site')
(root/'guided.json').write_text(json.dumps(guided))
add_site(guided,'20000000-0000-4000-8000-000000000003','guided_resume','guided-resume')
(root/'guided-expanded.json').write_text(json.dumps(guided))
kind={'installation_id':str(uuid.uuid4()),'control_database_url':url('kind_control'),'trusted_hosts':['kind.example.test','manage-kind.example.test']}
(root/'kind-private').mkdir(mode=0o700)
(root/'kind-public').mkdir(mode=0o700)
add_site(kind,str(uuid.uuid4()),'kind_site','kind-private','kind-public')
(root/'kind.json').write_text(json.dumps(kind))
if e.get("ACHRIX_TEST_HTTPS")=="connections":
    # Start from the same single-site installation, then supply prepared
    # destinations to the lifecycle operator. This run does not use guided_site.
    for folder in ('new-private','new-public','other-private','other-public','new-media','restore-private'):
        (root/folder).mkdir(mode=0o700)
    add_site(kind,str(uuid.uuid4()),'guided_site','new-private','new-public')
    pool=kind['site_data_pools'][-1]
    pool['placement']='shared'
    media=str(uuid.uuid4())
    kind['media_pools']=[{'id':media,'placement':'shared','root':str(root/'new-media')}]
    kind['sites'].append({'id':str(uuid.uuid4()),'data_pool_id':pool['id'],'media_pool_id':media,
        'private_root':str(root/'other-private'),'publication_root':str(root/'other-public')})
    kind['sites'].append({'id':'fa000000-0000-4000-8000-000000000003','data_pool_id':pool['id'],
        'reserved_for_restore':True,'private_root':str(root/'restore-private')})
    (root/'kind-expanded.json').write_text(json.dumps(kind))
if e.get('ACHRIX_TEST_EVOLUTION')=='1':
    fresh={'installation_id':str(uuid.uuid4()),'control_database_url':url('fresh_control'),
           'trusted_hosts':data['trusted_hosts'],'trusted_proxies':['127.0.0.1']}
    for path in ['fresh-private','fresh-publication']:(root/path).mkdir(mode=0o700)
    add_site(fresh,e['SITE_A'],'fresh_site','fresh-private','fresh-publication')
    (root/'fresh.json').write_text(json.dumps(fresh))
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
if [[ "${ACHRIX_TEST_HTTPS:-}" = connections ]]; then
    export ACHRIX_TOPOLOGY_FILE="$work/kind.json"
    KIND_NATIVE="$app" BCRYPT_ROUNDS=4 cargo test --locked --lib postgres_connection_setup -- --ignored --nocapture
    export ACHRIX_TOPOLOGY_FILE="$work/kind-expanded.json"
    pool="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["site_data_pools"][-1]["id"])' "$ACHRIX_TOPOLOGY_FILE")"
    migrate "site-pool:$pool"
    bash scripts/check-management-https.sh "$app"
    exit 0
fi
python3 -B tests/support/managed_domain.py "$app" "$work/domains.json"
ACHRIX_TOPOLOGY_FILE="$work/kind.json" KIND_NATIVE="$app" BCRYPT_ROUNDS=4 cargo test --locked --lib postgres_third_kind -- --ignored --nocapture
python3 tests/support/dedicated_placement.py "$app"

# Bounded qualification of the future native tenant context and physical
# admission fence. The fixture does not change the current product schema.
tenant_owner="${prefix}_tenant_owner"
tenant_runtime="${prefix}_tenant_runtime"
tenant_db="${prefix}_tenant"
tenant_pw="$(python3 -c 'import secrets; print(secrets.token_hex(24))')"
for role in "$tenant_owner" "$tenant_runtime"; do
    admin -d postgres -v role="$role" -v password="$tenant_pw" <<'SQL' >/dev/null
CREATE ROLE :"role" LOGIN PASSWORD :'password' NOSUPERUSER NOBYPASSRLS;
SQL
    roles+=("$role")
done
admin -d postgres -v owner="$tenant_owner" -v runtime="$tenant_runtime" -v db="$tenant_db" <<'SQL' >/dev/null
CREATE DATABASE :"db" OWNER :"owner";
REVOKE CONNECT ON DATABASE :"db" FROM PUBLIC;
GRANT CONNECT ON DATABASE :"db" TO :"runtime";
SQL
dbs+=("$tenant_db")
admin -d "$tenant_db" -v owner="$tenant_owner" -v runtime="$tenant_runtime" -v a="$SITE_A" -v b="$SITE_B" <<'SQL' >/dev/null
SET ROLE :"owner";
CREATE TABLE fixture_pool(id uuid PRIMARY KEY);
INSERT INTO fixture_pool VALUES('20000000-0000-4000-8000-000000000001');
CREATE TABLE fixture_enrollment(site_id uuid PRIMARY KEY,epoch bigint NOT NULL,active boolean NOT NULL);
INSERT INTO fixture_enrollment VALUES (:'a'::uuid,1,true),(:'b'::uuid,1,true);
CREATE TABLE fixture_items(
    site_id uuid NOT NULL DEFAULT nullif(current_setting('achrix.site_id',true),'')::uuid,
    id integer NOT NULL,slug text NOT NULL,
    PRIMARY KEY(site_id,id),UNIQUE(site_id,slug)
);
CREATE TABLE fixture_refs(
    site_id uuid NOT NULL DEFAULT nullif(current_setting('achrix.site_id',true),'')::uuid,
    id integer NOT NULL,item_id integer NOT NULL,
    PRIMARY KEY(site_id,id),FOREIGN KEY(site_id,item_id) REFERENCES fixture_items(site_id,id)
);
INSERT INTO fixture_items VALUES (:'a'::uuid,1,'a'),(:'b'::uuid,1,'b');
ALTER TABLE fixture_items ENABLE ROW LEVEL SECURITY;
ALTER TABLE fixture_items FORCE ROW LEVEL SECURITY;
ALTER TABLE fixture_refs ENABLE ROW LEVEL SECURITY;
ALTER TABLE fixture_refs FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_items ON fixture_items TO :"runtime"
    USING (site_id=nullif(current_setting('achrix.site_id',true),'')::uuid)
    WITH CHECK (site_id=nullif(current_setting('achrix.site_id',true),'')::uuid);
CREATE POLICY tenant_refs ON fixture_refs TO :"runtime"
    USING (site_id=nullif(current_setting('achrix.site_id',true),'')::uuid)
    WITH CHECK (site_id=nullif(current_setting('achrix.site_id',true),'')::uuid);
GRANT SELECT,INSERT,UPDATE,DELETE ON fixture_items,fixture_refs TO :"runtime";
-- Lock-only narrow function: the runtime cannot write or enumerate enrollment.
-- PostgreSQL requires UPDATE privilege for a locking SELECT; retain that
-- privilege at the owning function, with a fixed search path and exact keys.
CREATE FUNCTION fixture_admit(wanted_site uuid,wanted_pool uuid,wanted_epoch bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE admitted boolean;
BEGIN
    SELECT true INTO admitted
    FROM public.fixture_enrollment e,public.fixture_pool p
    WHERE e.site_id=wanted_site AND e.epoch=wanted_epoch AND e.active AND p.id=wanted_pool
    FOR SHARE OF e;
    RETURN coalesce(admitted,false);
END
$$;
REVOKE ALL ON FUNCTION fixture_admit(uuid,uuid,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fixture_admit(uuid,uuid,bigint) TO :"runtime";
SQL
ACHRIX_TEST_TENANT_URL="postgres://$tenant_runtime:$tenant_pw@$FIXTURE_HOST:$PGPORT/$tenant_db" \
ACHRIX_TEST_TENANT_OWNER_URL="postgres://$tenant_owner:$tenant_pw@$FIXTURE_HOST:$PGPORT/$tenant_db" \
    cargo test --locked --test tenant_persistence native_tenant_admission -- --ignored --nocapture
unset tenant_pw
# The guided journey owns its separate disposable topology; the original
# migration and management regressions below keep their independent state.
export GUIDED_TOPOLOGY_FILE="$work/guided.json"
export GUIDED_EXPANDED_TOPOLOGY_FILE="$work/guided-expanded.json"
# First-use uses the same protected libpq service-file path as native capture.
# Exercise real server/client compatibility before any guided migration.
python3 - "$app" "$GUIDED_TOPOLOGY_FILE" <<'PYPROBE'
import json, subprocess, sys
from urllib.parse import urlsplit, urlunsplit
app, path = sys.argv[1:]
topology = json.load(open(path))
pool_id = topology["sites"][0]["data_pool_id"]
urls = [topology["control_database_url"], next(p["database_url"] for p in topology["site_data_pools"] if p["id"] == pool_id)]
identities = []
for url in urls:
    result = subprocess.run([app, "--probe-install-database"], input=url,
                            text=True, capture_output=True)
    if result.returncode:
        raise SystemExit("Native installer database probe failed: " + result.stderr)
    identity = json.loads(result.stdout)
    assert identity["owned"] is True and identity["database"] == urlsplit(url).path[1:]
    assert identity["role"] == urlsplit(url).username and int(identity["database_oid"]) > 0
    assert url not in result.stdout and urlsplit(url).password not in result.stdout
    identities.append(identity)
assert identities[0]["database_oid"] != identities[1]["database_oid"]
runtime_url = next(p["runtime_database_url"] for p in topology["site_data_pools"] if p["id"] == pool_id)
runtime = subprocess.run([app, "--probe-install-runtime"], input=runtime_url, text=True, capture_output=True)
assert runtime.returncode == 0, runtime.stderr
runtime_identity = json.loads(runtime.stdout)
assert runtime_identity["restricted"] is True and runtime_identity["database_oid"] == identities[1]["database_oid"]
assert runtime_identity["role"] != identities[1]["role"]
assert urlsplit(runtime_url).password not in runtime.stdout
bad_role = subprocess.run([app, "--probe-install-runtime"], input=urls[1], text=True, capture_output=True)
assert bad_role.returncode != 0 and not bad_role.stdout
assert urls[1] not in bad_role.stderr and urlsplit(urls[1]).password not in bad_role.stderr
print("PASS: native runtime preflight identifies separate restricted login on the same physical database and refuses the owner")
parts = urlsplit(urls[0])
bad_secret = "synthetic-invalid-install-password"
wrong = urlunsplit((parts.scheme, f"{parts.username}:{bad_secret}@{parts.hostname}:{parts.port}", parts.path, parts.query, ""))
failed = subprocess.run([app, "--probe-install-database"], input=wrong, text=True, capture_output=True)
assert failed.returncode != 0 and not failed.stdout
assert bad_secret not in failed.stderr and wrong not in failed.stderr
print("PASS: native first-use PostgreSQL identity, actual pg_dump/pg_restore schema compatibility, and protected invalid credentials")
PYPROBE
if [[ "$PGHOST" = 127.0.0.1 && "$app_host" = 127.0.0.1 ]]; then
    python3 tests/support/local_runtime_provision.py "$app"
else
    echo "SKIP: native local installer transport fixture requires loopback PostgreSQL"
fi
test "$(admin -At -d "${prefix}_guided_control" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
test "$(admin -At -d "${prefix}_guided_site" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
expect_failure guided-no-interaction "without an interactive terminal" env ACHRIX_TOPOLOGY_FILE="$GUIDED_TOPOLOGY_FILE" "$app" achrix:setup --no-interaction </dev/null
expect_failure guided-stale-plan "Protected topology changed" env ACHRIX_TOPOLOGY_FILE="$GUIDED_TOPOLOGY_FILE" ACHRIX_MIGRATION_TARGET=control ACHRIX_EXPECT_TOPOLOGY_REVISION=stale "$app" migrate --force
# Replace only this fixture's empty Control DB after the interactive review.
# Use the same database name and owner but a different PostgreSQL OID.
db="${prefix}_guided_control"
dbs+=("${db}_original")
cat >"$work/swap-migration" <<'SWAP'
#!/usr/bin/env bash
set -eu
test "$ACHRIX_TEST_POSTGRES" = 1
[[ "$FIXTURE_PREFIX" =~ ^achrixt_[0-9a-f]{12}$ ]]
test "$ACHRIX_MIGRATION_TARGET" = control
db="${FIXTURE_PREFIX}_guided_control"
psql -X -v ON_ERROR_STOP=1 -d postgres -v db="$db" -v original="${db}_original" <<'SQL'
ALTER DATABASE :"db" WITH ALLOW_CONNECTIONS false;
SELECT pg_terminate_backend(pid,5000) FROM pg_stat_activity WHERE datname=:'db';
ALTER DATABASE :"db" RENAME TO :"original";
CREATE DATABASE :"db" OWNER :"db";
SQL
exec "$GUIDED_NATIVE" "$@"
SWAP
chmod 700 "$work/swap-migration"
export GUIDED_NATIVE="$app" GUIDED_SWAP="$work/swap-migration"
BCRYPT_ROUNDS=4 cargo test --locked --test guided_setup postgres_guided_swap -- --ignored --nocapture
test "$(admin -At -d "$db" -c "SELECT count(*) FROM pg_class WHERE relnamespace='public'::regnamespace")" = 0
admin -d postgres -v db="$db" -v original="${db}_original" <<'SQL'
DROP DATABASE :"db";
ALTER DATABASE :"original" RENAME TO :"db";
ALTER DATABASE :"db" WITH ALLOW_CONNECTIONS true;
SQL
unset 'dbs[-1]'
BCRYPT_ROUNDS=4 cargo test --locked --test guided_setup postgres_guided_setup -- --ignored --nocapture
env ACHRIX_TOPOLOGY_FILE="$GUIDED_TOPOLOGY_FILE" "$app" achrix:ready --site 20000000-0000-4000-8000-000000000002
env ACHRIX_TOPOLOGY_FILE="$GUIDED_TOPOLOGY_FILE" "$app" achrix:setup --no-interaction
unset GUIDED_TOPOLOGY_FILE GUIDED_EXPANDED_TOPOLOGY_FILE

"$app" --build-info
# Native host planning must not initialize an unregistered site or Control.
"$app" achrix:host-plan >"$work/initial-host-plan.json"
# Compare the native plan and persisted ledger to the exact source files.
# The same ordered inputs drive the managed and forward-migration fixtures.
migration_names() {
    local LC_ALL=C file
    for file in database/migrations/"$1"/*.rs; do
        test -f "$file" || return 1
        basename "$file" .rs
    done
}
control_history="$(migration_names control | paste -sd, -)"
site_history="$(migration_names site | paste -sd, -)"
export ACHRIX_TEST_CONTROL_HISTORY="$control_history" ACHRIX_TEST_SITE_HISTORY="$site_history"
python3 - "$work/initial-host-plan.json" "$control_history" <<'PYTHON'
import json,sys
p=json.load(open(sys.argv[1]))
assert p["configured_sites"]==2 and p["registered_sites"]==[]
assert len(p["targets"])==1 and p["targets"][0]["scope"]=="control"
assert p["targets"][0]["pending"]==sys.argv[2].split(",")
assert json.loads(p["targets"][0]["database_identity"])["database"]
PYTHON
test "$(admin -At -d "${prefix}_control" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
echo 'PASS: native host plan observes empty Control without mutation'
expect_failure host-physical-identity-drift "Physical PostgreSQL identity changed" env ACHRIX_EXPECT_DATABASE_IDENTITY=stale ACHRIX_OFFLINE_MIGRATION=1 ACHRIX_MIGRATION_TARGET=control "$app" migrate --force
test "$(admin -At -d "${prefix}_control" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
"$app" achrix:status --site "$a" >"$work/initial-status.log" 2>&1
grep -Fq 'native migration(s) pending' "$work/initial-status.log"
grep -Fq 'Site registration: missing' "$work/initial-status.log"
grep -Fq 'Live service, ingress and administrator login are not verified' "$work/initial-status.log"
expect_failure empty-control-readiness "database is not initialized" "$app" achrix:ready
expect_failure missing-migration-target "Set ACHRIX_MIGRATION_TARGET" "$app" migrate --force
# Verify that the native fallback cannot import an implicit schema artifact.
mkdir -p "$work/database/schema"
printf '%s
' '-- disposable schema artifact' >"$work/database/schema/control-schema.sql"
expect_failure implicit-schema-artifact "Unsupported schema artifact" env ACHRIX_MIGRATION_TARGET=control "$app" migrate --force
test "$(admin -At -d "${prefix}_control" -c "SELECT to_regclass('public.migrations') IS NULL AND to_regclass('public.achrix_ownership') IS NULL")" = t
rm "$work/database/schema/control-schema.sql"
printf '%s
' 'disposable archive marker' >"$work/database/schema/control-schema.dump"
expect_failure implicit-schema-archive "Unsupported schema artifact" env ACHRIX_MIGRATION_TARGET=control "$app" migrate --force
test "$(admin -At -d "${prefix}_control" -c "SELECT to_regclass('public.migrations') IS NULL AND to_regclass('public.achrix_ownership') IS NULL")" = t
rm "$work/database/schema/control-schema.dump"
ACHRIX_MIGRATION_TARGET=control "$app" migrate:status
# The two processes must serialize the initial native migration.
migrate control >"$work/migrate-first.log" 2>&1 & first=$!
migrate control >"$work/migrate-second.log" 2>&1 & second=$!
wait "$first" || { cat "$work/migrate-first.log"; exit 1; }
wait "$second" || { cat "$work/migrate-second.log"; exit 1; }
cat "$work/migrate-first.log" "$work/migrate-second.log"
# Wrong native database option cannot select another configured binding.
expect_failure wrong-migration-connection "database connection \`site-pool:$pool_a\` isn't defined" env ACHRIX_MIGRATION_TARGET=control "$app" migrate --database "site-pool:$pool_a" --force
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
# The owned schema and exact history commit together. An old or incomplete
# record must never initiate a historical upgrade or alter retained data.
test "$(admin -At -d "${prefix}_control" -c 'SELECT identity FROM achrix_ownership')" = "$control"
test "$(admin -At -d "${prefix}_control" -c "SELECT string_agg(migration,',' ORDER BY id) FROM migrations")" = "$control_history"
admin -d "${prefix}_control" -c "UPDATE migrations SET migration='0001_control_inventory_schema' WHERE migration='0001_control_daily_schema'" >/dev/null
expect_failure historical-control-history "incompatible migration history" "$app" achrix:ready
expect_failure historical-control-migration "incompatible migration history" migrate control
test "$(admin -At -d "${prefix}_control" -c 'SELECT migration FROM migrations ORDER BY id LIMIT 1')" = 0001_control_inventory_schema
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 0
admin -d "${prefix}_control" -c "UPDATE migrations SET migration='0001_control_daily_schema' WHERE migration='0001_control_inventory_schema'" >/dev/null
admin -d "${prefix}_control" -c "UPDATE migrations SET batch=2" >/dev/null
expect_failure invalid-native-batch-readiness "incompatible migration history" "$app" achrix:ready
expect_failure invalid-native-batch "incompatible migration history" migrate control
test "$(admin -At -d "${prefix}_control" -c 'SELECT DISTINCT batch FROM migrations')" = 2
admin -d "${prefix}_control" -c "UPDATE migrations SET batch=1" >/dev/null
duplicate_id="$(admin -qAt -d "${prefix}_control" -c "INSERT INTO migrations(migration,batch) VALUES ('0001_control_daily_schema',1) RETURNING id")"
expect_failure duplicate-native-history-readiness "incompatible migration history" "$app" achrix:ready
expect_failure duplicate-native-history "incompatible migration history" migrate control
test "$(admin -At -d "${prefix}_control" -c "SELECT string_agg(migration,',' ORDER BY id) FROM migrations")" = "$control_history,0001_control_daily_schema"
admin -d "${prefix}_control" -c "DELETE FROM migrations WHERE id=$duplicate_id" >/dev/null
admin -d "${prefix}_control" -c "ALTER TABLE public.site_placement_moves RENAME COLUMN review_digest TO review_digest_missing" >/dev/null
expect_failure missing-placement-history-column "Incompatible Control" "$app" achrix:ready
admin -d "${prefix}_control" -c "ALTER TABLE public.site_placement_moves RENAME COLUMN review_digest_missing TO review_digest" >/dev/null
"$app" achrix:ready
migrate control
echo 'PASS: atomic Control initialization, exact retry and read-only refusal of historical native history'
# An invalid runtime profile must not initialize or mutate an empty
# selected owner database, nor grant access to the wrong physical target.
expect_failure missing-runtime "runtime_database_url is required" env ACHRIX_TOPOLOGY_FILE="$work/missing-runtime.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
expect_failure owner-runtime "independent restricted PostgreSQL login" env ACHRIX_TOPOLOGY_FILE="$work/owner-runtime.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
# Real cluster principals may have different DSNs to the same destination.
# Give the disposable foreign owners CONNECT, not target ownership.
admin -d postgres -c "GRANT CONNECT ON DATABASE ${prefix}_a TO ${prefix}_control,${prefix}_b" >/dev/null
for label in control-owner-runtime sibling-owner-runtime; do
    expect_failure "$label" "independent restricted PostgreSQL login" env ACHRIX_TOPOLOGY_FILE="$work/$label.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
done
admin -d postgres -c "GRANT ${prefix}_b TO ${prefix}_a_runtime" >/dev/null
expect_failure runtime-owner-membership "independent restricted PostgreSQL login" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
admin -d postgres -c "REVOKE ${prefix}_b FROM ${prefix}_a_runtime" >/dev/null
expect_failure foreign-runtime "different physical site-data database" env ACHRIX_TOPOLOGY_FILE="$work/foreign-runtime.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
expect_failure bad-runtime "password authentication failed" env ACHRIX_TOPOLOGY_FILE="$work/bad-runtime.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.migrations') IS NULL AND to_regclass('public.achrix_ownership') IS NULL")" = t
test "$(admin -At -d "${prefix}_b" -c "SELECT to_regclass('public.migrations') IS NULL AND to_regclass('public.achrix_ownership') IS NULL")" = t
! grep -Fq 'synthetic-invalid-runtime-secret' "$work/bad-runtime.log"
echo "PASS: mandatory runtime authentication and exact target admission precede site migration effects"
# Unowned retained data is never adopted as a blank site.
admin -d "${prefix}_a" -c "CREATE TABLE foreign_state (value text); INSERT INTO foreign_state VALUES ('retained')" >/dev/null
expect_failure unowned-retained-table "unowned nonempty database" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
test "$(admin -At -d "${prefix}_a" -c 'SELECT value FROM foreign_state')" = retained
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.achrix_ownership') IS NULL")" = t
admin -d "${prefix}_a" -c 'DROP TABLE foreign_state' >/dev/null
admin -d "${prefix}_a" -c "CREATE TYPE retained_status AS ENUM ('retained')" >/dev/null
expect_failure unowned-retained-type "unowned nonempty database" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
test "$(admin -At -d "${prefix}_a" -c "SELECT 'retained'::retained_status")" = retained
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
admin -d "${prefix}_a" -c 'DROP TYPE retained_status' >/dev/null
loid="$(admin -At -d "${prefix}_a" -c "SELECT lo_from_bytea(0,convert_to('retained','UTF8'))")"
expect_failure unowned-retained-large-object "unowned nonempty database" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
test "$(admin -At -d "${prefix}_a" -c "SELECT convert_from(lo_get($loid),'UTF8')")" = retained
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
admin -d "${prefix}_a" -c "SELECT lo_unlink($loid)" >/dev/null
# Reproduce the empty history left when the native migrator creates its
# metadata table before starting the first transactional migration.
admin -d "${prefix}_a" -c "SET ROLE ${prefix}_a; CREATE TABLE migrations (id serial PRIMARY KEY, migration varchar(255) NOT NULL, batch integer NOT NULL)" >/dev/null
test "$(admin -At -d "${prefix}_a" -c 'SELECT count(*) FROM migrations')" = 0
# A physical pool can be prepared before the first site even has a binding.
expect_failure logical-migration-target "Expected control or site-pool:<UUID>" env ACHRIX_MIGRATION_TARGET="site:$a" "$app" migrate --force
ACHRIX_TOPOLOGY_FILE="$work/unbound.json" migrate "site-pool:$pool_a"
migrate "site-pool:$pool_b"
# Verify physical migration and its exact retry have no logical effects.
for prepared in a b; do
    test "$(admin -At -d "${prefix}_$prepared" -c "SELECT (SELECT count(*) FROM site_enrollments)=0 AND (SELECT count(*) FROM account_identity)=0 AND (SELECT count(*) FROM publication_state)=0 AND (SELECT count(*) FROM public_settings_state)=0 AND (SELECT count(*) FROM theme_state)=0")" = t
done
python3 tests/support/site_relations.py
# An independently retained prepared enrollment must not be overwritten
# by the wrong logical site, even before Control registration.
admin -d "${prefix}_b" -c "INSERT INTO site_enrollments VALUES ('$a',1)" >/dev/null
expect_failure wrong-enrollment-before-registration "Physical site enrollment does not match" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_b" "$app" migrate --force
admin -d "${prefix}_b" -c "DELETE FROM site_enrollments WHERE site_id='$a'" >/dev/null
expect_failure site-migration-cannot-select-control "database connection \`control\` isn't defined" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --database control --force
for scope in control a b; do
    expected="$site_history"; target="site-pool:$pool_a"
    if [[ "$scope" = control ]]; then expected="$control_history"; target=control; elif [[ "$scope" = b ]]; then target="site-pool:$pool_b"; fi
    migrate "$target"
    test "$(admin -At -d "${prefix}_$scope" -c "SELECT string_agg(migration,',' ORDER BY id) FROM migrations")" = "$expected"
    test "$(admin -At -d "${prefix}_$scope" -c 'SELECT DISTINCT batch FROM migrations')" = 1
done
test "$(admin -At -d "${prefix}_a" -c 'SELECT identity FROM achrix_ownership')" = "$pool_a"
test "$(admin -At -d "${prefix}_b" -c 'SELECT identity FROM achrix_ownership')" = "$pool_b"
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.sites') IS NULL")" = t
for prepared in a b; do
    test "$(admin -At -d "${prefix}_$prepared" -c "SELECT (SELECT count(*) FROM site_enrollments)=0 AND (SELECT count(*) FROM account_identity)=0 AND (SELECT count(*) FROM publication_state)=0 AND (SELECT count(*) FROM public_settings_state)=0 AND (SELECT count(*) FROM theme_state)=0")" = t
done
echo 'PASS: physical pool atomic initialization/reentry creates no logical enrollment or singleton site state'
# Actual role separation with distinct database ownership and grants.
expect_failure independent-role-denial "permission denied for database" env PGPASSWORD="$pw" psql -X -h "$app_host" -p "$PGPORT" -U "${prefix}_a" -d "${prefix}_b" -c 'SELECT 1'
register() { local id="$1" pub="$2" manage="$3"; shift 3; "$app" achrix:register-site "$id" --public-origin "$pub" --management-origin "$manage" "$@"; }
printf 'retained' >"$work/a/retained.txt"
expect_failure unowned-retained-root "unowned nonempty private root" register "$a" https://a.example.test https://manage-a.example.test
test "$(cat "$work/a/retained.txt")" = retained
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 0
rm "$work/a/retained.txt"
register "$a" https://a.example.test https://manage-a.example.test
for rel in account_identity publication_state public_settings_state theme_state; do
    test "$(admin -At -d "${prefix}_a" -c "SELECT site_id FROM $rel")" = "$a"
done
test "$(admin -At -d "${prefix}_a" -c "SELECT site_id||':'||placement_epoch FROM site_enrollments")" = "$a:1"
echo 'PASS: explicit registration atomically enrolls the logical site and initializes its singleton state'
printf 'site-data' >"$work/a/retained.txt"
# A conflicting *current* catalog claim must fail closed, not rely on a
# historical binding migration. Retain both exact rows until the fixture
# removes only its synthetic conflict.
b_instance="$(admin -At -d "${prefix}_b" -c 'SELECT instance_id FROM achrix_ownership')"
admin -d "${prefix}_control" -c "INSERT INTO site_data_pools VALUES ('$pool_b','$b_instance','dedicated')" >/dev/null
admin -d "${prefix}_control" -c "INSERT INTO sites (id,public_origin,management_origin,data_pool_id,data_epoch) VALUES ('$b','https://a.example.test','https://manage-b.example.test','$pool_b',1)" >/dev/null
expect_failure ambiguous-current-bindings "binding" "$app" achrix:ready
test "$(admin -At -d "${prefix}_control" -c "SELECT count(*) FROM sites")" = 2
admin -d "${prefix}_control" -c "DELETE FROM sites WHERE id='$b'" >/dev/null
migrate control
test "$(admin -At -d "${prefix}_control" -c "SELECT public_base_path='/' AND management_base_path='/' FROM sites WHERE id='$a'")" = t
test "$(admin -At -d "${prefix}_control" -c 'SELECT idle_minutes FROM interactive_session_defaults')" = 129600
# Exercise the actual one-site configuration before registration of B or
# creation of a Control administrator. The CLI is registered in the installed
# binary; without an interactive secret it must fail without mutation.
python3 - <<'PYTHON'
import json,os,pathlib
path=pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"])
topology=json.loads(path.read_text())
topology.pop("control_management_url",None)
topology["sites"]=[site for site in topology["sites"] if site["id"]==os.environ["SITE_A"]]
(path.parent/"single.json").write_text(json.dumps(topology))
PYTHON
expect_failure bootstrap-no-interaction "without an interactive terminal" env ACHRIX_TOPOLOGY_FILE="$work/single.json" "$app" achrix:bootstrap-admin "site:$a" --no-interaction </dev/null
test "$(admin -At -d "${prefix}_a" -c 'SELECT count(*) FROM accounts')" = 0
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM accounts')" = 0
ACHRIX_TOPOLOGY_FILE="$work/single.json" cargo test --locked --test ingress_sessions postgres_initial_site -- --ignored --nocapture
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 1
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM accounts')" = 0
# R185-01: an unregistered B must not initialize a rebound physical
# database under A's already committed dedicated pool identity.
retained_placement="$(admin -At -d "${prefix}_control" -c "SELECT to_jsonb(s)::text FROM sites s WHERE id='$a'")"
retained_site_data="$(admin -At -d "${prefix}_a" -c "SELECT md5(jsonb_build_array((SELECT to_jsonb(o) FROM achrix_ownership o),(SELECT jsonb_agg(to_jsonb(e) ORDER BY site_id) FROM site_enrollments e),(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM accounts a),(SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM credentials c))::text)")"
dedicated_conflict="Dedicated data pool $pool_a is already assigned to site $a"
expect_failure rebound-sibling-migration "database is not initialized" env ACHRIX_TOPOLOGY_FILE="$work/rebound-sibling.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
expect_failure rebound-sibling-status "$dedicated_conflict" env ACHRIX_TOPOLOGY_FILE="$work/rebound-sibling.json" "$app" achrix:status --site "$b"
expect_failure rebound-sibling-setup "$dedicated_conflict" env ACHRIX_TOPOLOGY_FILE="$work/rebound-sibling.json" "$app" achrix:setup --site "$b" --no-interaction
expect_failure rebound-sibling-registration "$dedicated_conflict" env ACHRIX_TOPOLOGY_FILE="$work/rebound-sibling.json" "$app" achrix:register-site "$b" --public-origin https://b.example.test --management-origin https://manage-b.example.test
admin -d "${prefix}_control" -c "UPDATE sites SET enabled=false WHERE id='$a'" >/dev/null
expect_failure rebound-disabled-owner "database is not initialized" env ACHRIX_TOPOLOGY_FILE="$work/rebound-sibling.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
expect_failure rebound-disabled-owner-registration "$dedicated_conflict" env ACHRIX_TOPOLOGY_FILE="$work/rebound-sibling.json" "$app" achrix:register-site "$b" --public-origin https://b.example.test --management-origin https://manage-b.example.test
admin -d "${prefix}_control" -c "UPDATE sites SET enabled=true WHERE id='$a'" >/dev/null
test "$(admin -At -d "${prefix}_unowned_target" -c "SELECT to_regclass('public.migrations') IS NULL AND to_regclass('public.achrix_ownership') IS NULL AND to_regclass('public.site_enrollments') IS NULL")" = t
test -z "$(ls -A "$work/b")"
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 1
test "$(admin -At -d "${prefix}_control" -c "SELECT to_jsonb(s)::text FROM sites s WHERE id='$a'")" = "$retained_placement"
test "$(admin -At -d "${prefix}_a" -c "SELECT md5(jsonb_build_array((SELECT to_jsonb(o) FROM achrix_ownership o),(SELECT jsonb_agg(to_jsonb(e) ORDER BY site_id) FROM site_enrollments e),(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM accounts a),(SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM credentials c))::text)")" = "$retained_site_data"
test "$(cat "$work/a/retained.txt")" = site-data
"$app" achrix:ready --site "$a"
register "$a" https://a.example.test https://manage-a.example.test
echo 'PASS: rebound sibling cannot claim retained dedicated pool; original owner data, placement and exact registration retry preserved'
expect_failure conflicting-site-binding "Conflicting site binding ownership" register "$b" https://a.example.test https://other.example.test
expect_failure conflicting-control-binding "Conflicting site binding ownership" register "$b" https://b.example.test https://control.other.test:8443 --management-base-path /control
# Preview conflicts must fail before private markers or logical enrollment.
expect_failure conflicting-preview "exclusively owned" register "$b" https://b.example.test https://manage-b.example.test --preview-origin https://a.example.test
test -z "$(ls -A "$work/b")"
test "$(admin -At -d "${prefix}_b" -c "SELECT count(*) FROM site_enrollments WHERE site_id='$b'")" = 0
# Visible ownership marker, but no committed catalog row: model an
# interruption after publication. The retry must confirm durability.
printf '%s
' "$a" >"$work/b/.achrix-site-owner"
expect_failure wrong-private-root-owner "private root belongs to another identity" register "$b" https://b.example.test https://manage-b.example.test
test "$(cat "$work/b/.achrix-site-owner")" = "$a"
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 1
printf '%s
' "$b" >"$work/b/.achrix-site-owner"
register "$b" https://a.example.test https://manage-a.example.test --public-base-path /news --management-base-path /team
register "$b" https://a.example.test https://manage-a.example.test --public-base-path /news/ --management-base-path /team/
register "$a" https://a.example.test https://manage-a.example.test
expect_failure changed-origin "already registered with different origins" "$app" achrix:register-site "$a" --public-origin https://changed.example.test --management-origin https://manage-a.example.test
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 2
test "$(cat "$work/a/.achrix-site-owner")" = "$a"
test "$(cat "$work/a/retained.txt")" = site-data
test "$(cat "$work/b/.achrix-site-owner")" = "$b"
"$app" achrix:ready
"$app" achrix:ready --site "$a"
"$app" achrix:ready --site "$b"
python3 - <<'PYTHON'
import json,os,pathlib
path=pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"])
topology=json.loads(path.read_text())
topology["control_management_url"]="https://manage-a.example.test/team"
(path.parent/"conflicting-control.json").write_text(json.dumps(topology))
PYTHON
expect_failure conflicting-retained-control-readiness "Conflicting site binding ownership" env ACHRIX_TOPOLOGY_FILE="$work/conflicting-control.json" "$app" achrix:ready
expect_failure wrong-database-readiness "Control effective data placement differs" env ACHRIX_TOPOLOGY_FILE="$work/wrong.json" "$app" achrix:ready --site "$a"
expect_failure wrong-database-migration "Control effective data placement differs" env ACHRIX_TOPOLOGY_FILE="$work/wrong.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
# Retaining a pool UUID while redirecting its connection cannot
# initialize an already registered site's missing database.
expect_failure rebound-readiness "database is not initialized" env ACHRIX_TOPOLOGY_FILE="$work/rebound.json" "$app" achrix:ready --site "$a"
expect_failure rebound-setup "database is not initialized" env ACHRIX_TOPOLOGY_FILE="$work/rebound.json" "$app" achrix:status --site "$a"
expect_failure rebound-migration "database is not initialized" env ACHRIX_TOPOLOGY_FILE="$work/rebound.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
test "$(admin -At -d "${prefix}_unowned_target" -c "SELECT to_regclass('public.migrations') IS NULL AND to_regclass('public.achrix_ownership') IS NULL")" = t
# Control's effective assignment and native enrollment must agree, not
# merely the host mapping or physical pool ID. Refusals do not repair state.
test "$(admin -At -d "${prefix}_control" -c "SELECT data_pool_id||':'||data_epoch FROM sites WHERE id='$a'")" = "$pool_a:1"
test "$(admin -At -d "${prefix}_a" -c "SELECT site_id||':'||placement_epoch FROM site_enrollments")" = "$a:1"
admin -d "${prefix}_control" -c "UPDATE sites SET data_epoch=2 WHERE id='$a'" >/dev/null
expect_failure stale-enrollment "Physical site enrollment does not match" "$app" achrix:ready --site "$a"
"$app" achrix:ready --site "$b"
test "$(admin -At -d "${prefix}_control" -c "SELECT data_epoch FROM sites WHERE id='$a'")" = 2
admin -d "${prefix}_control" -c "UPDATE sites SET data_epoch=1 WHERE id='$a'" >/dev/null
admin -d "${prefix}_a" -c "INSERT INTO site_enrollments VALUES ('$b',1)" >/dev/null
expect_failure unsafe-sibling-enrollment "Physical site enrollment does not match" "$app" achrix:ready --site "$a"
test "$(admin -At -d "${prefix}_a" -c 'SELECT count(*) FROM site_enrollments')" = 2
admin -d "${prefix}_a" -c "DELETE FROM site_enrollments WHERE site_id='$b'" >/dev/null
admin -d "${prefix}_a" -c "UPDATE achrix_ownership SET installation_id='$b'" >/dev/null
expect_failure wrong-installation-owner "database ownership does not match configured identity" "$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c "UPDATE achrix_ownership SET installation_id='$control'" >/dev/null
"$app" achrix:ready --site "$a"
# Only disposable owned tables/functions are changed by these drift cases.
# Every case must be refused without auto-repair, and exact restoration
# must return readiness before the rest of the native regression.
role="${prefix}_a_runtime"
ordinary_runtime_refusal() {
    ACHRIX_TEST_RUNTIME_REFUSAL="$1" cargo test --locked --test accounts postgres_runtime_refusal -- --ignored --nocapture
}
for label in control-owner-runtime sibling-owner-runtime; do
    expect_failure "$label-ready" "independent restricted PostgreSQL login" env ACHRIX_TOPOLOGY_FILE="$work/$label.json" "$app" achrix:ready --site "$a"
    ACHRIX_TOPOLOGY_FILE="$work/$label.json" ordinary_runtime_refusal "independent restricted PostgreSQL login"
done
admin -d "${prefix}_a" -c "GRANT UPDATE(placement_epoch) ON site_enrollments TO $role" >/dev/null
expect_failure runtime-metadata-column-grant "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
expect_failure runtime-host-plan-drift "grants or RLS policy coverage differ" "$app" achrix:host-plan
expect_failure runtime-setup-status-drift "grants or RLS policy coverage differ" "$app" achrix:status --site "$a" --summary-json
admin -d "${prefix}_a" -c "REVOKE UPDATE(placement_epoch) ON site_enrollments FROM $role" >/dev/null
admin -d "${prefix}_a" -c "GRANT SELECT ON SEQUENCE migrations_id_seq TO $role" >/dev/null
expect_failure runtime-sequence-grant "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c "REVOKE SELECT ON SEQUENCE migrations_id_seq FROM $role" >/dev/null
# Compare every effective sequence privilege with its actual domain ownership.
admin -d "${prefix}_a" -c "GRANT USAGE ON SEQUENCE migrations_id_seq TO $role" >/dev/null
expect_failure runtime-migration-sequence-usage "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
ordinary_runtime_refusal "grants or RLS policy coverage differ"
admin -d "${prefix}_a" -c "REVOKE USAGE ON SEQUENCE migrations_id_seq FROM $role" >/dev/null
# The site account allocator is portable RLS-owned state, not a physical
# sequence. Retained function/default drift must fail before any operation.
test "$(admin -At -d "${prefix}_a" -c "SELECT pg_get_serial_sequence('public.accounts','id') IS NULL")" = t
admin -d "${prefix}_a" -c "ALTER FUNCTION public.achrix_next_account_id() SECURITY DEFINER" >/dev/null
expect_failure runtime-allocator-function-drift "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
ordinary_runtime_refusal "grants or RLS policy coverage differ"
admin -d "${prefix}_a" -c "ALTER FUNCTION public.achrix_next_account_id() SECURITY INVOKER" >/dev/null
admin -d "${prefix}_a" -c "ALTER TABLE accounts ALTER COLUMN id SET DEFAULT 1" >/dev/null
expect_failure runtime-allocator-default-drift "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c "ALTER TABLE accounts ALTER COLUMN id SET DEFAULT public.achrix_next_account_id()" >/dev/null
if (( $(admin -At -d postgres -c "SHOW server_version_num") >= 170000 )); then
    admin -d "${prefix}_a" -c "GRANT MAINTAIN ON accounts TO $role" >/dev/null
    expect_failure runtime-relation-maintain "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
    ordinary_runtime_refusal "grants or RLS policy coverage differ"
    admin -d "${prefix}_a" -c "REVOKE MAINTAIN ON accounts FROM $role" >/dev/null
    admin -d postgres -c "GRANT pg_maintain TO $role" >/dev/null
    expect_failure runtime-cluster-maintain "independent restricted PostgreSQL login" "$app" achrix:ready --site "$a"
    admin -d postgres -c "REVOKE pg_maintain FROM $role" >/dev/null
fi
# A valid policy must be present and unique, even if a second policy is restrictive.
admin -d "${prefix}_a" -c 'CREATE POLICY fixture_extra ON accounts AS RESTRICTIVE USING (false)' >/dev/null
expect_failure runtime-extra-policy "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
ordinary_runtime_refusal "grants or RLS policy coverage differ"
admin -d "${prefix}_a" -c 'DROP POLICY fixture_extra ON accounts; DROP POLICY site_authority ON accounts' >/dev/null
expect_failure runtime-missing-policy "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c 'CREATE POLICY site_authority ON accounts USING (site_id=public.achrix_current_site()) WITH CHECK (site_id=public.achrix_current_site())' >/dev/null
# An additional definer routine is forbidden only when the runtime can execute it.
admin -d "${prefix}_a" -c "CREATE FUNCTION public.fixture_constant() RETURNS int LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS 'SELECT 1'; REVOKE EXECUTE ON FUNCTION public.fixture_constant() FROM PUBLIC" >/dev/null
"$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c "GRANT EXECUTE ON FUNCTION public.fixture_constant() TO $role" >/dev/null
expect_failure runtime-extra-definer "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
ordinary_runtime_refusal "grants or RLS policy coverage differ"
admin -d "${prefix}_a" -c 'DROP FUNCTION public.fixture_constant()' >/dev/null
"$app" achrix:ready --site "$a"
# Inherited effective privileges are subject to exactly the same checks.
grant_role="${prefix}_drift_grants"
admin -d postgres -c "CREATE ROLE $grant_role; GRANT $grant_role TO $role" >/dev/null
roles+=("$grant_role")
admin -d "${prefix}_a" -c "GRANT USAGE ON SEQUENCE migrations_id_seq TO $grant_role" >/dev/null
expect_failure runtime-inherited-migration-sequence "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c "REVOKE USAGE ON SEQUENCE migrations_id_seq FROM $grant_role" >/dev/null
admin -d postgres -c "REVOKE $grant_role FROM $role" >/dev/null
admin -d postgres -c "GRANT ${prefix}_control TO $role" >/dev/null
expect_failure runtime-registered-owner-membership "independent restricted PostgreSQL login" "$app" achrix:ready --site "$a"
expect_failure runtime-host-owner-membership "independent restricted PostgreSQL login" "$app" achrix:host-plan
ordinary_runtime_refusal "independent restricted PostgreSQL login"
admin -d postgres -c "REVOKE ${prefix}_control FROM $role" >/dev/null
admin -d "${prefix}_a" -c "GRANT EXECUTE ON FUNCTION public.achrix_lock_site(uuid,uuid,uuid,uuid,text,bigint,boolean) TO PUBLIC" >/dev/null
expect_failure runtime-public-lock-grant "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c "REVOKE EXECUTE ON FUNCTION public.achrix_lock_site(uuid,uuid,uuid,uuid,text,bigint,boolean) FROM PUBLIC" >/dev/null
admin -d "${prefix}_a" -c "ALTER FUNCTION public.achrix_current_site() SECURITY DEFINER" >/dev/null
expect_failure runtime-context-function-drift "grants or RLS policy coverage differ" "$app" achrix:ready --site "$a"
admin -d "${prefix}_a" -c "ALTER FUNCTION public.achrix_current_site() SECURITY INVOKER" >/dev/null
"$app" achrix:ready --site "$a"
plan="$("$app" achrix:host-plan)"
python3 -c 'import json,sys; p=json.loads(sys.argv[1]); assert {t["scope"] for t in p["targets"]}=={"control","site-pool:"+sys.argv[2],"site-pool:"+sys.argv[3]}; assert len(p["targets"])==3 and len(p["registered_sites"])==2 and all(not t["pending"] for t in p["targets"])' "$plan" "$pool_a" "$pool_b"
echo 'PASS: native host plan names each physical migration target once and retains independent logical site inventory'
expect_failure runtime-host-plan-auth "password authentication failed" env ACHRIX_TOPOLOGY_FILE="$work/bad-runtime.json" "$app" achrix:host-plan
expect_failure runtime-setup-status-auth "password authentication failed" env ACHRIX_TOPOLOGY_FILE="$work/bad-runtime.json" "$app" achrix:status --site "$a" --summary-json
! grep -Fq 'synthetic-invalid-runtime-secret' "$work/runtime-host-plan-auth.log" "$work/runtime-setup-status-auth.log"
ACHRIX_TOPOLOGY_FILE="$work/offline.json" "$app" achrix:site "$b"
expect_failure selected-site-unavailable "does not exist" env ACHRIX_TOPOLOGY_FILE="$work/offline.json" "$app" achrix:ready --site "$b"
test "$(admin -At -d "${prefix}_a" -c 'SELECT identity FROM achrix_ownership')" = "$pool_a"
test "$(admin -At -d "${prefix}_b" -c 'SELECT identity FROM achrix_ownership')" = "$pool_b"
# Readiness must recognize native history drift without repairing or writing.
admin -d "${prefix}_a" -c 'ALTER TABLE migrations RENAME TO migrations_saved' >/dev/null
expect_failure missing-native-history "incompatible migration history" "$app" achrix:ready --site "$a"
test "$(admin -At -d "${prefix}_a" -c "SELECT to_regclass('public.migrations') IS NULL")" = t
test "$(admin -At -d "${prefix}_a" -c "SELECT string_agg(migration,',' ORDER BY id) FROM migrations_saved")" = "$site_history"
expect_failure owned-missing-history-migration "incompatible migration history" env ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" "$app" migrate --force
admin -d "${prefix}_a" -c 'ALTER TABLE migrations_saved RENAME TO migrations' >/dev/null
admin -d "${prefix}_b" -c "UPDATE migrations SET migration='0001_site_daily_schema' WHERE migration='0001_site_local_date_schema'" >/dev/null
expect_failure incompatible-native-history "incompatible migration history" "$app" achrix:ready --site "$b"
test "$(admin -At -d "${prefix}_b" -c "SELECT count(*) FROM migrations WHERE migration='0001_site_daily_schema'")" = 1
admin -d "${prefix}_b" -c "UPDATE migrations SET migration='0001_site_local_date_schema' WHERE migration='0001_site_daily_schema'" >/dev/null
"$app" achrix:ready
test "$(admin -At -d "${prefix}_control" -c 'SELECT count(*) FROM sites')" = 2
test "$(admin -At -d "${prefix}_a" -c 'SELECT identity FROM achrix_ownership')" = "$pool_a"
test "$(cat "$work/a/retained.txt")" = site-data
# Exercise product account operations and native guard against these actual
# databases. Representative fixture-only routes are absent from the installed binary.
cargo test --locked --lib postgres_read_fence -- --ignored --nocapture
BCRYPT_ROUNDS=4 cargo test --locked --test accounts postgres_accounts -- --ignored --nocapture
cargo test --locked --test ingress_sessions postgres_ingress_sessions -- --ignored --nocapture
test "$(admin -At -d "${prefix}_control" -c "SELECT count(*) FROM credentials WHERE login='owner-shared'")" = 1
test "$(admin -At -d "${prefix}_a" -c "SELECT count(*) FROM credentials WHERE login='owner-shared'")" = 1
test "$(admin -At -d "${prefix}_b" -c "SELECT count(*) FROM credentials WHERE login='owner-shared'")" = 0
# Qualify the actual management handlers, not just representative operations.
cargo test --locked --test web_management postgres_editorial_publication -- --ignored --nocapture
"$app" achrix:reclaim-media --site "$a"
cargo test --locked --test web_management postgres_archive_dependencies -- --ignored --nocapture
if [[ "${ACHRIX_TEST_PUBLICATION_GROWTH:-}" = 1 ]]; then
    cargo test --locked --test web_management postgres_publication_growth -- --ignored --nocapture
fi
cargo test --locked --test web_management postgres_web_management -- --ignored --nocapture
cargo test --locked --test web_management postgres_themes -- --ignored --nocapture
cargo test --locked --test accounts postgres_oauth -- --ignored --nocapture
# Model loss of the derived discovery locator;
# no authoritative membership or credential is removed.
admin -d "${prefix}_control" -c 'DELETE FROM shared_site_candidates' >/dev/null
register "$a" https://a.example.test https://manage-a.example.test
register "$b" https://a.example.test https://manage-a.example.test --public-base-path /news --management-base-path /team
test "$(admin -At -d "${prefix}_control" -c "SELECT count(*) FROM shared_site_candidates h JOIN credentials c ON c.id=h.credential_id WHERE c.login='web-fixture-shared'")" = 2
echo 'PASS: exact registration retry reconstructs retained shared membership discovery'
if [[ "${ACHRIX_TEST_CAPTURE:-}" = 1 ]]; then
    bash scripts/check-site-capture.sh "$app"
    # The transfer fixture leaves a real prepared generation beside the
    # active one on this disposable source. A missing root must fail closed.
    prepared="SELECT generation FROM publication_operations WHERE state='prepared'"
    roots="SELECT root_id FROM publication_generations WHERE id IN (($prepared), (SELECT active_generation FROM publication_state)) ORDER BY id"
    before="$(admin -At -d "${prefix}_a" -c "$roots")"
    prepared_root="$(admin -At -d "${prefix}_a" -c "SELECT root_id FROM publication_generations WHERE id=($prepared)")"
    test -n "$prepared_root"
    admin -d "${prefix}_a" -c "UPDATE publication_generations SET root_id=NULL WHERE id=($prepared)" >/dev/null
    expect_failure missing-prepared-root "Prepared generation has no retained root" "$app" achrix:reclaim-publication --site "$a"
    admin -d "${prefix}_a" -c "UPDATE publication_generations SET root_id='$prepared_root' WHERE id=($prepared)" >/dev/null
    "$app" achrix:reclaim-publication --site "$a"
    test "$(admin -At -d "${prefix}_a" -c "$roots")" = "$before"
    echo 'PASS: publication reclamation preserves active and prepared roots'
fi
"$app" achrix:status --site "$a" >"$work/retained-status.log" 2>&1
grep -Fq 'Site registration: enabled' "$work/retained-status.log"
grep -Fq 'Enabled administrator and credential observed' "$work/retained-status.log"
grep -Fq 'Live service, ingress and administrator login are not verified' "$work/retained-status.log"
# Native serving refuses conflicting configuration before startup. These
# paths are disposable fixtures; no real protected installation is used.
mkdir -p "$work/unsafe/public"
cp "$work/topology.json" "$work/unsafe/public/topology.json"
expect_failure topology-public-layout "overlaps a native public serving path" timeout 8 env APP_BASE_PATH="$work/unsafe" ACHRIX_TOPOLOGY_FILE="$work/unsafe/public/topology.json" "$app" serve
rm "$work/unsafe/public/topology.json"
ln -s "$work/a" "$work/unsafe/public/private-alias"
expect_failure private-public-alias "overlaps a native public serving path" timeout 8 env APP_BASE_PATH="$work/unsafe" "$app" serve
rm "$work/unsafe/public/private-alias"
mkdir -p "$work/unsafe/storage/app"
ln -s "$work/a" "$work/unsafe/storage/app/public"
expect_failure mounted-public-alias "overlaps a native public serving path" timeout 8 env APP_BASE_PATH="$work/unsafe" "$app" serve
rm "$work/unsafe/storage/app/public"
mkdir -p "$work/public"
printf '%s
' 'public fixture' >"$work/public/asset.txt"
# Short-lived native handlers can leave admitted sources in the durable
# queue. Finish that independent work before testing idle startup or taking
# exact before/after snapshots across placement changes.
drain_media() (
    local port root pending
    port="$(python3 -c 'import socket; s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
    SERVER_HOST=127.0.0.1 SERVER_PORT="$port" "$app" serve >"$work/queue.log" 2>&1 & server=$!
    trap 'kill "$server" 2>/dev/null || true; wait "$server" || true' EXIT
    for _ in $(seq 1 120); do
        if ! kill -0 "$server" 2>/dev/null; then break; fi
        pending=0
        for root in "$@"; do
            if [[ -e "$root/media/.optimization-pending" ]]; then pending=1; fi
        done
        if [[ "$pending" = 0 ]] && curl --noproxy '*' -fsS "http://127.0.0.1:$port/up" >/dev/null 2>&1; then return 0; fi
        sleep 1
    done
    cat "$work/queue.log" >&2
    return 1
)
drain_media "$work/a" "$work/b"
for scope in a b; do
    test "$(admin -At -d "${prefix}_$scope" -c 'SELECT count(*) FROM media_sources WHERE optimization_request IS NOT NULL OR optimization_failed')" = 0
done
echo 'PASS: serving completed durable Media requests and cleared private wake-up hints'
# Repeated startup with an actual native HTTP server; health is boot readiness,
# not a claim that management auth or the external TLS profile is implemented.
for attempt in 1 2; do
    port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
    ACHRIX_TOPOLOGY_FILE="$work/offline.json" SERVER_HOST=127.0.0.1 SERVER_PORT="$port" "$app" >"$work/server.log" 2>&1 & server=$!
    ok=0
    for i in $(seq 1 30); do
        if curl --noproxy '*' -fsS "http://127.0.0.1:$port/up" >/dev/null 2>&1; then ok=1; break; fi
        if ! kill -0 "$server" 2>/dev/null; then cat "$work/server.log" >&2; exit 1; fi
        sleep 1
    done
    test "$ok" = 1
    test "$(curl --noproxy '*' -fsS "http://127.0.0.1:$port/asset.txt")" = 'public fixture'
    test "$(curl --noproxy '*' -sS -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/retained.txt")" = 404
    test "$(admin -At -d postgres -c "SELECT count(*) FROM pg_stat_activity WHERE datname IN ('${prefix}_a','${prefix}_b') AND backend_type='client backend'")" = 0
    kill "$server"; wait "$server" || true; server=
done
echo 'PASS: PostgreSQL ownership, native migration targeting/reentry, retained-data refusal, independent grants, catalog retry, root identity, offline-site catalog, restart and HTTP health'

# Optional actual user-service lifecycle; not simulated with an alternate
# process manager on CI runners without a verified user manager.
if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" && "${ACHRIX_TEST_HTTPS:-}" != host-browser ]]; then
    python3 scripts/check-host-lifecycle.py
fi

# Optional real TLS/browser qualification uses the same disposable accounts
# and the actual built executable; normal CI needs no proxy/browser.
if [[ -n "${ACHRIX_TEST_HTTPS:-}" ]]; then
    bash scripts/check-management-https.sh "$app"
fi

# Password-only credential rotation after the disposable service is stopped.
# The owning PostgreSQL operator changes the existing role, not a second
# app/installer role engine. Protect the replacement topology and its secret.
rotation_snapshot() {
    admin -At -d "${prefix}_a" -c "SELECT md5(jsonb_build_array((SELECT to_jsonb(o) FROM achrix_ownership o),(SELECT jsonb_agg(to_jsonb(e) ORDER BY site_id) FROM site_enrollments e),(SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM accounts a),(SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM credentials c),(SELECT jsonb_agg(to_jsonb(m) ORDER BY migration) FROM migrations m),(SELECT oid FROM pg_roles WHERE rolname='${prefix}_a_runtime'))::text)"
}
before_rotation="$(rotation_snapshot)"
reviewed_revision="$(sha256sum "$ACHRIX_TOPOLOGY_FILE" | cut -d' ' -f1)"
new_runtime_pw="$(python3 -c 'import secrets; print(secrets.token_hex(24))')"
printf '%s\n' "$new_runtime_pw" | python3 -c '
import json,os,pathlib,sys
from urllib.parse import urlsplit,urlunsplit
data=json.loads(pathlib.Path(os.environ["ACHRIX_TOPOLOGY_FILE"]).read_text())
site=next(s for s in data["sites"] if s["id"]==os.environ["SITE_A"])
pool=next(p for p in data["site_data_pools"] if p["id"]==site["data_pool_id"])
url=urlsplit(pool["runtime_database_url"])
pw=sys.stdin.readline().strip()
pool["runtime_database_url"]=urlunsplit(url._replace(netloc=url.username+":"+pw+"@"+url.netloc.rsplit("@",1)[1]))
pathlib.Path(sys.argv[1]).write_text(json.dumps(data))
' "$work/rotated-runtime.json"
printf '%s\n%s\n' "$new_runtime_pw" "$new_runtime_pw" | admin -d postgres -c "\\password ${prefix}_a_runtime" >/dev/null 2>&1
unset new_runtime_pw
expect_failure rotation-old-runtime "password authentication failed" "$app" achrix:ready --site "$a"
expect_failure rotation-stale-review "Protected topology changed" env ACHRIX_TOPOLOGY_FILE="$work/rotated-runtime.json" ACHRIX_MIGRATION_TARGET="site-pool:$pool_a" ACHRIX_EXPECT_TOPOLOGY_REVISION="$reviewed_revision" "$app" migrate --force
export ACHRIX_TOPOLOGY_FILE="$work/rotated-runtime.json"
"$app" achrix:ready --site "$a"
"$app" achrix:host-plan >/dev/null
ACHRIX_EXPECT_TOPOLOGY_REVISION="$(sha256sum "$ACHRIX_TOPOLOGY_FILE" | cut -d' ' -f1)" migrate "site-pool:$pool_a"
cargo test --locked --test accounts postgres_rotated_runtime -- --ignored --nocapture
test "$(rotation_snapshot)" = "$before_rotation"
echo 'PASS: same-role runtime password rotation, stale review refusal, exact migration reentry and retained identity/data'

# Qualify actual native mixed DB placement through the same product paths.
(
export ACHRIX_TOPOLOGY_FILE="$work/mixed/topology.json"
read -r shared dedicated < <(python3 -c 'import json,sys; print(*(p["id"] for p in json.load(open(sys.argv[1]))["site_data_pools"][:2]))' "$ACHRIX_TOPOLOGY_FILE")
c=10000000-0000-4000-8000-000000000004
migrate control
migrate "site-pool:$shared"
migrate "site-pool:$dedicated"
# Independently prepared database with the same configured pool UUID.
ACHRIX_TOPOLOGY_FILE="$work/mixed/rebound.json" migrate "site-pool:$shared"
touch "$work/mixed/a/unowned.txt"
expect_failure shared-retained-pool "unowned nonempty private root" "$app" achrix:register-site "$a" --public-origin https://a.example.test --management-origin https://manage-a.example.test
test "$(admin -At -d "${prefix}_mixed_control" -c 'SELECT count(*) FROM sites')" = 0
test "$(admin -At -d "${prefix}_mixed_control" -c "SELECT instance_id FROM site_data_pools WHERE id='$shared'")" = "$(admin -At -d "${prefix}_mixed_shared" -c 'SELECT instance_id FROM achrix_ownership')"
expect_failure shared-retained-rebound "Physical pool ownership instance differs" env ACHRIX_TOPOLOGY_FILE="$work/mixed/rebound.json" "$app" achrix:register-site "$b" --public-origin https://a.example.test --public-base-path /news --management-origin https://manage-a.example.test --management-base-path /team
rm "$work/mixed/a/unowned.txt"
register "$a" https://a.example.test https://manage-a.example.test
ACHRIX_TOPOLOGY_FILE="$work/mixed/single.json" cargo test --locked --test ingress_sessions postgres_initial_site -- --ignored --nocapture
expect_failure shared-instance-rebound "Physical pool ownership instance differs" env ACHRIX_TOPOLOGY_FILE="$work/mixed/rebound.json" "$app" achrix:register-site "$b" --public-origin https://a.example.test --public-base-path /news --management-origin https://manage-a.example.test --management-base-path /team
test "$(admin -At -d "${prefix}_mixed_rebound" -c 'SELECT count(*) FROM site_enrollments')" = 0
test ! -e "$work/mixed/b/.achrix-site-owner"
expect_failure shared-policy-drift "placement policy differs" env ACHRIX_TOPOLOGY_FILE="$work/mixed/changed-policy.json" "$app" achrix:ready --site "$a"
register "$b" https://a.example.test https://manage-a.example.test --public-base-path /news --management-base-path /team
register "$c" https://c.example.test https://manage-c.example.test --management-base-path /ops
register "$b" https://a.example.test https://manage-a.example.test --public-base-path /news --management-base-path /team
migrate "site-pool:$shared"
migrate "site-pool:$dedicated"
for site in "$a" "$b" "$c"; do "$app" achrix:ready --site "$site"; done
test "$(admin -At -d "${prefix}_mixed_shared" -c 'SELECT count(*) FROM site_enrollments')" = 2
test "$(admin -At -d "${prefix}_mixed_dedicated" -c 'SELECT count(*) FROM site_enrollments')" = 1
test "$(admin -At -d "${prefix}_mixed_control" -c 'SELECT count(*) FROM site_data_pools')" = 2
plan="$("$app" achrix:host-plan)"
python3 -c 'import json,sys; p=json.loads(sys.argv[1]); assert {t["scope"] for t in p["targets"]}=={"control","site-pool:"+sys.argv[2],"site-pool:"+sys.argv[3]}; assert len(p["targets"])==3 and len(p["registered_sites"])==3 and all(not t["pending"] for t in p["targets"])' "$plan" "$shared" "$dedicated"
ACHRIX_TEST_MIXED=1 cargo test --locked --lib postgres_read_fence -- --ignored --nocapture
BCRYPT_ROUNDS=4 cargo test --locked --test accounts postgres_accounts -- --ignored --nocapture
cargo test --locked --test ingress_sessions postgres_ingress_sessions -- --ignored --nocapture
# The actual handlers use the same test operations and scoped observers
# in both layouts. Do not copy dedicated-only database assumptions.
export ACHRIX_TEST_MIXED=1 FIXTURE_DIR="$work/mixed"
export FIXTURE_MEDIA_A="$work/mixed/media-pool/sites/$a"
export CONTROL_ID="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["installation_id"])' "$ACHRIX_TOPOLOGY_FILE")"
dedicated_before="$(admin -At -d "${prefix}_mixed_dedicated" -c "SELECT jsonb_build_array((SELECT to_jsonb(e) FROM site_enrollments e),(SELECT to_jsonb(a) FROM account_identity a),(SELECT to_jsonb(p) FROM publication_state p),(SELECT count(*) FROM accounts),(SELECT count(*) FROM editorial_content),(SELECT count(*) FROM media_sources),(SELECT count(*) FROM themes))")"
cargo test --locked --test web_management postgres_editorial_publication -- --ignored --nocapture
"$app" achrix:reclaim-media --site "$a"
cargo test --locked --test web_management postgres_archive_dependencies -- --ignored --nocapture
cargo test --locked --test web_management postgres_web_management -- --ignored --nocapture
cargo test --locked --test web_management postgres_themes -- --ignored --nocapture
cargo test --locked --test accounts postgres_oauth -- --ignored --nocapture
cargo test --locked --test web_management postgres_taxonomy_shared -- --ignored --nocapture
test "$(admin -At -d "${prefix}_mixed_dedicated" -c "SELECT jsonb_build_array((SELECT to_jsonb(e) FROM site_enrollments e),(SELECT to_jsonb(a) FROM account_identity a),(SELECT to_jsonb(p) FROM publication_state p),(SELECT count(*) FROM accounts),(SELECT count(*) FROM editorial_content),(SELECT count(*) FROM media_sources),(SELECT count(*) FROM themes))")" = "$dedicated_before"
test "$(admin -At -d "${prefix}_mixed_shared" -c "SELECT count(DISTINCT site_id) FROM editorial_content")" = 2
"$app" achrix:ready --site "$c"
echo 'PASS: actual mixed shared/dedicated Accounts, Ingress, Editorial, Media, Themes and Publication, scoped maintenance and retained dedicated sibling'
drain_media "$FIXTURE_MEDIA_A" "$work/mixed/b" "$work/mixed/media-pool/sites/$c"
# Pause the actual selected site's native pg_dump only after its local and
# physical fences are acquired. Siblings must progress through product Data
# while the archive is active, not merely before or after a global stop.
python3 tests/support/scoped_capture.py "$app" "$prefix"
read -r move_dedicated move_shared < <(python3 -c 'import json,sys; print(*(p["id"] for p in json.load(open(sys.argv[1]))["site_data_pools"][2:]))' "$ACHRIX_TOPOLOGY_FILE")
migrate "site-pool:$move_dedicated"
migrate "site-pool:$move_shared"
python3 tests/support/placement_move.py "$app" "$prefix"
env ACHRIX_TOPOLOGY_FILE="$work/mixed/media-proposal.json" "$app" achrix:ready --site "$a"
expect_failure media-root-rebound "Missing Media pool ownership marker" env ACHRIX_TOPOLOGY_FILE="$work/mixed/media-rebound.json" "$app" achrix:ready --site "$a"
test -z "$(ls -A "$work/mixed/media-impostor")"
export ACHRIX_TOPOLOGY_FILE="$work/mixed/four.json"
d=10000000-0000-4000-8000-000000000005
fourth="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["sites"][-1]["data_pool_id"])' "$ACHRIX_TOPOLOGY_FILE")"
migrate "site-pool:$fourth"
register "$d" https://d.example.test https://manage-d.example.test
e=10000000-0000-4000-8000-000000000006
expect_failure media-dedicated-conflict "Dedicated Media pool is retained by another site" env ACHRIX_TOPOLOGY_FILE="$work/mixed/media-conflict.json" "$app" achrix:register-site "$e" --public-origin https://e.example.test --management-origin https://manage-e.example.test
test ! -e "$work/mixed/media-dedicated/sites/$e"
test "$(admin -At -d "${prefix}_mixed_control" -c "SELECT count(*) FROM sites WHERE id='$e'")" = 0
cargo test --locked --test web_management postgres_media_placement -- --ignored --nocapture
"$app" achrix:reclaim-media --site "$a"
"$app" achrix:ready --site "$c"
"$app" achrix:ready --site "$d"
combined="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["site_data_pools"][-1]["id"])' "$ACHRIX_TOPOLOGY_FILE")"
migrate "site-pool:$combined"
drain_media "$FIXTURE_MEDIA_A" "$work/mixed/b" "$work/mixed/media-pool/sites/$c" "$work/mixed/media-dedicated/sites/$d"
python3 tests/support/media_placement_move.py "$app" "$prefix"
cargo test --locked --test web_management postgres_media_after_move -- --ignored --nocapture
cargo test --locked --test web_management postgres_compatible_media_reuse -- --ignored --nocapture
drain_media "$work/mixed/media-move-shared/sites/"{"$a","$b","$c"} "$work/mixed/d"
expect_failure media-domain-drift "Media pool physical ownership or policy differs" env ACHRIX_TOPOLOGY_FILE="$work/mixed/media-domain-drift.json" "$app" achrix:ready --site "$a"
shared_media="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["media_pools"][-1]["id"])' "$ACHRIX_TOPOLOGY_FILE")"
"$app" achrix:reclaim-media-pool --pool "$shared_media"
if [[ "${ACHRIX_TEST_CAPTURE:-}" = 1 ]]; then
    python3 tests/support/media_placement_move.py "$app" "$prefix" compatible-capture
fi
if [[ -n "${ACHRIX_TEST_HOST_ARTIFACT:-}" && "${ACHRIX_TEST_HTTPS:-}" != host-browser ]]; then
    python3 tests/support/media_placement_move.py "$app" "$prefix" managed
fi

)

if [[ "${ACHRIX_TEST_EVOLUTION:-}" = 1 ]]; then
    # Last on the original disposable databases. The original build must not
    # serve a database after the fixture extension has committed.
    ( source tests/support/schema-evolution.sh )
fi
