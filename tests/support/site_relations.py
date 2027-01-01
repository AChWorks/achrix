# SPDX-License-Identifier: MPL-2.0
"""Qualify the actual native site-domain migrations, not a shadow schema.

The isolated superuser transaction introduces a sibling only to exercise
the actual relational and RLS policies on this disposable dedicated pool;
the separate mixed-placement suite exercises the real shared-pool lifecycle.
"""
import os
import re
import subprocess

assert os.environ.get("ACHRIX_TEST_POSTGRES") == "1"
prefix = os.environ["FIXTURE_PREFIX"]
assert re.fullmatch(r"achrixt_[0-9a-f]{12}", prefix)
a = os.environ["SITE_A"]
b = os.environ["SITE_B"]
psql = ["psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-d", prefix + "_a"]


def sql(statement):
    return subprocess.check_output(psql + ["-c", statement], text=True, timeout=30).strip()


# Inspect every actual domain table, including all unique, ordinary and
# partial indexes and all native foreign keys. No name-based exemption
# beyond physical ownership/enrollment and the native migration ledger.
domain = """SELECT c.oid,c.relname FROM pg_class c
    JOIN pg_namespace n ON n.oid=c.relnamespace
    WHERE n.nspname='public' AND c.relkind='r'
    AND c.relname NOT IN ('achrix_ownership','site_enrollments','migrations')"""
tables = sql(domain.replace("c.oid,c.relname", "c.relname") + " ORDER BY c.relname").splitlines()
assert tables
runtime = prefix + "_a_runtime"
owner = prefix + "_a"
policy_violations = sql(f"""WITH domain AS ({domain})
    SELECT d.relname FROM domain d JOIN pg_class c ON c.oid=d.oid
    WHERE NOT c.relrowsecurity OR NOT c.relforcerowsecurity
       OR (SELECT count(*) FROM pg_policy p WHERE p.polrelid=d.oid)<>1
       OR NOT EXISTS(SELECT 1 FROM pg_policy p WHERE p.polrelid=d.oid
           AND p.polname='site_authority' AND p.polcmd='*'
           AND p.polqual IS NOT NULL AND p.polwithcheck IS NOT NULL)
    ORDER BY 1""")
assert not policy_violations, policy_violations
violations = sql(f"""WITH domain AS ({domain})
    SELECT d.relname||': missing owned tenant key' FROM domain d
    WHERE NOT EXISTS(SELECT 1 FROM pg_attribute a WHERE a.attrelid=d.oid
        AND a.attname='site_id' AND a.atttypid='uuid'::regtype AND a.attnotnull)
    OR NOT EXISTS(SELECT 1 FROM pg_constraint f
        JOIN pg_attribute a ON a.attrelid=d.oid AND a.attnum=f.conkey[1]
        WHERE f.conrelid=d.oid AND f.contype='f'
        AND f.confrelid='public.site_enrollments'::regclass
        AND cardinality(f.conkey)=1 AND a.attname='site_id')
    OR NOT EXISTS(SELECT 1 FROM pg_constraint p
        JOIN pg_attribute a ON a.attrelid=d.oid AND a.attnum=p.conkey[1]
        WHERE p.conrelid=d.oid AND p.contype='p' AND a.attname='site_id')
    UNION ALL
    SELECT d.relname||': unscoped index '||i.indexrelid::regclass::text
    FROM domain d JOIN pg_index i ON i.indrelid=d.oid
    LEFT JOIN pg_attribute a ON a.attrelid=d.oid AND a.attnum=i.indkey[0]
    WHERE a.attname IS DISTINCT FROM 'site_id'
    UNION ALL
    SELECT d.relname||': unscoped foreign key '||f.conname
    FROM domain d JOIN pg_constraint f ON f.conrelid=d.oid AND f.contype='f'
    LEFT JOIN pg_attribute a ON a.attrelid=d.oid AND a.attnum=f.conkey[1]
    LEFT JOIN pg_attribute b ON b.attrelid=f.confrelid AND b.attnum=f.confkey[1]
    WHERE a.attname IS DISTINCT FROM 'site_id' OR b.attname IS DISTINCT FROM 'site_id'
    ORDER BY 1""")
assert not violations, violations
# Physical migration has not enrolled a site. Introduce two synthetic
# enrollments and their state only inside this rolled-back fixture; the
# actual dedicated-pool registration is not used for these synthetic rows.
statement = f"""
BEGIN;
INSERT INTO site_enrollments(site_id,placement_epoch) VALUES ('{a}',1),('{b}',1);
-- Independently scoped destination restore receipts coexist in the same
-- physical metadata relation. Advancing A cannot acknowledge B.
UPDATE site_enrollments SET restore_sha256=repeat('a',64), restore_session_idle_minutes=480 WHERE site_id='{a}';
UPDATE site_enrollments SET restore_sha256=repeat('b',64) WHERE site_id='{b}';
UPDATE site_enrollments SET restore_verified=true WHERE site_id='{a}' AND restore_sha256=repeat('a',64);
DO $receipts$
BEGIN
    IF NOT (SELECT restore_verified FROM site_enrollments WHERE site_id='{a}')
       OR (SELECT restore_verified FROM site_enrollments WHERE site_id='{b}')
       OR (SELECT restore_sha256 FROM site_enrollments WHERE site_id='{b}')<>repeat('b',64) THEN
        RAISE EXCEPTION 'site restore receipt escaped selected enrollment';
    END IF;
END
$receipts$;

INSERT INTO account_identity(site_id,last_id) VALUES ('{a}',42),('{b}',42);
INSERT INTO publication_state(site_id) VALUES ('{a}'),('{b}');
INSERT INTO public_settings_state(site_id) VALUES ('{a}'),('{b}');
INSERT INTO theme_state(site_id) VALUES ('{a}'),('{b}');
DO $proof$
BEGIN
  BEGIN
    INSERT INTO publication_routes(route,owner_key,status) VALUES('/missing-context','fixture','active');
    RAISE EXCEPTION 'unscoped insert unexpectedly accepted';
  EXCEPTION WHEN not_null_violation THEN NULL;
  END;
END
$proof$;
SELECT set_config('achrix.site_id','{a}',true);
INSERT INTO credentials(id,login,password_hash) VALUES
    ('00000000-0000-4000-8000-000000000011','same-login','synthetic-hash'),
    ('00000000-0000-4000-8000-000000000012','a-only','synthetic-hash');
INSERT INTO credentials(site_id,id,login,password_hash) VALUES
    ('{b}','00000000-0000-4000-8000-000000000011','same-login','synthetic-hash');
INSERT INTO accounts(id,creation_id,local_credential_id) VALUES
    (42,'00000000-0000-4000-8000-000000000013','00000000-0000-4000-8000-000000000011');
INSERT INTO accounts(site_id,id,creation_id,local_credential_id) VALUES
    ('{b}',42,'00000000-0000-4000-8000-000000000013','00000000-0000-4000-8000-000000000011');
INSERT INTO publication_routes(site_id,route,owner_key,status) VALUES
    ('{a}','/same','fixture','active'),('{b}','/same','fixture','active');
INSERT INTO theme_assets(site_id,digest,kind,byte_count) VALUES
    ('{a}','same-digest','css',1),('{b}','same-digest','css',1);
INSERT INTO editorial_content(site_id,id,kind,head_revision,search_key) VALUES
    ('{a}','00000000-0000-4000-8000-000000000031','post','00000000-0000-4000-8000-000000000032','/same'),
    ('{b}','00000000-0000-4000-8000-000000000031','post','00000000-0000-4000-8000-000000000032','/same');
INSERT INTO editorial_revisions(site_id,id,content_id,schema_version,title,description,route,language,direction,document,actor_key) VALUES
    ('{a}','00000000-0000-4000-8000-000000000032','00000000-0000-4000-8000-000000000031',1,'a','','/same','en','ltr','{{}}','fixture'),
    ('{b}','00000000-0000-4000-8000-000000000032','00000000-0000-4000-8000-000000000031',1,'b','','/same','en','ltr','{{}}','fixture');
INSERT INTO media_assets(site_id,id,head_revision) VALUES
    ('{a}','00000000-0000-4000-8000-000000000041','00000000-0000-4000-8000-000000000042'),
    ('{b}','00000000-0000-4000-8000-000000000041','00000000-0000-4000-8000-000000000042');
INSERT INTO media_sources(site_id,id,media_id,filename,format,byte_count,digest,actor_key) VALUES
    ('{a}','00000000-0000-4000-8000-000000000042','00000000-0000-4000-8000-000000000041','same.png','png',1,'same','fixture'),
    ('{b}','00000000-0000-4000-8000-000000000042','00000000-0000-4000-8000-000000000041','same.png','png',1,'same','fixture');
INSERT INTO editorial_revision_media(site_id,revision_id,media_id,source_id) VALUES
    ('{a}','00000000-0000-4000-8000-000000000032','00000000-0000-4000-8000-000000000041','00000000-0000-4000-8000-000000000042'),
    ('{b}','00000000-0000-4000-8000-000000000032','00000000-0000-4000-8000-000000000041','00000000-0000-4000-8000-000000000042');
INSERT INTO editorial_edit_locks(site_id,id,content_id,actor_key) VALUES
    ('{a}','00000000-0000-4000-8000-000000000033','00000000-0000-4000-8000-000000000031','fixture'),
    ('{b}','00000000-0000-4000-8000-000000000033','00000000-0000-4000-8000-000000000031','fixture');
SET CONSTRAINTS ALL IMMEDIATE;
INSERT INTO publication_nodes(site_id,id) VALUES
    ('{a}','00000000-0000-4000-8000-000000000021'),
    ('{a}','00000000-0000-4000-8000-000000000022'),
    ('{b}','00000000-0000-4000-8000-000000000021');
INSERT INTO publication_generations(site_id,id,root_id,intent_version,renderer_digest,claim_identity) VALUES
    ('{a}','00000000-0000-4000-8000-000000000023','00000000-0000-4000-8000-000000000021',0,'fixture-renderer','fixture-claims'),
    ('{b}','00000000-0000-4000-8000-000000000023','00000000-0000-4000-8000-000000000021',0,'fixture-renderer','fixture-claims');
INSERT INTO publication_operations(site_id,id,actor_key,expected_intent,generation,state,delta) VALUES
    ('{a}','00000000-0000-4000-8000-000000000024','fixture',0,'00000000-0000-4000-8000-000000000023','prepared','{{}}'),
    ('{b}','00000000-0000-4000-8000-000000000024','fixture',0,'00000000-0000-4000-8000-000000000023','prepared','{{}}');
DO $proof$
BEGIN
  BEGIN
    INSERT INTO accounts(site_id,id,creation_id,local_credential_id) VALUES
      ('{b}',43,'00000000-0000-4000-8000-000000000014','00000000-0000-4000-8000-000000000012');
    RAISE EXCEPTION 'cross-site credential foreign key accepted';
  EXCEPTION WHEN foreign_key_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO publication_edges(site_id,parent,segment,child) VALUES
      ('{b}','00000000-0000-4000-8000-000000000021','child','00000000-0000-4000-8000-000000000022');
    RAISE EXCEPTION 'cross-site publication edge accepted';
  EXCEPTION WHEN foreign_key_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO editorial_edit_locks(site_id,id,content_id,actor_key) VALUES
      ('{a}','00000000-0000-4000-8000-000000000034','00000000-0000-4000-8000-000000000031','other');
    RAISE EXCEPTION 'same-site edit lock uniqueness not enforced';
  EXCEPTION WHEN unique_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO publication_operations(site_id,id,actor_key,expected_intent,generation,state,delta) VALUES
      ('{a}','00000000-0000-4000-8000-000000000025','fixture',0,'00000000-0000-4000-8000-000000000023','prepared','{{}}');
    RAISE EXCEPTION 'same-site prepared uniqueness not enforced';
  EXCEPTION WHEN unique_violation THEN NULL;
  END;
  IF (SELECT count(*) FROM accounts WHERE id=42)<>2 OR
     (SELECT count(*) FROM publication_routes WHERE route='/same')<>2 OR
     (SELECT count(*) FROM editorial_revision_media)<>2 OR
     (SELECT count(*) FROM editorial_edit_locks)<>2 OR
     (SELECT count(*) FROM publication_state)<>2 OR
     (SELECT count(*) FROM public_settings_state)<>2 OR
     (SELECT count(*) FROM theme_state)<>2 OR
     (SELECT count(*) FROM publication_operations WHERE state='prepared')<>2 THEN
    RAISE EXCEPTION 'overlapping tenant identities or state failed';
  END IF;
END
$proof$;
-- Exercise actual policies as the owning role (FORCE) and an independent
-- non-owner role, using its actual native migration-provisioned grants.
INSERT INTO accounts(site_id,id,creation_id)
SELECT '{a}',n,gen_random_uuid() FROM generate_series(1000,10999) n;
UPDATE account_identity SET last_id=10999 WHERE site_id='{a}';
-- A bounded set of additional real-domain rows on the same site.
-- Native FK checks remain enabled; only the circular head references
-- are deferred until their matching revision has been inserted.
SET CONSTRAINTS ALL DEFERRED;
INSERT INTO editorial_content(site_id,id,kind,head_revision,search_key)
SELECT '{a}',md5('editorial-plan-'||n)::uuid,'post',md5('revision-plan-'||n)::uuid,'fixture' FROM generate_series(1,3000) n;
INSERT INTO editorial_revisions(site_id,id,content_id,schema_version,title,description,route,language,direction,document,actor_key)
SELECT '{a}',md5('revision-plan-'||n)::uuid,md5('editorial-plan-'||n)::uuid,1,'fixture','','/plan-'||n,'en','ltr','{{}}','fixture' FROM generate_series(1,3000) n;
INSERT INTO media_assets(site_id,id,head_revision)
SELECT '{a}',md5('media-plan-'||n)::uuid,md5('source-plan-'||n)::uuid FROM generate_series(1,3000) n;
INSERT INTO media_sources(site_id,id,media_id,filename,format,byte_count,digest,actor_key)
SELECT '{a}',md5('source-plan-'||n)::uuid,md5('media-plan-'||n)::uuid,'fixture.png','png',1,'plan-'||n,'fixture' FROM generate_series(1,3000) n;
INSERT INTO publication_routes(site_id,route,owner_key,status)
SELECT '{a}','/plan-'||n,'plan-'||n,'active' FROM generate_series(1,3000) n;
INSERT INTO theme_assets(site_id,digest,kind,byte_count)
SELECT '{a}','plan-'||n,'css',1 FROM generate_series(1,3000) n;
SET CONSTRAINTS ALL IMMEDIATE;
ANALYZE accounts;
ANALYZE editorial_content;
ANALYZE media_sources;
ANALYZE publication_routes;
ANALYZE theme_assets;
SET LOCAL ROLE "{owner}";
SELECT set_config('achrix.site_id','',true);
DO $force$
BEGIN
    IF EXISTS(SELECT 1 FROM accounts) OR EXISTS(SELECT 1 FROM publication_routes) THEN
        RAISE EXCEPTION 'FORCE RLS owner read escaped missing context';
    END IF;
END
$force$;
RESET ROLE;
SET LOCAL ROLE "{runtime}";
DO $rls$
DECLARE changed bigint;
        allocated bigint;
        plan json;
        cond text;
        sample record;
BEGIN
    IF current_user='{owner}' OR EXISTS(SELECT 1 FROM pg_roles WHERE rolname=current_user AND (rolsuper OR rolbypassrls))
       OR pg_has_role(current_user,'{owner}','MEMBER') OR has_schema_privilege(current_user,'public','CREATE')
       OR has_table_privilege(current_user,'public.site_enrollments','UPDATE')
       OR has_column_privilege(current_user,'public.site_enrollments','restore_verified','UPDATE')
       OR has_table_privilege(current_user,'public.accounts','TRUNCATE') THEN
        RAISE EXCEPTION 'runtime fixture role is privileged';
    END IF;
    IF EXISTS(SELECT 1 FROM accounts) OR EXISTS(SELECT 1 FROM credentials)
       OR EXISTS(SELECT 1 FROM editorial_content) OR EXISTS(SELECT 1 FROM media_assets)
       OR EXISTS(SELECT 1 FROM publication_routes) OR EXISTS(SELECT 1 FROM theme_assets) THEN
        RAISE EXCEPTION 'missing-context read escaped policy';
    END IF;
    PERFORM set_config('achrix.site_id','{a}',true);
    IF (SELECT count(*) FROM accounts WHERE id=42)<>1
       OR (SELECT title FROM editorial_revisions WHERE id='00000000-0000-4000-8000-000000000032')<>'a'
       OR (SELECT count(*) FROM publication_routes WHERE route='/same')<>1
       OR (SELECT count(*) FROM theme_assets WHERE digest='same-digest')<>1
       OR EXISTS(SELECT 1 FROM media_sources WHERE site_id='{b}') THEN
        RAISE EXCEPTION 'site-local visibility or logical identity differs';
    END IF;
    -- Real native account defaults use the site's portable allocation row,
    -- not a sequence whose value would depend on all tenants in the pool.
    BEGIN
        INSERT INTO accounts(creation_id) VALUES(gen_random_uuid()) RETURNING id INTO allocated;
        IF allocated<>11000 THEN RAISE EXCEPTION 'site A allocator differs'; END IF;
        RAISE EXCEPTION USING ERRCODE='P0002', MESSAGE='rollback allocation';
    EXCEPTION WHEN no_data_found THEN NULL;
    END;
    IF (SELECT last_id FROM account_identity)<>10999 THEN
        RAISE EXCEPTION 'rolled-back account allocation changed state';
    END IF;
    INSERT INTO accounts(creation_id) VALUES(gen_random_uuid()) RETURNING id INTO allocated;
    IF allocated<>11000 THEN RAISE EXCEPTION 'site A allocation retry differs'; END IF;
    UPDATE account_identity SET last_id=999999 WHERE site_id='{b}';
    GET DIAGNOSTICS changed=ROW_COUNT;
    IF changed<>0 THEN RAISE EXCEPTION 'sibling allocator update escaped policy'; END IF;
    UPDATE accounts SET enabled=false WHERE site_id='{b}' AND id=42;
    GET DIAGNOSTICS changed=ROW_COUNT;
    IF changed<>0 THEN RAISE EXCEPTION 'cross-site update escaped policy'; END IF;
    DELETE FROM publication_routes WHERE site_id='{b}';
    GET DIAGNOSTICS changed=ROW_COUNT;
    IF changed<>0 THEN RAISE EXCEPTION 'cross-site delete escaped policy'; END IF;
    BEGIN
        INSERT INTO publication_routes(site_id,route,owner_key,status) VALUES ('{b}','/wrong','fixture','active');
        RAISE EXCEPTION 'explicit sibling insert accepted';
    EXCEPTION WHEN insufficient_privilege THEN NULL;
    END;
    BEGIN
        UPDATE publication_routes SET site_id='{b}',route='/moved' WHERE route='/same';
        RAISE EXCEPTION 'cross-site retarget accepted';
    EXCEPTION WHEN insufficient_privilege THEN NULL;
    END;
    -- Same omitted-site point lookup as the observed product regression.
    -- The policy itself must supply the tenant-leading index condition.
    EXECUTE 'EXPLAIN (FORMAT JSON, ANALYZE, BUFFERS) SELECT id, creation_id::text, local_credential_id::text, shared_installation_id::text, shared_credential_id::text, enabled, epoch, administrator, content_read, draft_edit, theme_author, media_select FROM accounts WHERE id=5000' INTO plan;
    cond := plan->0->'Plan'->>'Index Cond';
    IF cond IS NULL OR position('site_id' in cond)=0 OR position('id = 5000' in cond)=0
       OR (plan->0->'Plan'->>'Actual Rows')::int<>1 THEN
        RAISE EXCEPTION 'tenant account point lookup did not use both index keys: %',plan;
    END IF;
    RAISE NOTICE 'actual RLS account plan: %, shared hit blocks %, shared read blocks %',
       plan->0->'Plan'->>'Node Type',plan->0->'Plan'->>'Shared Hit Blocks',plan->0->'Plan'->>'Shared Read Blocks';
    -- Match the product's owning point and route-owner queries; let
    -- the optimizer choose the plan with ordinary planner settings.
    FOR sample IN SELECT * FROM (VALUES
      ('editorial', 'id', $q$SELECT kind,head_revision::text AS head FROM editorial_content WHERE id=md5('editorial-plan-1500')::uuid$q$),
      ('media', 'id', $q$SELECT media_id::text AS media_id,id::text AS source_id,parent_revision::text AS parent_revision,filename,format,byte_count,digest,actor_key FROM media_sources WHERE media_id=md5('media-plan-1500')::uuid AND id=md5('source-plan-1500')::uuid$q$),
      ('publication', 'owner_key', $q$SELECT route,owner_key,status,target FROM publication_routes WHERE owner_key='plan-1500' AND status='active'$q$),
      ('theme', 'digest', $q$SELECT byte_count FROM theme_assets WHERE digest='plan-1500' AND kind='css'$q$)
    ) AS samples(name,lookup_key,query)
    LOOP
        EXECUTE 'EXPLAIN (FORMAT JSON, ANALYZE, BUFFERS) '||sample.query INTO plan;
        IF (plan->0->'Plan'->>'Actual Rows')::int<>1
           OR NOT EXISTS (
               SELECT 1 FROM jsonb_path_query(plan::jsonb, '$.**."Index Cond"') index_condition
               WHERE index_condition::text ~ 'site_id'
                 AND index_condition::text ~ ('(^|[^a-z_])'||sample.lookup_key||' =')
           ) THEN
            RAISE EXCEPTION 'tenant % lookup did not use tenant-leading index: %',sample.name,plan;
        END IF;
        RAISE NOTICE 'actual RLS % plan: %, shared hit blocks %, shared read blocks %',
          sample.name,plan->0->'Plan'->>'Node Type',plan->0->'Plan'->>'Shared Hit Blocks',plan->0->'Plan'->>'Shared Read Blocks';
    END LOOP;
    PERFORM set_config('achrix.site_id','{b}',true);
    INSERT INTO accounts(creation_id) VALUES(gen_random_uuid()) RETURNING id INTO allocated;
    IF allocated<>43 OR (SELECT last_id FROM account_identity)<>43 THEN
        RAISE EXCEPTION 'site B allocation depends on sibling allocation';
    END IF;
    IF (SELECT count(*) FROM accounts WHERE id=42)<>1
       OR NOT (SELECT enabled FROM accounts WHERE id=42)
       OR (SELECT title FROM editorial_revisions WHERE id='00000000-0000-4000-8000-000000000032')<>'b'
       OR (SELECT count(*) FROM publication_routes WHERE route='/same')<>1
       OR EXISTS(SELECT 1 FROM accounts WHERE id=5000) THEN
        RAISE EXCEPTION 'sibling data changed or escaped selected site';
    END IF;
END
$rls$;
RESET ROLE;
ROLLBACK;
SELECT public.achrix_current_site() IS NULL
   AND (SELECT count(*) FROM site_enrollments)=0
   AND (SELECT count(*) FROM accounts)=0
   AND (SELECT count(*) FROM account_identity)=0
   AND (SELECT count(*) FROM publication_routes)=0;
"""
result = sql(statement)
assert result.splitlines()[-1] == "t", result
# Control remains installation-owned and has no site-domain ownership
# columns on its credential and account relations.
control = subprocess.check_output(
    [*psql[:-1], prefix + "_control", "-c",
     "SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND table_name IN ('accounts','credentials') AND column_name='site_id'"],
    text=True, timeout=15).strip()
assert control == "0", control
print(f"PASS: actual native RLS FORCE coverage and independent non-owner role visibility, denied sibling writes, tenant-leading plans for Accounts (10000 rows), Editorial, Media, Publication and Theme (3000 rows each)")
print(f"PASS: actual native schema has {len(tables)} site-owned relations, scoped primary/unique/index/FK keys, overlapping logical IDs and routes, independent state and prepared receipts, refused sibling FKs and unscoped inserts, rolled back fixture")

print("PASS: site-owned account allocation, transactional retry, overlapping logical identifiers, sibling allocator isolation")

print("PASS: site-scoped restore receipt identity and independent verification state; runtime cannot change receipt authority")
