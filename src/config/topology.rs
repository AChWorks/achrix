// SPDX-License-Identifier: MPL-2.0
use laravel::{
    Error, Result,
    config::database::{ConnectionConfig, Database},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use url::Url;
use uuid::Uuid;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteBinding {
    id: String,
    database_url: String,
    pub private_root: PathBuf,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTopology {
    installation_id: String,
    control_database_url: String,
    #[serde(default)]
    sites: Vec<SiteBinding>,
}

// Physical connection bindings are protected installation configuration. The
// Control catalog, not this file, owns site inventory and ingress declarations.
#[derive(Clone)]
pub struct Topology {
    installation_id: Uuid,
    control_database_url: String,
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

    pub fn connection_name(self) -> String {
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
        let mut sites = BTreeMap::new();
        for binding in raw.sites {
            let id = parse_id(&binding.id)?;
            check_database_url(&binding.database_url)?;
            if !binding.private_root.is_absolute() {
                return Err(Error::msg(format!(
                    "Site {id}: private root must be absolute"
                )));
            }
            if sites.insert(id, binding).is_some() {
                return Err(Error::msg(format!("Duplicate site identity {id}")));
            }
        }
        let mut roots: Vec<_> = sites
            .iter()
            .map(|(id, binding)| (&binding.private_root, id))
            .collect();
        roots.sort_unstable();
        for pair in roots.windows(2) {
            if pair[1].0.starts_with(pair[0].0) {
                return Err(Error::msg(format!(
                    "Site {}: private roots overlap",
                    pair[1].1
                )));
            }
        }
        Ok(Self {
            installation_id,
            control_database_url: raw.control_database_url,
            sites,
        })
    }

    pub fn identity(&self, scope: Scope) -> Uuid {
        match scope {
            Scope::Control => self.installation_id,
            Scope::Site(id) => id,
        }
    }

    pub fn site(&self, id: Uuid) -> Result<&SiteBinding> {
        self.sites
            .get(&id)
            .ok_or_else(|| Error::msg(format!("Site {id}: no configured physical binding")))
    }

    pub fn database(&self, migration_target: Option<Scope>) -> Result<Database> {
        let mut database = Database {
            default: migration_target.unwrap_or(Scope::Control).connection_name(),
            ..Database::default()
        };
        if migration_target.is_none() || migration_target == Some(Scope::Control) {
            database.add_connection(
                "control",
                ConnectionConfig::new(self.control_database_url.clone()),
            );
        }
        for (id, binding) in &self.sites {
            if migration_target.is_none() || migration_target == Some(Scope::Site(*id)) {
                database.add_connection(
                    Scope::Site(*id).connection_name(),
                    ConnectionConfig::new(binding.database_url.clone()),
                );
            }
        }
        if let Some(Scope::Site(id)) = migration_target {
            self.site(id)?;
        }
        Ok(database)
    }

    pub fn private_root(&self, id: Uuid, public_root: &Path) -> Result<PathBuf> {
        let root = self
            .site(id)?
            .private_root
            .canonicalize()
            .map_err(|e| Error::msg(format!("Site {id}: cannot resolve private root: {e}")))?;
        if !root.is_dir() {
            return Err(Error::msg(format!(
                "Site {id}: private root is not a directory"
            )));
        }
        let public = resolve_path(public_root)?;
        if root.starts_with(&public) || public.starts_with(&root) {
            return Err(Error::msg(format!(
                "Site {id}: private and public roots overlap"
            )));
        }
        for (other, binding) in &self.sites {
            if *other == id {
                continue;
            }
            // An unmounted or unavailable unrelated site must not make
            // Control inventory unavailable. Its own readiness will fail.
            if let Ok(other_root) = binding.private_root.canonicalize()
                && (root.starts_with(&other_root) || other_root.starts_with(&root))
            {
                return Err(Error::msg(format!("Site {id}: private roots overlap")));
            }
        }
        Ok(root)
    }
}

fn resolve_path(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)
        .map_err(|e| Error::msg(format!("Cannot resolve public root: {e}")))?;
    let mut existing = path.as_path();
    let mut suffix = Vec::new();
    while !existing.exists() {
        suffix.push(
            existing
                .file_name()
                .ok_or_else(|| Error::msg("Cannot resolve public root"))?,
        );
        existing = existing
            .parent()
            .ok_or_else(|| Error::msg("Cannot resolve public root"))?;
    }
    let mut resolved = existing
        .canonicalize()
        .map_err(|e| Error::msg(format!("Cannot resolve public root: {e}")))?;
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}
