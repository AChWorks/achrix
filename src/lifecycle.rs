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

pub use crate::outbound::check_connections;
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

/// The host lease is tied to the protected installation directory, not
/// the replaceable topology file or private/media root. One stable local
/// advisory lock per site coordinates native admission and multi-stage
/// filesystem effects without acquiring a database connection to wait.
#[derive(Clone)]
pub struct SiteLeaseDirectory(PathBuf);

impl SiteLeaseDirectory {
    pub fn for_topology(path: &Path) -> Result<Self> {
        Ok(Self(
            path.parent()
                .ok_or_else(|| Error::msg("Protected topology has no installation directory"))?
                .canonicalize()?,
        ))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ScopedMaintenance;

fn acquire_site_lease(
    directory: &Path,
    site: Uuid,
    exclusive: bool,
) -> Result<std::sync::Arc<File>> {
    let path = directory.join(format!(".achrix-site-{site}.lock"));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path)?;
    // This directory belongs to the protected installation. Never adopt
    // an unrelated symlink, directory or replaced lock identity.
    if !std::fs::symlink_metadata(&path)?.file_type().is_file() || path.canonicalize()? != path {
        return Err(Error::msg("Invalid site operation lease identity"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        let retained = std::fs::metadata(&path)?;
        if opened.dev() != retained.dev() || opened.ino() != retained.ino() {
            return Err(Error::msg("Site operation lease identity changed"));
        }
    }
    let acquired = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    match acquired {
        Ok(()) => Ok(std::sync::Arc::new(file)),
        Err(std::fs::TryLockError::WouldBlock) if exclusive => Err(Error::msg(format!(
            "Site {site}: site operations are active; retry after they complete"
        ))),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(laravel::abort_with(503, "site_maintenance_active"))
        }
        Err(error) => Err(Error::msg(format!(
            "Cannot acquire site operation lease: {error}"
        ))),
    }
}

/// All participating processes in the supported single-host installation
/// use the same protected directory. A clone retains the lease through
/// blocking work even if its async caller is cancelled.
pub(crate) fn site_lease(site: Uuid, exclusive: bool) -> Result<std::sync::Arc<File>> {
    let config = laravel::config();
    config.section::<Topology>().site(site)?;
    let directory = &config.section::<SiteLeaseDirectory>().0;
    acquire_site_lease(directory, site, exclusive)
}

/// Multi-stage filesystem and Control mutations must also reject a
/// durable pending move after its owning process has exited.
pub(crate) async fn site_operation_lease(site: Uuid) -> Result<std::sync::Arc<File>> {
    let lease = site_lease(site, false)?;
    catalog::ensure_no_pending_move(site).await?;
    Ok(lease)
}

/// Compiled identity is available even without installation configuration.
/// Source is supplied by the exact-source packaging build, not guessed from
/// an installed directory, a tag, or the mutable latest release.
#[derive(serde::Serialize, schemars::JsonSchema)]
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
    finish_registration(id).await
}

pub(crate) async fn finish_registration(id: Uuid) -> Result<()> {
    crate::accounts::reconcile_registered_site(id).await.map_err(|e|
        e.context("Site registration retained; shared membership discovery reconciliation incomplete. Retry the exact registered site"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A concurrent fork/exec in the libtest process can retain a closed
    // CLOEXEC flock descriptor until exec. Check drop semantics in a fresh
    // test process, without other tests spawning children while we hold
    // leases. Keep the normal parallel test runner and production locks.
    fn isolated_lease_test(name: &str, check: impl FnOnce()) {
        const CHILD: &str = "ACHRIX_ISOLATED_LEASE_TEST";
        let name = format!("lifecycle::tests::{name}");
        let proof = format!("Completed isolated lease assertions: {name}");
        if std::env::var(CHILD).as_deref() == Ok(name.as_str()) {
            check();
            println!("{proof}");
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(CHILD, &name)
            .output()
            .expect("start isolated lease test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        // Require proof that the exact test ran: an unmatched libtest
        // filter can exit successfully without executing any assertions.
        assert!(
            output.status.success() && stdout.lines().any(|line| line == proof),
            "Isolated test {name} failed or did not run: {}\n{stdout}\n{stderr}",
            output.status
        );
    }

    #[test]
    fn site_lease_drains_only_selected_site_and_survives_cloned_owner() {
        isolated_lease_test(
            "site_lease_drains_only_selected_site_and_survives_cloned_owner",
            || {
                let dir = tempfile::tempdir().unwrap();
                let directory = dir.path().canonicalize().unwrap();
                let a = Uuid::from_u128(1);
                let b = Uuid::from_u128(2);
                let writer = acquire_site_lease(&directory, a, false).unwrap();
                let task_owner = writer.clone();
                drop(writer);
                assert!(acquire_site_lease(&directory, a, true).is_err());
                assert!(acquire_site_lease(&directory, b, true).is_ok());
                drop(task_owner);
                let capture = acquire_site_lease(&directory, a, true).unwrap();
                assert!(acquire_site_lease(&directory, a, false).is_err());
                assert!(acquire_site_lease(&directory, b, false).is_ok());
                drop(capture);
                assert!(acquire_site_lease(&directory, a, false).is_ok());
            },
        );
    }

    #[test]
    fn offline_maintenance_excludes_enrolled_processes_across_topology_replacement() {
        isolated_lease_test(
            "offline_maintenance_excludes_enrolled_processes_across_topology_replacement",
            || {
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
            },
        );
    }
}
