// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::{Scope, Topology};
use laravel::{
    Error, Result,
    db::{self, Connection},
};

#[derive(db::FromRow)]
struct Ownership {
    kind: String,
    identity: String,
}

async fn require_owned_role(connection: &Connection) -> Result<()> {
    let owned = connection.query("SELECT pg_get_userbyid(datdba) = current_user AND NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) FROM pg_database WHERE datname = current_database()")
        .scalar::<bool>().await?.unwrap_or(false);
    if !owned {
        return Err(Error::msg(format!(
            "{}: expected independent non-superuser database owner",
            connection.name()
        )));
    }
    Ok(())
}

pub async fn verify(
    connection: &Connection,
    topology: &Topology,
    scope: Scope,
    allow_initial: bool,
) -> Result<()> {
    require_owned_role(connection).await?;
    let exists = connection.schema().has_table("achrix_ownership").await?;
    if exists {
        let ownership: Ownership = connection
            .query("SELECT kind, identity::text AS identity FROM achrix_ownership WHERE singleton")
            .select_one_as()
            .await?
            .ok_or_else(|| Error::msg("Database ownership record missing"))?;
        if ownership.kind != scope.kind()
            || ownership.identity != topology.identity(scope).to_string()
        {
            return Err(Error::msg(format!(
                "{}: database ownership does not match configured identity",
                connection.name()
            )));
        }
    } else {
        if !allow_initial {
            return Err(Error::msg(format!(
                "{}: database is not initialized",
                connection.name()
            )));
        }
        // A failed native migration may have created only its empty history
        // table. Never treat another application's tables as an empty target.
        let other = connection.query("SELECT EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND left(n.nspname,3) <> 'pg_' AND c.relkind IN ('r','p','v','m','S','f') AND NOT (n.nspname=current_schema() AND c.relname IN ('migrations','migrations_id_seq'))) OR EXISTS (SELECT 1 FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND left(n.nspname,3) <> 'pg_')")
            .scalar::<bool>().await?.unwrap_or(true);
        if other {
            return Err(Error::msg(format!(
                "{}: unowned nonempty database",
                connection.name()
            )));
        }
        if connection.schema().has_table("migrations").await? {
            let count = connection
                .query("SELECT COUNT(*) FROM migrations")
                .scalar::<i64>()
                .await?
                .unwrap_or(1);
            if count != 0 {
                return Err(Error::msg(format!(
                    "{}: unowned migration history",
                    connection.name()
                )));
            }
        }
    }
    Ok(())
}

pub async fn verify_ready(topology: &Topology, scope: Scope) -> Result<()> {
    let connection = db::connection(&scope.connection_name())?;
    verify(&connection, topology, scope, false).await?;
    match scope {
        Scope::Control => {
            connection
                .query(
                    "SELECT id, public_origin, management_origin, enabled FROM sites WHERE false",
                )
                .select()
                .await?;
        }
        Scope::Site(_) => {}
    }
    Ok(())
}
