// SPDX-License-Identifier: MPL-2.0
//! A single native Theme renderer for built-in and custom public presentation.
//! The application owns the semantic projection, canonical metadata and
//! resource policy. HTML templates only receive typed public values.
use super::settings::{Menu, MenuLink, NavLink, Placement, Settings, resolve_menus};
use crate::themes::typography;
use crate::{
    editorial::{
        document::{
            MediaRef, Rendered, escape,
            picture::{Picture, Slot, Thumbnail},
        },
        store::Revision,
    },
    sites::binding::Binding,
    themes::model::{self, Layout, ResourceKind, Theme},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use laravel::{Error, Result};
use minijinja::{Environment, Value};
use scraper::{Html, Selector};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};
use url::Url;

// Advance for changes to public semantics outside the checked examples.
// See the publication contract in docs/architecture.md.
const OUTPUT_VERSION: &str = "achrix.public-output.v11";
const REFERENCE_OUTPUT: &str = "09678f4ca6df27f4178952727295e415c2698bac7ac7d611ea1b3f48dbae6974";

pub(crate) fn identity() -> String {
    static ID: LazyLock<String> = LazyLock::new(|| {
        let mut hash = Sha256::new();
        for part in [
            OUTPUT_VERSION,
            REFERENCE_OUTPUT,
            typography::NAME.as_str(),
            include_str!("../../resources/themes/default/head.html"),
            include_str!("../../resources/themes/default/header.html"),
            include_str!("../../resources/themes/default/body.html"),
            include_str!("../../resources/themes/default/footer.html"),
            include_str!("../../resources/themes/default/site.css"),
            include_str!("../../resources/themes/default/site.js"),
        ] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        crate::digest::hex(&hash.finalize())
    });
    ID.clone()
}
pub(crate) struct Compiled {
    pub theme: Theme,
    env: Environment<'static>,
    custom_markup: bool,
    custom_layout: bool,
    resource_policy: bool,
}
impl Compiled {
    pub fn new(theme: Theme) -> Result<Self> {
        theme.validate()?;
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
        env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
        for (name, source) in theme
            .sources
            .files()
            .into_iter()
            .take(4)
            .map(|(name, source)| (name.to_owned(), source))
            .chain(theme.sources.templates())
        {
            env.add_template_owned(name.clone(), source.to_owned())
                .map_err(|e| crate::editorial::store::invalid(&format!("{name}: {e}")))?;
        }
        let custom_markup = theme.custom_markup();
        let custom_css = theme.stylesheet()? != model::Sources::builtin().css;
        Ok(Self {
            custom_markup,
            custom_layout: custom_markup || custom_css,
            resource_policy: theme.executable_capable()
                || custom_css
                || !theme.assets.is_empty()
                || !theme.external_resources.is_empty(),
            theme,
            env,
        })
    }
    fn slot(&self, name: &str, data: &Value) -> Result<String> {
        self.env
            .get_template(name)
            .and_then(|t| t.render(data.clone()))
            .map_err(|e| crate::editorial::store::invalid(&format!("{name}: {e}")))
    }
}
static DEFAULT: LazyLock<Arc<Compiled>> =
    LazyLock::new(|| Arc::new(Compiled::new(Theme::builtin()).expect("valid built-in Theme")));

#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct CardTerm {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub slug: String,
    pub url: String,
    pub direct: bool,
    pub primary: bool,
}
#[derive(Clone, Debug, Serialize, serde::Deserialize, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    pub byline: Option<String>,
    pub word_count: usize,
    pub reading_minutes: usize,
    pub terms: Vec<CardTerm>,
    pub thumbnail: Option<Thumbnail>,
    pub content_id: String,
    pub revision_id: String,
    pub title: String,
    pub description: String,
    pub route: String,
    pub kind: String,
    pub published_at: String,
    pub published_on: String,
    pub modified_at: String,
}
#[derive(Serialize)]
struct Listed<'a> {
    #[serde(flatten)]
    entry: &'a Entry,
    url: String,
}
#[derive(Serialize)]
struct Page<'a> {
    taxonomy: Option<&'a TaxonomyArchive<'a>>,
    kind: &'a str,
    title: &'a str,
    description: &'a str,
    language: &'a str,
    direction: &'a str,
    // Public address and preferred canonical are deliberately independent.
    url: &'a str,
    canonical: &'a str,
    seo_title: &'a str,
    seo_description: &'a str,
    #[serde(skip)]
    social_image: Option<(&'a str, &'a str)>,
    #[serde(skip)]
    noindex: bool,
    content_id: Option<&'a str>,
    revision_id: Option<&'a str>,
    published_at: Option<&'a str>,
    published_on: Option<&'a str>,
    modified_at: Option<&'a str>,
    template: Option<String>,
}
#[derive(Serialize)]
struct Site<'a> {
    title: &'a str,
    description: &'a str,
    logo: Option<&'a str>,
    favicon: Option<&'a str>,
    language: &'a str,
    direction: &'a str,
    base_address: &'a str,
    home: &'a str,
    home_label: &'a str,
    sitemap: &'a str,
    menus: &'a [Menu],
    navigation: Vec<&'a MenuLink>,
}
pub(super) struct Labels {
    pub home: &'static str,
    pub archive: &'static str,
    pub page: &'static str,
    pub previous: &'static str,
    pub next: &'static str,
    breadcrumb: &'static str,
    more: &'static str,
}

fn persian(language: &str) -> bool {
    language
        .split('-')
        .next()
        .is_some_and(|lang| lang.eq_ignore_ascii_case("fa"))
}

pub(super) fn labels(language: &str) -> &'static Labels {
    if persian(language) {
        &Labels {
            home: "خانه",
            archive: "بایگانی",
            page: "صفحه",
            previous: "صفحهٔ قبل",
            next: "صفحهٔ بعد",
            breadcrumb: "مسیر صفحه",
            more: "مطالب بیشتر",
        }
    } else {
        &Labels {
            home: "Home",
            archive: "Archive",
            page: "Page",
            previous: "Previous page",
            next: "Next page",
            breadcrumb: "Breadcrumb",
            more: "More content",
        }
    }
}

#[derive(Serialize, serde::Deserialize)]
pub(super) struct DiscoveryShell {
    head: String,
    before_query: String,
    after_query: String,
    footer: String,
}

pub(crate) struct Presentation {
    settings: Settings,
    logo: Option<String>,
    favicon: Option<String>,
    robots: String,
    home: String,
    sitemap: String,
    origin: String,
    pub theme: Arc<Compiled>,
    pub sections: BTreeMap<String, Vec<Entry>>,
    pub asset_base: Url,
    assets: BTreeMap<String, String>,
    css_url: Option<String>,
    js_url: Option<String>,
    inline_css: bool,
    private: bool,
    allow_external: bool,
}
pub(crate) fn asset_base(binding: &Binding, theme: &Theme) -> Result<Url> {
    Ok(Url::parse(&format!(
        "{}{}/{}/",
        binding.address().trim_end_matches('/'),
        super::THEME,
        theme.asset_identity()?
    ))?)
}
impl Presentation {
    pub(crate) fn new(
        binding: &Binding,
        settings: &Settings,
        theme: Option<Theme>,
    ) -> Result<Self> {
        let theme = match theme {
            Some(theme) => Arc::new(Compiled::new(theme)?),
            None => Arc::clone(&DEFAULT),
        };
        let base = asset_base(binding, &theme.theme)?;
        Self::with_theme(binding, settings, theme, base, false, false, true)
    }
    fn with_theme(
        binding: &Binding,
        settings: &Settings,
        theme: Arc<Compiled>,
        asset_base: Url,
        inline_css: bool,
        private: bool,
        allow_external: bool,
    ) -> Result<Self> {
        let assets = theme
            .theme
            .assets
            .keys()
            .map(|path| Ok((path.clone(), model::asset_url(&asset_base, path)?)))
            .collect::<Result<_>>()?;
        let css_url = (!inline_css && !theme.theme.stylesheet()?.trim().is_empty())
            .then(|| asset_base.join("site.css").map(|v| v.to_string()))
            .transpose()?;
        let js_url = (!theme.theme.sources.javascript.trim().is_empty())
            .then(|| asset_base.join("site.js").map(|v| v.to_string()))
            .transpose()?;
        let mut resolved = settings.clone();
        resolve_menus(binding, &mut resolved.navigation)?;
        Ok(Self {
            settings: resolved,
            logo: None,
            favicon: None,
            robots: if private {
                "noindex, nofollow, noarchive".into()
            } else {
                settings.discovery.meta()
            },
            home: format!("{}/", binding.address().trim_end_matches('/')),
            sitemap: if private || settings.discovery.noindex {
                String::new()
            } else {
                format!("{}/sitemap.xml", binding.address().trim_end_matches('/'))
            },
            sections: Default::default(),
            origin: binding.origin().into(),
            theme,
            asset_base,
            assets,
            css_url,
            js_url,
            inline_css,
            private,
            allow_external,
        })
    }
    pub(crate) fn isolated(
        binding: &Binding,
        settings: &Settings,
        theme: Theme,
        asset_base: Url,
        allow_external: bool,
    ) -> Result<Self> {
        Self::with_theme(
            binding,
            settings,
            Arc::new(Compiled::new(theme)?),
            asset_base,
            false,
            true,
            allow_external,
        )
    }
    // Retained listing entries hold absolute responsive URLs. Rebase only
    // the typed Media slots, never arbitrary strings in text or Theme code.
    pub(crate) fn preview_picture(&self, picture: &mut Picture) -> Result<()> {
        let prefix = format!("{}{}", self.home, &super::MEDIA[1..]);
        for c in std::iter::once(&mut picture.fallback).chain(&mut picture.variants) {
            let tail = c
                .url
                .strip_prefix(&prefix)
                .and_then(|v| v.strip_prefix('/'))
                .ok_or_else(|| Error::msg("Invalid projected Media address"))?;
            c.url = self.asset_base.join(&format!("covers/{tail}"))?.to_string();
        }
        Ok(())
    }
    pub(crate) fn preview_cards(&self, cards: &mut [Entry]) -> Result<()> {
        for card in cards {
            if let Some(thumb) = card.thumbnail.as_mut() {
                self.preview_picture(&mut thumb.picture)?;
            }
        }
        Ok(())
    }
    pub(crate) fn resolve_identity(
        &mut self,
        mut url: impl FnMut(&str, &MediaRef) -> Result<String>,
    ) -> Result<()> {
        self.logo = self
            .settings
            .logo
            .as_ref()
            .map(|image| url("logo", image))
            .transpose()?;
        self.favicon = self
            .settings
            .favicon
            .as_ref()
            .map(|image| url("favicon", image))
            .transpose()?;
        Ok(())
    }
    pub(super) fn settings(&self) -> &Settings {
        &self.settings
    }
    pub(crate) fn custom_markup(&self) -> bool {
        self.theme.custom_markup
    }
    pub(crate) fn has_not_found(&self) -> bool {
        self.theme
            .theme
            .sources
            .layouts
            .contains_key(&Layout::NotFound)
    }
    pub(super) fn custom_layout(&self) -> bool {
        self.theme.custom_layout
    }
    pub(super) fn labels(&self) -> &'static Labels {
        labels(&self.settings.language)
    }
    fn home_label(&self, language: &str) -> &str {
        if self.settings.title.is_empty() {
            labels(language).home
        } else {
            &self.settings.title
        }
    }
    fn site(&self, language: &str) -> Site<'_> {
        Site {
            title: &self.settings.title,
            logo: self.logo.as_deref(),
            favicon: self.favicon.as_deref(),
            description: &self.settings.description,
            language: &self.settings.language,
            direction: self.settings.direction.as_str(),
            base_address: &self.home,
            home: &self.home,
            home_label: self.home_label(language),
            sitemap: &self.sitemap,
            menus: &self.settings.navigation,
            navigation: self
                .settings
                .navigation
                .iter()
                .filter(|menu| menu.placement == Placement::Header)
                .flat_map(|menu| &menu.links)
                .collect(),
        }
    }
    /// Request-dependent pages use only built-in, autoescaped templates,
    /// the published identity, and safe appearance settings. No custom
    /// scripts, resources or markup can observe a visitor's search query.
    pub(super) fn discovery_shell(&self) -> Result<DiscoveryShell> {
        let language = &self.settings.language;
        let data = minijinja::context! {
            site => self.site(language),
            page => minijinja::context! { language => language },
        };
        let header = DEFAULT.slot("header.html", &data)?;
        // Split on built-in markup that escaped menu labels cannot supply.
        // The adapter inserts only an escaped value attribute at this point.
        let (before, after) = header
            .split_once(r#"<input type="search""#)
            .ok_or_else(|| Error::msg("Missing built-in search input"))?;
        let mut head = format!(
            "<style>{}{}{}</style>",
            typography::site_css(&self.asset_base)?,
            DEFAULT.theme.sources.css,
            self.theme.theme.appearance_css()?
        );
        if let Some(icon) = &self.favicon {
            head.push_str(&format!(r#"<link rel="icon" href="{}">"#, escape(icon)));
        }
        Ok(DiscoveryShell {
            head,
            before_query: format!(r#"{before}<input type="search""#),
            after_query: after.into(),
            footer: DEFAULT.slot("footer.html", &data)?,
        })
    }
    fn data(&self, page: &Page<'_>, body: &Body, entries: &[Entry]) -> Value {
        let listed = |items: &[Entry]| {
            Value::from_serialize(
                items
                    .iter()
                    .map(|entry| Listed {
                        entry,
                        url: format!("{}{}", self.origin, entry.route),
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let fragments = body
            .parts
            .iter()
            .map(|(name, value)| (*name, Value::from_safe_string(value.clone())))
            .collect::<Value>();
        let example = (self.private && page.content_id == Some("sample") && page.kind == "post")
            .then(|| Entry {
                content_id: "example-peer".into(),
                revision_id: "example-peer".into(),
                title: "Example related post".into(),
                kind: "post".into(),
                route: format!(
                    "{}example-peer",
                    self.home.strip_prefix(&self.origin).unwrap_or("/")
                ),
                published_at: "2026-01-01".into(),
                published_on: "2026-01-01".into(),
                modified_at: "2026-01-01".into(),
                byline: Some("Example author".into()),
                description: "Sample content".into(),
                word_count: 2,
                reading_minutes: 1,
                ..Default::default()
            });
        let sections = self
            .theme
            .theme
            .sections()
            .map(|(key, section)| {
                let applies = match section {
                    model::Section::Related { .. } => page.kind == "post",
                    _ => page.kind == "home",
                };
                let items = if !applies {
                    &[][..]
                } else if let Some(cards) = self.sections.get(key) {
                    cards.as_slice()
                } else if self.private {
                    match section {
                        model::Section::Related { count: Some(0) }
                        | model::Section::Latest { count: Some(0), .. }
                        | model::Section::Tag { count: Some(0), .. }
                        | model::Section::Category { count: Some(0), .. } => &[],
                        model::Section::Selected { items } if items.is_empty() => &[],
                        model::Section::Related { .. } => example.as_slice(),
                        _ => entries,
                    }
                } else {
                    &[]
                };
                (key, listed(items))
            })
            .collect::<Value>();
        minijinja::context! {
            site=>self.site(page.language),page=>page,
            entries=>listed(entries), sections=>sections,
            body=>Value::from_safe_string(body.html.clone()),
            article=>fragments.clone(), listing=>fragments,
            settings=>&self.theme.theme.settings,assets=>&self.assets
        }
    }
}
/// Ordinary layouts render the whole document. Custom layouts may instead
/// place the same escaped fragments individually, in any order.
struct Body {
    html: String,
    template: Option<String>,
    parts: BTreeMap<&'static str, String>,
}
impl Body {
    fn article(
        revision: &Revision,
        date: String,
        rendered: Rendered,
        presentation: &Presentation,
    ) -> Self {
        let title = format!("<h1>{}</h1>", escape(&revision.title));
        let byline = rendered
            .byline
            .map(|s| format!("<p class=\"achrix-byline\">{}</p>", escape(&s)))
            .unwrap_or_default();
        let choice = rendered.template.filter(|key| {
            revision.kind == "page"
                && presentation
                    .theme
                    .theme
                    .page_templates()
                    .any(|(k, _)| k == key)
        });
        let template = choice
            .as_ref()
            .map(|k| format!(" data-template=\"{}\"", escape(k)))
            .unwrap_or_default();
        let html = format!(
            "<article data-achrix-content{template}>{title}{date}{byline}{}{}</article>",
            rendered.featured, rendered.content
        );
        let mut parts = BTreeMap::new();
        if presentation.custom_markup() {
            for (name, mut part) in [
                ("title", title),
                ("date", date),
                ("byline", byline),
                ("featured", rendered.featured),
                ("content", rendered.content),
            ] {
                if let Some(i) = part.find('>') {
                    part.insert_str(i, &format!(" data-achrix-part=\"{name}\""));
                }
                parts.insert(name, part);
            }
        }
        Self {
            html,
            parts,
            template: choice,
        }
    }
}
fn structured(value: serde_json::Value) -> Result<String> {
    Ok(serde_json::to_string(&value)?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026"))
}
fn selector(value: &str) -> Selector {
    Selector::parse(value).expect("constant HTML selector")
}
fn html_error(message: &str) -> Error {
    crate::editorial::store::invalid(message)
}
fn inline_hash(value: &str) -> String {
    format!(
        "'sha256-{}'",
        STANDARD.encode(Sha256::digest(value.as_bytes()))
    )
}

// Validate the actual rendered DOM for custom markup. In particular a body
// hidden in a comment/script or replaced by unrelated markup is not a
// successful semantic projection. Built-in markup is tested once, rather
// than parsing every known built-in page again.
fn validate_markup(
    html: &str,
    page: &Page<'_>,
    body: &Body,
    robots: &str,
    structured: Option<&str>,
) -> Result<()> {
    let document = Html::parse_document(html);
    let required = selector("[data-achrix-content], [data-achrix-part]");
    let target: Vec<_> = document.select(&required).collect();
    let split = target
        .iter()
        .any(|n| n.value().attr("data-achrix-part").is_some());
    let expected = if split {
        Html::parse_fragment(&body.parts.values().map(String::as_str).collect::<String>())
    } else {
        Html::parse_fragment(&body.html)
    };
    let sources: Vec<_> = expected.select(&required).collect();
    if sources.is_empty()
        || target.len() != sources.len()
        || !sources.iter().all(|source| {
            let name = source.value().attr("data-achrix-part");
            target.iter().any(|node| {
                node.value().attr("data-achrix-part") == name
                    && node.html() == source.html()
                    // HTML template fragments are inert, even under body.
                    && node.ancestors().filter_map(|ancestor| ancestor.value().as_element())
                        .take_while(|element| element.name()!="template")
                        .any(|element| element.name()=="body")
            })
        })
    {
        return Err(html_error(
            "The layout must render the complete body or each article part exactly once as document content",
        ));
    }
    let root = document.root_element();
    if root.value().attr("lang") != Some(page.language)
        || root.value().attr("dir") != Some(page.direction)
    {
        return Err(html_error(
            "Theme markup changed the required document language or direction",
        ));
    }
    for (query, attr, value) in [
        ("link[rel~='canonical' i]", "href", page.canonical),
        (
            "meta[name='description' i]",
            "content",
            page.seo_description,
        ),
    ] {
        let nodes: Vec<_> = document.select(&selector(query)).collect();
        let expected = if attr == "href" && page.kind == "404" {
            0
        } else {
            1
        };
        if nodes.len() != expected
            || nodes
                .first()
                .is_some_and(|node| node.value().attr(attr) != Some(value))
        {
            return Err(html_error(
                "Theme markup changed required canonical or description metadata",
            ));
        }
    }
    let titles: Vec<_> = document.select(&selector("title")).collect();
    if titles.len() != 1 || titles[0].text().collect::<String>() != page.seo_title {
        return Err(html_error(
            "Theme markup changed the required document title",
        ));
    }
    let robot_nodes: Vec<_> = document
        .select(&selector("meta[name='robots' i]"))
        .collect();
    if robot_nodes.len() != usize::from(!robots.is_empty())
        || robot_nodes
            .first()
            .is_some_and(|node| node.value().attr("content") != Some(robots))
    {
        return Err(html_error(
            "Theme markup changed required discovery metadata",
        ));
    }
    let structured_nodes: Vec<_> = document
        .select(&selector("[data-achrix-structured]"))
        .collect();
    if structured_nodes.len() != usize::from(structured.is_some())
        || structured_nodes.first().is_some_and(|node| {
            node.value().name() != "script"
                || node.value().attr("type") != Some("application/ld+json")
                || node.text().collect::<String>() != structured.unwrap_or_default()
        })
        || document
            .select(&selector(
                "base,meta[http-equiv='content-security-policy' i],meta[http-equiv='refresh' i]",
            ))
            .next()
            .is_some()
    {
        return Err(html_error(
            "Theme markup conflicts with application-owned metadata or resource policy",
        ));
    }
    Ok(())
}
type Directives = BTreeMap<&'static str, BTreeSet<String>>;

fn resource_directives(theme: &Theme, private: bool, allow_external: bool) -> Directives {
    let mut directives: Directives = BTreeMap::new();
    for kind in [
        ResourceKind::Script,
        ResourceKind::Style,
        ResourceKind::Image,
        ResourceKind::Font,
        ResourceKind::Connect,
        ResourceKind::Media,
        ResourceKind::Frame,
        ResourceKind::Form,
    ] {
        let mut values = BTreeSet::from(["'self'".to_owned()]);
        if matches!(
            kind,
            ResourceKind::Image | ResourceKind::Font | ResourceKind::Media
        ) {
            values.insert("data:".into());
        }
        if allow_external && let Some(origins) = theme.external_resources.get(&kind) {
            values.extend(origins.iter().cloned());
        }
        if private && !allow_external && kind == ResourceKind::Form {
            values = BTreeSet::from(["'none'".into()]);
        }
        directives.insert(kind.directive(), values);
    }
    directives
}
fn attribute_hash(directives: &mut Directives, name: &str, value: &str) {
    let directive = if name == "style" {
        Some("style-src-attr")
    } else if name.starts_with("on") {
        Some("script-src-attr")
    } else {
        None
    };
    if let Some(directive) = directive {
        directives
            .entry(directive)
            .or_insert_with(|| BTreeSet::from(["'unsafe-hashes'".into()]))
            .insert(inline_hash(value));
    }
}
fn serialize_policy(directives: Directives) -> String {
    let mut result = "default-src 'none'; base-uri 'none'; object-src 'none'".to_owned();
    for (name, values) in directives {
        result.push_str(&format!(
            "; {name} {}",
            values.into_iter().collect::<Vec<_>>().join(" ")
        ));
    }
    result
}

pub(crate) fn policy(html: &str, presentation: &Presentation) -> Result<String> {
    let document = Html::parse_document(html);
    let mut directives = resource_directives(
        &presentation.theme.theme,
        presentation.private,
        presentation.allow_external,
    );
    for script in document.select(&selector("script:not([src])")) {
        // Data scripts (including canonical JSON-LD) do not execute.
        let ty = script
            .value()
            .attr("type")
            .unwrap_or("")
            .to_ascii_lowercase();
        if ty.is_empty()
            || matches!(
                ty.as_str(),
                "module" | "text/javascript" | "application/javascript" | "importmap"
            )
        {
            directives
                .get_mut("script-src")
                .unwrap()
                .insert(inline_hash(&script.text().collect::<String>()));
        }
    }
    for style in document.select(&selector("style")) {
        directives
            .get_mut("style-src")
            .unwrap()
            .insert(inline_hash(&style.text().collect::<String>()));
    }
    // Exact inline style declarations and event-handler source, where
    // deliberately authored, use CSP hashes rather than blanket unsafe-inline.
    for node in document.select(&selector("*")) {
        for (name, value) in node.value().attrs() {
            attribute_hash(&mut directives, name, value);
        }
    }
    Ok(serialize_policy(directives))
}

/// Standalone SVG is XML, not HTML. Use the exact decoded XML text and
/// the same declaration/inline-hash policy as the owning document.
pub(crate) fn svg_policy(
    svg: &str,
    theme: &Theme,
    private: bool,
    allow_external: bool,
) -> Result<String> {
    let document = roxmltree::Document::parse(svg)
        .map_err(|e| html_error(&format!("Invalid retained SVG: {e}")))?;
    let mut directives = resource_directives(theme, private, allow_external);
    for node in document.descendants().filter(|node| node.is_element()) {
        if matches!(
            node.tag_name().namespace(),
            Some("http://www.w3.org/2000/svg" | "http://www.w3.org/1999/xhtml")
        ) {
            let directive = match node.tag_name().name() {
                "script" => Some("script-src"),
                "style" => Some("style-src"),
                _ => None,
            };
            if let Some(directive) = directive {
                let text = node
                    .children()
                    .filter_map(|child| child.is_text().then(|| child.text()).flatten())
                    .collect::<String>();
                directives
                    .get_mut(directive)
                    .expect("resource class")
                    .insert(inline_hash(&text));
            }
        }
        for attr in node.attributes() {
            if attr.namespace().is_none() {
                attribute_hash(&mut directives, attr.name(), attr.value());
            }
        }
    }
    Ok(serialize_policy(directives))
}

fn render(
    page: Page<'_>,
    body: Body,
    entries: &[Entry],
    structured: Option<String>,
    presentation: &Presentation,
) -> Result<Vec<u8>> {
    let data = presentation.data(&page, &body, entries);
    let compiled = &presentation.theme;
    let mut head = String::from(
        "<meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">",
    );
    head.push_str(&format!(
        "<title>{}</title><meta name=\"description\" content=\"{}\">",
        escape(page.seo_title),
        escape(page.seo_description)
    ));
    // A generation-wide error page represents no particular public URL.
    if page.kind != "404" {
        head.push_str(&format!(
            r#"<link rel="canonical" href="{}">"#,
            escape(page.canonical)
        ));
    }
    if !presentation.private {
        head.push_str(&format!(
            r#"<link rel="alternate" type="application/rss+xml" href="{}?feed=rss">"#,
            escape(&presentation.home)
        ));
    }
    let kind = if page.kind == "post" {
        "article"
    } else {
        "website"
    };
    let mut social = vec![
        ("og:type", kind),
        ("og:title", page.seo_title),
        ("og:description", page.seo_description),
    ];
    if page.kind != "404" {
        social.push(("og:url", page.canonical));
    }
    let card = if let Some((url, alt)) = page.social_image {
        social.push(("og:image", url));
        social.push(("og:image:alt", alt));
        "summary_large_image"
    } else {
        "summary"
    };
    for (key, value) in social {
        head.push_str(&format!(
            r#"<meta property="{key}" content="{}">"#,
            escape(value)
        ));
    }
    head.push_str(&format!(r#"<meta name="twitter:card" content="{card}">"#));
    let robots = if !presentation.private && page.noindex {
        let mut discovery = presentation.settings.discovery.clone();
        discovery.noindex = true;
        discovery.meta()
    } else {
        presentation.robots.clone()
    };
    if !robots.is_empty() {
        head.push_str(&format!(
            "<meta name=\"robots\" content=\"{}\">",
            escape(&robots)
        ));
    }
    if let Some(value) = &structured {
        head.push_str(&format!(
            "<script data-achrix-structured type=\"application/ld+json\">{value}</script>"
        ));
    }
    if let Some(icon) = &presentation.favicon {
        head.push_str(&format!(r#"<link rel="icon" href="{}">"#, escape(icon)));
    }
    let face = if presentation.inline_css {
        typography::management_css()
    } else {
        typography::site_css(&presentation.asset_base)?
    };
    // Low specificity leaves explicit Theme typography in control.
    head.push_str(&format!("<style>{face}:where(html){{font-family:Vazirmatn,serif}}:where(code,kbd,samp,pre){{font-family:Vazirmatn,monospace}}:where(button,input,select,textarea){{font-family:inherit}}</style>"));
    if let Some(css) = &presentation.css_url {
        head.push_str(&format!(
            "<link rel=\"stylesheet\" href=\"{}\">",
            escape(css)
        ));
    }
    if presentation.inline_css {
        head.push_str(&format!("<style>{}</style>", compiled.theme.stylesheet()?));
    }
    head.push_str(&compiled.slot("head.html", &data)?);
    let layout = Layout::from_kind(page.kind)
        .filter(|kind| compiled.theme.sources.layouts.contains_key(kind))
        .map(Layout::path);
    let mut markup = format!(
        "<!doctype html>\n<html lang=\"{}\" dir=\"{}\"><head>{head}</head>\n<body>{}{}{}",
        escape(page.language),
        escape(page.direction),
        compiled.slot("header.html", &data)?,
        compiled.slot(layout.as_deref().unwrap_or("body.html"), &data)?,
        compiled.slot("footer.html", &data)?
    );
    if let Some(js) = &presentation.js_url {
        markup.push_str(&format!(
            "<script type=\"module\" src=\"{}\"></script>",
            escape(js)
        ));
    }
    markup.push_str("</body></html>");
    if compiled.custom_markup {
        validate_markup(&markup, &page, &body, &robots, structured.as_deref())?;
    }
    if compiled.resource_policy || presentation.private && !presentation.inline_css {
        let csp = policy(&markup, presentation)?;
        // First insertion is in the application-owned head, before any
        // author-controlled markup or executable resource is encountered.
        let at = markup.find("<head>").expect("application head") + "<head>".len();
        markup.insert_str(
            at,
            &format!(
                "<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">",
                escape(&csp)
            ),
        );
    }
    Ok(markup.into_bytes())
}
fn breadcrumb_data<'a>(links: impl IntoIterator<Item = (&'a str, &'a str)>) -> serde_json::Value {
    let items=links.into_iter().enumerate().map(|(i,(name,url))| {
        serde_json::json!({"@type":"ListItem","position":i+1,"name":name,"item":url})
    }).collect::<Vec<_>>();
    serde_json::json!({"@type":"BreadcrumbList","itemListElement":items})
}

fn article_data(page: &Page<'_>, body: &Rendered, presentation: &Presentation) -> Result<String> {
    let ty = crate::editorial::kind::definition(page.kind)
        .ok_or_else(|| Error::msg("Unknown publication content kind"))?
        .structured_type;
    let mut data = serde_json::json!({"@context":"https://schema.org","@type":ty,
        "headline":page.title,"name":page.seo_title,"description":page.seo_description,
        "url":page.canonical,"inLanguage":page.language,
        "datePublished":page.published_at,"dateModified":page.modified_at});
    if let Some(byline) = &body.byline {
        // The byline supplies a name, but no verified entity type.
        data["author"] = serde_json::json!({"name":byline});
    }
    if let Some((image, _)) = page.social_image {
        data["image"] = image.into();
    }
    let mut links: Vec<_> = body
        .breadcrumbs
        .iter()
        .map(|(name, url)| (name.as_str(), url.as_str()))
        .collect();
    if links.is_empty() {
        links.push((
            presentation.home_label(page.language),
            presentation.home.as_str(),
        ));
    }
    links.push((page.title, page.url));
    let trail = breadcrumb_data(links);
    if ty == "WebPage" {
        data["breadcrumb"] = trail;
    } else {
        data["mainEntityOfPage"] =
            serde_json::json!({"@type":"WebPage","@id":page.canonical,"breadcrumb":trail});
    }
    structured(data)
}

pub(crate) fn article(
    revision: &Revision,
    entry: &Entry,
    canonical: &Url,
    body: Rendered,
    presentation: &Presentation,
) -> Result<Vec<u8>> {
    render_item(revision, Some(entry), canonical, body, presentation)
}

fn render_item(
    revision: &Revision,
    entry: Option<&Entry>,
    address: &Url,
    mut body: Rendered,
    presentation: &Presentation,
) -> Result<Vec<u8>> {
    let seo = std::mem::take(&mut body.seo);
    let mut page = Page {
        taxonomy: None,
        kind: &revision.kind,
        title: &revision.title,
        description: &revision.description,
        language: &revision.language,
        direction: &revision.direction,
        url: address.as_str(),
        canonical: seo.canonical.as_ref().unwrap_or(address).as_str(),
        seo_title: seo.title.as_deref().unwrap_or(&revision.title),
        seo_description: seo.description.as_deref().unwrap_or_else(|| {
            if revision.description.trim().is_empty() {
                seo.excerpt.as_deref().unwrap_or_default()
            } else {
                &revision.description
            }
        }),
        social_image: seo
            .image
            .as_ref()
            .map(|(url, alt)| (url.as_str(), alt.as_str())),
        noindex: seo.noindex,
        content_id: Some(&revision.content_id),
        revision_id: Some(&revision.revision_id),
        published_at: entry.map(|v| v.published_at.as_str()),
        published_on: entry.map(|v| v.published_on.as_str()),
        modified_at: entry.map(|v| v.modified_at.as_str()),
        template: None,
    };
    let data = entry
        .map(|_| article_data(&page, &body, presentation))
        .transpose()?;
    let date = if let Some(entry) = entry {
        format!(
            "<p><time datetime=\"{}\">{}</time></p>",
            escape(&entry.published_at),
            escape(&entry.published_on)
        )
    } else {
        let fa = persian(&revision.language);
        format!(
            "<p><strong>{}</strong></p><details><summary>{}</summary><p dir=\"ltr\">{}</p></details>",
            if fa {
                "پیش‌نمایش خصوصی محتوای ذخیره‌شده؛ ظاهر سایت ممکن است متفاوت باشد."
            } else {
                "Private saved-revision preview · The published design may differ."
            },
            if fa { "نسخه" } else { "Revision" },
            escape(&revision.revision_id)
        )
    };
    let body = Body::article(revision, date, body, presentation);
    page.template = body.template.clone();
    render(page, body, &[], data, presentation)
}
pub(crate) fn collection(
    title: &str,
    canonical: &str,
    entries: &[Entry],
    navigation: &[(String, String)],
    presentation: &Presentation,
    is_home: bool,
) -> Result<Vec<u8>> {
    collection_page(
        title,
        canonical,
        entries,
        navigation,
        presentation,
        is_home,
        None,
    )
}
#[derive(Serialize)]
pub(crate) struct TaxonomyArchive<'a> {
    pub id: &'a str,
    pub kind: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub seo_title: &'a str,
    pub seo_description: &'a str,
    pub noindex: bool,
    pub image: Option<&'a str>,
    pub picture: Option<&'a Picture>,
    pub breadcrumbs: Vec<NavLink>,
    pub number: i32,
}

pub(super) fn breadcrumbs(links: &[NavLink], labels: &Labels) -> String {
    if links.is_empty() {
        return String::new();
    }
    let mut html = format!(
        r#"<nav aria-label="{}" class="achrix-breadcrumb"><ol>"#,
        labels.breadcrumb
    );
    for link in links {
        html.push_str(&format!(
            r#"<li><a href="{}">{}</a></li>"#,
            escape(&link.href),
            escape(&link.label)
        ));
    }
    html.push_str("</ol></nav>");
    html
}

pub(crate) fn collection_page(
    title: &str,
    canonical: &str,
    entries: &[Entry],
    navigation: &[(String, String)],
    presentation: &Presentation,
    is_home: bool,
    taxonomy: Option<&TaxonomyArchive<'_>>,
) -> Result<Vec<u8>> {
    let title = if is_home {
        presentation.home_label(&presentation.settings.language)
    } else {
        title
    };
    let mut private_entries;
    let entries = if presentation.private {
        private_entries = entries.to_vec();
        presentation.preview_cards(&mut private_entries)?;
        &private_entries[..]
    } else {
        entries
    };
    let mut body = String::from("<section data-achrix-content>");
    if let Some(t) = taxonomy {
        body.push_str(&breadcrumbs(&t.breadcrumbs, presentation.labels()));
        body.push_str(&format!("<h1>{}</h1>", escape(t.name)));
        if let Some(image) = t.picture {
            // This decorative banner immediately follows the term heading.
            body.push_str(&image.render("", Slot::Content, true, presentation.custom_layout()));
        }
        if !t.description.is_empty() {
            body.push_str(&format!("<p>{}</p>", escape(t.description)));
        }
    } else {
        body.push_str(&format!("<h1>{}</h1>", escape(title)));
    }
    let mut parts = BTreeMap::new();
    if presentation.custom_markup() {
        parts.insert(
            "header",
            body.replacen("data-achrix-content", r#"data-achrix-part="header""#, 1) + "</section>",
        );
    }
    body.push_str("<ul>");
    let mut priority = taxonomy.is_none_or(|t| t.picture.is_none());
    for entry in entries {
        body.push_str("<li>");
        if let Some(thumbnail) = &entry.thumbnail {
            body.push_str(&thumbnail.picture.render(
                &thumbnail.alt,
                Slot::Thumbnail,
                priority,
                presentation.custom_layout(),
            ));
            priority = false;
        }
        body.push_str(&format!(
            "<a href=\"{}\">{}</a>{}</li>",
            escape(&format!("{}{}", presentation.origin, entry.route)),
            escape(&entry.title),
            if entry.description.is_empty() {
                String::new()
            } else {
                format!("<p>{}</p>", escape(&entry.description))
            }
        ));
    }
    body.push_str("</ul>");
    let nav_start = body.len();
    body.push_str(&format!(
        r#"<nav aria-label="{}"><ul>"#,
        presentation.labels().more
    ));
    for (url, label) in navigation {
        body.push_str(&format!(
            "<li><a href=\"{}\">{}</a></li>",
            escape(url),
            escape(label)
        ));
    }
    body.push_str("</ul></nav>");
    if presentation.custom_markup() {
        parts.insert(
            "navigation",
            body[nav_start..].replacen("<nav", r#"<nav data-achrix-part="navigation""#, 1),
        );
    }
    body.push_str("</section>");
    let archive_description;
    let description = if is_home {
        &presentation.settings.description
    } else if let Some(t) = taxonomy {
        if t.seo_description.is_empty() {
            t.description
        } else {
            t.seo_description
        }
    } else if let Some(first) = entries.first() {
        // The page's newest title distinguishes numbered archives even
        // without a configured site description. Keep original date labels.
        archive_description = format!("{title} — {}", first.title);
        &archive_description
    } else {
        ""
    };
    let data = taxonomy
        .filter(|t| !t.breadcrumbs.is_empty())
        .map(|t| {
            let mut data = breadcrumb_data(
                t.breadcrumbs
                    .iter()
                    .map(|link| (link.label.as_str(), link.href.as_str()))
                    .chain([(t.name, canonical)]),
            );
            data["@context"] = "https://schema.org".into();
            structured(data)
        })
        .transpose()?;
    render(
        Page {
            taxonomy,
            kind: taxonomy.map_or(if is_home { "home" } else { "archive" }, |t| t.kind),
            title,
            description,
            url: canonical,
            seo_title: title,
            seo_description: description,
            social_image: taxonomy.and_then(|t| t.image).map(|url| (url, "")),
            noindex: taxonomy.is_some_and(|t| t.noindex),
            language: &presentation.settings.language,
            direction: presentation.settings.direction.as_str(),
            canonical,
            content_id: None,
            revision_id: None,
            published_at: None,
            published_on: None,
            modified_at: None,
            template: None,
        },
        Body {
            html: body,
            template: None,
            parts,
        },
        entries,
        data,
        presentation,
    )
}
pub(crate) fn preview(
    binding: &Binding,
    revision: &Revision,
    canonical: &Url,
    body: Rendered,
) -> Result<String> {
    // The retained content-only preview uses the same default renderer,
    // remains code-free and never acquires an executable Theme.
    let presentation = Presentation::with_theme(
        binding,
        &Settings::default(),
        Arc::clone(&DEFAULT),
        canonical.clone(),
        true,
        true,
        false,
    )?;
    preview_article(revision, canonical, body, &presentation)
}
pub(crate) fn preview_article(
    revision: &Revision,
    canonical: &Url,
    body: Rendered,
    presentation: &Presentation,
) -> Result<String> {
    let bytes = render_item(revision, None, canonical, body, presentation)?;
    String::from_utf8(bytes).map_err(|e| Error::msg(format!("Preview encoding: {e}")))
}
/// Use the published error settings, never the visitor's request path.
/// Only a declared layout replaces the adapter's built-in error page.
pub(crate) fn not_found(presentation: &Presentation) -> Result<Vec<u8>> {
    if !presentation.has_not_found() {
        return Err(crate::editorial::store::invalid("Missing 404 layout"));
    }
    let settings = &presentation.settings;
    let fa = persian(&settings.language);
    let title = if !settings.not_found_title.is_empty() {
        &settings.not_found_title
    } else if fa {
        "صفحه پیدا نشد"
    } else {
        "Page not found"
    };
    let message = if !settings.not_found_message.is_empty() {
        &settings.not_found_message
    } else if fa {
        "نشانی را بررسی کنید یا به صفحهٔ اصلی برگردید."
    } else {
        "Check the address or return to the home page."
    };
    render(
        Page {
            kind: "404",
            title,
            description: message,
            seo_title: title,
            seo_description: message,
            language: &settings.language,
            direction: settings.direction.as_str(),
            url: "",
            canonical: "",
            noindex: true,
            taxonomy: None,
            social_image: None,
            content_id: None,
            revision_id: None,
            published_at: None,
            published_on: None,
            modified_at: None,
            template: None,
        },
        Body {
            html: format!(
                "<section data-achrix-content><h1>{}</h1><p>{}</p></section>",
                escape(title),
                escape(message)
            ),
            template: None,
            parts: Default::default(),
        },
        &[],
        None,
        presentation,
    )
}

pub(crate) fn sample(presentation: &Presentation) -> Result<Vec<u8>> {
    sample_layout(presentation, Layout::Home)
}

/// All examples go through the real renderers, with synthetic public data.
pub(crate) fn sample_layout(presentation: &Presentation, layout: Layout) -> Result<Vec<u8>> {
    if layout == Layout::NotFound {
        return not_found(presentation);
    }
    let home = Url::parse(&presentation.home)?;
    let address = home.join("example")?;
    if matches!(layout, Layout::Post | Layout::Page) {
        let saved = Revision {
            trashed: false,
            content_id: "sample".into(),
            revision_id: "sample".into(),
            head_revision: "sample".into(),
            parent_revision: None,
            schema_version: 1,
            kind: layout.kind().into(),
            title: format!("Example {}", layout.kind()),
            description: "Sample content".into(),
            route: address.path().into(),
            language: presentation.settings.language.clone(),
            direction: presentation.settings.direction.as_str().into(),
            terms: serde_json::json!([]),
            document: serde_json::Value::Null,
            actor_key: String::new(),
            created_at: "2026-01-01".into(),
        };
        return render_item(
            &saved,
            None,
            &address,
            Rendered {
                content: "<div><p>Sample content</p></div>".into(),
                byline: Some("Example author".into()),
                ..Default::default()
            },
            presentation,
        );
    }
    let entries = [Entry {
        byline: Some("Example author".into()),
        word_count: 2,
        reading_minutes: 1,
        terms: vec![],
        thumbnail: None,
        content_id: "sample".into(),
        revision_id: "sample".into(),
        title: "Example post".into(),
        description: "Sample content".into(),
        route: address.path().into(),
        kind: "post".into(),
        published_at: "2026-01-01".into(),
        published_on: "2026-01-01".into(),
        modified_at: "2026-01-01".into(),
    }];
    let archive = home.join(&format!("{}/example", layout.kind()))?;
    let taxonomy = matches!(layout, Layout::Category | Layout::Tag).then(|| TaxonomyArchive {
        id: "sample",
        kind: layout.kind(),
        name: "Example term",
        description: "Example term description",
        seo_title: "Example term",
        seo_description: "",
        noindex: layout == Layout::Tag,
        image: None,
        picture: None,
        breadcrumbs: vec![],
        number: 1,
    });
    if layout == Layout::Home {
        return collection(
            "Home",
            &presentation.home,
            &entries,
            &[],
            presentation,
            true,
        );
    }
    collection_page(
        taxonomy.as_ref().map_or("Archive", |t| t.name),
        archive.as_str(),
        &entries,
        &[],
        presentation,
        false,
        taxonomy.as_ref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_output_contract() -> Result<()> {
        let binding = Binding::parse("https://example.test/news")?;
        let settings = Settings {
            title: "A & B".into(),
            ..Default::default()
        };
        let p = Presentation::new(&binding, &settings, None)?;
        let mut bytes = sample(&p)?;
        for kind in ["post", "page"] {
            let revision = Revision {
                trashed: false,
                content_id: "sample".into(),
                kind: kind.into(),
                head_revision: "revision".into(),
                revision_id: "revision".into(),
                parent_revision: None,
                schema_version: 1,
                title: "عنوان & title".into(),
                description: "Description".into(),
                route: "/example".into(),
                language: "fa".into(),
                direction: "rtl".into(),
                terms: serde_json::json!([]),
                document: serde_json::Value::Null,
                actor_key: "author".into(),
                created_at: "2026-01-01".into(),
            };
            let entry = Entry {
                byline: None,
                word_count: 0,
                reading_minutes: 0,
                terms: vec![],
                thumbnail: None,
                content_id: revision.content_id.clone(),
                revision_id: revision.revision_id.clone(),
                title: revision.title.clone(),
                description: revision.description.clone(),
                route: revision.route.clone(),
                kind: kind.into(),
                published_at: revision.created_at.clone(),
                published_on: revision.created_at.clone(),
                modified_at: revision.created_at.clone(),
            };
            bytes.extend(article(
                &revision,
                &entry,
                &Url::parse("https://example.test/news/example")?,
                Rendered {
                    content: "<p>متن</p>".into(),
                    ..Default::default()
                },
                &p,
            )?);
        }
        assert_eq!(crate::digest::bytes(&bytes), REFERENCE_OUTPUT);
        Ok(())
    }
    #[test]
    fn discovery_preserves_route_and_resolves_only_exact_social_media() -> Result<()> {
        use crate::editorial::document::{Document, picture::Candidate};
        let binding = Binding::parse("https://example.test/site")?;
        let url = Url::parse("https://example.test/site/guide")?;
        let mut settings = Settings::default();
        settings.discovery.nosnippet = true;
        let mut theme = Theme::builtin();
        theme.sources.body=r#"<main data-address="{{ page.url }}" data-title="{{ page.title }}">{{ body }}</main>"#.into();
        let presentation = Presentation::new(&binding, &settings, Some(theme))?;
        let document = serde_json::json!({"type":"doc","attrs":{
            "byline":"نویسنده </script>",
            "seo":{"title":"SEO <Guide>","description":"راهنما & details","canonical":"https://other.test/guide?x=1&y=2","noindex":true,
                "socialImage":{"mediaId":"10000000-0000-4000-8000-000000000001","sourceRevision":"10000000-0000-4000-8000-000000000002","alt":"A \"B\""}}
        },"content":[{"type":"paragraph","content":[{"type":"text","text":"Read","marks":[{"type":"link","attrs":{"href":"next"}}]}]}]});
        let revision = Revision {
            trashed: false,
            content_id: "id".into(),
            kind: "post".into(),
            head_revision: "rev".into(),
            revision_id: "rev".into(),
            parent_revision: None,
            schema_version: 1,
            title: "Guide".into(),
            description: "Summary".into(),
            route: "/guide".into(),
            language: "fa".into(),
            direction: "rtl".into(),
            terms: serde_json::json!([]),
            document,
            actor_key: "private-author-key".into(),
            created_at: "2026-01-01".into(),
        };
        let entry = Entry {
            byline: None,
            word_count: 0,
            reading_minutes: 0,
            terms: vec![],
            thumbnail: None,
            content_id: revision.content_id.clone(),
            revision_id: revision.revision_id.clone(),
            title: revision.title.clone(),
            description: revision.description.clone(),
            route: "/site/guide".into(),
            kind: revision.kind.clone(),
            published_at: "2026-12-31T21:30:00Z".into(),
            published_on: "2027-01-01".into(),
            modified_at: revision.created_at.clone(),
        };
        let doc = Document::parse(1, &revision.document).unwrap();
        assert_eq!(doc.references().len(), 1);
        assert!(
            doc.render_public(&url, &BTreeMap::new(), false, None)
                .is_err()
        );
        let image = "https://example.test/site/image.jpg";
        let pictures = BTreeMap::from([(
            doc.references().first().unwrap().clone(),
            Picture {
                fallback: Candidate {
                    url: image.into(),
                    mime: "image/jpeg".into(),
                    width: 900,
                    height: 600,
                },
                variants: vec![],
            },
        )]);
        let (mut body, thumb) = doc.render_public(&url, &pictures, false, None).unwrap();
        assert!(thumb.is_none() && body.featured.is_empty());
        body.breadcrumbs = vec![
            ("Home".into(), presentation.home.clone()),
            ("News".into(), "https://example.test/site/news".into()),
        ];
        let html =
            String::from_utf8(article(&revision, &entry, &url, body, &presentation)?).unwrap();
        for part in [
            r#"<time datetime="2026-12-31T21:30:00Z">2027-01-01</time>"#,
            r#"<title>SEO &lt;Guide&gt;</title>"#,
            r#"<meta name="description" content="راهنما &amp; details">"#,
            r#"<link rel="canonical" href="https://other.test/guide?x=1&amp;y=2">"#,
            r#"<meta name="robots" content="noindex, nosnippet">"#,
            r#"<meta property="og:image" content="https://example.test/site/image.jpg">"#,
            r#"<meta property="og:image:alt" content="A &quot;B&quot;">"#,
            r#"type="application/rss+xml" href="https://example.test/site/?feed=rss""#,
            r#"<h1>Guide</h1>"#,
            r#"href="https://example.test/site/next""#,
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
        assert!(!html.contains("private-author-key"));
        let dom = Html::parse_document(&html);
        let main = dom.select(&selector("main")).next().unwrap();
        assert_eq!(main.value().attr("data-address"), Some(url.as_str()));
        assert_eq!(main.value().attr("data-title"), Some("Guide"));
        let ld = dom
            .select(&selector("[data-achrix-structured]"))
            .next()
            .unwrap()
            .text()
            .collect::<String>();
        let data: serde_json::Value = serde_json::from_str(&ld)?;
        assert_eq!(data["author"]["name"], "نویسنده </script>");
        assert_eq!(data["image"], image);
        let trail = &data["mainEntityOfPage"]["breadcrumb"]["itemListElement"];
        assert_eq!(trail[1]["name"], "News");
        assert_eq!(trail[2]["item"], url.as_str());
        let preview = preview(
            &binding,
            &revision,
            &url,
            doc.render(&url, |_| Some("https://preview.invalid/exact".into()))
                .unwrap(),
        )?;
        assert!(preview.contains(r#"content="noindex, nofollow, noarchive""#));
        assert!(preview.contains(r#"property="og:image" content="https://preview.invalid/exact""#));
        assert!(preview.contains("<title>SEO &lt;Guide&gt;</title>"));
        assert!(!preview.contains("?feed=rss"));
        for (selector_text, attr) in [("header a", "href"), ("form[role=search]", "action")] {
            let parsed = Html::parse_document(&preview);
            assert_eq!(
                parsed
                    .select(&selector(selector_text))
                    .next()
                    .unwrap()
                    .value()
                    .attr(attr),
                Some("https://example.test/site/")
            );
        }
        Ok(())
    }

    #[test]
    fn menus_are_nested_escaped_and_resolved_on_the_public_binding() -> Result<()> {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "navigation":[
                {"name":"اخبار & <site>","placement":"header","links":[
                    {"label":"Read","href":"news","children":[
                        {"label":"<script>","href":"more?a=1&b=2"}
                    ]},
                    {"label":"Next","href":"/next"}
                ]},
                {"name":"Info","placement":"footer","links":[{"label":"Contact","href":"https://other.test/info"}]},
                {"name":"Empty","placement":"header","links":[]}
            ]
        }))?;
        let binding = Binding::parse("https://example.test/site")?;
        let public = Presentation::new(&binding, &settings, None)?;
        let isolated = Presentation::isolated(
            &binding,
            &settings,
            Theme::builtin(),
            Url::parse("https://preview.test/assets/")?,
            false,
        )?;
        for presentation in [&public, &isolated] {
            assert_eq!(presentation.site(&settings.language).navigation.len(), 2);
            let output = String::from_utf8(sample(presentation)?).unwrap();
            let doc = Html::parse_document(&output);
            let nav = selector("header nav");
            let header = doc.select(&nav).collect::<Vec<_>>();
            assert_eq!(header.len(), 1);
            assert_eq!(header[0].value().attr("aria-label"), Some("اخبار & <site>"));
            let nested = selector("header nav ul ul a");
            let child = doc.select(&nested).next().unwrap();
            assert_eq!(
                child.value().attr("href"),
                Some("https://example.test/site/more?a=1&b=2")
            );
            assert_eq!(child.text().collect::<String>(), "<script>");
            let all = selector(".achrix-menu a");
            assert_eq!(
                doc.select(&all)
                    .map(|link| link.value().attr("href").unwrap())
                    .collect::<Vec<_>>(),
                [
                    "https://example.test/site/news",
                    "https://example.test/site/more?a=1&b=2",
                    "https://example.test/next",
                    "https://other.test/info"
                ]
            );
            assert_eq!(
                doc.select(&selector("footer nav[aria-label=Info] a"))
                    .count(),
                1
            );
        }
        Ok(())
    }

    #[test]
    fn discovery_uses_public_identity_without_custom_code() -> Result<()> {
        let binding = Binding::parse("https://example.test/site")?;
        let mut theme = Theme::builtin();
        theme.sources.header = "<script>untrusted()</script>".into();
        theme.sources.css = "body{background:url(https://untrusted.test/)}".into();
        theme.settings.insert(
            "appearance.link".into(),
            model::Setting::Text("#123abc".into()),
        );
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "title": "A <test>", "language":"fa-IR","direction":"rtl",
            "navigation":[{"name":"Menu","placement":"header","links":[
                {"label":"<input type=\"search\">","href":"more"}
            ]}]
        }))?;
        let mut presentation = Presentation::new(&binding, &settings, Some(theme))?;
        presentation.logo = Some("https://example.test/site/logo.png".into());
        presentation.favicon = Some("https://example.test/site/icon.png".into());
        let shell = presentation.discovery_shell()?;
        let markup = format!(
            r#"{}{} value="example"{}{}"#,
            shell.head, shell.before_query, shell.after_query, shell.footer
        );
        assert!(!markup.contains("untrusted"));
        assert!(markup.contains("a{color:#123abc}"));
        assert!(markup.contains("A &lt;test&gt;") && markup.contains("نقشهٔ سایت"));
        let doc = Html::parse_document(&markup);
        assert_eq!(doc.select(&selector("input")).count(), 1);
        for (target, attr, expected) in [
            (
                "img.achrix-logo",
                "src",
                "https://example.test/site/logo.png",
            ),
            (
                "link[rel=icon]",
                "href",
                "https://example.test/site/icon.png",
            ),
            ("header nav a", "href", "https://example.test/site/more"),
            ("form.achrix-search", "action", "https://example.test/site/"),
            ("form input", "aria-label", "جست‌وجو"),
            ("form input", "value", "example"),
        ] {
            assert_eq!(
                doc.select(&selector(target))
                    .next()
                    .unwrap()
                    .value()
                    .attr(attr),
                Some(expected)
            );
        }
        Ok(())
    }

    #[test]
    fn homepage_and_archive_share_escaped_featured_cards() -> Result<()> {
        use crate::editorial::document::picture::Candidate;
        let binding = Binding::parse("https://example.test/news")?;
        let item = Entry {
            byline: None,
            word_count: 0,
            reading_minutes: 0,
            terms: vec![],
            content_id: "id".into(),
            revision_id: "revision".into(),
            title: "Post".into(),
            description: "Summary".into(),
            route: "/news/post".into(),
            kind: "post".into(),
            published_at: "2026-01-01".into(),
            published_on: "2026-01-01".into(),
            modified_at: "2026-01-01".into(),
            thumbnail: Some(Thumbnail {
                alt: "A <B>".into(),
                picture: Picture {
                    fallback: Candidate {
                        url: "https://example.test/safe.png".into(),
                        mime: "image/png".into(),
                        width: 720,
                        height: 480,
                    },
                    variants: vec![Candidate {
                        url: "https://example.test/safe.webp".into(),
                        mime: "image/webp".into(),
                        width: 720,
                        height: 480,
                    }],
                },
            }),
        };
        let entries = [item.clone(), item];
        let p = Presentation::new(&binding, &Settings::default(), None)?;
        for home in [false, true] {
            let html =
                String::from_utf8(collection("Post", &p.home, &entries, &[], &p, home)?).unwrap();
            assert_eq!(html.matches(r#"class="achrix-thumbnail""#).count(), 2);
            assert_eq!(html.matches(r#"alt="A &lt;B&gt;""#).count(), 2);
            assert_eq!(html.matches(r#"fetchpriority="high""#).count(), 1);
            assert_eq!(html.matches(r#"loading="lazy""#).count(), 1);
            if !home {
                assert!(html.contains(r#"<meta name="description" content="Post — Post">"#));
            }
            assert!(html.contains("min(240px"));
        }
        let mut theme = Theme::builtin();
        theme.sources.body =
            r#"<main data-thumb="{{ entries[0].thumbnail.alt }}">{{ body }}</main>"#.into();
        let p = Presentation::new(&binding, &Settings::default(), Some(theme))?;
        let html =
            String::from_utf8(collection("Post", &p.home, &entries, &[], &p, true)?).unwrap();
        assert!(html.contains(r#"data-thumb="A &lt;B&gt;""#));
        assert!(html.contains(r#"sizes="100vw""#));
        Ok(())
    }

    #[test]
    fn page_kind_selects_an_isolated_layout_with_shared_parts() -> Result<()> {
        let binding = Binding::parse("https://example.test/")?;
        let settings = Settings {
            not_found_title: "Missing <path>".into(),
            not_found_message: "A & B".into(),
            ..Default::default()
        };
        let mut theme = Theme::builtin();
        theme.sources.parts.insert(
            "common/card.html".into(),
            r#"<main data-kind="{{ page.kind }}">{{ body }}</main>"#.into(),
        );
        for layout in [
            Layout::Home,
            Layout::Post,
            Layout::Page,
            Layout::Category,
            Layout::Tag,
            Layout::Archive,
            Layout::NotFound,
        ] {
            theme.sources.layouts.insert(
                layout,
                format!(
                    r#"<div class="{}">{{% include "parts/common/card.html" %}}</div>"#,
                    layout.kind()
                ),
            );
            let p = Presentation::new(&binding, &settings, Some(theme.clone()))?;
            let html = String::from_utf8(sample_layout(&p, layout)?).unwrap();
            assert!(html.contains(&format!(
                r#"<div class="{0}"><main data-kind="{0}">"#,
                layout.kind()
            )));
            assert!(html.contains("Content-Security-Policy"));
            assert_eq!(html.matches("data-achrix-content").count(), 1);
            if layout == Layout::NotFound {
                assert!(html.contains("Missing &lt;path&gt;") && html.contains("A &amp; B"));
                assert!(html.contains("noindex") && !html.contains("canonical"));
            } else {
                assert!(html.contains("canonical"));
            }
        }
        theme.sources.layouts.remove(&Layout::Page);
        let p = Presentation::new(&binding, &settings, Some(theme.clone()))?;
        assert!(
            !String::from_utf8(sample_layout(&p, Layout::Page)?)
                .unwrap()
                .contains("data-kind=")
        );
        for invalid in [
            r#"{% include "../secret" %}"#,
            "{{ body }}{{ body }}",
            r#"<link rel="canonical" href="/">{{ body }}"#,
            "<template>{{ body }}</template>",
        ] {
            theme
                .sources
                .layouts
                .insert(Layout::NotFound, invalid.into());
            let p = Presentation::new(&binding, &settings, Some(theme.clone()))?;
            assert!(not_found(&p).is_err());
        }
        Ok(())
    }

    #[test]
    fn layout_parts_and_theme_fallback() -> Result<()> {
        use crate::editorial::document::Document;
        let binding = Binding::parse("https://example.test/")?;
        let url = Url::parse("https://example.test/a")?;
        let doc = serde_json::json!({"type":"doc","attrs":{"pageTemplate":"wide","byline":"A <B>","featuredImage":{"mediaId":"10000000-0000-4000-8000-000000000001","sourceRevision":"10000000-0000-4000-8000-000000000002","alt":"<&>"}},"content":[{"type":"paragraph","content":[{"type":"text","text":"Content"}]}]});
        let rev = Revision {
            trashed: false,
            content_id: "id".into(),
            kind: "page".into(),
            head_revision: "rev".into(),
            revision_id: "rev".into(),
            parent_revision: None,
            schema_version: 1,
            title: "A & B".into(),
            description: "".into(),
            route: "/a".into(),
            language: "en".into(),
            direction: "ltr".into(),
            terms: serde_json::json!([]),
            document: doc,
            actor_key: "never-public".into(),
            created_at: "2026-01-01".into(),
        };
        let doc = Document::parse(1, &rev.document).unwrap();
        assert_eq!(doc.references().len(), 1);
        assert!(doc.render(&url, |_| None).is_err());
        let preview = |theme: Theme| -> Result<String> {
            let p = Presentation::new(&binding, &Settings::default(), Some(theme))?;
            preview_article(
                &rev,
                &url,
                doc.render(&url, |_| Some("/public/image".into())).unwrap(),
                &p,
            )
        };
        let mut theme = Theme::builtin();
        assert!(!preview(theme.clone())?.contains("data-template"));
        theme.settings.insert(
            "page_template.wide".into(),
            model::Setting::Text("Wide".into()),
        );
        assert!(!theme.executable_capable());
        assert!(preview(theme.clone())?.contains("data-template=\"wide\""));
        let layout = r#"<main class="{{ page.template }}">{{ article.featured }}{{ article.title }}{{ article.byline }}{{ article.date }}{{ article.content }}</main>"#;
        theme.sources.body = layout.into();
        let html = preview(theme.clone())?;
        for value in [
            "class=\"wide\"",
            "A &lt;B&gt;",
            "alt=\"&lt;&amp;&gt;\"",
            "Content</p>",
            "Private saved-revision preview",
        ] {
            assert_eq!(html.matches(value).count(), 1, "{html}");
        }
        assert!(!html.contains("never-public"));
        for bad in [
            layout.replace(
                "{{ article.content }}",
                "<template>{{ article.content }}</template>",
            ),
            layout.replace("{{ article.content }}", ""),
            layout.replace("{{ article.featured }}", ""),
            layout.replace("{{ article.title }}", "<!-- {{ article.title }} -->"),
            format!("{layout}{{{{ article.content }}}}"),
            format!("{layout}{{{{ body }}}}"),
        ] {
            theme.sources.body = bad;
            assert!(preview(theme.clone()).is_err());
        }
        Ok(())
    }
    #[test]
    fn custom_render_uses_typed_public_bindings_and_requires_body() -> Result<()> {
        let binding = Binding::parse("https://example.test/")?;
        let settings = Settings {
            title: "A & B".into(),
            ..Default::default()
        };
        let mut theme = Theme::builtin();
        theme.sources.header = "<header>{{ site.title }} / {{ settings.enabled }}</header>".into();
        theme
            .settings
            .insert("enabled".into(), model::Setting::Boolean(true));
        theme.sources.body = "<main>{{ body }}</main>".into();
        theme.sources.javascript = "document.body.dataset.demo = 'true';".into();
        let presentation = Presentation::new(&binding, &settings, Some(theme.clone()))?;
        let html = String::from_utf8(sample(&presentation)?).unwrap();
        assert!(
            html.contains("A &amp; B / True")
                && html.contains("Example post")
                && html.contains("Content-Security-Policy")
                && html.contains("site.js"),
            "{html}"
        );
        for invalid in [
            "<template>{{ body }}</template>",
            "<!-- {{ body }} -->",
            "<div>Other</div>",
            "{{ body }}{{ body }}",
        ] {
            theme.sources.body = invalid.into();
            let presentation = Presentation::new(&binding, &settings, Some(theme.clone()))?;
            assert!(sample(&presentation).is_err(), "{invalid}");
        }
        theme.sources.body = "{{ body }}".into();
        theme.sources.head = "<link rel=\"canonical\" href=\"https://other.test/\">".into();
        assert!(sample(&Presentation::new(&binding, &settings, Some(theme))?).is_err());
        Ok(())
    }
}
