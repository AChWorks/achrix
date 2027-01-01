// SPDX-License-Identifier: MPL-2.0
//! Read-only cross-site proposal. Saving remains the ordinary exact settings
//! draft operation, including its head check and destination Media admission.
use super::settings::{MenuLink, Settings, binding, heads, value};
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::{Scope, Topology, parse_id},
    sites::{
        binding::{Binding, normalize_path},
        ingress::{Channel, OriginClaims},
    },
};
use laravel::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reuse {
    /// Source site UUID in Control. The selected site is the destination.
    source_site_id: String,
    /// Use an exact settings revision or null for built-in defaults.
    source_revision_id: Option<String>,
}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Proposal {
    pub source_site_id: String,
    pub source_revision_id: Option<String>,
    pub site_id: String,
    pub expected_head: Option<String>,
    pub current: Settings,
    /// Candidate values only. Identity images always remain destination-owned.
    pub proposed: Settings,
    pub menu_checks: Vec<super::store::routing::MenuCheck>,
    pub source_has_logo: bool,
    pub source_has_favicon: bool,
}

// Keep references to external and sibling mounts pointing at their original
// destinations. Express links owned by the source relative to the new mount.
fn suggest_links(
    links: &mut [MenuLink],
    site: Uuid,
    binding: &Binding,
    base: &url::Url,
    claims: &OriginClaims,
) {
    for link in links {
        if let Ok(url) = base.join(&link.href) {
            // Compare canonical segments just as ingress does. Keep URL
            // details (including a trailing slash) for the eventual request.
            link.href = if url.origin().ascii_serialization() == binding.origin()
                && let Ok(path) = normalize_path(url.path())
                && matches!(claims.resolve(&path, Channel::Public), Ok(Some(r)) if r.scope == Scope::Site(site))
                && let Some(suffix) = path.strip_prefix(binding.base_path().trim_end_matches('/'))
            {
                let local = suffix.trim_start_matches('/');
                let slash = if !local.is_empty() && url.path().ends_with('/') {
                    "/"
                } else {
                    ""
                };
                format!("./{local}{slash}{}", &url[url::Position::AfterPath..])
            } else {
                url.to_string()
            };
        }
        suggest_links(&mut link.children, site, binding, base, claims);
    }
}

pub(crate) async fn reuse_review(actor: &Principal, site: Uuid, input: Reuse) -> Result<Proposal> {
    accounts::authorize_management(actor, Scope::Control).await?;
    let source = parse_id(&input.source_site_id).map_err(|_| laravel::abort(422))?;
    let cap = SiteCapability::Publish;
    accounts::authorize_site(actor, site, cap).await?;
    let from = binding(source).await?;
    let mut proposed = accounts::read_site(actor, source, cap, async |conn| {
        value(conn, input.source_revision_id.as_deref()).await
    })
    .await?;
    let claims = OriginClaims::load(laravel::config().section::<Topology>(), from.origin()).await?;
    let base = url::Url::parse(&format!("{}/", from.address().trim_end_matches('/')))?;
    for menu in &mut proposed.navigation {
        suggest_links(&mut menu.links, source, &from, &base, &claims);
    }
    let destination = binding(site).await?;
    let destination_claims = OriginClaims::load(
        laravel::config().section::<Topology>(),
        destination.origin(),
    )
    .await?;
    let (expected_head, current, menu_checks) =
        accounts::read_site(actor, site, cap, async |conn| {
            let head = heads(conn).await?.head_revision;
            let settings = value(conn, head.as_deref()).await?;
            let checks = super::store::routing::menu_checks(
                conn,
                site,
                &destination,
                &destination_claims,
                &proposed.navigation,
                false,
            )
            .await?;
            Ok((head, settings, checks))
        })
        .await?;
    for id in [source, site] {
        accounts::admit_site_mutation(actor, id, cap).await?;
    }
    let source_has_logo = proposed.logo.is_some();
    let source_has_favicon = proposed.favicon.is_some();
    proposed.logo = current.logo.clone();
    proposed.favicon = current.favicon.clone();
    Ok(Proposal {
        source_site_id: source.to_string(),
        source_revision_id: input.source_revision_id,
        site_id: site.to_string(),
        expected_head,
        current,
        proposed,
        menu_checks,
        source_has_logo,
        source_has_favicon,
    })
}
