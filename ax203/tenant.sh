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
export CONTROL_ID="$control" SITE_A="$a" SITE_B="$b" FIXTURE_PREFIX="$prefix" FIXTURE_PW="$pw" FIXTURE_RUNTIME_PW="$runtime_pw" FIXTURE_HOST="$app_host" FIXTURE_DIR="$work"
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
