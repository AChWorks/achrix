// SPDX-License-Identifier: MPL-2.0
//! The existing Control binding inventory owns isolation reservations.
use super::model::Theme;
use crate::{config::topology::Topology, editorial::store::invalid, sites::catalog};
use laravel::Result;
use uuid::Uuid;

pub(crate) async fn identity(site: Uuid, theme: &Theme) -> Result<Option<String>> {
    if !theme.executable_capable() {
        return Ok(None);
    }
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let inventory = catalog::all().await?;
    identity_for(topology, site, theme, &inventory)
}

pub(crate) fn identity_for(
    topology: &Topology,
    site: Uuid,
    theme: &Theme,
    inventory: &[catalog::Site],
) -> Result<Option<String>> {
    if !theme.executable_capable() {
        return Ok(None);
    }
    catalog::validate_profiles(topology, inventory)?;
    let target = inventory
        .iter()
        .find(|s| s.id == site.to_string() && s.enabled)
        .ok_or_else(|| laravel::abort(404))?;
    let preview = target
        .preview_binding()?
        .ok_or_else(|| invalid("theme_isolated_profile_required"))?;
    Ok(Some(crate::digest::bytes(&serde_json::to_vec(&(
        target.public_binding()?.address(),
        target.management_binding()?.address(),
        preview.address(),
        topology.control_management().map(|b| b.address()),
    ))?)))
}
