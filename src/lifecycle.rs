// SPDX-License-Identifier: MPL-2.0
//! Protected host lifecycle, shared by native commands and guided setup.
use crate::{
    config::topology::Topology,
    sites::{binding::Binding, catalog},
};
use laravel::{Error, Result};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct SetupContext {
    pub topology_path: PathBuf,
    pub executable: PathBuf,
}

/// The existing single-host lock serializes every native mutation phase.
pub fn lock(topology_path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(topology_path.with_file_name(".achrix-lifecycle.lock"))
        .map_err(|e| Error::msg(format!("Cannot open lifecycle lock: {e}")))?;
    file.lock()
        .map_err(|e| Error::msg(format!("Cannot acquire lifecycle lock: {e}")))?;
    Ok(file)
}

pub(crate) async fn register_site(
    topology: &Topology,
    id: Uuid,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
) -> Result<()> {
    catalog::register(topology, &id.to_string(), public, management, preview).await?;
    crate::accounts::reconcile_registered_site(id).await.map_err(|e|
        e.context("Site registration retained; shared membership discovery reconciliation incomplete. Retry the exact registered site"))
}
