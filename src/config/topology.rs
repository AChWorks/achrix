// SPDX-License-Identifier: MPL-2.0
use crate::sites::binding::Binding;
use laravel::{
    Error, Result,
    config::{
        Config,
        database::{ConnectionConfig, Database},
        filesystems::DiskConfig,
    },
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use url::Url;
use uuid::Uuid;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSiteBinding {
    id: String,
    data_pool_id: String,
    pub private_root: PathBuf,
    #[serde(default)]
    pub publication_root: Option<PathBuf>,
}

/// A physical site-data pool has a stable configured identity independently
/// of the logical sites that use it. Keep connection credentials protected.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDataPool {
    id: String,
    database_url: String,
    #[serde(default)]
    runtime_database_url: Option<String>,
}

#[derive(Clone)]
struct DataPool {
    owner_url: Option<String>,
    runtime_url: Option<String>,
}

#[derive(Clone)]
pub struct SiteBinding {
    data_pool_id: Uuid,
    pub private_root: PathBuf,
    pub publication_root: Option<PathBuf>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTopology {
    installation_id: String,
    control_database_url: String,
    #[serde(default)]
    control_management_url: Option<String>,
    #[serde(default)]
    trusted_proxies: Vec<String>,
    #[serde(default)]
    trusted_hosts: Option<Vec<String>>,
    #[serde(default)]
    site_data_pools: Vec<RawDataPool>,
    #[serde(default)]
    sites: Vec<RawSiteBinding>,
}

// Physical connection bindings are protected installation configuration. The
// Control catalog, not this file, owns site inventory and ingress declarations.
#[derive(Clone)]
pub struct Topology {
    revision: String,
    installation_id: Uuid,
    control_database_url: String,
    control_management: Option<Binding>,
    trusted_proxies: Vec<String>,
    trusted_hosts: Option<Vec<String>>,
    site_data_pools: BTreeMap<Uuid, DataPool>,
    sites: BTreeMap<Uuid, SiteBinding>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Control,
    Site(Uuid),
}

impl Scope {
    pub fn parse(value: &str) -> Result<Self> {
        if value == "control" {
            return Ok(Self::Control);
        }
        let id = value
            .strip_prefix("site:")
            .ok_or_else(|| Error::msg("Expected control or site:<UUID>"))?;
        Ok(Self::Site(parse_id(id)?))
    }

    pub fn key(self) -> String {
        match self {
            Self::Control => "control".into(),
            Self::Site(id) => format!("site:{id}"),
        }
    }

    pub fn kind(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Site(_) => "site",
        }
    }
}

pub fn parse_id(value: &str) -> Result<Uuid> {
    let id = Uuid::parse_str(value).map_err(|_| Error::msg("Invalid UUID"))?;
    if id.is_nil() {
        return Err(Error::msg("A durable identity cannot be nil"));
    }
    Ok(id)
}

/// Resolve an explicitly selected logical scope through the protected
/// physical registry. Domain callers still enforce their owning authority.
pub fn database_connection(scope: Scope) -> Result<laravel::db::Connection> {
    laravel::config().section::<Topology>().connection(scope)
}

fn check_database_url(value: &str) -> Result<()> {
    let url = Url::parse(value).map_err(|_| Error::msg("Invalid PostgreSQL connection URL"))?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Err(Error::msg("A PostgreSQL connection URL is required"));
    }
    Ok(())
}

impl Topology {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)
            .map_err(|e| Error::msg(format!("Cannot read topology configuration: {e}")))?;
        Self::from_json(&bytes)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let raw: RawTopology = serde_json::from_slice(bytes).map_err(|e| {
            Error::msg(format!(
                "Invalid topology configuration at line {}, column {}",
                e.line(),
                e.column()
            ))
        })?;
        let installation_id = parse_id(&raw.installation_id)?;
        check_database_url(&raw.control_database_url)?;
        let control_management = raw
            .control_management_url
            .as_deref()
            .map(Binding::parse)
            .transpose()?;
        // Validate operator-supplied proxy networks through the same native
        // API that installs trust. No guessed networks or automatic wildcard.
        laravel::http::MiddlewareConfig::default()
            .try_trust_proxies(&raw.trusted_proxies)
            .map_err(|e| Error::msg(format!("Invalid ingress proxy configuration: {e}")))?;
        let mut site_data_pools = BTreeMap::new();
        for pool in raw.site_data_pools {
            let id = parse_id(&pool.id)?;
            check_database_url(&pool.database_url)?;
            if let Some(runtime) = &pool.runtime_database_url {
                check_database_url(runtime)?;
            }
            if site_data_pools
                .insert(
                    id,
                    DataPool {
                        owner_url: Some(pool.database_url),
                        runtime_url: pool.runtime_database_url,
                    },
                )
                .is_some()
            {
                return Err(Error::msg(format!(
                    "Duplicate site-data pool identity {id}"
                )));
            }
        }
        let mut sites = BTreeMap::new();
        for binding in raw.sites {
            let id = parse_id(&binding.id)?;
            let data_pool_id = parse_id(&binding.data_pool_id)?;
            if !site_data_pools.contains_key(&data_pool_id) {
                return Err(Error::msg(format!(
                    "Site {id}: unknown configured data pool {data_pool_id}"
                )));
            }
            if !binding.private_root.is_absolute() {
                return Err(Error::msg(format!(
                    "Site {id}: private root must be absolute"
                )));
            }
            if binding
                .publication_root
                .as_ref()
                .is_some_and(|root| !root.is_absolute())
            {
                return Err(Error::msg(format!(
                    "Site {id}: publication root must be absolute"
                )));
            }
            let binding = SiteBinding {
                data_pool_id,
                private_root: binding.private_root,
                publication_root: binding.publication_root,
            };
            if sites.insert(id, binding).is_some() {
                return Err(Error::msg(format!("Duplicate site identity {id}")));
            }
        }
        let mut roots: Vec<_> = sites
            .iter()
            .flat_map(|(id, binding)| {
                std::iter::once((&binding.private_root, id))
                    .chain(binding.publication_root.iter().map(move |root| (root, id)))
            })
            .collect();
        roots.sort_unstable();
        for pair in roots.windows(2) {
            if pair[1].0.starts_with(pair[0].0) {
                return Err(Error::msg(format!(
                    "Site {}: private roots overlap or a publication root overlaps another configured root",
                    pair[1].1
                )));
            }
        }
        let revision = crate::digest::bytes(bytes);
        Ok(Self {
            revision,
            installation_id,
            control_database_url: raw.control_database_url,
            control_management,
            trusted_proxies: raw.trusted_proxies,
            trusted_hosts: raw.trusted_hosts,
            site_data_pools,
            sites,
        })
    }

    /// Internal optimistic precondition for the exact protected configuration.
    /// Do not print the digest or the configuration it binds.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn identity(&self, scope: Scope) -> Uuid {
        match scope {
            Scope::Control => self.installation_id,
            Scope::Site(id) => id,
        }
    }

    /// The physical owner identity is deliberately not the logical site ID.
    pub(crate) fn database_identity(&self, scope: Scope) -> Result<Uuid> {
        match scope {
            Scope::Control => Ok(self.installation_id),
            Scope::Site(site) => self.site_data_pool(site),
        }
    }

    pub fn control_management(&self) -> Option<&Binding> {
        self.control_management.as_ref()
    }

    // Deployment ingress trust and catalog ownership are different layers.
    // Native host restrictions do not establish a site or account grant.
    pub fn configure_ingress(&self, middleware: &mut laravel::http::MiddlewareConfig) {
        middleware.trust_proxies(&self.trusted_proxies);
        if let Some(hosts) = &self.trusted_hosts {
            middleware.trust_hosts(hosts.clone());
        }
    }

    pub fn site(&self, id: Uuid) -> Result<&SiteBinding> {
        self.sites
            .get(&id)
            .ok_or_else(|| Error::msg(format!("Site {id}: no configured physical binding")))
    }

    /// Native capture uses the same protected connection as the owning
    /// site; this value must never enter output, receipts or command argv.
    pub(crate) fn site_database_url(&self, id: Uuid) -> Result<&str> {
        self.data_pool_url(self.site_data_pool(id)?)
    }

    /// A portable capture contains credentials and private site data. Never
    /// create it inside a configured site root or native public serving path.
    pub(crate) fn capture_parent(&self, output: &Path, config: &Config) -> Result<PathBuf> {
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        let mut roots = vec![resolve_path(&config.app.public_path(""))?];
        for disk in config.filesystems.disks.values() {
            if let DiskConfig::Local(disk) = disk
                && disk.public
                && disk.mount.is_some()
            {
                roots.push(resolve_path(&config.app.base_path.join(&disk.root))?);
            }
        }
        for site in self.sites.values() {
            for root in std::iter::once(&site.private_root).chain(site.publication_root.iter()) {
                roots.push(resolve_path(root)?);
            }
        }
        if roots.iter().any(|root| parent.starts_with(root)) {
            return Err(Error::msg(
                "Capture output must be outside site and public serving roots",
            ));
        }
        Ok(parent)
    }

    pub(crate) fn site_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.sites.keys().copied()
    }

    pub fn site_data_pool(&self, site: Uuid) -> Result<Uuid> {
        Ok(self.site(site)?.data_pool_id)
    }

    fn data_pool_url(&self, pool: Uuid) -> Result<&str> {
        self.site_data_pools
            .get(&pool)
            .ok_or_else(|| Error::msg(format!("Unknown configured data pool {pool}")))?
            .owner_url
            .as_deref()
            .ok_or_else(|| {
                Error::msg("Protected owner connection is not available in serving composition")
            })
    }

    fn pool_connection_name(pool: Uuid) -> String {
        format!("site-pool:{pool}")
    }

    /// Physical native connection identity, not an actor/site scope key.
    /// The current dedicated schema still verifies its logical site owner
    /// before ordinary operations. Catalog enrollment and transaction-local
    /// tenant admission are introduced by the foundation refactor, not by
    /// treating a configured binding alone as authorization.
    pub fn connection_name(&self, scope: Scope) -> Result<String> {
        match scope {
            Scope::Control => Ok("control".into()),
            Scope::Site(site) => Ok(Self::pool_connection_name(self.site_data_pool(site)?)),
        }
    }

    pub(crate) fn data_pool_connection(&self, pool: Uuid) -> Result<laravel::db::Connection> {
        self.data_pool_url(pool)?;
        laravel::db::connection(&Self::pool_connection_name(pool))
    }

    /// A pool can have a separate restricted connection for ordinary domain
    /// operations. The owner connection is retained for protected lifecycle
    /// commands only when this profile is selected.
    pub(crate) fn runtime_config(&self, site: Uuid) -> Result<Option<ConnectionConfig>> {
        let pool = self.site_data_pool(site)?;
        Ok(self
            .site_data_pools
            .get(&pool)
            .and_then(|pool| pool.runtime_url.as_ref())
            .map(|url| ConnectionConfig::new(url.clone())))
    }

    fn runtime_connection_name(pool: Uuid) -> String {
        format!("site-runtime:{pool}")
    }

    pub(crate) fn runtime_connection(&self, site: Uuid) -> Result<Option<laravel::db::Connection>> {
        if self.runtime_config(site)?.is_none() {
            return Ok(None);
        }
        laravel::db::connection(&Self::runtime_connection_name(self.site_data_pool(site)?))
            .map(Some)
    }

    /// An on-demand Control observation is never a named migration target.
    pub(crate) fn migration_control_connection(&self) -> Result<laravel::db::Connection> {
        laravel::db::manager().connect(ConnectionConfig::new(self.control_database_url.clone()))
    }

    pub fn connection(&self, scope: Scope) -> Result<laravel::db::Connection> {
        laravel::db::connection(&self.connection_name(scope)?)
    }

    /// Ordinary serving does not register or retain site-owner DSNs for
    /// pools with the restricted profile. Protected CLI/lifecycle loads
    /// the original topology separately. The protected file remains
    /// readable by the trusted installation OS identity; this is not an
    /// OS-process sandbox or a substitute for native role enforcement.
    pub fn serving(mut self) -> Self {
        for pool in self.site_data_pools.values_mut() {
            if pool.runtime_url.is_some() {
                pool.owner_url = None;
            }
        }
        self
    }

    pub fn database(&self, migration_target: Option<Scope>) -> Result<Database> {
        let mut database = Database {
            default: self.connection_name(migration_target.unwrap_or(Scope::Control))?,
            ..Database::default()
        };
        if migration_target.is_none() || migration_target == Some(Scope::Control) {
            database.add_connection(
                "control",
                ConnectionConfig::new(self.control_database_url.clone()),
            );
        }
        let selected = match migration_target {
            Some(Scope::Site(site)) => Some(self.site_data_pool(site)?),
            _ => None,
        };
        if migration_target != Some(Scope::Control) {
            for (id, pool) in &self.site_data_pools {
                if selected.is_none_or(|selected| selected == *id) {
                    if let Some(url) = &pool.owner_url {
                        database.add_connection(
                            Self::pool_connection_name(*id),
                            ConnectionConfig::new(url.clone()),
                        );
                    } else if migration_target.is_some() {
                        return Err(Error::msg(
                            "Protected owner connection is not available in serving composition",
                        ));
                    }
                    if migration_target.is_none()
                        && let Some(url) = &pool.runtime_url
                    {
                        database.add_connection(
                            Self::runtime_connection_name(*id),
                            ConnectionConfig::new(url.clone()),
                        );
                    }
                }
            }
        }
        Ok(database)
    }

    /// Check native serving roots before the listener is enabled. Resolve
    /// configured paths even for an offline, not-yet-mounted site, without
    /// acquiring its database or traversing its private contents.
    pub fn validate_serving_layout(&self, topology_path: &Path, config: &Config) -> Result<()> {
        let topology_path = resolve_path(topology_path)?;
        let mut protected = vec![topology_path.clone()];
        let mut site_roots = BTreeSet::new();
        for binding in self.sites.values() {
            for path in
                std::iter::once(&binding.private_root).chain(binding.publication_root.iter())
            {
                let resolved = resolve_path(path)?;
                if site_roots.iter().any(|other: &PathBuf| {
                    resolved.starts_with(other) || other.starts_with(&resolved)
                }) {
                    return Err(Error::msg("Private or publication site roots overlap"));
                }
                if resolved.starts_with(&topology_path) || topology_path.starts_with(&resolved) {
                    return Err(Error::msg("Site root overlaps protected topology file"));
                }
                site_roots.insert(resolved);
            }
        }
        protected.extend(site_roots);
        let mut serving = BTreeSet::new();
        serving.insert(resolve_path(&config.app.public_path(""))?);
        for disk in config.filesystems.disks.values() {
            if let DiskConfig::Local(disk) = disk
                && disk.public
                && disk.mount.is_some()
            {
                serving.insert(resolve_path(&config.app.base_path.join(&disk.root))?);
            }
        }
        for root in serving {
            check_served_path(&root, &protected)?;
            // The initial native public directories contain application
            // assets, not site-owned content. Check reachable aliases there;
            // never walk a protected root.
            inspect_served_tree(&root, &protected, &topology_path)?;
        }
        Ok(())
    }

    pub fn private_root(&self, id: Uuid, public_root: &Path) -> Result<PathBuf> {
        self.owned_root(id, false, public_root)
    }

    pub fn publication_root(&self, id: Uuid, public_root: &Path) -> Result<Option<PathBuf>> {
        if self.site(id)?.publication_root.is_none() {
            return Ok(None);
        }
        self.owned_root(id, true, public_root).map(Some)
    }

    fn owned_root(&self, id: Uuid, publication: bool, public_root: &Path) -> Result<PathBuf> {
        let binding = self.site(id)?;
        let (configured, kind) = if publication {
            (
                binding
                    .publication_root
                    .as_ref()
                    .ok_or_else(|| Error::msg("Publication root is not configured"))?,
                "publication",
            )
        } else {
            (&binding.private_root, "private")
        };
        let root = configured
            .canonicalize()
            .map_err(|e| Error::msg(format!("Site {id}: cannot resolve {kind} root: {e}")))?;
        if !root.is_dir() {
            return Err(Error::msg(format!(
                "Site {id}: {kind} root is not a directory"
            )));
        }
        let public = resolve_path(public_root)?;
        if root.starts_with(&public) || public.starts_with(&root) {
            return Err(Error::msg(format!(
                "Site {id}: {kind} and public roots overlap"
            )));
        }
        for (other, binding) in &self.sites {
            for (other_publication, path) in std::iter::once((false, &binding.private_root))
                .chain(binding.publication_root.iter().map(|p| (true, p)))
            {
                if *other == id && other_publication == publication {
                    continue;
                }
                // Missing unrelated resources remain independently unavailable.
                if let Ok(other_root) = path.canonicalize()
                    && (root.starts_with(&other_root) || other_root.starts_with(&root))
                {
                    return Err(Error::msg(format!(
                        "Site {id}: private roots overlap or publication root overlaps another site root"
                    )));
                }
            }
        }
        Ok(root)
    }
}

fn check_served_path(path: &Path, protected: &[PathBuf]) -> Result<()> {
    if protected
        .iter()
        .any(|private| path.starts_with(private) || private.starts_with(path))
    {
        return Err(Error::msg(
            "Protected configuration or private root overlaps a native public serving path",
        ));
    }
    Ok(())
}

fn inspect_served_tree(root: &Path, protected: &[PathBuf], topology_path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let topology_meta = fs::metadata(topology_path)
        .map_err(|e| Error::msg(format!("Cannot inspect protected topology file: {e}")))?;
    let protected_dirs: BTreeSet<_> = protected
        .iter()
        .skip(1)
        .filter_map(|path| {
            fs::metadata(path)
                .ok()
                .filter(|meta| meta.is_dir())
                .map(|meta| (meta.dev(), meta.ino()))
        })
        .collect();
    let mut pending = vec![root.to_path_buf()];
    let mut visited = BTreeSet::new();
    while let Some(path) = pending.pop() {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(Error::msg(format!(
                    "Cannot inspect native public serving layout: {e}"
                )));
            }
        };
        let (path, metadata) = if metadata.file_type().is_symlink() {
            let canonical = resolve_path(&path)?;
            check_served_path(&canonical, protected)?;
            match fs::metadata(&canonical) {
                Ok(meta) => (canonical, meta),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(Error::msg(format!(
                        "Cannot inspect native public serving alias: {e}"
                    )));
                }
            }
        } else {
            (path, metadata)
        };
        let identity = (metadata.dev(), metadata.ino());
        if identity == (topology_meta.dev(), topology_meta.ino())
            || protected_dirs.contains(&identity)
        {
            return Err(Error::msg(
                "Native public serving alias overlaps protected configuration or private root",
            ));
        }
        if metadata.is_dir() && visited.insert(identity) {
            for entry in fs::read_dir(path).map_err(|e| {
                Error::msg(format!(
                    "Cannot inspect native public serving directory: {e}"
                ))
            })? {
                pending.push(
                    entry
                        .map_err(|e| {
                            Error::msg(format!("Cannot inspect native public serving entry: {e}"))
                        })?
                        .path(),
                );
            }
        }
    }
    Ok(())
}

fn resolve_path(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)
        .map_err(|e| Error::msg(format!("Cannot resolve filesystem path: {e}")))?;
    let mut existing = path.as_path();
    let mut suffix = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(mut resolved) => {
                for part in suffix.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // A dangling alias is not the same as a missing ordinary
                // directory: do not silently assume the alias target.
                match fs::symlink_metadata(existing) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        let target = fs::read_link(existing).map_err(|e| {
                            Error::msg(format!("Cannot resolve filesystem alias: {e}"))
                        })?;
                        let target = existing
                            .parent()
                            .ok_or_else(|| Error::msg("Cannot resolve filesystem alias"))?
                            .join(target);
                        let mut resolved = resolve_path(&target)?;
                        for part in suffix.into_iter().rev() {
                            resolved.push(part);
                        }
                        return Ok(resolved);
                    }
                    Ok(_) => return Err(Error::msg("Cannot resolve existing filesystem path")),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(Error::msg(format!("Cannot inspect filesystem path: {e}")));
                    }
                }
                suffix.push(
                    existing
                        .file_name()
                        .ok_or_else(|| Error::msg("Cannot resolve filesystem path"))?,
                );
                existing = existing
                    .parent()
                    .ok_or_else(|| Error::msg("Cannot resolve filesystem path"))?;
            }
            Err(e) => return Err(Error::msg(format!("Cannot resolve filesystem path: {e}"))),
        }
    }
}
