// SPDX-License-Identifier: MPL-2.0
//! Native management entrypoints. Authorization and mutation semantics live
//! in the owning site operations, not in this browser transport.
use super::{Selection, link, selected_target};
use crate::editorial::recovery;
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::Scope,
    editorial::{document::MediaRef, store as content},
    media::store as media,
    publication::{settings, store as publication},
    sites::{binding::Binding, catalog},
    themes::store as themes,
};
use laravel::{
    Result,
    http::{Download, File, IntoResponse, Json, Request, Response, UploadedFile},
    inertia::Page,
    session::Session,
};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

pub(super) fn is_screen(view: &str) -> bool {
    content::Kind::from_view(view).is_some()
        || matches!(
            view,
            "categories" | "tags" | "media" | "publication" | "themes"
        )
}
pub(super) fn is_action(action: &str) -> bool {
    action.starts_with("schedule/")
        || action.starts_with("taxonomy/")
        || matches!(
            action,
            "workspace-session"
                | "content-suggest"
                | "block-list"
                | "block-save"
                | "recovery-list"
                | "recovery-open"
                | "recovery-save"
                | "recovery-discard"
                | "content-save"
                | "content-bulk"
                | "content-receipt"
                | "content-revision"
                | "content-observation"
                | "content-history"
                | "content-restore"
                | "content-lock"
                | "content-preview"
                | "revision-image"
                | "media-list"
                | "media-history"
                | "media-usages"
                | "media-update-usages"
                | "media-ready-list"
                | "media-upload"
                | "media-prepare"
                | "media-regenerate"
                | "media-status"
                | "media-profile"
                | "media-profile-save"
                | "media-image"
                | "media-original"
                | "publication-select"
                | "publication-apply"
                | "publication-diagnostics"
                | "publication-review"
                | "publication-direct-review"
                | "public-settings"
                | "public-settings-save"
                | "public-settings-select"
                | "theme-view"
                | "theme-save"
                | "theme-import"
                | "theme-copy"
                | "settings-reuse-review"
                | "theme-export"
                | "theme-asset-upload"
                | "theme-select"
                | "theme-preview"
                | "theme-preview-content"
                | "host-operation-review"
                | "host-operation-apply"
        )
}
async fn context(actor: &Principal, q: &Selection) -> Result<Uuid> {
    let (target, _) = selected_target(actor, q.site.as_deref()).await?;
    match target {
        Scope::Site(site) => Ok(site),
        _ => Err(laravel::abort(404)),
    }
}
/// The rendered workspace identity is a consistency precondition, never
/// a credential or a replacement for native current-user authorization.
pub(super) const WORKSPACE_ACTOR: &str = "x-achrix-workspace-actor";
const WORKSPACE_SITE: &str = "x-achrix-workspace-site";
fn workspace_matches(
    actor: &Principal,
    site: Uuid,
    request: &Request,
    required: bool,
) -> Result<()> {
    let expected_actor = request.header(WORKSPACE_ACTOR);
    let expected_site = request.header(WORKSPACE_SITE);
    if !required && expected_actor.is_none() && expected_site.is_none() {
        return Ok(());
    }
    if expected_actor != Some(accounts::site_actor_key(actor).as_str())
        || expected_site != Some(site.to_string().as_str())
    {
        return Err(laravel::abort_with(412, "editorial_workspace_changed"));
    }
    Ok(())
}
fn require(value: &Option<String>) -> Result<&str> {
    value
        .as_deref()
        .ok_or_else(|| content::invalid("missing_resource_identity"))
}
fn reference(q: &Selection) -> Result<MediaRef> {
    Ok(MediaRef {
        media_id: require(&q.media)?.into(),
        source_revision: require(&q.source)?.into(),
    })
}
fn action_url(binding: &Binding, q: &Selection, action: &str, fields: &[(&str, &str)]) -> String {
    let mut url = url::Url::parse(&link(binding, None, q.site.as_deref(), Some(action), None))
        .expect("configured management address");
    for (key, value) in fields {
        url.query_pairs_mut().append_pair(key, value);
    }
    url.to_string()
}
#[derive(Serialize)]
struct Workspace {
    site: String,
    actor_key: String,
    public_address: String,
    management_address: String,
    selected_site: Option<String>,
    can_read: bool,
    can_edit: bool,
    can_media: bool,
    can_select_media: bool,
    can_taxonomy_manage: bool,
    can_taxonomy_publish: bool,
    can_publish: bool,
    can_theme: bool,
}
pub(super) async fn workspace(
    actor: &Principal,
    site: Uuid,
    binding: &Binding,
    q: &Selection,
    page: Page,
) -> Result<Page> {
    let public_address = catalog::find(&site.to_string())
        .await?
        .filter(|s| s.enabled)
        .ok_or_else(|| laravel::abort(404))?
        .public_binding()?
        .address();
    let permissions = actor.grants();
    let workspace = Workspace {
        site: site.to_string(),
        actor_key: accounts::site_actor_key(actor),
        public_address,
        management_address: binding.address(),
        selected_site: q.site.clone(),
        can_read: permissions.can_read(),
        can_edit: permissions.can_edit_draft(),
        can_media: permissions.administrator,
        can_select_media: permissions.can_select_media(),
        can_taxonomy_manage: permissions.administrator,
        can_taxonomy_publish: permissions.administrator,
        can_publish: permissions.administrator,
        can_theme: permissions.can_author_theme(),
    };
    Ok(page.with("editorial_context", workspace))
}
pub(super) async fn show(
    actor: &Principal,
    q: &Selection,
    page: Page,
    screen: &str,
    site: Uuid,
) -> Result<Page> {
    let mut page = page;
    match (content::Kind::from_view(screen), screen) {
        (Some(kind), _) => {
            if kind == content::Kind::Page
                && (q.content.is_some() || q.new.as_deref() == Some("1"))
                && actor.grants().can_edit_draft()
            {
                page = page.with(
                    "page_templates",
                    publication::page_templates(actor, site).await?,
                );
            }
            if let Some(id) = &q.content {
                let saved = content::open(actor, site, id, q.revision.as_deref()).await?;
                if saved.revision.kind != kind.as_str() {
                    return Err(laravel::abort(404));
                }
                let history =
                    content::history(actor, site, id, q.history_after.as_deref(), 30).await?;
                page = page
                    .with("open_revision", saved)
                    .with("revision_history", history);
            } else if q.new.as_deref() == Some("1") {
                let (language, direction) = publication::writing_defaults(actor, site).await?;
                page = page
                    .with("new_content_language", language)
                    .with("new_content_direction", direction)
                    .with("new_content_id", Uuid::new_v4().to_string())
                    .with("new_document", content::new_document())
                    .with("schema_version", content::schema_version());
            } else if actor.grants().can_read() {
                let rows = content::filtered_list(
                    actor,
                    site,
                    kind,
                    q.after.as_deref(),
                    30,
                    content::Filter {
                        search: q.search.as_deref().unwrap_or_default(),
                        status: q.status.as_deref().unwrap_or_default(),
                        term_id: q.term_id.as_deref(),
                        block_id: q.block_id.as_deref(),
                    },
                )
                .await?;
                if kind == content::Kind::Post
                    && actor.grants().administrator
                    && !rows.items.is_empty()
                {
                    page = page.with(
                        "post_schedules",
                        crate::schedule::post_statuses(actor, site, &rows.items).await?,
                    );
                }
                page = page.with("content_rows", rows);
            } else {
                accounts::authorize_site(actor, site, SiteCapability::EditDraft).await?;
            }
        }
        (_, "categories" | "tags") => {
            accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
        }
        (_, "media") => {
            page = page.with(
                "media_rows",
                media::list(actor, site, q.after.as_deref(), 30).await?,
            );
        }
        (_, "themes") => {
            // The management destination can identify the built-in source
            // separately from the library. The owning Theme API still uses
            // a null revision for the built-in profile.
            let theme = match q.theme.as_deref() {
                Some("builtin") if q.revision.is_none() => None,
                other => other,
            };
            page = page.with(
                "theme_view",
                themes::view(
                    actor,
                    site,
                    theme,
                    q.revision.as_deref(),
                    q.after.as_deref(),
                    q.history_after.as_deref(),
                    30,
                )
                .await?,
            );
        }
        (_, "publication") => {
            page = page.with(
                "publication_review",
                publication::review(actor, site, q.after.as_deref(), 30, q.content.as_deref())
                    .await?,
            );
        }
        _ => return Err(laravel::abort(404)),
    }
    Ok(page)
}
fn json<T: Serialize>(data: T) -> Response {
    Json(data)
        .with_header("cache-control", "private, no-store")
        .with_header("referrer-policy", "no-referrer")
}
fn private_image(value: media::Representation) -> Response {
    let response = File::new(value.path)
        .content_type(value.mime)
        .with_header("cache-control", "private, no-store")
        .with_header("x-content-type-options", "nosniff")
        .with_header("referrer-policy", "no-referrer")
        .into_response();
    if value.mime == "image/svg+xml" {
        response.with_header("content-security-policy", crate::media::SVG_POLICY)
    } else {
        response
    }
}
pub(super) async fn get(
    actor: &Principal,
    binding: &Binding,
    q: &Selection,
    request: &Request,
    session: &Session,
) -> Result<Response> {
    let site = context(actor, q).await?;
    let action = require(&q.action)?;
    workspace_matches(actor, site, request, action == "workspace-session")?;
    match action {
        "workspace-session" => Ok(json(serde_json::json!({"csrf":session.token()}))),
        "theme-preview-content" => {
            accounts::authorize_site(actor, site, SiteCapability::AuthorTheme).await?;
            let kind = q
                .view
                .as_deref()
                .and_then(content::Kind::from_view)
                .ok_or_else(|| content::invalid("invalid_content_kind"))?;
            Ok(json(
                content::list(actor, site, kind, q.after.as_deref(), 30).await?,
            ))
        }
        "theme-view" => Ok(json(
            themes::view(
                actor,
                site,
                q.theme.as_deref(),
                q.revision.as_deref(),
                q.after.as_deref(),
                q.history_after.as_deref(),
                30,
            )
            .await?,
        )),
        "theme-export" => {
            let mut file = themes::export(actor, site, q.revision.as_deref()).await?;
            use std::io::{Read, Seek};
            file.as_file_mut().rewind()?;
            let chunks: laravel::stream::BoxStream<'static, laravel::Result<Vec<u8>>> = Box::pin(
                laravel::stream::try_stream! {
                    loop {
                        let (next, bytes) = laravel::task::spawn_blocking(move || -> laravel::Result<_> {
                            let mut bytes = vec![0;64*1024];
                            let n = file.as_file_mut().read(&mut bytes)?;
                            bytes.truncate(n);
                            Ok((file, bytes))
                        }).await??;
                        file = next;
                        if bytes.is_empty() { break; }
                        yield bytes;
                    }
                },
            );
            Ok(Download::try_stream("theme.zip", chunks)
                .content_type("application/zip")
                .with_header("cache-control", "private, no-store")
                .with_header("x-content-type-options", "nosniff")
                .into_response())
        }
        "content-history" => Ok(json(
            content::history(actor, site, require(&q.content)?, q.after.as_deref(), 30).await?,
        )),
        "content-observation" => Ok(json(
            content::observe(actor, site, require(&q.content)?).await?,
        )),
        "content-revision" => Ok(json(
            content::open(actor, site, require(&q.content)?, q.revision.as_deref()).await?,
        )),
        "content-receipt" => Ok(json(content::receipt(actor, site, require(&q.op)?).await?)),
        "media-status" => Ok(json(
            media::status(actor, site, require(&q.media)?, require(&q.source)?).await?,
        )),
        "media-profile" => Ok(json(media::ProfileRead::handle(actor, site).await?)),
        "media-list" => Ok(json(
            media::list(actor, site, q.after.as_deref(), 30).await?,
        )),
        "media-usages" => Ok(json(
            media::usages(
                actor,
                site,
                require(&q.media)?,
                require(&q.source)?,
                q.after.as_deref(),
                30,
            )
            .await?,
        )),
        "media-history" => Ok(json(
            media::history(actor, site, require(&q.media)?, q.after.as_deref(), 30).await?,
        )),
        "media-ready-list" => Ok(json(
            media::ready_list(actor, site, q.after.as_deref(), 30).await?,
        )),
        "public-settings" => Ok(json(
            settings::view(actor, site, q.after.as_deref(), q.revision.as_deref()).await?,
        )),
        "publication-direct-review" => Ok(json(
            publication::direct_review(actor, site, require(&q.content)?, require(&q.revision)?)
                .await?,
        )),
        "publication-diagnostics" => {
            Ok(json(publication::routing::diagnostics(actor, site).await?))
        }
        "publication-review" => Ok(json(
            publication::review(actor, site, q.after.as_deref(), 30, q.content.as_deref()).await?,
        )),
        "media-image" => Ok(private_image(
            media::library_image(actor, site, &reference(q)?).await?,
        )),
        "revision-image" => Ok(private_image(
            media::revision_image(
                actor,
                site,
                require(&q.content)?,
                require(&q.revision)?,
                &reference(q)?,
            )
            .await?,
        )),
        "media-original" => {
            let (path, name, _) = media::original_file(actor, site, &reference(q)?).await?;
            Ok(File::download(path)
                .name(name)
                .content_type("application/octet-stream")
                .with_header("cache-control", "private, no-store")
                .with_header("x-content-type-options", "nosniff")
                .into_response())
        }
        "content-preview" => {
            let id = require(&q.content)?;
            let revision = require(&q.revision)?;
            let html = content::preview(actor, site, id, revision, |reference| {
                action_url(
                    binding,
                    q,
                    "revision-image",
                    &[
                        ("content", id),
                        ("revision", revision),
                        ("media", &reference.media_id),
                        ("source", &reference.source_revision),
                    ],
                )
            })
            .await?;
            Ok(laravel::axum::response::Html(html).with_header("cache-control","private, no-store").with_header("x-robots-tag","noindex, nofollow, noarchive")
                .with_header("referrer-policy","no-referrer").with_header("content-security-policy","default-src 'none'; img-src 'self'; font-src 'self'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'").with_header("x-content-type-options","nosniff"))
        }
        _ => Err(laravel::abort(404)),
    }
}
#[laravel::input]
#[validate(anyone)]
struct Payload {
    draft_json: String,
}
#[laravel::input]
#[validate(anyone)]
struct Upload {
    media_id: String,
    source_id: String,
    expected_head: Option<String>,
    filename: Option<String>,
    file: UploadedFile,
}
#[laravel::input]
#[validate(anyone)]
struct ThemeImport {
    theme_id: String,
    revision_id: String,
    expected_head: Option<String>,
    file: UploadedFile,
}
#[laravel::input]
#[validate(anyone)]
struct ThemeAssetUpload {
    path: String,
    file: UploadedFile,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    media_id: String,
    source_id: String,
}
pub(super) async fn payload<T: DeserializeOwned>(request: &Request) -> Result<T> {
    let form: Payload = request.validate().await?;
    serde_json::from_str(&form.draft_json)
        .map_err(|_| content::invalid("invalid_editorial_payload"))
}
pub(super) async fn post(
    actor: &Principal,
    q: &Selection,
    request: Request,
    session: &Session,
) -> Result<Response> {
    let site = context(actor, q).await?;
    workspace_matches(actor, site, &request, true)?;
    // Keep unrelated handlers out of each other's async stack frames.
    let action = require(&q.action)?;
    match action {
        name if name.starts_with("theme-") => theme_post(actor, site, name, request, session).await,
        name if name.starts_with("media-") => media_post(actor, site, name, request).await,
        action if action.starts_with("schedule/") => Ok(json(
            crate::schedule::panel(
                actor,
                site,
                &action["schedule/".len()..],
                payload(&request).await?,
            )
            .await?,
        )),
        action if action.starts_with("taxonomy/") => Ok(json(
            crate::integrations::taxonomy_operation(
                actor,
                site,
                &action["taxonomy/".len()..],
                payload(&request).await?,
            )
            .await?,
        )),
        action @ ("host-operation-review" | "host-operation-apply") => Ok(json(
            super::operations::host_action(
                actor,
                site,
                payload(&request).await?,
                action == "host-operation-apply",
            )
            .await?,
        )),
        "settings-reuse-review" => Ok(json(
            Box::pin(settings::reuse_review(
                actor,
                site,
                payload(&request).await?,
            ))
            .await?,
        )),
        "public-settings-save" => Ok(json(
            settings::save(actor, site, payload(&request).await?).await?,
        )),
        "public-settings-select" => Ok(json(
            serde_json::json!({"intent_version":settings::select(actor,site,payload(&request).await?).await?}),
        )),
        "publication-select" => Ok(json(
            serde_json::json!({"intent_version":publication::select(actor,site,payload(&request).await?).await?.to_string()}),
        )),
        "publication-apply" => Ok(json(
            publication::apply(actor, site, payload(&request).await?).await?,
        )),
        _ => draft_post(actor, site, action, request).await,
    }
}

async fn draft_post(
    actor: &Principal,
    site: Uuid,
    action: &str,
    request: Request,
) -> Result<Response> {
    match action {
        "content-suggest" => Ok(json(
            payload::<crate::editorial::suggestions::Suggest>(&request)
                .await?
                .handle(actor, site)
                .await?,
        )),
        "block-list" => Ok(json(
            payload::<content::blocks::List>(&request)
                .await?
                .handle(actor, site)
                .await?,
        )),
        "block-save" => Ok(json(
            payload::<content::blocks::Keep>(&request)
                .await?
                .handle(actor, site)
                .await?,
        )),
        "recovery-list" => Ok(json(
            recovery::list(actor, site, payload(&request).await?).await?,
        )),
        "recovery-open" => Ok(json(
            recovery::open(actor, site, payload(&request).await?).await?,
        )),
        "recovery-save" => Ok(json(
            recovery::write(actor, site, payload(&request).await?).await?,
        )),
        "recovery-discard" => Ok(json(
            recovery::discard(actor, site, payload(&request).await?).await?,
        )),
        "content-bulk" => Ok(json(
            payload::<content::bulk::Bulk>(&request)
                .await?
                .handle(actor, site)
                .await?,
        )),
        "content-save" => Ok(json(
            content::save(actor, site, payload(&request).await?).await?,
        )),
        "content-restore" => Ok(json(
            content::restore(actor, site, payload(&request).await?).await?,
        )),
        "content-lock" => Ok(json(
            content::change_lock(actor, site, payload(&request).await?).await?,
        )),
        _ => Err(laravel::abort(404)),
    }
}

async fn media_post(
    actor: &Principal,
    site: Uuid,
    action: &str,
    request: Request,
) -> Result<Response> {
    match action {
        "media-upload" => {
            accounts::authorize_site(actor, site, SiteCapability::ManageMedia).await?;
            let f: Upload = request.validate().await?;
            Ok(json(
                media::upload(
                    actor,
                    site,
                    &f.media_id,
                    &f.source_id,
                    f.expected_head.as_deref(),
                    f.filename,
                    f.file,
                )
                .await?,
            ))
        }
        "media-update-usages" => Ok(json(
            media::update_usages(actor, site, payload(&request).await?).await?,
        )),
        "media-profile-save" => Ok(json(
            payload::<media::ProfileWrite>(&request)
                .await?
                .handle(actor, site)
                .await?,
        )),
        "media-regenerate" => {
            let f: Prepare = payload(&request).await?;
            Ok(json(
                media::regenerate(actor, site, &f.media_id, &f.source_id).await?,
            ))
        }
        "media-prepare" => {
            let f: Prepare = payload(&request).await?;
            Ok(json(
                media::prepare(actor, site, &f.media_id, &f.source_id).await?,
            ))
        }
        _ => Err(laravel::abort(404)),
    }
}

async fn theme_post(
    actor: &Principal,
    site: Uuid,
    action: &str,
    request: Request,
    session: &Session,
) -> Result<Response> {
    match action {
        "theme-copy" => Ok(json(
            Box::pin(themes::copy_theme(actor, site, payload(&request).await?)).await?,
        )),
        "theme-save" => Ok(json(
            themes::save(actor, site, payload(&request).await?).await?,
        )),
        "theme-import" => {
            let form: ThemeImport = request.validate().await?;
            Ok(json(
                themes::import(
                    actor,
                    site,
                    form.theme_id,
                    form.revision_id,
                    form.expected_head,
                    form.file,
                )
                .await?,
            ))
        }
        "theme-asset-upload" => {
            let form: ThemeAssetUpload = request.validate().await?;
            Ok(json(
                themes::upload_asset(actor, site, &form.path, form.file).await?,
            ))
        }
        "theme-select" => Ok(json(
            serde_json::json!({"intent_version":publication::select_theme(actor,site,payload(&request).await?).await?.to_string()}),
        )),
        "theme-preview" => Ok(json(
            crate::themes::preview::issue(actor, site, session, payload(&request).await?).await?,
        )),
        _ => Err(laravel::abort(404)),
    }
}
