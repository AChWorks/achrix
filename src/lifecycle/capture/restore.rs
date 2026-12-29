// SPDX-License-Identifier: MPL-2.0
//! Independent, offline restoration into pre-provisioned, unregistered
//! targets. Native PostgreSQL owns the transaction; each filesystem root
//! is installed from a verified private sibling stage. An exact transaction
//! receipt and byte/link comparison distinguish a committed retry from
//! unrelated retained data. No registration, access grant or activation.
use super::{
    DATABASE, MEDIA, Manifest, PRIVATE, PUBLICATION, Postgres, open_capture, projection, zip_error,
};
use crate::{
    config::topology::{
        DatabaseTarget, PoolPlacement, SchemaKind, Scope, Topology, database_connection,
    },
    digest,
    lifecycle::{self, RestoreContext},
    sites::{catalog, migrations, ownership, private_root},
};
use flate2::read::MultiGzDecoder;
use laravel::{Error, Result, db, task};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Seek},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};
use tempfile::{NamedTempFile, TempDir};
use uuid::Uuid;
use zip::ZipArchive;

// Compare the native client target with the already observed framework
// connection, even before a new database has an ownership table.
pub(super) const TARGET_SQL: &str = "SELECT json_build_object('database',current_database(),'database_oid',(SELECT oid FROM pg_database WHERE datname=current_database()),'role',current_user,'address',inet_server_addr()::text,'port',inet_server_port(),'server_version',current_setting('server_version_num'),'server_start',extract(epoch FROM pg_postmaster_start_time()))::text";

fn normal_path(path: &Path) -> Result<PathBuf> {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => result.push(name),
            Component::CurDir => {}
            _ => {
                return Err(Error::msg(
                    "Capture archive contains a path outside its root",
                ));
            }
        }
    }
    Ok(result)
}

fn validate_link(path: &Path, link: &Path, hard: bool) -> Result<()> {
    let mut target = if hard {
        PathBuf::new()
    } else {
        path.parent().unwrap_or(Path::new("")).to_owned()
    };
    for part in link.components() {
        match part {
            Component::Normal(name) => target.push(name),
            Component::CurDir => {}
            Component::ParentDir if !hard && target.pop() => {}
            _ => {
                return Err(Error::msg(
                    "Capture archive contains a link outside its root",
                ));
            }
        }
    }
    if target.as_os_str().is_empty() {
        return Err(Error::msg("Capture archive link has no retained target"));
    }
    Ok(())
}

/// Inspect archive metadata before using the maintained streaming tar
/// extractor; do not normalize away a rejected path or skip an entry.
fn validate_tar(file: &File, media: bool) -> Result<()> {
    let mut file = file;
    file.rewind()?;
    let mut archive = tar::Archive::new(MultiGzDecoder::new(file));
    let mut seen = BTreeSet::new();
    for item in archive.entries()? {
        let entry = item?;
        let path = normal_path(&entry.path()?)?;
        let kind = entry.header().entry_type();
        if path.as_os_str().is_empty() && !kind.is_dir() {
            return Err(Error::msg("Invalid capture root entry"));
        }
        // Media can be restored into a private root. Admit only its own
        // namespace and never let a link reach another component.
        if media
            && (kind.is_symlink()
                || !(path.starts_with("media")
                    || (path == Path::new(".achrix-media.lock") && kind.is_file()))
                || (path == Path::new("media") && !kind.is_dir()))
        {
            return Err(Error::msg("Invalid portable Media component path or link"));
        }
        if kind.is_symlink() || kind.is_hard_link() {
            let link = entry
                .link_name()?
                .ok_or_else(|| Error::msg("Capture archive link has no target"))?;
            validate_link(&path, &link, kind.is_hard_link())?;
            if media && !normal_path(&link)?.starts_with("media") {
                return Err(Error::msg("Media hard link leaves its component"));
            }
        } else if !kind.is_dir() && !kind.is_file() {
            return Err(Error::msg(
                "Capture archive contains a non-portable filesystem entry; inspect source root",
            ));
        }
        if !seen.insert(path) {
            return Err(Error::msg("Capture archive contains duplicate paths"));
        }
    }
    Ok(())
}

/// Exact retained bytes, names, ordinary modes and intra-root hard-link
/// relationships. The inode numbers themselves are host-local.
#[derive(Debug, PartialEq, Eq)]
enum Item {
    Directory(u32),
    File {
        mode: u32,
        sha256: String,
        bytes: i64,
    },
    // Sorted traversal fixes the first path independently of host inode
    // numbers. Only that entry stores the shared digest, size and mode.
    HardLink(PathBuf),
    Link(PathBuf),
}

fn inventory(root: &Path, sync: bool) -> Result<BTreeMap<PathBuf, Item>> {
    inventory_selected(root, sync, None)
}

fn inventory_selected(
    root: &Path,
    sync: bool,
    selected: Option<&[&str]>,
) -> Result<BTreeMap<PathBuf, Item>> {
    fn walk(
        root: &Path,
        relative: &Path,
        entries: &mut BTreeMap<PathBuf, Item>,
        links: &mut BTreeMap<(u64, u64), PathBuf>,
        sync: bool,
        selected: Option<&[&str]>,
    ) -> Result<()> {
        let dir = root.join(relative);
        let mut children = fs::read_dir(&dir)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        children.sort_unstable();
        for child in children {
            if relative.as_os_str().is_empty()
                && selected.is_some_and(|names| !names.iter().any(|name| child == *name))
            {
                continue;
            }
            let path = relative.join(&child);
            let full = dir.join(child);
            let meta = fs::symlink_metadata(&full)?;
            let kind = meta.file_type();
            let mode = meta.permissions().mode() & 0o777;
            let item = if kind.is_dir() {
                walk(root, &path, entries, links, sync, None)?;
                Item::Directory(mode)
            } else if kind.is_file() {
                let id = (meta.dev(), meta.ino());
                if let Some(first) = links.get(&id) {
                    Item::HardLink(first.clone())
                } else {
                    let mut file = File::open(&full)?;
                    let (sha256, bytes) = digest::copy(&mut file, io::sink())?;
                    if sync {
                        file.sync_all()?;
                    }
                    if meta.nlink() > 1 {
                        links.insert(id, path.clone());
                    }
                    Item::File {
                        mode,
                        sha256,
                        bytes,
                    }
                }
            } else if kind.is_symlink() {
                let link = fs::read_link(&full)?;
                validate_link(&path, &link, false)?;
                // Existing links must resolve within this private stage, not
                // through a chain of links into an external root.
                match full.canonicalize() {
                    Ok(real) if real.starts_with(root) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    _ => {
                        return Err(Error::msg(
                            "Capture root contains a non-local or unresolved symbolic link",
                        ));
                    }
                }
                Item::Link(link)
            } else {
                return Err(Error::msg(
                    "Capture root contains an unsupported filesystem entry",
                ));
            };
            entries.insert(path, item);
        }
        if sync {
            File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
    let root = root.canonicalize()?;
    let mut entries = BTreeMap::new();
    walk(
        &root,
        Path::new(""),
        &mut entries,
        &mut BTreeMap::new(),
        sync,
        selected,
    )?;
    Ok(entries)
}

enum StageKind {
    Owned(&'static str, Uuid),
    Media { external_owner: Option<Uuid> },
}

struct RootStage {
    _stage: TempDir,
    root: PathBuf,
    target: PathBuf,
    inventory: BTreeMap<PathBuf, Item>,
    retained: bool,
}

impl RootStage {
    fn prepare(file: &File, target: PathBuf, kind: StageKind) -> Result<Self> {
        validate_tar(file, matches!(kind, StageKind::Media { .. }))?;
        let parent = target
            .parent()
            .ok_or_else(|| Error::msg("Restore target has no parent directory"))?;
        let stage = tempfile::Builder::new()
            .prefix(".achrix-restore-")
            .tempdir_in(parent)?;
        let root = stage.path().join("root");
        fs::create_dir(&root)?;
        // Root permissions belong to the destination deployment, not the
        // source archive. The enclosing stage remains private.
        let mut input = file;
        input.rewind()?;
        let mut archive = tar::Archive::new(MultiGzDecoder::new(input));
        archive.set_overwrite(false);
        archive.unpack(&root)?;
        match kind {
            StageKind::Owned(marker, site) => {
                let marker = root.join(marker);
                if !fs::symlink_metadata(&marker)?.is_file()
                    || fs::read_to_string(marker)? != format!("{site}\n")
                {
                    return Err(Error::msg(
                        "Capture filesystem ownership marker differs from selected site",
                    ));
                }
            }
            StageKind::Media {
                external_owner: Some(site),
            } => {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;
                let mut marker = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(root.join(crate::media::placement::SITE_MARKER))?;
                writeln!(marker, "{site}")?;
                marker.sync_all()?;
            }
            StageKind::Media {
                external_owner: None,
            } => {}
        }
        fs::set_permissions(&root, fs::metadata(&target)?.permissions())?;
        // Sync the complete stage, including any new destination marker.
        let inventory = inventory(&root, true)?;
        Ok(Self {
            _stage: stage,
            root,
            target,
            inventory,
            retained: false,
        })
    }

    fn refresh_inventory(&mut self) -> Result<()> {
        self.inventory = inventory(&self.root, true)?;
        Ok(())
    }

    fn inspect_target(&mut self, committed: bool) -> Result<()> {
        self.retained = false;
        if fs::read_dir(&self.target)?.next().transpose()?.is_none() {
            return Ok(());
        }
        if committed && inventory(&self.target, false)? == self.inventory {
            self.retained = true;
            return Ok(());
        }
        Err(Error::msg(format!(
            "Restore target root is not empty or differs from the exact committed capture: {}",
            self.target.display()
        )))
    }

    fn install(self) -> Result<()> {
        if self.retained {
            // A prior rename can be visible after its parent sync failed.
            File::open(self.target.parent().expect("validated parent"))?.sync_all()?;
            return Ok(());
        }
        if fs::read_dir(&self.target)?.next().transpose()?.is_some() {
            return Err(Error::msg(
                "Restore target root changed during the protected operation",
            ));
        }
        // The pre-provisioned target is empty and not registered or serving.
        // Same-filesystem rename publishes the complete root or none of it.
        // Never remove a mounted root or fall back to a partial copy.
        fs::rename(&self.root, &self.target).map_err(|e| Error::msg(format!(
            "Cannot install staged root at {}: {e}; correct the destination and retry the exact capture",
            self.target.display()
        )))?;
        File::open(self.target.parent().expect("validated parent"))?.sync_all()?;
        Ok(())
    }
}

struct Staged {
    sql: NamedTempFile,
    private: RootStage,
    media: Option<RootStage>,
    publication: Option<RootStage>,
    _input: TempDir,
}

fn unpack_component(
    archive: &mut ZipArchive<&mut File>,
    manifest: &Manifest,
    name: &str,
    parent: &Path,
) -> Result<NamedTempFile> {
    // tempfile with a name is needed for pg_restore, which requires seekable
    // custom-archive input. Use the same private staging primitive for tar.
    let mut output = NamedTempFile::new_in(parent)?;
    let record = manifest
        .components
        .get(name)
        .ok_or_else(|| Error::msg("Capture component missing"))?;
    let (sha, size) = digest::copy(
        archive.by_name(name).map_err(zip_error)?,
        output.as_file_mut(),
    )?;
    if sha != record.sha256 || size != record.bytes {
        return Err(Error::msg(format!(
            "Capture component changed during restore admission: {name}"
        )));
    }
    output.as_file_mut().sync_all()?;
    Ok(output)
}

fn validate_manifest(
    manifest: &Manifest,
    site: Uuid,
    installation: Uuid,
    publication: bool,
) -> Result<()> {
    if manifest.site != site || manifest.source_installation == installation {
        return Err(Error::msg(
            "Capture does not identify this site in an independent source installation",
        ));
    }
    if manifest.migrations != migrations::expected(SchemaKind::Site) {
        return Err(Error::msg(
            "Capture native migration history differs from this build; select a compatible build",
        ));
    }
    if manifest.components.contains_key(PUBLICATION) != publication {
        return Err(Error::msg(
            "Destination publication root must match the captured site profile",
        ));
    }
    Ok(())
}

fn unpack_media(file: &File, root: &Path) -> Result<()> {
    validate_tar(file, true)?;
    for name in ["media", ".achrix-media.lock"] {
        if fs::symlink_metadata(root.join(name)).is_ok() {
            return Err(Error::msg(
                "Private capture overlaps the separate Media component",
            ));
        }
    }
    let mut input = file;
    input.rewind()?;
    let mut archive = tar::Archive::new(MultiGzDecoder::new(input));
    archive.set_overwrite(false);
    archive.unpack(root)?;
    Ok(())
}

const MEDIA_ENTRIES: &[&str] = &["media", ".achrix-media.lock"];

fn external_media_stage(file: &File, site: Uuid, target: PathBuf) -> Result<RootStage> {
    RootStage::prepare(
        file,
        target,
        StageKind::Media {
            external_owner: Some(site),
        },
    )
}

/// The pending Control operation and exclusive local site lease own this
/// component, not the private/Theme/publication roots. Use the same portable
/// tar admission, staging and exact byte/link inventory as independent restore.
pub(super) fn relocate_media(site: Uuid, plan: &crate::media::placement::MovePlan) -> Result<()> {
    let source = &plan.source.root;
    let target = &plan.target.root;
    let expected = inventory_selected(source, false, Some(MEDIA_ENTRIES))?;
    let archive = NamedTempFile::new()?;
    let output = super::media_tar(source)?
        .stdout(Stdio::from(archive.reopen()?))
        .stderr(Stdio::piped())
        .output()?;
    if !output.status.success() {
        return Err(Error::msg(format!(
            "Cannot capture selected Media component: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    archive.as_file().sync_all()?;
    if plan.target.external() {
        let mut stage = external_media_stage(archive.as_file(), site, target.clone())?;
        // The freshly created destination marker is the only extra entry.
        let marker = Path::new(crate::media::placement::SITE_MARKER);
        let staged_media = stage
            .inventory
            .iter()
            .filter(|(path, _)| path.as_path() != marker);
        if !stage.inventory.contains_key(marker) || !staged_media.eq(expected.iter()) {
            return Err(Error::msg(
                "Staged Media component differs from retained source",
            ));
        }
        // A nonempty target is acceptable only if it is exactly this
        // pending operation's complete verified stage.
        stage.inspect_target(true)?;
        stage.install()?;
    } else {
        // Keep all non-Media private content in place. Each of the two
        // top-level portable entries is either entirely installed or absent.
        // On interruption verify already installed entries before adding
        // missing ones; no unrelated target bytes are overwritten.
        let stage = RootStage::prepare(
            archive.as_file(),
            target.clone(),
            StageKind::Media {
                external_owner: None,
            },
        )?;
        if stage.inventory != expected {
            return Err(Error::msg(
                "Staged Media component differs from retained source",
            ));
        }
        let present = inventory_selected(target, false, Some(MEDIA_ENTRIES))?;
        // Both inventories are ordered. Compare exactly the already
        // installed top-level components without building a third index.
        let expected_present = expected.iter().filter(|(path, _)| {
            MEDIA_ENTRIES
                .iter()
                .any(|name| path.starts_with(name) && present.contains_key(Path::new(name)))
        });
        if !present.iter().eq(expected_present) {
            return Err(Error::msg(
                "Media move target contains unrelated or changed retained entries",
            ));
        }
        for name in MEDIA_ENTRIES {
            let key = Path::new(name);
            if !expected.contains_key(key) || present.contains_key(key) {
                continue;
            }
            let from = stage.root.join(key);
            let to = target.join(key);
            match fs::symlink_metadata(&to) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                Ok(_) => {
                    return Err(Error::msg(
                        "Media target appeared during component installation",
                    ));
                }
            }
            if *name == "media" {
                fs::rename(from, to)?;
            } else {
                fs::hard_link(from, to)?;
            }
            File::open(target)?.sync_all()?;
        }
    }
    if inventory_selected(target, true, Some(MEDIA_ENTRIES))? != expected {
        return Err(Error::msg(
            "Installed Media component differs from retained source",
        ));
    }
    File::open(target)?.sync_all()?;
    File::open(target.parent().expect("validated parent"))?.sync_all()?;
    Ok(())
}

fn prepare(
    site: Uuid,
    mut file: File,
    manifest: Manifest,
    private: PathBuf,
    media: crate::media::placement::Target,
    publication: Option<PathBuf>,
) -> Result<Staged> {
    // Same admitted open file and manifest; component streaming verifies
    // the exact trusted bytes without hashing the outer archive twice.
    file.rewind()?;
    let mut archive = ZipArchive::new(&mut file).map_err(zip_error)?;
    let input = tempfile::Builder::new()
        .prefix(".achrix-restore-input-")
        .tempdir_in(
            private
                .parent()
                .ok_or_else(|| Error::msg("Restore target has no parent"))?,
        )?;
    let database = unpack_component(&mut archive, &manifest, DATABASE, input.path())?;
    let sql = projection::restore_sql(database.path(), &manifest.relations)?;
    drop(database);
    let private_bytes = unpack_component(&mut archive, &manifest, PRIVATE, input.path())?;
    let mut private = RootStage::prepare(
        private_bytes.as_file(),
        private,
        StageKind::Owned(".achrix-site-owner", site),
    )?;
    drop(private_bytes);
    for name in ["media", ".achrix-media.lock"] {
        if fs::symlink_metadata(private.root.join(name)).is_ok() {
            return Err(Error::msg(
                "Private capture overlaps the separate Media component",
            ));
        }
    }
    let media_bytes = unpack_component(&mut archive, &manifest, MEDIA, input.path())?;
    let media = if media.external() {
        Some(external_media_stage(
            media_bytes.as_file(),
            site,
            media.root,
        )?)
    } else {
        unpack_media(media_bytes.as_file(), &private.root)?;
        private.refresh_inventory()?;
        None
    };
    let publication = match publication {
        Some(target) => {
            let bytes = unpack_component(&mut archive, &manifest, PUBLICATION, input.path())?;
            Some(RootStage::prepare(
                bytes.as_file(),
                target,
                StageKind::Owned(".achrix-publication-owner", site),
            )?)
        }
        None => None,
    };
    Ok(Staged {
        sql,
        private,
        media,
        publication,
        _input: input,
    })
}

pub(super) fn checked(pg: &Postgres, mut command: Command, phase: &str) -> Result<()> {
    let mut diagnostic = tempfile::tempfile()?;
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(diagnostic.try_clone()?)
        .status()
        .map_err(|e| Error::msg(format!("Cannot start native {phase}: {e}")))?;
    if !status.success() {
        diagnostic.rewind()?;
        let mut raw = Vec::new();
        diagnostic.take(64 * 1024).read_to_end(&mut raw)?;
        return Err(Error::msg(format!(
            "Native {phase} failed ({status}): {}",
            pg.diagnostic(&raw)
        )));
    }
    Ok(())
}

/// Import only the admitted site data into the native destination schema.
/// The owner transaction retains FORCE RLS and validates every dependency
/// before committing the exact enrollment receipt. No source DDL, grants,
/// migration history or sequence state is applied.
pub(super) struct RestoreTarget {
    pub installation: Uuid,
    pub pool: Uuid,
    pub instance: Uuid,
    pub placement: PoolPlacement,
    pub site: Uuid,
}

/// Both independent restore and same-installation relocation own the same
/// native data import. Only their destination enrollment metadata differs.
pub(super) struct ImportEnrollment<'a> {
    pub epoch: i64,
    pub operation: Option<Uuid>,
    pub restore: Option<&'a ownership::RestoreReceipt>,
}

pub(super) fn apply_database(
    pg: &Postgres,
    sql: &Path,
    observed: &str,
    enrollment: ImportEnrollment<'_>,
    target: RestoreTarget,
) -> Result<()> {
    pg.verify_query(TARGET_SQL, observed)?;
    let RestoreTarget {
        installation,
        pool,
        instance,
        placement,
        site,
    } = target;
    let policy = placement.key();
    let epoch = enrollment.epoch;
    let operation = enrollment
        .operation
        .map_or_else(|| "NULL".into(), |id| format!("'{id}'::uuid"));
    let sha = match enrollment.restore {
        Some(receipt) => {
            if receipt.sha256.len() != 64
                || !receipt
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(Error::msg("Invalid retained restore identity"));
            }
            format!("'{}'", receipt.sha256)
        }
        None => "NULL".into(),
    };
    let verified = enrollment.restore.is_some_and(|receipt| receipt.verified);
    let idle = enrollment
        .restore
        .and_then(|receipt| receipt.session_idle_minutes)
        .map_or_else(|| "NULL".into(), |n| n.to_string());
    let marker = format!(
        r"
        DO $guard$ BEGIN
            PERFORM 1 FROM public.achrix_ownership WHERE singleton
              AND kind='site' AND identity='{pool}'::uuid
              AND installation_id='{installation}'::uuid
              AND instance_id='{instance}'::uuid AND placement='{policy}' FOR UPDATE;
            IF NOT FOUND OR public.achrix_current_site() IS DISTINCT FROM '{site}'::uuid THEN
                RAISE EXCEPTION 'Restore physical pool or tenant context changed';
            END IF;
            IF EXISTS (SELECT 1 FROM public.site_enrollments
                WHERE site_id='{site}'::uuid OR '{policy}'='dedicated') THEN
                RAISE EXCEPTION 'Restore target enrollment is already retained';
            END IF;
        END $guard$;
        INSERT INTO public.site_enrollments (site_id, placement_epoch, imported_by_move, restore_sha256, restore_verified, restore_session_idle_minutes)
            VALUES ('{site}', {epoch}, {operation}, {sha}, {verified}, {idle});
        SET CONSTRAINTS ALL DEFERRED;
    "
    );
    let validate = r"
        SET CONSTRAINTS ALL IMMEDIATE;
        DO $validate$ BEGIN
            IF (SELECT count(*) FROM public.account_identity) <> 1
              OR (SELECT count(*) FROM public.publication_state) <> 1
              OR (SELECT count(*) FROM public.public_settings_state) <> 1
              OR (SELECT count(*) FROM public.theme_state) <> 1
              OR (SELECT last_id FROM public.account_identity) <
                 (SELECT coalesce(max(id),0) FROM public.accounts)
            THEN
                RAISE EXCEPTION 'Incomplete site singleton or account allocator state';
            END IF;
        END $validate$;
    ";
    let mut apply = pg.command("psql");
    apply
        .args([
            "-X",
            "--quiet",
            "--single-transaction",
            "--set=ON_ERROR_STOP=1",
            "--set=VERBOSITY=terse",
            "--set=SHOW_CONTEXT=never",
            "--command",
        ])
        .arg(marker)
        .arg("--file")
        .arg(sql)
        .arg("--command")
        .arg(validate);
    checked(pg, apply, "site data restore transaction")
}

/// The same verified target and archive envelope are used by review and
/// execution. A review does not stage/extract or reserve the destination;
/// actual execution reobserves it under the exclusive runtime lease.
#[derive(Serialize)]
pub(crate) struct RestorePlan {
    site: Uuid,
    installation: Uuid,
    bundle: PathBuf,
    sha256: String,
    source_installation: Uuid,
    source_public_address: String,
    source_management_address: String,
    source_preview_address: Option<String>,
    private_root: PathBuf,
    media: crate::media::placement::Target,
    publication_root: Option<PathBuf>,
    database_identity: String,
    control_database_identity: String,
    review_digest: String,
    cancellation_digest: String,
    phase: &'static str,
    pool_pending_migrations: Vec<&'static str>,
    #[serde(skip)]
    input: File,
    #[serde(skip)]
    manifest: Manifest,
    #[serde(skip)]
    current: Option<ownership::RestoreReceipt>,
    #[serde(skip)]
    database_receipt: ownership::RestoreReceipt,
    #[serde(skip)]
    verified_receipt: ownership::RestoreReceipt,
}

#[derive(Serialize)]
pub(crate) struct Restored {
    site: Uuid,
    installation: Uuid,
    source_installation: Uuid,
    bundle: PathBuf,
    sha256: String,
    review_digest: String,
    recovered_from: &'static str,
    administrator: &'static str,
    source_public_address: String,
    source_management_address: String,
}

impl Restored {
    pub(crate) fn description(&self) -> String {
        format!(
            "Independent site {} restored; original public address: {}; original management address: {}; administrator state: {}. No site registration, binding change, login proof or activation performed.",
            self.site,
            self.source_public_address,
            self.source_management_address,
            self.administrator
        )
    }
}

fn inspect_root(target: &Path, committed: bool) -> Result<()> {
    if !committed && fs::read_dir(target)?.next().transpose()?.is_some() {
        return Err(Error::msg(format!(
            "Restore target root is not empty: {}",
            target.display()
        )));
    }
    Ok(())
}

fn publication_reader_lease(root: &Path) -> Result<File> {
    let readers = File::open(root)?;
    readers.try_lock().map_err(|e| {
        Error::msg(format!(
            "Drain destination publication readers before restore: {e}"
        ))
    })?;
    Ok(readers)
}

struct Destination {
    installation: Uuid,
    private_root: PathBuf,
    media: crate::media::placement::Target,
    publication_root: Option<PathBuf>,
    database_identity: String,
    control_database_identity: String,
    cancellation_digest: String,
    review_digest: String,
    current: Option<ownership::RestoreReceipt>,
    progress: migrations::Progress,
    enrolled: bool,
}

// Bind the target independently of source availability. Cancellation
// reuses the canonical path recorded at review without reopening it.
async fn destination(site: Uuid, bundle: &Path, expected: &str) -> Result<Destination> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let installation = topology.identity(Scope::Control);
    let scope = Scope::Site(site);
    ownership::verify_ready(topology, Scope::Control).await?;
    if catalog::data_placement(topology, site).await?.is_some() {
        return Err(Error::msg(
            "Restore target is already registered; retained site unchanged",
        ));
    }
    let private_root = topology.private_root(site, &config.app.public_path(""))?;
    let media = crate::media::placement::target(topology, site).await?;
    let publication_root = topology.publication_root(site, &config.app.public_path(""))?;
    if bundle.starts_with(&private_root)
        || bundle.starts_with(&media.root)
        || publication_root
            .as_ref()
            .is_some_and(|root| bundle.starts_with(root))
    {
        return Err(Error::msg(
            "Restore input must be outside destination roots",
        ));
    }
    let connection = database_connection(scope)?;
    let current = ownership::restore_receipt(&connection, site).await?;
    let (progress, enrolled) = ownership::inspect_site_preparation(
        &connection,
        topology,
        site,
        false,
        true,
        ownership::INITIAL_PLACEMENT_EPOCH,
    )
    .await?;
    inspect_root(&private_root, current.is_some())?;
    if media.external() && media.root.exists() {
        inspect_root(&media.root, current.is_some())?;
    }
    if let Some(root) = &publication_root {
        inspect_root(root, current.is_some())?;
        // Observe reader ownership without keeping a lease across review.
        // Execution acquires and retains the lease before any restore effect.
        drop(publication_reader_lease(root)?);
    }
    let database_identity = ownership::physical_identity(&connection).await?;
    let control_database_identity =
        ownership::physical_identity(&db::connection("control")?).await?;
    let review_digest = digest::bytes(&serde_json::to_vec(&(
        topology.revision(),
        site,
        installation,
        &bundle,
        &expected,
        &database_identity,
        &control_database_identity,
        &private_root,
        &media,
        &publication_root,
    ))?);
    // Ordinary retries must survive our own preparation. Cancellation
    // additionally requires the pre-effect migration and reservation state.
    let reservation = crate::media::placement::reservation_state(topology, site, &media).await?;
    let pool_claim =
        catalog::pool_claim_on(&db::connection("control")?, topology.site_data_pool(site)?)
            .await?
            .map(|claim| (claim.instance, claim.placement));
    let cancellation_digest = digest::bytes(&serde_json::to_vec(&(
        &review_digest,
        progress.pending(),
        reservation,
        pool_claim,
    ))?);
    Ok(Destination {
        installation,
        private_root,
        media,
        publication_root,
        database_identity,
        control_database_identity,
        review_digest,
        cancellation_digest,
        current,
        progress,
        enrolled,
    })
}

pub(crate) async fn check_cancel(
    site: Uuid,
    bundle: PathBuf,
    expected: String,
    review: &str,
) -> Result<serde_json::Value> {
    let config = laravel::config();
    let context = config
        .get::<RestoreContext>()
        .ok_or_else(|| Error::msg("Run cancellation through the offline restore command"))?;
    let path = &context.0.topology_path;
    let _runtime = lifecycle::runtime_lease(path, true)?;
    let _lock = lifecycle::lock(path)?;
    if Topology::load(path)?.revision() != config.section::<Topology>().revision() {
        return Err(Error::msg(
            "Protected topology changed; review the destination again",
        ));
    }
    let target = destination(site, &bundle, &expected).await?;
    if target.current.is_some() || target.enrolled || target.cancellation_digest != review {
        return Err(Error::msg(
            "Restore has committed or target changed; retry the exact restore",
        ));
    }
    Ok(
        serde_json::json!({"phase":"empty", "review_digest": target.review_digest,
        "pool_pending_migrations": target.progress.pending()}),
    )
}

pub(crate) async fn review(site: Uuid, bundle: PathBuf, expected: String) -> Result<RestorePlan> {
    if expected.len() != 64
        || !expected
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(Error::msg("Expected the exact trusted capture SHA-256"));
    }
    let bundle = bundle.canonicalize()?;
    let Destination {
        installation,
        private_root,
        media,
        publication_root,
        database_identity,
        control_database_identity,
        review_digest,
        cancellation_digest,
        current,
        progress,
        enrolled,
    } = destination(site, &bundle, &expected).await?;
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let scope = Scope::Site(site);
    let connection = database_connection(scope)?;
    let path = bundle.clone();
    let sha = expected.clone();
    let (input, manifest) = task::spawn_blocking(move || -> Result<_> {
        let mut file = File::open(path)?;
        let (_, manifest, _, _) = open_capture(&mut file, Some(&sha))?;
        Ok((file, manifest))
    })
    .await??;
    validate_manifest(&manifest, site, installation, publication_root.is_some())?;
    let database_receipt = ownership::RestoreReceipt {
        sha256: expected.clone(),
        verified: false,
        session_idle_minutes: manifest.session_idle_minutes,
    };
    let verified_receipt = ownership::RestoreReceipt {
        verified: true,
        ..database_receipt.clone()
    };
    let phase = if current.as_ref() == Some(&database_receipt) {
        "database_committed"
    } else if current.as_ref() == Some(&verified_receipt) {
        "verified"
    } else {
        if current.is_some() {
            return Err(Error::msg(
                "Destination restore receipt differs from the exact capture",
            ));
        }
        "empty"
    };
    if enrolled != (phase != "empty") || (enrolled && !progress.ready()) {
        return Err(Error::msg(
            "Restore target has unrelated or incomplete retained enrollment",
        ));
    }
    if progress.ready() {
        ownership::verify_runtime_profile(topology, site).await?;
        if projection::inspect(&connection).await? != manifest.relations {
            return Err(Error::msg(
                "Destination portable schema differs from capture",
            ));
        }
    } else {
        crate::sites::runtime::preflight(topology, topology.site_data_pool(site)?, &connection)
            .await?;
        crate::app::verify_migration_artifact(
            topology,
            topology.database_target(scope)?,
            &config.app.base_path,
        )?;
    }
    Ok(RestorePlan {
        site,
        installation,
        bundle,
        sha256: expected,
        source_installation: manifest.source_installation,
        source_public_address: manifest.public_address.clone(),
        source_management_address: manifest.management_address.clone(),
        source_preview_address: manifest.preview_address.clone(),
        private_root,
        media,
        publication_root,
        database_identity,
        control_database_identity,
        review_digest,
        cancellation_digest,
        phase,
        pool_pending_migrations: progress.pending().to_vec(),
        input,
        manifest,
        current,
        database_receipt,
        verified_receipt,
    })
}

pub(crate) async fn restore(
    site: Uuid,
    bundle: PathBuf,
    expected: String,
    expected_review: Option<&str>,
) -> Result<Restored> {
    let config = laravel::config();
    let context = config.get::<RestoreContext>().ok_or_else(|| {
        Error::msg("Run restore directly through the protected offline host command")
    })?;
    let path = &context.0.topology_path;
    let topology = config.section::<Topology>();
    let mut runtime = lifecycle::runtime_lease(path, true)?;
    let mut lock = lifecycle::lock(path)?;
    if Topology::load(path)?.revision() != topology.revision() {
        return Err(Error::msg(
            "Protected topology changed; review the destination again",
        ));
    }
    let reviewed = review(site, bundle, expected).await?;
    if expected_review.is_some_and(|expected| expected != reviewed.review_digest) {
        return Err(Error::msg(
            "Restore review changed; review the current selected destination again",
        ));
    }
    let scope = Scope::Site(site);
    let connection = database_connection(scope)?;
    let control = db::connection("control")?;
    // Keep the destination directory inode leased until installation and
    // verification. A fresh lease is taken after native pool preparation.
    let mut readers = reviewed
        .publication_root
        .as_deref()
        .map(publication_reader_lease)
        .transpose()?;
    let committed = reviewed.phase != "empty";
    let database_receipt = reviewed.database_receipt.clone();
    let verified_receipt = reviewed.verified_receipt.clone();
    let installation = reviewed.installation;
    let pool = topology.site_data_pool(site)?;
    let relations = reviewed.manifest.relations.clone();
    let reserved_media = crate::media::placement::reserve(topology, site).await?;
    if reserved_media.root != reviewed.media.root || reserved_media.pool != reviewed.media.pool {
        return Err(Error::msg(
            "Media placement changed during restore admission",
        ));
    }
    let media = crate::media::placement::prepare_namespace(topology, site, false).await?;
    let private = reviewed.private_root.clone();
    let publication = reviewed.publication_root.clone();
    let mut staged = task::spawn_blocking(move || -> Result<_> {
        let mut staged = prepare(
            site,
            reviewed.input,
            reviewed.manifest,
            private,
            media,
            publication,
        )?;
        staged.private.inspect_target(committed)?;
        if let Some(media) = &mut staged.media {
            media.inspect_target(committed)?;
        }
        if let Some(publication) = &mut staged.publication {
            publication.inspect_target(committed)?;
        }
        Ok(staged)
    })
    .await??;
    if !reviewed.pool_pending_migrations.is_empty() {
        // Use the ordinary separately admitted migration child, not a
        // second migrator or a lock bypass. Re-admit everything before
        // applying site data. A lost response retains only native schema.
        drop(readers);
        drop(lock);
        drop(runtime);
        lifecycle::migrate_physical(
            &context.0,
            topology,
            DatabaseTarget::SitePool(pool),
            Some(&reviewed.database_identity),
            true,
        )
        .await?;
        runtime = lifecycle::runtime_lease(path, true)?;
        lock = lifecycle::lock(path)?;
        readers = reviewed
            .publication_root
            .as_deref()
            .map(publication_reader_lease)
            .transpose()?;
    }
    // Hold the leases, including during native import and verification.
    let leases = Arc::new((runtime, lock, readers));
    let media = crate::media::placement::target(topology, site).await?;
    if media.root != reviewed.media.root || media.pool != reviewed.media.pool {
        return Err(Error::msg(
            "Media placement changed after restore preparation",
        ));
    }

    if Topology::load(path)?.revision() != topology.revision()
        || ownership::physical_identity(&connection).await? != reviewed.database_identity
        || ownership::physical_identity(&control).await? != reviewed.control_database_identity
        || ownership::restore_receipt(&connection, site).await? != reviewed.current
    {
        return Err(Error::msg("Restore PostgreSQL target changed since review"));
    }
    // Use the same Control claim gate as registration. It prevents
    // independent operator invocations from enrolling the selected site
    // during the separately committed native database and root effects.
    let observed: String = connection
        .query(TARGET_SQL)
        .scalar()
        .await?
        .ok_or_else(|| Error::msg("Cannot observe destination PostgreSQL identity"))?;
    let pg = Postgres::for_capture(topology.site_database_url(site)?, site)?;
    let expected_receipt = database_receipt.clone();
    catalog::retain_prepared_pool(topology, site, &connection, None).await?;
    control.transaction(async |tx| {
        tx.query("SELECT singleton FROM public.achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        if catalog::data_placement_on(&control, topology, site).await?.is_some() {
            return Err(Error::msg("Restore target is already registered; retained site unchanged"));
        }
        let (progress, enrolled) = ownership::inspect_site_preparation(
            &connection, topology, site, false, false, ownership::INITIAL_PLACEMENT_EPOCH,
        ).await?;
        if !progress.ready() || enrolled != committed
            || ownership::restore_receipt(&connection, site).await? != reviewed.current
        {
            return Err(Error::msg("Restore enrollment or migration state changed since review"));
        }
        ownership::verify_runtime_profile(topology, site).await?;
        if projection::inspect(&connection).await? != relations {
            return Err(Error::msg("Destination portable schema differs from capture"));
        }
        let physical = ownership::physical_pool_claim(&connection, topology, pool).await?;
        catalog::verify_retained_pool_on(&control, pool, &physical).await?;
        let target = RestoreTarget {
            installation, pool, site,
            instance: crate::config::topology::parse_id(&physical.instance)?,
            placement: topology.pool_placement(pool)?,
        };
        let import_leases = leases.clone();
        let (private, media, publication) = task::spawn_blocking(move || -> Result<_> {
            // Cancellation of the async command cannot release its host
            // leases while a native blocking import is still running.
            let _leases = import_leases;
            staged.private.inspect_target(committed)?;
            if let Some(media) = &mut staged.media { media.inspect_target(committed)?; }
            if let Some(publication) = &mut staged.publication {
                publication.inspect_target(committed)?;
            }
            if !committed {
                apply_database(&pg, staged.sql.path(), &observed, ImportEnrollment {
                    epoch: ownership::INITIAL_PLACEMENT_EPOCH,
                    operation: None,
                    restore: Some(&database_receipt),
                }, target)?;
            }
            Ok((staged.private, staged.media, staged.publication))
        }).await??;
    // Re-observe native transaction and retained history before publishing
    // either root. On interruption, the same capture can resume; unrelated
    // target data never qualifies as a committed retry.
    ownership::verify_ready(topology, scope).await?;
    let observed_receipt = ownership::restore_receipt(&connection, site).await?;
    if observed_receipt.as_ref() != Some(&expected_receipt)
        && observed_receipt.as_ref() != Some(&verified_receipt)
    {
        return Err(Error::msg(
            "Destination restore transaction receipt differs; inspect retained database before proceeding",
        ));
    }
    ownership::verify_runtime_profile(topology, site).await?;
    let install_leases = leases.clone();
    task::spawn_blocking(move || -> Result<()> {
        let _leases = install_leases;
        private.install()?;
        if let Some(media) = media { media.install()?; }
        if let Some(publication) = publication {
            publication.install()?;
        }
        Ok(())
    })
    .await??;
    private_root::verify(topology, site)?;
    crate::media::maintenance::verify_capture(site).await?;
    crate::themes::store::verify_capture(site).await?;
    crate::publication::maintenance::verify_capture(site).await?;
    // Commit only the completion marker after both installed roots and
    // their owning references have been checked. The site is still not
    // registered. Reentry can reconstruct either phase without clobber.
    ownership::confirm_restore(
        &connection,
        site,
        &reviewed.database_identity,
        &verified_receipt,
    )
    .await?;
    if ownership::restore_receipt(&connection, site)
        .await?
        .as_ref()
        != Some(&verified_receipt)
    {
        return Err(Error::msg(
            "Restore verification receipt is not confirmed; retry the exact capture",
        ));
    }
        Ok(())
    }).await?;
    let access = crate::accounts::inspect_initial_accounts(site, true).await?;
    let access = if matches!(
        access,
        crate::accounts::InitialAccountState::AdministratorObserved
    ) {
        "enabled administrator and credential observed (login not verified)"
    } else {
        "independent destination administrator recovery required before activation"
    };
    Ok(Restored {
        site,
        installation,
        source_installation: reviewed.source_installation,
        bundle: reviewed.bundle,
        sha256: reviewed.sha256,
        review_digest: reviewed.review_digest,
        recovered_from: reviewed.phase,
        administrator: access,
        source_public_address: reviewed.source_public_address,
        source_management_address: reviewed.source_management_address,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_distinguishes_links_copies_and_changed_content() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let first = root.join("a");
        let alias = root.join("b");
        fs::write(&first, b"same")?;
        fs::hard_link(&first, &alias)?;
        let expected = inventory(root, true)?;
        fs::remove_file(&alias)?;
        fs::copy(&first, &alias)?;
        assert_ne!(inventory(root, false)?, expected);
        fs::remove_file(&first)?;
        fs::hard_link(&alias, &first)?;
        assert_eq!(inventory(root, false)?, expected);
        fs::write(&alias, b"diff")?;
        assert_ne!(inventory(root, false)?, expected);
        Ok(())
    }

    #[test]
    fn media_validation_precedes_extraction() -> Result<()> {
        use flate2::{Compression, write::GzEncoder};
        use tar::EntryType;
        for (name, kind, link) in [
            ("media/body", EntryType::Regular, None),
            (".achrix-media-owner", EntryType::Regular, None),
            ("media/alias", EntryType::Symlink, Some("body")),
            ("media/alias", EntryType::Link, Some(".achrix-media.lock")),
            ("media", EntryType::Regular, None),
        ] {
            let temp = tempfile::tempdir()?;
            let file = tempfile::tempfile()?;
            let mut archive = tar::Builder::new(GzEncoder::new(&file, Compression::fast()));
            for (path, ty, target) in [("media/body", EntryType::Regular, None), (name, kind, link)]
            {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(ty);
                header.set_size(0);
                header.set_mode(0o600);
                if let Some(to) = target {
                    header.set_link_name(to)?;
                }
                archive.append_data(&mut header, path, io::empty())?;
            }
            archive.into_inner()?.finish()?;
            assert!(unpack_media(&file, temp.path()).is_err());
            assert!(fs::read_dir(temp.path())?.next().is_none());
        }
        Ok(())
    }

    // Exercise the actual native component writer, validator and destination
    // stage, not an independent tar implementation. No DB or host setup is
    // required for this filesystem-level portability invariant.
    #[test]
    fn compatible_media_component_is_independent_of_external_links() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let pool = base.join("pool");
        let selected = pool.join("selected");
        let sibling = pool.join("sibling");
        let objects = pool.join("objects");
        let publication = base.join("publication");
        let private = base.join("private");
        let external = base.join("external");
        for path in [
            &selected,
            &sibling,
            &objects,
            &publication,
            &private,
            &external,
        ] {
            fs::create_dir_all(path)?;
        }
        fs::create_dir_all(selected.join("media/originals/old"))?;
        fs::create_dir_all(selected.join("media/originals/duplicate"))?;
        fs::create_dir_all(selected.join("media/originals/new"))?;
        fs::create_dir_all(selected.join("media/representations/old"))?;
        fs::create_dir_all(selected.join("media/representations/duplicate"))?;
        let original = objects.join("original");
        let prepared = objects.join("representation");
        fs::write(&original, b"historical original bytes")?;
        fs::write(&prepared, b"historical prepared bytes")?;
        for path in [
            selected.join("media/originals/old/content.png"),
            selected.join("media/originals/duplicate/content.png"),
            sibling.join("original"),
            objects.join("selected-original-pin"),
        ] {
            fs::hard_link(&original, path)?;
        }
        for path in [
            selected.join("media/representations/old/content.png"),
            selected.join("media/representations/duplicate/content.png"),
            sibling.join("representation"),
            objects.join("selected-representation-pin"),
            publication.join("active.png"),
        ] {
            fs::hard_link(&prepared, path)?;
        }
        fs::write(
            selected.join("media/originals/new/content.png"),
            b"newer distinct original bytes",
        )?;
        fs::write(selected.join(".achrix-media.lock"), b"")?;
        fs::write(selected.join(".achrix-media-owner"), b"source identity")?;
        fs::write(sibling.join("unrelated"), b"sibling-only bytes")?;
        fs::write(private.join("keep"), b"unrelated private content")?;

        let expected = inventory_selected(&selected, false, Some(MEDIA_ENTRIES))?;
        let archive = NamedTempFile::new_in(&base)?;
        let output = super::super::media_tar(&selected)?
            .stdout(Stdio::from(archive.reopen()?))
            .stderr(Stdio::piped())
            .output()?;
        assert!(output.status.success(), "{:?}", output.stderr);
        validate_tar(archive.as_file(), true)?;

        // All pool paths become unavailable before destination preparation.
        // Publication remains active on its original immutable bytes.
        let offline = base.join("offline-pool");
        fs::rename(&pool, &offline)?;
        unpack_media(archive.as_file(), &private)?;
        assert_eq!(
            inventory_selected(&private, false, Some(MEDIA_ENTRIES))?,
            expected
        );
        assert_eq!(
            fs::read(private.join("keep"))?,
            b"unrelated private content"
        );
        assert!(!private.join(".achrix-media-owner").exists());

        let site = Uuid::new_v4();
        let mut stage = external_media_stage(archive.as_file(), site, external.clone())?;
        stage.inspect_target(false)?;
        stage.install()?;
        assert_eq!(
            inventory_selected(&external, false, Some(MEDIA_ENTRIES))?,
            expected
        );
        assert_eq!(
            fs::read_to_string(external.join(crate::media::placement::SITE_MARKER))?,
            format!("{site}\n")
        );
        assert_eq!(
            fs::read(publication.join("active.png"))?,
            b"historical prepared bytes"
        );

        let restored = external.join("media/originals/old/content.png");
        let restored_inode = restored.metadata()?.ino();
        assert_ne!(
            restored_inode,
            offline.join("objects/original").metadata()?.ino()
        );
        let mut retry = external_media_stage(archive.as_file(), site, external.clone())?;
        retry.inspect_target(true)?;
        retry.install()?;
        assert_eq!(restored.metadata()?.ino(), restored_inode);
        assert_eq!(
            fs::read(offline.join("sibling/unrelated"))?,
            b"sibling-only bytes"
        );
        Ok(())
    }
}
