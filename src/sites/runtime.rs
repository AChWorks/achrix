// SPDX-License-Identifier: MPL-2.0
//! Restricted native site-pool runtime profile. The protected owner grants
//! only domain DML, native identity-sequence use and narrow enrollment
//! locking. No role creation or elevated cluster credentials in the app.
use crate::config::topology::Topology;
use laravel::{
    Error, Result,
    db::{self, Connection, Transaction},
};
use uuid::Uuid;

const TARGET: &str = "SELECT json_build_object('database',current_database(),'oid',(SELECT oid FROM pg_database WHERE datname=current_database()),'address',inet_server_addr()::text,'port',inet_server_port(),'started',extract(epoch from pg_postmaster_start_time())::text)::text";

// Shared with the migration/restore grant admission. This SQL contains no
// operator input and checks current effective authority, not role names alone.
pub(crate) const ROLE_CHECK: &str = r"SELECT coalesce((current_user=session_user AND r.rolcanlogin
          -- Database ownership is cluster-local authority, regardless of the DSN.
          AND NOT EXISTS(SELECT 1 FROM pg_database owned
              WHERE pg_has_role(r.oid,owned.datdba,'MEMBER'))
          AND NOT EXISTS(SELECT 1 FROM pg_roles p WHERE
              (p.rolsuper OR p.rolbypassrls OR p.rolcreaterole OR p.rolcreatedb OR p.rolreplication OR p.rolname IN ('pg_read_server_files','pg_write_server_files','pg_execute_server_program','pg_read_all_data','pg_write_all_data','pg_signal_backend','pg_maintain'))
              AND pg_has_role(r.oid,p.oid,'MEMBER'))
          AND current_schema()='public'
          AND NOT has_database_privilege(r.oid,d.oid,'CREATE')
          AND NOT has_schema_privilege(r.oid,'public','CREATE')),false) AS valid
        FROM pg_roles r JOIN pg_database d ON d.datname=current_database()
        WHERE r.rolname=current_user";

// Only sequences owned by tenant-domain columns are part of the runtime
// profile. Use the same native catalog predicate for grants and verification.
const DOMAIN_SEQUENCES: &str = r"SELECT DISTINCT seq.oid,seq.relname
    FROM pg_class seq JOIN pg_namespace n ON n.oid=seq.relnamespace
    JOIN pg_depend dep ON dep.objid=seq.oid AND dep.classid='pg_class'::regclass
        AND dep.refclassid='pg_class'::regclass AND dep.deptype IN ('a','i')
    JOIN pg_class owner ON owner.oid=dep.refobjid
    JOIN pg_namespace owner_namespace ON owner_namespace.oid=owner.relnamespace
    WHERE n.nspname='public' AND seq.relkind='S' AND dep.refobjsubid>0
        AND owner_namespace.nspname='public' AND owner.relkind='r'
        AND owner.relname NOT IN ('achrix_ownership','site_enrollments','migrations')
        AND owner.relrowsecurity AND owner.relforcerowsecurity";

pub(crate) const CURRENT_SITE_BODY: &str =
    "SELECT nullif(current_setting('achrix.site_id', true), '')::uuid";
// Allocation is an ordinary RLS-protected domain mutation on the selected
// site's own portable state. A missing row returns NULL and the account
// identity's NOT NULL constraint refuses allocation without context.
pub(crate) const NEXT_ACCOUNT_ID_BODY: &str = "UPDATE public.account_identity SET last_id=last_id+1 WHERE site_id=public.achrix_current_site() RETURNING last_id";

pub(crate) const LOCK_SITE_BODY: &str = r"
        BEGIN
            -- Ordinary readers and serialized domain writers can coexist.
            -- A physical placement transition must acquire FOR UPDATE on
            -- this exact enrollment before changing its epoch/authority.
            IF wanted_mutation THEN
                PERFORM 1 FROM public.site_enrollments
                    WHERE site_id=wanted_site AND placement_epoch=wanted_epoch AND fenced_by_move IS NULL
                    FOR NO KEY UPDATE;
            ELSE
                PERFORM 1 FROM public.site_enrollments
                    WHERE site_id=wanted_site AND placement_epoch=wanted_epoch AND fenced_by_move IS NULL
                    FOR KEY SHARE;
            END IF;
            IF NOT FOUND THEN RETURN false; END IF;
            RETURN EXISTS(
                SELECT 1 FROM public.site_enrollments e JOIN public.achrix_ownership o ON o.singleton
                WHERE e.site_id=wanted_site AND e.placement_epoch=wanted_epoch AND e.fenced_by_move IS NULL
                  AND o.kind='site' AND o.identity=wanted_pool AND o.installation_id=wanted_installation
                  AND o.instance_id=wanted_instance AND o.placement=wanted_placement
                  AND (o.placement='shared' OR NOT EXISTS(
                      SELECT 1 FROM public.site_enrollments sibling WHERE sibling.site_id<>e.site_id))
            );
        END
";

fn require_independent(valid: bool) -> Result<()> {
    if !valid {
        return Err(Error::msg(
            "Site runtime requires an independent restricted PostgreSQL login, not a schema owner or privileged member",
        ));
    }
    Ok(())
}

#[derive(db::FromRow)]
struct RestrictedIdentity {
    valid: bool,
    target: String,
    role: String,
}

async fn restricted_identity(connection: &Connection) -> Result<RestrictedIdentity> {
    // Observe the role and physical target on the same native backend.
    let observed: RestrictedIdentity = connection
        .query(db::AssertSqlSafe(format!(
            "WITH role_check AS ({ROLE_CHECK}) SELECT coalesce((SELECT valid FROM role_check),false) AS valid, ({TARGET}) AS target, current_user::text AS role"
        )))
        .select_one_as()
        .await?
        .ok_or_else(|| Error::msg("Cannot observe site runtime identity"))?;
    require_independent(observed.valid)?;
    Ok(observed)
}

fn require_target(selected: &str, owner: Option<String>) -> Result<()> {
    if owner.as_deref() != Some(selected) {
        return Err(Error::msg(
            "Runtime connection resolves a different physical site-data database",
        ));
    }
    Ok(())
}

/// Check the independently authenticated role and exact target before
/// protected schema/data effects. Recheck during the actual grant transaction.
pub(crate) async fn preflight(topology: &Topology, pool: Uuid, owner: &Connection) -> Result<()> {
    let runtime = db::manager().connect(topology.runtime_config(pool)?)?;
    let selected = restricted_identity(&runtime).await?;
    require_target(
        &selected.target,
        owner.query(TARGET).scalar::<String>().await?,
    )
}

/// Run in the protected owner's migration or exact restore transaction.
pub(crate) async fn provision(
    tx: &mut Transaction<'_>,
    topology: &Topology,
    pool: Uuid,
) -> Result<()> {
    // pg_dump intentionally omits ACLs. Restore must also remove the
    // default PUBLIC execute privilege before giving a specific role access.
    tx.query(
        "REVOKE ALL ON FUNCTION public.achrix_lock_site(uuid,uuid,uuid,uuid,text,bigint,boolean) FROM PUBLIC",
    )
    .statement()
    .await?;
    let runtime = db::manager().connect(topology.runtime_config(pool)?)?;
    let selected = restricted_identity(&runtime).await?;
    require_target(&selected.target, tx.query(TARGET).scalar::<String>().await?)?;
    let role = selected.role;
    // PostgreSQL quotes role/identifier names, not interpolated DSN text.
    db::query!(
        tx,
        "SELECT set_config('achrix.runtime_grantee',{role},true)"
    )
    .scalar::<String>()
    .await?;
    tx.query(db::AssertSqlSafe(format!(r"
        DO $grants$
        DECLARE grantee text := current_setting('achrix.runtime_grantee');
                relation record;
        BEGIN
            EXECUTE format('GRANT USAGE ON SCHEMA public TO %I',grantee);
            EXECUTE format('GRANT SELECT ON public.achrix_ownership,public.site_enrollments,public.migrations TO %I',grantee);
            EXECUTE format('GRANT EXECUTE ON FUNCTION public.achrix_lock_site(uuid,uuid,uuid,uuid,text,bigint,boolean) TO %I',grantee);
            FOR relation IN SELECT c.relname
                FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                WHERE n.nspname='public' AND c.relkind='r'
                  AND c.relname NOT IN ('achrix_ownership','site_enrollments','migrations')
            LOOP
                IF NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                    WHERE n.nspname='public' AND c.relname=relation.relname AND c.relrowsecurity AND c.relforcerowsecurity) THEN
                    RAISE EXCEPTION 'Unscoped runtime relation %',relation.relname;
                END IF;
                EXECUTE format('GRANT SELECT,INSERT,UPDATE,DELETE ON public.%I TO %I',relation.relname,grantee);
            END LOOP;
            FOR relation IN {DOMAIN_SEQUENCES}
            LOOP
                EXECUTE format('GRANT USAGE ON SEQUENCE public.%I TO %I',relation.relname,grantee);
            END LOOP;
        END
        $grants$
    "))).statement().await?;
    Ok(())
}

/// Verify effective privileges, including inherited grants, before ordinary
/// access. The required runtime role never falls back to the owner.
#[derive(db::FromRow)]
struct RuntimeCheck {
    role_valid: bool,
    grants_valid: bool,
    target: String,
}

pub(crate) async fn verify(connection: &Connection) -> Result<()> {
    verify_identity(connection).await.map(|_| ())
}

async fn verify_identity(connection: &Connection) -> Result<String> {
    // One statement, same current snapshot and same native backend. Return
    // the exact target from the privilege observation, not another pooled
    // checkout. The format inserts only static SQL; function bodies are bound.
    let check: RuntimeCheck = connection.query(db::AssertSqlSafe(format!(r"
        WITH role_check AS ({ROLE_CHECK}), domain_sequences AS ({DOMAIN_SEQUENCES})
        SELECT coalesce((SELECT valid FROM role_check),false) AS role_valid,
        ({TARGET}) AS target,
        coalesce((NOT EXISTS(
            SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE n.nspname='public' AND c.relkind='r' AND (
                pg_has_role(current_user,c.relowner,'MEMBER')
                OR has_table_privilege(c.oid, CASE WHEN current_setting('server_version_num')::int >= 170000
                    THEN 'TRUNCATE,REFERENCES,TRIGGER,MAINTAIN' ELSE 'TRUNCATE,REFERENCES,TRIGGER' END) OR has_any_column_privilege(c.oid,'REFERENCES')
                OR NOT has_table_privilege(c.oid,'SELECT')
                OR CASE WHEN c.relname IN ('achrix_ownership','site_enrollments','migrations')
                    THEN has_table_privilege(c.oid,'INSERT,UPDATE,DELETE') OR has_any_column_privilege(c.oid,'INSERT,UPDATE,REFERENCES')
                    ELSE NOT c.relrowsecurity OR NOT c.relforcerowsecurity
                        OR NOT has_table_privilege(c.oid,'INSERT')
                        OR NOT has_table_privilege(c.oid,'UPDATE')
                        OR NOT has_table_privilege(c.oid,'DELETE')
                        -- Group duplicates once. The next predicate requires the exact policy.
                        OR c.oid IN (SELECT polrelid FROM pg_policy GROUP BY polrelid HAVING count(*)>1)
                        OR NOT EXISTS(SELECT 1 FROM pg_policy p WHERE p.polrelid=c.oid
                            AND p.polname='site_authority' AND p.polcmd='*' AND p.polpermissive
                            AND p.polroles=ARRAY[0::oid]
                            AND pg_get_expr(p.polqual,p.polrelid)='(site_id = achrix_current_site())'
                            AND pg_get_expr(p.polwithcheck,p.polrelid)='(site_id = achrix_current_site())')
                END
            )
        )
        AND NOT EXISTS(
            SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE n.nspname='public' AND (
                (c.relkind IN ('v','m','f','p') AND has_table_privilege(c.oid, CASE WHEN current_setting('server_version_num')::int >= 170000
                    THEN 'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN'
                    ELSE 'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER' END))
                OR (c.relkind='S' AND (has_sequence_privilege(c.oid,'UPDATE,SELECT')
                    OR has_sequence_privilege(c.oid,'USAGE') <> EXISTS(SELECT 1 FROM domain_sequences s WHERE s.oid=c.oid)))
            )
        )
        AND EXISTS(
            SELECT 1 FROM pg_proc p JOIN pg_language l ON l.oid=p.prolang
            JOIN pg_database d ON d.datname=current_database()
            WHERE p.oid=to_regprocedure('public.achrix_current_site()')
              AND p.proowner=d.datdba AND NOT p.prosecdef AND p.provolatile='s'
              AND l.lanname='sql' AND p.prorettype='uuid'::regtype
              AND p.proconfig=ARRAY['search_path=pg_catalog']
              AND p.prosrc=$1
              AND has_function_privilege(p.oid,'EXECUTE')
        )
        AND EXISTS(
            SELECT 1 FROM pg_proc p JOIN pg_language l ON l.oid=p.prolang
            JOIN pg_database d ON d.datname=current_database()
            WHERE p.oid=to_regprocedure('public.achrix_lock_site(uuid,uuid,uuid,uuid,text,bigint,boolean)')
              AND p.proowner=d.datdba AND p.prosecdef AND p.provolatile='v'
              AND l.lanname='plpgsql' AND p.prorettype='boolean'::regtype
              AND p.proconfig=ARRAY['search_path=pg_catalog, pg_temp']
              AND p.prosrc=$2
              AND has_function_privilege(p.oid,'EXECUTE')
              AND NOT EXISTS(SELECT 1 FROM aclexplode(coalesce(p.proacl,acldefault('f',p.proowner))) a
                  WHERE a.grantee=0 AND a.privilege_type='EXECUTE')
        )
        AND EXISTS(
            SELECT 1 FROM pg_proc p JOIN pg_language l ON l.oid=p.prolang
            JOIN pg_database d ON d.datname=current_database()
            WHERE p.oid=to_regprocedure('public.achrix_next_account_id()')
              AND p.proowner=d.datdba AND NOT p.prosecdef AND p.provolatile='v'
              AND l.lanname='sql' AND p.prorettype='bigint'::regtype
              AND p.proconfig=ARRAY['search_path=pg_catalog']
              AND p.prosrc=$3 AND has_function_privilege(p.oid,'EXECUTE')
        )
        AND EXISTS(
            SELECT 1 FROM pg_proc p JOIN pg_language l ON l.oid=p.prolang
            JOIN pg_database d ON d.datname=current_database()
            WHERE p.oid=to_regprocedure('public.taxonomy_resolved(boolean)')
              AND p.proowner=d.datdba AND NOT p.prosecdef AND p.provolatile='s'
              AND l.lanname='sql' AND p.proconfig=ARRAY['search_path=pg_catalog']
              AND p.prosrc=$4 AND has_function_privilege(p.oid,'EXECUTE')
        )
        AND EXISTS(
            SELECT 1 FROM pg_attribute a JOIN pg_attrdef d
              ON d.adrelid=a.attrelid AND d.adnum=a.attnum
            WHERE a.attrelid='public.accounts'::regclass AND a.attname='id'
              AND a.atttypid='bigint'::regtype AND a.attnotnull AND a.attidentity=''
              AND pg_get_expr(d.adbin,d.adrelid)='achrix_next_account_id()'
        )
        AND NOT EXISTS(
            SELECT 1 FROM pg_proc p
            WHERE p.pronamespace=to_regnamespace('public') AND p.prosecdef
              AND p.oid<>to_regprocedure('public.achrix_lock_site(uuid,uuid,uuid,uuid,text,bigint,boolean)')
              AND has_function_privilege(p.oid,'EXECUTE')
        )),false) AS grants_valid
    "))).bind(CURRENT_SITE_BODY).bind(LOCK_SITE_BODY).bind(NEXT_ACCOUNT_ID_BODY).bind(crate::taxonomy::RESOLVED_BODY).select_one_as().await?
        .ok_or_else(|| Error::msg("Cannot observe restricted runtime authority"))?;
    require_independent(check.role_valid)?;
    if !check.grants_valid {
        return Err(Error::msg(
            "Site runtime grants or RLS policy coverage differ from the restricted domain profile",
        ));
    }
    Ok(check.target)
}

/// Protected readiness compares the two actual connections, including
/// destination identity. Ordinary domain operations only open runtime.
pub(crate) async fn verify_profile(
    topology: &Topology,
    site: Uuid,
    owner: &Connection,
) -> Result<()> {
    verify_pool_profile(topology, topology.site_data_pool(site)?, owner).await
}

pub(crate) async fn verify_pool_profile(
    topology: &Topology,
    pool: Uuid,
    owner: &Connection,
) -> Result<()> {
    let runtime = topology.pool_runtime_connection(pool)?;
    let selected = verify_identity(&runtime).await?;
    require_target(&selected, owner.query(TARGET).scalar::<String>().await?)
}
