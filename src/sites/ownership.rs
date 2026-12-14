// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{Scope, Topology, database_connection},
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
    installation: String,
}

pub(crate) const INITIAL_PLACEMENT_EPOCH: i64 = 1;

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
    let connection = database_connection(scope)?;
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
    let connection = super::data::Data::lifecycle(id)?;
    // A round-trip transfer can retain a historical link to this very
    // installation. Ordinary admission would interpret it as current
    // authority. Keep provenance intact but do not admit such a link
    // through initial registration without explicit reconciliation.
    let installation = topology.identity(Scope::Control).to_string();
    let returning: bool = connection
        .read(async |connection| {
            Ok(db::query!(
        connection,
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE shared_installation_id={installation}::uuid)"
    )
    .scalar()
    .await?
    .unwrap_or(false))
        })
        .await?;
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
    inspect_at_epoch(
        connection,
        topology,
        scope,
        allow_initial,
        INITIAL_PLACEMENT_EPOCH,
    )
    .await
}

pub(crate) async fn inspect_at_epoch(
    connection: &Connection,
    topology: &Topology,
    scope: Scope,
    allow_initial: bool,
    epoch: i64,
) -> Result<migrations::Progress> {
    require_owned_role(connection).await?;
    inspect_physical(connection, topology, scope, allow_initial, epoch).await
}

async fn inspect_physical(
    connection: &Connection,
    topology: &Topology,
    scope: Scope,
    allow_initial: bool,
    epoch: i64,
) -> Result<migrations::Progress> {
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
            "SELECT kind, identity::text AS identity, installation_id::text AS installation FROM public.achrix_ownership WHERE singleton",
        )
        .select_one_as()
        .await?
        .ok_or_else(|| Error::msg("Database ownership record missing"))?;
    if ownership.kind != scope.kind()
        || ownership.identity != topology.database_identity(scope)?.to_string()
        || ownership.installation != topology.identity(Scope::Control).to_string()
    {
        return Err(Error::msg(format!(
            "{}: database ownership does not match configured identity",
            connection.name()
        )));
    }
    if let Scope::Site(site) = scope {
        let site = site.to_string();
        // Existing domain tables are dedicated, so enrollment of any
        // sibling is not safe even when the physical pool owner matches.
        let admitted = db::query!(connection, "SELECT count(*) = 1 AND coalesce(bool_and(site_id = {site}::uuid AND placement_epoch = {epoch}), false) FROM public.site_enrollments").scalar::<bool>().await?;
        if admitted != Some(true) {
            return Err(Error::msg(
                "Physical site enrollment does not match the selected site and placement epoch",
            ));
        }
    }
    let progress = migrations::progress(connection, scope).await?;
    if progress.ready() && scope == Scope::Control {
        connection.query("SELECT id, public_origin, public_base_path, management_origin, management_base_path, enabled, preview_origin, data_pool_id, data_epoch FROM public.sites WHERE false")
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

/// Ordinary runtime acquisition uses the committed Control placement and
/// current enabled state in one catalog observation. Prepared destinations
/// are available only through the protected provisioning/recovery paths.
pub(crate) async fn registered_connection(
    topology: &Topology,
    site: uuid::Uuid,
) -> Result<Connection> {
    let placement = super::catalog::registered_dedicated_placement(topology, site)
        .await?
        .ok_or_else(|| laravel::abort(404))?;
    placement.verify_binding(topology, site)?;
    if let Some(connection) = topology.runtime_connection(site)? {
        super::runtime::verify(&connection).await?;
        if !inspect_physical(
            &connection,
            topology,
            Scope::Site(site),
            false,
            placement.epoch,
        )
        .await?
        .ready()
        {
            return Err(Error::msg("Runtime target has incomplete migration state"));
        }
        return Ok(connection);
    }
    // Development checkpoint: the existing dedicated owner profile remains
    // FORCE-RLS scoped until installer role provisioning is completed.
    let connection = placement.connection(topology, site)?;
    require_ready(&connection, topology, Scope::Site(site), placement.epoch).await?;
    Ok(connection)
}

pub async fn verify_ready(topology: &Topology, scope: Scope) -> Result<()> {
    let epoch = match scope {
        Scope::Site(site) => match super::catalog::dedicated_placement(topology, site).await? {
            Some(placement) => placement.epoch,
            // Only protected provisioning and recovery use unregistered
            // targets. Ordinary accounts require a live catalog record.
            None => INITIAL_PLACEMENT_EPOCH,
        },
        Scope::Control => INITIAL_PLACEMENT_EPOCH,
    };
    let connection = database_connection(scope)?;
    require_ready(&connection, topology, scope, epoch).await
}

pub(crate) async fn verify_runtime_profile(topology: &Topology, site: uuid::Uuid) -> Result<()> {
    super::runtime::verify_profile(topology, site, &database_connection(Scope::Site(site))?).await
}

async fn require_ready(
    connection: &Connection,
    topology: &Topology,
    scope: Scope,
    epoch: i64,
) -> Result<()> {
    if !inspect_at_epoch(connection, topology, scope, false, epoch)
        .await?
        .ready()
    {
        return Err(Error::msg(format!(
            "{}: incomplete migration state; explicit forward migration required",
            connection.name()
        )));
    }
    Ok(())
}

/// The existing short account/domain mutation gate belongs to the logical
/// site, not its physical pool. Read the actual enrolled epoch while
/// holding the native row lock through transaction commit.
/// A root read owns a short native transaction. Reuse only the exact
/// context already established by the owning operation; a savepoint may
/// never change sites. Physical movement remains disabled in this package.
pub(crate) async fn admit_site_read(
    tx: &mut db::Transaction<'_>,
    site: uuid::Uuid,
    lifecycle: bool,
) -> Result<()> {
    admit_site(tx, site, false, lifecycle).await
}

pub(crate) async fn lock_site_mutation(
    tx: &mut db::Transaction<'_>,
    site: uuid::Uuid,
) -> Result<()> {
    admit_site(
        tx,
        site,
        true,
        laravel::config()
            .get::<crate::lifecycle::OfflineMaintenance>()
            .is_some(),
    )
    .await
}

async fn admit_site(
    tx: &mut db::Transaction<'_>,
    site: uuid::Uuid,
    mutation: bool,
    lifecycle: bool,
) -> Result<()> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let pool = topology.site_data_pool(site)?.to_string();
    let installation = topology.identity(Scope::Control).to_string();
    let key = site.to_string();
    let current = tx
        .query("SELECT public.achrix_current_site()::text")
        .scalar::<Option<String>>()
        .await?
        .flatten();
    if tx.level() == 1 && current.is_some() {
        return Err(Error::msg(
            "Root site operation must not inherit a tenant context",
        ));
    }
    if current.as_deref().is_some_and(|current| current != key) {
        return Err(Error::msg(
            "Cannot change tenant within an admitted transaction",
        ));
    }
    if tx.level() != 1 {
        if current.is_none() {
            return Err(Error::msg(
                "Nested tenant operation requires the same admitted outer transaction",
            ));
        }
        // Native joins share the admitted backend. A nested mutation still
        // needs the exclusive owning gate; a nested read uses the held scope.
        if !mutation {
            return Ok(());
        }
    }
    let expected = if lifecycle {
        let control = db::connection("control")?;
        if config.get::<crate::lifecycle::SetupContext>().is_some()
            && !control.schema().has_table("sites").await?
        {
            INITIAL_PLACEMENT_EPOCH
        } else {
            super::catalog::dedicated_placement_on(&control, topology, site)
                .await?
                .map_or(INITIAL_PLACEMENT_EPOCH, |placement| placement.epoch)
        }
    } else {
        super::catalog::registered_dedicated_placement(topology, site)
            .await?
            .ok_or_else(|| laravel::abort(404))?
            .epoch
    };
    // Reobserve the physical owner and enrollment on this very backend.
    // Read admission never takes a mutation lock merely for a read. A
    // future shared cutover must drain admitted reads as well as writers.
    let epoch = if mutation {
        db::query!(tx, "SELECT public.achrix_lock_site({key}::uuid,{pool}::uuid,{installation}::uuid,{expected})").scalar::<bool>().await?.filter(|admitted|*admitted).map(|_|expected)
    } else {
        db::query!(tx, "SELECT e.placement_epoch FROM public.site_enrollments e JOIN public.achrix_ownership o ON o.singleton WHERE e.site_id={key}::uuid AND o.kind='site' AND o.identity={pool}::uuid AND o.installation_id={installation}::uuid AND NOT EXISTS (SELECT 1 FROM public.site_enrollments sibling WHERE sibling.site_id<>e.site_id)").scalar::<i64>().await?
    };
    if epoch != Some(expected) {
        return Err(Error::msg(
            "Physical site enrollment does not match the selected site and placement epoch",
        ));
    }
    // For a writer, the catalog is observed again after waiting on the
    // owning gate; an earlier observation is never a retained write grant.
    if mutation {
        let placement = if lifecycle {
            super::catalog::dedicated_placement(topology, site)
                .await?
                .map_or(INITIAL_PLACEMENT_EPOCH, |p| p.epoch)
        } else {
            super::catalog::registered_dedicated_placement(topology, site)
                .await?
                .ok_or_else(|| laravel::abort(404))?
                .epoch
        };
        if placement != expected {
            return Err(Error::msg(
                "Effective site placement changed during admission",
            ));
        }
    }
    let observed = db::query!(tx, "SELECT set_config('achrix.site_id',{key},true)")
        .scalar::<String>()
        .await?;
    if observed.as_deref() != Some(key.as_str()) {
        return Err(Error::msg(
            "Cannot establish transaction-local site context",
        ));
    }
    Ok(())
}
