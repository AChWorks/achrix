// SPDX-License-Identifier: MPL-2.0
//! Review the proposal in memory. Apply stages it beside the live topology
//! under the same native lifecycle lock. Commit the catalog first so Control
//! never sees an unclaimed destination.
use crate::{
    admin::onboarding,
    config::topology::{PoolPlacement, Scope, Topology, parse_id},
    integrations::{AUTH_SERVER, RESOURCE},
    lifecycle,
    media::placement,
    publication::store,
    sites::{binding::Binding, catalog, ingress::OriginClaims, ownership, private_root},
};
use laravel::{Error, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    live: PathBuf,
    before: String,
    after: String,
    check: Option<String>,
}

fn changed() -> Error {
    Error::msg("Reviewed domain installation changed. Inspect the retained setup before retrying.")
}

impl Review {
    fn verify(&self, selected: &Path, site: Uuid, topology: &Topology) -> Result<Topology> {
        let staged = selected != self.live;
        if self.live.canonicalize()? != self.live
            || (staged
                && (self.check.is_some()
                    || selected != self.live.with_file_name(format!(".achrix-domain-{site}"))))
            || selected.canonicalize()? != selected
            || topology.revision() != self.after
            || self.before == self.after
            || (staged && crate::digest::file(selected)?.0 != self.after)
        {
            return Err(changed());
        }
        let current = Topology::load(&self.live)?;
        if current.identity(Scope::Control) != topology.identity(Scope::Control)
            || (current.revision() == self.before
                && (current.site_ids().any(|id| id == site) || (!staged && self.check.is_none())))
            || (current.revision() != self.before && (staged || current.revision() != self.after))
        {
            return Err(changed());
        }
        Ok(current)
    }
}

fn conflict() -> Error {
    eprintln!("Control route conflict");
    Error::msg("Choose another Control path and review it again")
}

// An existing public or management parent may already serve other paths.
// The new prefix cannot take an address or integration from an existing owner.
fn control_claims(
    current: &Topology,
    proposed: &Topology,
    control: &Binding,
    original_site: &str,
    sites: &[catalog::Site],
) -> Result<Vec<Binding>> {
    let origin = control.origin();
    let base = control.base_path();
    if base == "/"
        || !sites
            .iter()
            .any(|s| s.id == original_site && s.management_origin == origin)
    {
        return Err(conflict());
    }
    catalog::validate_inventory(proposed, sites).map_err(|_| conflict())?;
    let before = OriginClaims::from_inventory(current, origin, sites)?;
    let after = OriginClaims::from_inventory(proposed, origin, sites)?;
    if !before.preserves_discovery(&after, Scope::Control)? {
        return Err(conflict());
    }
    for item in sites {
        let management = item.management_binding()?;
        if management.origin() == origin {
            let parent = management.base_path().trim_end_matches('/');
            if control.owns(management.base_path())
                || ["/api", "/oauth", "/mcp"].iter().any(|part| {
                    let reserved = format!("{parent}{part}");
                    base == reserved || base.starts_with(&format!("{reserved}/"))
                })
            {
                return Err(conflict());
            }
        }
        let public = item.public_binding()?;
        if public.origin() == origin {
            if control.owns(public.base_path()) {
                return Err(conflict());
            }
            let id = parse_id(&item.id)?;
            if public.owns(base) && proposed.site(id)?.publication_root.is_some() {
                store::verify_required_routes(id, &public, Some(&before), &after)
                    .map_err(|_| conflict())?;
            }
        }
    }
    Ok(vec![
        control.clone(),
        Binding::from_parts(origin, &format!("{AUTH_SERVER}{base}/oauth"))?,
        Binding::from_parts(origin, &format!("{RESOURCE}{base}/api"))?,
        Binding::from_parts(origin, &format!("{RESOURCE}{base}/mcp"))?,
    ])
}

async fn protect_control(
    review: &Review,
    current: &Topology,
    proposed: &Topology,
    sites: &[catalog::Site],
) -> Result<Vec<store::FileMutation>> {
    if current.control_management() == proposed.control_management() {
        return Ok(Vec::new());
    }
    let control = proposed.control_management().ok_or_else(changed)?;
    let applying = review.check.is_none();
    let config = laravel::config();
    if current.control_management().is_some()
        || (applying && config.get::<lifecycle::OfflineMaintenance>().is_none())
    {
        return Err(changed());
    }
    let live: serde_json::Value = serde_json::from_slice(&fs::read(&review.live)?)?;
    let original = live["sites"][0]["id"].as_str().ok_or_else(changed)?;
    let paths = control_claims(current, proposed, control, original, sites)?;
    let addresses: Vec<_> = paths.iter().collect();
    super::enrollment::protect_public_routes(
        config.section::<Topology>(),
        sites,
        &addresses,
        applying,
    )
    .await
    .map_err(|err| {
        if err.status().as_u16() == 409 {
            conflict()
        } else {
            err
        }
    })
}

pub(super) async fn register(
    configured: &Topology,
    site: Uuid,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
) -> Result<()> {
    let review: Review = serde_json::from_reader(std::io::stdin().lock())?;
    let selected = PathBuf::from(std::env::var_os("ACHRIX_TOPOLOGY_FILE").ok_or_else(changed)?);
    let candidate;
    let topology = if let Some(raw) = &review.check {
        candidate = Topology::from_json(raw.as_bytes())?;
        candidate.validate_serving_layout(&selected, &laravel::config())?;
        &candidate
    } else {
        configured
    };
    let current = review.verify(&selected, site, topology)?;
    let binding = topology.site(site)?;
    let pool = topology.proposed_media_pool(site)?.ok_or_else(changed)?;
    let mut sites = catalog::all().await?;
    if binding.reserved_for_restore
        || binding.publication_root.is_none()
        || onboarding::restore_targets()?.contains(&site)
        || topology.pool_placement(topology.site_data_pool(site)?)? != PoolPlacement::Shared
        || topology.media_pool(pool)?.placement != PoolPlacement::Shared
        || (current.revision() == review.after && !sites.iter().any(|s| s.id == site.to_string()))
    {
        return Err(changed());
    }
    catalog::validate_domain_claim(
        topology,
        &site.to_string(),
        public,
        management,
        preview,
        &sites,
    )?;
    for owner in &mut sites {
        owner.enabled = true;
    }
    let _locks = protect_control(&review, &current, topology, &sites).await?;
    if review.check.is_some() {
        return catalog::validate_claim(
            topology,
            &site.to_string(),
            public,
            management,
            preview,
            &sites,
        );
    }
    if placement::registration_target(topology, site).await?.pool != Some(pool) {
        return Err(changed());
    }
    private_root::inspect(topology, site)?;
    private_root::inspect_publication(topology, site)?;
    catalog::register_checked(
        topology,
        &site.to_string(),
        public,
        management,
        preview,
        catalog::Registration::ManagedDomain,
    )
    .await?;
    lifecycle::finish_registration(site).await?;
    ownership::verify_ready(topology, Scope::Site(site)).await?;
    private_root::verify(topology, site)?;
    private_root::verify_publication(topology, site)?;
    placement::root(site).await?;
    // A crash before rename can replay the exact registration. After rename
    // the same request verifies the committed target and syncs the parent.
    review.verify(&selected, site, topology)?;
    if selected != review.live {
        fs::rename(&selected, &review.live)?;
    }
    fs::File::open(review.live.parent().ok_or_else(changed)?)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_preserves_original_bindings_and_discovery() {
        let origin = "https://original.test";
        let site = Uuid::from_u128(2).to_string();
        let pool = Uuid::from_u128(3).to_string();
        let topology = |control: Option<&str>| {
            let raw = serde_json::json!({
                "installation_id": Uuid::from_u128(1).to_string(),
                "control_management_url": control,
                "control_database_url": "postgres://control@localhost/control",
                "site_data_pools": [{"id": pool, "placement":"shared",
                    "database_url":"postgres://owner@localhost/sites",
                    "runtime_database_url":"postgres://runtime@localhost/sites"}],
                "sites": [{"id": site, "data_pool_id":pool, "private_root":"/test/private"}]
            });
            Topology::from_json(raw.to_string().as_bytes()).unwrap()
        };
        let current = topology(None);
        let mut owner = catalog::Site {
            id: site.clone(),
            public_origin: origin.into(),
            public_base_path: "/".into(),
            management_origin: origin.into(),
            management_base_path: "/management".into(),
            enabled: true,
            availability_pending: None,
            preview_origin: None,
        };
        let check = |address: &str, owner: &catalog::Site| {
            let proposed = topology(Some(address));
            control_claims(
                &current,
                &proposed,
                proposed.control_management().unwrap(),
                &site,
                std::slice::from_ref(owner),
            )
        };
        let paths = check("https://original.test/control", &owner).unwrap();
        assert_eq!(paths.len(), 4);
        for address in [
            "https://sibling.test/control",
            "https://original.test/",
            "https://original.test/management",
            "https://original.test/management/api/posts",
            "https://original.test/management/mcp",
            "https://original.test/management/oauth/token",
            "https://original.test/.well-known/oauth-protected-resource",
        ] {
            assert!(check(address, &owner).is_err(), "{address}");
        }
        owner.public_base_path = "/control/blog".into();
        assert!(check("https://original.test/control", &owner).is_err());
        check("https://original.test/network", &owner).unwrap();
        owner.management_base_path = "/".into();
        check("https://original.test/network", &owner).unwrap();
    }
}
