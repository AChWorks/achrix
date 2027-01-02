// SPDX-License-Identifier: MPL-2.0
//! Site-owned publication intent, immutable stage and durable activation.
//! No database or application service is required for public reads.
use super::{
    render::{self, Entry},
    settings::{self, Settings},
    tree::{Artifact, RetainedArtifact, Stage, Tree},
};
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::{Scope, Topology, parse_id},
    editorial::{
        document::{
            Document, MediaRef, escape,
            picture::{Candidate, Picture},
        },
        store::{self as editorial, Page, Revision},
    },
    media::store as media,
    sites::{
        binding::Binding,
        catalog,
        ingress::{Channel, OriginClaims},
        private_root,
    },
    themes::{
        model::{self as theme_model, Theme},
        profile as theme_profile, store as themes, typography,
    },
};
use laravel::{Error, Result, db, task};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    path::PathBuf,
};
use uuid::Uuid;

mod collections;
mod discovery;
pub(crate) mod preview;
mod sections;
use discovery::missing_paths;
pub(crate) mod routing;
pub(crate) mod terms;
mod transfer;
use collections::{archive_navigation, archives, latest_entries, same_listing};
pub use terms::taxonomy;
pub(crate) use transfer::{
    prepare_transferred_publication, status_on, transfer_status, verify_transferred_projection,
};

pub(super) fn identity(value: &str) -> Result<String> {
    Ok(parse_id(value)
        .map_err(|_| editorial::invalid("invalid_publication_identity"))?
        .to_string())
}
fn conflict(reason: &str) -> Error {
    laravel::abort_with(409, reason.to_owned())
}
fn intent_version(value: &str) -> Result<i64> {
    value
        .parse()
        .map_err(|_| editorial::invalid("invalid_publication_intent_version"))
}
fn optional_id(value: Option<String>) -> Result<Option<Uuid>> {
    value.map(|v| parse_id(&v)).transpose()
}
pub(super) fn root(site: Uuid) -> Result<Option<PathBuf>> {
    let config = laravel::config();
    private_root::verify_publication(config.section::<Topology>(), site)
}
fn tree_for(path: PathBuf) -> Result<Tree> {
    Tree::new(path)
}
pub(crate) struct FileMutation {
    lock: File,
    _site: std::sync::Arc<File>,
}
pub(crate) async fn file_lock(site: Uuid, path: PathBuf) -> Result<FileMutation> {
    let site_lease = crate::lifecycle::site_operation_lease(site).await?;
    lock_publication(path, site_lease).await
}

async fn lock_publication(path: PathBuf, site_lease: std::sync::Arc<File>) -> Result<FileMutation> {
    let mutation = task::spawn_blocking(move || -> Result<FileMutation> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(path.join(".achrix-publication.lock"))?;
        Ok(FileMutation {
            lock: file,
            _site: site_lease,
        })
    })
    .await??;
    crate::execution::wait_for_lock(|| mutation.lock.try_lock()).await?;
    Ok(mutation)
}

#[derive(Debug, Clone, Serialize, db::FromRow)]
pub(super) struct State {
    pub(super) intent_version: i64,
    pub(super) settings_revision: Option<String>,
    theme_revision: Option<String>,
    renderer_digest: Option<String>,
    claim_identity: Option<String>,
    pub(super) active_generation: Option<String>,
    pub(super) root_id: Option<String>,
}
pub(super) async fn state(conn: &db::Connection) -> Result<State> {
    db::query!(conn,"SELECT s.intent_version,s.active_generation::text AS active_generation,g.root_id::text AS root_id,g.settings_revision::text AS settings_revision,g.theme_revision::text AS theme_revision,g.renderer_digest,g.claim_identity FROM publication_state s LEFT JOIN publication_generations g ON g.site_id=s.site_id AND g.id=s.active_generation").select_one_as().await?.ok_or_else(||Error::msg("Missing site publication state"))
}
/// An editor can inherit the active presentation without access to settings drafts.
pub(crate) async fn writing_defaults(
    actor: &Principal,
    site: Uuid,
) -> Result<(String, crate::editorial::document::Direction)> {
    accounts::read_site(actor, site, SiteCapability::EditDraft, async |conn| {
        let active = state(conn).await?.settings_revision;
        let settings = settings::value(conn, active.as_deref()).await?;
        Ok((settings.language, settings.direction))
    })
    .await
}
/// Only declared labels from the active public Theme enter the page editor.
pub(crate) async fn page_templates(
    actor: &Principal,
    site: Uuid,
) -> Result<std::collections::BTreeMap<String, String>> {
    accounts::read_site(actor, site, SiteCapability::EditDraft, async |conn| {
        let Some(revision) = state(conn).await?.theme_revision else {
            return Ok(Default::default());
        };
        let theme = crate::themes::store::value(conn, Some(&revision)).await?;
        Ok(theme
            .page_templates()
            .map(|(key, label)| (key.to_owned(), label.to_owned()))
            .collect())
    })
    .await
}
async fn active_binding(conn: &db::Connection, generation: &str) -> Result<Binding> {
    let origin = db::query!(
        conn,
        "SELECT delta->>'origin' FROM publication_operations WHERE generation={generation}::uuid AND state='confirmed'"
    ).scalar::<String>().await?.ok_or_else(|| Error::msg("Active publication has no confirmed origin receipt"))?;
    let home = conn.query(
        "SELECT route FROM publication_routes WHERE owner_key='generated:home' AND status='active'"
    ).scalar::<String>().await?.ok_or_else(|| Error::msg("Active publication has no retained home route"))?;
    let binding = Binding::from_parts(&origin, &home)?;
    if path_at(&binding, "/") != home {
        return Err(Error::msg(
            "Retained home route differs from its canonical binding",
        ));
    }
    Ok(binding)
}

/// Reuse the same binding and selected root as publication review without
/// loading full review data or a prepared operation's private payload.
pub(crate) async fn observed_generation_status(
    conn: &db::Connection,
    site: Uuid,
    active: Option<&str>,
    confirmed_root: Option<&str>,
    address: &str,
    prepared: bool,
) -> Result<&'static str> {
    if prepared {
        return Ok(generation_status(
            active,
            confirmed_root,
            None,
            None,
            address,
            true,
        ));
    }
    let selected = root(site)?
        .map(Tree::open)
        .transpose()?
        .map(|tree| tree.active())
        .transpose()?
        .flatten()
        .map(|id| id.to_string());
    let confirmed = match active {
        Some(generation) => Some(active_binding(conn, generation).await?.address()),
        None => None,
    };
    Ok(generation_status(
        active,
        confirmed_root,
        selected.as_deref(),
        confirmed.as_deref(),
        address,
        false,
    ))
}

/// Classify only the retained generation, selected root and exact public
/// binding. This is not a network-health or serving observation.
pub(crate) fn generation_status(
    active: Option<&str>,
    confirmed_root: Option<&str>,
    selected_root: Option<&str>,
    confirmed_address: Option<&str>,
    current_address: &str,
    prepared: bool,
) -> &'static str {
    if prepared {
        "recovery"
    } else if active.is_none() && confirmed_root.is_none() && selected_root.is_none() {
        "unpublished"
    } else if active.is_some()
        && confirmed_root.is_some()
        && confirmed_root == selected_root
        && confirmed_address == Some(current_address)
    {
        "confirmed"
    } else {
        "unknown"
    }
}

#[derive(schemars::JsonSchema, Debug, Serialize, db::FromRow)]
pub struct Pending {
    pub content_id: String,
    pub kind: String,
    pub active_revision: Option<String>,
    pub intended_revision: Option<String>,
    pub active_route: Option<String>,
    pub proposed_route: Option<String>,
    pub title: Option<String>,
}
#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct Review {
    pub intent_version: String,
    pub active_generation: Option<String>,
    pub serving_configured: bool,
    pub pointer_matches: bool,
    pub generation_status: &'static str,
    pub confirmed_public_address: Option<String>,
    pub public_address: String,
    pub prepared_operation: Option<String>,
    pub resume_operation: Option<Apply>,
    pub pending_count: i64,
    pub settings_pending: bool,
    pub intended_settings: Option<String>,
    pub active_settings: Option<String>,
    pub renderer_pending: bool,
    pub theme_pending: bool,
    pub intended_theme: Option<String>,
    pub active_theme: Option<String>,
    pub proposed_theme_name: String,
    pub previous_theme_name: String,
    pub theme_digest: String,
    pub intended_theme_id: Option<String>,
    pub proposed_theme_resources: theme_model::ExternalResources,
    pub origin_pending: bool,
    pub robots: settings::RobotsPlan,
    pub dependency_digest: String,
    pub proposed_settings: Settings,
    pub menu_checks: Vec<routing::MenuCheck>,
    pub previous_settings: Settings,
    pub affected_articles: Option<i64>,
    pub pending: Page<Pending>,
    pub focused_content: Option<Pending>,
}
struct ThemeChoice {
    theme_id: Option<String>,
    revision: Option<String>,
    source: Theme,
    digest: String,
    profile: Option<String>,
}
impl ThemeChoice {
    async fn load(conn: &db::Connection, site: Uuid) -> Result<Self> {
        Self::for_revision(conn, site, themes::intended(conn).await?).await
    }
    async fn for_revision(
        conn: &db::Connection,
        site: Uuid,
        revision: Option<String>,
    ) -> Result<Self> {
        let (theme_id, source) = themes::value_with_identity(conn, revision.as_deref()).await?;
        let digest = source.identity()?;
        let profile = theme_profile::identity(site, &source).await?;
        Ok(Self {
            theme_id,
            revision,
            source,
            digest,
            profile,
        })
    }
    fn dependency(&self, claims: &str) -> String {
        dependency_digest(
            claims,
            self.revision.as_deref(),
            &self.digest,
            self.profile.as_deref(),
        )
    }
}
fn dependency_digest(
    claims: &str,
    revision: Option<&str>,
    digest: &str,
    profile: Option<&str>,
) -> String {
    crate::digest::bytes(
        format!(
            "{claims}:{}:{}:{digest}:{}",
            render::identity(),
            revision.unwrap_or("builtin"),
            profile.unwrap_or("code-free")
        )
        .as_bytes(),
    )
}
/// The editor never reads a queued theme or settings revision to authorize one item.
pub async fn direct_review(
    actor: &Principal,
    site: Uuid,
    content: &str,
    revision: &str,
) -> Result<Preconditions> {
    let target = Direct::Content {
        content_id: identity(content)?,
        revision_id: identity(revision)?,
    };
    accounts::read_site(actor, site, SiteCapability::PublishContent, async |conn| {
        let s = state(conn).await?;
        let binding = settings::binding(site).await?;
        let claims =
            OriginClaims::load(laravel::config().section::<Topology>(), binding.origin()).await?;
        let theme = ThemeChoice::for_revision(conn, site, s.theme_revision).await?;
        Ok(Preconditions {
            expected_intent: s.intent_version.to_string(),
            expected_generation: s.active_generation,
            expected_dependencies: target.bind(&theme.dependency(&claims.identity()?)),
        })
    })
    .await
}
fn theme_id(value: &str) -> Result<Option<String>> {
    if value == "builtin" {
        Ok(None)
    } else {
        Ok(Some(identity(value)?))
    }
}

#[derive(schemars::JsonSchema, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preconditions {
    /// Copy the intent version string from the matching publication review.
    pub expected_intent: String,
    /// Copy the reviewed generation UUID, or null before the first activation.
    pub expected_generation: Option<String>,
    /// Copy the exact dependency digest from that same review.
    pub expected_dependencies: String,
}

#[derive(schemars::JsonSchema, Serialize)]
pub(crate) struct ThemeReview {
    conditions: Preconditions,
    name: String,
    digest: String,
    external_resources: theme_model::ExternalResources,
}

pub(crate) async fn theme_review(
    actor: &Principal,
    site: Uuid,
    revision: &str,
) -> Result<ThemeReview> {
    accounts::read_site(actor, site, SiteCapability::PublishTheme, async |conn| {
        let s = state(conn).await?;
        let binding = settings::binding(site).await?;
        let claims =
            OriginClaims::load(laravel::config().section::<Topology>(), binding.origin()).await?;
        let theme = ThemeChoice::for_revision(conn, site, theme_id(revision)?).await?;
        let target = Direct::Theme {
            theme_revision: revision.to_owned(),
        };
        let expected_dependencies = target.bind(&theme.dependency(&claims.identity()?));
        Ok(ThemeReview {
            conditions: Preconditions {
                expected_intent: s.intent_version.to_string(),
                expected_generation: s.active_generation,
                expected_dependencies,
            },
            name: theme.source.name,
            digest: theme.digest,
            external_resources: theme.source.external_resources,
        })
    })
    .await
}

pub(crate) async fn publish_one(
    actor: &Principal,
    site: Uuid,
    operation_id: String,
    conditions: Preconditions,
    content: Option<String>,
    revision: String,
) -> Result<Applied> {
    let direct = match content {
        Some(content_id) => Direct::Content {
            content_id,
            revision_id: revision,
        },
        None => Direct::Theme {
            theme_revision: revision,
        },
    };
    apply(
        actor,
        site,
        Apply {
            direct: Some(direct),
            ..Apply::batch(operation_id, conditions)
        },
    )
    .await
}

pub(crate) async fn receipt(
    actor: &Principal,
    site: Uuid,
    operation_id: &str,
    capability: SiteCapability,
) -> Result<Option<Applied>> {
    accounts::read_site(actor, site, capability, async |conn| {
        let Some(op) = operation(conn, &identity(operation_id)?).await? else {
            return Ok(None);
        };
        if op.actor_key != accounts::site_actor_key(actor) {
            return Ok(None);
        }
        let target: Option<Direct> = serde_json::from_value(op.delta["direct"].clone())?;
        let required = target
            .as_ref()
            .map_or(SiteCapability::Publish, Direct::capability);
        Ok((required == capability).then(|| outcome(&op)))
    })
    .await
}

pub async fn review(
    actor: &Principal,
    site: Uuid,
    after: Option<&str>,
    size: i64,
    focus: Option<&str>,
) -> Result<Review> {
    accounts::read_site(actor, site, SiteCapability::Publish, async |conn| {
    let s = state(conn).await?;
    let configured = root(site)?;
    let selected_root = configured
        .as_ref()
        .map(|path| Tree::open(path.clone()))
        .transpose()?
        .map(|tree| tree.active())
        .transpose()?
        .flatten();
    let pointer_matches = if configured.is_some() {
        selected_root == optional_id(s.root_id.clone())?
    } else {
        s.active_generation.is_none()
    };
    #[derive(db::FromRow)]
    struct Prepared {
        id: String,
        actor_key: String,
        expected_intent: i64,
        expected_generation: Option<String>,
        expected_dependencies: String,
        direct: Option<Value>,
    }
    let prepared: Option<Prepared> = conn.query(
        "SELECT id::text AS id,actor_key,expected_intent,expected_generation::text AS expected_generation,delta->>'expected_dependencies' AS expected_dependencies,delta->'direct' AS direct FROM publication_operations WHERE state='prepared'"
    ).select_one_as().await?;
    let prepared_operation = prepared.as_ref().map(|p| p.id.clone());
    let resume_operation = prepared
        .filter(|p| p.actor_key == accounts::site_actor_key(actor))
        .map(|p| -> Result<Apply> {Ok(Apply {
            direct:p.direct.map(serde_json::from_value).transpose()?,
            operation_id: p.id,
            expected_intent: p.expected_intent.to_string(),
            expected_generation: p.expected_generation,
            expected_dependencies: Some(p.expected_dependencies),
        })}).transpose()?;
    let pending_count = db::query!(conn, "SELECT count(*) FROM publication_content WHERE dirty")
        .scalar::<i64>()
        .await?
        .unwrap_or(0);
    let after = after.map(identity).transpose()?;
    let fetch = editorial::page_fetch(size)?;
    let rows:Vec<Pending>=db::query!(conn,"SELECT p.content_id::text AS content_id,p.kind,p.active_revision::text AS active_revision,p.intended_revision::text AS intended_revision,p.active_route,r.route AS proposed_route,r.title FROM publication_content p LEFT JOIN editorial_revisions r ON r.id=p.intended_revision WHERE p.dirty AND ({after}::uuid IS NULL OR p.content_id>{after}::uuid) ORDER BY p.content_id LIMIT {fetch}").select_as().await?;
    // Optional navigation context for an explicit editor selection. This is
    // the current recorded state, independent of the pending-list page.
    let focused_content = if let Some(content) = focus {
        let content = identity(content)?;
        db::query!(conn,"SELECT p.content_id::text AS content_id,p.kind,p.active_revision::text AS active_revision,p.intended_revision::text AS intended_revision,p.active_route,r.route AS proposed_route,r.title FROM publication_content p LEFT JOIN editorial_revisions r ON r.id=p.intended_revision WHERE p.content_id={content}::uuid").select_one_as().await?
    } else {
        None
    };
    let h = settings::heads(conn).await?;
    let binding = settings::binding(site).await?;
    let confirmed_address = match s.active_generation.as_deref() {
        Some(generation) => match active_binding(conn, generation).await {
            Ok(active) => Some(active.address()),
            Err(error) => {
                // The review remains available for diagnosis and recovery;
                // the generation must not be reported as confirmed.
                eprintln!(
                    "Publication binding observation failed: site={site} generation={generation} error={error}"
                );
                None
            }
        },
        None => None,
    };
    let selected_root_id = selected_root.map(|root| root.to_string());
    let generation_status = generation_status(
        s.active_generation.as_deref(),
        s.root_id.as_deref(),
        selected_root_id.as_deref(),
        confirmed_address.as_deref(),
        &binding.address(),
        prepared_operation.is_some(),
    );
    let claims =
        OriginClaims::load(laravel::config().section::<Topology>(), binding.origin()).await?;
    let current_settings = settings::value(conn, h.intended_revision.as_deref()).await?;
    let robots = settings::RobotsPlan::new(site, &binding, &claims, &current_settings);
    let identity = claims.identity()?;
    let origin_pending = s.claim_identity.as_deref() != Some(identity.as_str());
    let renderer_pending = s.renderer_digest.as_deref() != Some(render::identity().as_str());
    let previous_settings = settings::value(conn, s.settings_revision.as_deref()).await?;
    let selected_theme = ThemeChoice::load(conn, site).await?;
    let previous_theme = themes::value(conn, s.theme_revision.as_deref()).await?;
    let theme_changed =
        selected_theme.source.render_identity()? != previous_theme.render_identity()?;
    let affected_articles = if renderer_pending
        || theme_changed
        || current_settings.articles_differ(&previous_settings)
        || (selected_theme.source.custom_markup()
            && current_settings.public_context_differs(&previous_settings))
    {
        conn.query("SELECT count(*) FROM publication_content WHERE intended_revision IS NOT NULL")
            .scalar::<i64>()
            .await?
    } else {
        None
    };
    Ok(Review {
        dependency_digest: selected_theme.dependency(&identity),
        theme_pending: s.theme_revision != selected_theme.revision,
        intended_theme: selected_theme.revision,
        active_theme: s.theme_revision,
        proposed_theme_name: selected_theme.source.name,
        previous_theme_name: previous_theme.name,
        theme_digest: selected_theme.digest,
        intended_theme_id: selected_theme.theme_id,
        proposed_theme_resources: selected_theme.source.external_resources,
        affected_articles,
        menu_checks: routing::menu_checks(conn, site, &binding, &claims, &current_settings.navigation, pending_count > 0).await?,
        proposed_settings: current_settings,
        previous_settings,
        settings_pending: s.settings_revision != h.intended_revision,
        intended_settings: h.intended_revision,
        active_settings: s.settings_revision,
        renderer_pending,
        origin_pending,
        robots,
        intent_version: s.intent_version.to_string(),
        active_generation: s.active_generation,
        serving_configured: configured.is_some(),
        pointer_matches,
        generation_status,
        confirmed_public_address: confirmed_address,
        public_address: binding.address(),
        prepared_operation,
        resume_operation,
        pending_count,
        pending: editorial::page(rows, size, |r| &r.content_id),
        focused_content,
    })
    }).await
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub content_id: String,
    pub revision_id: Option<String>,
    pub expected_intent: String,
    pub expected_generation: Option<String>,
}
// Writers hold the site's mutation fence. A direct publish normally
// advances a clean selection to the new live revision. A later explicit
// selection of that same target owns the queue instead, even if it equals
// the pre-switch value. Never change a sibling or a terminal receipt.
async fn preserve_selection(tx: &mut db::Transaction<'_>, content: Option<&str>) -> Result<bool> {
    Ok(db::query!(
        tx,
        "UPDATE publication_operations
        SET delta=delta || jsonb_build_object('preserve_intent',true)
        WHERE state='prepared' AND delta->>'preserve_intent' IS NULL
          AND (({content}::text IS NULL AND delta->'direct'->>'theme_revision' IS NOT NULL)
               OR delta->'direct'->>'content_id'={content}::text)
        RETURNING true"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false))
}

pub async fn select(actor: &Principal, site: Uuid, selection: Selection) -> Result<i64> {
    select_many(actor, site, selection, Vec::new()).await
}

/// A single intent fence for the entire request. A later invalid target must
/// roll back earlier choices and any changes to prepared direct operations.
pub(crate) async fn select_many(
    actor: &Principal,
    site: Uuid,
    selection: Selection,
    additional: Vec<(String, Option<String>)>,
) -> Result<i64> {
    accounts::authorize_site(actor, site, SiteCapability::Publish).await?;
    let expected_intent = intent_version(&selection.expected_intent)?;
    let mut choices = BTreeMap::new();
    let first = (selection.content_id, selection.revision_id);
    for (id, revision) in std::iter::once(first).chain(additional) {
        let revision = revision.as_deref().map(identity).transpose()?;
        if choices.insert(identity(&id)?, revision).is_some() {
            return Err(editorial::invalid("duplicate_publication_selection"));
        }
    }
    let expected = selection
        .expected_generation
        .as_deref()
        .map(identity)
        .transpose()?;
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |conn, tx|{
        accounts::admit_site_mutation(actor,site,SiteCapability::Publish).await?;
        let s=state(conn).await?;
        if s.intent_version!=expected_intent||s.active_generation!=expected{return Err(conflict("publication_review_changed"));}
        let mut any_changed = false;
        for (content,revision) in choices {
            let kind=if let Some(revision)=&revision{
                let saved=editorial::exact_revision(conn,&content,Some(revision)).await?;
                if saved.trashed{return Err(conflict("content_trashed"));}
                Document::parse(saved.schema_version,&saved.document).map_err(|e|editorial::invalid(&e.to_string()))?;
                saved.kind
            }else{
                db::query!(tx,"SELECT kind FROM editorial_content WHERE id={content}::uuid").scalar::<String>().await?.ok_or_else(||laravel::abort(404))?
            };
            let bucket=&content[..2];
            db::query!(tx,"INSERT INTO publication_content(content_id,kind,bucket) VALUES({content}::uuid,{kind},{bucket}) ON CONFLICT(site_id,content_id) DO NOTHING").statement().await?;
            let changed=db::query!(tx,"UPDATE publication_content SET intended_revision={revision}::uuid WHERE content_id={content}::uuid AND intended_revision IS DISTINCT FROM {revision}::uuid RETURNING content_id::text").scalar::<String>().await?;
            let preserved = preserve_selection(tx,Some(&content)).await?;
            any_changed |= changed.is_some() || preserved;
        }
        if !any_changed{return Ok(s.intent_version);}
        db::query!(tx,"UPDATE publication_state SET intent_version=intent_version+1 WHERE site_id=public.achrix_current_site() RETURNING intent_version").scalar::<i64>().await?.ok_or_else(||Error::msg("Missing site publication state"))
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeSelect {
    pub revision_id: Option<String>,
    pub expected_intent: String,
    pub expected_generation: Option<String>,
}
pub async fn select_theme(actor: &Principal, site: Uuid, request: ThemeSelect) -> Result<String> {
    accounts::authorize_site(actor, site, SiteCapability::Publish).await?;
    let revision = request.revision_id.as_deref().map(identity).transpose()?;
    let conn = accounts::site_connection(site).await?;
    let (theme, settings) = conn
        .read(async |conn| {
            Ok((
                themes::value(conn, revision.as_deref()).await?,
                settings::value(
                    conn,
                    settings::heads(conn).await?.intended_revision.as_deref(),
                )
                .await?,
            ))
        })
        .await?;
    let binding = settings::binding(site).await?;
    let presentation = render::Presentation::new(
        &binding,
        &settings,
        revision.as_ref().map(|_| theme.clone()),
    )?;
    render::sample(&presentation)?;
    conn.transaction(async |conn, tx|{
        accounts::admit_site_mutation(actor,site,SiteCapability::Publish).await?;
        let current=state(conn).await?;
        if current.intent_version.to_string()!=request.expected_intent||current.active_generation!=request.expected_generation{
            return Err(conflict("publication_review_changed"));
        }
        theme_profile::identity(site,&theme).await?;
        let changed=db::query!(tx,"UPDATE theme_state SET intended_revision={revision}::uuid WHERE site_id=public.achrix_current_site() AND intended_revision IS DISTINCT FROM {revision}::uuid RETURNING true").scalar::<bool>().await?;
        let preserved = preserve_selection(tx,None).await?;
        if changed.is_none() && !preserved{return Ok(current.intent_version.to_string());}
        let next=db::query!(tx,"UPDATE publication_state SET intent_version=intent_version+1 WHERE site_id=public.achrix_current_site() RETURNING intent_version").scalar::<i64>().await?.ok_or_else(||Error::msg("Missing publication intent"))?;
        Ok(next.to_string())
    }).await
}

#[derive(Clone, Debug, Deserialize, Serialize, db::FromRow)]
struct Change {
    content_id: String,
    kind: String,
    revision_id: Option<String>,
    route: Option<String>,
    published_at: String,
    published_on: String,
    previous_page: Option<i32>,
    dirty: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize, db::FromRow, PartialEq, Eq)]
struct Route {
    route: String,
    owner_key: String,
    status: String,
    target: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, db::FromRow)]
struct Collection {
    kind: String,
    bucket: String,
    pages: i32,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Delta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_intent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    preserve_intent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct: Option<Direct>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    term_revisions: BTreeMap<String, String>,
    settings_revision: Option<String>,
    expected_dependencies: String,
    renderer_digest: String,
    theme_revision: Option<String>,
    theme_digest: String,
    theme_profile: Option<String>,
    origin: String,
    claim_identity: String,
    contents: Vec<Change>,
    // Keep an exact presentation snapshot, including across partial
    // publications while a newer variant profile is still being prepared.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    listings: BTreeMap<String, Entry>,
    routes: Vec<Route>,
    collections: Vec<Collection>,
    archive_memberships: Vec<ArchiveMembership>,
    /// A binding move replaces the live route index, not its history. Keep
    /// the exact prior index in this generation's durable operation delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced_routes: Option<Vec<Route>>,
    /// The actual reviewed destination addresses travel with the existing
    /// operation receipt, not a separate transfer-state journal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transfer_target: Option<transfer::TransferBindings>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct ArchiveMembership {
    content_id: String,
    page: i32,
}
#[derive(Debug, Default)]
struct ProjectionWork {
    articles: usize,
    collections: usize,
    latest_rows: usize,
    archive_rows: usize,
    sitemap_rows: usize,
    route_checks: usize,
    media_references: usize,
    media_sources: usize,
}
#[derive(Debug, db::FromRow)]
struct Operation {
    id: String,
    actor_key: String,
    expected_intent: i64,
    expected_generation: Option<String>,
    expected_dependencies: Option<String>,
    generation: Option<String>,
    root_id: Option<String>,
    state: String,
    delta: Value,
}
async fn operation(conn: &db::Connection, id: &str) -> Result<Option<Operation>> {
    db::query!(conn,"SELECT o.id::text AS id,o.actor_key,o.expected_intent,o.expected_generation::text AS expected_generation,o.delta->>'expected_dependencies' AS expected_dependencies,o.generation::text AS generation,g.root_id::text AS root_id,o.state,o.delta FROM publication_operations o LEFT JOIN publication_generations g ON g.id=o.generation WHERE o.id={id}::uuid").select_one_as().await
}
#[derive(schemars::JsonSchema, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Apply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct: Option<Direct>,
    pub operation_id: String,
    pub expected_intent: String,
    pub expected_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_dependencies: Option<String>,
}
impl Apply {
    pub(crate) fn batch(operation_id: String, conditions: Preconditions) -> Self {
        Self {
            direct: None,
            operation_id,
            expected_intent: conditions.expected_intent,
            expected_generation: conditions.expected_generation,
            expected_dependencies: Some(conditions.expected_dependencies),
        }
    }
}
#[derive(schemars::JsonSchema, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rejection {
    RouteAlreadyOwned,
}

fn plan_rejection(error: &Error) -> Option<Rejection> {
    // Never forward arbitrary error details from a failed plan.
    (error.status().as_u16() == 409 && error.to_string() == "publication_route_already_owned")
        .then_some(Rejection::RouteAlreadyOwned)
}

#[derive(schemars::JsonSchema, Debug, Deserialize, Serialize)]
pub struct BatchItem {
    pub content_id: String,
    /// The exact activated revision, or null on withdrawal.
    pub revision_id: Option<String>,
    /// The mounted URL at activation, or null on withdrawal.
    pub public_url: Option<String>,
}

#[derive(schemars::JsonSchema, Debug, Deserialize, Serialize)]
pub struct Applied {
    /// Content changes at this confirmed batch activation. Empty before
    /// confirmation, on unsuccessful operations and on single-target publishes.
    pub batch_items: Vec<BatchItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<Rejection>,
    /// Canonical URL at this confirmed single-content activation. Replays
    /// return the original URL even if a later generation moved the item.
    pub public_url: Option<String>,
    pub operation_id: String,
    pub generation: Option<String>,
    pub state: String,
}
#[derive(schemars::JsonSchema, Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged, deny_unknown_fields)]
enum Direct {
    Taxonomy {
        taxonomy_digest: String,
    },
    Content {
        content_id: String,
        revision_id: String,
    },
    Theme {
        theme_revision: String,
    },
}
impl Direct {
    fn capability(&self) -> SiteCapability {
        match self {
            Self::Content { .. } => SiteCapability::PublishContent,
            Self::Theme { .. } => SiteCapability::PublishTheme,
            Self::Taxonomy { .. } => SiteCapability::TaxonomyPublish,
        }
    }
    fn bind(&self, dependencies: &str) -> String {
        let target = match self {
            Self::Content {
                content_id,
                revision_id,
            } => format!("direct:{content_id}:{revision_id}"),
            Self::Theme { theme_revision } => format!("theme:{theme_revision}"),
            Self::Taxonomy { taxonomy_digest } => format!("taxonomy:{taxonomy_digest}"),
        };
        crate::digest::bytes(format!("{target}:{dependencies}").as_bytes())
    }
    async fn changed(target: Option<&Self>, conn: &db::Connection) -> Result<bool> {
        match target {
            None => Ok(false),
            Some(t) => Ok(!t.current(conn).await?),
        }
    }
    async fn current(&self, conn: &db::Connection) -> Result<bool> {
        if let Self::Taxonomy { taxonomy_digest } = self {
            return terms::current(conn, taxonomy_digest).await;
        }
        let Self::Content {
            content_id: content,
            revision_id: revision,
        } = self
        else {
            // Theme revisions are immutable. Their exact digest, runtime
            // profile and current generation are verified during activation.
            return Ok(true);
        };
        // An explicitly queued withdrawal or a different revision of this
        // item must not be silently replaced by a direct publish.
        Ok(db::query!(
            conn,
            "SELECT EXISTS(SELECT 1 FROM editorial_content e
            LEFT JOIN publication_content p ON p.content_id=e.id
            WHERE NOT e.trashed AND e.id={content}::uuid AND e.head_revision={revision}::uuid
            AND p.active_revision IS DISTINCT FROM {revision}::uuid
            AND (p.dirty IS NOT TRUE OR p.intended_revision={revision}::uuid))"
        )
        .scalar::<bool>()
        .await?
        .unwrap_or(false))
    }
}
// The delta contains the public origin and already-mounted canonical paths.
// Never infer a historical URL from a current site binding or editorial head.
fn confirmed_content_url(op: &Operation) -> Option<String> {
    if op.state != "confirmed" || op.generation.is_none() {
        return None;
    }
    let direct = &op.delta["direct"];
    let content = direct["content_id"].as_str()?;
    let revision = direct["revision_id"].as_str()?;
    let published = op.delta["contents"]
        .as_array()?
        .iter()
        .find(|change| change["content_id"] == content && change["revision_id"] == revision)?;
    let origin = op.delta["origin"].as_str()?;
    let route = published["route"].as_str()?;
    Some(format!("{origin}{route}"))
}
fn confirmed_batch_items(op: &Operation) -> Vec<BatchItem> {
    if op.state != "confirmed"
        || op.generation.is_none()
        || !op.delta["direct"].is_null()
        || !op.delta["transfer_target"].is_null()
        || !op.delta["replaced_routes"].is_null()
    {
        return Vec::new();
    }
    let Some(origin) = op.delta["origin"].as_str() else {
        return Vec::new();
    };
    op.delta["contents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|change| {
            let revision_id = change["revision_id"].as_str().map(str::to_owned);
            let public_url = if revision_id.is_some() {
                Some(format!("{origin}{}", change["route"].as_str()?))
            } else {
                None
            };
            Some(BatchItem {
                content_id: change["content_id"].as_str()?.to_owned(),
                revision_id,
                public_url,
            })
        })
        .collect()
}

fn outcome(op: &Operation) -> Applied {
    Applied {
        batch_items: confirmed_batch_items(op),
        rejection: if op.state == "not_started" {
            serde_json::from_value(op.delta["rejection"].clone()).ok()
        } else {
            None
        },
        public_url: confirmed_content_url(op),
        operation_id: op.id.clone(),
        generation: op.generation.clone(),
        state: op.state.clone(),
    }
}

// Check the public claim at the exact effective route, including a deeper
// site's binding or management address. Ownership isn't a guessed prefix.
fn verify_route(site: Uuid, claims: &OriginClaims, path: &str) -> Result<()> {
    let public = claims.resolve(path, Channel::Public)?;
    let management = claims.resolve(path, Channel::Management)?;
    if public.is_none_or(|r| r.scope != Scope::Site(site))
        || management.is_some_and(|r| r.binding.is_address_path(path).unwrap_or(true))
    {
        return Err(conflict("publication_route_binding_conflict"));
    }
    Ok(())
}
const SITEMAP_PATH: &str = "/sitemap.xml";

const COLLECTION_BUCKET: &str = "collections";
fn sitemap_path(binding: &Binding, bucket: &str, page: impl std::fmt::Display) -> String {
    path_at(binding, &format!("{}/{bucket}/{page}.xml", super::SITEMAPS))
}

/// A new binding must preserve the ability to publish the built-in profile
/// even if no generation has been created. Check each route independently.
pub(crate) fn verify_required_routes(
    site: Uuid,
    binding: &Binding,
    previous: Option<&OriginClaims>,
    claims: &OriginClaims,
) -> Result<()> {
    let mut paths = vec![
        path_at(binding, "/"),
        path_at(binding, SITEMAP_PATH),
        sitemap_path(binding, COLLECTION_BUCKET, 1),
    ];
    paths.extend(
        [super::ARCHIVES, super::MEDIA, super::THEME, super::SITEMAPS]
            .map(|root| path_at(binding, root)),
    );
    let theme = theme_model::Theme::builtin();
    let assets = render::asset_base(binding, &theme)?;
    paths.push(assets.join(typography::NAME.as_str())?.path().to_owned());
    let css = theme.stylesheet()?;
    for (name, source) in [
        ("site.css", css.as_ref()),
        ("site.js", theme.sources.javascript.as_str()),
    ] {
        if !source.trim().is_empty() {
            paths.push(assets.join(name)?.path().to_owned());
        }
    }
    for path in paths {
        if previous.is_none_or(|old| verify_route(site, old, &path).is_ok()) {
            verify_route(site, claims, &path)?;
        }
    }
    Ok(())
}
fn path_at(binding: &Binding, local: &str) -> String {
    if binding.base_path() == "/" {
        local.to_owned()
    } else {
        format!("{}{local}", binding.base_path())
    }
}
fn absolute(binding: &Binding, path: &str) -> String {
    format!("{}{path}", binding.origin())
}
fn representation_route(
    binding: &Binding,
    reference: &MediaRef,
    digest: &str,
    format: &str,
) -> String {
    path_at(
        binding,
        &format!(
            "{}/{}/{}.{}",
            super::MEDIA,
            reference.source_revision,
            digest,
            format
        ),
    )
}
fn entry(
    revision: &Revision,
    change: &Change,
    document: &Document,
    terms: Vec<render::CardTerm>,
    thumbnail: Option<crate::editorial::document::picture::Thumbnail>,
) -> Entry {
    let word_count = document.search_text().split_whitespace().count();
    Entry {
        thumbnail,
        terms,
        word_count,
        reading_minutes: word_count.div_ceil(200),
        byline: document.byline(),
        content_id: change.content_id.clone(),
        revision_id: revision.revision_id.clone(),
        title: revision.title.clone(),
        description: revision.description.clone(),
        route: change.route.clone().expect("selected route"),
        kind: change.kind.clone(),
        published_at: change.published_at.clone(),
        published_on: change.published_on.clone(),
        modified_at: revision.created_at.clone(),
    }
}
#[derive(db::FromRow)]
struct RetainedEntry {
    #[db(json)]
    listing: Entry,
    archive_page: Option<i32>,
}
impl From<RetainedEntry> for Entry {
    fn from(v: RetainedEntry) -> Self {
        v.listing
    }
}
struct Plan<'a> {
    conn: &'a db::Connection,
    site: Uuid,
    binding: Binding,
    presentation: render::Presentation,
    refresh_archives: bool,
    refresh_home: bool,
    preview_path: Option<&'a str>,
    claims: OriginClaims,
    base: Option<Uuid>,
    tree: &'a Tree,
    artifacts: BTreeMap<String, Artifact>,
    routes: BTreeMap<String, Route>,
    work: ProjectionWork,
}
impl Plan<'_> {
    fn image(&mut self, reference: &MediaRef, set: media::ImageSet) -> Result<Picture> {
        let mut publish = |repr: media::Representation| -> Result<Candidate> {
            if repr.width <= 0 || repr.height <= 0 {
                return Err(Error::msg("Invalid retained image dimensions"));
            }
            let path = representation_route(&self.binding, reference, &repr.digest, repr.format);
            let url = absolute(&self.binding, &path);
            self.add(
                path,
                format!("media:{}", reference.source_revision),
                Artifact::Image {
                    path: repr.path,
                    format: repr.format,
                    digest: repr.digest,
                    bytes: repr.byte_count,
                },
            )?;
            Ok(Candidate {
                url,
                mime: repr.mime.into(),
                width: repr.width,
                height: repr.height,
            })
        };
        let fallback = publish(set.fallback)?;
        let mut variants = set
            .variants
            .into_iter()
            .map(publish)
            .collect::<Result<Vec<_>>>()?;
        variants.sort_by(|a, b| (&a.mime, a.width, &a.url).cmp(&(&b.mime, b.width, &b.url)));
        Ok(Picture { fallback, variants })
    }

    // Only a full renderer rebuild replaces all live consumers at once.
    // Until then a retained article or collection may need an older width.
    async fn prune_variants(&mut self) -> Result<()> {
        let previous:Vec<Route>=self.conn.query("SELECT route,owner_key,status,target FROM publication_routes WHERE owner_key LIKE 'media:%' AND status='active'").select_as().await?;
        for route in previous {
            if !self.routes.contains_key(&route.route) {
                self.add(route.route, route.owner_key, Artifact::Gone)?;
            }
        }
        Ok(())
    }

    async fn project_theme_assets(
        &mut self,
        selection: &PresentationSelection,
        rebuilding: bool,
    ) -> Result<()> {
        let theme = &selection.theme.source;
        let namespace = theme.asset_identity()?;
        let owner = format!("theme:{namespace}");
        let asset_base = self.presentation.asset_base.clone();
        let mut paths = BTreeSet::new();
        let css = theme.stylesheet()?;
        for (filename, source, artifact) in [
            (
                "site.css",
                css.as_ref(),
                Artifact::Css(css.as_bytes().to_vec()),
            ),
            (
                "site.js",
                theme.sources.javascript.as_str(),
                Artifact::Javascript(theme.sources.javascript.as_bytes().to_vec()),
            ),
        ] {
            if !source.trim().is_empty() {
                let path = asset_base.join(filename)?.path().to_owned();
                paths.insert(path.clone());
                self.add(path, owner.clone(), artifact)?;
            }
        }
        let font = asset_base
            .join(typography::NAME.as_str())?
            .path()
            .to_owned();
        paths.insert(font.clone());
        self.add(
            font,
            owner.clone(),
            Artifact::Woff2(typography::FONT.to_vec()),
        )?;
        for (path, asset) in &theme.assets {
            let path = url::Url::parse(&theme_model::asset_url(&asset_base, path)?)?
                .path()
                .to_owned();
            paths.insert(path.clone());
            let file = themes::asset_file(self.site, asset)?;
            let policy = if asset.kind == theme_model::AssetKind::Svg {
                let svg = std::fs::read_to_string(&file)?;
                Some(render::svg_policy(&svg, theme, false, true)?)
            } else {
                None
            };
            self.add(
                path,
                owner.clone(),
                Artifact::ThemeAsset {
                    path: file,
                    policy,
                    kind: asset.kind,
                    digest: asset.digest.clone(),
                    bytes: asset.byte_count,
                },
            )?;
        }
        if !rebuilding {
            let old_owner = format!("theme:{}", selection.previous_theme.asset_identity()?);
            let previous:Vec<Route>=db::query!(self.conn,"SELECT route,owner_key,status,target FROM publication_routes WHERE owner_key={old_owner} AND status='active'").select_as().await?;
            for route in previous {
                if !paths.contains(&route.route) {
                    self.add(route.route, route.owner_key, Artifact::Gone)?;
                }
            }
        }
        Ok(())
    }

    fn retained_html(&self, path: &str) -> bool {
        self.base
            .and_then(|root| self.tree.artifact_path(root, path, "html").ok())
            .is_some_and(|file| file.is_file())
    }
    async fn validate_routes(&mut self) -> Result<()> {
        let requested = serde_json::to_value(self.routes.keys().collect::<Vec<_>>())?;
        let existing:Vec<Route>=db::query!(self.conn,"SELECT r.route,r.owner_key,r.status,r.target FROM jsonb_array_elements_text({requested}::jsonb) AS paths(path) CROSS JOIN LATERAL (SELECT r.* FROM publication_routes r WHERE r.route=paths.path OFFSET 0) r").select_as().await?;
        self.work.route_checks = self.routes.len();
        for route in existing {
            let proposed = self
                .routes
                .get(&route.route)
                .ok_or_else(|| Error::msg("Unexpected retained route"))?;
            if proposed.owner_key != route.owner_key {
                return Err(conflict("publication_route_already_owned"));
            }
            if proposed == &route {
                self.routes.remove(&route.route);
            }
        }
        Ok(())
    }
    fn add(&mut self, path: String, owner: String, artifact: Artifact) -> Result<()> {
        if path == "/robots.txt" && owner != "generated:robots" {
            return Err(conflict("publication_origin_robots_owner"));
        }
        verify_route(self.site, &self.claims, &path)?;
        self.record(path, owner, artifact)
    }
    fn record(&mut self, path: String, owner: String, artifact: Artifact) -> Result<()> {
        if self.routes.get(&path).is_some_and(|r| r.owner_key != owner) {
            return Err(conflict("publication_route_already_owned"));
        }
        let (status, target) = match &artifact {
            Artifact::Gone => ("gone", None),
            Artifact::Redirect(url) => ("redirect", Some(url.clone())),
            _ => ("active", None),
        };
        let route = Route {
            route: path.clone(),
            owner_key: owner,
            status: status.into(),
            target,
        };
        // Avoid rewriting an unchanged projection or retained representation.
        let unchanged = if let Some(base) = self.base {
            match self.tree.retained_artifact(base, &path) {
                Ok(RetainedArtifact::Gone) => matches!(&artifact, Artifact::Gone),
                Ok(RetainedArtifact::Redirect(target)) => {
                    matches!(&artifact, Artifact::Redirect(value) if *value == target)
                }
                Ok(RetainedArtifact::Body {
                    path: file,
                    suffix,
                    policy,
                }) if suffix == artifact.suffix()? => match &artifact {
                    Artifact::Html(v)
                    | Artifact::Xml(v)
                    | Artifact::Text(v)
                    | Artifact::Css(v)
                    | Artifact::Woff2(v)
                    | Artifact::Javascript(v) => std::fs::read(file).is_ok_and(|b| b == *v),
                    Artifact::Image { format: "svg", .. } => {
                        file.is_file() && policy.as_deref() == Some(crate::media::SVG_POLICY)
                    }
                    Artifact::Image { .. } => file.is_file(),
                    Artifact::ThemeAsset {
                        policy: expected, ..
                    } => file.is_file() && *expected == policy,
                    _ => false,
                },
                _ => false,
            }
        } else {
            false
        };
        if !unchanged {
            self.artifacts.insert(path.clone(), artifact);
        }
        self.routes.insert(path, route);
        Ok(())
    }
}

struct PresentationSelection {
    publish_terms: bool,
    revision: Option<String>,
    prior: Settings,
    refresh_renderer: bool,
    refresh_assets: bool,
    theme: ThemeChoice,
    previous_theme: Theme,
    expected_dependencies: String,
}
struct Reprojection {
    previous: Binding,
    binding: Binding,
    claims: OriginClaims,
}

async fn resolve_projection(
    site: Uuid,
    reprojection: Option<Reprojection>,
) -> Result<(Binding, OriginClaims, Option<Binding>)> {
    let (binding, claims, previous_binding) = match reprojection {
        Some(target) => (target.binding, target.claims, Some(target.previous)),
        None => {
            let binding = catalog::find(&site.to_string())
                .await?
                .filter(|s| s.enabled)
                .ok_or_else(|| laravel::abort(404))?
                .public_binding()?;
            let claims =
                OriginClaims::load(laravel::config().section::<Topology>(), binding.origin())
                    .await?;
            (binding, claims, None)
        }
    };
    Ok((binding, claims, previous_binding))
}

async fn plan(
    conn: &db::Connection,
    site: Uuid,
    tree: &Tree,
    base: Option<Uuid>,
    mut changes: Vec<Change>,
    selection: PresentationSelection,
    reprojection: Option<Reprojection>,
) -> Result<(Delta, BTreeMap<String, Artifact>, ProjectionWork)> {
    let (binding, claims, previous_binding) = resolve_projection(site, reprojection).await?;
    let rebuilding = previous_binding.is_some();
    let claim_identity = claims.identity()?;
    let settings = settings::value(conn, selection.revision.as_deref()).await?;
    let refresh_archives = selection.refresh_renderer || settings.archives_differ(&selection.prior);
    let refresh_home = refresh_archives || settings.description != selection.prior.description;
    let presentation = render::Presentation::new(
        &binding,
        &settings,
        selection
            .theme
            .revision
            .as_ref()
            .map(|_| selection.theme.source.clone()),
    )?;
    let robots = settings::RobotsPlan::new(site, &binding, &claims, &settings);
    let mut plan = Plan {
        conn,
        site,
        binding: binding.clone(),
        presentation,
        refresh_archives,
        refresh_home,
        preview_path: None,
        claims,
        base,
        tree,
        artifacts: BTreeMap::new(),
        routes: BTreeMap::new(),
        work: ProjectionWork::default(),
    };
    if selection.refresh_assets || base.is_none() {
        plan.project_theme_assets(&selection, rebuilding).await?;
    }
    let mut terms =
        terms::Projection::prepare(&plan, &settings, selection.publish_terms, &mut changes).await?;
    let related = sections::related_count(&plan);
    let retained_cards = if let Some(count) = related {
        sections::expand(&plan, &terms, &mut changes, count).await?
    } else {
        Default::default()
    };
    if !retained_cards.is_empty() {
        terms = terms::Projection::prepare(&plan, &settings, selection.publish_terms, &mut changes)
            .await?;
    }
    let dirty_ids = changes
        .iter()
        .filter(|c| c.dirty)
        .map(|c| c.content_id.clone())
        .collect::<BTreeSet<_>>();
    let ids = serde_json::to_value(&dirty_ids)?;
    let mut entries = Vec::new();
    // A transfer rebuilds history from the complete retained route set
    // below. Only incremental publication needs the prior dirty owners.
    let mut prior_media = terms.removed_images.clone();
    prior_media.extend(selection.prior.identity_images().cloned());
    let mut by_owner = BTreeMap::<String, Vec<String>>::new();
    if !rebuilding && !dirty_ids.is_empty() {
        // Preserve indexed lateral lookups. Drain each result directly into
        // its final index before executing the next query.
        let media = db::query!(conn,"SELECT DISTINCT m.media_id::text AS media_id,m.source_id::text AS source_revision FROM jsonb_array_elements_text({ids}::jsonb) AS changed(id) CROSS JOIN LATERAL (SELECT p.active_revision FROM publication_content p WHERE p.content_id=changed.id::uuid OFFSET 0) p CROSS JOIN LATERAL (SELECT m.media_id,m.source_id FROM editorial_revision_media m WHERE m.revision_id=p.active_revision OFFSET 0) m").select().await?;
        for row in media {
            prior_media.insert(MediaRef {
                media_id: row.try_get("media_id")?,
                source_revision: row.try_get("source_revision")?,
            });
        }
        let routes = db::query!(conn,"SELECT r.route,r.owner_key FROM jsonb_array_elements_text({ids}::jsonb) AS changed(id) CROSS JOIN LATERAL (SELECT route,owner_key FROM publication_routes WHERE owner_key='content:'||changed.id OFFSET 0) r ORDER BY r.route").select().await?;
        for row in routes {
            by_owner
                .entry(row.try_get("owner_key")?)
                .or_default()
                .push(row.try_get("route")?);
        }
    }
    let mut wanted_media = BTreeMap::new();
    let selected = serde_json::to_value(
        changes
            .iter()
            .filter(|c| c.revision_id.is_some())
            .map(|c| serde_json::json!({"content_id":c.content_id,"revision_id":c.revision_id}))
            .collect::<Vec<_>>(),
    )?;
    // Read the exact selected reference index, resolve each immutable source
    // in one owning metadata query, then stream the selected documents. No
    // per-article database round trip or corpus-sized document JSON buffer.
    let indexed=db::query!(conn,"SELECT m.revision_id::text AS revision_id,m.media_id::text AS media_id,m.source_id::text AS source_revision
        FROM jsonb_to_recordset({selected}::jsonb) AS wanted(content_id uuid,revision_id uuid)
        CROSS JOIN LATERAL (SELECT m.* FROM editorial_revision_media m WHERE m.revision_id=wanted.revision_id OFFSET 0) m").select().await?;
    let mut by_revision = BTreeMap::<String, BTreeSet<MediaRef>>::new();
    let mut references = terms.images();
    for row in indexed {
        let reference = MediaRef {
            media_id: row.try_get("media_id")?,
            source_revision: row.try_get("source_revision")?,
        };
        references.insert(reference.clone());
        by_revision
            .entry(row.try_get("revision_id")?)
            .or_default()
            .insert(reference);
    }
    // A shared identity/term/article source must resolve to one snapshot even
    // if preparation finishes during publication. Keep routes used by any slot.
    let representations =
        media::publication_images(conn, site, references, settings.identity_images().cloned())
            .await?;
    for (reference, set) in representations {
        prior_media.remove(&reference);
        let picture = plan.image(&reference, set)?;
        wanted_media.insert(reference, picture);
    }
    plan.work.media_sources = wanted_media.len();
    plan.presentation.resolve_identity(|_, image| {
        wanted_media
            .get(image)
            .map(|picture| picture.fallback.url.clone())
            .ok_or_else(|| editorial::invalid("media_representation_unavailable"))
    })?;
    let mut discovery =
        discovery::Projection::new(&plan, &settings, rebuilding || selection.refresh_renderer)?;
    let peers = if let Some(count) = related {
        sections::peers(
            &plan,
            &terms,
            &changes,
            &retained_cards,
            &wanted_media,
            count,
        )
        .await?
    } else {
        Default::default()
    };
    let mut selected_changes = changes.iter_mut().filter(|c| c.revision_id.is_some());
    editorial::revision_query(conn, &selected)
        .each_as(|revision: Revision| {
            let result = (|| -> Result<()> {
                let change = selected_changes
                    .next()
                    .ok_or_else(|| Error::msg("Unexpected selected publication revision"))?;
                if revision.content_id != change.content_id
                    || Some(&revision.revision_id) != change.revision_id.as_ref()
                    || revision.kind != change.kind
                {
                    return Err(Error::msg(
                        "Selected publication revision set differs from intent",
                    ));
                }
                let canonical = editorial::canonical_at(&binding, &revision.route)?;
                change.route = Some(canonical.path().into());
                let document = Document::parse(revision.schema_version, &revision.document)
                    .map_err(|err| editorial::invalid(&err.to_string()))?;
                if document.references()
                    != &by_revision
                        .remove(&revision.revision_id)
                        .unwrap_or_default()
                {
                    return Err(Error::msg(
                        "Document Media references differ from retained revision index",
                    ));
                }
                plan.work.media_references += document.references().len();
                // Re-rendering a related list does not select a newer featured
                // representation for its otherwise unchanged owner.
                let retained = retained_cards.get(&change.content_id);
                let (mut body, thumbnail) = document
                    .render_public(
                        &canonical,
                        &wanted_media,
                        plan.presentation.custom_layout(),
                        retained.and_then(|e| e.thumbnail.as_ref()),
                    )
                    .map_err(|err| editorial::invalid(&err.to_string()))?;
                let e = if let Some(card) = retained {
                    card.clone()
                } else {
                    entry(
                        &revision,
                        change,
                        &document,
                        terms.card_terms(&binding, &revision.revision_id)?,
                        thumbnail,
                    )
                };
                plan.presentation.sections = peers.related(&plan.presentation.theme.theme, &e);
                terms.decorate(
                    &binding,
                    &revision.revision_id,
                    render::labels(&revision.language),
                    &mut body,
                )?;
                plan.work.articles += 1;
                let html = render::article(&revision, &e, &canonical, body, &plan.presentation)?;
                discovery.update(
                    &plan,
                    &e.content_id,
                    Some(discovery::Row::new(&e, &document, &canonical, &html)?),
                )?;
                plan.add(
                    e.route.clone(),
                    format!("content:{}", change.content_id),
                    Artifact::Html(html),
                )?;
                entries.push(e);
                Ok(())
            })();
            std::future::ready(result)
        })
        .await?;
    drop(selected);
    if selected_changes.next().is_some() || !by_revision.is_empty() {
        return Err(Error::msg(
            "Incomplete selected publication revision or Media index set",
        ));
    }
    for change in changes.iter().filter(|c| c.dirty) {
        let id = &change.content_id;
        let owner = format!("content:{id}");
        if change.revision_id.is_none() {
            discovery.update(&plan, id, None)?;
        }
        for route in by_owner.remove(&owner).into_iter().flatten() {
            if change.route.as_ref() == Some(&route) {
                continue;
            }
            let artifact = if let Some(path) = &change.route {
                Artifact::Redirect(absolute(&binding, path))
            } else {
                Artifact::Gone
            };
            plan.add(route, owner.clone(), artifact)?;
        }
    }
    // One reverse-dependency check for the entire removed-reference set.
    // A source remains public while any unchanged active revision uses it.
    if selection.refresh_renderer && !rebuilding {
        plan.prune_variants().await?;
    } else if !prior_media.is_empty() {
        let use_heads = selection.publish_terms;
        let removed = serde_json::to_value(prior_media)?;
        let routes:Vec<Route>=db::query!(conn,r#"SELECT r.route,r.owner_key,r.status,r.target
            FROM jsonb_to_recordset({removed}::jsonb) AS removed("mediaId" uuid,"sourceRevision" uuid)
            JOIN publication_routes r ON r.owner_key='media:'||removed."sourceRevision"::text AND r.status='active'
            WHERE NOT EXISTS (
                SELECT 1 FROM taxonomy_terms t JOIN taxonomy_revisions tr ON tr.id=CASE WHEN {use_heads} THEN t.head_revision ELSE t.active_revision END
                WHERE NOT tr.retired AND tr.image_id=removed."mediaId" AND tr.image_revision=removed."sourceRevision"
            ) AND NOT EXISTS(
                SELECT 1 FROM editorial_revision_media m JOIN publication_content p ON p.active_revision=m.revision_id
                WHERE m.media_id=removed."mediaId" AND m.source_id=removed."sourceRevision"
                AND p.content_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))
            )"#).select_as().await?;
        for route in routes {
            plan.add(route.route, route.owner_key, Artifact::Gone)?;
        }
    }
    let projected_ids =
        serde_json::to_value(changes.iter().map(|c| &c.content_id).collect::<Vec<_>>())?;
    let listings = entries
        .iter()
        .map(|e| (e.content_id.clone(), e.clone()))
        .collect();
    // Only collection membership potentially changed by this operation is
    // queried. Latest-post projection uses the existing ordered partial index.
    let previous_latest = latest_entries(conn, &serde_json::json!([]), 10).await?;
    let retained = if changes
        .iter()
        .any(|change| crate::editorial::kind::archived(&change.kind))
    {
        let retained = latest_entries(conn, &projected_ids, 10).await?;
        plan.work.latest_rows += retained.len();
        retained
    } else {
        previous_latest.clone()
    };
    plan.work.latest_rows += previous_latest.len();
    let latest = latest_posts(retained, &entries);
    // Stable sitemap partitions avoid a scan of all published documents on
    // an ordinary local edit. Each XML document honors sitemap protocol size
    // and entry boundaries, not a product/content-count restriction.
    let mut collections = BTreeMap::<(String, String), Collection>::new();
    let all_terms = plan.refresh_archives || plan.base.is_none() || selection.publish_terms;
    let touched = serde_json::to_value(&terms.affected)?;
    let retained_collections: Vec<Collection> = db::query!(conn,"SELECT kind,bucket,pages
        FROM publication_collections WHERE kind IN ('sitemap','archive') OR ({all_terms} AND kind='taxonomy')
        UNION ALL SELECT c.kind,c.bucket,c.pages FROM jsonb_array_elements_text({touched}::jsonb) i
        JOIN publication_collections c ON c.kind='taxonomy' AND c.bucket=i.value WHERE NOT {all_terms}")
        .select_as().await?;
    for c in retained_collections {
        collections.insert((c.kind.clone(), c.bucket.clone()), c);
    }
    let previous_collections = collections.clone();
    let mut updated = Vec::new();
    let archive_memberships = archives(
        &mut plan,
        &changes,
        &entries,
        &mut collections,
        &mut updated,
    )
    .await?;
    terms
        .archives(
            &mut plan,
            &entries,
            &projected_ids,
            &wanted_media,
            &mut collections,
            &mut updated,
        )
        .await?;
    drop(wanted_media);
    plan.presentation.sections = sections::home(&plan, &entries, &projected_ids).await?;
    changes.retain(|c| c.dirty);
    entries.retain(|e| dirty_ids.contains(&e.content_id));
    discovery.finish(
        &mut plan,
        &settings,
        &latest,
        &mut collections,
        &mut updated,
    )?;
    // Home and numbered archive pages are canonical public documents too.
    // Their membership changes only with archive page identities; do not
    // invent article-like modification dates for collection pages.
    let collection_bucket = COLLECTION_BUCKET;
    let old_archives = archive_page_counts(&previous_collections);
    let new_archives = archive_page_counts(&collections);
    if rebuilding
        || settings.discovery.noindex != selection.prior.discovery.noindex
        || old_archives != new_archives
        || !collections.contains_key(&("sitemap".into(), collection_bucket.into()))
    {
        let mut paths = vec![path_at(&binding, "/")];
        for (month, pages) in new_archives {
            for number in 1..=pages {
                paths.push(collections::archive_path(&binding, month, number));
            }
        }
        let xml = if settings.discovery.noindex {
            Vec::new()
        } else {
            sitemap_pages(&binding, paths.iter().map(|p| (p.as_str(), None)))?
        };
        update_sitemap_partition(
            &mut plan,
            &mut collections,
            &mut updated,
            collection_bucket,
            xml,
        )?;
    }
    let mut index = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">",
    );
    for collection in collections.values().filter(|c| c.kind == "sitemap") {
        for i in 1..=collection.pages {
            let url = absolute(&binding, &sitemap_path(&binding, &collection.bucket, i));
            index.push_str(&format!("<sitemap><loc>{}</loc></sitemap>", escape(&url)));
        }
    }
    index.push_str("</sitemapindex>");
    plan.add(
        path_at(&binding, SITEMAP_PATH),
        "generated:sitemap".into(),
        if settings.discovery.noindex {
            Artifact::Gone
        } else {
            Artifact::Xml(index.into_bytes())
        },
    )?;
    let home_path = path_at(&binding, "/");
    let navigation = archive_navigation(&binding, &collections, plan.presentation.labels());
    if plan.refresh_home
        || !plan.presentation.sections.is_empty()
        || !same_listing(&previous_latest, &latest, plan.presentation.custom_markup())
        || archive_navigation(&binding, &previous_collections, plan.presentation.labels())
            != navigation
        || !plan.retained_html(&home_path)
    {
        plan.work.collections += 1;
        plan.add(
            home_path,
            "generated:home".into(),
            Artifact::Html(render::collection(
                "Home",
                &absolute(&binding, &path_at(&binding, "/")),
                &latest,
                &navigation,
                &plan.presentation,
                true,
            )?),
        )?;
    }
    if let Some(text) = robots.dedicated_text() {
        plan.add(
            "/robots.txt".into(),
            "generated:robots".into(),
            Artifact::Text(text),
        )?;
    } else if plan.base.is_some_and(|root| {
        plan.tree
            .artifact_path(root, "/robots.txt", "txt")
            .is_ok_and(|p| p.is_file())
    }) && verify_route(site, &plan.claims, "/robots.txt").is_ok()
    {
        // Retire a previously generated site-owned robots resource. The
        // shared host must serve its reviewed origin-level resource instead.
        plan.add(
            "/robots.txt".into(),
            "generated:robots".into(),
            Artifact::Gone,
        )?;
    }
    let replaced_routes = if let Some(previous) = &previous_binding {
        let retained: Vec<Route> = conn
            .query("SELECT route,owner_key,status,target FROM publication_routes ORDER BY route")
            .select_as()
            .await?;
        transfer::retain_route_history(&mut plan, previous, &changes, &retained)?;
        routing::project(&mut plan, &settings, &selection.prior, true).await?;
        Some(retained)
    } else {
        routing::project(&mut plan, &settings, &selection.prior, false).await?;
        plan.validate_routes().await?;
        None
    };
    let delta = Delta {
        term_revisions: terms.revisions,
        previous_intent: None,
        preserve_intent: false,
        direct: None,
        settings_revision: selection.revision,
        expected_dependencies: selection.expected_dependencies,
        renderer_digest: render::identity(),
        theme_revision: selection.theme.revision,
        theme_digest: selection.theme.digest,
        theme_profile: selection.theme.profile,
        origin: binding.origin().to_owned(),
        claim_identity,
        contents: changes,
        listings,
        routes: plan.routes.into_values().collect(),
        collections: updated,
        archive_memberships,
        replaced_routes,
        transfer_target: None,
    };
    Ok((delta, plan.artifacts, plan.work))
}

fn latest_posts(retained: Vec<Entry>, entries: &[Entry]) -> Vec<Entry> {
    let mut latest = retained
        .into_iter()
        .chain(
            entries
                .iter()
                .filter(|e| crate::editorial::kind::archived(&e.kind))
                .cloned(),
        )
        .collect::<Vec<_>>();
    latest.sort_by(|a, b| {
        b.published_at
            .cmp(&a.published_at)
            .then_with(|| b.content_id.cmp(&a.content_id))
    });
    latest.truncate(10);
    latest
}

fn archive_page_counts(collections: &BTreeMap<(String, String), Collection>) -> Vec<(&str, i32)> {
    collections
        .values()
        .filter(|c| c.kind == "archive")
        .map(|c| (c.bucket.as_str(), c.pages))
        .collect()
}

fn update_sitemap_partition(
    plan: &mut Plan<'_>,
    collections: &mut BTreeMap<(String, String), Collection>,
    updated: &mut Vec<Collection>,
    bucket: &str,
    xml: Vec<Vec<u8>>,
) -> Result<()> {
    let key = ("sitemap".to_owned(), bucket.to_owned());
    let previous = collections.get(&key).map_or(0, |c| c.pages);
    let pages = i32::try_from(xml.len())
        .map_err(|_| Error::msg("Sitemap partition page count overflow"))?;
    for (i, bytes) in xml.into_iter().enumerate() {
        let path = sitemap_path(&plan.binding, bucket, i + 1);
        plan.add(path, format!("sitemap:{bucket}"), Artifact::Xml(bytes))?;
    }
    for i in pages + 1..=previous {
        let path = sitemap_path(&plan.binding, bucket, i);
        plan.add(path, format!("sitemap:{bucket}"), Artifact::Gone)?;
    }
    if pages != previous {
        let collection = Collection {
            kind: "sitemap".into(),
            bucket: bucket.into(),
            pages,
        };
        if pages == 0 {
            collections.remove(&key);
        } else {
            collections.insert(key, collection.clone());
        }
        updated.push(collection);
    }
    Ok(())
}

fn sitemap_pages<'a>(
    binding: &Binding,
    entries: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> Result<Vec<Vec<u8>>> {
    sitemap_with_images(
        binding,
        entries
            .into_iter()
            .map(|(url, modified)| (url, modified, None)),
    )
}
fn sitemap_with_images<'a>(
    binding: &Binding,
    entries: impl IntoIterator<Item = (&'a str, Option<&'a str>, Option<&'a BTreeSet<String>>)>,
) -> Result<Vec<Vec<u8>>> {
    const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:image=\"http://www.google.com/schemas/sitemap-image/1.1\">";
    const END: &str = "</urlset>";
    let mut pages = Vec::new();
    let mut page = String::from(HEAD);
    let mut count = 0;
    for (route, modified, images) in entries {
        let mut item = format!("<url><loc>{}</loc>", escape(&absolute(binding, route)));
        if let Some(modified) = modified {
            item.push_str(&format!("<lastmod>{}</lastmod>", escape(modified)));
        }
        // Split image groups at the sitemap extension boundary. A large
        // gallery must neither truncate discovery nor limit publication.
        // https://developers.google.com/search/docs/crawling-indexing/sitemaps/image-sitemaps
        let mut remaining = images.into_iter().flatten().peekable();
        let prefix = item.len();
        loop {
            item.truncate(prefix);
            for _ in 0..1000 {
                let Some(image) = remaining.peek() else { break };
                let tag = format!(
                    "<image:image><image:loc>{}</image:loc></image:image>",
                    escape(image)
                );
                if item.len() > prefix
                    && HEAD.len() + item.len() + tag.len() + "</url>".len() + END.len() > 52_428_800
                {
                    break;
                }
                item.push_str(&tag);
                remaining.next();
            }
            item.push_str("</url>");
            if item.len() + HEAD.len() + END.len() > 52_428_800 {
                return Err(editorial::invalid("sitemap_url_exceeds_protocol_size"));
            }
            if count == 50_000 || page.len() + item.len() + END.len() > 52_428_800 {
                page.push_str(END);
                pages.push(page.into_bytes());
                page = String::from(HEAD);
                count = 0;
            }
            page.push_str(&item);
            count += 1;
            if remaining.peek().is_none() {
                break;
            }
        }
    }
    if count > 0 {
        page.push_str(END);
        pages.push(page.into_bytes());
    }
    Ok(pages)
}

// Persist a complete new node graph and exact delta before pointer selection.
async fn persist(
    tx: &mut db::Transaction<'_>,
    stage: &Stage,
    op: &str,
    key: &str,
    s: &State,
    generation: &str,
    delta: &Delta,
) -> Result<()> {
    // Record the changed graph in sets, not one database round trip per
    // node/edge. A genuine broad publication can create thousands of nodes.
    if !stage.nodes.is_empty() {
        // Each parent appears once on the wire, including leaves. PostgreSQL
        // checks both site-scoped foreign keys at the statement boundary.
        let graph = serde_json::to_value(&stage.nodes)?;
        db::query!(
            tx,
            r"WITH staged AS (
            SELECT id, children FROM jsonb_to_recordset({graph}::jsonb)
                AS node(id uuid, children jsonb)
        ), inserted AS (
            INSERT INTO publication_nodes(id) SELECT id FROM staged RETURNING id
        )
        INSERT INTO publication_edges(parent,segment,child)
        SELECT node.id, edge.key, edge.value::uuid
        FROM staged node JOIN inserted USING (id)
        CROSS JOIN LATERAL jsonb_each_text(node.children) edge"
        )
        .statement()
        .await?;
    }
    let root = stage.root.to_string();
    let intent = s.intent_version;
    let previous = &s.active_generation;
    let settings = &delta.settings_revision;
    let renderer = &delta.renderer_digest;
    let theme = &delta.theme_revision;
    let claims = &delta.claim_identity;
    let delta = serde_json::to_value(delta)?;
    db::query!(tx,"INSERT INTO publication_generations(id,root_id,intent_version,settings_revision,renderer_digest,claim_identity,theme_revision) VALUES({generation}::uuid,{root}::uuid,{intent},{settings}::uuid,{renderer},{claims},{theme}::uuid)").statement().await?;
    db::query!(tx,"INSERT INTO publication_operations(id,actor_key,expected_intent,expected_generation,generation,state,delta) VALUES({op}::uuid,{key},{intent},{previous}::uuid,{generation}::uuid,'prepared',{delta}::jsonb)").statement().await?;
    Ok(())
}
/// Under the owning publication lock, an absent operation cannot have
/// selected a root: every selection requires a committed prepared receipt.
/// Persist the exact no-effect outcome so a lost acknowledgement is also
/// replayable, without inventing a generation for an unstarted operation.
async fn not_started(
    tx: &mut db::Transaction<'_>,
    op: &str,
    key: &str,
    expected_intent: i64,
    expected: &Option<String>,
    request: &Apply,
    rejection: Option<Rejection>,
) -> Result<Applied> {
    if let Some(generation) = expected {
        let known = db::query!(
            tx,
            "SELECT EXISTS(SELECT 1 FROM publication_generations WHERE id={generation}::uuid)"
        )
        .scalar::<bool>()
        .await?
        .unwrap_or(false);
        if !known {
            return Err(conflict("publication_review_changed"));
        }
    }
    let delta = serde_json::json!({
        "expected_dependencies":request.expected_dependencies,"direct":request.direct,"rejection":rejection
    });
    db::query!(tx,"INSERT INTO publication_operations(id,actor_key,expected_intent,expected_generation,state,delta) VALUES({op}::uuid,{key},{expected_intent},{expected}::uuid,'not_started',{delta}::jsonb)").statement().await?;
    Ok(Applied {
        batch_items: Vec::new(),
        rejection,
        public_url: None,
        operation_id: op.into(),
        generation: None,
        state: "not_started".into(),
    })
}

async fn finish(tx: &mut db::Transaction<'_>, op: &Operation) -> Result<()> {
    let delta: Delta = serde_json::from_value(op.delta.clone())?;
    terms::finish(tx, &delta.term_revisions).await?;
    if !delta.preserve_intent && matches!(delta.direct, Some(Direct::Theme { .. })) {
        let revision = &delta.theme_revision;
        db::query!(
            tx,
            "UPDATE theme_state SET intended_revision={revision}::uuid
            WHERE site_id=public.achrix_current_site()"
        )
        .statement()
        .await?;
    }
    if let Some(Direct::Content {
        content_id: content,
        revision_id: revision,
    }) = &delta.direct
        && !delta.preserve_intent
    {
        // After a pointer switch, recovery must consume only this item's
        // original intent. Unrelated selections may advance the site version.
        let previous = &delta.previous_intent;
        db::query!(tx,"UPDATE publication_content SET intended_revision={revision}::uuid
            WHERE content_id={content}::uuid AND intended_revision IS NOT DISTINCT FROM {previous}::uuid").statement().await?;
    }
    if !delta.contents.is_empty() {
        let contents = serde_json::to_value(&delta.contents)?;
        db::query!(tx,"UPDATE publication_content p SET active_revision=c.revision_id,active_route=c.route,listing=NULL,first_published_at=COALESCE(p.first_published_at,c.published_at),first_published_on=COALESCE(p.first_published_on,c.published_on),archive_page=CASE WHEN c.revision_id IS NULL THEN NULL ELSE p.archive_page END FROM jsonb_to_recordset({contents}::jsonb) AS c(content_id uuid,revision_id uuid,route text,published_at timestamptz,published_on date) WHERE p.content_id=c.content_id").statement().await?;
    }
    if !delta.listings.is_empty() {
        let listings = serde_json::to_value(&delta.listings)?;
        db::query!(
            tx,
            "UPDATE publication_content p SET listing=t.value FROM jsonb_each({listings}::jsonb) t
             WHERE p.content_id=t.key::uuid AND p.listing IS DISTINCT FROM t.value"
        )
        .statement()
        .await?;
    }
    if !delta.archive_memberships.is_empty() {
        let memberships = serde_json::to_value(&delta.archive_memberships)?;
        db::query!(tx,"UPDATE publication_content p SET archive_page=m.page FROM jsonb_to_recordset({memberships}::jsonb) AS m(content_id uuid,page integer) WHERE p.content_id=m.content_id AND p.archive_page IS DISTINCT FROM m.page").statement().await?;
    }
    if delta.replaced_routes.is_some() {
        // This transaction replaces only the derived live route index.
        // Earlier generation roots, operations and the exact previous
        // index in the current receipt remain retained.
        tx.query("DELETE FROM publication_routes")
            .statement()
            .await?;
    }
    if !delta.routes.is_empty() {
        let routes = serde_json::to_value(&delta.routes)?;
        db::query!(tx,"INSERT INTO publication_routes(route,owner_key,status,target) SELECT route,owner_key,status,target FROM jsonb_to_recordset({routes}::jsonb) AS r(route text,owner_key text,status text,target text) ON CONFLICT(site_id,route) DO UPDATE SET status=excluded.status,target=excluded.target WHERE publication_routes.owner_key=excluded.owner_key").statement().await?;
    }
    if !delta.collections.is_empty() {
        let collections = serde_json::to_value(&delta.collections)?;
        db::query!(tx,"DELETE FROM publication_collections p USING jsonb_to_recordset({collections}::jsonb) AS c(kind text,bucket text,pages integer) WHERE c.pages=0 AND p.kind=c.kind AND p.bucket=c.bucket").statement().await?;
        db::query!(tx,"INSERT INTO publication_collections(kind,bucket,pages) SELECT kind,bucket,pages FROM jsonb_to_recordset({collections}::jsonb) AS c(kind text,bucket text,pages integer) WHERE pages>0 ON CONFLICT(site_id,kind,bucket) DO UPDATE SET pages=excluded.pages").statement().await?;
    }
    let generation = op
        .generation
        .as_deref()
        .ok_or_else(|| Error::msg("Missing prepared generation identity"))?;
    let previous = &op.expected_generation;
    let id = &op.id;
    db::query!(tx,"UPDATE publication_generations SET retired_at=statement_timestamp() WHERE id={previous}::uuid").statement().await?;
    db::query!(tx,"UPDATE publication_generations SET activated_at=statement_timestamp() WHERE id={generation}::uuid").statement().await?;
    db::query!(
        tx,
        "UPDATE publication_state SET active_generation={generation}::uuid WHERE site_id=public.achrix_current_site()"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "UPDATE publication_operations SET state='confirmed' WHERE id={id}::uuid"
    )
    .statement()
    .await?;
    Ok(())
}
/// Settle only the exact journal entry of a failed scheduled attempt.
/// No user credentials are needed to acknowledge a pointer already moved.
/// This path must never switch a pointer or consume another operation.
pub(crate) async fn settle_schedule(
    site: Uuid,
    actor_key: &str,
    attempt: &str,
    content: &str,
    revision: &str,
) -> Result<Option<Applied>> {
    let Some(path) = root(site)? else {
        return Ok(None);
    };
    let _lock = file_lock(site, path.clone()).await?;
    let data = accounts::site_connection(site).await?;
    data.transaction(async |conn,tx|{
        let Some(mut op)=operation(conn,attempt).await? else{return Ok(None)};
        let target=Direct::Content{content_id:content.to_owned(),revision_id:revision.to_owned()};
        if op.actor_key!=actor_key || op.delta["direct"]!=serde_json::to_value(target)? {
            return Err(conflict("publication_operation_conflict"))
        }
        if op.state=="prepared" {
            let tree=tree_for(path.clone())?;
            let state=state(conn).await?;
            let expected=optional_id(state.root_id)?;
            let candidate=optional_id(op.root_id.clone())?.ok_or_else(|| Error::msg("Missing prepared publication root"))?;
            let actual=tree.active()?;
            if actual==expected {
                db::query!(tx,"UPDATE publication_operations SET state='stale' WHERE id={attempt}::uuid AND state='prepared'").statement().await?;
                op.state="stale".into();
            } else if actual==Some(candidate) && state.active_generation==op.expected_generation {
                tree.confirm_active(candidate)?;
                finish(tx,&op).await?;
                op.state="confirmed".into();
            } else {
                return Err(conflict("publication_generation_unknown"))
            }
        }
        Ok(Some(outcome(&op)))
    }).await
}

async fn reconcile(
    conn: &crate::sites::data::Data,
    actor: &Principal,
    site: Uuid,
    tree: &Tree,
    requested: &str,
    capability: SiteCapability,
) -> Result<()> {
    conn.transaction(async |conn, tx| {
        accounts::admit_site_mutation(actor, site, capability).await?;
        let s = state(conn).await?;
        let pending = db::query!(
            tx,
            "SELECT id::text FROM publication_operations WHERE state='prepared'"
        )
        .scalar::<String>()
        .await?;
        let actual = tree.active()?;
        let expected = optional_id(s.root_id)?;
        if let Some(id) = pending {
            let op = operation(conn, &id)
                .await?
                .ok_or_else(|| Error::msg("Missing prepared publication"))?;
            let candidate = parse_id(
                op.root_id
                    .as_deref()
                    .ok_or_else(|| Error::msg("Missing prepared publication root"))?,
            )?;
            if actual == Some(candidate) && actual != expected {
                if s.active_generation != op.expected_generation {
                    return Err(conflict("publication_generation_unknown"));
                }
                tree.confirm_active(candidate)?;
                finish(tx, &op).await?;
            } else if actual == expected {
                if s.active_generation != op.expected_generation
                    || s.intent_version != op.expected_intent
                {
                    db::query!(
                        tx,
                        "UPDATE publication_operations SET state='stale' WHERE id={id}::uuid"
                    )
                    .statement()
                    .await?;
                } else {
                    let delta:Delta=serde_json::from_value(op.delta.clone())?;
                    let control=db::connection("control")?;
                    control.transaction(async |ct| {
                        ct.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR SHARE")
                            .scalar::<bool>().await?.ok_or_else(||Error::msg("Missing Control ownership"))?;
                        // Observe current authorization and catalog after the
                        // owning gate wait, not the inventory used at staging.
                        accounts::authorize_site(actor, site, capability).await?;
                        let config=laravel::config();
                        let claims=OriginClaims::load(config.section::<Topology>(),&delta.origin).await?;
                        let theme=themes::value(conn,delta.theme_revision.as_deref()).await?;
                        let profile=theme_profile::identity(site,&theme).await;
                        let head_changed=Direct::changed(delta.direct.as_ref(),conn).await?;
                        if head_changed || claims.identity()?!=delta.claim_identity || delta.renderer_digest!=render::identity()
                            ||delta.theme_digest!=theme.identity()?
                            ||profile.as_ref().is_err()||profile?!=delta.theme_profile {
                            db::query!(tx,"UPDATE publication_operations SET state='stale' WHERE id={id}::uuid").statement().await?;
                            return Ok(());
                        }
                        if id != requested || op.actor_key != accounts::site_actor_key(actor) {
                            return Err(conflict("publication_prepared_exists"));
                        }
                        if actual == Some(candidate) {
                            tree.confirm_active(candidate)?;
                        } else {
                            tree.activate(expected, candidate)?;
                        }
                        finish(tx, &op).await
                    }).await?;
                }
            } else {
                return Err(conflict("publication_generation_unknown"));
            }
        } else if actual != expected {
            return Err(conflict("publication_generation_unknown"));
        }
        Ok(())
    })
    .await
}
/// Only the direct head is dirty in editor mode. When the renderer needs
/// a refresh, other rows come from their live revisions, never their queue.
async fn projection_changes(
    conn: &db::Connection,
    direct: Option<&Direct>,
    refresh: bool,
    zone: &str,
) -> Result<Vec<Change>> {
    let batch = direct.is_none();
    let (content, revision) = match direct {
        Some(Direct::Content {
            content_id,
            revision_id,
        }) => (Some(content_id.as_str()), Some(revision_id.as_str())),
        _ => (None, None),
    };
    db::query!(conn,"WITH chosen AS (
      SELECT p.content_id,p.kind,p.intended_revision AS revision,p.first_published_at,p.first_published_on,p.archive_page,p.dirty
      FROM publication_content p WHERE {batch} AND (dirty OR ({refresh} AND intended_revision IS NOT NULL))
      UNION ALL
      SELECT e.id,e.kind,{revision}::uuid,p.first_published_at,p.first_published_on,p.archive_page,true
      FROM editorial_content e LEFT JOIN publication_content p ON p.content_id=e.id WHERE e.id={content}::uuid
      UNION ALL
      SELECT content_id,kind,active_revision,first_published_at,first_published_on,archive_page,false
      FROM publication_content WHERE NOT {batch} AND {refresh} AND active_revision IS NOT NULL AND content_id IS DISTINCT FROM {content}::uuid
    )
    SELECT content_id::text AS content_id,kind,revision::text AS revision_id,NULL::text AS route,
      to_char(COALESCE(first_published_at,statement_timestamp()) AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS published_at,
      to_char(COALESCE(first_published_on,(statement_timestamp() AT TIME ZONE {zone})::date),'YYYY-MM-DD') AS published_on,
      archive_page AS previous_page,dirty FROM chosen ORDER BY content_id").select_as().await
}

pub async fn apply(actor: &Principal, site: Uuid, mut request: Apply) -> Result<Applied> {
    let capability = request
        .direct
        .as_ref()
        .map(Direct::capability)
        .unwrap_or(SiteCapability::Publish);
    accounts::authorize_site(actor, site, capability).await?;
    match &mut request.direct {
        Some(Direct::Content {
            content_id,
            revision_id,
        }) => {
            *content_id = identity(content_id)?;
            *revision_id = identity(revision_id)?;
        }
        Some(Direct::Theme { theme_revision }) => {
            theme_id(theme_revision)?;
        }
        None | Some(Direct::Taxonomy { .. }) => {}
    }
    let op = identity(&request.operation_id)?;
    let expected_intent = intent_version(&request.expected_intent)?;
    let expected = request
        .expected_generation
        .as_deref()
        .map(identity)
        .transpose()?;
    let key = accounts::site_actor_key(actor);
    let path =
        root(site)?.ok_or_else(|| editorial::invalid("publication_serving_not_configured"))?;
    let _lock = file_lock(site, path.clone()).await?;
    let tree = tree_for(path)?;
    let conn = accounts::site_connection(site).await?;
    // An operation ID cannot be reused for a different actor or review.
    if let Some(retained) = conn.read(async |conn| operation(conn, &op).await).await? {
        if retained.actor_key != key
            || retained.expected_intent != expected_intent
            || retained.expected_generation != expected
            || retained.expected_dependencies != request.expected_dependencies
            || retained.delta.get("direct").unwrap_or(&Value::Null)
                != &serde_json::to_value(&request.direct)?
        {
            return Err(conflict("publication_operation_conflict"));
        }
        // Terminal receipts are independent of later publication operations.
        if retained.state != "prepared" {
            return Ok(outcome(&retained));
        }
    }
    reconcile(&conn, actor, site, &tree, &op, capability).await?;
    if let Some(retained) = conn.read(async |conn| operation(conn, &op).await).await? {
        return Ok(outcome(&retained));
    }
    enum Admission {
        Ready(State, Vec<Change>, Box<PresentationSelection>),
        Terminal(Applied),
    }
    let work = crate::execution::acquire(site, "publication").await;
    let admitted = conn
        .transaction(async |conn, tx| {
            accounts::admit_site_mutation(actor, site, capability).await?;
            let s = state(conn).await?;
            if s.intent_version != expected_intent
                || s.active_generation != expected
                || Direct::changed(request.direct.as_ref(), conn).await?
            {
                return Ok(Admission::Terminal(
                    not_started(tx, &op, &key, expected_intent, &expected, &request, None).await?,
                ));
            }
            let settings_revision = if request.direct.is_some() {
                s.settings_revision.clone()
            } else {
                settings::heads(conn).await?.intended_revision
            };
            let binding = settings::binding(site).await?;
            let claims =
                OriginClaims::load(laravel::config().section::<Topology>(), binding.origin())
                    .await?;
            let theme = match &request.direct {
                Some(Direct::Theme { theme_revision }) => {
                    ThemeChoice::for_revision(conn, site, theme_id(theme_revision)?).await?
                }
                Some(Direct::Content { .. } | Direct::Taxonomy { .. }) => {
                    ThemeChoice::for_revision(conn, site, s.theme_revision.clone()).await?
                }
                None => ThemeChoice::load(conn, site).await?,
            };
            let mut reviewed = theme.dependency(&claims.identity()?);
            if let Some(target) = &request.direct {
                reviewed = target.bind(&reviewed);
            }
            // Missing and mismatched review identity are both terminal no-effect
            // outcomes for new operations. Retained terminal receipts above
            // reconcile the exact original request, including a no-effect result.
            if request.expected_dependencies.as_deref() != Some(reviewed.as_str()) {
                return Ok(Admission::Terminal(
                    not_started(tx, &op, &key, expected_intent, &expected, &request, None).await?,
                ));
            }
            let prior = settings::value(conn, s.settings_revision.as_deref()).await?;
            let selected = settings::value(conn, settings_revision.as_deref()).await?;
            let previous_theme = themes::value(conn, s.theme_revision.as_deref()).await?;
            let renderer_changed =
                s.renderer_digest.as_deref() != Some(render::identity().as_str());
            let refresh_assets = renderer_changed
                || s.root_id.is_none()
                || theme.source.asset_identity()? != previous_theme.asset_identity()?
                || (theme
                    .source
                    .assets
                    .values()
                    .any(|asset| asset.kind == theme_model::AssetKind::Svg)
                    && theme.source.external_resources != previous_theme.external_resources);
            let refresh_renderer = renderer_changed
                || theme.source.render_identity()? != previous_theme.render_identity()?
                || (theme.source.custom_markup() && selected.public_context_differs(&prior));
            let refresh_articles = refresh_renderer || selected.articles_differ(&prior);
            // The first publication fixes the civil day alongside the exact instant.
            // Recovery replays the prepared projection, even if the site zone changes.
            let zone =
                catalog::publication_zone(&db::connection("control")?, &site.to_string()).await?;
            let changes =
                projection_changes(conn, request.direct.as_ref(), refresh_articles, &zone).await?;
            Ok(Admission::Ready(
                s,
                changes,
                Box::new(PresentationSelection {
                    publish_terms: matches!(request.direct, Some(Direct::Taxonomy { .. })),
                    revision: settings_revision,
                    prior,
                    refresh_renderer,
                    refresh_assets,
                    theme,
                    previous_theme,
                    expected_dependencies: reviewed,
                }),
            ))
        })
        .await?;
    let (s, changes, selection) = match admitted {
        Admission::Ready(s, changes, selection) => (s, changes, *selection),
        Admission::Terminal(result) => return Ok(result),
    };
    let base = optional_id(s.root_id.clone())?;
    let projected = conn
        .read(async |conn| plan(conn, site, &tree, base, changes, selection, None).await)
        .await;
    let (mut delta, artifacts, projections) = match projected {
        Ok(v) => v,
        // A rejected direct plan never staged or activated anything. Record a
        // terminal result even when the first response is lost.
        Err(e) if request.direct.is_some() && matches!(e.status().as_u16(), 404 | 409 | 422) => {
            let rejection = plan_rejection(&e);
            return conn
                .transaction(async |_, tx| {
                    accounts::admit_site_mutation(actor, site, capability).await?;
                    not_started(
                        tx,
                        &op,
                        &key,
                        expected_intent,
                        &expected,
                        &request,
                        rejection,
                    )
                    .await
                })
                .await;
        }
        Err(e) => return Err(e),
    };
    delta.direct = request.direct.clone();
    // A disconnected HTTP caller must not release the publication lock while
    // the blocking stage still writes its unregistered immutable nodes.
    let (_lock, stage) = work
        .run(move || -> Result<_> { Ok((_lock, tree.stage(base, artifacts)?)) })
        .await??;
    let generation = Uuid::new_v4().to_string();
    let rejected = conn
        .transaction(async |conn, tx| {
            accounts::admit_site_mutation(actor, site, capability).await?;
            let current = state(conn).await?;
            let mut dependencies = dependency_digest(
                &delta.claim_identity,
                delta.theme_revision.as_deref(),
                &delta.theme_digest,
                delta.theme_profile.as_deref(),
            );
            if let Some(target) = &request.direct {
                dependencies = target.bind(&dependencies);
            }
            if current.intent_version != s.intent_version
                || current.active_generation != s.active_generation
                || Direct::changed(request.direct.as_ref(),conn).await?
                || request.expected_dependencies.as_deref() != Some(dependencies.as_str())
            {
                return Ok(Some(
                    not_started(
                        tx,
                        &op,
                        &key,
                        expected_intent,
                        &expected,
                        &request,
                        None,
                    )
                    .await?,
                ));
            }
            if let Some(Direct::Theme{..})=&request.direct {
                // A previously queued Theme also owns its selection.
                let live = &s.theme_revision;
                delta.preserve_intent = db::query!(tx,"SELECT intended_revision IS DISTINCT FROM {live}::uuid
                    FROM theme_state WHERE site_id=public.achrix_current_site()")
                    .scalar::<bool>().await?.ok_or_else(||Error::msg("Missing Theme state"))?;
            }
            if let Some(Direct::Content{content_id:content,..}) = &request.direct {
                let bucket = &content[..2];
                db::query!(
                    tx,
                    "INSERT INTO publication_content(content_id,kind,bucket)
                    SELECT id,kind,{bucket} FROM editorial_content WHERE id={content}::uuid
                    ON CONFLICT(site_id,content_id) DO NOTHING"
                )
                .statement()
                .await?;
                delta.previous_intent=db::query!(tx,"SELECT intended_revision::text FROM publication_content WHERE content_id={content}::uuid AND intended_revision IS NOT NULL").scalar::<String>().await?;
            }
            persist(tx, &stage, &op, &key, &s, &generation, &delta).await?;
            Ok(None)
        })
        .await?;
    if let Some(result) = rejected {
        return Ok(result);
    }
    eprintln!(
        "Publication staged site={site} operation={op} generation={generation} dirs={} entries={} links={} files={} bytes={} articles={} collections={} latest_rows={} archive_rows={} sitemap_rows={} route_checks={} media_references={} media_sources={} reused_records={}",
        stage.work.directories,
        stage.work.entries_read,
        stage.work.links,
        stage.work.files,
        stage.work.bytes,
        projections.articles,
        projections.collections,
        projections.latest_rows,
        projections.archive_rows,
        projections.sitemap_rows,
        projections.route_checks,
        projections.media_references,
        projections.media_sources,
        stage.work.reused_records
    );
    let tree = tree_for(
        root(site)?.ok_or_else(|| editorial::invalid("publication_serving_not_configured"))?,
    )?;
    reconcile(&conn, actor, site, &tree, &op, capability).await?;
    let retained = conn
        .read(async |conn| operation(conn, &op).await)
        .await?
        .ok_or_else(|| Error::msg("Missing persisted publication operation"))?;
    Ok(outcome(&retained))
}

#[test]
fn only_route_ownership_conflicts_explain_a_rejected_plan() {
    assert!(matches!(
        plan_rejection(&conflict("publication_route_already_owned")),
        Some(Rejection::RouteAlreadyOwned)
    ));
    assert!(plan_rejection(&conflict("publication_review_changed")).is_none());
    assert!(plan_rejection(&editorial::invalid("publication_route_already_owned")).is_none());
}

#[test]
fn only_the_confirmed_exact_target_has_a_public_url() {
    let mut op = Operation {
        id: "operation".into(),
        actor_key: "actor".into(),
        expected_intent: 1,
        expected_generation: None,
        expected_dependencies: None,
        generation: Some("generation".into()),
        root_id: Some("candidate".into()),
        state: "prepared".into(),
        delta: serde_json::json!({
            "origin":"https://example.test:8443",
            "direct":{"content_id":"item","revision_id":"published"},
            "contents":[
                {"content_id":"sibling","revision_id":"other","route":"/mounted/other"},
                {"content_id":"item","revision_id":"published","route":"/mounted/%D8%A2"}
            ]
        }),
    };
    assert_eq!(outcome(&op).public_url, None);
    op.state = "stale".into();
    assert_eq!(outcome(&op).public_url, None);
    op.state = "confirmed".into();
    assert_eq!(
        outcome(&op).public_url.as_deref(),
        Some("https://example.test:8443/mounted/%D8%A2")
    );
    op.delta["direct"]["revision_id"] = "different".into();
    assert_eq!(outcome(&op).public_url, None);
    op.delta["direct"] = serde_json::json!({"theme_revision":"builtin"});
    assert_eq!(outcome(&op).public_url, None);
    assert!(outcome(&op).batch_items.is_empty());
    op.delta.as_object_mut().unwrap().remove("direct");
    op.delta["contents"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"content_id":"withdrawn","revision_id":null,"route":null}));
    let batch = outcome(&op);
    assert_eq!(batch.public_url, None);
    assert_eq!(batch.batch_items.len(), 3);
    assert_eq!(
        batch.batch_items[1].public_url.as_deref(),
        Some("https://example.test:8443/mounted/%D8%A2")
    );
    assert!(batch.batch_items[2].public_url.is_none());
    op.delta["transfer_target"] = serde_json::json!({});
    assert!(outcome(&op).batch_items.is_empty());
    op.delta.as_object_mut().unwrap().remove("transfer_target");
    op.state = "prepared".into();
    assert!(outcome(&op).batch_items.is_empty());
    op.state = "stale".into();
    assert!(outcome(&op).batch_items.is_empty());
}

#[cfg(test)]
mod contention {
    use super::*;
    use laravel::time::ToSpan;
    use std::sync::Arc;

    #[test]
    fn queued_publishers_leave_the_only_blocking_worker_available() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()?
            .block_on(async {
                let app = laravel::Application::configure().create();
                app.scope(async || {
                    let root = tempfile::tempdir()?;
                    let lease = Arc::new(File::open(root.path())?);
                    let holder = lock_publication(root.path().into(), lease.clone()).await?;
                    let mut followers = Vec::new();
                    for _ in 0..3 {
                        let path = root.path().to_owned();
                        let lease = lease.clone();
                        let (starting, ready) = tokio::sync::oneshot::channel();
                        followers.push(task::spawn(async move {
                            starting.send(()).unwrap();
                            drop(lock_publication(path, lease).await?);
                            Ok::<(), Error>(())
                        }));
                        // On this single-thread runtime the follower reaches its
                        // first await (open submitted) before we can resume.
                        ready.await.unwrap();
                    }
                    let sibling = task::spawn_blocking(|| 42);
                    assert_eq!(task::timeout(5.seconds(), sibling).await??, 42);
                    for follower in &followers {
                        assert!(!follower.is_finished());
                    }
                    let cancelled = followers.pop().unwrap();
                    cancelled.abort();
                    assert!(matches!(cancelled.await, Err(e) if e.is_cancelled()));
                    let work = crate::execution::acquire(Uuid::from_u128(1), "publication").await;
                    task::timeout(5.seconds(), work.run(move || drop(holder))).await??;
                    for follower in followers {
                        task::timeout(5.seconds(), follower).await???;
                    }
                    assert_eq!(Arc::strong_count(&lease), 1);
                    Ok::<(), Error>(())
                })
                .await
            })
    }
}
