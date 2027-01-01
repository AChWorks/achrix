// SPDX-License-Identifier: MPL-2.0
//! Theme revisions and typed asset admission are owned by the selected
//! site's database and private root. An author never acquires Media or
//! Publish authority merely by saving an executable Theme.
use super::{
    bundle,
    model::{self, AssetKind, AssetRef, Theme},
};
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::{Topology, parse_id},
    editorial::store::{self as editorial, Page},
    sites::private_root,
};
use laravel::{
    Error, Result,
    db::{self, FromRow},
    http::UploadedFile,
    task,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) fn id(value: &str) -> Result<String> {
    Ok(parse_id(value)
        .map_err(|_| editorial::invalid("invalid_theme_identity"))?
        .to_string())
}
fn root(site: Uuid, create: bool) -> Result<PathBuf> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    private_root::verify(topology, site)?;
    let root = topology.private_root(site, &config.app.public_path(""))?;
    let base = root.join("themes");
    let assets = base.join("assets");
    for path in [&base, &assets] {
        if create {
            match fs::create_dir(path) {
                Ok(()) => {
                    File::open(path.parent().expect("owned directory"))?.sync_all()?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        if path.canonicalize()? != *path || !fs::symlink_metadata(path)?.file_type().is_dir() {
            return Err(Error::msg("Invalid Theme private storage identity"));
        }
    }
    Ok(assets)
}
fn retained_file(root: &Path, reference: &AssetRef) -> Result<PathBuf> {
    if !model::valid_digest(&reference.digest) || reference.byte_count < 0 {
        return Err(editorial::invalid("invalid_theme_asset_identity"));
    }
    let file = root.join(&reference.digest);
    let meta = fs::symlink_metadata(&file)
        .map_err(|e| Error::msg(format!("Retained Theme asset unavailable: {e}")))?;
    if !meta.file_type().is_file()
        || file.canonicalize()? != file
        || meta.len() != reference.byte_count as u64
    {
        return Err(Error::msg("Retained Theme asset identity differs"));
    }
    Ok(file)
}
pub(crate) fn asset_file(site: Uuid, reference: &AssetRef) -> Result<PathBuf> {
    retained_file(&root(site, false)?, reference)
}
/// At the quiesced capture point, verify each retained Theme asset's
/// actual bytes through the existing private-storage identity contract.
pub(crate) async fn verify_capture(site: Uuid) -> Result<()> {
    #[derive(db::FromRow)]
    struct Retained {
        digest: String,
        kind: String,
        byte_count: i64,
    }
    let rows: Vec<Retained> = crate::sites::data::Data::lifecycle(site)?
        .read(async |conn| {
            conn.query("SELECT digest,kind,byte_count FROM theme_assets")
                .select()
                .await?
                .into_iter()
                .map(|row| Retained::from_row(&row))
                .collect()
        })
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let root = root(site, false)?;
    task::spawn_blocking(move || {
        for row in rows {
            let kind = AssetKind::from_path(&format!("asset.{}", row.kind))
                .filter(|kind| kind.suffix() == row.kind)
                .ok_or_else(|| {
                    Error::msg("Unknown retained Theme asset kind; use a compatible build")
                })?;
            let reference = AssetRef {
                digest: row.digest,
                kind,
                byte_count: row.byte_count,
            };
            let path = retained_file(&root, &reference)?;
            let (digest, bytes) = crate::digest::file(&path)?;
            if digest != reference.digest || bytes != reference.byte_count {
                return Err(Error::msg("Retained Theme asset digest differs"));
            }
        }
        Ok(())
    })
    .await?
}

fn persist(root: &Path, asset: bundle::StagedAsset) -> Result<AssetRef> {
    let reference = asset.reference;
    let path = root.join(&reference.digest);
    match asset.file.persist_noclobber(&path) {
        Ok(file) => file.sync_all()?,
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let path = retained_file(root, &reference)?;
            let (digest, size) = crate::digest::file(&path)?;
            if digest != reference.digest || size != reference.byte_count {
                return Err(Error::msg("Retained Theme asset digest mismatch"));
            }
        }
        Err(error) => return Err(error.error.into()),
    }
    Ok(reference)
}
// Only verified, persisted uploads may add identities. A normal Theme
// save may reference admitted assets but cannot register arbitrary bytes.
async fn assets<'a>(
    tx: &mut db::Transaction<'_>,
    root: &Path,
    references: impl Iterator<Item = &'a AssetRef>,
    register: bool,
) -> Result<()> {
    let mut unique = BTreeMap::new();
    for asset in references {
        let key = (asset.digest.as_str(), asset.kind.suffix());
        if unique
            .insert(key, asset)
            .is_some_and(|old| old.byte_count != asset.byte_count)
        {
            return Err(editorial::invalid("theme_asset_not_admitted"));
        }
    }
    if unique.is_empty() {
        return Ok(());
    }
    let selected = serde_json::Value::Array(
        unique.iter().map(|((digest,kind),asset)| {
            serde_json::json!({"digest":digest,"kind":kind,"byte_count":asset.byte_count})
        }).collect(),
    );
    if register {
        db::query!(tx,"INSERT INTO theme_assets(digest,kind,byte_count) SELECT digest,kind,byte_count FROM jsonb_to_recordset({selected}::jsonb) AS wanted(digest text,kind text,byte_count bigint) ON CONFLICT DO NOTHING").statement().await?;
    }
    // A separate statement observes concurrently committed conflicts too.
    let count=db::query!(tx,"SELECT count(*) FROM jsonb_to_recordset({selected}::jsonb) AS wanted(digest text,kind text,byte_count bigint) JOIN theme_assets a USING(digest,kind,byte_count)").scalar::<i64>().await?;
    if count != Some(unique.len() as i64) {
        return Err(editorial::invalid("theme_asset_not_admitted"));
    }
    for asset in unique.values() {
        retained_file(root, asset)?;
    }
    Ok(())
}

#[derive(Debug, db::FromRow)]
struct Row {
    id: String,
    theme_id: String,
    parent_revision: Option<String>,
    actor_key: String,
    source: String,
    digest: String,
    created_at: String,
}
#[derive(schemars::JsonSchema, Clone, Debug, Serialize)]
pub struct Revision {
    pub id: String,
    pub theme_id: String,
    pub parent_revision: Option<String>,
    pub actor_key: String,
    pub source: Theme,
    pub digest: String,
    pub created_at: String,
}
impl Row {
    fn verified(self) -> Result<Revision> {
        if crate::digest::bytes(self.source.as_bytes()) != self.digest {
            return Err(Error::msg("Retained Theme revision digest mismatch"));
        }
        let source: Theme = serde_json::from_str(&self.source)?;
        source.validate()?;
        Ok(Revision {
            id: self.id,
            theme_id: self.theme_id,
            parent_revision: self.parent_revision,
            actor_key: self.actor_key,
            source,
            digest: self.digest,
            created_at: self.created_at,
        })
    }
}
async fn row(conn: &db::Connection, revision: &str) -> Result<Option<Row>> {
    db::query!(conn,"SELECT id::text AS id,theme_id::text AS theme_id,parent_revision::text AS parent_revision,actor_key,source,digest,created_at::text AS created_at FROM theme_revisions WHERE id={revision}::uuid").select_one_as().await
}
pub(crate) async fn value_with_identity(
    conn: &db::Connection,
    revision: Option<&str>,
) -> Result<(Option<String>, Theme)> {
    match revision {
        Some(value) => {
            let saved = row(conn, &id(value)?)
                .await?
                .ok_or_else(|| laravel::abort(404))?
                .verified()?;
            Ok((Some(saved.theme_id), saved.source))
        }
        None => Ok((None, Theme::builtin())),
    }
}
pub(crate) async fn value(conn: &db::Connection, revision: Option<&str>) -> Result<Theme> {
    Ok(value_with_identity(conn, revision).await?.1)
}
pub(crate) async fn intended(conn: &db::Connection) -> Result<Option<String>> {
    conn.query("SELECT intended_revision::text FROM theme_state")
        .scalar::<Option<String>>()
        .await
        .map(Option::flatten)
}
async fn head(conn: &db::Connection, theme: &str) -> Result<Option<String>> {
    db::query!(
        conn,
        "SELECT head_revision::text FROM themes WHERE id={theme}::uuid"
    )
    .scalar::<Option<String>>()
    .await
    .map(Option::flatten)
}
#[derive(schemars::JsonSchema, Debug, Serialize, db::FromRow)]
pub struct Summary {
    pub theme_id: String,
    pub head_revision: String,
    pub name: String,
    pub created_at: String,
}
#[derive(schemars::JsonSchema, Debug, Serialize, db::FromRow)]
pub struct History {
    pub id: String,
    pub parent_revision: Option<String>,
    pub name: String,
    pub actor_key: String,
    pub created_at: String,
}
/// A lightweight selected-site appearance observation for Theme authors.
/// These are recorded identities, not a public serving-health assertion.
#[derive(schemars::JsonSchema, Debug, Serialize, db::FromRow)]
pub struct Appearance {
    pub active_generation: Option<String>,
    pub active_revision: Option<String>,
    pub active_theme_id: Option<String>,
    pub active_theme_name: Option<String>,
    pub intended_revision: Option<String>,
    pub intended_theme_id: Option<String>,
    pub intended_theme_name: String,
}
#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct View {
    /// Lossless editor input across Inertia and browser history.
    pub settings_json: String,
    pub themes: Page<Summary>,
    pub head_revision: Option<String>,
    pub revision: Option<Revision>,
    pub builtin: Option<Theme>,
    #[serde(flatten)]
    pub appearance: Appearance,
    pub preview_address: Option<String>,
    pub history: Page<History>,
}
pub async fn view(
    actor: &Principal,
    site: Uuid,
    theme: Option<&str>,
    revision: Option<&str>,
    after: Option<&str>,
    history_after: Option<&str>,
    size: i64,
) -> Result<View> {
    accounts::read_site(actor, site, SiteCapability::AuthorTheme, async |conn| {
    let after = after.map(id).transpose()?;
    let fetch = editorial::page_fetch(size)?;
    let themes:Vec<Summary>=db::query!(conn,"SELECT t.id::text AS theme_id,t.head_revision::text AS head_revision,r.name,t.created_at::text AS created_at FROM themes t JOIN theme_revisions r ON r.id=t.head_revision WHERE ({after}::uuid IS NULL OR t.id>{after}::uuid) ORDER BY t.id LIMIT {fetch}").select_as().await?;
    let (head_revision, selected, history) = if let Some(theme) = theme {
        let theme = id(theme)?;
        let head = head(conn, &theme)
            .await?
            .ok_or_else(|| laravel::abort(404))?;
        let selected = revision
            .map(id)
            .transpose()?
            .unwrap_or_else(|| head.clone());
        let selected = row(conn, &selected)
            .await?
            .filter(|r| r.theme_id == theme)
            .ok_or_else(|| laravel::abort(404))?
            .verified()?;
        let cursor = history_after.map(id).transpose()?;
        if let Some(cursor) = &cursor
            && !row(conn, cursor)
                .await?
                .is_some_and(|r| r.theme_id == theme)
        {
            return Err(laravel::abort(404));
        }
        let history:Vec<History>=db::query!(conn,"SELECT id::text AS id,parent_revision::text AS parent_revision,name,actor_key,created_at::text AS created_at FROM theme_revisions WHERE theme_id={theme}::uuid AND ({cursor}::uuid IS NULL OR (created_at,id)<(SELECT created_at,id FROM theme_revisions WHERE id={cursor}::uuid)) ORDER BY created_at DESC,id DESC LIMIT {fetch}").select_as().await?;
        (
            Some(head),
            Some(selected),
            editorial::page(history, size, |r| &r.id),
        )
    } else {
        if revision.is_some() {
            return Err(editorial::invalid("theme_identity_required"));
        }
        (
            None,
            None,
            Page {
                items: vec![],
                next: None,
            },
        )
    };
    let builtin = Theme::builtin();
    let name = &builtin.name;
    // Read both exact revision names in one statement, independent of the
    // current page of saved heads. A null active revision is built-in only
    // when an actual generation has been recorded.
    let appearance:Appearance=db::query!(conn,"SELECT p.active_generation::text AS active_generation,g.theme_revision::text AS active_revision,a.theme_id::text AS active_theme_id,CASE WHEN p.active_generation IS NULL THEN NULL WHEN g.theme_revision IS NULL THEN {name} ELSE a.name END AS active_theme_name,t.intended_revision::text AS intended_revision,i.theme_id::text AS intended_theme_id,CASE WHEN t.intended_revision IS NULL THEN {name} ELSE i.name END AS intended_theme_name FROM publication_state p JOIN theme_state t ON t.site_id=p.site_id LEFT JOIN publication_generations g ON g.site_id=p.site_id AND g.id=p.active_generation LEFT JOIN theme_revisions a ON a.site_id=p.site_id AND a.id=g.theme_revision LEFT JOIN theme_revisions i ON i.site_id=p.site_id AND i.id=t.intended_revision").select_one_as().await?.ok_or_else(||Error::msg("Missing Theme appearance state"))?;
    Ok(View {
        settings_json: serde_json::to_string_pretty(&selected.as_ref().map_or(&builtin, |r| &r.source).settings)?,
        themes: editorial::page(themes, size, |r| &r.theme_id),
        head_revision,
        builtin: selected.is_none().then_some(builtin),
        revision: selected,
        appearance,
        preview_address: crate::sites::catalog::find(&site.to_string())
            .await?
            .map(|s| s.preview_binding())
            .transpose()?
            .flatten()
            .map(|b| b.address()),
        history,
    })
    }).await
}
#[derive(schemars::JsonSchema, Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    /// New Theme UUID or the existing Theme UUID from theme_view.
    pub theme_id: String,
    /// Fresh revision UUID. Reuse it with identical input on retry.
    pub revision_id: String,
    /// Copy head_revision from theme_view for edits. Omit for a new Theme.
    pub expected_head: Option<String>,
    /// Complete Theme definition. Start from builtin or revision.source in theme_view.
    pub source: Theme,
}
#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct Saved {
    pub status: &'static str,
    pub theme_id: String,
    pub revision_id: String,
}
async fn save_inner(
    actor: &Principal,
    site: Uuid,
    request: Save,
    lease: std::sync::Arc<File>,
    staged: Vec<bundle::StagedAsset>,
    capability: SiteCapability,
    source_site: Option<Uuid>,
) -> Result<Saved> {
    let theme = id(&request.theme_id)?;
    let revision = id(&request.revision_id)?;
    let parent = request.expected_head.as_deref().map(id).transpose()?;
    request.source.validate()?;
    let source = serde_json::to_string(&request.source)?;
    let digest = crate::digest::bytes(source.as_bytes());
    let root_lease = lease.clone();
    let root = task::spawn_blocking(move || {
        let _lease = root_lease;
        root(site, true)
    })
    .await??;
    let key = accounts::site_actor_key(actor);
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |conn, tx|{
        if let Some(source) = source_site {
            accounts::admit_site_mutation(actor,source,capability).await?;
        }
        accounts::admit_site_mutation(actor,site,capability).await?;
        let outcome=|status|Saved{status,theme_id:theme.clone(),revision_id:revision.clone()};
        if let Some(existing)=row(conn,&revision).await?{
            return Ok(outcome(if existing.theme_id==theme&&existing.parent_revision==parent&&
                existing.actor_key==key&&existing.digest==digest&&existing.source==source{"replayed"}else{"operation_conflict"}));
        }
        let actual=head(conn,&theme).await?;
        if actual!=parent{return Ok(outcome("head_conflict"));}
        if staged.is_empty() {
            assets(tx,&root,request.source.assets.values(),false).await?;
        } else {
            // The bundle reader creates one staged file per declared path
            // in BTreeMap order. Never promote a descriptor-only reference.
            if !staged.iter().map(|a|&a.reference).eq(request.source.assets.values()) {
                return Err(editorial::invalid("theme_asset_not_admitted"));
            }
            let staging_lease=lease.clone();
            let root=task::spawn_blocking(move || -> Result<_> {
                let _lease=staging_lease;
                for asset in staged { persist(&root,asset)?; }
                File::open(&root)?.sync_all()?;
                Ok(root)
            }).await??;
            assets(tx,&root,request.source.assets.values(),true).await?;
        }
        db::query!(tx,"INSERT INTO themes(id) VALUES({theme}::uuid) ON CONFLICT DO NOTHING").statement().await?;
        db::query!(tx,"INSERT INTO theme_revisions(id,theme_id,parent_revision,actor_key,source,digest) VALUES({revision}::uuid,{theme}::uuid,{parent}::uuid,{key},{source},{digest})").statement().await?;
        db::query!(tx,"UPDATE themes SET head_revision={revision}::uuid WHERE id={theme}::uuid").statement().await?;
        Ok(outcome("saved"))
    }).await
}
pub async fn save(actor: &Principal, site: Uuid, request: Save) -> Result<Saved> {
    accounts::authorize_site(actor, site, SiteCapability::AuthorTheme).await?;
    let lease = crate::lifecycle::site_operation_lease(site).await?;
    save_inner(
        actor,
        site,
        request,
        lease,
        vec![],
        SiteCapability::AuthorTheme,
        None,
    )
    .await
}
pub async fn import(
    actor: &Principal,
    site: Uuid,
    theme_id: String,
    revision_id: String,
    expected_head: Option<String>,
    file: UploadedFile,
) -> Result<Saved> {
    import_reader(
        actor,
        site,
        theme_id,
        revision_id,
        expected_head,
        move || Ok(File::open(file.path())?),
    )
    .await
}
pub(crate) async fn import_reader<R: std::io::Read + std::io::Seek>(
    actor: &Principal,
    site: Uuid,
    theme_id: String,
    revision_id: String,
    expected_head: Option<String>,
    open: impl FnOnce() -> Result<R> + Send + 'static,
) -> Result<Saved> {
    import_from(
        actor,
        site,
        theme_id,
        revision_id,
        expected_head,
        None,
        open,
    )
    .await
}

/// Use the same portable archive as a manual transfer. The source lease and
/// worker permit are released before acquiring destination resources.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeCopy {
    /// Source UUID from sites_list. Theme archive access is required on both sites.
    pub source_site_id: String,
    /// Saved Theme revision UUID on the source site.
    pub source_revision_id: String,
    /// Fresh UUID for the independent destination Theme.
    pub theme_id: String,
    /// Fresh destination revision UUID. Keep all four IDs unchanged on retry.
    pub revision_id: String,
}

pub(crate) async fn copy_theme(actor: &Principal, site: Uuid, input: ThemeCopy) -> Result<Saved> {
    accounts::authorize_management(actor, crate::config::topology::Scope::Control).await?;
    let source = parse_id(&input.source_site_id).map_err(|_| laravel::abort(422))?;
    for id in [site, source] {
        accounts::admit_site_mutation(actor, id, SiteCapability::ThemeArchive).await?;
    }
    let archive = export(actor, source, Some(&input.source_revision_id)).await?;
    import_from(
        actor,
        site,
        input.theme_id,
        input.revision_id,
        None,
        Some(source),
        move || Ok(archive.reopen()?),
    )
    .await
}

async fn import_from<R: std::io::Read + std::io::Seek>(
    actor: &Principal,
    site: Uuid,
    theme_id: String,
    revision_id: String,
    expected_head: Option<String>,
    source_site: Option<Uuid>,
    open: impl FnOnce() -> Result<R> + Send + 'static,
) -> Result<Saved> {
    accounts::authorize_site(actor, site, SiteCapability::ThemeArchive).await?;
    let work = crate::execution::acquire(site, "theme_import").await;
    let lease = crate::lifecycle::site_operation_lease(site).await?;
    let staging_lease = lease.clone();
    // The returned staged assets remain paired with a lease until the
    // awaiting owner receives them, including cancellation of that await.
    let (imported, _staging_lease) = work
        .run(move || -> Result<_> {
            let imported = bundle::read(open()?, &root(site, true)?)?;
            Ok((imported, staging_lease))
        })
        .await??;
    save_inner(
        actor,
        site,
        Save {
            theme_id,
            revision_id,
            expected_head,
            source: imported.theme,
        },
        lease,
        imported.staged,
        SiteCapability::ThemeArchive,
        source_site,
    )
    .await
}
pub async fn upload_asset(
    actor: &Principal,
    site: Uuid,
    path: &str,
    file: UploadedFile,
) -> Result<AssetRef> {
    upload_reader(actor, site, path, move || File::open(file.path())).await
}
pub(crate) async fn upload_reader<R: std::io::Read>(
    actor: &Principal,
    site: Uuid,
    path: &str,
    open: impl FnOnce() -> std::io::Result<R> + Send + 'static,
) -> Result<AssetRef> {
    accounts::authorize_site(actor, site, SiteCapability::AuthorTheme).await?;
    model::asset_path(path)?;
    let kind = AssetKind::from_path(path)
        .ok_or_else(|| editorial::invalid("unsupported_theme_asset_type"))?;
    let work = crate::execution::acquire(site, "theme_asset").await;
    let lease = crate::lifecycle::site_operation_lease(site).await?;
    let staging_lease = lease.clone();
    let (root, asset, _staging_lease) = work
        .run(move || -> Result<_> {
            let root = root(site, true)?;
            let asset = bundle::stage(&root, kind, open()?)?;
            Ok((root, asset, staging_lease))
        })
        .await??;
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |_, tx| {
        accounts::admit_site_mutation(actor, site, SiteCapability::AuthorTheme).await?;
        let (root, reference) = task::spawn_blocking(move || -> Result<_> {
            let _lease = lease;
            let reference = persist(&root, asset)?;
            File::open(&root)?.sync_all()?;
            Ok((root, reference))
        })
        .await??;
        assets(tx, &root, std::iter::once(&reference), true).await?;
        Ok(reference)
    })
    .await
}
pub async fn export(
    actor: &Principal,
    site: Uuid,
    revision: Option<&str>,
) -> Result<tempfile::NamedTempFile> {
    accounts::authorize_site(actor, site, SiteCapability::ThemeArchive).await?;
    let work = crate::execution::acquire(site, "theme_export").await;
    accounts::authorize_site(actor, site, SiteCapability::ThemeArchive).await?;
    let lease = crate::lifecycle::site_operation_lease(site).await?;
    let conn = accounts::site_connection(site).await?;
    let theme = conn.read(async |conn| value(conn, revision).await).await?;
    work.run(move || {
        let _lease = lease;
        let root = root(site, true)?;
        // The protected download is not part of the site's durable tree.
        // Streaming it must not insert/remove a transient capture entry.
        let mut file = tempfile::NamedTempFile::new()?;
        bundle::write(file.as_file_mut(), &theme, |reference| {
            retained_file(&root, reference)
        })?;
        file.as_file().sync_all()?;
        Ok(file)
    })
    .await?
}

pub(crate) async fn save_receipt(
    actor: &Principal,
    site: Uuid,
    theme: &str,
    revision: &str,
) -> Result<Option<Saved>> {
    accounts::read_site(actor,site,SiteCapability::AuthorTheme,async |conn|{
        let theme_id=id(theme)?;
        let revision_id=id(revision)?;
        let key=accounts::site_actor_key(actor);
        Ok(db::query!(conn,"SELECT true FROM theme_revisions WHERE theme_id={theme_id}::uuid AND id={revision_id}::uuid AND actor_key={key}").scalar::<bool>().await?.map(|_|Saved{theme_id,revision_id,status:"saved"}))
    }).await
}
