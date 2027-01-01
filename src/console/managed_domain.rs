// SPDX-License-Identifier: MPL-2.0
//! The protected operator stages one additional site beside the live topology.
//! Both paths use the same runtime lease and lifecycle lock (see main.rs).
//! Commit the catalog first so Control never sees an unclaimed destination.
use crate::{
    admin::onboarding,
    config::topology::{PoolPlacement, Scope, Topology},
    lifecycle,
    media::placement,
    sites::{binding::Binding, catalog, ownership, private_root},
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
}

fn changed() -> Error {
    Error::msg("Reviewed domain installation changed. Inspect the retained setup before retrying.")
}

impl Review {
    fn verify(&self, selected: &Path, site: Uuid, topology: &Topology) -> Result<bool> {
        let staged = selected != self.live;
        if self.live.canonicalize()? != self.live
            || (staged && selected != self.live.with_file_name(format!(".achrix-domain-{site}")))
            || selected.canonicalize()? != selected
            || topology.revision() != self.after
            || self.before == self.after
            || crate::digest::file(selected)?.0 != self.after
        {
            return Err(changed());
        }
        let current = Topology::load(&self.live)?;
        if current.identity(Scope::Control) != topology.identity(Scope::Control)
            || (staged
                && (current.revision() != self.before || current.site_ids().any(|id| id == site)))
            || (!staged && current.revision() != self.after)
        {
            return Err(changed());
        }
        Ok(staged)
    }
}

pub(super) async fn register(
    topology: &Topology,
    site: Uuid,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
) -> Result<()> {
    let review: Review = serde_json::from_reader(std::io::stdin().lock())?;
    let selected = PathBuf::from(std::env::var_os("ACHRIX_TOPOLOGY_FILE").ok_or_else(changed)?);
    let staged = review.verify(&selected, site, topology)?;
    let binding = topology.site(site)?;
    let pool = topology.proposed_media_pool(site)?.ok_or_else(changed)?;
    if binding.reserved_for_restore
        || binding.publication_root.is_none()
        || onboarding::restore_targets()?.contains(&site)
        || topology.pool_placement(topology.site_data_pool(site)?)? != PoolPlacement::Shared
        || topology.media_pool(pool)?.placement != PoolPlacement::Shared
        || placement::registration_target(topology, site).await?.pool != Some(pool)
        || (!staged && catalog::find(&site.to_string()).await?.is_none())
    {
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
    if review.verify(&selected, site, topology)? {
        fs::rename(&selected, &review.live)?;
    }
    fs::File::open(review.live.parent().ok_or_else(changed)?)?.sync_all()?;
    Ok(())
}
