// SPDX-License-Identifier: MPL-2.0
//! Originals and representations belong to the selected site's private disk.
//! Ingestion and representation preparation are independent: a codec failure
//! never removes or overwrites an admitted original.
use super::{
    REPRESENTATION_PROFILE,
    codec::{self, Format},
};
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::parse_id,
    editorial::{
        document::MediaRef,
        store::{self as editorial, Page},
    },
    sites::catalog,
};
use laravel::{
    Error, Result,
    config::filesystems::LocalDisk,
    db,
    http::UploadedFile,
    storage::{self, Disk},
    task,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(schemars::JsonSchema, Debug, Deserialize, Serialize)]
pub struct Output {
    pub format: String,
    pub width: i32,
    pub height: i32,
    pub byte_count: i64,
}
#[derive(schemars::JsonSchema, Debug, db::FromRow, Serialize)]
pub struct MediaItem {
    pub media_id: String,
    pub source_id: String,
    pub filename: String,
    pub format: String,
    pub byte_count: i64,
    pub created_at: String,
    pub processing_error: Option<String>,
    pub optimizing: bool,
    pub optimization_failed: bool,
    #[db(json)]
    pub outputs: Vec<Output>,

    pub width: Option<i32>,
    pub height: Option<i32>,
}
#[derive(db::FromRow)]
struct Source {
    media_id: String,
    source_id: String,
    parent_revision: Option<String>,
    filename: String,
    format: String,
    byte_count: i64,
    digest: String,
    actor_key: String,
}
#[derive(db::FromRow)]
struct Prepared {
    digest: String,
    byte_count: i64,
    width: i32,
    height: i32,
}
#[derive(Debug)]
pub(crate) struct Representation {
    pub path: PathBuf,
    pub mime: &'static str,
    pub format: &'static str,
    pub digest: String,
    pub byte_count: i64,
    pub width: i32,
    pub height: i32,
}

mod optimize;
pub(crate) use optimize::{
    ImageSet, ProfileRead, ProfileView, ProfileWrite, publication_images, regenerate, start,
};
fn id(value: &str) -> Result<String> {
    Ok(parse_id(value)
        .map_err(|_| editorial::invalid("invalid_media_identity"))?
        .to_string())
}
fn format(value: &str) -> Result<Format> {
    Format::from_name(value).ok_or_else(|| Error::msg("Unknown retained Media format"))
}
pub(super) async fn root(site: Uuid) -> Result<PathBuf> {
    super::placement::root(site).await
}
fn disk(root: &Path) -> Result<Disk> {
    storage::build(LocalDisk::new(root))
}
pub(super) fn valid_digest(value: &str) -> Result<&str> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::msg("Invalid retained Media digest"));
    }
    Ok(value)
}
fn original_key(source: &Source) -> Result<PathBuf> {
    original_key_parts(&source.source_id, &source.format, &source.digest)
}
pub(super) fn original_key_parts(source: &str, format_name: &str, digest: &str) -> Result<PathBuf> {
    let id = id(source)?;
    let digest = valid_digest(digest)?;
    let format = format(format_name)?.name();
    Ok(PathBuf::from(format!(
        "media/originals/{id}/{digest}.{format}"
    )))
}
pub(super) fn representation_key(source: &str, format_name: &str, digest: &str) -> Result<PathBuf> {
    let id = id(source)?;
    let digest = valid_digest(digest)?;
    let format = format(format_name)?.name();
    Ok(PathBuf::from(format!(
        "media/representations/{id}/{REPRESENTATION_PROFILE}/{digest}.{format}"
    )))
}
pub(super) fn verified_file(root: &Path, key: &Path) -> Result<PathBuf> {
    let path = root.join(key);
    let canonical = path
        .canonicalize()
        .map_err(|e| Error::msg(format!("Media file unavailable: {e}")))?;
    if !canonical.starts_with(root) || !canonical.is_file() || canonical != path {
        return Err(Error::msg("Invalid Media storage identity"));
    }
    Ok(path)
}
use crate::digest::file as digest_file;
pub(super) fn sync_ancestors(root: &Path, path: &Path) -> Result<()> {
    let mut dir = path
        .parent()
        .ok_or_else(|| Error::msg("Media path has no owner"))?;
    loop {
        fs::File::open(dir)?.sync_all()?;
        if dir == root {
            break;
        }
        dir = dir
            .parent()
            .filter(|d| d.starts_with(root))
            .ok_or_else(|| Error::msg("Media path leaves its owner"))?;
    }
    Ok(())
}
// Every writer holds a shared lease until all its temporary and committed
// filesystem effects are reconciled. Maintenance uses the exclusive lease;
// normal writers do not serialize against one another. Keep this guard in
// the blocking task's owning value, including after request cancellation.
fn open_media_lease(root: &Path) -> Result<File> {
    let path = root.join(".achrix-media.lock");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)?;
    if path.canonicalize()? != path || !fs::symlink_metadata(&path)?.file_type().is_file() {
        return Err(Error::msg("Invalid Media maintenance lease identity"));
    }
    Ok(lock)
}
pub(super) fn maintenance_lease(root: &Path) -> Result<File> {
    let lock = open_media_lease(root)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(Error::msg("Media maintenance lease is busy")),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}
struct Stage {
    directory: tempfile::TempDir,
    _lease: File,
    _site: std::sync::Arc<File>,
}
impl Stage {
    fn path(&self) -> &Path {
        self.directory.path()
    }
}
async fn stage_dir(site_lease: std::sync::Arc<File>, root: &Path) -> Result<Stage> {
    let root = root.to_owned();
    let (root, lease, site_lease) = task::spawn_blocking(move || -> Result<_> {
        let lease = open_media_lease(&root)?;
        Ok((root, lease, site_lease))
    })
    .await??;
    crate::execution::wait_for_lock(|| lease.try_lock_shared()).await?;
    task::spawn_blocking(move || {
        let staging = root.join("media/staging");
        fs::create_dir_all(&staging)?;
        if staging.canonicalize()? != staging {
            return Err(Error::msg("Invalid Media staging root"));
        }
        Ok(Stage {
            directory: tempfile::Builder::new()
                .prefix("stage-")
                .tempdir_in(staging)?,
            _lease: lease,
            _site: site_lease,
        })
    })
    .await?
}
/// The final name is immutable and includes the verified content digest.
/// A previous uncertain filesystem effect is reconciled, never overwritten.
pub(super) fn promote(
    root: &Path,
    staged: &Path,
    key: &Path,
    expected: &str,
    size: i64,
) -> Result<()> {
    link_durable(root, staged, key, |actual, created| {
        if created {
            return Ok(());
        }
        let (digest, count) = digest_file(actual)?;
        if digest != expected || count != size {
            return Err(Error::msg("Retained Media bytes do not match exact source"));
        }
        Ok(())
    })
}

/// Reconcile a pre-existing name before syncing the file and its ancestors.
pub(super) fn link_durable(
    root: &Path,
    staged: &Path,
    key: &Path,
    verify: impl FnOnce(&Path, bool) -> Result<()>,
) -> Result<()> {
    let path = root.join(key);
    let parent = path
        .parent()
        .ok_or_else(|| Error::msg("Missing Media owner directory"))?;
    fs::create_dir_all(parent)?;
    if parent.canonicalize()? != parent {
        return Err(Error::msg("Invalid Media destination root"));
    }
    match fs::hard_link(staged, &path) {
        Ok(()) => verify(&path, true)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            verify(&verified_file(root, key)?, false)?;
        }
        Err(e) => return Err(e.into()),
    }
    fs::File::open(&path)?.sync_all()?;
    sync_ancestors(root, &path)
}
fn admit(
    domain: Option<&super::objects::Domain>,
    root: &Path,
    staged: &Path,
    key: &Path,
    digest: &str,
    size: i64,
) -> Result<()> {
    match domain {
        Some(domain) => domain.admit(root, staged, key, digest, size),
        None => promote(root, staged, key, digest, size),
    }
}
// The filename is descriptive metadata, never a storage path or asset key.
fn consistent_filename(name: &str, format: Format) -> String {
    let suffix = if format == Format::Jpeg {
        "jpg"
    } else {
        format.name()
    };
    if name.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case(suffix) || ext.eq_ignore_ascii_case(format.name())
    }) {
        return name.to_owned();
    }
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{}.{suffix}", if stem.is_empty() { "image" } else { stem })
}

/// A separately retained source owns its own immutable directory entry.
/// Reuse a verified inode only inside the selected site's private storage
/// and only between originals or between equivalent clean representations.
fn reuse_existing(
    domain: Option<&super::objects::Domain>,
    root: &Path,
    candidate: &Path,
    key: &Path,
    digest: &str,
    size: i64,
) -> Result<()> {
    let path = verified_file(root, candidate)?;
    // Compatible admission verifies this candidate under the object lock.
    if domain.is_none() && digest_file(&path)? != (digest.to_owned(), size) {
        return Err(Error::msg("Retained Media reuse candidate digest mismatch"));
    }
    admit(domain, root, &path, key, digest, size)
}
fn reuse_bytes(
    domain: Option<&super::objects::Domain>,
    root: &Path,
    candidate: Option<PathBuf>,
    staged: &Path,
    key: &Path,
    digest: &str,
    size: i64,
) -> Result<()> {
    if let Some(candidate) = candidate {
        reuse_existing(domain, root, &candidate, key, digest, size)
    } else {
        admit(domain, root, staged, key, digest, size)
    }
}

async fn source(conn: &db::Connection, media: &str, revision: &str) -> Result<Source> {
    let media = id(media)?;
    let revision = id(revision)?;
    db::query!(conn,"SELECT media_id::text AS media_id,id::text AS source_id,parent_revision::text AS parent_revision,filename,format,byte_count,digest,actor_key FROM media_sources WHERE media_id={media}::uuid AND id={revision}::uuid").select_one_as().await?.ok_or_else(||laravel::abort(404))
}
async fn prepared(conn: &db::Connection, source: &str) -> Result<Option<Prepared>> {
    db::query!(conn,"SELECT digest,byte_count,width,height FROM media_representations WHERE source_id={source}::uuid AND profile={REPRESENTATION_PROFILE}").select_one_as().await
}
async fn item(conn: &db::Connection, media: &str, source: &str) -> Result<MediaItem> {
    db::query!(conn,"SELECT s.media_id::text AS media_id,s.id::text AS source_id,s.filename,s.format,s.byte_count,s.created_at::text AS created_at,s.processing_error,s.optimization_request IS NOT NULL AS optimizing,s.optimization_failed,
        (SELECT COALESCE(jsonb_agg(jsonb_build_object('format',v.format,'width',v.width,'height',v.height,'byte_count',v.byte_count) ORDER BY v.width,v.format),'[]'::jsonb) FROM media_representations v WHERE v.source_id=s.id) AS outputs,r.width,r.height FROM media_sources s LEFT JOIN media_representations r ON r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE} WHERE s.media_id={media}::uuid AND s.id={source}::uuid").select_one_as().await?.ok_or_else(||laravel::abort(404))
}

pub(crate) enum Upload {
    Multipart(UploadedFile),
    Bytes(Vec<u8>),
    Downloaded(tempfile::NamedTempFile),
}

/// Native multipart uploads already spool the incoming file. Copy it through
/// the on-demand local disk outside the owning DB lock, then commit the exact
/// immutable original and its identity under the short admission transaction.
pub async fn upload(
    actor: &Principal,
    site: Uuid,
    media: &str,
    revision: &str,
    expected_head: Option<&str>,
    filename: Option<String>,
    file: UploadedFile,
) -> Result<MediaItem> {
    upload_source(
        actor,
        site,
        media,
        revision,
        expected_head,
        filename,
        Upload::Multipart(file),
    )
    .await
}

pub(crate) async fn upload_source(
    actor: &Principal,
    site: Uuid,
    media: &str,
    revision: &str,
    expected_head: Option<&str>,
    filename: Option<String>,
    file: Upload,
) -> Result<MediaItem> {
    accounts::authorize_site(actor, site, SiteCapability::ManageMedia).await?;
    let media = id(media)?;
    let revision = id(revision)?;
    let parent_revision = expected_head.map(id).transpose()?;
    let explicit_name = filename.is_some();
    let filename = match (filename, &file) {
        (Some(name), _) => name,
        (None, Upload::Multipart(file)) => file.client_name().to_owned(),
        _ => return Err(editorial::invalid("invalid_media_filename")),
    };
    if filename.contains('\0') {
        return Err(editorial::invalid("invalid_media_filename"));
    }
    let owner = accounts::site_actor_key(actor);
    let site_lease = crate::lifecycle::site_operation_lease(site).await?;
    let location = super::placement::location(site).await?;
    let root = location.root;
    let domain = location.reuse.as_ref();
    let incoming = stage_dir(site_lease, &root).await?;
    let write_root = root.clone();
    // Native local-disk write internally runs blocking copy/commit tasks.
    // Retain the stage and lease in the async owner until the native write
    // completes, even if the HTTP caller disconnects and drops this handle.
    // This task writes only private staging; admission remains below.
    let incoming = task::spawn(async move {
        let relative = incoming
            .path()
            .strip_prefix(&write_root)
            .map_err(|_| Error::msg("Invalid Media staging ownership"))?
            .to_str()
            .ok_or_else(|| Error::msg("Invalid Media staging path"))?;
        let storage = disk(&write_root)?;
        match file {
            Upload::Multipart(file) => {
                storage.put_file_as(relative, &file, "original").await?;
            }
            Upload::Downloaded(file) => {
                let original = incoming.path().join("original");
                // Cross-filesystem safe. Keep staging and its lease alive
                // through the copy even if the request is cancelled.
                task::spawn_blocking(move || fs::copy(file.path(), original)).await??;
            }
            Upload::Bytes(bytes) => {
                storage.put(&format!("{relative}/original"), bytes).await?;
            }
        }
        Ok::<_, Error>(incoming)
    })
    .await??;
    let staged = incoming.path().join("original");
    let path = staged.clone();
    // Recognition may parse a complete XML tree. Carry both the shared
    // work permit and the staging lease into the blocking task.
    let work = crate::execution::acquire(site, "media").await;
    let (incoming, recognized, digest, byte_count) = work
        .run(move || -> Result<_> {
            let format = codec::recognize(&path)
                .map_err(|_| editorial::invalid("unsupported_media_format"))?;
            let (digest, bytes) = digest_file(&path)?;
            Ok((incoming, format, digest, bytes))
        })
        .await??;
    let filename = if explicit_name {
        consistent_filename(&filename, recognized)
    } else {
        filename
    };
    let proposed = Source {
        media_id: media.clone(),
        source_id: revision.clone(),
        parent_revision,
        filename,
        format: recognized.name().into(),
        byte_count,
        digest,
        actor_key: owner,
    };
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |_, tx|{
        accounts::admit_site_mutation(actor,site,SiteCapability::ManageMedia).await?;
        let retained:Option<Source>=db::query!(tx,"SELECT media_id::text AS media_id,id::text AS source_id,parent_revision::text AS parent_revision,filename,format,byte_count,digest,actor_key FROM media_sources WHERE id={revision}::uuid").select_one_as().await?;
        if let Some(existing)=retained{
            if existing.media_id!=proposed.media_id||existing.parent_revision!=proposed.parent_revision||existing.filename!=proposed.filename||existing.format!=proposed.format||existing.byte_count!=proposed.byte_count||existing.digest!=proposed.digest||existing.actor_key!=proposed.actor_key{
                return Err(laravel::abort_with(409,"media_operation_conflict"));
            }
            // Exact retry can reconcile a previously committed original.
            admit(domain,&root,&staged,&original_key(&existing)?,&existing.digest,existing.byte_count)?;
            return Ok(());
        }
        let current:Option<String>=db::query!(tx,"SELECT head_revision::text FROM media_assets WHERE id={media}::uuid").scalar().await?;
        if current!=proposed.parent_revision {
            return Err(laravel::abort_with(409,"media_head_conflict"));
        }
        let format=&proposed.format;let digest=&proposed.digest;let bytes=proposed.byte_count;
        let duplicate:Option<Source>=db::query!(tx,"SELECT media_id::text AS media_id,id::text AS source_id,parent_revision::text AS parent_revision,filename,format,byte_count,digest,actor_key FROM media_sources WHERE format={format} AND digest={digest} AND byte_count={bytes} LIMIT 1").select_one_as().await?;
        reuse_bytes(domain,&root,duplicate.as_ref().map(original_key).transpose()?,&staged,&original_key(&proposed)?,digest,bytes)?;
        let filename=&proposed.filename;let format=&proposed.format;let digest=&proposed.digest;let bytes=proposed.byte_count;let key=&proposed.actor_key;
        let parent=&proposed.parent_revision;
        if current.is_none(){
            db::query!(tx,"INSERT INTO media_assets(id,head_revision) VALUES({media}::uuid,{revision}::uuid)").statement().await?;
        }
        db::query!(tx,"INSERT INTO media_sources(id,media_id,parent_revision,filename,format,byte_count,digest,actor_key) VALUES({revision}::uuid,{media}::uuid,{parent}::uuid,{filename},{format},{bytes},{digest},{key})").statement().await?;
        if current.is_some(){
            db::query!(tx,"UPDATE media_assets SET head_revision={revision}::uuid WHERE id={media}::uuid").statement().await?;
        }
        Ok(())
    }).await?;
    drop(incoming);
    // The original transaction is committed. No later preparation/readback
    // error (including revoked authority) may look like initial rejection.
    // Do not expose source metadata if current access has been lost.
    match prepare(actor, site, &media, &revision).await {
        Ok(value) => Ok(value),
        Err(error) => {
            eprintln!(
                "Media upload preparation unconfirmed: site={site} source={revision} error={error}"
            );
            Err(laravel::abort_with(503, "media_preparation_unconfirmed"))
        }
    }
}

async fn authorize_preparation(actor: &Principal, site: Uuid) -> Result<()> {
    accounts::authorize_site(actor, site, SiteCapability::ManageMedia).await?;
    if !catalog::find(&site.to_string())
        .await?
        .is_some_and(|s| s.enabled)
    {
        return Err(laravel::abort(404));
    }
    Ok(())
}

/// Generate a clean representation only from the retained exact source.
/// A repeat can reuse existing ready bytes; a failed codec remains recoverable
/// without losing the original. No file size or pixel-count policy is added.
pub async fn prepare(
    actor: &Principal,
    site: Uuid,
    media: &str,
    revision: &str,
) -> Result<MediaItem> {
    authorize_preparation(actor, site).await?;
    let site_lease = crate::lifecycle::site_operation_lease(site).await?;
    let conn = accounts::site_connection(site).await?;
    let (original, existing) = conn
        .read(async |conn| {
            let original = source(conn, media, revision).await?;
            let existing = prepared(conn, &original.source_id).await?;
            Ok((original, existing))
        })
        .await?;
    let media = original.media_id.clone();
    let revision = original.source_id.clone();
    let location = super::placement::location(site).await?;
    let root = location.root;
    let domain = location.reuse.as_ref();
    let source_path = verified_file(&root, &original_key(&original)?)?;
    if let Some(existing) = existing {
        verified_file(
            &root,
            &representation_key(
                &original.source_id,
                format(&original.format)?.fallback().name(),
                &existing.digest,
            )?,
        )?;
        authorize_preparation(actor, site).await?;
        return conn
            .read(async |conn| item(conn, &media, &revision).await)
            .await;
    }
    let stage = stage_dir(site_lease, &root).await?;
    let work = crate::execution::acquire(site, "media").await;
    // A ready representation of exactly the same original bytes in this
    // site and profile is already qualified. Reuse it without re-decoding.
    // Concurrent first preparations may both compute; the owning admission
    // below still reconciles exact output and shares verified inodes.
    #[derive(db::FromRow)]
    struct Reusable {
        source_id: String,
        digest: String,
        byte_count: i64,
        width: i32,
        height: i32,
    }
    let source_digest = &original.digest;
    let source_bytes = original.byte_count;
    let source_format = &original.format;
    let reusable:Option<Reusable>=conn.read(async |conn| { db::query!(conn,"SELECT r.source_id::text AS source_id,r.digest,r.byte_count,r.width,r.height FROM media_sources s JOIN media_representations r ON r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE} WHERE s.format={source_format} AND s.digest={source_digest} AND s.byte_count={source_bytes} ORDER BY s.created_at,s.id LIMIT 1").select_one_as().await }).await?;
    let output = stage.path().join("clean");
    let destination = output.clone();
    let format = format(&original.format)?;
    let expected = original.digest.clone();
    let bytes = original.byte_count;
    let (_stage, result) = work
        .run(move || {
            let result = (|| -> Result<(Prepared, Option<PathBuf>)> {
                if digest_file(&source_path)? != (expected, bytes) {
                    return Err(Error::msg("Retained original digest mismatch"));
                }
                if let Some(reusable) = reusable {
                    let key = representation_key(
                        &reusable.source_id,
                        format.fallback().name(),
                        &reusable.digest,
                    )?;
                    let ready = Prepared {
                        digest: reusable.digest,
                        byte_count: reusable.byte_count,
                        width: reusable.width,
                        height: reusable.height,
                    };
                    return Ok((ready, Some(key)));
                }
                let info = codec::clean(&source_path, &destination, format)
                    .map_err(|e| Error::msg(format!("Image representation preparation: {e}")))?;
                let (digest, byte_count) = digest_file(&destination)?;
                let width = i32::try_from(info.width)
                    .map_err(|_| Error::msg("Image width cannot be stored"))?;
                let height = i32::try_from(info.height)
                    .map_err(|_| Error::msg("Image height cannot be stored"))?;
                Ok((
                    Prepared {
                        digest,
                        byte_count,
                        width,
                        height,
                    },
                    None,
                ))
            })();
            (stage, result)
        })
        .await?;
    conn.transaction(async |conn, tx|{
        accounts::admit_site_mutation(actor,site,SiteCapability::ManageMedia).await?;
        // Another admitted request may have prepared the same profile.
        if prepared(conn,&revision).await?.is_some(){return Ok(());}
        match result{
            Ok((ref ready,ref reusable))=>{
                let digest=&ready.digest;let count=ready.byte_count;let format=format.fallback().name();
                let key=representation_key(&original.source_id,format,digest)?;
                if let Some(candidate)=reusable {
                    reuse_existing(domain,&root,candidate,&key,digest,count)?;
                } else {
                    let duplicate:Option<String>=db::query!(tx,"SELECT r.source_id::text FROM media_representations r WHERE r.profile={REPRESENTATION_PROFILE} AND r.digest={digest} AND r.byte_count={count} AND r.format={format} LIMIT 1").scalar().await?;
                    let candidate=duplicate.as_deref().map(|id| representation_key(id,format,digest)).transpose()?;
                    reuse_bytes(domain,&root,candidate,&output,&key,digest,count)?;
                }
                let digest=&ready.digest;let count=ready.byte_count;let width=ready.width;let height=ready.height;
                db::query!(tx,"INSERT INTO media_representations(source_id,profile,format,digest,byte_count,width,height) VALUES({revision}::uuid,{REPRESENTATION_PROFILE},{format},{digest},{count},{width},{height})").statement().await?;
                if format!="svg" {optimize::mark(&root)?;}
                db::query!(tx,"UPDATE media_sources SET processing_error=NULL,optimization_request=CASE WHEN format='svg' THEN NULL ELSE gen_random_uuid() END WHERE id={revision}::uuid").statement().await?;
            }
            Err(ref e)=>{
                // The source remains available for inspection/retry. Keep a
                // useful protected diagnostic, never expose raw image metadata.
                let code=if format==Format::Svg {"media_svg_unavailable"} else if e.to_string().to_ascii_lowercase().contains("animated") {"media_animation_unavailable"} else {"media_processing_failed"};
                eprintln!("Media representation preparation failed: site={site} source={revision} code={code}");
                db::query!(tx,"UPDATE media_sources SET processing_error={code} WHERE id={revision}::uuid").statement().await?;
            }
        }
        Ok(())
    }).await?;
    optimize::wake(site);
    authorize_preparation(actor, site).await?;
    conn.read(async |conn| item(conn, &media, &revision).await)
        .await
}

pub(crate) async fn status(
    actor: &Principal,
    site: Uuid,
    media: &str,
    source: &str,
) -> Result<MediaItem> {
    let media = id(media)?;
    let source = id(source)?;
    accounts::read_site(actor, site, SiteCapability::ManageMedia, async |conn| {
        item(conn, &media, &source).await
    })
    .await
}

pub async fn list(
    actor: &Principal,
    site: Uuid,
    after: Option<&str>,
    size: i64,
) -> Result<Page<MediaItem>> {
    accounts::read_site(actor, site, SiteCapability::ManageMedia, async |conn| {
    let fetch = editorial::page_fetch(size)?;
    let rows: Vec<MediaItem> = if let Some(after) = after {
        let cursor = id(after)?;
        if !db::query!(
            conn,
            "SELECT EXISTS(SELECT 1 FROM media_assets WHERE id={cursor}::uuid)"
        )
        .scalar::<bool>()
        .await?
        .unwrap_or(false)
        {
            return Err(editorial::invalid("invalid_media_cursor"));
        }
        db::query!(conn,"SELECT a.id::text AS media_id,s.id::text AS source_id,s.filename,s.format,s.byte_count,s.created_at::text AS created_at,s.processing_error,s.optimization_request IS NOT NULL AS optimizing,s.optimization_failed,
        (SELECT COALESCE(jsonb_agg(jsonb_build_object('format',v.format,'width',v.width,'height',v.height,'byte_count',v.byte_count) ORDER BY v.width,v.format),'[]'::jsonb) FROM media_representations v WHERE v.source_id=s.id) AS outputs,r.width,r.height FROM media_assets a JOIN media_sources s ON s.id=a.head_revision LEFT JOIN media_representations r ON r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE} WHERE (a.created_at,a.id)<(SELECT created_at,id FROM media_assets WHERE id={cursor}::uuid) ORDER BY a.created_at DESC,a.id DESC LIMIT {fetch}").select_as().await?
    } else {
        db::query!(conn,"SELECT a.id::text AS media_id,s.id::text AS source_id,s.filename,s.format,s.byte_count,s.created_at::text AS created_at,s.processing_error,s.optimization_request IS NOT NULL AS optimizing,s.optimization_failed,
        (SELECT COALESCE(jsonb_agg(jsonb_build_object('format',v.format,'width',v.width,'height',v.height,'byte_count',v.byte_count) ORDER BY v.width,v.format),'[]'::jsonb) FROM media_representations v WHERE v.source_id=s.id) AS outputs,r.width,r.height FROM media_assets a JOIN media_sources s ON s.id=a.head_revision LEFT JOIN media_representations r ON r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE} ORDER BY a.created_at DESC,a.id DESC LIMIT {fetch}").select_as().await?
    };
    Ok(editorial::page(rows, size, |r| &r.media_id))
    }).await
}

#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct MediaHistory {
    pub head_revision: String,
    pub versions: Page<MediaItem>,
}

pub async fn history(
    actor: &Principal,
    site: Uuid,
    media: &str,
    after: Option<&str>,
    size: i64,
) -> Result<MediaHistory> {
    accounts::read_site(actor, site, SiteCapability::ManageMedia, async |conn| {
    let media = id(media)?;
    let after = after.map(id).transpose()?;
    let head_revision = db::query!(
        conn,
        "SELECT head_revision::text FROM media_assets WHERE id={media}::uuid"
    )
    .scalar::<String>()
    .await?
    .ok_or_else(|| laravel::abort(404))?;
    if let Some(after) = &after {
        source(conn, &media, after).await?;
    }
    let fetch = editorial::page_fetch(size)?;
    let rows:Vec<MediaItem>=db::query!(conn,"SELECT s.media_id::text AS media_id,s.id::text AS source_id,s.filename,s.format,s.byte_count,s.created_at::text AS created_at,s.processing_error,s.optimization_request IS NOT NULL AS optimizing,s.optimization_failed,
        (SELECT COALESCE(jsonb_agg(jsonb_build_object('format',v.format,'width',v.width,'height',v.height,'byte_count',v.byte_count) ORDER BY v.width,v.format),'[]'::jsonb) FROM media_representations v WHERE v.source_id=s.id) AS outputs,r.width,r.height FROM media_sources s LEFT JOIN media_representations r ON r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE} WHERE s.media_id={media}::uuid AND ({after}::uuid IS NULL OR (s.created_at,s.id)<(SELECT created_at,id FROM media_sources WHERE id={after}::uuid)) ORDER BY s.created_at DESC,s.id DESC LIMIT {fetch}").select_as().await?;
    Ok(MediaHistory {
        head_revision,
        versions: editorial::page(rows, size, |r| &r.source_id),
    })
    }).await
}

pub async fn ready_list(
    actor: &Principal,
    site: Uuid,
    after: Option<&str>,
    size: i64,
) -> Result<Page<MediaItem>> {
    accounts::read_site(actor, site, SiteCapability::SelectMedia, async |conn| {
    let after = after.map(id).transpose()?;
    let fetch = editorial::page_fetch(size)?;
    let rows:Vec<MediaItem>=db::query!(conn,"SELECT s.media_id::text AS media_id,s.id::text AS source_id,s.filename,s.format,s.byte_count,s.created_at::text AS created_at,s.processing_error,s.optimization_request IS NOT NULL AS optimizing,s.optimization_failed,
        (SELECT COALESCE(jsonb_agg(jsonb_build_object('format',v.format,'width',v.width,'height',v.height,'byte_count',v.byte_count) ORDER BY v.width,v.format),'[]'::jsonb) FROM media_representations v WHERE v.source_id=s.id) AS outputs,s.width,s.height FROM media_assets a JOIN LATERAL (SELECT s.*,r.width,r.height FROM media_sources s JOIN media_representations r ON r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE} WHERE s.media_id=a.id ORDER BY s.created_at DESC,s.id DESC LIMIT 1) s ON true WHERE ({after}::uuid IS NULL OR (a.created_at,a.id)<(SELECT created_at,id FROM media_assets WHERE id={after}::uuid)) ORDER BY a.created_at DESC,a.id DESC LIMIT {fetch}").select_as().await?;
    Ok(editorial::page(rows, size, |r| &r.media_id))
    }).await
}

#[derive(schemars::JsonSchema, Debug, Serialize, db::FromRow)]
pub struct Usage {
    pub content_id: String,
    pub expected_head: String,
    pub title: String,
    pub kind: String,
    pub route: String,
    pub active_revision: Option<String>,
    pub lock_owner: Option<String>,
}
pub async fn usages(
    actor: &Principal,
    site: Uuid,
    media: &str,
    source_id: &str,
    after: Option<&str>,
    size: i64,
) -> Result<Page<Usage>> {
    // A Media grant alone never delegates access to draft content.
    accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
    accounts::read_site(actor, site, SiteCapability::ManageMedia, async |conn| {
    let original = source(conn, media, source_id).await?;
    let media = &original.media_id;
    let source = &original.source_id;
    let after = after.map(id).transpose()?;
    let fetch = editorial::page_fetch(size)?;
    let rows:Vec<Usage>=db::query!(conn,"SELECT c.id::text AS content_id,c.head_revision::text AS expected_head,r.title,c.kind,r.route,p.active_revision::text AS active_revision,l.actor_key AS lock_owner FROM editorial_revision_media m JOIN editorial_revisions r ON r.id=m.revision_id JOIN editorial_content c ON c.id=r.content_id AND c.head_revision=r.id AND NOT c.trashed LEFT JOIN publication_content p ON p.content_id=c.id LEFT JOIN editorial_edit_locks l ON l.content_id=c.id AND l.released_at IS NULL WHERE m.media_id={media}::uuid AND m.source_id={source}::uuid AND ({after}::uuid IS NULL OR c.id>{after}::uuid) ORDER BY c.id LIMIT {fetch}").select_as().await?;
    Ok(editorial::page(rows, size, |r| &r.content_id))
    }).await
}

#[derive(schemars::JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateUsages {
    /// Media item UUID shared by both versions.
    pub media_id: String,
    /// Source UUID whose draft references were listed with media_usages.
    pub from_source: String,
    /// Different, prepared source UUID of the same item.
    pub to_source: String,
    /// Draft heads chosen from media_usages. Each update commits independently. Check every result.
    pub selections: Vec<editorial::UsageSelection>,
}

#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct UsageResult {
    pub content_id: String,
    pub outcome: Option<editorial::SaveOutcome>,
    pub status: &'static str,
}
pub async fn update_usages(
    actor: &Principal,
    site: Uuid,
    request: UpdateUsages,
) -> Result<Vec<UsageResult>> {
    accounts::authorize_site(actor, site, SiteCapability::ManageMedia).await?;
    accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
    accounts::authorize_site(actor, site, SiteCapability::EditDraft).await?;
    let conn = accounts::site_connection(site).await?;
    let (from, to) = conn
        .read(async |conn| {
            let from = source(conn, &request.media_id, &request.from_source).await?;
            let to = source(conn, &request.media_id, &request.to_source).await?;
            if from.source_id == to.source_id {
                return Err(editorial::invalid("same_media_version"));
            }
            let from = MediaRef {
                media_id: from.media_id,
                source_revision: from.source_id,
            };
            let to = MediaRef {
                media_id: to.media_id,
                source_revision: to.source_id,
            };
            representation(conn, site, &to).await?;
            Ok((from, to))
        })
        .await?;
    let mut results = Vec::with_capacity(request.selections.len());
    for selection in request.selections {
        let content_id = selection.content_id.clone();
        let (outcome, status) =
            match editorial::replace_media_usage(actor, site, selection, &from, &to).await {
                Ok(Some(outcome)) => (Some(outcome), "completed"),
                Ok(None) => (None, "skipped"),
                Err(error) => {
                    eprintln!(
                        "Media usage update failed: site={site} content={content_id} error={error}"
                    );
                    // The known domain rejections happen before the owning
                    // mutation. Transport/database failures remain uncertain
                    // and may require the exact receipt retry.
                    let status = match error.status().as_u16() {
                        400 | 401 | 403 | 404 | 409 | 422 => "failed",
                        _ => "unconfirmed",
                    };
                    (None, status)
                }
            };
        results.push(UsageResult {
            content_id,
            outcome,
            status,
        });
    }
    Ok(results)
}

/// Resolve a set of exact, already-authorized source identities in one
/// owning metadata read. Missing/unfinished sources are not substituted
/// with a later Media head. Only paths and metadata, never image bytes,
/// are retained by this projection.
pub(crate) async fn representations(
    conn: &db::Connection,
    site: Uuid,
    references: &BTreeSet<MediaRef>,
) -> Result<BTreeMap<MediaRef, Representation>> {
    if references.is_empty() {
        return Ok(BTreeMap::new());
    }
    #[derive(db::FromRow)]
    struct Row {
        media_id: String,
        source_revision: String,
        format: String,
        digest: Option<String>,
        byte_count: Option<i64>,
        width: Option<i32>,
        height: Option<i32>,
    }
    let wanted = serde_json::to_value(references)?;
    let rows:Vec<Row>=db::query!(conn,r#"SELECT s.media_id::text AS media_id,s.id::text AS source_revision,COALESCE(r.format,s.format) AS format,r.digest,r.byte_count,r.width,r.height
        FROM jsonb_to_recordset({wanted}::jsonb) AS wanted("mediaId" uuid,"sourceRevision" uuid)
        CROSS JOIN LATERAL (SELECT s.media_id,s.id,s.format FROM media_sources s WHERE s.media_id=wanted."mediaId" AND s.id=wanted."sourceRevision" OFFSET 0) s
        LEFT JOIN LATERAL (SELECT r.format,r.digest,r.byte_count,r.width,r.height FROM media_representations r WHERE r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE} OFFSET 0) r ON true"#).select_as().await?;
    if rows.len() != references.len() {
        return Err(laravel::abort(404));
    }
    let root = root(site).await?;
    let mut result = BTreeMap::new();
    for row in rows {
        let (Some(digest), Some(byte_count), Some(width), Some(height)) =
            (row.digest, row.byte_count, row.width, row.height)
        else {
            return Err(editorial::invalid("media_representation_unavailable"));
        };
        let reference = MediaRef {
            media_id: row.media_id,
            source_revision: row.source_revision,
        };
        let path = verified_file(
            &root,
            &representation_key(&reference.source_revision, &row.format, &digest)?,
        )?;
        let format = format(&row.format)?;
        let representation = Representation {
            path,
            mime: format.mime(),
            format: format.name(),
            digest,
            byte_count,
            width,
            height,
        };
        if !references.contains(&reference) || result.insert(reference, representation).is_some() {
            return Err(Error::msg("Inconsistent exact Media representation set"));
        }
    }
    Ok(result)
}

pub(crate) async fn representation(
    conn: &db::Connection,
    site: Uuid,
    reference: &MediaRef,
) -> Result<Representation> {
    let reference = MediaRef {
        media_id: id(&reference.media_id)?,
        source_revision: id(&reference.source_revision)?,
    };
    representations(conn, site, &BTreeSet::from([reference.clone()]))
        .await?
        .remove(&reference)
        .ok_or_else(|| laravel::abort(404))
}

pub(crate) async fn library_image(
    actor: &Principal,
    site: Uuid,
    reference: &MediaRef,
) -> Result<Representation> {
    accounts::read_site(actor, site, SiteCapability::SelectMedia, async |conn| {
        representation(conn, site, reference).await
    })
    .await
}

/// Reading content permits the clean representation in that exact saved
/// revision, not browsing the Media library or reading original bytes.
pub(crate) async fn revision_image(
    actor: &Principal,
    site: Uuid,
    content: &str,
    revision: &str,
    reference: &MediaRef,
) -> Result<Representation> {
    accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
        let reference = MediaRef {
            media_id: id(&reference.media_id)?,
            source_revision: id(&reference.source_revision)?,
        };
        let references = BTreeSet::from([reference.clone()]);
        exact_revision_images(conn, site, content, revision, &references)
            .await?
            .remove(&reference)
            .ok_or_else(|| laravel::abort(404))
    })
    .await
}

/// Authorize the exact saved revision and every pair in a single scoped read.
/// URLs never carry this grant. A later image request repeats admission.
pub(crate) async fn revision_images(
    actor: &Principal,
    site: Uuid,
    content: &str,
    revision: &str,
    references: &BTreeSet<MediaRef>,
) -> Result<()> {
    if references.is_empty() {
        return Ok(());
    }
    accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
        exact_revision_images(conn, site, content, revision, references).await?;
        Ok(())
    })
    .await
}
async fn exact_revision_images(
    conn: &db::Connection,
    site: Uuid,
    content: &str,
    revision: &str,
    references: &BTreeSet<MediaRef>,
) -> Result<BTreeMap<MediaRef, Representation>> {
    let content = id(content)?;
    let revision = id(revision)?;
    let wanted = serde_json::to_value(references)?;
    let present=db::query!(conn,r#"SELECT NOT EXISTS (
            SELECT 1 FROM jsonb_to_recordset({wanted}::jsonb) AS wanted("mediaId" uuid, "sourceRevision" uuid)
            WHERE NOT EXISTS (
                SELECT 1 FROM editorial_revision_media m JOIN editorial_revisions r ON r.id=m.revision_id
                WHERE r.content_id={content}::uuid AND m.revision_id={revision}::uuid
                AND m.media_id=wanted."mediaId" AND m.source_id=wanted."sourceRevision"
            )
        )"#).scalar::<bool>().await?.unwrap_or(false);
    if !present {
        return Err(laravel::abort(404));
    }
    representations(conn, site, references).await
}

pub(crate) async fn original_file(
    actor: &Principal,
    site: Uuid,
    reference: &MediaRef,
) -> Result<(PathBuf, String, &'static str)> {
    let file = original_download(actor, site, reference).await?;
    Ok((file.path, file.filename, file.mime))
}

pub(super) struct OriginalDownload {
    pub path: PathBuf,
    pub filename: String,
    pub mime: &'static str,
    pub digest: String,
    pub byte_count: i64,
}

pub(super) async fn original_download(
    actor: &Principal,
    site: Uuid,
    reference: &MediaRef,
) -> Result<OriginalDownload> {
    accounts::read_site(actor, site, SiteCapability::ReadMedia, async |conn| {
        let original = source(conn, &reference.media_id, &reference.source_revision).await?;
        let path = verified_file(&root(site).await?, &original_key(&original)?)?;
        Ok(OriginalDownload {
            path,
            filename: original.filename,
            mime: format(&original.format)?.mime(),
            digest: original.digest,
            byte_count: original.byte_count,
        })
    })
    .await
}

pub(crate) async fn upload_receipt(
    actor: &Principal,
    site: Uuid,
    media: &str,
    revision: &str,
) -> Result<Option<MediaItem>> {
    accounts::read_site(actor,site,SiteCapability::ManageMedia,async |conn|{
        let media=id(media)?;
        let revision=id(revision)?;
        let key=accounts::site_actor_key(actor);
        if db::query!(conn,"SELECT true FROM media_sources WHERE media_id={media}::uuid AND id={revision}::uuid AND actor_key={key}").scalar::<bool>().await?.is_none(){return Ok(None)}
        item(conn,&media,&revision).await.map(Some)
    }).await
}
