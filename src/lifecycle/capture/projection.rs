// SPDX-License-Identifier: MPL-2.0
//! Native site-owned data projection. The destination's migrations, schema,
//! physical owner, enrollment, sequences and role grants never travel.
use crate::{digest, sites::runtime::CURRENT_SITE_BODY};
use laravel::{Error, Result, db::Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Relation {
    pub name: String,
    schema: String,
}

fn relation_name(name: &str) -> bool {
    // All owning product migrations use native unquoted identifiers.
    // These are schema names, not user-supplied content or resource IDs.
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub(super) fn validate_inventory(relations: &[Relation]) -> Result<()> {
    if relations.is_empty()
        || relations.windows(2).any(|p| p[0].name >= p[1].name)
        || relations.iter().any(|r| {
            !relation_name(&r.name)
                || r.schema.len() != 64
                || !r
                    .schema
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return Err(Error::msg("Invalid portable site relation inventory"));
    }
    Ok(())
}

#[derive(laravel::db::FromRow)]
struct ObservedRelation {
    name: String,
    shape: String,
    valid: bool,
}

/// Discover all actual owned relations, not a second hand-maintained table
/// list. Unknown unscoped state, drifted RLS, sequence allocation and an
/// unvalidated dependency graph cannot silently disappear from a capture.
/// The schema fingerprint excludes physical identities, ACLs and contents.
pub(super) async fn inspect(connection: &Connection) -> Result<Vec<Relation>> {
    let context_valid = connection
        .query(
            r"
        SELECT EXISTS(
            SELECT 1 FROM pg_proc p JOIN pg_language l ON l.oid=p.prolang
            JOIN pg_database d ON d.datname=current_database()
            WHERE p.oid=to_regprocedure('public.achrix_current_site()')
              AND p.proowner=d.datdba AND NOT p.prosecdef AND p.provolatile='s'
              AND l.lanname='sql' AND p.prorettype='uuid'::regtype
              AND p.proconfig=ARRAY['search_path=pg_catalog'] AND p.prosrc=$1
        )
    ",
        )
        .bind(CURRENT_SITE_BODY)
        .scalar::<bool>()
        .await?;
    if context_valid != Some(true) {
        return Err(Error::msg(
            "Portable projection requires the exact native site context function",
        ));
    }
    // Independent partial indexes have no pg_constraint row. Qualify
    // the live schema separately so existing capture hashes stay portable.
    let indexes_valid = connection.query(r"
        SELECT count(*) = 3 FROM pg_index i
        JOIN (VALUES
          ('public.editorial_primary_term',
           'CREATE UNIQUE INDEX editorial_primary_term ON public.editorial_revision_terms USING btree (site_id, revision_id) WHERE is_primary'),
          ('public.editorial_one_edit_lock',
           'CREATE UNIQUE INDEX editorial_one_edit_lock ON public.editorial_edit_locks USING btree (site_id, content_id) WHERE (released_at IS NULL)'),
          ('public.publication_one_prepared',
           'CREATE UNIQUE INDEX publication_one_prepared ON public.publication_operations USING btree (site_id) WHERE (state = ''prepared''::text)')
        ) AS required(name, definition) ON i.indexrelid=to_regclass(required.name)
        WHERE i.indisunique AND i.indisvalid AND i.indisready AND i.indislive
          AND pg_get_indexdef(i.indexrelid)=required.definition
    ").scalar::<bool>().await?;
    if indexes_valid != Some(true) {
        return Err(Error::msg(
            "Missing or changed portable unique index for primary categories, editorial locks or prepared publication",
        ));
    }
    let rows: Vec<ObservedRelation> = connection.query(r#"
        SELECT c.relname::text AS name,
            jsonb_build_object(
                'columns', (SELECT jsonb_agg(jsonb_build_array(a.attname,format_type(a.atttypid,a.atttypmod),
                    a.attnotnull,a.attidentity,a.attgenerated,
                    CASE WHEN a.attcollation=0 THEN NULL ELSE a.attcollation::regcollation::text END,
                    pg_get_expr(d.adbin,d.adrelid)) ORDER BY a.attnum)
                    FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum
                    WHERE a.attrelid=c.oid AND a.attnum>0 AND NOT a.attisdropped),
                'constraints', (SELECT jsonb_agg(jsonb_build_array(f.conname,pg_get_constraintdef(f.oid),f.convalidated) ORDER BY f.conname COLLATE "C")
                    FROM pg_constraint f WHERE f.conrelid=c.oid)
            )::text AS shape,
            (c.relkind='r' AND c.relrowsecurity AND c.relforcerowsecurity AND row_security_active(c.oid)
                AND EXISTS(SELECT 1 FROM pg_attribute a WHERE a.attrelid=c.oid
                    AND a.attname='site_id' AND a.atttypid='uuid'::regtype AND a.attnotnull)
                AND (SELECT count(*) FROM pg_policy p WHERE p.polrelid=c.oid)=1
                AND EXISTS(SELECT 1 FROM pg_policy p WHERE p.polrelid=c.oid
                    AND p.polname='site_authority' AND p.polcmd='*' AND p.polpermissive
                    AND p.polroles=ARRAY[0::oid]
                    AND pg_get_expr(p.polqual,p.polrelid)='(site_id = achrix_current_site())'
                    AND pg_get_expr(p.polwithcheck,p.polrelid)='(site_id = achrix_current_site())')
                AND EXISTS(SELECT 1 FROM pg_constraint f JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=f.conkey[1]
                    WHERE f.conrelid=c.oid AND f.contype='f' AND f.convalidated
                      AND f.confrelid='public.site_enrollments'::regclass
                      AND cardinality(f.conkey)=1 AND a.attname='site_id')
                AND NOT EXISTS(SELECT 1 FROM pg_constraint f WHERE f.conrelid=c.oid AND f.contype='f'
                    AND (NOT f.convalidated OR (f.confrelid<>'public.site_enrollments'::regclass AND NOT f.condeferrable)))
                AND NOT EXISTS(SELECT 1 FROM pg_depend d JOIN pg_class seq ON seq.oid=d.objid
                    WHERE d.classid='pg_class'::regclass AND d.refclassid='pg_class'::regclass
                      AND d.refobjid=c.oid AND d.refobjsubid>0 AND d.deptype IN ('a','i') AND seq.relkind='S')
            ) AS valid
        FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE n.nspname='public' AND c.relkind IN ('r','p','f')
          AND c.relname NOT IN ('achrix_ownership','site_enrollments','migrations')
        ORDER BY c.relname COLLATE "C"
    "#).select_as().await?;
    let mut relations = Vec::with_capacity(rows.len());
    for row in rows {
        if !row.valid {
            return Err(Error::msg(format!(
                "Relation {} does not have a qualified portable site schema",
                row.name
            )));
        }
        relations.push(Relation {
            name: row.name,
            schema: digest::bytes(row.shape.as_bytes()),
        });
    }
    validate_inventory(&relations)?;
    Ok(relations)
}

pub(super) fn dump_arguments(command: &mut Command, relations: &[Relation]) {
    // INSERT form is the native pg_dump/pg_restore format that can import
    // under FORCE RLS. Batching bounds a statement, not the site/archive.
    command.args([
        "--format=custom",
        "--data-only",
        "--enable-row-security",
        "--column-inserts",
        "--rows-per-insert=100",
        "--no-owner",
        "--no-acl",
        "--no-comments",
        "--no-large-objects",
        "--strict-names",
    ]);
    for relation in relations {
        command.arg(format!("--table=public.\"{}\"", relation.name));
    }
}

/// Native custom archives carry an inspectable table of contents. Admit
/// every entry against the exact manifest before generating any SQL.
/// Never execute source schema, metadata, sequence or unrelated entries.
pub(super) fn restore_sql(database: &Path, relations: &[Relation]) -> Result<NamedTempFile> {
    validate_inventory(relations)?;
    let list = Command::new("pg_restore")
        .arg("--list")
        .arg(database)
        .output()?;
    if !list.status.success() {
        return Err(Error::msg(
            "Native site data archive inventory could not be read",
        ));
    }
    let list = String::from_utf8(list.stdout)
        .map_err(|_| Error::msg("Invalid native archive inventory"))?;
    let expected: BTreeSet<&str> = relations.iter().map(|r| r.name.as_str()).collect();
    let mut seen = BTreeSet::new();
    for line in list
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(';'))
    {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 7
            || fields[3..6] != ["TABLE", "DATA", "public"]
            || !expected.contains(fields[6])
            || !seen.insert(fields[6])
        {
            return Err(Error::msg(
                "Native archive contains an unexpected non-site or duplicate data entry",
            ));
        }
    }
    if seen != expected {
        return Err(Error::msg(
            "Native archive does not contain every portable site relation",
        ));
    }
    let output = NamedTempFile::new_in(
        database
            .parent()
            .expect("private archive staging directory"),
    )?;
    let status = Command::new("pg_restore")
        .args([
            "--data-only",
            "--enable-row-security",
            "--no-owner",
            "--no-acl",
            "--exit-on-error",
            "--file",
        ])
        .arg(output.path())
        .arg(database)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err(Error::msg(format!(
            "Native site data restore preparation failed ({status})"
        )));
    }
    Ok(output)
}

/// Compare the complete logical projection independent of heap/insertion
/// order or physical database identity. Stream canonical rows through the
/// native client; the digest never exposes retained content or credentials.
/// This runs only during a fenced placement transition, not ordinary CRUD.
pub(super) fn fingerprint(pg: &super::Postgres, relations: &[Relation]) -> Result<(String, i64)> {
    validate_inventory(relations)?;
    let mut command = pg.command("psql");
    command.args(["-X","--quiet","--no-align","--tuples-only","--set=ON_ERROR_STOP=1",
        "--set=VERBOSITY=terse","--set=SHOW_CONTEXT=never","--command",
        "SET TIME ZONE 'UTC'; SET DateStyle TO 'ISO, YMD'; SET bytea_output TO 'hex'; SET extra_float_digits TO 3; SET IntervalStyle TO 'iso_8601'"]);
    for relation in relations {
        // Relation names have been admitted as native unquoted identifiers.
        command.arg("--command").arg(format!(
            r#"COPY (SELECT '{}' AS relation, to_jsonb(r)::text AS value FROM public."{}" r ORDER BY to_jsonb(r)::text COLLATE "C") TO STDOUT"#,
            relation.name, relation.name));
    }
    let mut diagnostics = tempfile::tempfile()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(diagnostics.try_clone()?)
        .spawn()?;
    let result = digest::copy(
        child.stdout.take().expect("native projection stdout"),
        io::sink(),
    );
    let status = child.wait()?;
    if !status.success() {
        use io::{Read, Seek};
        diagnostics.rewind()?;
        let mut raw = Vec::new();
        diagnostics.take(64 * 1024).read_to_end(&mut raw)?;
        return Err(Error::msg(format!(
            "Native site projection verification failed ({status}): {}",
            pg.diagnostic(&raw)
        )));
    }
    Ok(result?)
}
