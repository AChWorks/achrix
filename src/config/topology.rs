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
    sync::{Arc, OnceLock},
};
use url::Url;
use uuid::Uuid;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSiteBinding {
    #[serde(default)]
    reserved_for_restore: bool,
    id: String,
    data_pool_id: String,
    #[serde(default)]
    media_pool_id: Option<String>,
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
    placement: PoolPlacement,
    #[serde(default)]
    runtime_database_url: Option<String>,
}

#[derive(Clone)]
struct DataPool {
    placement: PoolPlacement,
    owner_url: Option<String>,
    runtime_url: String,
}

/// Physical ownership policy is explicit and immutable for a prepared pool.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum PoolPlacement {
    Shared,
    Dedicated,
}

impl PoolPlacement {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Dedicated => "dedicated",
        }
    }
}

/// An independently configured POSIX Media pool. The namespace under
/// this root belongs to one site; the pool itself is not a permission.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMediaPool {
    id: String,
    placement: PoolPlacement,
    root: PathBuf,
    #[serde(default)]
    reuse_domain: Option<String>,
}

#[derive(Clone)]
pub(crate) struct MediaPool {
    pub placement: PoolPlacement,
    pub root: PathBuf,
    // Operator explicitly declares every namespace in this physical pool
    // compatible with the same trust/encryption boundary. No global domain.
    pub reuse_domain: Option<Uuid>,
}

#[derive(Clone)]
pub struct SiteBinding {
    pub(crate) reserved_for_restore: bool,
    data_pool_id: Uuid,
    media_pool_id: Option<Uuid>,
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
    media_pools: Vec<RawMediaPool>,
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
    site_data_pools: Arc<BTreeMap<Uuid, DataPool>>,
    media_pools: Arc<BTreeMap<Uuid, MediaPool>>,
    sites: Arc<BTreeMap<Uuid, SiteBinding>>,
    // Only explicit lifecycle resolutions differ from the protected proposal.
    resolved_pools: BTreeMap<Uuid, Uuid>,
    // Immutable filesystem layout admitted at composition boot. Clones
    // used by the application and protected DB binding views share it.
    // This is not a cache of current ownership or placement authority.
    admitted_roots: Arc<OnceLock<BTreeMap<PathBuf, PathBuf>>>,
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

/// Native schema sets do not depend on either a logical site or a
/// physical pool's particular UUID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SchemaKind {
    Control,
    Site,
}

impl SchemaKind {
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Site => "site",
        }
    }
}

/// A migration selects a physical database, never an actor or a logical
/// site. The native connection name and reviewed target use the same key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum DatabaseTarget {
    Control,
    SitePool(Uuid),
}

impl DatabaseTarget {
    pub fn parse(value: &str) -> Result<Self> {
        if value == "control" {
            return Ok(Self::Control);
        }
        let id = value
            .strip_prefix("site-pool:")
            .ok_or_else(|| Error::msg("Expected control or site-pool:<UUID>"))?;
        Ok(Self::SitePool(parse_id(id)?))
    }

    pub fn key(self) -> String {
        match self {
            Self::Control => "control".into(),
            Self::SitePool(pool) => format!("site-pool:{pool}"),
        }
    }

    pub(crate) fn schema(self) -> SchemaKind {
        match self {
            Self::Control => SchemaKind::Control,
            Self::SitePool(_) => SchemaKind::Site,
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
            let runtime = pool.runtime_database_url.ok_or_else(|| {
                Error::msg(format!(
                    "Site-data pool {id}: independent runtime_database_url is required"
                ))
            })?;
            check_database_url(&runtime)?;
            if runtime == pool.database_url || runtime == raw.control_database_url {
                return Err(Error::msg(format!(
                    "Site-data pool {id}: runtime connection must differ from owner connections"
                )));
            }
            if site_data_pools
                .insert(
                    id,
                    DataPool {
                        placement: pool.placement,
                        owner_url: Some(pool.database_url),
                        runtime_url: runtime,
                    },
                )
                .is_some()
            {
                return Err(Error::msg(format!(
                    "Duplicate site-data pool identity {id}"
                )));
            }
        }
        let mut media_pools = BTreeMap::new();
        for pool in raw.media_pools {
            let id = parse_id(&pool.id)?;
            if !pool.root.is_absolute() {
                return Err(Error::msg(format!(
                    "Media pool {id}: root must be absolute"
                )));
            }
            if media_pools
                .insert(
                    id,
                    MediaPool {
                        placement: pool.placement,
                        root: pool.root,
                        reuse_domain: pool.reuse_domain.as_deref().map(parse_id).transpose()?,
                    },
                )
                .is_some()
            {
                return Err(Error::msg(format!("Duplicate Media pool identity {id}")));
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
            let media_pool_id = binding.media_pool_id.as_deref().map(parse_id).transpose()?;
            if media_pool_id.is_some_and(|id| !media_pools.contains_key(&id)) {
                return Err(Error::msg(format!(
                    "Site {id}: unknown configured Media pool"
                )));
            }
            let binding = SiteBinding {
                reserved_for_restore: binding.reserved_for_restore,
                data_pool_id,
                media_pool_id,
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
        roots.extend(media_pools.iter().map(|(id, pool)| (&pool.root, id)));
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
            site_data_pools: Arc::new(site_data_pools),
            media_pools: Arc::new(media_pools),
            sites: Arc::new(sites),
            resolved_pools: BTreeMap::new(),
            admitted_roots: Arc::new(OnceLock::new()),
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

    pub fn database_target(&self, scope: Scope) -> Result<DatabaseTarget> {
        match scope {
            Scope::Control => Ok(DatabaseTarget::Control),
            Scope::Site(site) => Ok(DatabaseTarget::SitePool(self.site_data_pool(site)?)),
        }
    }

    /// The physical owner identity is deliberately not the logical site ID.
    pub(crate) fn target_identity(&self, target: DatabaseTarget) -> Result<Uuid> {
        match target {
            DatabaseTarget::Control => Ok(self.installation_id),
            DatabaseTarget::SitePool(pool) => {
                if !self.site_data_pools.contains_key(&pool) {
                    return Err(Error::msg(format!("Unknown configured data pool {pool}")));
                }
                Ok(pool)
            }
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
        for pool in self.media_pools.values() {
            roots.push(resolve_path(&pool.root)?);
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
        let configured = self.site(site)?.data_pool_id;
        Ok(self
            .resolved_pools
            .get(&site)
            .copied()
            .unwrap_or(configured))
    }

    /// None is the site's ordinary dedicated, co-located private storage
    /// profile. An explicit pool can independently be shared or dedicated.
    pub(crate) fn proposed_media_pool(&self, site: Uuid) -> Result<Option<Uuid>> {
        Ok(self.site(site)?.media_pool_id)
    }

    pub(crate) fn media_pool(&self, pool: Uuid) -> Result<&MediaPool> {
        self.media_pools
            .get(&pool)
            .ok_or_else(|| Error::msg(format!("Unknown configured Media pool {pool}")))
    }

    pub(crate) fn media_pool_root(&self, pool: Uuid, public_root: &Path) -> Result<PathBuf> {
        self.admitted_root(
            &self.media_pool(pool)?.root,
            &format!("Media pool {pool}"),
            public_root,
        )
    }

    pub fn pool_placement(&self, pool: Uuid) -> Result<PoolPlacement> {
        self.site_data_pools
            .get(&pool)
            .map(|pool| pool.placement)
            .ok_or_else(|| Error::msg(format!("Unknown configured data pool {pool}")))
    }

    /// Internal resolved view for protected lifecycle helpers. Only the
    /// authoritative catalog (or an explicitly reviewed move target)
    /// supplies this pool; the protected proposal on disk is unchanged.
    pub(crate) fn bound_to_pool(&self, site: Uuid, pool: Uuid) -> Result<Self> {
        self.target_identity(DatabaseTarget::SitePool(pool))?;
        let configured = self.site(site)?.data_pool_id;
        let mut topology = self.clone();
        if pool == configured {
            topology.resolved_pools.remove(&site);
        } else {
            topology.resolved_pools.insert(site, pool);
        }
        Ok(topology)
    }

    pub(crate) fn data_pool_url(&self, pool: Uuid) -> Result<&str> {
        self.site_data_pools
            .get(&pool)
            .ok_or_else(|| Error::msg(format!("Unknown configured data pool {pool}")))?
            .owner_url
            .as_deref()
            .ok_or_else(|| {
                Error::msg("Protected owner connection is not available in serving composition")
            })
    }

    /// Physical native connection identity, not an actor/site scope key.
    pub fn connection_name(&self, scope: Scope) -> Result<String> {
        Ok(self.database_target(scope)?.key())
    }

    /// The independently configured restricted connection is mandatory
    /// for every physical site-data pool. Never substitute its owner.
    pub(crate) fn runtime_config(&self, pool: Uuid) -> Result<ConnectionConfig> {
        let target = self
            .site_data_pools
            .get(&pool)
            .ok_or_else(|| Error::msg(format!("Unknown configured data pool {pool}")))?;
        // A physical runtime pool may serve many sites or remain cold after
        // a short burst. The native reaper closes idle sockets only.
        Ok(ConnectionConfig::new(target.runtime_url.clone())
            .idle_timeout(std::time::Duration::from_secs(60)))
    }

    fn runtime_connection_name(pool: Uuid) -> String {
        format!("site-runtime:{pool}")
    }

    pub(crate) fn pool_runtime_connection(&self, pool: Uuid) -> Result<laravel::db::Connection> {
        laravel::db::connection(&Self::runtime_connection_name(pool))
    }

    pub(crate) fn target_connection(
        &self,
        target: DatabaseTarget,
    ) -> Result<laravel::db::Connection> {
        self.target_identity(target)?;
        laravel::db::connection(&target.key())
    }

    /// An on-demand Control observation is never a named migration target.
    pub(crate) fn migration_control_connection(&self) -> Result<laravel::db::Connection> {
        laravel::db::manager().connect(ConnectionConfig::new(self.control_database_url.clone()))
    }

    pub fn connection(&self, scope: Scope) -> Result<laravel::db::Connection> {
        self.target_connection(self.database_target(scope)?)
    }

    /// Ordinary serving does not register or retain any site-owner DSN.
    /// Protected CLI/lifecycle loads
    /// the original topology separately. The protected file remains
    /// readable by the trusted installation OS identity; this is not an
    /// OS-process sandbox or a substitute for native role enforcement.
    pub fn serving(mut self) -> Self {
        for pool in Arc::make_mut(&mut self.site_data_pools).values_mut() {
            pool.owner_url = None;
        }
        self
    }

    pub fn database(&self, migration_target: Option<DatabaseTarget>) -> Result<Database> {
        let target = migration_target.unwrap_or(DatabaseTarget::Control);
        self.target_identity(target)?;
        let mut database = Database {
            default: target.key(),
            ..Database::default()
        };
        if migration_target.is_none() || migration_target == Some(DatabaseTarget::Control) {
            database.add_connection(
                "control",
                ConnectionConfig::new(self.control_database_url.clone()),
            );
        }
        let selected = match migration_target {
            Some(DatabaseTarget::SitePool(pool)) => Some(pool),
            _ => None,
        };
        if migration_target != Some(DatabaseTarget::Control) {
            for (id, pool) in self.site_data_pools.iter() {
                if selected.is_none_or(|selected| selected == *id) {
                    if let Some(url) = &pool.owner_url {
                        database.add_connection(
                            DatabaseTarget::SitePool(*id).key(),
                            ConnectionConfig::new(url.clone()),
                        );
                    } else if migration_target.is_some() {
                        return Err(Error::msg(
                            "Protected owner connection is not available in serving composition",
                        ));
                    }
                    if migration_target.is_none() {
                        database.add_connection(
                            Self::runtime_connection_name(*id),
                            self.runtime_config(*id)?,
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
        let mut admitted = BTreeMap::new();
        for binding in self.sites.values() {
            for path in
                std::iter::once(&binding.private_root).chain(binding.publication_root.iter())
            {
                let resolved = resolve_path(path)?;
                if overlaps(&site_roots, &resolved) {
                    return Err(Error::msg("Private or publication site roots overlap"));
                }
                if resolved.starts_with(&topology_path) || topology_path.starts_with(&resolved) {
                    return Err(Error::msg("Site root overlaps protected topology file"));
                }
                admitted.insert(path.clone(), resolved.clone());
                site_roots.insert(resolved);
            }
        }
        for pool in self.media_pools.values() {
            let resolved = resolve_path(&pool.root)?;
            if overlaps(&site_roots, &resolved)
                || resolved.starts_with(&topology_path)
                || topology_path.starts_with(&resolved)
            {
                return Err(Error::msg(
                    "Media pool overlaps protected topology or another owned root",
                ));
            }
            admitted.insert(pool.root.clone(), resolved.clone());
            site_roots.insert(resolved);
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
        // Publish only after the complete protected layout has passed.
        // A different configuration/layout needs a new admission, not an
        // in-place refresh of the authority used by active operations.
        if self.admitted_roots.get_or_init(|| admitted.clone()) != &admitted {
            return Err(Error::msg(
                "Owned filesystem layout changed since topology admission",
            ));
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
        self.admitted_root(configured, &format!("Site {id}: {kind}"), public_root)
    }

    /// Verify just the selected configured root against the admitted
    /// non-overlapping layout, then let the owning caller verify its live
    /// site/pool marker and committed placement as before. An unrelated
    /// filesystem fault cannot require I/O on a sibling root. A root
    /// missing at admission may become available at the admitted path;
    /// a changed alias requires a new protected layout admission.
    fn admitted_root(&self, configured: &Path, label: &str, public_root: &Path) -> Result<PathBuf> {
        let expected = self
            .admitted_roots
            .get()
            .and_then(|roots| roots.get(configured))
            .ok_or_else(|| Error::msg("Owned filesystem layout has not been admitted"))?;
        let root = configured
            .canonicalize()
            .map_err(|e| Error::msg(format!("{label}: cannot resolve root: {e}")))?;
        if &root != expected {
            return Err(Error::msg(format!(
                "{label}: root path changed since topology admission"
            )));
        }
        if !root.is_dir() {
            return Err(Error::msg(format!("{label}: root is not a directory")));
        }
        let public = resolve_path(public_root)?;
        if root.starts_with(&public) || public.starts_with(&root) {
            return Err(Error::msg(format!(
                "{label}: root overlaps public serving root"
            )));
        }
        Ok(root)
    }
}

// Path ordering groups descendants after their parent. The admitted set
// is already disjoint, so only the two neighbors can overlap a new root.
fn overlaps(roots: &BTreeSet<PathBuf>, path: &Path) -> bool {
    roots
        .range::<Path, _>((std::ops::Bound::Unbounded, std::ops::Bound::Excluded(path)))
        .next_back()
        .is_some_and(|p| path.starts_with(p))
        || roots
            .range::<Path, _>((std::ops::Bound::Included(path), std::ops::Bound::Unbounded))
            .next()
            .is_some_and(|p| p.starts_with(path))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_root_neighbors_match_exhaustive_overlap() {
        let roots = BTreeSet::from([
            PathBuf::from("/a/site"),
            PathBuf::from("/a/site-b"),
            PathBuf::from("/b/c"),
        ]);
        for path in [
            "/",
            "/a",
            "/a/site",
            "/a/site/child",
            "/a/site-a",
            "/b",
            "/b/c",
            "/c",
        ] {
            let path = Path::new(path);
            assert_eq!(
                overlaps(&roots, path),
                roots
                    .iter()
                    .any(|p| p.starts_with(path) || path.starts_with(p)),
                "{}",
                path.display()
            );
        }
    }
}
