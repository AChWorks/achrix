// SPDX-License-Identifier: MPL-2.0
//! A temporary, exact saved-revision preview on its reserved browser host.
//! It never runs the management session middleware or serves private roots.
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::{Scope, Topology, parse_id},
    editorial::{
        document::{Document, MediaRef},
        store as content,
    },
    media::store as media,
    publication::{render, settings, store::preview as batch},
    sites::{
        binding::{Binding, normalize_path},
        catalog,
    },
    themes::{model, store},
};
use laravel::{
    Result, db,
    http::{File, IntoResponse, Method, Request, Response},
    session::Session,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Issue {
    /// Saved Theme revision UUID. Omit for the built-in Theme. Check theme_view.preview_address.
    pub revision_id: Option<String>,
    /// Post or page UUID for a private preview. Requires content_revision and content:read.
    pub content_id: Option<String>,
    /// Exact saved revision UUID for content_id. Omit both IDs for a sample.
    pub content_revision: Option<String>,
    /// Show a synthetic example instead of a private content revision.
    /// Defaults to home. The 404 sample requires a declared error layout.
    pub sample: Option<model::Layout>,
    /// Site-relative route, e.g. /, /category/photo or /_achrix/archives/2027-01/1.
    /// Uses selected publication intent, including queued changes, and active terms.
    /// Requires content:read. Omit sample and content IDs. Links can open the public site.
    pub collection_path: Option<String>,
    /// Include structural and SEO checks for clients without a browser.
    #[serde(default)]
    pub inspect: bool,
    /// Use false to block external resources. True allows the Theme's declared origins.
    pub allow_external: bool,
}
#[derive(schemars::JsonSchema, Serialize)]
pub(crate) struct Issued {
    url: String,
    /// sample, saved_revision or selected_collections. Collection links expire on intent or generation change.
    mode: &'static str,
    checks: Option<super::checks::Checks>,
    theme_revision: Option<String>,
    content_revision: Option<String>,
    expires_at: String,
}

async fn reserved(site: Uuid) -> Result<(Binding, Binding)> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let inventory = catalog::all().await?;
    catalog::validate_profiles(topology, &inventory)?;
    let target = inventory
        .iter()
        .find(|s| s.id == site.to_string() && s.enabled)
        .ok_or_else(|| laravel::abort(404))?;
    Ok((
        target.public_binding()?,
        target
            .preview_binding()?
            .ok_or_else(|| content::invalid("theme_isolated_profile_required"))?,
    ))
}

pub(crate) async fn issue(
    actor: &Principal,
    site: Uuid,
    session: &Session,
    request: Issue,
) -> Result<Issued> {
    create(actor, site, Some(session), request).await
}

pub(crate) async fn delegated(actor: &Principal, site: Uuid, request: Issue) -> Result<Issued> {
    create(actor, site, None, request).await
}

async fn create(
    actor: &Principal,
    site: Uuid,
    session: Option<&Session>,
    request: Issue,
) -> Result<Issued> {
    accounts::authorize_site(actor, site, SiteCapability::AuthorTheme).await?;
    let (public, preview) = reserved(site).await?;
    let conn = accounts::site_connection(site).await?;
    let revision = request.revision_id.as_deref().map(store::id).transpose()?;
    let path = request
        .collection_path
        .as_deref()
        .map(normalize_path)
        .transpose()
        .map_err(|_| content::invalid("invalid_collection_path"))?;
    if path.is_some() {
        if request.sample.is_some()
            || request.content_id.is_some()
            || request.content_revision.is_some()
        {
            return Err(content::invalid("Choose one preview target"));
        }
        accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
    }
    let (theme, settings_revision, stamp) = conn
        .read(async |conn| {
            Ok((
                store::value(conn, revision.as_deref()).await?,
                settings::heads(conn).await?.intended_revision,
                if path.is_some() {
                    Some(batch::stamp(conn, &public).await?)
                } else {
                    None
                },
            ))
        })
        .await?;
    // Diagnose malformed saved source before admitting a preview.
    if let Some(layout) = request.sample {
        if request.content_id.is_some() || request.content_revision.is_some() {
            return Err(content::invalid(
                "Choose either sample or a content revision",
            ));
        }
        if layout == model::Layout::NotFound && !theme.sources.layouts.contains_key(&layout) {
            return Err(content::invalid("Missing 404 layout"));
        }
    }
    render::Compiled::new(theme.clone())?;
    let (content_id, content_revision) = match (&request.content_id, &request.content_revision) {
        (None, None) => (None, None),
        (Some(id), Some(rev)) => {
            accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
            let saved = content::open(actor, site, id, Some(rev)).await?.revision;
            (Some(saved.content_id), Some(saved.revision_id))
        }
        _ => return Err(content::invalid("missing_resource_identity")),
    };
    let control = db::connection("control")?;
    let mut token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    // The stored digest binds the optional batch scope and its publication
    // version to this random ticket. A sample cannot be upgraded by editing the URL.
    if let Some(stamp) = &stamp {
        token.push('.');
        token.push_str(stamp);
    }
    let mode = if path.is_some() {
        "selected_collections"
    } else if content_id.is_some() {
        "saved_revision"
    } else {
        "sample"
    };
    let checks = if request.inspect || path.is_some() {
        let base = url::Url::parse(&format!("{}/p/{token}/", preview.origin()))?;
        let view = View {
            actor,
            site,
            public: &public,
            base: &base,
            settings_revision: settings_revision.as_deref(),
            allow_external: request.allow_external,
        };
        let markup = view
            .render(
                theme,
                content_id.as_deref().zip(content_revision.as_deref()),
                request.sample,
                path.as_deref().zip(stamp.as_deref()),
            )
            .await?;
        Some(super::checks::inspect(std::str::from_utf8(&markup)?))
    } else {
        None
    };
    let digest = crate::digest::bytes(token.as_bytes());
    let site_id = site.to_string();
    let scope = actor.scope().key();
    let account = actor.account_id();
    let (auth, hash_revision) = accounts::preview_identity(actor);

    let allow_external = request.allow_external;
    // A preview never extends the management session. Expired tickets are
    // collected on issuance; session deletion cascades independently.
    control
        .query("DELETE FROM theme_previews WHERE expires_at<=statement_timestamp()")
        .statement()
        .await?;
    let expires_at = if let Some(session) = session {
        let source_session = session.id();
        let expires_at=db::query!(control,"INSERT INTO theme_previews(token_digest,site_id,source_session,source_scope,source_account,source_auth,source_revision,theme_revision,settings_revision,content_id,content_revision,allow_external,expires_at) SELECT {digest},{site_id}::uuid,s.id,{scope},{account},{auth},{hash_revision},{revision}::uuid,{settings_revision}::uuid,{content_id}::uuid,{content_revision}::uuid,{allow_external},s.expires_at FROM interactive_sessions s WHERE s.id={source_session} AND s.scope={scope} AND s.expires_at>statement_timestamp() RETURNING expires_at::text").scalar::<String>().await?.ok_or_else(||laravel::abort(410))?;
        crate::sessions::require_retained_response();
        expires_at
    } else {
        let connection =
            accounts::oauth::connection_id(actor).ok_or_else(|| laravel::abort(403))?;
        accounts::authorize_site(actor, site, SiteCapability::AuthorTheme).await?;
        if content_id.is_some() {
            accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
        }
        db::query!(control,"INSERT INTO theme_previews(token_digest,site_id,connection_id,source_scope,source_account,source_auth,source_revision,theme_revision,settings_revision,content_id,content_revision,allow_external,expires_at)
           SELECT {digest},{site_id}::uuid,g.id,{scope},{account},{auth},{hash_revision},{revision}::uuid,{settings_revision}::uuid,{content_id}::uuid,{content_revision}::uuid,{allow_external},g.expires_at
           FROM oauth_connections g WHERE g.id={connection}::uuid AND g.owner_key={scope} AND g.account_id={account} AND g.token_digest IS NOT NULL AND g.expires_at>statement_timestamp()
           RETURNING expires_at::text").scalar::<String>().await?.ok_or_else(||laravel::abort(410))?
    };
    let suffix = if let Some(path) = path {
        format!("collection{path}")
    } else {
        request
            .sample
            .map(|layout| format!("{}.html", layout.kind()))
            .unwrap_or_default()
    };
    Ok(Issued {
        mode,
        checks,
        url: format!("{}/p/{token}/{suffix}", preview.origin()),
        theme_revision: revision,
        content_revision,
        expires_at,
    })
}

#[derive(db::FromRow)]
struct Ticket {
    connection_id: Option<String>,
    source_scope: String,
    source_account: i64,
    source_auth: String,
    source_revision: i64,
    theme_revision: Option<String>,
    settings_revision: Option<String>,
    content_id: Option<String>,
    content_revision: Option<String>,
    allow_external: bool,
}

fn private(response: Response) -> Response {
    response
        .with_header("cache-control", "private, no-store")
        .with_header("referrer-policy", "no-referrer")
        .with_header("x-robots-tag", "noindex, nofollow, noarchive")
        .with_header("x-content-type-options", "nosniff")
        .with_header("content-security-policy", "frame-ancestors 'none'")
}
fn bytes(data: impl Into<laravel::axum::body::Body>, mime: &str) -> Response {
    private(
        data.into()
            .into_response()
            .with_header("content-type", mime),
    )
}

fn image_response(path: std::path::PathBuf, mime: &'static str) -> Response {
    let response = private(File::new(path).content_type(mime).into_response());
    if mime == "image/svg+xml" {
        response.with_header("content-security-policy", crate::media::SVG_POLICY)
    } else {
        response
    }
}

pub(crate) async fn serve(site: Uuid, origin: &Binding, request: &Request) -> Result<Response> {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return Err(laravel::abort(405));
    }
    let path = normalize_path(request.path()).map_err(|_| laravel::abort(404))?;
    let path = path
        .strip_prefix("/p/")
        .ok_or_else(|| laravel::abort(404))?;
    let (token, tail) = path.split_once('/').unwrap_or((path, ""));
    let (random, stamp) = token
        .split_once('.')
        .map_or((token, None), |(a, b)| (a, Some(b)));
    if !model::valid_digest(random) || stamp.is_some_and(|s| !model::valid_digest(s)) {
        return Err(laravel::abort(404));
    }
    let digest = crate::digest::bytes(token.as_bytes());
    let site_id = site.to_string();
    let ticket: Ticket=db::query!(db::connection("control")?,"SELECT p.connection_id::text AS connection_id,p.source_scope,p.source_account,p.source_auth,p.source_revision,p.theme_revision::text AS theme_revision,p.settings_revision::text AS settings_revision,p.content_id::text AS content_id,p.content_revision::text AS content_revision,p.allow_external FROM theme_previews p LEFT JOIN interactive_sessions s ON s.id=p.source_session AND s.scope=p.source_scope WHERE p.token_digest={digest} AND p.site_id={site_id}::uuid AND p.expires_at>statement_timestamp() AND (p.connection_id IS NOT NULL OR s.expires_at>statement_timestamp())").select_one_as().await?.ok_or_else(||laravel::abort(410))?;
    let actor = if let Some(id) = &ticket.connection_id {
        let current =
            accounts::oauth::preview_principal(Scope::parse(&ticket.source_scope)?, site, id)
                .await?;
        if current.account_id() != ticket.source_account
            || accounts::preview_identity(&current) != (ticket.source_auth, ticket.source_revision)
        {
            return Err(laravel::abort(410));
        }
        current
    } else {
        accounts::preview_actor(
            Scope::parse(&ticket.source_scope)?,
            ticket.source_account,
            &ticket.source_auth,
            ticket.source_revision,
        )
        .await?
    };
    accounts::authorize_site(&actor, site, SiteCapability::AuthorTheme).await?;
    if ticket.content_id.is_some() || stamp.is_some() {
        accounts::authorize_site(&actor, site, SiteCapability::ReadContent).await?;
    }
    let (public, preview) = reserved(site).await?;
    if preview != *origin {
        return Err(laravel::abort(404));
    }
    let conn = accounts::site_connection(site).await?;
    if let Some(expected) = stamp {
        conn.read(async |conn| batch::check(conn, &public, expected).await)
            .await?;
        if let Some(key) = tail.strip_prefix("covers/") {
            let image = conn
                .read(async |conn| {
                    let image = batch::image(conn, site, &public, key).await?;
                    batch::check(conn, &public, expected).await?;
                    Ok(image)
                })
                .await?;
            return Ok(image_response(image.0, image.1));
        }
    }
    if tail == super::typography::NAME.as_str() {
        return Ok(bytes(super::typography::FONT, "font/woff2"));
    }
    if let Some(slot) = tail.strip_prefix("identity/") {
        let image = conn
            .read(async |conn| {
                let settings = settings::preview_value(
                    &actor,
                    site,
                    conn,
                    ticket.settings_revision.as_deref(),
                )
                .await?;
                let reference = match slot {
                    "logo" => settings.logo,
                    "favicon" => settings.favicon,
                    _ => None,
                }
                .ok_or_else(|| laravel::abort(404))?;
                media::representation(conn, site, &reference).await
            })
            .await?;
        return Ok(image_response(image.path, image.mime));
    }
    let theme = conn
        .read(async |conn| store::value(conn, ticket.theme_revision.as_deref()).await)
        .await?;
    let base = url::Url::parse(&format!("{}/p/{token}/", origin.origin()))?;
    // The ticket binds an immutable Theme revision. Synthetic samples share
    // no content discovery or private Media access with revision tickets.
    let sample = tail
        .strip_suffix(".html")
        .and_then(model::Layout::from_kind);
    if let Some(layout) = sample
        && (ticket.content_id.is_some()
            || (layout == model::Layout::NotFound && !theme.sources.layouts.contains_key(&layout)))
    {
        return Err(laravel::abort(404));
    }
    let collection = stamp.and_then(|expected| {
        tail.strip_prefix("collection")
            .filter(|p| p.is_empty() || p.starts_with('/'))
            .map(|p| (if p.is_empty() { "/" } else { p }, expected))
    });
    if collection.is_some() || (stamp.is_none() && (tail.is_empty() || sample.is_some())) {
        let view = View {
            actor: &actor,
            site,
            public: &public,
            base: &base,
            settings_revision: ticket.settings_revision.as_deref(),
            allow_external: ticket.allow_external,
        };
        let markup = view
            .render(
                theme,
                ticket
                    .content_id
                    .as_deref()
                    .zip(ticket.content_revision.as_deref()),
                sample,
                collection,
            )
            .await?;
        return Ok(bytes(markup, "text/html; charset=utf-8"));
    }
    if tail == "site.css" {
        return Ok(bytes(
            theme.stylesheet()?.into_owned(),
            "text/css; charset=utf-8",
        ));
    }
    if tail == "site.js" {
        return Ok(bytes(
            theme.sources.javascript,
            "application/javascript; charset=utf-8",
        ));
    }
    if let Some(media_path) = tail.strip_prefix("media/") {
        let (id, revision) = ticket
            .content_id
            .as_deref()
            .zip(ticket.content_revision.as_deref())
            .ok_or_else(|| laravel::abort(404))?;
        let (media_id, source_revision) = media_path
            .split_once('/')
            .ok_or_else(|| laravel::abort(404))?;
        let reference = MediaRef {
            media_id: parse_id(media_id)?.to_string(),
            source_revision: parse_id(source_revision)?.to_string(),
        };
        let image = media::revision_image(&actor, site, id, revision, &reference).await?;
        return Ok(image_response(image.path, image.mime));
    }
    let logical = percent_encoding::percent_decode_str(tail)
        .decode_utf8()
        .map_err(|_| laravel::abort(404))?;
    model::asset_path(&logical).map_err(|_| laravel::abort(404))?;
    let asset = theme
        .assets
        .get(logical.as_ref())
        .ok_or_else(|| laravel::abort(404))?;
    if model::asset_url(&base, &logical)? != format!("{}{}", base, tail) {
        return Err(laravel::abort(404));
    }
    let file = store::asset_file(site, asset)?;
    let mime = asset.kind.mime();
    // SVG may also be opened as a standalone document. Apply the same
    // preview resource policy rather than relying on its parent HTML.
    if matches!(asset.kind, model::AssetKind::Svg) {
        let svg = std::fs::read_to_string(file)?;
        let policy = render::svg_policy(&svg, &theme, true, ticket.allow_external)?;
        return Ok(bytes(svg, mime).with_header(
            "content-security-policy",
            format!("frame-ancestors 'none'; {policy}"),
        ));
    }
    Ok(private(File::new(file).content_type(mime).into_response()))
}

struct View<'a> {
    actor: &'a Principal,
    site: Uuid,
    public: &'a Binding,
    base: &'a url::Url,
    settings_revision: Option<&'a str>,
    allow_external: bool,
}
impl View<'_> {
    async fn render(
        &self,
        theme: model::Theme,
        revision: Option<(&str, &str)>,
        sample: Option<model::Layout>,
        collection: Option<(&str, &str)>,
    ) -> Result<Vec<u8>> {
        let (actor, site, public, base) = (self.actor, self.site, self.public, self.base);
        let conn = accounts::site_connection(site).await?;
        let settings = conn
            .read(async |conn| {
                settings::preview_value(actor, site, conn, self.settings_revision).await
            })
            .await?;
        let mut presentation = render::Presentation::isolated(
            public,
            &settings,
            theme,
            base.clone(),
            self.allow_external,
        )?;
        presentation
            .resolve_identity(|slot, _| Ok(base.join(&format!("identity/{slot}"))?.to_string()))?;
        let markup = if let Some((path, stamp)) = collection {
            let _work = crate::execution::acquire(site, "collection-preview").await;
            conn.read(async |conn| {
                batch::check(conn, public, stamp).await?;
                let bytes =
                    batch::collection(conn, site, public, &settings, presentation, path).await?;
                batch::check(conn, public, stamp).await?;
                Ok(bytes)
            })
            .await?
        } else if let Some((id, rev)) = revision {
            let saved = content::open(actor, site, id, Some(rev)).await?.revision;
            let doc = Document::parse(saved.schema_version, &saved.document)
                .map_err(|e| content::invalid(&e.to_string()))?;
            let canonical = content::canonical_at(public, &saved.route)?;
            let mut urls = BTreeMap::new();
            media::revision_images(actor, site, id, rev, doc.references()).await?;
            for reference in doc.references() {
                urls.insert(
                    reference.clone(),
                    base.join(&format!(
                        "media/{}/{}",
                        reference.media_id, reference.source_revision
                    ))?
                    .to_string(),
                );
            }
            let body = doc
                .render(&canonical, |r| urls.get(r).cloned())
                .map_err(|e| content::invalid(&e.to_string()))?;
            render::preview_article(&saved, &canonical, body, &presentation)?.into_bytes()
        } else {
            render::sample_layout(&presentation, sample.unwrap_or(model::Layout::Home))?
        };
        Ok(markup)
    }
}
