// SPDX-License-Identifier: MPL-2.0
//! Shared native PostgreSQL connection admission for first-use and recovery.
use laravel::{Error, Result};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;
use url::{Host, Url};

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
pub(super) struct Postgres {
    _directory: TempDir,
    service: PathBuf,
    password: Option<String>,
    protected_values: Vec<String>,
}

impl Postgres {
    pub(super) fn new(dsn: &str) -> Result<Self> {
        Self::with_capture_site(dsn, None)
    }

    pub(super) fn for_capture(dsn: &str, site: uuid::Uuid) -> Result<Self> {
        Self::with_capture_site(dsn, Some(site))
    }

    fn with_capture_site(dsn: &str, site: Option<uuid::Uuid>) -> Result<Self> {
        let url =
            Url::parse(dsn).map_err(|_| Error::msg("Invalid protected PostgreSQL connection"))?;
        if !matches!(url.scheme(), "postgres" | "postgresql") {
            return Err(Error::msg("A PostgreSQL connection URL is required"));
        }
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
        // The isolated dump connection must select the exact admitted site.
        // A DSN's service-file options take precedence over PGOPTIONS, so
        // append the scope inside the protected service itself.
        if let Some(site) = site {
            let startup = options.entry("options".to_owned()).or_default();
            if !startup.is_empty() {
                startup.push(' ');
            }
            startup.push_str(&format!("-c achrix.site_id={site}"));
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

    pub(super) fn command(&self, name: &str) -> Command {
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

    pub(super) fn diagnostic(&self, value: &[u8]) -> String {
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

    fn query_identity(&self, sql: &str) -> Result<serde_json::Value> {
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
        serde_json::from_str(actual.trim())
            .map_err(|_| Error::msg("Invalid native PostgreSQL identity output"))
    }

    pub(super) fn verify_query(&self, sql: &str, observed: &str) -> Result<()> {
        let actual = self.query_identity(sql)?;
        let expected: serde_json::Value = serde_json::from_str(observed)?;
        if actual != expected {
            return Err(Error::msg(
                "Native PostgreSQL tools resolved a different database/role/ownership than the selected site",
            ));
        }
        Ok(())
    }
}

/// Read-only restricted-login identity for pre-provisioned and installer
/// generated credentials. No schema or grants are changed by the probe.
pub(super) fn probe_runtime(dsn: &str) -> Result<serde_json::Value> {
    let pg = Postgres::new(dsn)?;
    let identity = pg.query_identity(&format!(
        "WITH role_check AS ({}) SELECT json_build_object('restricted',coalesce((SELECT valid FROM role_check),false),'database',current_database(),'database_oid',(SELECT oid FROM pg_database WHERE datname=current_database()),'role',current_user,'address',inet_server_addr()::text,'port',inet_server_port(),'server_version',current_setting('server_version_num'),'server_started',extract(epoch from pg_postmaster_start_time())::text)::text",
        crate::sites::runtime::ROLE_CHECK
    ))?;
    if identity["restricted"] != true {
        return Err(Error::msg(
            "Site runtime requires an independent restricted PostgreSQL login",
        ));
    }
    Ok(identity)
}

/// Actual native client compatibility on a selected first-use database.
/// No migrations, role changes, data dump, or persistent fixture files.
pub(super) fn probe(dsn: &str) -> Result<serde_json::Value> {
    let pg = Postgres::new(dsn)?;
    let identity = pg.query_identity("SELECT json_build_object('owned',d.datdba=r.oid AND r.rolcanlogin AND NOT r.rolsuper AND current_schema()='public','database',current_database(),'database_oid',d.oid,'role',current_user,'address',inet_server_addr()::text,'port',inet_server_port(),'server_version',current_setting('server_version_num'),'server_started',extract(epoch from pg_postmaster_start_time())::text)::text FROM pg_database d JOIN pg_roles r ON r.rolname=current_user WHERE d.datname=current_database()")?;
    if identity["owned"] != true {
        return Err(Error::msg(
            "Database connection must use its non-superuser owner and public schema",
        ));
    }
    // A real schema-only custom archive observes actual server/client
    // compatibility and pg_restore's ability to read the installed format.
    // The protected native connection directory owns these temporary bytes.
    let archive = pg._directory.path().join("schema-probe.dump");
    let result = pg
        .command("pg_dump")
        .args([
            "--schema-only",
            "--no-owner",
            "--no-privileges",
            "--format=custom",
            "--file",
        ])
        .arg(&archive)
        .stdout(Stdio::null())
        .output()
        .map_err(|e| Error::msg(format!("Cannot run native pg_dump: {e}")))?;
    if !result.status.success() {
        return Err(Error::msg(format!(
            "Native PostgreSQL schema probe failed: {}",
            pg.diagnostic(&result.stderr)
        )));
    }
    let result = Command::new("pg_restore")
        .arg("--list")
        .arg(&archive)
        .stdout(Stdio::null())
        .output()
        .map_err(|e| Error::msg(format!("Cannot run native pg_restore: {e}")))?;
    if !result.status.success() {
        return Err(Error::msg(format!(
            "Native PostgreSQL archive reader failed: {}",
            pg.diagnostic(&result.stderr)
        )));
    }
    Ok(identity)
}
