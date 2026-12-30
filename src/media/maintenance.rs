// SPDX-License-Identifier: MPL-2.0
//! Reclaim only unrecorded product-owned private files. No retention policy
//! or deletion of committed Media identities/versions is implied.
use super::{REPRESENTATION_PROFILE, codec::Format, store};
use crate::{
    config::topology::{Scope, Topology},
    sites::{catalog, ownership},
};
use laravel::{
    Error, Result,
    db::{self, FromRow},
    task,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Debug)]
pub struct Reclaimed {
    pub retained_files: usize,
    pub removed_files: usize,
    pub removed_stages: usize,
    pub removed_pool_receipts: usize,
    pub removed_pool_objects: usize,
}
#[derive(db::FromRow)]
struct Retained {
    source_id: Uuid,
    format: String,
    digest: String,
    profile: Option<String>,
    byte_count: i64,
}

async fn retained_entries(connection: &db::Connection) -> Result<Vec<Retained>> {
    connection.query("SELECT id AS source_id,format,digest,NULL::text AS profile,byte_count FROM media_sources UNION ALL SELECT r.source_id,r.format,r.digest,r.profile,r.byte_count FROM media_representations r")
        .select().await?.into_iter().map(|row| Retained::from_row(&row)).collect()
}
fn retained_key(row: &Retained) -> Result<Option<PathBuf>> {
    let mut buffer = Uuid::encode_buffer();
    let source = row.source_id.hyphenated().encode_lower(&mut buffer);
    Ok(match row.profile.as_deref() {
        None => Some(store::original_key_parts(source, &row.format, &row.digest)?),
        Some(p) if p == REPRESENTATION_PROFILE || p.starts_with("responsive:") => {
            Some(store::representation_key(source, &row.format, &row.digest)?)
        }
        Some(_) => None, // a future profile is not a reclamation candidate
    })
}

/// Read-only integrity of every known authoritative Media reference at
/// the quiesced installation capture point. Unknown retained profiles need
/// a compatible reader; never silently omit their bytes or references.
pub(crate) async fn verify_capture(site: Uuid) -> Result<()> {
    let root = store::root(site).await?;
    let rows = crate::sites::data::Data::lifecycle(site)?
        .read(async |conn| retained_entries(conn).await)
        .await?;
    task::spawn_blocking(move || verify_entries(&root, &rows)).await?
}

/// Only the protected relocation uses this path: its exact source native
/// ownership and enrollment are verified by the owning move; the ordinary
/// Data boundary intentionally refuses pending placement admission.
pub(crate) async fn verify_relocation(
    connection: &db::Connection,
    site: Uuid,
    roots: Vec<PathBuf>,
    lease: std::sync::Arc<fs::File>,
) -> Result<()> {
    let key = site.to_string();
    let rows = connection
        .transaction(async |tx| {
            if db::query!(tx, "SELECT set_config('achrix.site_id',{key},true)")
                .scalar::<String>()
                .await?
                .as_deref()
                != Some(&key)
            {
                return Err(Error::msg(
                    "Cannot establish selected Media verification context",
                ));
            }
            retained_entries(connection).await
        })
        .await?;
    task::spawn_blocking(move || {
        let _lease = lease;
        for root in roots {
            verify_entries(&root, &rows)?;
        }
        Ok(())
    })
    .await?
}

// Scope to a single leased, immutable root and one verification pass.
// Keep no state across sites, roots, relocations or operations. Every
// reference still resolves its own path and must match its own metadata.
#[derive(Default)]
struct Verification<'a> {
    linked: BTreeMap<(u64, u64), (&'a str, i64)>,
}

impl<'a> Verification<'a> {
    fn check(&mut self, root: &Path, key: &Path, row: &'a Retained) -> Result<()> {
        let path = store::verified_file(root, key)?;
        let file = fs::File::open(path)?;
        let meta = file.metadata()?;
        let identity = (meta.dev(), meta.ino());
        let expected = (row.digest.as_str(), row.byte_count);
        let mismatch = || Error::msg(format!("Retained Media bytes differ: {}", key.display()));
        if !meta.is_file() || i64::try_from(meta.len()).ok() != Some(row.byte_count) {
            return Err(mismatch());
        }
        if let Some(previous) = self.linked.get(&identity) {
            return if *previous == expected {
                Ok(())
            } else {
                Err(mismatch())
            };
        }
        let (digest, bytes) = crate::digest::copy(file, std::io::sink())?;
        if (digest.as_str(), bytes) != expected {
            return Err(mismatch());
        }
        if meta.nlink() > 1 {
            self.linked.insert(identity, expected);
        }
        Ok(())
    }
}

fn verify_entries(root: &Path, rows: &[Retained]) -> Result<()> {
    let mut verification = Verification::default();
    for row in rows {
        let key = retained_key(row)?.ok_or_else(|| {
            Error::msg(
                "Cannot verify retained Media representation profile; use a compatible build",
            )
        })?;
        verification.check(root, &key, row)?;
    }
    Ok(())
}

// Use exact product directory and file shapes; unknown entries, other
// profiles and symlinks are not owned candidates. Do not recursively delete.
fn owned_dir(path: &Path) -> Result<Option<Vec<fs::DirEntry>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() && path.canonicalize()? == path => {
            Ok(Some(fs::read_dir(path)?.collect::<std::io::Result<_>>()?))
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn uuid_dir(entry: &fs::DirEntry) -> Result<bool> {
    let name = entry.file_name();
    Ok(entry.file_type()?.is_dir()
        && name
            .to_str()
            .is_some_and(|s| Uuid::parse_str(s).is_ok_and(|id| id.to_string() == s)))
}
fn exact_filename(entry: &fs::DirEntry) -> Result<bool> {
    let name = entry.file_name();
    Ok(entry.file_type()?.is_file()
        && name
            .to_str()
            .and_then(|s| s.rsplit_once('.'))
            .is_some_and(|(digest, format)| {
                store::valid_digest(digest).is_ok() && Format::from_name(format).is_some()
            }))
}
fn list_files(
    root: &Path,
    retained: &BTreeSet<PathBuf>,
    representations: bool,
) -> Result<Vec<PathBuf>> {
    let base = root.join(if representations {
        "media/representations"
    } else {
        "media/originals"
    });
    let mut files = Vec::new();
    for source in owned_dir(&base)?.unwrap_or_default() {
        if !uuid_dir(&source)? {
            continue;
        }
        let path = if representations {
            source.path().join(REPRESENTATION_PROFILE)
        } else {
            source.path()
        };
        for entry in owned_dir(&path)?.unwrap_or_default() {
            if exact_filename(&entry)? {
                let path = entry.path();
                let key = path
                    .strip_prefix(root)
                    .map_err(|_| Error::msg("Media reclamation path leaves its owner"))?;
                if !retained.contains(key) {
                    files.push(path);
                }
            }
        }
    }
    Ok(files)
}
fn staging_file(name: &str) -> bool {
    if name
        .strip_prefix("variant-")
        .and_then(|s| s.split_once('.'))
        .is_some_and(|(width, format)| {
            width.parse::<u32>().is_ok() && Format::from_name(format).is_some()
        })
    {
        return true;
    }

    if matches!(name, "original" | "clean") {
        return true;
    }
    // Pinned native Laravel local-disk temporary file shape. A crash
    // before rename may leave this ULID-named file. Unrecognized future
    // native shapes and unrelated files stay untouched.
    name.strip_prefix(".laravel-storage-")
        .is_some_and(|suffix| {
            suffix.len() == 26
                && suffix.as_bytes()[0] <= b'7'
                && suffix
                    .bytes()
                    .all(|c| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&c))
        })
}
fn list_stages(root: &Path) -> Result<Vec<(PathBuf, Vec<PathBuf>)>> {
    let mut stages = Vec::new();
    for entry in owned_dir(&root.join("media/staging"))?.unwrap_or_default() {
        if !entry.file_type()?.is_dir()
            || !entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix("stage-"))
                .is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                })
        {
            continue;
        }
        let path = entry.path();
        let Some(entries) = owned_dir(&path)? else {
            continue;
        };
        let mut files = Vec::new();
        let mut unknown = false;
        for child in entries {
            if !child.file_type()?.is_file()
                || !child.file_name().to_str().is_some_and(staging_file)
            {
                unknown = true;
                break;
            }
            files.push(child.path());
        }
        if !unknown {
            stages.push((path, files));
        }
    }
    Ok(stages)
}
fn remove_file(root: &Path, path: &Path) -> Result<()> {
    fs::remove_file(path)?;
    store::sync_ancestors(root, path)
}

/// Requires an exclusive site-local writer lease. All writers of this
/// private root must use the current lease protocol. Retained rows are
/// resolved before any removal; no database rows, public roots or unknown
/// entries are mutated. A retry after interruption is safe.
pub async fn reclaim(site: Uuid) -> Result<Reclaimed> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    if catalog::find(&site.to_string()).await?.is_none() {
        return Err(Error::msg("Site is not registered"));
    }
    let scope = Scope::Site(site);
    ownership::verify_ready(topology, scope).await?;
    let site_lease = crate::lifecycle::site_operation_lease(site).await?;
    let location = super::placement::location(site).await?;
    let root = location.root;
    let domain = location.reuse;
    let lease_root = root.clone();
    let (lease, site_lease) = task::spawn_blocking(move || -> Result<_> {
        Ok((store::maintenance_lease(&lease_root)?, site_lease))
    })
    .await??;
    let conn = crate::sites::data::Data::lifecycle(site)?;
    let rows = conn.read(async |conn| retained_entries(conn).await).await?;
    task::spawn_blocking(move || {
        let _site_lease = site_lease;
        let _lease = lease;
        // Finish every required check before admitting any deletion.
        let mut retained = BTreeSet::new();
        let mut verification = Verification::default();
        for row in &rows {
            if let Some(key) = retained_key(row)? {
                if domain.is_some() {
                    verification.check(&root, &key, row)?;
                } else {
                    store::verified_file(&root, &key)?;
                }
                retained.insert(key);
            }
        }
        drop(verification);
        drop(rows);
        let mut files = list_files(&root, &retained, false)?;
        files.extend(list_files(&root, &retained, true)?);
        let stages = list_stages(&root)?;
        let mut removed_files = 0;
        for path in files {
            remove_file(&root, &path)?;
            removed_files += 1;
            // Remove only empty, exact owned leaf directories. The
            // parent of a profile can contain other retained profiles.
            if let Some(dir) = path.parent() {
                match fs::remove_dir(dir) {
                    Ok(()) => store::sync_ancestors(&root, dir)?,
                    Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        let removed_stages = stages.len();
        for (dir, files) in stages {
            for path in files {
                remove_file(&root, &path)?;
                removed_files += 1;
            }
            fs::remove_dir(&dir)?;
            store::sync_ancestors(&root, &dir)?;
        }
        let (removed_pool_receipts, removed_pool_objects) = match domain {
            Some(domain) => domain.reclaim(&root, &retained)?,
            None => (0, 0),
        };
        Ok(Reclaimed {
            retained_files: retained.len(),
            removed_pool_receipts,
            removed_pool_objects,
            removed_files,
            removed_stages,
        })
    })
    .await?
}

/// Reconcile unpinned canonical objects left by interrupted promotion
/// before receipt admission. Every eligible object is checked under its
/// stable shard lock; the operation never queries or deletes site rows,
/// site reference files or retained source namespaces.
pub async fn reclaim_pool(pool: Uuid) -> Result<usize> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    ownership::verify_ready(topology, Scope::Control).await?;
    let Some((root, domain)) = super::placement::pool_domain(pool).await? else {
        return Ok(0);
    };
    task::spawn_blocking(move || super::objects::Domain::sweep(&root, domain)).await?
}

#[cfg(test)]
mod tests;
