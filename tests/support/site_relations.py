# SPDX-License-Identifier: MPL-2.0
"""Qualify the actual native site-domain migrations, not a shadow schema.

The owner transaction temporarily introduces a second enrolled site solely
to exercise relational constraints. The product remains dedicated-only;
no runtime RLS, shared-site admission or capacity claim follows from this.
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
# A prior site and its initialized state are present. The second logical
# enrollment and all synthetic domain data are rolled back in the same
# disposable physical database; no product lifecycle command admits it.
statement = f"""
BEGIN;
INSERT INTO site_enrollments(site_id,placement_epoch) VALUES ('{b}',1);
INSERT INTO publication_state(site_id) VALUES ('{b}');
INSERT INTO public_settings_state(site_id) VALUES ('{b}');
INSERT INTO theme_state(site_id) VALUES ('{b}');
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
INSERT INTO accounts(id,creation_id,local_credential_id) OVERRIDING SYSTEM VALUE VALUES
    (42,'00000000-0000-4000-8000-000000000013','00000000-0000-4000-8000-000000000011');
INSERT INTO accounts(site_id,id,creation_id,local_credential_id) OVERRIDING SYSTEM VALUE VALUES
    ('{b}',42,'00000000-0000-4000-8000-000000000013','00000000-0000-4000-8000-000000000011');
INSERT INTO publication_routes(site_id,route,owner_key,status) VALUES
    ('{a}','/same','fixture','active'),('{b}','/same','fixture','active');
INSERT INTO theme_assets(site_id,digest,kind,byte_count) VALUES
    ('{a}','same-digest','css',1),('{b}','same-digest','css',1);
INSERT INTO editorial_content(site_id,id,kind,head_revision) VALUES
    ('{a}','00000000-0000-4000-8000-000000000031','post','00000000-0000-4000-8000-000000000032'),
    ('{b}','00000000-0000-4000-8000-000000000031','post','00000000-0000-4000-8000-000000000032');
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
INSERT INTO publication_generations(site_id,id,root_id,intent_version) VALUES
    ('{a}','00000000-0000-4000-8000-000000000023','00000000-0000-4000-8000-000000000021',0),
    ('{b}','00000000-0000-4000-8000-000000000023','00000000-0000-4000-8000-000000000021',0);
INSERT INTO publication_operations(site_id,id,actor_key,expected_intent,generation,state,delta) VALUES
    ('{a}','00000000-0000-4000-8000-000000000024','fixture',0,'00000000-0000-4000-8000-000000000023','prepared','{{}}'),
    ('{b}','00000000-0000-4000-8000-000000000024','fixture',0,'00000000-0000-4000-8000-000000000023','prepared','{{}}');
DO $proof$
BEGIN
  BEGIN
    INSERT INTO accounts(site_id,id,creation_id,local_credential_id) OVERRIDING SYSTEM VALUE VALUES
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
ROLLBACK;
SELECT public.achrix_current_site() IS NULL
   AND (SELECT count(*) FROM site_enrollments)=1
   AND (SELECT count(*) FROM accounts)=0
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
print(f"PASS: actual native schema has {len(tables)} site-owned relations, scoped primary/unique/index/FK keys, overlapping logical IDs and routes, independent state and prepared receipts, refused sibling FKs and unscoped inserts, rolled back fixture")
