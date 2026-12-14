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

const TARGET: &str = "SELECT json_build_object('database',current_database(),'oid',(SELECT oid FROM pg_database WHERE datname=current_database()),'address',inet_server_addr()::text,'port',inet_server_port(),'started',pg_postmaster_start_time())::text";

async fn independent_role(connection: &Connection) -> Result<()> {
    let valid = connection
        .query(
            r"
        SELECT current_user=session_user AND r.rolcanlogin
          AND NOT pg_has_role(r.oid,d.datdba,'MEMBER')
          AND NOT EXISTS(SELECT 1 FROM pg_roles p WHERE
              (p.rolsuper OR p.rolbypassrls OR p.rolcreaterole OR p.rolcreatedb OR p.rolreplication)
              AND pg_has_role(r.oid,p.oid,'MEMBER'))
          AND current_schema()='public'
          AND NOT has_database_privilege(r.oid,d.oid,'CREATE')
          AND NOT has_schema_privilege(r.oid,'public','CREATE')
        FROM pg_roles r JOIN pg_database d ON d.datname=current_database()
        WHERE r.rolname=current_user
    ",
        )
        .scalar::<bool>()
        .await?
        .unwrap_or(false);
    if !valid {
        return Err(Error::msg(
            "Site runtime requires an independent restricted PostgreSQL login, not a schema owner or privileged member",
        ));
    }
    Ok(())
}

/// Run in the protected owner's migration or exact restore transaction.
pub(crate) async fn provision(
    tx: &mut Transaction<'_>,
    topology: &Topology,
    site: Uuid,
) -> Result<()> {
    // pg_dump intentionally omits ACLs. Restore must also remove the
    // default PUBLIC execute privilege before giving a specific role access.
    tx.query("REVOKE ALL ON FUNCTION public.achrix_lock_site(uuid,uuid,uuid,bigint) FROM PUBLIC")
        .statement()
        .await?;
    let Some(config) = topology.runtime_config(site)? else {
        return Ok(());
    };
    let runtime = db::manager().connect(config)?;
    independent_role(&runtime).await?;
    let selected = runtime.query(TARGET).scalar::<String>().await?;
    let owner = tx.query(TARGET).scalar::<String>().await?;
    if selected.is_none() || selected != owner {
        return Err(Error::msg(
            "Runtime connection resolves a different physical site-data database",
        ));
    }
    let role = runtime
        .query("SELECT current_user::text")
        .scalar::<String>()
        .await?
        .ok_or_else(|| Error::msg("Cannot observe site runtime login"))?;
    // PostgreSQL quotes role/identifier names, not interpolated DSN text.
    db::query!(
        tx,
        "SELECT set_config('achrix.runtime_grantee',{role},true)"
    )
    .scalar::<String>()
    .await?;
    tx.query(r"
        DO $grants$
        DECLARE grantee text := current_setting('achrix.runtime_grantee');
                relation record;
        BEGIN
            EXECUTE format('GRANT USAGE ON SCHEMA public TO %I',grantee);
            EXECUTE format('GRANT SELECT ON public.achrix_ownership,public.site_enrollments,public.migrations TO %I',grantee);
            EXECUTE format('GRANT EXECUTE ON FUNCTION public.achrix_lock_site(uuid,uuid,uuid,bigint) TO %I',grantee);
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
            FOR relation IN SELECT DISTINCT seq.relname
                FROM pg_class seq JOIN pg_namespace n ON n.oid=seq.relnamespace
                JOIN pg_depend dep ON dep.objid=seq.oid AND dep.classid='pg_class'::regclass
                    AND dep.refclassid='pg_class'::regclass AND dep.deptype IN ('a','i')
                JOIN pg_class owner ON owner.oid=dep.refobjid
                WHERE n.nspname='public' AND seq.relkind='S'
                    AND owner.relrowsecurity AND owner.relforcerowsecurity
            LOOP
                EXECUTE format('GRANT USAGE ON SEQUENCE public.%I TO %I',relation.relname,grantee);
            END LOOP;
        END
        $grants$
    ").statement().await?;
    Ok(())
}

/// Verify effective privileges, including inherited grants, before ordinary
/// access. A configured runtime profile must never fall back to the owner.
pub(crate) async fn verify(connection: &Connection) -> Result<()> {
    independent_role(connection).await?;
    let valid = connection.query(r"
        SELECT NOT EXISTS(
            SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE n.nspname='public' AND c.relkind='r' AND (
                pg_has_role(current_user,c.relowner,'MEMBER')
                OR has_table_privilege(c.oid,'TRUNCATE,REFERENCES,TRIGGER')
                OR NOT has_table_privilege(c.oid,'SELECT')
                OR CASE WHEN c.relname IN ('achrix_ownership','site_enrollments','migrations')
                    THEN has_table_privilege(c.oid,'INSERT,UPDATE,DELETE')
                    ELSE NOT c.relrowsecurity OR NOT c.relforcerowsecurity
                        OR NOT has_table_privilege(c.oid,'INSERT')
                        OR NOT has_table_privilege(c.oid,'UPDATE')
                        OR NOT has_table_privilege(c.oid,'DELETE')
                        OR (SELECT count(*) FROM pg_policy p WHERE p.polrelid=c.oid)<>1
                        OR NOT EXISTS(SELECT 1 FROM pg_policy p WHERE p.polrelid=c.oid
                            AND p.polname='site_authority' AND p.polcmd='*'
                            AND p.polroles=ARRAY[0::oid]
                            AND pg_get_expr(p.polqual,p.polrelid)='(site_id = achrix_current_site())'
                            AND pg_get_expr(p.polwithcheck,p.polrelid)='(site_id = achrix_current_site())')
                END
            )
        ) AND has_function_privilege('public.achrix_lock_site(uuid,uuid,uuid,bigint)','EXECUTE')
    ").scalar::<bool>().await?.unwrap_or(false);
    if !valid {
        return Err(Error::msg(
            "Site runtime grants or RLS policy coverage differ from the restricted domain profile",
        ));
    }
    Ok(())
}

/// Protected readiness compares the two actual connections, including
/// destination identity. Ordinary domain operations only open runtime.
pub(crate) async fn verify_profile(
    topology: &Topology,
    site: Uuid,
    owner: &Connection,
) -> Result<()> {
    let Some(runtime) = topology.runtime_connection(site)? else {
        return Ok(());
    };
    verify(&runtime).await?;
    let selected = runtime.query(TARGET).scalar::<String>().await?;
    if selected.is_none() || selected != owner.query(TARGET).scalar::<String>().await? {
        return Err(Error::msg(
            "Runtime connection resolves a different physical site-data database",
        ));
    }
    Ok(())
}
