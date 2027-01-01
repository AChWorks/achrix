// SPDX-License-Identifier: MPL-2.0
//! Versioned public presentation policy. Management/session preferences do
//! not participate in publication; null denotes the original built-in defaults.
pub(crate) use super::reuse::{Proposal, Reuse, reuse_review};
use super::store;
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::Topology,
    editorial::{
        document::{Direction, MediaRef},
        store as editorial,
    },
    media::store as media,
    sites::{binding::Binding, catalog, ingress::OriginClaims},
};
use laravel::{Error, Result, db};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NavLink {
    pub label: String,
    pub href: String,
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Header,
    Footer,
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Menu {
    /// Accessible name of the navigation landmark.
    pub name: String,
    /// Display this menu in the site header or footer.
    pub placement: Placement,
    /// Ordered top-level links.
    pub links: Vec<MenuLink>,
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuLink {
    /// Nonblank text shown for this link.
    pub label: String,
    /// HTTP(S) URL or reference resolved against the site's public base URL.
    pub href: String,
    /// Ordered submenu links. Omit for a leaf.
    #[serde(default)]
    pub children: Vec<MenuLink>,
}

impl MenuLink {
    fn resolve(&mut self, base: &url::Url) -> Result<()> {
        let invalid = || editorial::invalid("invalid_navigation_link");
        if self.label.trim().is_empty()
            || self.label.contains('\0')
            || self.href.trim().is_empty()
            || self.href.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let value = base.join(&self.href).map_err(|_| invalid())?;
        if !matches!(value.scheme(), "http" | "https")
            || !value.username().is_empty()
            || value.password().is_some()
        {
            return Err(invalid());
        }
        self.href = value.into();
        for child in &mut self.children {
            child.resolve(base)?;
        }
        Ok(())
    }
}

/// Resolve only on a copy. Retain relative addresses in the site revision
/// so an isolated preview or restored site always uses its own binding.
pub(super) fn resolve_menus(binding: &Binding, menus: &mut [Menu]) -> Result<()> {
    let base = url::Url::parse(&format!("{}/", binding.address().trim_end_matches('/')))?;
    for menu in menus {
        if menu.name.trim().is_empty() || menu.name.contains('\0') {
            return Err(editorial::invalid("invalid_navigation_link"));
        }
        for link in &mut menu.links {
            link.resolve(&base)?;
        }
    }
    Ok(())
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Discovery {
    /// Request that search engines skip indexing site pages.
    pub noindex: bool,
    /// Request that search engines omit result snippets.
    pub nosnippet: bool,
    /// Request a robots.txt exclusion for OAI-SearchBot.
    pub openai_search_opt_out: bool,
    /// Request a robots.txt exclusion for GPTBot.
    pub openai_training_opt_out: bool,
    /// Request a robots.txt exclusion for Claude-SearchBot.
    pub anthropic_search_opt_out: bool,
    /// Request a robots.txt exclusion for ClaudeBot.
    pub anthropic_training_opt_out: bool,
    /// Request a robots.txt exclusion for Google-Extended.
    pub google_extended_opt_out: bool,
}
impl Discovery {
    pub(crate) fn meta(&self) -> String {
        [
            self.noindex.then_some("noindex"),
            self.nosnippet.then_some("nosnippet"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
    pub(crate) fn agents(&self) -> Vec<&'static str> {
        [
            (self.openai_search_opt_out, "OAI-SearchBot"),
            (self.openai_training_opt_out, "GPTBot"),
            (self.anthropic_search_opt_out, "Claude-SearchBot"),
            (self.anthropic_training_opt_out, "ClaudeBot"),
            (self.google_extended_opt_out, "Google-Extended"),
        ]
        .into_iter()
        .filter_map(|(block, agent)| block.then_some(agent))
        .collect()
    }
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Redirect {
    /// Exact site path beginning with /, without query or fragment.
    pub source: String,
    /// Published site path beginning with / or absolute HTTP(S) URL.
    pub target: String,
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Permanent (308) redirects. Paths are relative to the site binding.
    pub redirects: Vec<Redirect>,
    /// Heading for missing pages. Leave empty for the built-in 404 title.
    pub not_found_title: String,
    /// Text below the 404 heading. Leave empty for the built-in message.
    pub not_found_message: String,
    /// Count missing paths, excluding queries and visitor identifiers.
    pub record_missing: bool,
    /// Exact prepared Media shown next to the site title. Selecting new Media requires media:read.
    pub logo: Option<MediaRef>,
    /// Prepared browser icon. New selections require media:read.
    pub favicon: Option<MediaRef>,
    /// Public site name.
    pub title: String,
    /// Public summary of the site.
    pub description: String,
    /// Site language tag such as fa or en-US. Used for new drafts after publication.
    pub language: String,
    /// Base site text direction. Used for new drafts after publication.
    pub direction: Direction,
    /// Path before category slugs, such as category. Leave empty for no prefix.
    pub category_prefix: String,
    /// Path before tag slugs, such as tag. Leave empty for no prefix.
    pub tag_prefix: String,
    /// Named menus in display order within each placement.
    pub navigation: Vec<Menu>,
    /// Site-wide metadata and crawler preferences. Omitted flags default to false.
    pub discovery: Discovery,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            redirects: vec![],
            not_found_title: String::new(),
            not_found_message: String::new(),
            record_missing: false,
            logo: None,
            favicon: None,
            title: String::new(),
            description: String::new(),
            language: "en".into(),
            direction: Direction::Ltr,
            category_prefix: "category".into(),
            tag_prefix: "tag".into(),
            navigation: vec![],
            discovery: Discovery::default(),
        }
    }
}
impl Settings {
    fn validate(&mut self, binding: &Binding) -> Result<()> {
        for reference in self.logo.iter_mut().chain(&mut self.favicon) {
            reference.media_id = store::identity(&reference.media_id)?;
            reference.source_revision = store::identity(&reference.source_revision)?;
        }
        self.redirects = store::routing::normalize(binding, &self.redirects)?;
        if self.not_found_title.contains('\0')
            || self.not_found_message.contains('\0')
            || self.title.contains('\0')
            || self.description.contains('\0')
            || self.language.is_empty()
            || !self
                .language
                .split('-')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(editorial::invalid("invalid_public_settings"));
        }
        for prefix in [&self.category_prefix, &self.tag_prefix] {
            if !prefix.is_empty() {
                editorial::canonical_at(binding, &format!("/{prefix}/example"))?;
            }
        }
        resolve_menus(binding, &mut self.navigation.clone())
    }
    pub(super) fn identity_images(&self) -> impl Iterator<Item = &MediaRef> {
        self.logo.iter().chain(&self.favicon)
    }

    async fn check_new_images(
        &self,
        actor: &Principal,
        site: Uuid,
        conn: &db::Connection,
        parent: Option<&str>,
    ) -> Result<()> {
        let mut added = self
            .identity_images()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        if !added.is_empty() {
            for existing in value(conn, parent).await?.identity_images() {
                added.remove(existing);
            }
            // Carrying a reference forward or removing it needs no library access.
            if !added.is_empty() {
                accounts::authorize_site(actor, site, SiteCapability::ReadMedia).await?;
                media::representations(conn, site, &added).await?;
            }
        }
        Ok(())
    }

    pub(crate) fn articles_differ(&self, other: &Self) -> bool {
        self.category_prefix != other.category_prefix
            || self.tag_prefix != other.tag_prefix
            || self.logo != other.logo
            || self.favicon != other.favicon
            || self.title != other.title
            || self.navigation != other.navigation
            || self.discovery.meta() != other.discovery.meta()
    }
    pub(crate) fn public_context_differs(&self, other: &Self) -> bool {
        self.archives_differ(other) || self.description != other.description
    }
    pub(crate) fn archives_differ(&self, other: &Self) -> bool {
        self.articles_differ(other)
            || self.language != other.language
            || self.direction != other.direction
    }
}

#[derive(Clone, Debug, Serialize, db::FromRow)]
pub struct Revision {
    pub id: String,
    pub parent_revision: Option<String>,
    pub actor_key: String,
    pub created_at: String,
    pub settings: serde_json::Value,
}
#[derive(Debug, db::FromRow)]
pub(crate) struct Heads {
    pub head_revision: Option<String>,
    pub intended_revision: Option<String>,
}
pub(crate) async fn heads(conn: &db::Connection) -> Result<Heads> {
    conn.query("SELECT head_revision::text AS head_revision,intended_revision::text AS intended_revision FROM public_settings_state").select_one_as().await?.ok_or_else(||Error::msg("Missing public settings state"))
}
async fn revision(conn: &db::Connection, id: &str) -> Result<Revision> {
    let id = store::identity(id)?;
    db::query!(conn,"SELECT id::text AS id,parent_revision::text AS parent_revision,actor_key,created_at::text AS created_at,settings FROM public_settings_revisions WHERE id={id}::uuid").select_one_as().await?.ok_or_else(||laravel::abort(404))
}
pub(crate) async fn value(conn: &db::Connection, id: Option<&str>) -> Result<Settings> {
    match id {
        Some(id) => Ok(serde_json::from_value(revision(conn, id).await?.settings)?),
        None => Ok(Settings::default()),
    }
}
/// Preview tickets pin the intended settings, never a later head. Theme
/// authors without private Media access may use only still-public identity
/// images. Recheck this on the image request as well as the HTML request.
pub(crate) async fn preview_value(
    actor: &Principal,
    site: Uuid,
    conn: &db::Connection,
    id: Option<&str>,
) -> Result<Settings> {
    let mut settings = value(conn, id).await?;
    if settings.logo.is_some() || settings.favicon.is_some() {
        let active = store::state(conn).await?.settings_revision;
        if active.as_deref() != id
            && let Err(error) =
                accounts::authorize_site(actor, site, SiteCapability::ReadMedia).await
        {
            if error.status().as_u16() != 403 {
                return Err(error);
            }
            let public = value(conn, active.as_deref()).await?;
            for image in [&mut settings.logo, &mut settings.favicon] {
                if image
                    .as_ref()
                    .is_some_and(|r| !public.identity_images().any(|p| p == r))
                {
                    *image = None;
                }
            }
        }
    }
    Ok(settings)
}
pub(crate) async fn published_title(site: Uuid) -> Result<String> {
    crate::sites::data::Data::registered(crate::config::topology::Scope::Site(site))
        .await?
        .read(async |conn| {
            let state = store::state(conn).await?;
            Ok(value(conn, state.settings_revision.as_deref()).await?.title)
        })
        .await
}
pub(crate) async fn binding(site: Uuid) -> Result<Binding> {
    catalog::find(&site.to_string())
        .await?
        .filter(|s| s.enabled)
        .ok_or_else(|| laravel::abort(404))?
        .public_binding()
}
#[derive(schemars::JsonSchema, Clone, Debug, Serialize)]
pub struct RobotsPlan {
    pub origin: String,
    pub base_path: String,
    pub owner: &'static str,
    pub excluded_bindings: Vec<String>,
    pub opt_out_agents: Vec<&'static str>,
    pub sitemap: Option<String>,
}
impl RobotsPlan {
    pub(crate) fn new(
        site: Uuid,
        binding: &Binding,
        claims: &OriginClaims,
        value: &Settings,
    ) -> Self {
        let dedicated = claims.dedicated_robots_owner(site);
        Self {
            origin: binding.origin().into(),
            base_path: binding.base_path().into(),
            owner: if dedicated { "site" } else { "host" },
            excluded_bindings: claims.other_paths(site, binding),
            opt_out_agents: value.discovery.agents(),
            sitemap: (!value.discovery.noindex)
                .then(|| format!("{}/sitemap.xml", binding.address().trim_end_matches('/'))),
        }
    }
    pub(crate) fn dedicated_text(&self) -> Option<Vec<u8>> {
        if self.owner != "site" {
            return None;
        }
        let mut out = String::from("User-agent: *\nDisallow:\n");
        for agent in &self.opt_out_agents {
            out.push_str(&format!("\nUser-agent: {agent}\nDisallow: /\n"));
        }
        if let Some(sitemap) = &self.sitemap {
            out.push_str(&format!("\nSitemap: {sitemap}\n"));
        }
        Some(out.into_bytes())
    }
}
#[derive(schemars::JsonSchema, Debug, Serialize, db::FromRow)]
pub struct RevisionSummary {
    pub id: String,
    pub parent_revision: Option<String>,
    pub actor_key: String,
    pub created_at: String,
}
#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct View {
    pub head_revision: Option<String>,
    pub intended_revision: Option<String>,
    pub active_revision: Option<String>,
    pub settings: Settings,
    pub selected_revision: Option<String>,
    pub history: editorial::Page<RevisionSummary>,
    pub draft_robots: RobotsPlan,
    pub active_robots: RobotsPlan,
}
pub async fn view(
    actor: &Principal,
    site: Uuid,
    after: Option<&str>,
    selected: Option<&str>,
) -> Result<View> {
    accounts::read_site(actor, site, SiteCapability::Publish, async |conn| {
    let h = heads(conn).await?;
    let state = store::state(conn).await?;
    let binding = binding(site).await?;
    let claims =
        OriginClaims::load(laravel::config().section::<Topology>(), binding.origin()).await?;
    let selected_revision = selected
        .map(store::identity)
        .transpose()?
        .or_else(|| h.head_revision.clone());
    let settings = value(conn, selected_revision.as_deref()).await?;
    let active = value(conn, state.settings_revision.as_deref()).await?;
    let after = after.map(store::identity).transpose()?;
    if let Some(id) = &after {
        revision(conn, id).await?;
    }
    let size = 30;
    let fetch = editorial::page_fetch(size)?;
    let rows:Vec<RevisionSummary>=db::query!(conn,"SELECT id::text AS id,parent_revision::text AS parent_revision,actor_key,created_at::text AS created_at FROM public_settings_revisions WHERE ({after}::uuid IS NULL OR (created_at,id)<(SELECT created_at,id FROM public_settings_revisions WHERE id={after}::uuid)) ORDER BY created_at DESC,id DESC LIMIT {fetch}").select_as().await?;
    let draft_robots = RobotsPlan::new(site, &binding, &claims, &settings);
    let active_robots = RobotsPlan::new(site, &binding, &claims, &active);
    Ok(View {
        selected_revision,
        head_revision: h.head_revision,
        intended_revision: h.intended_revision,
        active_revision: state.settings_revision,
        settings,
        history: editorial::page(rows, size, |r| &r.id),
        draft_robots,
        active_robots,
    })
    }).await
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    /// Fresh UUID for the settings revision. Keep it on an identical retry.
    pub revision_id: String,
    /// Copy head_revision from public_settings_view, including null for the first save.
    pub expected_head: Option<String>,
    /// Complete settings draft. Start from public_settings_view to preserve values. Omitted fields
    /// reset to defaults.
    pub settings: Settings,
}
#[derive(schemars::JsonSchema, Serialize)]
pub struct Saved {
    pub status: &'static str,
    pub revision_id: String,
}
pub async fn save(actor: &Principal, site: Uuid, mut request: Save) -> Result<Saved> {
    accounts::authorize_site(actor, site, SiteCapability::Publish).await?;
    let id = store::identity(&request.revision_id)?;
    let parent = request
        .expected_head
        .as_deref()
        .map(store::identity)
        .transpose()?;
    let key = accounts::site_actor_key(actor);
    request.settings.validate(&binding(site).await?)?;
    let data = serde_json::to_value(&request.settings)?;
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |conn, tx|{
        accounts::admit_site_mutation(actor,site,SiteCapability::Publish).await?;
        let retained:Option<Revision>=db::query!(tx,"SELECT id::text AS id,parent_revision::text AS parent_revision,actor_key,created_at::text AS created_at,settings FROM public_settings_revisions WHERE id={id}::uuid").select_one_as().await?;
        if let Some(retained)=retained{
            let status=if retained.actor_key==key&&retained.parent_revision==parent&&serde_json::from_value::<Settings>(retained.settings)?==request.settings{"replayed"}else{"operation_conflict"};
            return Ok(Saved{status,revision_id:id});
        }
        let h=heads(conn).await?;
        if h.head_revision!=parent{return Ok(Saved{status:"head_conflict",revision_id:id});}
        request.settings.check_new_images(actor,site,conn,parent.as_deref()).await?;
        db::query!(tx,"INSERT INTO public_settings_revisions(id,parent_revision,actor_key,settings) VALUES({id}::uuid,{parent}::uuid,{key},{data}::jsonb)").statement().await?;
        db::query!(tx,"UPDATE public_settings_state SET head_revision={id}::uuid WHERE site_id=public.achrix_current_site()").statement().await?;
        Ok(Saved{status:"saved",revision_id:id})
    }).await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Select {
    pub revision_id: Option<String>,
    pub expected_intent: String,
    pub expected_generation: Option<String>,
}
pub async fn select(actor: &Principal, site: Uuid, request: Select) -> Result<String> {
    accounts::authorize_site(actor, site, SiteCapability::Publish).await?;
    let revision_id = request
        .revision_id
        .as_deref()
        .map(store::identity)
        .transpose()?;
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |conn, tx|{
        accounts::admit_site_mutation(actor,site,SiteCapability::Publish).await?;
        let s=store::state(conn).await?;
        if s.intent_version.to_string()!=request.expected_intent||s.active_generation!=request.expected_generation{return Err(laravel::abort_with(409,"publication_review_changed".to_owned()));}
        value(conn,revision_id.as_deref()).await?;
        let changed=db::query!(tx,"UPDATE public_settings_state SET intended_revision={revision_id}::uuid WHERE site_id=public.achrix_current_site() AND intended_revision IS DISTINCT FROM {revision_id}::uuid RETURNING true").scalar::<bool>().await?;
        if changed.is_none(){return Ok(s.intent_version.to_string());}
        let next=db::query!(tx,"UPDATE publication_state SET intent_version=intent_version+1 WHERE site_id=public.achrix_current_site() RETURNING intent_version").scalar::<i64>().await?.ok_or_else(||Error::msg("Missing site publication state"))?;
        Ok(next.to_string())
    }).await
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    #[test]
    fn menu_validation_covers_descendants_without_rewriting_drafts() -> Result<()> {
        let binding = Binding::parse("https://example.test/site")?;
        let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "navigation":[{"name":"Main","placement":"header","links":[
                {"label":"Read","href":"read","children":[{"label":"More","href":"more"}]}
            ]}]
        }))?;
        let draft = settings.clone();
        settings.validate(&binding)?;
        assert_eq!(settings, draft);
        for invalid in [
            "",
            "javascript:alert(1)",
            "https://user:pass@example.test",
            "bad\naddress",
        ] {
            let mut other = draft.clone();
            other.navigation[0].links[0].children[0].href = invalid.into();
            assert_eq!(
                other.validate(&binding).unwrap_err().to_string(),
                "invalid_navigation_link"
            );
        }
        settings.navigation[0].links[0].children[0].label = "خبر".into();
        assert!(settings.articles_differ(&draft));
        assert!(settings.archives_differ(&draft));
        settings.navigation[0].name.clear();
        assert!(settings.validate(&binding).is_err());
        Ok(())
    }
}
