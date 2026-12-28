// SPDX-License-Identifier: MPL-2.0
//! Optional compatible-domain byte reuse. A logical Media reference is
//! still owned by its site's scoped DB and independent portable pathname.
//! The pool owns a canonical inode and a second durable receipt link for
//! each physically reused reference. A missing site pathname cannot make
//! that reference look unpinned to another site's reclamation.
use super::{REPRESENTATION_PROFILE, codec::Format, store};
use laravel::{Error, Result};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) struct Domain {
    pool: PathBuf,
    id: Uuid,
    site: Uuid,
}

struct Object {
    key: PathBuf,
    blob: PathBuf,
    digest: String,
}

fn directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => File::open(path.parent().expect("owned parent"))?.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    if !fs::symlink_metadata(path)?.is_dir() || path.canonicalize()? != path {
        return Err(Error::msg("Invalid compatible Media domain directory"));
    }
    Ok(())
}

fn dirs(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(Error::msg("Invalid compatible Media domain path"));
        };
        path.push(name);
        directory(&path)?;
    }
    Ok(path)
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn same_inode(a: &Path, b: &Path) -> Result<bool> {
    let a = fs::symlink_metadata(a)?;
    let b = fs::symlink_metadata(b)?;
    Ok(a.is_file() && b.is_file() && a.dev() == b.dev() && a.ino() == b.ino())
}

fn exact(root: &Path, key: &Path, digest: &str, bytes: i64) -> Result<PathBuf> {
    let path = store::verified_file(root, key)?;
    if crate::digest::file(&path)? != (digest.to_owned(), bytes) {
        return Err(Error::msg("Retained compatible Media object bytes differ"));
    }
    Ok(path)
}

impl Object {
    fn from_key(key: &Path) -> Result<Self> {
        let names = key
            .iter()
            .map(|name| name.to_str())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| Error::msg("Invalid Media reference key"))?;
        let (source, filename, class) = match names.as_slice() {
            ["media", "originals", source, filename] => {
                (*source, *filename, "originals".to_owned())
            }
            ["media", "representations", source, profile, filename]
                if *profile == REPRESENTATION_PROFILE =>
            {
                (
                    *source,
                    *filename,
                    format!("representations/{REPRESENTATION_PROFILE}"),
                )
            }
            _ => return Err(Error::msg("Unknown compatible Media reference class")),
        };
        if !Uuid::parse_str(source).is_ok_and(|id| id.to_string() == source) {
            return Err(Error::msg("Invalid compatible Media reference identity"));
        }
        let (digest, format) = filename
            .rsplit_once('.')
            .ok_or_else(|| Error::msg("Invalid compatible Media object name"))?;
        store::valid_digest(digest)?;
        if Format::from_name(format).is_none() {
            return Err(Error::msg("Unknown compatible Media object format"));
        }
        // Originals and compatible representations are distinct object
        // classes, even when their bytes happen to have identical digests.
        let blob = PathBuf::from(format!(
            "blobs/{class}/{format}/{}/{filename}",
            &digest[..2]
        ));
        Ok(Self {
            key: key.to_owned(),
            blob,
            digest: digest.to_owned(),
        })
    }
}

impl Domain {
    pub(super) fn new(pool: PathBuf, id: Uuid, site: Uuid) -> Self {
        Self { pool, id, site }
    }

    fn root_key(&self) -> PathBuf {
        PathBuf::from(".achrix-objects").join(self.id.to_string())
    }

    fn root(&self) -> Result<PathBuf> {
        dirs(&self.pool, &self.root_key())
    }

    fn pins(&self) -> PathBuf {
        PathBuf::from("pins").join(self.site.to_string())
    }

    // Stable, bounded shard directories are never unlinked. Every creator
    // and collector uses the same native lock before creating/removing
    // canonical or receipt links. No DB or sibling lock is taken inside it.
    fn lock(root: &Path, object: &Object) -> Result<File> {
        let shard = dirs(root, object.blob.parent().expect("object shard"))?;
        let lock = File::open(shard)?;
        lock.lock()?;
        Ok(lock)
    }

    pub(super) fn admit(
        &self,
        site_root: &Path,
        staged: &Path,
        key: &Path,
        digest: &str,
        bytes: i64,
    ) -> Result<()> {
        let object = Object::from_key(key)?;
        if object.digest != digest {
            return Err(Error::msg("Compatible Media object identity differs"));
        }
        let root = self.root()?;
        let _lock = Self::lock(&root, &object)?;
        let receipt = self.pins().join(key);
        let receipt_path = root.join(&receipt);
        let path = site_root.join(key);
        if crate::digest::file(staged)? != (digest.to_owned(), bytes) {
            return Err(Error::msg("Compatible Media admission bytes differ"));
        }
        // Independent restore/move may have copied an already committed
        // reference without a pool receipt. Preserve that immutable path;
        // never rewrite it merely to improve deduplication.
        if exists(&path)? && !exists(&receipt_path)? {
            exact(site_root, key, digest, bytes)?;
            return Ok(());
        }
        let blob = root.join(&object.blob);
        // One digest per distinct immutable inode within this locked
        // admission. No digest result survives a retry or another object.
        store::link_durable(&root, staged, &object.blob, |existing, created| {
            if created {
                return Ok(());
            }
            if !same_inode(staged, existing)?
                && crate::digest::file(existing)? != (digest.to_owned(), bytes)
            {
                return Err(Error::msg("Retained Media bytes do not match exact source"));
            }
            Ok(())
        })?;
        // A canonical pin must still name the same regular inode before
        // syncing, including a newly created link.
        let pin = |owner: &Path, key: &Path, diagnostic: &'static str| {
            store::link_durable(owner, &blob, key, |path, _| {
                if !same_inode(&blob, path)? {
                    return Err(Error::msg(diagnostic));
                }
                Ok(())
            })
        };
        // Receipt first, then the site path, and both durably before any
        // DB admission. A crash/rollback leaves owned orphan links, not
        // an admitted logical reference without its receipt.
        dirs(&root, receipt.parent().expect("receipt parent"))?;
        pin(&root, &receipt, "Compatible Media receipt inode differs")?;
        pin(site_root, key, "Compatible Media reference inode differs")?;
        Ok(())
    }

    // Enumerate only recognized, regular, product-owned receipt files.
    // Unknown files or future profiles are not candidates.
    fn receipts(&self, root: &Path) -> Result<Vec<Object>> {
        fn walk(base: &Path, path: &Path, depth: usize, result: &mut Vec<Object>) -> Result<()> {
            if !exists(path)? {
                return Ok(());
            }
            if !fs::symlink_metadata(path)?.is_dir() || path.canonicalize()? != path {
                return Err(Error::msg("Invalid compatible Media receipt directory"));
            }
            for item in fs::read_dir(path)? {
                let item = item?;
                if item.file_type()?.is_dir() && depth < 5 {
                    walk(base, &item.path(), depth + 1, result)?;
                } else if item.file_type()?.is_file() {
                    let path = item.path();
                    if let Ok(object) =
                        Object::from_key(path.strip_prefix(base).expect("receipt base"))
                    {
                        result.push(object);
                    }
                }
            }
            Ok(())
        }
        let base = root.join(self.pins());
        let mut result = Vec::new();
        walk(&base, &base, 0, &mut result)?;
        Ok(result)
    }

    /// Site lease + authoritative DB reference set are already held. The
    /// receipt cannot be removed merely because its site file is absent.
    /// The caller verifies all current retained site files before removing
    /// any orphan. Retained former namespaces/receipts are never visited.
    pub(super) fn reclaim(
        &self,
        site_root: &Path,
        retained: &BTreeSet<PathBuf>,
    ) -> Result<(usize, usize)> {
        let root = self.root()?;
        let mut removed = 0;
        let mut objects = 0;
        for object in self.receipts(&root)? {
            let _lock = Self::lock(&root, &object)?;
            let receipt = self.pins().join(&object.key);
            let path = store::verified_file(&root, &receipt)?;
            let blob = store::verified_file(&root, &object.blob)?;
            if !same_inode(&path, &blob)? {
                return Err(Error::msg(
                    "Retained compatible Media receipt differs from object",
                ));
            }
            if retained.contains(&object.key) {
                if !same_inode(&path, &store::verified_file(site_root, &object.key)?)? {
                    return Err(Error::msg(
                        "Retained compatible Media reference differs from receipt",
                    ));
                }
                continue;
            }
            // The caller already removed the unrecorded site pathname.
            // If it still exists, fail rather than removing its durable
            // pool receipt (e.g. unexpected maintenance/layout drift).
            if exists(&site_root.join(&object.key))? {
                return Err(Error::msg("Unreconciled compatible Media reference"));
            }
            fs::remove_file(&path)?;
            store::sync_ancestors(&root, &path)?;
            removed += 1;
            objects += usize::from(Self::collect_unpinned(&root, &object)?);
        }
        Ok((removed, objects))
    }

    fn collect_unpinned(root: &Path, object: &Object) -> Result<bool> {
        let path = root.join(&object.blob);
        if !exists(&path)? {
            return Ok(false);
        }
        let verified = store::verified_file(root, &object.blob)?;
        if verified.metadata()?.nlink() != 1 {
            return Ok(false);
        }
        if crate::digest::file(&verified)?.0 != object.digest {
            return Err(Error::msg("Unpinned compatible Media object is corrupt"));
        }
        fs::remove_file(&verified)?;
        store::sync_ancestors(root, &verified)?;
        Ok(true)
    }

    /// Recognized canonical objects only. A link count of one is used
    /// *after* the durable receipt protocol and under the same shard lock.
    /// An admitted reference has a separate receipt even if its ordinary
    /// file is unexpectedly missing. Staging and retained sources also
    /// keep links; they cannot be collected while physically pinned.
    pub(super) fn sweep(pool: &Path, id: Uuid) -> Result<usize> {
        fn visit(root: &Path, dir: &Path, depth: usize, removed: &mut usize) -> Result<()> {
            if !exists(dir)? {
                return Ok(());
            }
            if !fs::symlink_metadata(dir)?.is_dir() || dir.canonicalize()? != dir {
                return Err(Error::msg("Invalid compatible Media object directory"));
            }
            for item in fs::read_dir(dir)? {
                let item = item?;
                if item.file_type()?.is_dir() && depth < 5 {
                    visit(root, &item.path(), depth + 1, removed)?;
                } else if item.file_type()?.is_file() {
                    let path = item.path();
                    let key = path.strip_prefix(root).expect("domain root");
                    let names = key.iter().map(|n| n.to_str()).collect::<Option<Vec<_>>>();
                    let Some(names) = names else {
                        continue;
                    };
                    let dummy = "10000000-0000-4000-8000-000000000001";
                    let logical = match names.as_slice() {
                        ["blobs", "originals", _, _, filename] => {
                            PathBuf::from(format!("media/originals/{dummy}/{filename}"))
                        }
                        ["blobs", "representations", profile, _, _, filename]
                            if *profile == REPRESENTATION_PROFILE =>
                        {
                            PathBuf::from(format!(
                                "media/representations/{dummy}/{profile}/{filename}"
                            ))
                        }
                        _ => continue,
                    };
                    let Ok(object) = Object::from_key(&logical) else {
                        continue;
                    };
                    if object.blob != key {
                        continue;
                    }
                    let _lock = Domain::lock(root, &object)?;
                    *removed += usize::from(Domain::collect_unpinned(root, &object)?);
                }
            }
            Ok(())
        }
        let root = dirs(pool, &PathBuf::from(".achrix-objects").join(id.to_string()))?;
        let mut removed = 0;
        visit(&root, &root.join("blobs"), 0, &mut removed)?;
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn compatible_receipts_reconcile_and_isolate() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let pool = temp.path().canonicalize()?;
        let a = pool.join("a");
        let b = pool.join("b");
        let c = pool.join("c");
        for site in [&a, &b, &c] {
            fs::create_dir(site)?;
        }
        let id = Uuid::new_v4();
        let first = Domain::new(pool.clone(), id, Uuid::new_v4());
        let sibling = Domain::new(pool.clone(), id, Uuid::new_v4());
        let isolated = Domain::new(pool.clone(), Uuid::new_v4(), Uuid::new_v4());
        let staged = pool.join("staged");
        fs::write(&staged, b"synthetic immutable image bytes")?;
        let (digest, bytes) = crate::digest::file(&staged)?;
        let key = store::original_key_parts(&Uuid::new_v4().to_string(), "png", &digest)?;
        let object = Object::from_key(&key)?;
        first.admit(&a, &staged, &key, &digest, bytes)?;
        // An independent incoming inode is required, not the first stage.
        let second_stage = pool.join("second-stage");
        fs::copy(&staged, &second_stage)?;
        sibling.admit(&b, &second_stage, &key, &digest, bytes)?;
        let third_stage = pool.join("third-stage");
        fs::copy(&staged, &third_stage)?;
        isolated.admit(&c, &third_stage, &key, &digest, bytes)?;
        fs::remove_file(third_stage)?;
        assert!(same_inode(&a.join(&key), &b.join(&key))?);
        assert!(!same_inode(&a.join(&key), &c.join(&key))?);
        let receipt = first.root()?.join(first.pins()).join(&key);
        let canonical = first.root()?.join(&object.blob);
        assert!(same_inode(&receipt, &canonical)?);
        first.admit(&a, &staged, &key, &digest, bytes)?;
        // An equal-byte independent copy is not a pool pin.
        fs::remove_file(&receipt)?;
        fs::copy(&canonical, &receipt)?;
        assert!(first.admit(&a, &staged, &key, &digest, bytes).is_err());
        assert!(!same_inode(&receipt, &canonical)?);
        fs::remove_file(&receipt)?;
        fs::hard_link(&canonical, &receipt)?;
        fs::remove_file(a.join(&key))?;
        fs::copy(&canonical, a.join(&key))?;
        assert!(first.admit(&a, &staged, &key, &digest, bytes).is_err());
        assert!(!same_inode(&canonical, &a.join(&key))?);
        fs::remove_file(a.join(&key))?;
        assert_eq!(Domain::sweep(&pool, id)?, 0);
        assert!(first.reclaim(&a, &BTreeSet::from([key.clone()])).is_err());
        first.admit(&a, &staged, &key, &digest, bytes)?;
        assert!(same_inode(&a.join(&key), &canonical)?);
        fs::remove_file(a.join(&key))?;
        assert_eq!(first.reclaim(&a, &BTreeSet::new())?, (1, 0));
        assert!(canonical.exists() && b.join(&key).exists());
        fs::remove_file(b.join(&key))?;
        fs::remove_file(staged)?;
        fs::remove_file(second_stage)?;
        assert_eq!(sibling.reclaim(&b, &BTreeSet::new())?, (1, 1));
        assert!(!canonical.exists());
        assert_eq!(Domain::sweep(&pool, isolated.id)?, 0);
        assert!(c.join(&key).exists());
        Ok(())
    }

    #[test]
    fn sweep_races_admission_and_refuses_corruption() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let pool = temp.path().canonicalize()?;
        let site = pool.join("site");
        fs::create_dir(&site)?;
        let domain = Domain::new(pool.clone(), Uuid::new_v4(), Uuid::new_v4());
        let root = domain.root()?;
        for i in 0..8 {
            let orphan = pool.join("orphan");
            let staged = pool.join("incoming");
            fs::write(&orphan, format!("exact synthetic bytes {i}"))?;
            fs::copy(&orphan, &staged)?;
            let (digest, bytes) = crate::digest::file(&orphan)?;
            let key = store::original_key_parts(&Uuid::new_v4().to_string(), "png", &digest)?;
            let object = Object::from_key(&key)?;
            {
                let _lock = Domain::lock(&root, &object)?;
                store::promote(&root, &orphan, &object.blob, &digest, bytes)?;
            }
            fs::remove_file(orphan)?;
            let gate = Barrier::new(2);
            std::thread::scope(|scope| {
                let sweep = scope.spawn(|| {
                    gate.wait();
                    Domain::sweep(&pool, domain.id).unwrap();
                });
                gate.wait();
                domain.admit(&site, &staged, &key, &digest, bytes).unwrap();
                sweep.join().unwrap();
            });
            assert!(same_inode(&root.join(&object.blob), &site.join(&key))?);
            assert!(same_inode(
                &root.join(domain.pins()).join(&key),
                &site.join(&key)
            )?);
            fs::remove_file(staged)?;
        }
        let staged = pool.join("corrupt-incoming");
        fs::write(&staged, b"expected bytes")?;
        let (digest, bytes) = crate::digest::file(&staged)?;
        let key = store::original_key_parts(&Uuid::new_v4().to_string(), "png", &digest)?;
        let object = Object::from_key(&key)?;
        let _lock = Domain::lock(&root, &object)?;
        let canonical = root.join(&object.blob);
        fs::write(&canonical, b"foreign bytes")?;
        drop(_lock);
        assert!(Domain::sweep(&pool, domain.id).is_err());
        assert!(domain.admit(&site, &staged, &key, &digest, bytes).is_err());
        assert_eq!(fs::read(canonical)?, b"foreign bytes");
        assert!(!site.join(key).exists());
        Ok(())
    }
}
