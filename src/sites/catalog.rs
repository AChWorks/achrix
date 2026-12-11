// SPDX-License-Identifier: MPL-2.0
use crate::config::topology::{Scope, Topology, parse_id};
use laravel::{Error, Result, db};
use url::Url;

#[derive(db::FromRow)]
pub struct Site {
    pub id: String,
    pub public_origin: String,
    pub management_origin: String,
    pub enabled: bool,
}

fn origin(value: &str) -> Result<String> {
    let url = Url::parse(value).map_err(|_| Error::msg("Invalid site origin"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::msg(
            "Expected an HTTP(S) origin without credentials, path, query or fragment",
        ));
    }
    Ok(url.origin().ascii_serialization())
}

// Host-lifecycle registration only; not a site-user authorization or login
// operation. A matching retry is harmless and does not change retained state.
pub async fn register(
    topology: &Topology,
    site_id: &str,
    public: &str,
    management: &str,
) -> Result<()> {
    let id = parse_id(site_id)?;
    topology.site(id)?;
    let public = origin(public)?;
    let management = origin(management)?;
    if let Some(existing) = find(site_id).await? {
        if existing.public_origin != public || existing.management_origin != management {
            return Err(Error::msg(
                "Site identity already registered with different origins; retained binding unchanged",
            ));
        }
        super::ownership::verify_ready(topology, Scope::Site(id)).await?;
        return super::private_root::reconcile(topology, id);
    }
    super::ownership::verify_ready(topology, Scope::Site(id)).await?;
    super::private_root::initialize(topology, id)?;
    let id = id.to_string();
    let connection = db::connection("control")?;
    connection.transaction(async |tx| {
        db::query!(tx, "INSERT INTO sites (id, public_origin, management_origin) VALUES ({id}::uuid, {public}, {management}) ON CONFLICT (id) DO NOTHING").insert().await?;
        let actual: Site = db::query!(tx, "SELECT id::text AS id, public_origin, management_origin, enabled FROM sites WHERE id = {id}::uuid").select_one_as().await?.ok_or_else(|| Error::msg("Site catalog record missing"))?;
        if actual.public_origin != public || actual.management_origin != management {
            return Err(Error::msg("Site identity already registered with different origins; retained binding unchanged"));
        }
        Ok(())
    }).await
}

// Catalog lookup never opens a site database.
pub async fn find(site_id: &str) -> Result<Option<Site>> {
    let id = parse_id(site_id)?.to_string();
    db::query!(db::connection("control")?, "SELECT id::text AS id, public_origin, management_origin, enabled FROM sites WHERE id = {id}::uuid").select_one_as().await
}
