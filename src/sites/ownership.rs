// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{
        DatabaseTarget, PoolPlacement, SchemaKind, Scope, Topology, database_connection, parse_id,
    },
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
    instance: String,
    placement: Option<String>,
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

macro_rules! owned_role_case {
    () => {
        "CASE WHEN (SELECT pg_get_userbyid(datdba) = current_user AND NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) FROM pg_database WHERE datname = current_database()) IS NOT TRUE THEN 'role' WHEN (current_schema() = 'public') IS NOT TRUE THEN 'schema' ELSE 'ok' END"
    };
}

pub(crate) async fn require_owned_role(connection: &Connection) -> Result<()> {
    let state = connection
        .query(concat!("SELECT ", owned_role_case!()))
        .scalar::<String>()
        .await?;
    validate_owned_role(connection, state.as_deref())
}

fn validate_owned_role(connection: &Connection, state: Option<&str>) -> Result<()> {
    match state {
        Some("ok") => Ok(()),
        Some("schema") => Err(Error::msg(format!(
            "{}: expected the configured public schema",
            connection.name()
        ))),
        _ => Err(Error::msg(format!(
            "{}: expected independent non-superuser database owner",
            connection.name()
        ))),
    }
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

/// Destination-local receipt, owned by the exact logical enrollment.
/// A pool is not an operation identity: independent restored sites must
/// never overwrite one another's durable database/verification outcome.
#[derive(Clone, Debug, Eq, PartialEq, db::FromRow)]
pub(crate) struct RestoreReceipt {
    pub sha256: String,
    pub verified: bool,
    pub session_idle_minutes: Option<i32>,
}

pub(crate) async fn restore_receipt(
    connection: &Connection,
    site: uuid::Uuid,
) -> Result<Option<RestoreReceipt>> {
    if !connection.schema().has_table("site_enrollments").await? {
        return Ok(None);
    }
    let key = site.to_string();
    db::query!(connection,
        "SELECT restore_sha256 AS sha256, restore_verified AS verified, restore_session_idle_minutes AS session_idle_minutes FROM public.site_enrollments WHERE site_id={key}::uuid AND restore_sha256 IS NOT NULL")
        .select_one_as().await
}

/// Do not let ordinary initial registration claim an empty publication root
/// after an interrupted independent restore. The exact verified restore
/// must finish before registration can own ingress.
pub(crate) async fn verified_restore(
    topology: &Topology,
    id: uuid::Uuid,
) -> Result<Option<RestoreReceipt>> {
    let scope = Scope::Site(id);
    let connection = super::catalog::effective_owner(topology, id).await?;
    let Some(receipt) = restore_receipt(&connection, id).await? else {
        return Ok(None);
    };
    // A verified row belongs to an admitted physical owner/enrollment,
    // not merely a matching digest or a user-supplied site identity.
    verify_ready(topology, scope).await?;
    if !receipt.verified {
        return Err(Error::msg(
            "Independent restore is not verified for this installation; complete the exact restore before registering the site",
        ));
    }
    Ok(Some(receipt))
}

/// Mark verification only on the exact retained database import. Reentry
/// cannot acknowledge another site's receipt or changed archive/policy.
pub(crate) async fn confirm_restore(
    connection: &Connection,
    site: uuid::Uuid,
    database_identity: &str,
    expected: &RestoreReceipt,
) -> Result<()> {
    let key = site.to_string();
    let sha = &expected.sha256;
    let idle = expected.session_idle_minutes;
    connection.transaction(async |tx| {
        if physical_identity(connection).await? != database_identity {
            return Err(Error::msg("Restore PostgreSQL target changed before verification"));
        }
        let confirmed = db::query!(tx,
            "UPDATE public.site_enrollments SET restore_verified=true WHERE site_id={key}::uuid AND restore_sha256={sha} AND restore_session_idle_minutes IS NOT DISTINCT FROM {idle} RETURNING restore_verified")
            .scalar::<bool>().await?;
        if confirmed != Some(true) {
            return Err(Error::msg("Restore verification receipt is not confirmed; retry the exact capture"));
        }
        Ok(())
    }).await
}

pub(crate) async fn verify_restore_registration(
    topology: &Topology,
    id: uuid::Uuid,
) -> Result<Option<RestoreReceipt>> {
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
    let progress = inspect_physical(
        connection,
        topology,
        topology.database_target(scope)?,
        allow_initial,
    )
    .await?;
    if let Scope::Site(site) = scope
        && progress.initialized()
    {
        let pool = topology.site_data_pool(site)?;
        verify_selected_pool_claim(connection, topology, pool).await?;
        inspect_enrollment(
            connection,
            topology.pool_placement(pool)?,
            site,
            epoch,
            false,
        )
        .await?;
    }
    Ok(progress)
}

/// Inspect the actual physical ownership instance independently of a
/// logical site's enrollment. The native marker is never portable data.
pub(crate) async fn physical_pool_claim(
    connection: &Connection,
    topology: &Topology,
    pool: uuid::Uuid,
) -> Result<super::catalog::PoolClaim> {
    let key = pool.to_string();
    let installation = topology.identity(Scope::Control).to_string();
    let placement = topology.pool_placement(pool)?.key();
    let claim: super::catalog::PoolClaim = db::query!(connection,
        "SELECT instance_id::text AS instance, placement FROM public.achrix_ownership WHERE singleton AND kind='site' AND identity={key}::uuid AND installation_id={installation}::uuid AND placement={placement}")
        .select_one_as().await?
        .ok_or_else(|| Error::msg("Physical pool ownership or placement policy differs from configured identity"))?;
    parse_id(&claim.instance)?;
    Ok(claim)
}

async fn verify_pool_claim(
    connection: &Connection,
    topology: &Topology,
    pool: uuid::Uuid,
    retained: Option<&super::catalog::PoolClaim>,
) -> Result<()> {
    let actual = physical_pool_claim(connection, topology, pool).await?;
    if retained.is_some_and(|claim| claim != &actual) {
        return Err(Error::msg(
            "Physical pool ownership instance differs from retained Control claim",
        ));
    }
    Ok(())
}

async fn retained_pool_claim(
    topology: &Topology,
    pool: uuid::Uuid,
) -> Result<Option<super::catalog::PoolClaim>> {
    let control = db::connection("control")?;
    // Guided first-use can inspect an untouched Control database.
    if !control.schema().has_table("site_data_pools").await? {
        return Ok(None);
    }
    let retained = super::catalog::pool_claim_on(&control, pool).await?;
    if let Some(claim) = &retained {
        claim.verify_policy(topology, pool)?;
    }
    Ok(retained)
}

async fn verify_selected_pool_claim(
    connection: &Connection,
    topology: &Topology,
    pool: uuid::Uuid,
) -> Result<()> {
    let retained = retained_pool_claim(topology, pool).await?;
    verify_pool_claim(connection, topology, pool, retained.as_ref()).await
}

/// Inspect the selected site's enrollment separately from pool schema.
/// A shared pool may contain other sites, even before this site's first
/// enrollment. A dedicated pool may only contain the exact selected site.
pub(crate) async fn inspect_site_preparation(
    connection: &Connection,
    topology: &Topology,
    site: uuid::Uuid,
    registered: bool,
    allow_initial: bool,
    epoch: i64,
) -> Result<(migrations::Progress, bool)> {
    require_owned_role(connection).await?;
    let pool = topology.site_data_pool(site)?;
    let retained = retained_pool_claim(topology, pool).await?;
    let progress = inspect_physical(
        connection,
        topology,
        DatabaseTarget::SitePool(pool),
        allow_initial && !registered && retained.is_none(),
    )
    .await?;
    let enrolled = if progress.initialized() {
        verify_pool_claim(connection, topology, pool, retained.as_ref()).await?;
        inspect_enrollment(
            connection,
            topology.pool_placement(pool)?,
            site,
            epoch,
            !registered,
        )
        .await?
    } else {
        false
    };
    Ok((progress, enrolled))
}

async fn inspect_enrollment(
    connection: &Connection,
    placement: PoolPlacement,
    site: uuid::Uuid,
    epoch: i64,
    allow_unenrolled: bool,
) -> Result<bool> {
    let site = site.to_string();
    let shared = placement == PoolPlacement::Shared;
    let state: String = db::query!(connection,
        "SELECT CASE WHEN NOT {shared} AND EXISTS(SELECT 1 FROM public.site_enrollments WHERE site_id<>{site}::uuid) THEN 'mismatch' WHEN EXISTS(SELECT 1 FROM public.site_enrollments WHERE site_id={site}::uuid AND placement_epoch={epoch} AND fenced_by_move IS NULL) THEN 'exact' WHEN NOT EXISTS(SELECT 1 FROM public.site_enrollments WHERE site_id={site}::uuid) THEN 'empty' ELSE 'mismatch' END")
        .scalar().await?.ok_or_else(|| Error::msg("Cannot observe physical site enrollment"))?;
    match state.as_str() {
        "exact" => Ok(true),
        "empty" if allow_unenrolled => Ok(false),
        _ => Err(Error::msg(
            "Physical site enrollment does not match the selected site and placement epoch",
        )),
    }
}

/// Initialize the logical enrollment and its singleton domain rows in one
/// native transaction. The caller holds the Control registration claim
/// gate. The physical owner row serializes independently configured
/// preparations targeting this same pool. Exact reentry never repairs or
/// replaces existing domain state.
pub(crate) async fn enroll_initial(
    topology: &Topology,
    site: uuid::Uuid,
    epoch: i64,
    reviewed_restore: Option<&RestoreReceipt>,
) -> Result<()> {
    let connection = database_connection(Scope::Site(site))?;
    connection.transaction(async |tx| {
        tx.query("SELECT singleton FROM public.achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing physical pool ownership"))?;
        let (progress, enrolled) = inspect_site_preparation(&connection, topology, site, false, false, epoch).await?;
        if !progress.ready() {
            return Err(Error::msg("Incomplete migration state; initialize the physical pool first"));
        }
        // A cancelled native import can outlive the outer Control
        // transaction. Reobserve its receipt under the physical gate
        // before any filesystem claim or singleton creation.
        let current = restore_receipt(&connection, site).await?;
        if current.as_ref() != reviewed_restore || current.as_ref().is_some_and(|receipt| !receipt.verified) {
            return Err(Error::msg("Independent restore is not verified for registration or its receipt changed; complete the exact restore before registering the site"));
        }
        if reviewed_restore.is_some() {
            super::private_root::verify(topology, site)?;
            super::private_root::verify_publication(topology, site)?;
        }
        super::private_root::initialize(topology, site)?;
        crate::media::placement::prepare_namespace(topology, site, true).await?;
        super::private_root::initialize_publication(topology, site)?;
        if enrolled { return Ok(()); }
        let key = site.to_string();
        db::query!(tx, "INSERT INTO public.site_enrollments(site_id,placement_epoch) VALUES ({key}::uuid,{epoch})").insert().await?;
        db::query!(tx, "SELECT set_config('achrix.site_id',{key},true)").scalar::<String>().await?;
        // RLS/FORCE RLS remain active for the protected owner. Seed only
        // this newly enrolled site's owning singleton relations.
        tx.query("INSERT INTO public.account_identity DEFAULT VALUES").insert().await?;
        tx.query("INSERT INTO public.publication_state DEFAULT VALUES").insert().await?;
        tx.query("INSERT INTO public.public_settings_state DEFAULT VALUES").insert().await?;
        tx.query("INSERT INTO public.theme_state DEFAULT VALUES").insert().await?;
        Ok(())
    }).await
}

/// Inspect the physical target independently of logical site creation.
/// Every retained site claim must have the exact physical enrollment.
/// Prepared, unregistered sites may coexist in a shared pool, but may
/// not conflict with a committed placement or an unrelated pool instance.
pub(crate) async fn inspect_pool_migration(
    connection: &Connection,
    control: &Connection,
    topology: &Topology,
    pool: uuid::Uuid,
    control_catalog: bool,
    allow_initial: bool,
) -> Result<migrations::Progress> {
    require_owned_role(connection).await?;
    let placement = topology.pool_placement(pool)?;
    let (retained, claims) = if control_catalog {
        (
            super::catalog::pool_claim_on(control, pool).await?,
            super::catalog::pool_claims_on(control, pool).await?,
        )
    } else {
        (None, Vec::new())
    };
    if let Some(claim) = &retained {
        claim.verify_policy(topology, pool)?;
    }
    if control_catalog {
        let key = pool.to_string();
        if db::query!(control, "SELECT EXISTS(SELECT 1 FROM public.site_placement_moves WHERE NOT committed AND (source_pool_id={key}::uuid OR target_pool_id={key}::uuid))").scalar::<bool>().await? == Some(true) {
            return Err(Error::msg("Site data placement move is pending in this pool; resume the exact move before migration"));
        }
    }
    if placement == PoolPlacement::Dedicated && claims.len() > 1 {
        return Err(Error::msg(
            "Dedicated data pool has competing retained Control assignments",
        ));
    }
    let progress = inspect_physical(
        connection,
        topology,
        DatabaseTarget::SitePool(pool),
        allow_initial && retained.is_none() && claims.is_empty(),
    )
    .await?;
    if !progress.initialized() {
        return Ok(progress);
    }
    verify_pool_claim(connection, topology, pool, retained.as_ref()).await?;
    let rows = connection
        .query(
            "SELECT site_id::text AS site, placement_epoch AS epoch, fenced_by_move::text AS fenced FROM public.site_enrollments",
        )
        .select()
        .await?;
    if placement == PoolPlacement::Dedicated && rows.len() > 1 {
        return Err(Error::msg(
            "Physical site enrollment does not match the selected dedicated pool",
        ));
    }
    let mut enrollments = std::collections::BTreeMap::new();
    for row in rows {
        enrollments.insert(
            parse_id(&row.try_get::<String>("site")?)?,
            (
                row.try_get::<i64>("epoch")?,
                row.try_get::<Option<String>>("fenced")?,
            ),
        );
    }
    for claim in claims {
        let site = claim.site_id()?;
        claim.verify_binding(topology, site)?;
        if enrollments.remove(&site) != Some((claim.epoch, None)) {
            return Err(Error::msg(
                "Physical site enrollment does not match the selected site and placement epoch",
            ));
        }
    }
    for (site, (epoch, fenced)) in enrollments {
        if let Some(operation) = fenced {
            let site_key = site.to_string();
            let pool_key = pool.to_string();
            let physical = physical_pool_claim(connection, topology, pool).await?;
            let instance = physical.instance;
            if control_catalog && db::query!(control,
                "SELECT EXISTS(SELECT 1 FROM public.site_placement_moves WHERE operation_id={operation}::uuid AND site_id={site_key}::uuid AND source_pool_id={pool_key}::uuid AND source_instance_id={instance}::uuid AND source_epoch={epoch} AND committed)")
                .scalar::<bool>().await? == Some(true) {
                continue;
            }
            return Err(Error::msg(
                "Retained physical source fence has no exact committed placement move",
            ));
        }
        if topology.site_data_pool(site).ok() != Some(pool) || epoch != INITIAL_PLACEMENT_EPOCH {
            return Err(Error::msg(
                "Physical site enrollment does not match the selected pool",
            ));
        }
        if control_catalog
            && super::catalog::data_placement_on(control, topology, site)
                .await?
                .is_some()
        {
            return Err(Error::msg(
                "Prepared physical site enrollment conflicts with retained Control placement",
            ));
        }
    }
    Ok(progress)
}

pub(crate) async fn inspect_physical(
    connection: &Connection,
    topology: &Topology,
    target: DatabaseTarget,
    allow_initial: bool,
) -> Result<migrations::Progress> {
    if !connection.schema().has_table("achrix_ownership").await? {
        if !allow_initial {
            return Err(Error::msg(format!(
                "{}: database is not initialized",
                connection.name()
            )));
        }
        verify_initial_baseline(connection).await?;
        return Ok(migrations::Progress::empty(target.schema()));
    }
    verify_ownership(connection, topology, target).await?;
    let progress = migrations::progress(connection, target.schema()).await?;
    if progress.initialized() && target == DatabaseTarget::Control {
        migrations::inspect_control_catalog(connection).await?;
    }
    Ok(progress)
}

async fn verify_ownership(
    connection: &Connection,
    topology: &Topology,
    target: DatabaseTarget,
) -> Result<()> {
    let ownership: Ownership = connection
        .query(
            "SELECT kind, identity::text AS identity, installation_id::text AS installation, instance_id::text AS instance, placement FROM public.achrix_ownership WHERE singleton",
        )
        .select_one_as()
        .await?
        .ok_or_else(|| Error::msg("Database ownership record missing"))?;
    let expected_placement = match target {
        DatabaseTarget::Control => None,
        DatabaseTarget::SitePool(pool) => Some(topology.pool_placement(pool)?.key()),
    };
    parse_id(&ownership.instance)?;
    if ownership.kind != target.schema().kind()
        || ownership.identity != topology.target_identity(target)?.to_string()
        || ownership.installation != topology.identity(Scope::Control).to_string()
        || ownership.placement.as_deref() != expected_placement
    {
        return Err(Error::msg(format!(
            "{}: database ownership does not match configured identity",
            connection.name()
        )));
    }
    Ok(())
}

#[derive(db::FromRow)]
struct ControlReadiness {
    role: String,
    ownership_table: bool,
    migrations_table: bool,
}

/// Runtime Control is never an initial database. Match the framework's
/// unqualified, quoted to_regclass lookup and table/partitioned-table kinds.
async fn require_control_ready(connection: &Connection, topology: &Topology) -> Result<()> {
    let observed: ControlReadiness = connection.query(concat!(r#"
        SELECT "#, owned_role_case!(), r#" AS role,
            EXISTS(SELECT 1 FROM pg_class WHERE oid=to_regclass('"achrix_ownership"') AND relkind IN ('r', 'p')) AS ownership_table,
            EXISTS(SELECT 1 FROM pg_class WHERE oid=to_regclass('"migrations"') AND relkind IN ('r', 'p')) AS migrations_table
    "#)).select_one_as().await?.ok_or_else(|| Error::msg("Cannot observe Control readiness"))?;
    validate_owned_role(connection, Some(&observed.role))?;
    if !observed.ownership_table {
        return Err(Error::msg(format!(
            "{}: database is not initialized",
            connection.name()
        )));
    }
    verify_ownership(connection, topology, DatabaseTarget::Control).await?;
    if !observed.migrations_table {
        return Err(migrations::incompatible(connection));
    }
    migrations::require_current_control_catalog(connection).await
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
/// The effective pool, epoch and native instance form one admission
/// observation. A previous topology proposal is never a runtime target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Admission {
    pool: uuid::Uuid,
    epoch: i64,
    instance: String,
}

impl Admission {
    fn from_placement(placement: super::catalog::DataPlacement) -> Result<Self> {
        Ok(Self {
            pool: placement.pool_id()?,
            epoch: placement.epoch,
            instance: placement.instance,
        })
    }
}

pub(crate) async fn registered_target(
    topology: &Topology,
    site: uuid::Uuid,
) -> Result<(Connection, Admission)> {
    let placement = super::catalog::registered_data_placement(topology, site)
        .await?
        .ok_or_else(|| laravel::abort(404))?;
    let admission = Admission::from_placement(placement)?;
    let connection = topology.pool_runtime_connection(admission.pool)?;
    Ok((connection, admission))
}

pub(crate) async fn protected_admission(
    topology: &Topology,
    connection: &Connection,
    site: uuid::Uuid,
    pool: uuid::Uuid,
) -> Result<Admission> {
    let control = db::connection("control")?;
    if control.schema().has_table("sites").await? {
        if let Some(placement) = super::catalog::data_placement_on(&control, topology, site).await?
        {
            let admission = Admission::from_placement(placement)?;
            if admission.pool != pool {
                return Err(Error::msg(
                    "Effective site placement changed during admission",
                ));
            }
            return Ok(admission);
        }
        if let Some(claim) = super::catalog::pool_claim_on(&control, pool).await? {
            claim.verify_policy(topology, pool)?;
            return Ok(Admission {
                pool,
                epoch: INITIAL_PLACEMENT_EPOCH,
                instance: claim.instance,
            });
        }
    }
    let claim = physical_pool_claim(connection, topology, pool).await?;
    Ok(Admission {
        pool,
        epoch: INITIAL_PLACEMENT_EPOCH,
        instance: claim.instance,
    })
}

pub async fn verify_ready(topology: &Topology, scope: Scope) -> Result<()> {
    match scope {
        Scope::Site(site) => {
            let placement = super::catalog::data_placement(topology, site).await?;
            let pool = match &placement {
                Some(placement) => placement.pool_id()?,
                None => topology.site_data_pool(site)?,
            };
            let resolved = topology.bound_to_pool(site, pool)?;
            let epoch = placement.map_or(INITIAL_PLACEMENT_EPOCH, |placement| placement.epoch);
            let connection = resolved.connection(scope)?;
            require_ready(&connection, &resolved, scope, epoch).await
        }
        Scope::Control => require_control_ready(&database_connection(scope)?, topology).await,
    }
}

pub(crate) async fn verify_runtime_profile(topology: &Topology, site: uuid::Uuid) -> Result<()> {
    let pool = super::catalog::effective_pool(topology, site).await?;
    let owner = topology.target_connection(DatabaseTarget::SitePool(pool))?;
    super::runtime::verify_pool_profile(topology, pool, &owner).await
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
            "{}: database is not initialized; explicit native initialization required",
            connection.name()
        )));
    }
    Ok(())
}

/// Admit on the backend that will execute the operation. Control placement
/// was observed immediately before the native transaction; do not acquire
/// or validate a different pooled backend first. Protected lifecycle may
/// observe an unregistered target, ordinary domain operations may not.
pub(crate) async fn admit_site(
    tx: &mut db::Transaction<'_>,
    connection: &Connection,
    site: uuid::Uuid,
    mutation: bool,
    lifecycle: bool,
    registered_placement: Option<Admission>,
) -> Result<()> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let expected =
        registered_placement.ok_or_else(|| Error::msg("Missing site admission target"))?;
    let pool_id = expected.pool;
    let pool = pool_id.to_string();
    let policy = topology.pool_placement(pool_id)?.key();
    let installation = topology.identity(Scope::Control).to_string();
    let key = site.to_string();
    let current = tx
        .query("SELECT nullif(current_setting('achrix.site_id',true),'')")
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
    if tx.level() != 1 && current.is_none() {
        return Err(Error::msg(
            "Nested tenant operation requires the same admitted outer transaction",
        ));
    }
    // The protected lifecycle has independently inspected its selected
    // owner/history. A runtime operation must verify effective role and
    // native history on the very same backend, including nested calls.
    if !lifecycle {
        super::runtime::verify(connection).await?;
        migrations::require_current(connection, SchemaKind::Site).await?;
    }
    let offline = lifecycle
        && config
            .get::<crate::lifecycle::OfflineMaintenance>()
            .is_some();
    let lifecycle_read = lifecycle && !mutation;
    let observe_placement = async || -> Result<Admission> {
        if offline || lifecycle_read {
            protected_admission(topology, connection, site, pool_id).await
        } else {
            let placement = super::catalog::registered_data_placement(topology, site)
                .await?
                .ok_or_else(|| laravel::abort(404))?;
            Admission::from_placement(placement)
        }
    };
    let epoch = expected.epoch;
    let instance = &expected.instance;
    // Hold the exact enrollment fence until transaction completion, for
    // reads as well as mutations. The native routine serializes writers
    // without excluding ordinary readers; a cutover takes FOR UPDATE.
    let admitted = db::query!(tx, "SELECT public.achrix_lock_site({key}::uuid,{pool}::uuid,{installation}::uuid,{instance}::uuid,{policy},{epoch},{mutation})")
        .scalar::<bool>().await?;
    if admitted != Some(true) {
        return Err(Error::msg(
            "Physical site enrollment does not match the selected site and placement epoch",
        ));
    }
    // Reobserve committed authority after acquiring the physical fence.
    // Protected reads may inspect an unregistered lifecycle destination;
    // ordinary reads and writes must still address an enabled assignment.
    let placement = observe_placement().await?;
    if placement != expected {
        return Err(Error::msg(
            "Effective site placement changed during admission",
        ));
    }
    if current.is_some() {
        return Ok(());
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
