// SPDX-License-Identifier: MPL-2.0
//! Protected offline capture of one site. Native PostgreSQL and tar retain
//! database semantics, hard links and relative publication links. The outer
//! archive contains only explicit logical components, never installation
//! configuration, deployment credentials, Control DB or browser sessions.
use crate::{
    config::topology::{Scope, Topology},
    digest,
    sites::{catalog, migrations, ownership, private_root},
};
use laravel::{Error, Result, db, task};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::{NamedTempFile, TempDir};
use url::{Host, Url};
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

mod restore;
pub(crate) use restore::{restore, review as review_restore};

const FORMAT: &str = "achrix-site-capture-v1";
const DATABASE: &str = "site.dump";
const PRIVATE: &str = "private.tar.gz";
const PUBLICATION: &str = "publication.tar.gz";
const MANIFEST: &str = "manifest.json";
const IDENTITY_SQL: &str = "SELECT json_build_object('database',current_database(),'role',current_user,'address',inet_server_addr()::text,'port',inet_server_port(),'server_version',current_setting('server_version_num'),'server_start',extract(epoch FROM pg_postmaster_start_time()),'kind',kind,'identity',identity::text)::text FROM achrix_ownership WHERE singleton";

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
    publication: Option<PathBuf>,
}

fn zip_error(error: impl std::fmt::Display) -> Error {
    Error::msg(format!("Site capture ZIP: {error}"))
}

fn decoded(value: &str) -> Result<String> {
    percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .map(|value| value.into_owned())
        .map_err(|_| Error::msg("PostgreSQL connection cannot be represented by native tools"))
}

/// libpq does not expand a URI placed in PGDATABASE. A private service
/// file and explicit service name avoid exposing the protected DSN in argv
/// or retaining it in the portable bundle. Preserve supplied options;
/// native client verification diagnoses options it cannot support.
struct Postgres {
    _directory: TempDir,
    service: PathBuf,
    password: Option<String>,
    protected_values: Vec<String>,
}

impl Postgres {
    fn new(dsn: &str) -> Result<Self> {
        let url =
            Url::parse(dsn).map_err(|_| Error::msg("Invalid protected PostgreSQL connection"))?;
        let mut options = BTreeMap::new();
        if let Some(host) = url.host() {
            let host = match host {
                Host::Domain(value) => decoded(value)?,
                Host::Ipv4(value) => value.to_string(),
                Host::Ipv6(value) => value.to_string(),
            };
            options.insert("host".to_owned(), host);
        }
        if let Some(port) = url.port() {
            options.insert("port".to_owned(), port.to_string());
        }
        if !url.username().is_empty() {
            options.insert("user".to_owned(), decoded(url.username())?);
        }
        if let Some(password) = url.password() {
            options.insert("password".to_owned(), decoded(password)?);
        }
        let database = decoded(url.path().strip_prefix('/').unwrap_or(url.path()))?;
        if !database.is_empty() {
            options.insert("dbname".to_owned(), database);
        }
        for (key, value) in url.query_pairs() {
            options.insert(key.into_owned(), value.into_owned());
        }
        let password = options.remove("password");
        let mut protected_values = vec![dsn.to_owned()];
        if let Some(password) = &password {
            protected_values.push(password.clone());
        }
        if let Some(password) = options.get("sslpassword") {
            protected_values.push(password.clone());
        }
        let directory = tempfile::tempdir()?;
        let service = directory.path().join("pg_service.conf");
        let mut file = File::create_new(&service)?;
        writeln!(file, "[achrix]")?;
        for (key, value) in options {
            if key.is_empty()
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || value.contains(['\r', '\n', '\0'])
                || value.trim() != value
            {
                return Err(Error::msg(
                    "PostgreSQL connection contains an option that cannot be represented by a native service file; use a compatible native connection configuration",
                ));
            }
            writeln!(file, "{key}={value}")?;
        }
        file.sync_all()?;
        Ok(Self {
            _directory: directory,
            service,
            password,
            protected_values,
        })
    }

    fn command(&self, name: &str) -> Command {
        let mut command = Command::new(name);
        // Do not let an unrelated shell's libpq environment select another
        // database or password. The protected selected connection owns it.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("PG") {
                command.env_remove(key);
            }
        }
        command.env("PGSERVICEFILE", &self.service);
        if let Some(password) = &self.password {
            command.env("PGPASSWORD", password);
        }
        command.args(["--dbname=service=achrix", "--no-password"]);
        command
    }

    fn diagnostic(&self, value: &[u8]) -> String {
        let mut value = String::from_utf8_lossy(value).into_owned();
        for secret in self
            .protected_values
            .iter()
            .filter(|value| !value.is_empty())
        {
            value = value.replace(secret, "[redacted]");
        }
        value.trim().to_owned()
    }

    fn verify(&self, observed: &str) -> Result<()> {
        self.verify_query(IDENTITY_SQL, observed)
    }

    fn verify_query(&self, sql: &str, observed: &str) -> Result<()> {
        let output = self
            .command("psql")
            .args(["-X", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-c", sql])
            .output()
            .map_err(|e| Error::msg(format!("Cannot run native psql: {e}")))?;
        if !output.status.success() {
            return Err(Error::msg(format!(
                "Native PostgreSQL connection verification failed: {}",
                self.diagnostic(&output.stderr)
            )));
        }
        let actual = String::from_utf8(output.stdout)
            .map_err(|_| Error::msg("Invalid native PostgreSQL identity output"))?;
        let actual: serde_json::Value = serde_json::from_str(actual.trim())?;
        let expected: serde_json::Value = serde_json::from_str(observed)?;
        if actual != expected {
            return Err(Error::msg(
                "Native PostgreSQL tools resolved a different database/role/ownership than the selected site",
            ));
        }
        Ok(())
    }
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

fn tar(root: &Path) -> Command {
    let mut command = Command::new("tar");
    command.env_remove("TAR_OPTIONS");
    command
        .args(["--format=posix", "-czf", "-", "-C"])
        .arg(root)
        .arg(".");
    command
}

fn write_bundle(
    mut manifest: Manifest,
    output: PathBuf,
    private: PathBuf,
    publication: Option<PathBuf>,
    postgres: Postgres,
    observed: String,
) -> Result<Capture> {
    postgres.verify(&observed)?;
    let parent = output.parent().expect("absolute capture output");
    let mut pending = NamedTempFile::new_in(parent)?;
    {
        let mut archive = ZipWriter::new(pending.as_file_mut());
        let mut dump = postgres.command("pg_dump");
        dump.args(["--format=custom", "--no-owner", "--no-acl"]);
        manifest.components.insert(
            DATABASE.into(),
            component(&mut archive, DATABASE, dump, Some(&postgres))?,
        );
        manifest.components.insert(
            PRIVATE.into(),
            component(&mut archive, PRIVATE, tar(&private), None)?,
        );
        if let Some(publication) = publication {
            manifest.components.insert(
                PUBLICATION.into(),
                component(&mut archive, PUBLICATION, tar(&publication), None)?,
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
        || manifest
            .components
            .keys()
            .any(|name| !matches!(name.as_str(), DATABASE | PRIVATE | PUBLICATION))
        || archive.len() != manifest.components.len() + 1
    {
        return Err(Error::msg(
            "Site capture manifest/component inventory differs",
        ));
    }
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
        ownership::physical_identity(&db::connection(&scope.connection_name())?).await?;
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
        publication,
    })
}

/// Requires the exclusive installation runtime lease acquired by main.
/// All participating writers are stopped for this native local profile;
/// unregistered external/older writers must be stopped by the operator.
pub(crate) async fn capture(
    site: Uuid,
    requested: PathBuf,
    operation: Option<Uuid>,
    expected_review: Option<&str>,
) -> Result<Capture> {
    let config = laravel::config();
    if config.get::<super::OfflineMaintenance>().is_none() {
        return Err(Error::msg(
            "Run capture directly through the protected offline host command",
        ));
    }
    let topology = config.section::<Topology>();
    let scope = Scope::Site(site);
    let reviewed = review(site, requested, operation).await?;
    if expected_review.is_some_and(|expected| expected != reviewed.review_digest) {
        return Err(Error::msg(
            "Capture review changed; review the current selected source and output again",
        ));
    }
    if let Some(retained) = reviewed.retained {
        return Ok(retained);
    }
    let connection = db::connection(&scope.connection_name())?;
    if ownership::physical_identity(&connection).await? != reviewed.database_identity {
        return Err(Error::msg("Capture PostgreSQL target changed since review"));
    }
    let observed: String = connection
        .query(IDENTITY_SQL)
        .scalar()
        .await?
        .ok_or_else(|| Error::msg("Cannot observe selected PostgreSQL identity"))?;
    let postgres_version: String = connection
        .query("SELECT current_setting('server_version_num')")
        .scalar()
        .await?
        .ok_or_else(|| Error::msg("Cannot observe PostgreSQL version"))?;
    // Verify actual retained references before writing the portable archive.
    crate::media::maintenance::verify_capture(site).await?;
    crate::themes::store::verify_capture(site).await?;
    crate::publication::maintenance::verify_capture(site).await?;
    let postgres = Postgres::new(topology.site_database_url(site)?)?;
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
        migrations: migrations::expected(scope)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        components: BTreeMap::new(),
    };
    task::spawn_blocking(move || {
        write_bundle(
            manifest,
            reviewed.output,
            reviewed.private,
            reviewed.publication,
            postgres,
            observed,
        )
    })
    .await?
}
