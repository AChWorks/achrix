// SPDX-License-Identifier: MPL-2.0
//! Protected host lifecycle, shared by native commands and guided setup.
use crate::{
    config::topology::{DatabaseTarget, Topology},
    sites::{binding::Binding, catalog},
};
use laravel::{Error, Result, process::Process};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) mod capture;
mod postgres;

/// Inspect one explicitly supplied first-use database using the same protected
/// native connection and archive tools as capture/restore. No data changes.
pub fn installation_database_probe(dsn: &str) -> Result<serde_json::Value> {
    postgres::probe(dsn)
}

pub fn installation_runtime_probe(dsn: &str) -> Result<serde_json::Value> {
    postgres::probe_runtime(dsn)
}

#[derive(Clone, Copy)]
pub(crate) struct OfflineMaintenance;

/// Compiled identity is available even without installation configuration.
/// Source is supplied by the exact-source packaging build, not guessed from
/// an installed directory, a tag, or the mutable latest release.
#[derive(serde::Serialize)]
pub struct BuildInfo {
    pub product: &'static str,
    pub version: &'static str,
    pub source_commit: Option<&'static str>,
    pub target: &'static str,
    pub profile: &'static str,
}

pub fn build_info() -> BuildInfo {
    let source = env!("ACHRIX_COMPILED_SOURCE");
    BuildInfo {
        product: "achrix",
        version: env!("CARGO_PKG_VERSION"),
        source_commit: (!source.is_empty()).then_some(source),
        target: env!("ACHRIX_COMPILED_TARGET"),
        profile: env!("ACHRIX_COMPILED_PROFILE"),
    }
}

#[derive(Clone)]
pub(crate) struct SetupContext {
    pub topology_path: PathBuf,
    pub executable: PathBuf,
}

/// Actual restore execution owns its offline lease and may release it for
/// the separately admitted native migration child. No command bypasses it.
#[derive(Clone)]
pub(crate) struct RestoreContext(pub SetupContext);

/// Reuse the native migrator for guided setup and destination preparation.
/// The caller releases its host locks before invoking the child.
pub(crate) async fn migrate_physical(
    context: &SetupContext,
    topology: &Topology,
    target: DatabaseTarget,
    expected_database: Option<&str>,
    offline: bool,
) -> Result<()> {
    let args = [
        context.executable.as_os_str().to_owned(),
        OsString::from("migrate"),
        OsString::from("--force"),
        OsString::from("--no-interaction"),
    ];
    let mut process =
        Process::new(args)
            .path(std::env::current_dir().map_err(|e| {
                Error::msg(format!("Cannot locate operator working directory: {e}"))
            })?)
            .env("ACHRIX_TOPOLOGY_FILE", context.topology_path.as_os_str())
            .env("ACHRIX_MIGRATION_TARGET", target.key())
            .env("ACHRIX_EXPECT_TOPOLOGY_REVISION", topology.revision())
            .remove_env("ACHRIX_EXPECT_DATABASE_IDENTITY")
            .remove_env("ACHRIX_OFFLINE_MIGRATION")
            .forever();
    if let Some(expected) = expected_database {
        process = process.env("ACHRIX_EXPECT_DATABASE_IDENTITY", expected);
    }
    if offline {
        process = process.env("ACHRIX_OFFLINE_MIGRATION", "1");
    }
    let result = process.run().await?;
    if result.failed() {
        return Err(Error::msg(format!(
            "{} migration incomplete; resolve the native error and retry: {}",
            target.key(),
            result.error_output().trim()
        )));
    }
    Ok(())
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

/// Offline maintenance excludes every enrolled application process, not
/// just the commands that take the short host mutation lock. The protected
/// installation directory is stable across atomic topology-file replacement.
pub fn runtime_lease(topology_path: &Path, exclusive: bool) -> Result<File> {
    let parent = topology_path
        .parent()
        .ok_or_else(|| Error::msg("Protected topology has no installation directory"))?;
    let file = File::open(parent)?;
    let acquired = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    match acquired {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) if exclusive => Err(Error::msg(
            "Installation writers are active; stop the owned application processes before offline maintenance",
        )),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::msg(
            "Installation offline maintenance is active; retry after it completes",
        )),
        Err(error) => Err(Error::msg(format!(
            "Cannot acquire installation runtime lease: {error}"
        ))),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_capture_excludes_enrolled_processes_across_topology_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.json");
        let second = dir.path().join("second.json");
        let one = runtime_lease(&first, false).unwrap();
        let two = runtime_lease(&second, false).unwrap();
        assert!(runtime_lease(&first, true).is_err());
        drop(one);
        assert!(runtime_lease(&first, true).is_err());
        drop(two);
        let offline = runtime_lease(&first, true).unwrap();
        assert!(runtime_lease(&second, false).is_err());
        assert!(runtime_lease(&second, true).is_err());
        drop(offline);
        assert!(runtime_lease(&second, false).is_ok());
    }
}
