// SPDX-License-Identifier: MPL-2.0
//! Protected scoped capture of one site. Native PostgreSQL and tar retain
//! database semantics, hard links and relative publication links. The outer
//! archive contains only explicit logical components, never installation
//! configuration, deployment credentials, Control DB or browser sessions.
use super::postgres::Postgres;
use crate::{
    config::topology::{SchemaKind, Scope, Topology},
    digest,
    sites::{catalog, migrations, ownership, private_root},
};
use laravel::{Error, Result, task};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

mod projection;
mod relocation;
mod restore;
pub(crate) use relocation::{move_site_placement, review_move};
pub(crate) use restore::{check_cancel, restore, review as review_restore};

const FORMAT: &str = "achrix-site-capture-v11";
const DATABASE: &str = "site.dump";
const PRIVATE: &str = "private.tar.gz";
const MEDIA: &str = "media.tar.gz";
const PUBLICATION: &str = "publication.tar.gz";
const MANIFEST: &str = "manifest.json";
const IDENTITY_SQL: &str = "SELECT json_build_object('database',current_database(),'role',current_user,'address',inet_server_addr()::text,'port',inet_server_port(),'server_version',current_setting('server_version_num'),'server_start',extract(epoch FROM pg_postmaster_start_time()),'kind',kind,'identity',identity::text,'installation',installation_id::text,'instance',instance_id::text,'placement',placement,'site',site_id::text,'epoch',placement_epoch)::text FROM achrix_ownership CROSS JOIN site_enrollments WHERE singleton";

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Component {
    sha256: String,
    bytes: i64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Build {
    product: String,
    version: String,
    source_commit: Option<String>,
    target: String,
    profile: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    site: Uuid,
    source_installation: Uuid,
    /// An optional exact operation identity permits acknowledgement recovery
    /// of a locally retained capture. It is not a source trust credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture_operation: Option<Uuid>,
    public_address: String,
    management_address: String,
    preview_address: Option<String>,
    enabled: bool,
    session_idle_minutes: Option<i32>,
    build: Build,
    postgres_version: String,
    migrations: Vec<String>,
    relations: Vec<projection::Relation>,
    components: BTreeMap<String, Component>,
}

#[derive(Serialize)]
pub(crate) struct Capture {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: i64,
    pub retained_match: bool,
    site: Uuid,
    source_installation: Uuid,
    capture_operation: Option<Uuid>,
    build: Build,
}

impl Capture {
    fn verified(
        path: PathBuf,
        manifest: Manifest,
        sha256: String,
        bytes: i64,
        retained_match: bool,
    ) -> Self {
        Self {
            path,
            sha256,
            bytes,
            retained_match,
            site: manifest.site,
            source_installation: manifest.source_installation,
            capture_operation: manifest.capture_operation,
            build: manifest.build,
        }
    }
}

/// A protected, read-only review of the actual selected source and output.
/// No snapshot or writer drain is implied by a plan.
#[derive(Serialize)]
pub(crate) struct CapturePlan {
    site: Uuid,
    source_installation: Uuid,
    capture_operation: Option<Uuid>,
    output: PathBuf,
    public_address: String,
    management_address: String,
    preview_address: Option<String>,
    enabled: bool,
    database_identity: String,
    review_digest: String,
    retained: Option<Capture>,
    #[serde(skip)]
    private: PathBuf,
    #[serde(skip)]
    media: PathBuf,
    #[serde(skip)]
    publication: Option<PathBuf>,
}

fn zip_error(error: impl std::fmt::Display) -> Error {
    Error::msg(format!("Site capture ZIP: {error}"))
}

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true)
        .unix_permissions(0o600)
}

/// Stream native subprocess output directly into one ZIP component. Stderr
/// is collected separately on disk, and a failed child never commits a
/// seemingly valid partial archive. No shell command or corpus-sized buffer.
fn component(
    archive: &mut ZipWriter<&mut File>,
    name: &str,
    mut command: Command,
    postgres: Option<&Postgres>,
) -> Result<Component> {
    archive.start_file(name, options()).map_err(zip_error)?;
    let mut diagnostic = tempfile::tempfile()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(diagnostic.try_clone()?)
        .spawn()
        .map_err(|error| {
            Error::msg(format!(
                "Cannot start native capture component {name}: {error}"
            ))
        })?;
    let copied = digest::copy(
        child.stdout.take().expect("piped native output"),
        &mut *archive,
    );
    if copied.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let (sha256, bytes) = copied?;
    if !status.success() {
        use std::io::Seek;
        diagnostic.rewind()?;
        let mut raw = Vec::new();
        diagnostic.take(64 * 1024).read_to_end(&mut raw)?;
        let message = postgres.map_or_else(
            || String::from_utf8_lossy(&raw).trim().to_owned(),
            |pg| pg.diagnostic(&raw),
        );
        return Err(Error::msg(format!(
            "Native capture component {name} failed ({status}): {message}"
        )));
    }
    Ok(Component { sha256, bytes })
}

fn publication_tar(root: &Path) -> Command {
    let mut command = Command::new("tar");
    command.env_remove("TAR_OPTIONS");
    command
        // Native public traffic continues during capture. This mutable,
        // host-local journal has no role in a restored generation.
        .args([
            "--format=posix",
            "--anchored",
            "--exclude=./missing-paths.log",
            // Availability belongs to the local Control registration.
            "--exclude=./.achrix-disabled",
            "-czf",
            "-",
            "-C",
        ])
        .arg(root)
        .arg(".");
    command
}

// Logical capture components are independent of physical placement.
// The private component must not include a retained Media source tree
// after a relocation; all selected Media bytes come from its authority.
fn private_tar(root: &Path) -> Command {
    let mut command = Command::new("tar");
    command.env_remove("TAR_OPTIONS");
    command
        .args([
            "--format=posix",
            "--exclude=./media",
            "--exclude=./.achrix-media.lock",
            "-czf",
            "-",
            "-C",
        ])
        .arg(root)
        .arg(".");
    command
}

fn media_tar(root: &Path) -> Result<Command> {
    let mut command = Command::new("tar");
    command.env_remove("TAR_OPTIONS");
    command
        .args(["--format=posix", "-czf", "-", "-C"])
        .arg(root);
    let mut selected = false;
    for name in ["media", ".achrix-media.lock"] {
        let path = root.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta)
                if path.canonicalize()? == path
                    && if name == "media" {
                        meta.file_type().is_dir()
                    } else {
                        meta.file_type().is_file()
                    } =>
            {
                command.arg(name);
                selected = true;
            }
            Ok(_) => return Err(Error::msg("Invalid selected Media capture root entry")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if !selected {
        command.args(["--files-from", "/dev/null"]);
    }
    Ok(command)
}

fn write_bundle(
    mut manifest: Manifest,
    output: PathBuf,
    private: PathBuf,
    media: PathBuf,
    publication: Option<PathBuf>,
    postgres: Postgres,
    observed: String,
) -> Result<Capture> {
    let selected_identity = format!("{IDENTITY_SQL} AND site_id='{}'::uuid", manifest.site);
    postgres.verify_query(&selected_identity, &observed)?;
    postgres.verify_query(
        "SELECT json_build_object('site',public.achrix_current_site()::text)::text",
        &serde_json::json!({"site": manifest.site}).to_string(),
    )?;
    let parent = output.parent().expect("absolute capture output");
    let mut pending = NamedTempFile::new_in(parent)?;
    {
        let mut archive = ZipWriter::new(pending.as_file_mut());
        let mut dump = postgres.command("pg_dump");
        projection::dump_arguments(&mut dump, &manifest.relations);
        manifest.components.insert(
            DATABASE.into(),
            component(&mut archive, DATABASE, dump, Some(&postgres))?,
        );
        manifest.components.insert(
            PRIVATE.into(),
            component(&mut archive, PRIVATE, private_tar(&private), None)?,
        );
        manifest.components.insert(
            MEDIA.into(),
            component(&mut archive, MEDIA, media_tar(&media)?, None)?,
        );
        if let Some(publication) = publication {
            manifest.components.insert(
                PUBLICATION.into(),
                component(
                    &mut archive,
                    PUBLICATION,
                    publication_tar(&publication),
                    None,
                )?,
            );
        }
        archive.start_file(MANIFEST, options()).map_err(zip_error)?;
        serde_json::to_writer(&mut archive, &manifest)?;
        archive.finish().map_err(zip_error)?;
    }
    pending.as_file().sync_all()?;
    // Verify exactly the staged bytes before making the selected output visible.
    let (manifest, sha256, bytes) = verify_file(pending.path(), None)?;
    pending
        .persist_noclobber(&output)
        .map_err(|error| Error::msg(format!("Capture output was not replaced: {}", error.error)))?
        .sync_all()?;
    File::open(parent)?.sync_all()?;
    Ok(Capture::verified(output, manifest, sha256, bytes, false))
}

/// Verify outer archive integrity and exact component identity without
/// extracting or executing a database dump. A matching digest is not
/// authentication of the source or authorization to restore it.
fn verify_file(path: &Path, expected: Option<&str>) -> Result<(Manifest, String, i64)> {
    verify_open(&mut File::open(path)?, expected)
}

fn verify_open(file: &mut File, expected: Option<&str>) -> Result<(Manifest, String, i64)> {
    let (mut archive, manifest, actual, size) = open_capture(file, expected)?;
    for (name, expected) in &manifest.components {
        let (sha256, bytes) =
            digest::copy(archive.by_name(name).map_err(zip_error)?, std::io::sink())?;
        if expected.sha256 != sha256 || expected.bytes != bytes {
            return Err(Error::msg(format!(
                "Site capture component identity differs: {name}"
            )));
        }
    }
    Ok((manifest, actual, size))
}

/// Check the envelope and exact entry inventory once; callers either verify
/// constituent bytes directly or verify them while staging for restoration.
fn open_capture<'a>(
    file: &'a mut File,
    expected: Option<&str>,
) -> Result<(ZipArchive<&'a mut File>, Manifest, String, i64)> {
    use std::io::Seek;
    file.rewind()?;
    let (actual, size) = digest::copy(&mut *file, std::io::sink())?;
    if expected.is_some_and(|expected| actual != expected) {
        return Err(Error::msg(
            "Site capture SHA-256 differs from the expected identity",
        ));
    }
    file.rewind()?;
    let mut archive = ZipArchive::new(file).map_err(zip_error)?;
    let manifest: Manifest =
        serde_json::from_reader(archive.by_name(MANIFEST).map_err(zip_error)?)?;
    if manifest.format != FORMAT
        || manifest.build.product != "achrix"
        || manifest
            .session_idle_minutes
            .is_some_and(|minutes| minutes <= 0)
        || !manifest.components.contains_key(DATABASE)
        || !manifest.components.contains_key(PRIVATE)
        || !manifest.components.contains_key(MEDIA)
        || manifest
            .components
            .keys()
            .any(|name| !matches!(name.as_str(), DATABASE | PRIVATE | MEDIA | PUBLICATION))
        || archive.len() != manifest.components.len() + 1
    {
        return Err(Error::msg(
            "Site capture manifest/component inventory differs",
        ));
    }
    projection::validate_inventory(&manifest.relations)?;
    let mut names = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?.into_owned();
        if !entry.is_file() || !names.insert(name.clone()) {
            return Err(Error::msg(
                "Site capture contains duplicate or non-file entries",
            ));
        }
        if name == MANIFEST {
            continue;
        }
        if !manifest.components.contains_key(&name) {
            return Err(Error::msg("Unexpected site capture component"));
        }
    }
    Ok((archive, manifest, actual, size))
}

pub(crate) fn verify(path: &Path, expected: &str, json: bool) -> Result<String> {
    let (manifest, actual, bytes) = verify_file(path, Some(expected))?;
    if json {
        return Ok(serde_json::to_string(&Capture::verified(
            path.to_owned(),
            manifest,
            actual,
            bytes,
            true,
        ))?);
    }
    Ok(format!(
        "Site {} — {} — {} verified components; source trust and restore not verified",
        manifest.site,
        manifest.public_address,
        manifest.components.len()
    ))
}

/// Review with the same topology, ownership and path checks used by
/// capture. Existing ordinary captures are never overwritten. An exact
/// operation retry may observe its private, verified retained bundle.
pub(crate) async fn review(
    site: Uuid,
    requested: PathBuf,
    operation: Option<Uuid>,
) -> Result<CapturePlan> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let scope = Scope::Site(site);
    let registered = catalog::find(&site.to_string())
        .await?
        .ok_or_else(|| Error::msg("Site is not registered"))?;
    ownership::verify_ready(topology, scope).await?;
    private_root::verify(topology, site)?;
    let private = topology.private_root(site, &config.app.public_path(""))?;
    let media_target = crate::media::placement::target(topology, site).await?;
    let media = crate::media::placement::root(site).await?;
    let publication = private_root::verify_publication(topology, site)?;
    let name = requested
        .file_name()
        .ok_or_else(|| Error::msg("Capture output must name a file"))?;
    let output = topology.capture_parent(&requested, &config)?.join(name);
    let source_installation = topology.identity(Scope::Control);
    let retained = match fs::symlink_metadata(&output) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
        Ok(meta) => {
            let id = operation.ok_or_else(|| {
                Error::msg("Capture output exists; no retained file will be replaced")
            })?;
            if !meta.is_file() {
                return Err(Error::msg(
                    "Capture retry requires a retained regular file; no file will be replaced",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(Error::msg(
                        "Capture retry requires the original protected file permissions",
                    ));
                }
            }
            let path = output.clone();
            Some(task::spawn_blocking(move || -> Result<Capture> {
                let mut file = File::open(&path)?;
                let (manifest, actual, bytes) = verify_open(&mut file, None)?;
                if manifest.site != site || manifest.source_installation != source_installation || manifest.capture_operation != Some(id) {
                    return Err(Error::msg("Retained capture does not match this exact site/installation/operation; no file will be replaced"));
                }
                // Confirm durability even if the original invocation lost
                // its acknowledgement immediately after the file commit.
                file.sync_all()?;
                File::open(path.parent().expect("absolute capture output"))?.sync_all()?;
                Ok(Capture::verified(path, manifest, actual, bytes, true))
            }).await??)
        }
    };
    let database_identity =
        ownership::physical_identity(&catalog::effective_owner(topology, site).await?).await?;
    let public_address = registered.public_binding()?.address();
    let management_address = registered.management_binding()?.address();
    let preview_address = registered
        .preview_binding()?
        .map(|binding| binding.address());
    let review_digest = crate::digest::bytes(&serde_json::to_vec(&(
        topology.revision(),
        site,
        source_installation,
        operation,
        &output,
        &public_address,
        &management_address,
        &preview_address,
        registered.enabled,
        &database_identity,
        &media_target,
    ))?);
    Ok(CapturePlan {
        site,
        source_installation,
        capture_operation: operation,
        output,
        public_address,
        management_address,
        preview_address,
        enabled: registered.enabled,
        database_identity,
        review_digest,
        retained,
        private,
        media,
        publication,
    })
}

/// Keep the installation enrolled, but drain only the selected site.
/// The local site lease covers admitted domain work and filesystem stages;
/// the native enrollment row additionally fences transactions on the real
/// physical backend. Static publication readers need not stop.
pub(crate) async fn capture(
    site: Uuid,
    requested: PathBuf,
    operation: Option<Uuid>,
    expected_review: Option<&str>,
) -> Result<Capture> {
    let config = laravel::config();
    if config.get::<super::ScopedMaintenance>().is_none() {
        return Err(Error::msg(
            "Run capture directly through the protected host command",
        ));
    }
    let lease = super::site_lease(site, true)?;
    let expected_review = expected_review.map(str::to_owned);
    // Keep both the local operation lease and the native transaction alive
    // when an awaiting caller is cancelled during the blocking archive.
    task::spawn(async move {
        let capture_lease = lease;
        let reviewed = review(site, requested, operation).await?;
        if expected_review.as_deref().is_some_and(|expected| expected != reviewed.review_digest) {
            return Err(Error::msg(
                "Capture review changed; review the current selected source and output again",
            ));
        }
        if let Some(retained) = reviewed.retained {
            return Ok(retained);
        }
        let config = laravel::config();
        let topology = config.section::<Topology>();
        let placement = catalog::data_placement(topology, site).await?
            .ok_or_else(|| Error::msg("Site is not registered"))?;
        let data = crate::sites::data::Data::lifecycle(site)?;
        data.read(async |connection| {
            let key = site.to_string();
            let locked = laravel::db::query!(connection,
                "SELECT placement_epoch FROM public.site_enrollments WHERE site_id={key}::uuid FOR UPDATE")
                .scalar::<i64>().await?;
            if locked != Some(placement.epoch)
                || catalog::data_placement(topology, site).await?.as_ref() != Some(&placement)
            {
                return Err(Error::msg("Effective site placement changed during capture admission"));
            }
            if ownership::physical_identity(connection).await? != reviewed.database_identity {
                return Err(Error::msg("Capture PostgreSQL target changed since review"));
            }
            let selected_identity = format!("{IDENTITY_SQL} AND site_id='{site}'::uuid");
            let observed: String = connection
                .query(laravel::db::AssertSqlSafe(selected_identity))
                .scalar()
                .await?
                .ok_or_else(|| Error::msg("Cannot observe selected PostgreSQL identity"))?;
            let postgres_version: String = connection
                .query("SELECT current_setting('server_version_num')")
                .scalar()
                .await?
                .ok_or_else(|| Error::msg("Cannot observe PostgreSQL version"))?;
            // These nested protected reads join the same native transaction.
            crate::media::maintenance::verify_capture(site).await?;
            crate::themes::store::verify_capture(site).await?;
            crate::publication::maintenance::verify_capture(site).await?;
            let postgres = Postgres::for_capture(topology.data_pool_url(placement.pool_id()?)?, site)?;
            let build = serde_json::from_value(serde_json::to_value(super::build_info())?)?;
            let manifest = Manifest {
                format: FORMAT.into(),
                site,
                source_installation: reviewed.source_installation,
                capture_operation: reviewed.capture_operation,
                public_address: reviewed.public_address,
                management_address: reviewed.management_address,
                preview_address: reviewed.preview_address,
                enabled: reviewed.enabled,
                session_idle_minutes: crate::sessions::captured_override(site).await?,
                build,
                postgres_version,
                migrations: migrations::expected(SchemaKind::Site)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                relations: projection::inspect(connection).await?,
                components: BTreeMap::new(),
            };
            let archive_lease = capture_lease.clone();
            task::spawn_blocking(move || {
                let _lease = archive_lease;
                write_bundle(
                    manifest,
                    reviewed.output,
                    reviewed.private,
                    reviewed.media,
                    reviewed.publication,
                    postgres,
                    observed,
                )
            }).await?
        }).await
    }).await?
}
