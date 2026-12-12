// SPDX-License-Identifier: MPL-2.0
use super::binding::Binding;
use crate::config::topology::{Scope, Topology, parse_id};
use laravel::{Error, Result, db};

#[derive(Clone, PartialEq, Eq, db::FromRow)]
pub struct Site {
    pub id: String,
    pub public_origin: String,
    pub public_base_path: String,
    pub management_origin: String,
    pub management_base_path: String,
    pub enabled: bool,
}

impl Site {
    pub fn public_binding(&self) -> Result<Binding> {
        Binding::from_parts(&self.public_origin, &self.public_base_path)
    }
    pub fn management_binding(&self) -> Result<Binding> {
        Binding::from_parts(&self.management_origin, &self.management_base_path)
    }

    pub(crate) fn matches(&self, public: &Binding, management: &Binding) -> Result<bool> {
        Ok(self.public_binding()? == *public && self.management_binding()? == *management)
    }
}

fn conflict() -> Error {
    Error::msg("Conflicting site binding ownership; retained binding unchanged")
}

pub(crate) fn validate_claim(
    topology: &Topology,
    id: &str,
    public: &Binding,
    management: &Binding,
    others: &[Site],
) -> Result<()> {
    if topology
        .control_management()
        .is_some_and(|c| c == public || c == management)
    {
        return Err(conflict());
    }
    for site in others.iter().filter(|s| {
        s.id != id
            && [public.origin(), management.origin()]
                .into_iter()
                .any(|origin| origin == s.public_origin || origin == s.management_origin)
    }) {
        let p = site.public_binding()?;
        let m = site.management_binding()?;
        if [public, management].into_iter().any(|b| *b == p || *b == m) {
            return Err(conflict());
        }
    }
    Ok(())
}

// Host-lifecycle registration only; not a site-user authorization or login
// operation. An exact retry reconciles ownership without changing retained
// state. Serialize competing claims in the Control owner transaction.
pub async fn register(
    topology: &Topology,
    site_id: &str,
    public: &Binding,
    management: &Binding,
) -> Result<()> {
    let id = parse_id(site_id)?;
    topology.site(id)?;
    let key = id.to_string();
    let existing = find(&key).await?;
    if let Some(existing) = &existing
        && !existing.matches(public, management)?
    {
        return Err(Error::msg(
            "Site identity already registered with different origins or base paths; retained binding unchanged",
        ));
    }
    let p = public.origin();
    let m = management.origin();
    let connection = db::connection("control")?;
    let candidates: Vec<Site> = db::query!(connection, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled FROM sites WHERE public_origin IN ({p},{m}) OR management_origin IN ({p},{m})").select_as().await?;
    validate_claim(topology, &key, public, management, &candidates)?;
    super::ownership::verify_ready(topology, Scope::Site(id)).await?;
    if existing.is_some() {
        super::private_root::reconcile(topology, id)?;
    } else {
        super::private_root::initialize(topology, id)?;
    }
    super::private_root::initialize_publication(topology, id)?;
    let pp = public.base_path();
    let mp = management.base_path();
    connection.transaction(async |tx| {
        tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        let candidates: Vec<Site> = db::query!(tx, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled FROM sites WHERE public_origin IN ({p},{m}) OR management_origin IN ({p},{m})").select_as().await?;
        validate_claim(topology, &key, public, management, &candidates)?;
        db::query!(tx, "INSERT INTO sites (id, public_origin, public_base_path, management_origin, management_base_path) VALUES ({key}::uuid, {p}, {pp}, {m}, {mp}) ON CONFLICT (id) DO NOTHING").insert().await?;
        let actual: Site = db::query!(tx, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled FROM sites WHERE id = {key}::uuid").select_one_as().await?.ok_or_else(|| Error::msg("Site catalog record missing"))?;
        if !actual.matches(public, management)? {
            return Err(Error::msg("Site identity already registered with different origins or base paths; retained binding unchanged"));
        }
        Ok(())
    }).await
}

// Only the host setup flow observes the retained catalog before the
// current binding migration. The recorded native prefix defines its shape.
pub(crate) async fn setup_inventory(progress: &super::migrations::Progress) -> Result<Vec<Site>> {
    if !progress.has("0002_control_catalog") {
        return Ok(Vec::new());
    }
    let conn = db::connection("control")?;
    if progress.has("0004_site_bindings") {
        conn.query("SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled FROM sites ORDER BY id").select_as().await
    } else {
        conn.query("SELECT id::text AS id, public_origin, '/' AS public_base_path, management_origin, '/' AS management_base_path, enabled FROM sites ORDER BY id").select_as().await
    }
}

// Catalog lookups never open a site database.
pub async fn find(site_id: &str) -> Result<Option<Site>> {
    let id = parse_id(site_id)?.to_string();
    db::query!(db::connection("control")?, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled FROM sites WHERE id = {id}::uuid").select_one_as().await
}

pub(super) async fn at_origin(origin: &str) -> Result<Vec<Site>> {
    db::query!(db::connection("control")?, "SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled FROM sites WHERE public_origin = {origin} OR management_origin = {origin}").select_as().await
}

// A changed protected Control address may conflict with a retained site.
// Validate at startup as well as at registration; never resolve an exact
// collision by configuration order.
pub(crate) fn validate_control_binding(topology: &Topology, sites: &[Site]) -> Result<()> {
    if let Some(control) = topology.control_management() {
        for site in sites.iter().filter(|site| {
            site.public_origin == control.origin() || site.management_origin == control.origin()
        }) {
            if site.public_binding()? == *control || site.management_binding()? == *control {
                return Err(conflict());
            }
        }
    }
    Ok(())
}

pub async fn verify_control_binding(topology: &Topology) -> Result<()> {
    if let Some(control) = topology.control_management() {
        validate_control_binding(topology, &at_origin(control.origin()).await?)?;
    }
    Ok(())
}

/// Authorized inventory; do not open every site's database to render it.
pub async fn inventory(actor: &crate::accounts::Principal) -> Result<Vec<Site>> {
    crate::accounts::authorize_management(actor, Scope::Control).await?;
    db::connection("control")?.query("SELECT id::text AS id, public_origin, public_base_path, management_origin, management_base_path, enabled FROM sites ORDER BY public_origin, public_base_path, id").select_as().await
}
