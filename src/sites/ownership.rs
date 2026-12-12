// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{Scope, Topology},
    sites::migrations,
};
use laravel::{
    Error, Result,
    db::{self, Connection},
};

#[derive(db::FromRow)]
struct Ownership {
    kind: String,
    identity: String,
}

/// Non-secret physical identity observed by the native PostgreSQL
/// connection. The direct-host profile permits a database restart, but a
/// changed address, database OID, owner or server version must be reviewed.
pub(crate) async fn physical_identity(connection: &Connection) -> Result<String> {
    connection.query("SELECT json_build_object('database',current_database(),'database_oid',(SELECT oid FROM pg_database WHERE datname=current_database()),'role',current_user,'address',inet_server_addr()::text,'port',inet_server_port(),'server_version',current_setting('server_version_num'))::text")
        .scalar::<String>().await?
        .ok_or_else(|| Error::msg("Cannot observe physical PostgreSQL identity"))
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
    if connection
        .query("SELECT current_schema() = 'public'")
        .scalar::<bool>()
        .await?
        != Some(true)
    {
        return Err(Error::msg(format!(
            "{}: expected the configured public schema",
            connection.name()
        )));
    }
    Ok(())
}

// Only the exact empty native history table may remain after an interrupted
// first migration. PostgreSQL creates a serial sequence, its row/array types,
// primary constraint/index and default as dependent objects.
async fn empty_native_history(connection: &Connection) -> Result<()> {
    let valid = connection.query(r"
        SELECT (
            SELECT array_agg(attname::text || ':' || format_type(atttypid, atttypmod) || ':' || attnotnull::text ORDER BY attnum)
            FROM pg_attribute
            WHERE attrelid = 'public.migrations'::regclass AND attnum > 0 AND NOT attisdropped
        ) = ARRAY['id:integer:true','migration:character varying(255):true','batch:integer:true']
        AND EXISTS (
            SELECT 1 FROM pg_class WHERE oid='public.migrations'::regclass
                AND relkind='r' AND relpersistence='p' AND relowner=(SELECT oid FROM pg_roles WHERE rolname=current_user)
        )
        AND EXISTS (
            SELECT 1 FROM pg_class WHERE oid=to_regclass(pg_get_serial_sequence('public.migrations','id'))
                AND relkind='S' AND relpersistence='p' AND relowner=(SELECT oid FROM pg_roles WHERE rolname=current_user)
        )
        AND EXISTS (
            SELECT 1 FROM pg_attrdef
            WHERE adrelid='public.migrations'::regclass AND adnum=1
                AND pg_get_expr(adbin,adrelid)=format('nextval(%L::regclass)', to_regclass(pg_get_serial_sequence('public.migrations','id'))::text)
        )
        AND EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid='public.migrations'::regclass AND contype='p' AND conkey=ARRAY[1::smallint])
        AND (SELECT count(*) FROM public.migrations) = 0
    ").scalar::<bool>().await?.unwrap_or(false);
    if !valid {
        return Err(Error::msg(format!(
            "{}: unowned or incompatible native migration history",
            connection.name()
        )));
    }
    Ok(())
}

async fn verify_initial_baseline(connection: &Connection) -> Result<()> {
    if connection.schema().has_table("migrations").await? {
        empty_native_history(connection).await?;
    }

    // PostgreSQL reserves OIDs below FirstNormalObjectId (16384) for
    // initdb/bootstrap objects. A standard freshly provisioned database
    // has no normal dependency objects, except an exact empty native
    // migration history and its structural dependencies. Inspect native
    // dependency catalogs rather than guessing a list of object kinds.
    // Large objects have separate metadata and can have explicitly chosen
    // OIDs, so inspect that catalog independently.
    let retained = connection.query(r"
        WITH history AS (
            SELECT c.oid, c.reltype
            FROM pg_class c WHERE c.oid=to_regclass('public.migrations')
        ), allowed AS (
            SELECT 'pg_class'::regclass AS classid, oid AS objid FROM history
            UNION ALL SELECT 'pg_class'::regclass, to_regclass(pg_get_serial_sequence('public.migrations','id'))::oid
                FROM history
            UNION ALL SELECT 'pg_class'::regclass, i.indexrelid FROM pg_index i JOIN history h ON i.indrelid=h.oid WHERE i.indisprimary
            UNION ALL SELECT 'pg_type'::regclass, reltype FROM history
            UNION ALL SELECT 'pg_type'::regclass, t.typarray FROM pg_type t JOIN history h ON t.oid=h.reltype
            UNION ALL SELECT 'pg_constraint'::regclass, c.oid FROM pg_constraint c JOIN history h ON c.conrelid=h.oid WHERE c.contype='p'
            UNION ALL SELECT 'pg_attrdef'::regclass, d.oid FROM pg_attrdef d JOIN history h ON d.adrelid=h.oid WHERE d.adnum=1
        ), objects AS (
            SELECT classid, objid FROM pg_depend WHERE objid >= 16384
            UNION
            SELECT classid, objid FROM pg_shdepend WHERE dbid=(SELECT oid FROM pg_database WHERE datname=current_database()) AND objid >= 16384
            UNION
            SELECT 'pg_class'::regclass, oid FROM pg_class WHERE oid >= 16384
            UNION
            SELECT 'pg_type'::regclass, oid FROM pg_type WHERE oid >= 16384
            UNION
            SELECT 'pg_namespace'::regclass, oid FROM pg_namespace WHERE oid >= 16384
            UNION
            SELECT 'pg_extension'::regclass, oid FROM pg_extension WHERE oid >= 16384
        )
        SELECT EXISTS (
            SELECT 1 FROM objects o WHERE NOT EXISTS (
                SELECT 1 FROM allowed a WHERE a.classid=o.classid AND a.objid=o.objid
            )
        ) OR EXISTS (SELECT 1 FROM pg_largeobject_metadata)
    ").scalar::<bool>().await?.unwrap_or(true);
    if retained {
        return Err(Error::msg(format!(
            "{}: unowned nonempty database; retained objects or data require inspection",
            connection.name()
        )));
    }
    Ok(())
}

pub(crate) const RESTORE_RECEIPT_PREFIX: &str = "achrix-independent-restore-v1:";

/// The owning metadata comment is written in the same native transaction
/// as the restored database. Empty/uninitialized targets have no comment.
pub(crate) async fn restore_receipt(connection: &Connection) -> Result<Option<String>> {
    Ok(connection.query("SELECT coalesce(obj_description(to_regclass('public.achrix_ownership'),'pg_class'),'')::text")
        .scalar::<String>().await?.filter(|value| !value.is_empty()))
}

/// Do not let ordinary initial registration claim an empty publication root
/// after an interrupted independent restore. The exact verified restore
/// must finish before registration can own ingress.
#[derive(Clone, Copy)]
pub(crate) struct VerifiedRestore {
    pub session_idle_minutes: Option<i32>,
}

pub(crate) async fn verified_restore(
    topology: &Topology,
    id: uuid::Uuid,
) -> Result<Option<VerifiedRestore>> {
    let scope = Scope::Site(id);
    let connection = db::connection(&scope.connection_name())?;
    let receipt = restore_receipt(&connection).await?;
    let Some(receipt) = receipt.filter(|value| value.starts_with(RESTORE_RECEIPT_PREFIX)) else {
        return Ok(None);
    };
    let prefix = format!(
        "{RESTORE_RECEIPT_PREFIX}{}:{id}:",
        topology.identity(Scope::Control)
    );
    let metadata = receipt.strip_prefix(&prefix).and_then(|value| value.split_once(":verified:")).and_then(|(digest, idle)| {
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) { return None; }
        let session_idle_minutes = if idle == "inherit" { None } else { Some(idle.parse::<i32>().ok().filter(|minutes| *minutes > 0)?) };
        Some(VerifiedRestore { session_idle_minutes })
    }).ok_or_else(|| Error::msg("Independent restore is not verified for this installation; complete the exact restore before registering the site"))?;
    Ok(Some(metadata))
}

pub(crate) async fn verify_restore_registration(
    topology: &Topology,
    id: uuid::Uuid,
) -> Result<Option<VerifiedRestore>> {
    let Some(restored) = verified_restore(topology, id).await? else {
        return Ok(None);
    };
    let connection = db::connection(&Scope::Site(id).connection_name())?;
    // A round-trip transfer can retain a historical link to this very
    // installation. Ordinary admission would interpret it as current
    // authority. Keep provenance intact but do not admit such a link
    // through initial registration without explicit reconciliation.
    let installation = topology.identity(Scope::Control).to_string();
    let returning: bool = db::query!(
        connection,
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE shared_installation_id={installation}::uuid)"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if returning {
        return Err(Error::msg(
            "Restored historical shared links refer to this destination; explicit reconciliation is required before registration",
        ));
    }
    Ok(Some(restored))
}

/// An independent import must have a genuinely empty, independently owned
/// target. Native initialization's empty history exception does not apply
/// to an archive that creates its own history.
pub(crate) async fn verify_empty_restore_target(connection: &Connection) -> Result<()> {
    require_owned_role(connection).await?;
    if connection.schema().has_table("migrations").await? {
        return Err(Error::msg(
            "Restore requires an empty target database, not an initialized migration history",
        ));
    }
    verify_initial_baseline(connection).await
}

/// Inspect only the owning database and its native recorded migration progress.
pub(crate) async fn inspect(
    connection: &Connection,
    topology: &Topology,
    scope: Scope,
    allow_initial: bool,
) -> Result<migrations::Progress> {
    require_owned_role(connection).await?;
    if !connection.schema().has_table("achrix_ownership").await? {
        if !allow_initial {
            return Err(Error::msg(format!(
                "{}: database is not initialized",
                connection.name()
            )));
        }
        verify_initial_baseline(connection).await?;
        return Ok(migrations::Progress::empty(scope));
    }
    let ownership: Ownership = connection
        .query(
            "SELECT kind, identity::text AS identity FROM public.achrix_ownership WHERE singleton",
        )
        .select_one_as()
        .await?
        .ok_or_else(|| Error::msg("Database ownership record missing"))?;
    if ownership.kind != scope.kind() || ownership.identity != topology.identity(scope).to_string()
    {
        return Err(Error::msg(format!(
            "{}: database ownership does not match configured identity",
            connection.name()
        )));
    }
    let progress = migrations::progress(connection, scope).await?;
    if progress.ready() && scope == Scope::Control {
        connection.query("SELECT id, public_origin, public_base_path, management_origin, management_base_path, enabled, preview_origin FROM public.sites WHERE false")
            .select().await.map_err(|e| e.context("Incompatible Control catalog"))?;
    }
    Ok(progress)
}

/// True means the matching owned database also has current native history.
pub async fn verify(
    connection: &Connection,
    topology: &Topology,
    scope: Scope,
    allow_initial: bool,
) -> Result<bool> {
    Ok(inspect(connection, topology, scope, allow_initial)
        .await?
        .ready())
}

pub async fn verify_ready(topology: &Topology, scope: Scope) -> Result<()> {
    let connection = db::connection(&scope.connection_name())?;
    if !verify(&connection, topology, scope, false).await? {
        return Err(Error::msg(format!(
            "{}: incomplete migration state; explicit forward migration required",
            connection.name()
        )));
    }
    Ok(())
}
