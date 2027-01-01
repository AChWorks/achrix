// SPDX-License-Identifier: MPL-2.0
use super::binding::Binding;
use crate::config::topology::{DatabaseTarget, PoolPlacement, Scope, Topology, parse_id};
use laravel::{Error, Result, db};

#[derive(Clone, PartialEq, Eq, db::FromRow)]
pub struct Site {
    pub id: String,
    pub public_origin: String,
    pub public_base_path: String,
    pub management_origin: String,
    pub management_base_path: String,
    pub enabled: bool,
    pub availability_pending: Option<bool>,
    pub preview_origin: Option<String>,
}

impl Site {
    pub fn public_binding(&self) -> Result<Binding> {
        Binding::from_parts(&self.public_origin, &self.public_base_path)
    }
    pub fn management_binding(&self) -> Result<Binding> {
        Binding::from_parts(&self.management_origin, &self.management_base_path)
    }

    pub fn preview_binding(&self) -> Result<Option<Binding>> {
        self.preview_origin
            .as_deref()
            .map(|origin| Binding::from_parts(origin, "/"))
            .transpose()
    }
    pub(crate) fn matches(&self, public: &Binding, management: &Binding) -> Result<bool> {
        Ok(self.public_binding()? == *public && self.management_binding()? == *management)
    }
}

pub(crate) async fn publication_zone(conn: &db::Connection, site: &str) -> Result<String> {
    db::query!(
        conn,
        "SELECT publication_zone FROM sites WHERE id={site}::uuid AND enabled"
    )
    .scalar::<String>()
    .await?
    .ok_or_else(|| laravel::abort(404))
}

fn conflict() -> Error {
    Error::msg("Conflicting site binding ownership; retained binding unchanged")
}

pub(crate) fn validate_claim(
    topology: &Topology,
    id: &str,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
    others: &[Site],
) -> Result<()> {
    if preview.is_some_and(|binding| binding.base_path() != "/") {
        return Err(Error::msg("Preview binding must be a dedicated origin"));
    }
    let mut claims = others
        .iter()
        .filter(|s| s.id != id)
        .cloned()
        .collect::<Vec<_>>();
    claims.push(Site {
        id: id.to_owned(),
        public_origin: public.origin().into(),
        public_base_path: public.base_path().into(),
        management_origin: management.origin().into(),
        management_base_path: management.base_path().into(),
        enabled: true,
        availability_pending: None,
        preview_origin: preview
            .map(|binding| binding.origin().to_owned())
            .or_else(|| {
                others
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.preview_origin.clone())
            }),
    });
    validate_inventory(topology, &claims)
}

/// An isolated execution profile reserves the public and preview hostnames,
/// including across ports, paths and disabled site claims. It does not
/// impose dedicated hosts on ordinary code-free site registrations.
pub(crate) fn validate_profiles(topology: &Topology, sites: &[Site]) -> Result<()> {
    let mut counts = std::collections::HashMap::<String, usize>::new();
    let mut exclusive = Vec::new();
    if let Some(control) = topology.control_management() {
        counts.insert(control.hostname(), 1);
    }
    for site in sites {
        let public = site.public_binding()?.hostname();
        let management = site.management_binding()?.hostname();
        if let Some(preview) = site.preview_binding()? {
            let preview = preview.hostname();
            exclusive.push((public.clone(), preview.clone()));
            *counts.entry(preview).or_default() += 1;
        }
        *counts.entry(public).or_default() += 1;
        *counts.entry(management).or_default() += 1;
    }
    for (public, preview) in exclusive {
        if counts[&public] != 1 || counts[&preview] != 1 {
            return Err(Error::msg(
                "Executable Theme profile requires exclusively owned distinct public and preview hostnames, separate from all management hosts",
            ));
        }
    }
    Ok(())
}

/// Review the exact proposed registration without changing the catalog.
pub(crate) fn proposed_registration(
    topology: &Topology,
    id: &str,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
    inventory: &[Site],
) -> Result<Vec<Site>> {
    if inventory.iter().any(|site| site.id == id) {
        return Err(Error::msg("Transfer destination is already registered"));
    }
    if preview.is_some_and(|binding| binding.base_path() != "/") {
        return Err(Error::msg("Preview binding must be a dedicated origin"));
    }
    let mut proposed = inventory.to_vec();
    proposed.push(Site {
        id: id.to_owned(),
        public_origin: public.origin().into(),
        public_base_path: public.base_path().into(),
        management_origin: management.origin().into(),
        management_base_path: management.base_path().into(),
        preview_origin: preview.map(|binding| binding.origin().into()),
        enabled: true,
        availability_pending: None,
    });
    validate_inventory(topology, &proposed)?;
    Ok(proposed)
}

/// The Control catalog binds a configured pool to one actual physical
/// ownership instance. An independently initialized database with the same
/// configured UUID is not the same target.
#[derive(Clone, Debug, Eq, PartialEq, db::FromRow)]
pub(crate) struct PoolClaim {
    pub instance: String,
    pub placement: String,
}

impl PoolClaim {
    pub(crate) fn verify_policy(&self, topology: &Topology, pool: uuid::Uuid) -> Result<()> {
        if self.placement != topology.pool_placement(pool)?.key() {
            return Err(Error::msg(
                "Control retained pool placement policy differs from configured pool; retained placement unchanged",
            ));
        }
        Ok(())
    }
}

pub(crate) async fn pool_claim_on(
    connection: &db::Connection,
    pool: uuid::Uuid,
) -> Result<Option<PoolClaim>> {
    let key = pool.to_string();
    db::query!(connection,
        "SELECT instance_id::text AS instance, placement FROM public.site_data_pools WHERE id={key}::uuid")
        .select_one_as().await
}

/// Called under the same retained Control owner gate as site registration.
pub(crate) async fn claim_pool_on(
    connection: &db::Connection,
    pool: uuid::Uuid,
    physical: &PoolClaim,
) -> Result<()> {
    let key = pool.to_string();
    let instance = &physical.instance;
    let placement = &physical.placement;
    db::query!(connection,
        "INSERT INTO public.site_data_pools(id,instance_id,placement) VALUES ({key}::uuid,{instance}::uuid,{placement}) ON CONFLICT (id) DO NOTHING")
        .insert().await?;
    if pool_claim_on(connection, pool).await?.as_ref() != Some(physical) {
        return Err(Error::msg(
            "Physical pool ownership instance differs from retained Control claim",
        ));
    }
    Ok(())
}

/// Retain the physical claim before a separate native enrollment/import
/// transaction can commit. This reservation is deliberately independent of
/// logical registration: a lost response must not free a pool UUID for a
/// different physical database containing unrelated state.
pub(crate) async fn retain_prepared_pool(
    topology: &Topology,
    site: uuid::Uuid,
    owner: &db::Connection,
    expected_epoch: Option<i64>,
    control_actor: Option<&crate::accounts::Principal>,
) -> Result<()> {
    let control = db::connection("control")?;
    let pool = topology.site_data_pool(site)?;
    control
        .transaction(async |tx| {
            tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE")
                .scalar::<bool>()
                .await?
                .ok_or_else(|| Error::msg("Missing Control ownership"))?;
            if let Some(actor) = control_actor {
                crate::admin::onboarding::authorize(actor).await?;
            }
            verify_pool_available(&control, topology, pool, site).await?;
            let current = data_placement_on(&control, topology, site).await?;
            if current.as_ref().map(|p| p.epoch) != expected_epoch {
                return Err(Error::msg(
                    "Control effective data placement changed before retaining pool; review again",
                ));
            }
            let epoch = expected_epoch.unwrap_or(super::ownership::INITIAL_PLACEMENT_EPOCH);
            let (progress, _) = super::ownership::inspect_site_preparation(
                owner,
                topology,
                site,
                current.is_some(),
                false,
                epoch,
            )
            .await?;
            if !progress.ready() {
                return Err(Error::msg(
                    "Incomplete migration state; initialize the physical pool first",
                ));
            }
            let physical = super::ownership::physical_pool_claim(owner, topology, pool).await?;
            claim_pool_on(&control, pool, &physical).await
        })
        .await
}

/// Reobserve the durable reservation under the Control gate before effects.
pub(crate) async fn verify_retained_pool_on(
    control: &db::Connection,
    pool: uuid::Uuid,
    physical: &PoolClaim,
) -> Result<()> {
    if pool_claim_on(control, pool).await?.as_ref() != Some(physical) {
        return Err(Error::msg(
            "Physical pool ownership instance differs from retained Control claim",
        ));
    }
    Ok(())
}

/// Effective site placement belongs to Control; a protected host mapping
/// proposes a target but cannot silently move a site.
#[derive(Clone, Debug, Eq, PartialEq, db::FromRow)]
pub(crate) struct DataPlacement {
    site: String,
    pool: String,
    initial_pool: String,
    pub epoch: i64,
    enabled: bool,
    pub instance: String,
    placement: String,
    moving: bool,
}

impl DataPlacement {
    pub(crate) fn verify_binding(&self, topology: &Topology, site: uuid::Uuid) -> Result<()> {
        let pool = topology.site_data_pool(site)?;
        if self.pool != pool.to_string() && self.initial_pool != pool.to_string() {
            return Err(Error::msg(
                "Control effective data placement differs from configured binding; retained placement unchanged",
            ));
        }
        if self.placement != topology.pool_placement(self.pool_id()?)?.key() {
            return Err(Error::msg(
                "Control retained pool placement policy differs from configured pool; retained placement unchanged",
            ));
        }
        Ok(())
    }

    pub(crate) fn pool_id(&self) -> Result<uuid::Uuid> {
        parse_id(&self.pool)
    }

    pub(crate) fn site_id(&self) -> Result<uuid::Uuid> {
        parse_id(&self.site)
    }
}

/// A configuration's initial pool proposal is not the current assignment.
/// The first committed move establishes its retained provenance; a new
/// arbitrary binding still cannot silently redirect an existing site.
const PLACEMENT_COLUMNS: &str = "s.id::text AS site, s.data_pool_id::text AS pool, s.data_epoch AS epoch, s.enabled, p.instance_id::text AS instance, p.placement, coalesce((SELECT m.source_pool_id FROM public.site_placement_moves m WHERE m.site_id=s.id AND m.committed AND m.source_pool_id<>m.target_pool_id ORDER BY m.source_epoch LIMIT 1),s.data_pool_id)::text AS initial_pool, EXISTS(SELECT 1 FROM public.site_placement_moves m WHERE m.site_id=s.id AND NOT m.committed) AS moving";

pub(crate) async fn pool_claims_on(
    connection: &db::Connection,
    pool: uuid::Uuid,
) -> Result<Vec<DataPlacement>> {
    connection.query(db::AssertSqlSafe(format!(
        "SELECT {PLACEMENT_COLUMNS} FROM public.sites s JOIN public.site_data_pools p ON p.id=s.data_pool_id WHERE s.data_pool_id=$1::uuid"
    ))).bind(pool.to_string()).select_as().await
}

pub(crate) async fn data_placement(
    topology: &Topology,
    site: uuid::Uuid,
) -> Result<Option<DataPlacement>> {
    data_placement_on(&db::connection("control")?, topology, site).await
}

pub(crate) async fn data_placement_on(
    connection: &db::Connection,
    topology: &Topology,
    site: uuid::Uuid,
) -> Result<Option<DataPlacement>> {
    observe_data_placement(connection, topology, site, false, false).await
}

pub(crate) async fn registered_data_placement(
    topology: &Topology,
    site: uuid::Uuid,
) -> Result<Option<DataPlacement>> {
    observe_data_placement(&db::connection("control")?, topology, site, true, false).await
}

/// Only the owning protected move may observe a pending assignment.
pub(crate) async fn move_placement_on(
    connection: &db::Connection,
    topology: &Topology,
    site: uuid::Uuid,
) -> Result<DataPlacement> {
    observe_data_placement(connection, topology, site, false, true)
        .await?
        .ok_or_else(|| Error::msg("Site is not registered"))
}

async fn observe_data_placement(
    connection: &db::Connection,
    topology: &Topology,
    site: uuid::Uuid,
    registered_only: bool,
    moving_allowed: bool,
) -> Result<Option<DataPlacement>> {
    let configured = topology.site_data_pool(site);
    let pool = configured.as_ref().ok().map(ToString::to_string);
    let key = site.to_string();
    let mut claims: Vec<DataPlacement> = connection.query(db::AssertSqlSafe(format!(
        "WITH selected AS (SELECT coalesce((SELECT data_pool_id FROM public.sites WHERE id=$1::uuid),$2::uuid) AS pool) SELECT {PLACEMENT_COLUMNS} FROM public.sites s JOIN public.site_data_pools p ON p.id=s.data_pool_id WHERE s.id=$1::uuid OR (p.placement='dedicated' AND s.data_pool_id=(SELECT pool FROM selected))"
    ))).bind(&key).bind(pool).select_as().await?;
    let own = claims
        .iter()
        .position(|claim| claim.site == key)
        .map(|index| claims.swap_remove(index));
    if registered_only && own.as_ref().is_none_or(|claim| !claim.enabled) {
        return Ok(None);
    }
    let pool = configured?;
    if let Some(placement) = &own {
        placement.verify_binding(topology, site)?;
        if placement.moving && !moving_allowed {
            return Err(if registered_only {
                laravel::abort_with(503, "site_maintenance_active")
            } else {
                Error::msg("Site placement move is pending; resume the exact move")
            });
        }
    }
    if let Some(claim) = claims.first() {
        return Err(Error::msg(format!(
            "Dedicated data pool {pool} is already assigned to site {}; retained placement unchanged",
            claim.site
        )));
    }
    Ok(own)
}

/// The protected lifecycle may inspect an unregistered initial binding,
/// including a partial Control installation. Registered access always
/// uses its independently observed effective pool.
pub(crate) async fn effective_pool(topology: &Topology, site: uuid::Uuid) -> Result<uuid::Uuid> {
    let control = db::connection("control")?;
    if control.schema().has_table("sites").await?
        && let Some(placement) = data_placement_on(&control, topology, site).await?
    {
        return placement.pool_id();
    }
    topology.site_data_pool(site)
}

pub(crate) async fn effective_topology(topology: &Topology, site: uuid::Uuid) -> Result<Topology> {
    topology.bound_to_pool(site, effective_pool(topology, site).await?)
}

pub(crate) async fn effective_owner(
    topology: &Topology,
    site: uuid::Uuid,
) -> Result<db::Connection> {
    topology.target_connection(DatabaseTarget::SitePool(
        effective_pool(topology, site).await?,
    ))
}

pub(crate) async fn ensure_no_pending_move(site: uuid::Uuid) -> Result<()> {
    let site = site.to_string();
    if db::query!(db::connection("control")?,
        "SELECT EXISTS(SELECT 1 FROM public.site_placement_moves WHERE site_id={site}::uuid AND NOT committed)")
        .scalar::<bool>().await? == Some(true)
    {
        return Err(laravel::abort_with(503, "site_maintenance_active"));
    }
    Ok(())
}

/// A dedicated target reservation competes with initial enrollment under
/// the same short Control ownership gate.
pub(crate) async fn verify_pool_available(
    connection: &db::Connection,
    topology: &Topology,
    pool: uuid::Uuid,
    site: uuid::Uuid,
) -> Result<()> {
    if topology.pool_placement(pool)? == PoolPlacement::Dedicated {
        let pool = pool.to_string();
        let site = site.to_string();
        if db::query!(connection,
            "SELECT EXISTS(SELECT 1 FROM public.sites WHERE data_pool_id={pool}::uuid AND id<>{site}::uuid UNION ALL SELECT 1 FROM public.site_placement_moves WHERE target_pool_id={pool}::uuid AND site_id<>{site}::uuid AND NOT committed)")
            .scalar::<bool>().await? == Some(true)
        {
            return Err(Error::msg("Dedicated data pool is assigned or reserved to another site"));
        }
    }
    Ok(())
}

pub(crate) async fn all() -> Result<Vec<Site>> {
    db::connection("control")?.query("SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled, availability_pending, preview_origin FROM sites ORDER BY id").select_as().await
}

// Host-lifecycle registration only; not a site-user authorization or login
// operation. An exact retry reconciles ownership without changing retained
// state. Serialize competing claims in the Control owner transaction.
pub async fn register(
    topology: &Topology,
    site_id: &str,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
) -> Result<()> {
    register_checked(
        topology,
        site_id,
        public,
        management,
        preview,
        Registration::Operator,
    )
    .await
}

pub(crate) enum Registration<'a> {
    Operator,
    Control(&'a crate::accounts::Principal),
    ManagedDomain,
}

// The direct adapter serves the entire hostname. Even disabled sites and
// distinct paths or ports retain ownership. Ordinary prepared registrations
// continue to use the existing path-aware rules.
pub(crate) fn validate_domain_claim(
    topology: &Topology,
    id: &str,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
    sites: &[Site],
) -> Result<()> {
    let bindings = [Some(public), Some(management), preview];
    let mut hosts = std::collections::BTreeSet::new();
    for binding in bindings.into_iter().flatten() {
        let host = binding.hostname();
        if binding.origin() != format!("https://{host}")
            || topology
                .control_management()
                .is_some_and(|b| b.hostname() == host)
        {
            return Err(conflict());
        }
        hosts.insert(host);
    }
    // The simple profile owns one host. An isolated Theme owns three.
    // A preview must never silently substitute for a retained registration.
    if public.base_path() != "/"
        || management.base_path() != "/management"
        || preview.is_some_and(|b| b.base_path() != "/")
        || hosts.len() != if preview.is_some() { 3 } else { 1 }
    {
        return Err(conflict());
    }
    for site in sites {
        if site.id == id {
            if !site.enabled
                || site.availability_pending.is_some()
                || site.preview_binding()?.as_ref() != preview
                || !site.matches(public, management)?
            {
                return Err(conflict());
            }
        } else if hosts.contains(&site.public_binding()?.hostname())
            || hosts.contains(&site.management_binding()?.hostname())
            || site
                .preview_binding()?
                .is_some_and(|b| hosts.contains(&b.hostname()))
        {
            return Err(conflict());
        }
    }
    Ok(())
}

pub(crate) async fn register_checked(
    topology: &Topology,
    site_id: &str,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
    registration: Registration<'_>,
) -> Result<()> {
    let control_actor = match registration {
        Registration::Control(actor) => Some(actor),
        _ => None,
    };
    let domain = matches!(registration, Registration::ManagedDomain);
    let id = parse_id(site_id)?;
    topology.site(id)?;
    let resolved = effective_topology(topology, id).await?;
    if domain && resolved.site_data_pool(id)? != topology.site_data_pool(id)? {
        return Err(conflict());
    }
    let topology = &resolved;
    let key = id.to_string();
    let pool = topology.site_data_pool(id)?.to_string();
    let epoch = super::ownership::INITIAL_PLACEMENT_EPOCH;
    let existing = find(&key).await?;
    let expected_epoch = data_placement(topology, id)
        .await?
        .map(|placement| placement.epoch);
    let observed_epoch = expected_epoch.unwrap_or(epoch);
    if let Some(existing) = &existing
        && !existing.matches(public, management)?
    {
        return Err(Error::msg(
            "Site identity already registered with different origins or base paths; retained binding unchanged",
        ));
    }
    let requested_preview = preview.map(|binding| binding.origin().to_owned());
    if preview.is_some_and(|binding| binding.base_path() != "/") {
        return Err(Error::msg("Preview binding must be a dedicated origin"));
    }
    if existing
        .as_ref()
        .and_then(|s| s.preview_origin.as_ref())
        .is_some_and(|retained| {
            requested_preview
                .as_ref()
                .is_some_and(|requested| requested != retained)
        })
    {
        return Err(Error::msg(
            "Retained preview origin differs; binding unchanged",
        ));
    }
    let p = public.origin();
    let m = management.origin();
    let connection = db::connection("control")?;
    let candidates = all().await?;
    validate_claim(topology, &key, public, management, preview, &candidates)?;
    let owner = topology.connection(Scope::Site(id))?;
    if domain {
        validate_domain_claim(topology, &key, public, management, preview, &candidates)?;
        if observed_epoch != epoch
            || super::ownership::restore_receipt(&owner, id)
                .await?
                .is_some()
        {
            return Err(conflict());
        }
    }
    let (progress, _) = super::ownership::inspect_site_preparation(
        &owner,
        topology,
        id,
        existing.is_some(),
        false,
        observed_epoch,
    )
    .await?;
    if !progress.ready() {
        return Err(Error::msg(
            "Incomplete migration state; initialize the physical pool first",
        ));
    }
    super::ownership::verify_runtime_profile(topology, id).await?;
    retain_prepared_pool(topology, id, &owner, expected_epoch, control_actor).await?;
    crate::media::placement::reserve(topology, id, control_actor).await?;
    let pp = public.base_path();
    let mp = management.base_path();
    connection.transaction(async |tx| {
        tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        // The connection's queries join this native transaction. Reobserve
        // after acquiring the existing Control owner lock, so independent
        // host lifecycle invocations cannot commit conflicting physical claims.
        verify_pool_available(&connection, topology, topology.site_data_pool(id)?, id).await?;
        let current_epoch = data_placement_on(&connection, topology, id).await?
            .map_or(epoch, |placement| placement.epoch);
        if current_epoch != observed_epoch {
            return Err(Error::msg("Control effective data placement changed during registration; review the retained placement"));
        }
        let candidates:Vec<Site>=tx.query("SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled, availability_pending, preview_origin FROM sites ORDER BY id").select_as().await?;
        validate_claim(topology, &key, public, management, preview, &candidates)?;
        if domain {
            validate_domain_claim(topology, &key, public, management, preview, &candidates)?;
            if super::ownership::restore_receipt(&owner,id).await?.is_some() {
                return Err(conflict());
            }
        }
        let current = find(&key).await?;
        if let Some(actor) = control_actor {
            crate::admin::onboarding::authorize(actor).await?;
            if current.is_some() || super::ownership::restore_receipt(&owner,id).await?.is_some(){
                return Err(laravel::abort(409));
            }
        }
        let (progress, enrolled) = super::ownership::inspect_site_preparation(
            &owner, topology, id, current.is_some(), false, observed_epoch,
        ).await?;
        if !progress.ready() {
            return Err(Error::msg("Incomplete migration state; initialize the physical pool first"));
        }
        let physical = super::ownership::physical_pool_claim(&owner, topology, topology.site_data_pool(id)?).await?;
        verify_retained_pool_on(&connection, topology.site_data_pool(id)?, &physical).await?;
        let restored = if current.is_none() && enrolled {
            super::ownership::verify_restore_registration(topology, id).await?
        } else {
            None
        };
        if restored.is_some() {
            // An interrupted import cannot be mistaken for an ordinary
            // empty initial enrollment. Reobserve under the Control gate.
            super::private_root::verify(topology, id)?;
            super::private_root::verify_publication(topology, id)?;
            crate::publication::store::verify_transferred_projection(
                topology, id, public, management, preview, &candidates
            ).await?;
        }
        // Root claims and initial enrollment share the physical gate.
        // A late native restore commit must not create even an empty
        // registration marker or admit a pending restore.
        if current.is_none() {
            super::ownership::enroll_initial(topology, id, observed_epoch, restored.as_ref()).await?;
        } else {
            super::private_root::reconcile(topology, id)?;
            crate::media::placement::root(id).await?;
            super::private_root::initialize_publication(topology, id)?;
            super::ownership::verify_ready(topology, Scope::Site(id)).await?;
        }
        let idle = restored.and_then(|metadata| metadata.session_idle_minutes);
        db::query!(tx, "INSERT INTO sites (id, public_origin, public_base_path, management_origin, management_base_path, session_idle_minutes, data_pool_id, data_epoch) VALUES ({key}::uuid, {p}, {pp}, {m}, {mp}, {idle}, {pool}::uuid, {epoch}) ON CONFLICT (id) DO NOTHING").insert().await?;
        let actual_placement = data_placement_on(&connection, topology, id).await?
            .ok_or_else(|| Error::msg("Site data placement missing"))?;
        if actual_placement.epoch != observed_epoch {
            return Err(Error::msg("Control effective data placement changed during registration; review the retained placement"));
        }
        if let Some(origin)=&requested_preview{
            db::query!(tx,"UPDATE sites SET preview_origin={origin} WHERE id={key}::uuid AND preview_origin IS NULL").statement().await?;
        }
        let observed:Vec<Site>=tx.query("SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled, availability_pending, preview_origin FROM sites ORDER BY id").select_as().await?;
        validate_inventory(topology,&observed)?;
        let actual: Site = db::query!(tx, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled, availability_pending, preview_origin FROM sites WHERE id = {key}::uuid").select_one_as().await?.ok_or_else(|| Error::msg("Site catalog record missing"))?;
        if !actual.matches(public, management)? || requested_preview.as_ref().is_some_and(|origin|actual.preview_origin.as_ref()!=Some(origin)) {
            return Err(Error::msg("Site identity already registered with different origins or base paths; retained binding unchanged"));
        }
        Ok(())
    }).await
}

// Only guided first-use may observe an uninitialized Control database.
pub(crate) async fn setup_inventory(progress: &super::migrations::Progress) -> Result<Vec<Site>> {
    if progress.initialized() {
        all().await
    } else {
        Ok(Vec::new())
    }
}

// Catalog lookups never open a site database.
pub async fn find(site_id: &str) -> Result<Option<Site>> {
    let id = parse_id(site_id)?.to_string();
    db::query!(db::connection("control")?, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled, availability_pending, preview_origin FROM sites WHERE id = {id}::uuid").select_one_as().await
}

pub(super) async fn at_origin(origin: &str) -> Result<Vec<Site>> {
    db::query!(db::connection("control")?, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled, availability_pending, preview_origin FROM sites WHERE public_origin = {origin} OR management_origin = {origin} OR preview_origin = {origin}").select_as().await
}

// Validate exact ownership of the current catalog, including disabled
// sites. A site may share its own public/management binding, but distinct
// owners must not claim the same canonical address. Nested paths remain
// legal. This is the same policy used for registration and startup.
pub(crate) fn validate_inventory(topology: &Topology, sites: &[Site]) -> Result<()> {
    let mut owners = std::collections::BTreeMap::new();
    if let Some(control) = topology.control_management() {
        owners.insert(control.address(), "control");
    }
    for site in sites {
        for binding in [site.public_binding()?, site.management_binding()?] {
            if let Some(owner) = owners.insert(binding.address(), site.id.as_str())
                && owner != site.id
            {
                return Err(conflict());
            }
        }
    }
    validate_profiles(topology, sites)
}

pub async fn verify_inventory(topology: &Topology) -> Result<()> {
    validate_inventory(topology, &all().await?)
}

/// Authorized inventory; do not open every site's database to render it.
pub async fn inventory(actor: &crate::accounts::Principal) -> Result<Vec<Site>> {
    crate::accounts::authorize_management(actor, Scope::Control).await?;
    db::connection("control")?.query("SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled, availability_pending, preview_origin FROM sites ORDER BY public_origin, public_base_path, id").select_as().await
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    fn inventory(n: usize) -> (Topology, Vec<Site>) {
        let topology = Topology::from_json(
            br#"{
            "installation_id":"10000000-0000-4000-8000-000000000001",
            "control_management_url":"https://control.example.test/management",
            "control_database_url":"postgres://control@localhost/control",
            "site_data_pools":[], "sites":[]
        }"#,
        )
        .unwrap();
        let sites = (0..n)
            .map(|i| Site {
                id: uuid::Uuid::from_u128(i as u128 + 1).to_string(),
                public_origin: format!("https://public{i}.example.test"),
                public_base_path: "/".into(),
                management_origin: "https://admin.example.test".into(),
                management_base_path: format!("/manage{i}"),
                enabled: i % 2 == 0,
                availability_pending: None,
                preview_origin: Some(format!("https://preview{i}.example.test")),
            })
            .collect();
        (topology, sites)
    }

    #[test]
    fn managed_domain_requires_a_free_host_or_exact_enabled_replay() {
        let (topology, mut sites) = inventory(2);
        let check = |host: &str, sites: &[Site]| {
            let origin = format!("https://{host}.example.test");
            validate_domain_claim(
                &topology,
                "new",
                &Binding::parse(&origin).unwrap(),
                &Binding::from_parts(&origin, "/management").unwrap(),
                None,
                sites,
            )
        };
        sites[1].public_origin = "http://public1.example.test:8080".into();
        for host in ["control", "public0", "public1", "admin", "preview1"] {
            assert!(check(host, &sites).is_err(), "{host}");
        }
        check("new", &sites).unwrap();
        let site = &mut sites[0];
        site.id = "new".into();
        site.public_origin = "https://new.example.test".into();
        site.management_origin = site.public_origin.clone();
        site.management_base_path = "/management".into();
        assert!(check("new", &sites).is_err());
        sites[0].preview_origin = None;
        check("new", &sites).unwrap();
        sites[0].enabled = false;
        assert!(check("new", &sites).is_err());
    }

    #[test]
    fn managed_isolated_profile_owns_all_three_hosts() {
        let (topology, mut sites) = inventory(2);
        sites[1].enabled = false;
        let check = |admin: &str, preview: &str, sites: &[Site]| {
            validate_domain_claim(
                &topology,
                "new",
                &Binding::parse("https://new.example.test").unwrap(),
                &Binding::parse(&format!("https://{admin}.example.test/management")).unwrap(),
                Some(&Binding::parse(&format!("https://{preview}.example.test")).unwrap()),
                sites,
            )
        };
        check("dash", "demo", &sites).unwrap();
        for host in ["new", "control", "public0", "admin", "preview1", "public1"] {
            assert!(check(host, "demo", &sites).is_err());
            assert!(check("dash", host, &sites).is_err());
        }
        assert!(check("dash", "dash", &sites).is_err());
        let site = &mut sites[0];
        site.id = "new".into();
        site.public_origin = "https://new.example.test".into();
        site.management_origin = "https://dash.example.test".into();
        site.management_base_path = "/management".into();
        site.preview_origin = Some("https://demo.example.test".into());
        check("dash", "demo", &sites).unwrap();
        assert!(check("dash", "other", &sites).is_err());
    }

    #[test]
    fn executable_profile_reserves_disabled_and_control_hostnames_across_ports() {
        let (topology, mut sites) = inventory(2);
        validate_profiles(&topology, &sites).unwrap();
        for host in ["control", "public0", "admin", "preview1", "public1"] {
            sites[0].preview_origin = Some(format!("https://{host}.example.test:9443"));
            assert!(validate_profiles(&topology, &sites).is_err(), "{host}");
        }
        sites[0].preview_origin = None;
        sites[1].preview_origin = None;
        sites[0].public_origin = sites[1].public_origin.clone();
        validate_profiles(&topology, &sites).unwrap();
    }

    #[test]
    #[ignore = "focused CPU measurement, no timing assertions"]
    fn profile_scan_measurement() {
        for n in [16, 128, 512] {
            let (topology, sites) = inventory(n);
            let mut times = [0u128; 11];
            for t in &mut times {
                let start = std::time::Instant::now();
                validate_profiles(&topology, &sites).unwrap();
                *t = start.elapsed().as_micros();
            }
            times.sort();
            eprintln!("sites={n} median_us={}", times[5]);
        }
    }
}
