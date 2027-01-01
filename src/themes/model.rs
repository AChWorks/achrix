// SPDX-License-Identifier: MPL-2.0
use crate::editorial::store::invalid;
use laravel::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use url::Url;

pub const FORMAT_VERSION: u32 = 1;
pub const SLOTS: [&str; 6] = [
    "head.html",
    "header.html",
    "body.html",
    "footer.html",
    "site.css",
    "site.js",
];

/// A layout replaces only the shared body slot for its page kind.
#[derive(
    schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Home,
    Post,
    Page,
    Archive,
    Category,
    Tag,
    #[serde(rename = "404")]
    NotFound,
}

impl Layout {
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Post => "post",
            Self::Page => "page",
            Self::Archive => "archive",
            Self::Category => "category",
            Self::Tag => "tag",
            Self::NotFound => "404",
        }
    }
    pub(crate) fn from_kind(kind: &str) -> Option<Self> {
        [
            Self::Home,
            Self::Post,
            Self::Page,
            Self::Archive,
            Self::Category,
            Self::Tag,
            Self::NotFound,
        ]
        .into_iter()
        .find(|layout| layout.kind() == kind)
    }
    pub(crate) fn path(self) -> String {
        format!("layouts/{}.html", self.kind())
    }
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    /// MiniJinja fragment appended to the generated HTML head.
    #[serde(rename = "head.html")]
    pub head: String,
    /// Shared HTML template before the page content.
    #[serde(rename = "header.html")]
    pub header: String,
    /// Default page template. Use {{ body }} to render the generated content.
    #[serde(rename = "body.html")]
    pub body: String,
    /// Shared HTML template after the page content.
    #[serde(rename = "footer.html")]
    pub footer: String,
    /// Stylesheet source without style tags. Use an empty string for none.
    #[serde(rename = "site.css")]
    pub css: String,
    /// JavaScript module source without script tags. Use an empty string for none.
    #[serde(rename = "site.js")]
    pub javascript: String,
    /// Optional MiniJinja templates by page kind. Unset kinds use body.html,
    /// except 404 which keeps the adapter's default error page.
    #[serde(default)]
    pub layouts: BTreeMap<Layout, String>,
    /// Relative HTML filenames, e.g. card.html for {% include "parts/card.html" %}.
    #[serde(default)]
    pub parts: BTreeMap<String, String>,
}

impl Sources {
    pub fn files(&self) -> [(&'static str, &str); 6] {
        [
            (SLOTS[0], &self.head),
            (SLOTS[1], &self.header),
            (SLOTS[2], &self.body),
            (SLOTS[3], &self.footer),
            (SLOTS[4], &self.css),
            (SLOTS[5], &self.javascript),
        ]
    }
    pub(crate) fn templates(&self) -> impl Iterator<Item = (String, &str)> {
        self.layouts
            .iter()
            .map(|(kind, source)| (kind.path(), source.as_str()))
            .chain(
                self.parts
                    .iter()
                    .map(|(name, source)| (format!("parts/{name}"), source.as_str())),
            )
    }

    pub fn builtin() -> Self {
        Self {
            layouts: BTreeMap::new(),
            parts: BTreeMap::new(),
            head: include_str!("../../resources/themes/default/head.html").into(),
            header: include_str!("../../resources/themes/default/header.html").into(),
            body: include_str!("../../resources/themes/default/body.html").into(),
            footer: include_str!("../../resources/themes/default/footer.html").into(),
            css: include_str!("../../resources/themes/default/site.css").into(),
            javascript: include_str!("../../resources/themes/default/site.js").into(),
        }
    }
}

/// JSON scalars retain their actual types in both portable source and public
/// template data. Settings never become arbitrary executable server values.
#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Setting {
    Boolean(bool),
    Number(#[schemars(with = "f64")] serde_json::Number),
    Text(String),
    Section(Section),
}

/// A portable, declarative query. Never includes the resolved site's cards.
#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(transform = crate::schema::portable_integers)]
pub enum Section {
    Latest {
        /// Maximum number of posts to include. Omit for all matches.
        count: Option<usize>,
        /// Number of matching posts to skip. Defaults to zero.
        #[serde(default)]
        offset: usize,
    },
    Selected {
        /// Site-relative routes in display order, such as /about. Omit the site's base path.
        items: Vec<String>,
    },
    Category {
        /// Term slug from taxonomy_list for the selected kind.
        term: String,
        /// Maximum number of posts to include. Omit for all matches.
        count: Option<usize>,
        /// Number of matching posts to skip. Defaults to zero.
        #[serde(default)]
        offset: usize,
    },
    Tag {
        /// Term slug from taxonomy_list for the selected kind.
        term: String,
        /// Maximum number of posts to include. Omit for all matches.
        count: Option<usize>,
        /// Number of matching posts to skip. Defaults to zero.
        #[serde(default)]
        offset: usize,
    },
    Related {
        /// Maximum number of posts to include. Omit for all matches.
        count: Option<usize>,
    },
}
impl Section {
    fn valid(&self) -> bool {
        match self {
            Self::Selected { items } => items
                .iter()
                .all(|path| crate::sites::binding::normalize_path(path).is_ok()),
            Self::Category { term, .. } | Self::Tag { term, .. } => {
                crate::taxonomy::slug(term).is_ok()
            }
            _ => true,
        }
    }
}

#[derive(
    schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Css,
    Javascript,
    Png,
    Jpeg,
    Svg,
    Webp,
    Avif,
    Woff,
    Woff2,
    Json,
    Text,
}
impl AssetKind {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Css => "css",
            Self::Javascript => "js",
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Svg => "svg",
            Self::Webp => "webp",
            Self::Avif => "avif",
            Self::Woff => "woff",
            Self::Woff2 => "woff2",
            Self::Json => "json",
            Self::Text => "txt",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            Self::Css => "text/css",
            Self::Javascript => "application/javascript",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Svg => "image/svg+xml",
            Self::Webp => "image/webp",
            Self::Avif => "image/avif",
            Self::Woff => "font/woff",
            Self::Woff2 => "font/woff2",
            Self::Json => "application/json",
            Self::Text => "text/plain",
        }
    }
    pub fn from_path(path: &str) -> Option<Self> {
        Some(
            match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
                "css" => Self::Css,
                "js" | "mjs" => Self::Javascript,
                "png" => Self::Png,
                "jpg" | "jpeg" => Self::Jpeg,
                "svg" => Self::Svg,
                "webp" => Self::Webp,
                "avif" => Self::Avif,
                "woff" => Self::Woff,
                "woff2" => Self::Woff2,
                "json" => Self::Json,
                "txt" => Self::Text,
                _ => return None,
            },
        )
    }
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    /// Returned asset type matching the declared path extension.
    pub kind: AssetKind,
    /// Lowercase SHA-256 hex digest returned for the asset.
    pub digest: String,
    /// Exact uploaded byte count from the asset reference.
    pub byte_count: i64,
}

pub fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

// Archive names are portable logical identifiers. Never turn them into
// local filesystem paths. URL serialization encodes each segment once.
fn invalid_path(path: &str) -> bool {
    path.split('/').any(|segment| {
        segment.is_empty()
            || matches!(segment, "." | "..")
            || segment.contains(['\\', '?', '#'])
            || segment.chars().any(char::is_control)
    })
}

pub(crate) fn part_name(name: &str) -> Result<()> {
    if invalid_path(name) || !name.ends_with(".html") {
        return Err(invalid(
            "Invalid Theme part name. Use a relative HTML path such as card.html",
        ));
    }
    Ok(())
}

pub fn asset_path(path: &str) -> Result<()> {
    if !path.starts_with("assets/") || invalid_path(path) {
        return Err(invalid("Invalid declared Theme asset path"));
    }
    Ok(())
}

// A file cannot also be a directory for another declared file.
fn reject_path_conflict<T>(files: &BTreeMap<String, T>, mut path: &str) -> Result<()> {
    while let Some((prefix, _)) = path.rsplit_once('/') {
        if files.contains_key(prefix) {
            return Err(invalid(&format!("Conflicting Theme file path: {prefix}")));
        }
        path = prefix;
    }
    Ok(())
}

pub fn asset_url(base: &Url, path: &str) -> Result<String> {
    asset_path(path)?;
    let mut url = base.clone();
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| invalid("Invalid Theme asset base"))?;
        segments.pop_if_empty();
        for segment in path.split('/') {
            segments.push(segment);
        }
    }
    Ok(url.to_string())
}

/// Deliberate resource origins per browser resource class. These are public
/// presentation declarations, not permission for server-side requests.
#[derive(
    schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Script,
    Style,
    Image,
    Font,
    Connect,
    Media,
    Frame,
    Form,
}
impl ResourceKind {
    pub fn directive(self) -> &'static str {
        match self {
            Self::Script => "script-src",
            Self::Style => "style-src",
            Self::Image => "img-src",
            Self::Font => "font-src",
            Self::Connect => "connect-src",
            Self::Media => "media-src",
            Self::Frame => "frame-src",
            Self::Form => "form-action",
        }
    }
}
pub type ExternalResources = BTreeMap<ResourceKind, Vec<String>>;
fn validate_resources(resources: &ExternalResources) -> Result<()> {
    for origins in resources.values() {
        for origin in origins {
            let url = Url::parse(origin).map_err(|_| invalid("Invalid Theme resource origin"))?;
            if !matches!(url.scheme(), "https" | "http")
                || url.host().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || url.origin().ascii_serialization() != *origin
            {
                return Err(invalid(
                    "Use a canonical HTTP(S) resource origin without path or credentials",
                ));
            }
        }
    }
    Ok(())
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    /// Nonblank display name for this revision.
    pub name: String,
    /// Optional description of the Theme. Defaults to an empty string.
    #[serde(default)]
    pub description: String,
    /// Map setting names to strings, numbers, booleans or section queries.
    /// Optional appearance strings use "appearance.font" and "appearance.heading_font"
    /// for individual families, and "appearance.background", "appearance.text" and
    /// "appearance.link" for hexadecimal CSS colors. Omit to use the Theme defaults.
    #[serde(default)]
    pub settings: BTreeMap<String, Setting>,
    /// Map resource kinds to lists of canonical HTTP(S) origins without trailing slashes.
    #[serde(default)]
    pub external_resources: ExternalResources,
    /// All six source files plus any layout overrides and reusable parts.
    pub sources: Sources,
    /// Map assets/ paths to existing references or results of theme_asset or theme_asset_file.
    #[serde(default)]
    pub assets: BTreeMap<String, AssetRef>,
}
impl Theme {
    pub fn builtin() -> Self {
        Self {
            name: "Default".into(),
            description: "AChrix built-in theme".into(),
            settings: BTreeMap::new(),
            external_resources: BTreeMap::new(),
            sources: Sources::builtin(),
            assets: BTreeMap::new(),
        }
    }
    pub fn validate(&self) -> Result<()> {
        self.appearance_css()?;
        if self.name.trim().is_empty()
            || self.name.contains('\0')
            || self.description.contains('\0')
            || self
                .settings
                .keys()
                .any(|key| key.is_empty() || key.contains('\0'))
            || self
                .settings
                .values()
                .any(|value| matches!(value,Setting::Text(s) if s.contains('\0')))
            || self
                .sources
                .files()
                .iter()
                .any(|(_, source)| source.contains('\0'))
        {
            return Err(invalid("Invalid Theme name, setting or source text"));
        }
        for (_, section) in self.sections() {
            if !section.valid() {
                return Err(invalid("Invalid Theme section selector"));
            }
        }
        validate_resources(&self.external_resources)?;
        for name in self.sources.parts.keys() {
            part_name(name)?;
            reject_path_conflict(&self.sources.parts, name)?;
        }
        if self
            .sources
            .layouts
            .values()
            .chain(self.sources.parts.values())
            .any(|text| text.contains('\0'))
        {
            return Err(invalid("Invalid Theme template text"));
        }
        for (path, asset) in &self.assets {
            asset_path(path)?;
            if AssetKind::from_path(path) != Some(asset.kind)
                || !valid_digest(&asset.digest)
                || asset.byte_count < 0
            {
                return Err(invalid(&format!("Invalid Theme asset identity: {path}")));
            }
            reject_path_conflict(&self.assets, path)?;
        }
        Ok(())
    }
    pub fn identity(&self) -> Result<String> {
        Ok(crate::digest::bytes(&serde_json::to_vec(self)?))
    }
    pub fn render_identity(&self) -> Result<String> {
        Ok(crate::digest::bytes(&serde_json::to_vec(&(
            &self.sources,
            &self.settings,
            &self.external_resources,
            &self.assets,
        ))?))
    }
    pub(crate) fn sections(&self) -> impl Iterator<Item = (&str, &Section)> {
        self.settings.iter().filter_map(|(key, value)| match value {
            Setting::Section(s) => Some((key.as_str(), s)),
            _ => None,
        })
    }
    pub(crate) fn page_templates(&self) -> impl Iterator<Item = (&str, &str)> {
        self.settings.iter().filter_map(|(name, value)| {
            let key = name.strip_prefix("page_template.")?;
            let Setting::Text(label) = value else {
                return None;
            };
            (!key.trim().is_empty() && !label.trim().is_empty()).then_some((key, label.as_str()))
        })
    }
    pub fn custom_markup(&self) -> bool {
        let builtin = Sources::builtin();
        self.sources.head != builtin.head
            || self.sources.header != builtin.header
            || self.sources.body != builtin.body
            || self.sources.footer != builtin.footer
            || !self.sources.layouts.is_empty()
            || !self.sources.parts.is_empty()
    }
    pub fn executable_capable(&self) -> bool {
        self.custom_markup()
            || !self.sources.javascript.trim().is_empty()
            || self
                .assets
                .values()
                .any(|a| matches!(a.kind, AssetKind::Javascript | AssetKind::Svg))
            || self.external_resources.iter().any(|(k, v)| {
                matches!(k, ResourceKind::Script | ResourceKind::Frame) && !v.is_empty()
            })
    }
    // The appearance controls are data. Generate only known declarations in
    // the existing external stylesheet, never a style attribute or a URL.
    pub(crate) fn appearance_css(&self) -> Result<String> {
        let mut css = String::new();
        for (key, selector, property) in [
            ("appearance.font", "body", "font-family"),
            (
                "appearance.heading_font",
                "h1,h2,h3,h4,h5,h6",
                "font-family",
            ),
            ("appearance.background", "body", "background-color"),
            ("appearance.text", "body", "color"),
            ("appearance.link", "a", "color"),
        ] {
            let Some(value) = self.settings.get(key) else {
                continue;
            };
            let Setting::Text(value) = value else {
                return Err(invalid(&format!("Expected text for {key}")));
            };
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            let declaration = if property == "font-family" {
                match value {
                    "serif" | "sans-serif" | "monospace" | "system-ui" | "cursive" | "fantasy"
                    | "ui-serif" | "ui-sans-serif" | "ui-monospace" | "ui-rounded" | "math"
                    | "emoji" | "fangsong" => value.to_owned(),
                    // Quote a single family, including names from a bundled
                    // @font-face. Never interpret the input as CSS syntax.
                    _ => {
                        let mut family = String::from("\"");
                        for ch in value.chars() {
                            if ch.is_control() || matches!(ch, '"' | '\\' | '<' | '>') {
                                family.push_str(&format!("\\{:x} ", ch as u32));
                            } else {
                                family.push(ch);
                            }
                        }
                        family.push_str("\",system-ui,sans-serif");
                        family
                    }
                }
            } else {
                if !value.strip_prefix('#').is_some_and(|hex| {
                    matches!(hex.len(), 3 | 4 | 6 | 8)
                        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                }) {
                    return Err(invalid(&format!(
                        "Expected a hexadecimal CSS color for {key}"
                    )));
                }
                value.to_owned()
            };
            css.push_str(&format!("\n{selector}{{{property}:{declaration}}}"));
        }
        Ok(css)
    }

    pub(crate) fn stylesheet(&self) -> Result<std::borrow::Cow<'_, str>> {
        let appearance = self.appearance_css()?;
        if appearance.is_empty() {
            Ok(std::borrow::Cow::Borrowed(&self.sources.css))
        } else {
            Ok(std::borrow::Cow::Owned(format!(
                "{}{appearance}",
                self.sources.css
            )))
        }
    }

    /// HTML-only edits must not unnecessarily rename unchanged assets.
    pub fn asset_identity(&self) -> Result<String> {
        Ok(crate::digest::bytes(&serde_json::to_vec(&(
            &self.stylesheet()?,
            &self.sources.javascript,
            &self.assets,
        ))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_markup_is_trusted_and_cannot_escape_its_namespace() -> Result<()> {
        let mut theme = Theme::builtin();
        let id = theme.render_identity()?;
        let assets = theme.asset_identity()?;
        theme
            .sources
            .parts
            .insert("کارت.html".into(), "{{ page.title }}".into());
        assert!(theme.executable_capable());
        assert_ne!(id, theme.render_identity()?);
        assert_eq!(assets, theme.asset_identity()?);
        theme.validate()?;
        for bad in [
            "../a.html",
            "/a.html",
            "a//b.html",
            "a.html?b.html",
            "a\\b.html",
            "x.js",
            "کارت.html/b.html",
        ] {
            let mut candidate = theme.clone();
            candidate.sources.parts.insert(bad.into(), String::new());
            assert!(candidate.validate().is_err(), "{bad}");
        }
        theme.sources.parts.clear();
        theme
            .sources
            .layouts
            .insert(Layout::NotFound, "{{ body }}".into());
        assert!(theme.executable_capable());
        assert_ne!(id, theme.render_identity()?);
        let mut value = serde_json::to_value(&theme)?;
        assert_eq!(value["sources"]["layouts"]["404"], "{{ body }}");
        value["sources"]["layouts"]["unknown"] = "text".into();
        assert!(serde_json::from_value::<Theme>(value).is_err());
        Ok(())
    }
    #[test]
    fn any_change_to_builtin_footer_is_custom_markup() {
        let mut theme = Theme::builtin();
        assert!(!theme.executable_capable());
        theme.sources.footer.push_str("<p>Extra link</p>");
        assert!(theme.executable_capable());
    }

    #[test]
    fn appearance_is_data_and_owns_the_rendered_stylesheet_identity() -> Result<()> {
        let mut theme = Theme::builtin();
        let before = theme.asset_identity()?;
        let source = theme.sources.css.clone();
        assert_eq!(theme.stylesheet()?, source);
        theme
            .settings
            .insert("other".into(), Setting::Boolean(true));
        assert_eq!(before, theme.asset_identity()?);
        for (key, value) in [
            ("appearance.font", "وزیر"),
            ("appearance.heading_font", "serif"),
            ("appearance.text", "#ABC"),
            ("appearance.background", "#12345678"),
            ("appearance.link", "#aabbcc"),
        ] {
            theme
                .settings
                .insert(key.into(), Setting::Text(value.into()));
        }
        let css = theme.stylesheet()?;
        assert!(css.contains("body{font-family:\"وزیر\",system-ui,sans-serif}"));
        assert!(css.contains("h1,h2,h3,h4,h5,h6{font-family:serif}"));
        assert!(css.contains("body{color:#ABC}"));
        assert!(css.contains("body{background-color:#12345678}"));
        assert!(css.contains("a{color:#aabbcc}"));
        assert_ne!(before, theme.asset_identity()?);
        assert_eq!(theme.sources.css, source);
        theme.settings.insert(
            "appearance.font".into(),
            Setting::Text("Name\"\\\n</style><script>".into()),
        );
        let css = theme.stylesheet()?;
        assert!(css.contains(r#"Name\22 \5c \a \3c /style\3e \3c script\3e "#));
        assert!(!css.contains("</style>"));
        theme.settings.insert(
            "appearance.text".into(),
            Setting::Text("#fff;background:url(data:,x)".into()),
        );
        assert!(theme.validate().is_err());
        theme
            .settings
            .insert("appearance.text".into(), Setting::Boolean(true));
        assert!(theme.validate().is_err());
        Ok(())
    }
    #[test]
    fn typed_settings_assets_and_exact_source_identity() -> Result<()> {
        let mut theme = Theme::builtin();
        let old = theme.identity()?;
        let assets = theme.asset_identity()?;
        theme.sources.header.push_str("new");
        assert_ne!(old, theme.identity()?);
        assert_eq!(assets, theme.asset_identity()?);
        theme.settings.insert("show".into(), Setting::Boolean(true));
        theme
            .settings
            .insert("number".into(), Setting::Number(3.into()));
        theme.validate()?;
        let encoded = serde_json::to_value(&theme)?;
        assert_eq!(encoded["settings"]["show"], true);
        assert_eq!(encoded["settings"]["number"], 3);
        let url = asset_url(
            &Url::parse("https://example.test/theme/").unwrap(),
            "assets/نمونه %25.css",
        )?;
        assert!(url.ends_with("/assets/%D9%86%D9%85%D9%88%D9%86%D9%87%20%2525.css"));
        assert!(asset_path("assets/../test.css").is_err());
        assert!(asset_path("assets/a\\test.css").is_err());
        Ok(())
    }
}
