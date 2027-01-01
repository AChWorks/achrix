// SPDX-License-Identifier: MPL-2.0
//! AChrix-owned semantic schema at the editor boundary. Deserialize strictly,
//! but retain the original versioned JSON; a frontend parser must never
//! silently normalize an unsupported saved document into a replacement.
use crate::config::topology::parse_id;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fmt::Write as _};
use url::Url;

mod diagnostic;
pub(crate) use diagnostic::Diagnostic;
pub(crate) mod picture;
use picture::{Picture, Slot, Thumbnail};

pub const SCHEMA_VERSION: i32 = 1;

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Ltr,
    Rtl,
    Auto,
}
impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
            Self::Auto => "auto",
        }
    }
}

#[derive(JsonSchema, Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MediaRef {
    /// Site Media UUID from media_ready_list.
    pub media_id: String,
    /// Exact prepared source_id UUID for that item.
    pub source_revision: String,
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirAttrs {
    /// Local text direction. Omit to inherit.
    #[serde(default)]
    dir: Option<Direction>,
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentAttrs {
    /// Override the revision direction for the document body.
    dir: Option<Direction>,
    /// Explicit public author credit. Omit to show no byline.
    byline: Option<String>,
    /// Optional per-item discovery metadata. Omitted and blank values use automatic defaults.
    seo: Option<Box<SeoAttrs>>,
    /// Prepared image for the article, separate from the body blocks.
    featured_image: Option<MediaAttrs>,
    /// For pages, use a layout key from page_templates. Omit for posts.
    page_template: Option<String>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SeoAttrs {
    /// Document title for search and social cards. Does not replace the visible heading.
    title: Option<String>,
    /// Falls back to the revision description, then the first nonempty paragraph.
    description: Option<String>,
    /// HTTP(S) URL or URL relative to the published page, without credentials.
    /// Does not change the route, the base for other links or publication identity.
    #[schemars(extend("x-allowed-schemes" = ["http","https"]))]
    canonical: Option<String>,
    /// Request no indexing of this page in addition to any site-wide directives.
    noindex: Option<bool>,
    /// Exact prepared image. Defaults to the featured image or first image in the body.
    social_image: Option<MediaAttrs>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[schemars(transform = crate::schema::portable_integers)]
struct HeadingAttrs {
    /// Heading rank from 1 to 6.
    #[schemars(range(min = 1, max = 6))]
    level: u8,
    /// Heading direction. Omit to inherit.
    #[serde(default)]
    dir: Option<Direction>,
}

fn one() -> i32 {
    1
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderedAttrs {
    /// List direction. Omit to inherit.
    #[serde(default)]
    dir: Option<Direction>,
    /// First list number. Defaults to 1.
    #[serde(default = "one")]
    start: i32,
    /// Marker style for decimal, alphabetic or Roman numbering.
    #[serde(default, rename = "type")]
    #[schemars(extend("enum" = [null, "1", "a", "A", "i", "I"]))]
    numbering: Option<String>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MediaAttrs {
    /// Site Media UUID. Adding a new draft reference requires media:read or media:manage.
    media_id: String,
    /// Exact prepared source_id UUID of that Media item.
    source_revision: String,
    /// Optional visible caption, independent of the image's alternative text.
    caption: Option<String>,
    /// Text alternative for the image. Use an empty string for decorative images.
    alt: String,
    /// Image block direction. Omit to inherit.
    #[serde(default)]
    dir: Option<Direction>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonAttrs {
    /// Uses the same URL policy as an inline link.
    #[schemars(extend("minLength" = 1, "x-allowed-schemes" = LINK_SCHEMES))]
    href: String,
    /// Nonblank link text displayed on the button.
    #[schemars(extend("minLength" = 1))]
    label: String,
    /// Button text direction. Omit to inherit.
    dir: Option<Direction>,
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeAttrs {
    /// Code language label such as rust.
    language: Option<String>,
    /// Code direction. Omit to inherit.
    dir: Option<Direction>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SharedAttrs {
    /// UUID of the reusable block on this site.
    block_id: String,
    /// UUID of the exact revision whose content is embedded.
    revision_id: String,
    /// Embedded block direction. Omit to inherit.
    dir: Option<Direction>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkAttrs {
    /// Relative URL or an absolute URL with one of the listed schemes.
    #[schemars(extend("minLength" = 1, "x-allowed-schemes" = LINK_SCHEMES))]
    href: String,
    /// Browsing target such as _blank for a new tab or window.
    #[serde(default)]
    target: Option<String>,
    /// Space-separated link relationships such as sponsored or nofollow.
    #[serde(default)]
    rel: Option<String>,
    /// CSS classes for the link.
    #[serde(default)]
    class: Option<String>,
    /// Supplementary text for the link title attribute.
    #[serde(default)]
    title: Option<String>,
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoAttrs {}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Mark {
    Bold {
        /// Omit or use an empty object.
        #[serde(default)]
        attrs: NoAttrs,
    },
    Italic {
        /// Omit or use an empty object.
        #[serde(default)]
        attrs: NoAttrs,
    },
    Link {
        /// Link destination and optional HTML link attributes.
        attrs: LinkAttrs,
    },
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Node {
    Doc {
        /// Document metadata and body direction.
        #[serde(default)]
        attrs: DocumentAttrs,
        /// One or more top-level blocks in reading order.
        #[schemars(transform = blocks)]
        content: Vec<Node>,
    },
    Paragraph {
        /// Paragraph direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// Text and hardBreak nodes. Omit for an empty paragraph.
        #[serde(default)]
        #[schemars(transform = inline)]
        content: Vec<Node>,
    },
    Heading {
        /// Heading rank and optional direction.
        attrs: HeadingAttrs,
        /// Heading text and hardBreak nodes.
        #[serde(default)]
        #[schemars(transform = inline)]
        content: Vec<Node>,
    },
    Blockquote {
        /// Quotation direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// One or more quoted blocks.
        #[schemars(transform = blocks)]
        content: Vec<Node>,
    },
    BulletList {
        /// List direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// One or more listItem nodes.
        #[schemars(transform = list)]
        content: Vec<Node>,
    },
    OrderedList {
        /// Numbering and direction. Use an empty object for defaults.
        attrs: OrderedAttrs,
        /// One or more listItem nodes.
        #[schemars(transform = list)]
        content: Vec<Node>,
    },
    ListItem {
        /// Item direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// Start with a paragraph. Additional blocks may include nested lists.
        #[schemars(transform = list_item)]
        content: Vec<Node>,
    },
    /// Rectangular grid. All rows must have the same number of cells.
    Table {
        /// Table direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// One or more tableRow nodes of equal width.
        #[schemars(transform = rows)]
        content: Vec<Node>,
    },
    TableRow {
        /// Row direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// One or more tableHeader or tableCell nodes.
        #[schemars(transform = cells)]
        content: Vec<Node>,
    },
    TableHeader {
        /// Header cell direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// One or more paragraphs for the header.
        #[schemars(transform = paragraphs)]
        content: Vec<Node>,
    },
    TableCell {
        /// Cell direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// One or more paragraphs for the cell.
        #[schemars(transform = paragraphs)]
        content: Vec<Node>,
    },
    CodeBlock {
        /// Language label and direction.
        #[serde(default)]
        attrs: CodeAttrs,
        /// Unmarked text nodes. Include line breaks in the text.
        #[serde(default)]
        #[schemars(transform = code)]
        content: Vec<Node>,
    },
    /// Links to non-empty headings in document order.
    TableOfContents {
        /// Direction for the generated outline.
        #[serde(default)]
        attrs: DirAttrs,
    },
    Button {
        /// Destination and visible button label.
        attrs: ButtonAttrs,
    },
    Gallery {
        /// Gallery direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// One or more mediaReference nodes in display order.
        #[schemars(transform = images)]
        content: Vec<Node>,
    },
    /// Pinned snapshot of one shared revision. Cannot contain shared blocks.
    #[serde(rename = "sharedBlock")]
    Shared {
        /// Block and revision IDs from block_list. Saving requires content:read.
        attrs: SharedAttrs,
        /// Copy snapshot from that block revision unchanged.
        #[schemars(transform = blocks)]
        content: Vec<Node>,
    },
    MediaReference {
        /// Prepared Media identity, alternative text and optional caption.
        attrs: MediaAttrs,
    },
    Text {
        /// Nonempty plain text. Use marks for inline formatting.
        #[schemars(extend("minLength" = 1))]
        text: String,
        /// Apply each mark type at most once. Omit inside code blocks.
        #[serde(default)]
        #[schemars(transform = unique_marks)]
        marks: Vec<Mark>,
    },
    HardBreak {
        /// Line break direction.
        #[serde(default)]
        attrs: DirAttrs,
        /// Formatting on the break. Use each mark type at most once.
        #[serde(default)]
        #[schemars(transform = unique_marks)]
        marks: Vec<Mark>,
    },
}

// Derive the wire shape from the actual tagged types. Narrow the recursive
// Node at each position to the children accepted by validate(). JSON Schema
// 2020-12 applies these constraints alongside the generated $ref.
pub(super) fn schema(generator: &mut SchemaGenerator) -> Schema {
    // Read models return the exact retained JSON. Optional input fields
    // (such as doc.attrs) stay omitted instead of gaining editor defaults.
    if generator.contract().is_serialize() {
        return std::collections::BTreeMap::<String, Value>::json_schema(generator);
    }
    let mut schema = generator.subschema_for::<Node>();
    // Only the doc branch is legal at the root. Expose its fields directly
    // to clients that omit oneOf or references in their tool signatures.
    if let Some(doc) = schema
        .get("oneOf")
        .and_then(Value::as_array)
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|n| n["properties"]["type"]["const"] == "doc")
        })
    {
        schema = Schema::try_from(doc.clone()).expect("doc object schema");
    } else {
        schema.insert("properties".into(), json!({"type":{"const":"doc"}}));
    }
    schema.insert("examples".into(), json!([super::store::new_document()]));
    schema
}

pub(crate) fn block_array(generator: &mut SchemaGenerator) -> Schema {
    if generator.contract().is_serialize() {
        return Vec::<std::collections::BTreeMap<String, Value>>::json_schema(generator);
    }
    let mut schema = Vec::<Node>::json_schema(generator);
    blocks(&mut schema);
    schema.remove("minItems");
    schema
}

fn children(schema: &mut Schema, allowed: &[&str], minimum: usize) {
    schema.insert("minItems".into(), json!(minimum));
    schema.get_mut("items").expect("Node array")["properties"] = json!({"type":{"enum":allowed}});
}
fn blocks(schema: &mut Schema) {
    children(
        schema,
        &[
            "paragraph",
            "heading",
            "blockquote",
            "bulletList",
            "orderedList",
            "table",
            "codeBlock",
            "tableOfContents",
            "button",
            "gallery",
            "sharedBlock",
            "mediaReference",
        ],
        1,
    );
}
fn rows(schema: &mut Schema) {
    children(schema, &["tableRow"], 1);
}
fn cells(schema: &mut Schema) {
    children(schema, &["tableHeader", "tableCell"], 1);
}
fn paragraphs(schema: &mut Schema) {
    children(schema, &["paragraph"], 1);
}
fn images(schema: &mut Schema) {
    children(schema, &["mediaReference"], 1);
}
fn code(schema: &mut Schema) {
    children(schema, &["text"], 0);
    schema.get_mut("items").expect("Node array")["properties"]["marks"] = json!({"maxItems":0});
}
fn inline(schema: &mut Schema) {
    children(schema, &["text", "hardBreak"], 0);
}
fn list(schema: &mut Schema) {
    children(schema, &["listItem"], 1);
}
fn list_item(schema: &mut Schema) {
    blocks(schema);
    // Keep the recursive items constraint on the first child as well.
    schema.insert(
        "allOf".into(),
        json!([{"prefixItems":[{"properties":{"type":{"const":"paragraph"}}}]}]),
    );
}
fn unique_marks(schema: &mut Schema) {
    let rules = ["bold", "italic", "link"].map(|kind| {
        json!({
            "contains":{"properties":{"type":{"const":kind}}}, "minContains":0, "maxContains":1
        })
    });
    schema.insert("allOf".into(), json!(rules));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentError {
    UnsupportedVersion,
    UnsupportedStructure,
    InvalidHeading,
    InvalidList,
    InvalidInline,
    DuplicateMark,
    InvalidLink,
    InvalidReference,
    MissingRepresentation,
}
impl std::fmt::Display for DocumentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnsupportedVersion => "unsupported_document_version",
            Self::UnsupportedStructure => "unsupported_document_structure",
            Self::InvalidHeading => "invalid_document_heading",
            Self::InvalidList => "invalid_document_list",
            Self::InvalidInline => "invalid_document_inline",
            Self::DuplicateMark => "duplicate_document_mark",
            Self::InvalidLink => "invalid_document_link",
            Self::InvalidReference => "invalid_media_reference",
            Self::MissingRepresentation => "media_representation_unavailable",
        })
    }
}
impl std::error::Error for DocumentError {}
type R<T> = std::result::Result<T, DocumentError>;

#[derive(Clone, Copy)]
enum Context {
    Root,
    Block,
    Inline,
    List,
    Row,
    Cell,
    Paragraph,
    Code,
    Image,
    FirstItem,
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Metadata {
    pub title: Option<String>,
    pub description: Option<String>,
    pub excerpt: Option<String>,
    pub canonical: Option<Url>,
    pub noindex: bool,
    pub image: Option<(String, String)>,
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Rendered {
    pub seo: Metadata,
    pub breadcrumbs: Vec<(String, String)>,
    pub content: String,
    pub byline: Option<String>,
    pub featured: String,
    pub template: Option<String>,
}

impl Node {
    fn children(&self) -> &[Node] {
        match self {
            Self::Doc { content, .. }
            | Self::Blockquote { content, .. }
            | Self::Shared { content, .. }
            | Self::BulletList { content, .. }
            | Self::OrderedList { content, .. }
            | Self::ListItem { content, .. }
            | Self::Table { content, .. }
            | Self::TableRow { content, .. }
            | Self::TableHeader { content, .. }
            | Self::TableCell { content, .. }
            | Self::CodeBlock { content, .. }
            | Self::Gallery { content, .. }
            | Self::Paragraph { content, .. }
            | Self::Heading { content, .. } => content,
            Self::Text { .. }
            | Self::HardBreak { .. }
            | Self::TableOfContents { .. }
            | Self::Button { .. }
            | Self::MediaReference { .. } => &[],
        }
    }

    fn contains(&self, predicate: fn(&Node) -> bool) -> bool {
        predicate(self)
            || self
                .children()
                .iter()
                .any(|child| child.contains(predicate))
    }

    fn append_text(&self, out: &mut String) {
        match self {
            Self::Text { text, .. } => out.push_str(text),
            Self::HardBreak { .. } => out.push('\n'),
            Self::MediaReference { attrs } => attrs.append_text(out),
            Self::Button { attrs } => append_line(out, &attrs.label),
            _ => {
                for child in self.children() {
                    child.append_text(out);
                }
                if matches!(
                    self,
                    Self::Paragraph { .. } | Self::Heading { .. } | Self::CodeBlock { .. }
                ) {
                    out.push('\n');
                }
            }
        }
    }

    fn first_image(&self) -> Option<&MediaAttrs> {
        match self {
            Self::MediaReference { attrs } => Some(attrs),
            _ => self.children().iter().find_map(Self::first_image),
        }
    }

    fn excerpt(&self) -> Option<String> {
        if let Self::Paragraph { .. } = self {
            let mut text = String::new();
            self.append_text(&mut text);
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            return (!text.is_empty()).then_some(text);
        }
        self.children().iter().find_map(Self::excerpt)
    }

    fn collect_headings(&self, titles: &mut Vec<String>) {
        if let Self::Heading { .. } = self {
            let mut text = String::new();
            self.append_text(&mut text);
            titles.push(text);
        } else {
            for child in self.children() {
                child.collect_headings(titles);
            }
        }
    }
}

fn append_line(out: &mut String, value: &str) {
    if !value.is_empty() {
        out.push_str(value);
        out.push('\n');
    }
}

impl MediaAttrs {
    fn append_text(&self, out: &mut String) {
        append_line(out, &self.alt);
        if let Some(caption) = &self.caption {
            append_line(out, caption);
        }
    }
}

pub struct Document {
    root: Node,
    references: BTreeSet<MediaRef>,
}

impl Document {
    pub(crate) fn parse_input(version: i32, value: &Value) -> laravel::Result<Self> {
        Self::parse(version, value).map_err(|error| {
            if error == DocumentError::UnsupportedStructure
                && let Some(diagnostic) = diagnostic::locate(value)
            {
                return laravel::Error::new(422, diagnostic);
            }
            super::store::invalid(&error.to_string())
        })
    }

    pub fn parse(version: i32, value: &Value) -> R<Self> {
        if version != SCHEMA_VERSION {
            return Err(DocumentError::UnsupportedVersion);
        }
        let root: Node = serde_json::from_value(value.clone())
            .map_err(|_| DocumentError::UnsupportedStructure)?;
        let mut references = BTreeSet::new();
        validate(&root, Context::Root, &mut references)?;
        Ok(Self { root, references })
    }
    pub fn references(&self) -> &BTreeSet<MediaRef> {
        &self.references
    }
    pub(crate) fn search_text(&self) -> String {
        let mut out = String::new();
        if let Some(byline) = &self.attrs().byline {
            append_line(&mut out, byline);
        }
        if let Some(featured) = &self.attrs().featured_image {
            featured.append_text(&mut out);
        }
        self.root.append_text(&mut out);
        if out.ends_with('\n') {
            out.pop();
        }
        out
    }
    fn attrs(&self) -> &DocumentAttrs {
        let Node::Doc { attrs, .. } = &self.root else {
            unreachable!("validated document root")
        };
        attrs
    }
    pub(crate) fn template(&self) -> Option<&str> {
        self.attrs().page_template.as_deref()
    }
    fn metadata(
        &self,
        base: &Url,
        mut resolve: impl FnMut(&MediaRef) -> Option<String>,
    ) -> R<Metadata> {
        let attrs = self.attrs();
        let seo = attrs.seo.as_deref();
        let image = seo
            .and_then(|s| s.social_image.as_ref())
            .or(attrs.featured_image.as_ref())
            .or_else(|| self.root.first_image());
        let image = if let Some(image) = image {
            let url = resolve(&reference(image)?).ok_or(DocumentError::MissingRepresentation)?;
            Some((image_url(base, &url)?.into(), image.alt.clone()))
        } else {
            None
        };
        let description = nonempty(seo.and_then(|s| s.description.as_deref())).map(str::to_owned);
        Ok(Metadata {
            title: nonempty(seo.and_then(|s| s.title.as_deref())).map(str::to_owned),
            excerpt: if description.is_none() {
                self.root.excerpt()
            } else {
                None
            },
            description,
            noindex: seo.and_then(|s| s.noindex).unwrap_or(false),
            canonical: preferred_url(base, seo.and_then(|s| s.canonical.as_deref()))?,
            image,
        })
    }
    /// Both preview and publication use this renderer, with an owning
    /// operation resolving the exact authorized representation URL.
    pub(crate) fn render(
        &self,
        canonical: &Url,
        mut resolve: impl FnMut(&MediaRef) -> Option<String>,
    ) -> R<Rendered> {
        let seo = self.metadata(canonical, &mut resolve)?;
        self.render_images(canonical, seo, |reference, alt| {
            let url = resolve(reference).ok_or(DocumentError::MissingRepresentation)?;
            let url = image_url(canonical, &url)?;
            let mut img = String::from("<img");
            attribute(&mut img, "src", url.as_str());
            attribute(&mut img, "alt", alt);
            img.push('>');
            Ok(img)
        })
    }

    pub(crate) fn card_thumbnail(
        &self,
        images: &std::collections::BTreeMap<MediaRef, Picture>,
    ) -> R<Option<Thumbnail>> {
        self.attrs()
            .featured_image
            .as_ref()
            .map(|image| {
                Ok(Thumbnail {
                    picture: images
                        .get(&reference(image)?)
                        .ok_or(DocumentError::MissingRepresentation)?
                        .clone(),
                    alt: image.alt.clone(),
                })
            })
            .transpose()
    }
    pub(crate) fn byline(&self) -> Option<String> {
        self.attrs()
            .byline
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
    pub(crate) fn render_public(
        &self,
        canonical: &Url,
        images: &std::collections::BTreeMap<MediaRef, Picture>,
        custom_layout: bool,
        retained_featured: Option<&Thumbnail>,
    ) -> R<(Rendered, Option<Thumbnail>)> {
        let mut priority = true;
        let thumbnail = match retained_featured {
            Some(image) => Some(image.clone()),
            None => self.card_thumbnail(images)?,
        };
        let seo = self.metadata(canonical, |reference| {
            images.get(reference).map(|p| p.fallback.url.clone())
        })?;
        let rendered = self.render_images(canonical, seo, |reference, alt| {
            let picture = if priority && let Some(featured) = &thumbnail {
                &featured.picture
            } else {
                images
                    .get(reference)
                    .ok_or(DocumentError::MissingRepresentation)?
            };
            let markup = picture.render(alt, Slot::Content, priority, custom_layout);
            priority = false;
            Ok(markup)
        })?;
        Ok((rendered, thumbnail))
    }

    fn render_images(
        &self,
        canonical: &Url,
        seo: Metadata,
        mut resolve: impl FnMut(&MediaRef, &str) -> R<String>,
    ) -> R<Rendered> {
        let attrs = self.attrs();
        let mut html = Rendered {
            seo,
            byline: self.byline(),
            template: attrs.page_template.clone(),
            ..Default::default()
        };
        if let Some(image) = &attrs.featured_image {
            render_image(image, &mut resolve, &mut html.featured)?;
        }
        let mut outline = Outline::default();
        if self
            .root
            .contains(|n| matches!(n, Node::TableOfContents { .. }))
        {
            self.root.collect_headings(&mut outline.titles);
        }
        render_node(
            &self.root,
            canonical,
            &mut resolve,
            &mut html.content,
            &mut outline,
        )?;
        Ok(html)
    }
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn image_url(base: &Url, href: &str) -> R<Url> {
    let url = link_url(base, href)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(DocumentError::InvalidReference);
    }
    Ok(url)
}

fn preferred_url(base: &Url, value: Option<&str>) -> R<Option<Url>> {
    let Some(href) = nonempty(value) else {
        return Ok(None);
    };
    let url = link_url(base, href)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(DocumentError::InvalidLink);
    }
    Ok(Some(url))
}

fn text_valid(value: &str) -> bool {
    !value.contains('\0')
}

// The initial Link extension's ordinary web and contact navigation schemes.
// Relative links are resolved using URL semantics, never concatenated as HTML.
// Active executable/local-file URLs are not a safe public representation.
const LINK_SCHEMES: &[&str] = &[
    "http", "https", "ftp", "ftps", "mailto", "tel", "callto", "sms", "cid", "xmpp",
];
fn link_url(base: &Url, href: &str) -> R<Url> {
    if href.is_empty() || href.chars().any(char::is_control) {
        return Err(DocumentError::InvalidLink);
    }
    let url = base.join(href).map_err(|_| DocumentError::InvalidLink)?;
    if !LINK_SCHEMES.contains(&url.scheme()) {
        return Err(DocumentError::InvalidLink);
    }
    Ok(url)
}

fn validate_marks(marks: &[Mark]) -> R<()> {
    let mut types = BTreeSet::new();
    for mark in marks {
        let kind = match mark {
            Mark::Bold { attrs } => {
                let _ = attrs;
                "bold"
            }
            Mark::Italic { attrs } => {
                let _ = attrs;
                "italic"
            }
            Mark::Link { attrs } => {
                link_url(
                    &Url::parse("https://document.invalid/").expect("constant URL"),
                    &attrs.href,
                )?;
                for value in [&attrs.target, &attrs.rel, &attrs.class, &attrs.title]
                    .into_iter()
                    .flatten()
                {
                    if !text_valid(value) {
                        return Err(DocumentError::InvalidLink);
                    }
                }
                "link"
            }
        };
        if !types.insert(kind) {
            return Err(DocumentError::DuplicateMark);
        }
    }
    Ok(())
}

fn reference(a: &MediaAttrs) -> R<MediaRef> {
    if !text_valid(&a.alt) || a.caption.as_deref().is_some_and(|s| !text_valid(s)) {
        return Err(DocumentError::InvalidReference);
    }
    let media_id = parse_id(&a.media_id).map_err(|_| DocumentError::InvalidReference)?;
    let source = parse_id(&a.source_revision).map_err(|_| DocumentError::InvalidReference)?;
    // Canonical identity comparison; the authoritative JSON is not rewritten.
    Ok(MediaRef {
        media_id: media_id.to_string(),
        source_revision: source.to_string(),
    })
}
fn validate(node: &Node, context: Context, references: &mut BTreeSet<MediaRef>) -> R<()> {
    let invalid = DocumentError::UnsupportedStructure;
    let children = |nodes: &[Node], kind, refs: &mut BTreeSet<MediaRef>| -> R<()> {
        for n in nodes {
            validate(n, kind, refs)?;
        }
        Ok(())
    };
    match (context, node) {
        (Context::Root, Node::Doc { attrs, content }) if !content.is_empty() => {
            if attrs
                .byline
                .iter()
                .chain(&attrs.page_template)
                .any(|s| !text_valid(s))
            {
                return Err(invalid);
            }
            if let Some(seo) = &attrs.seo {
                if seo
                    .title
                    .iter()
                    .chain(&seo.description)
                    .chain(&seo.canonical)
                    .any(|s| !text_valid(s))
                {
                    return Err(invalid);
                }
                preferred_url(
                    &Url::parse("https://document.invalid/").expect("constant URL"),
                    seo.canonical.as_deref(),
                )?;
                if let Some(image) = &seo.social_image {
                    references.insert(reference(image)?);
                }
            }
            if let Some(image) = &attrs.featured_image {
                references.insert(reference(image)?);
            }
            children(content, Context::Block, references)
        }
        (
            Context::Block | Context::FirstItem | Context::Paragraph,
            Node::Paragraph { content, .. },
        ) => children(content, Context::Inline, references),
        (Context::Block, Node::Heading { attrs, content }) if (1..=6).contains(&attrs.level) => {
            children(content, Context::Inline, references)
        }
        (Context::Block, Node::Blockquote { content, .. }) if !content.is_empty() => {
            children(content, Context::Block, references)
        }
        (Context::Block, Node::BulletList { content, .. }) if !content.is_empty() => {
            children(content, Context::List, references)
        }
        (Context::Block, Node::OrderedList { attrs, content }) if !content.is_empty() => {
            if attrs
                .numbering
                .as_deref()
                .is_some_and(|s| !matches!(s, "1" | "a" | "A" | "i" | "I"))
            {
                return Err(DocumentError::InvalidList);
            }
            children(content, Context::List, references)
        }
        (Context::List, Node::ListItem { content, .. }) if !content.is_empty() => {
            validate(&content[0], Context::FirstItem, references)?;
            children(&content[1..], Context::Block, references)
        }
        (Context::Block, Node::Table { content, .. }) if !content.is_empty() => {
            let width = content[0].children().len();
            if content.iter().any(|row| row.children().len() != width) {
                return Err(invalid);
            }
            children(content, Context::Row, references)
        }
        (Context::Row, Node::TableRow { content, .. }) if !content.is_empty() => {
            children(content, Context::Cell, references)
        }
        (Context::Cell, Node::TableHeader { content, .. } | Node::TableCell { content, .. })
            if !content.is_empty() =>
        {
            children(content, Context::Paragraph, references)
        }
        (Context::Block, Node::CodeBlock { attrs, content }) => {
            if attrs.language.as_deref().is_some_and(|s| !text_valid(s)) {
                return Err(invalid);
            }
            children(content, Context::Code, references)
        }
        (Context::Code, Node::Text { text, marks })
            if !text.is_empty() && text_valid(text) && marks.is_empty() =>
        {
            Ok(())
        }
        (Context::Block, Node::TableOfContents { .. }) => Ok(()),
        (Context::Block, Node::Button { attrs }) => {
            if attrs.label.trim().is_empty() || !text_valid(&attrs.label) {
                return Err(invalid);
            }
            link_url(
                &Url::parse("https://document.invalid/").expect("constant URL"),
                &attrs.href,
            )?;
            Ok(())
        }
        (Context::Block, Node::Shared { attrs, content }) if !content.is_empty() => {
            if parse_id(&attrs.block_id).is_err()
                || parse_id(&attrs.revision_id).is_err()
                || content
                    .iter()
                    .any(|child| child.contains(|n| matches!(n, Node::Shared { .. })))
            {
                return Err(invalid);
            }
            children(content, Context::Block, references)
        }
        (Context::Block, Node::Gallery { content, .. }) if !content.is_empty() => {
            children(content, Context::Image, references)
        }
        (Context::Block | Context::Image, Node::MediaReference { attrs }) => {
            references.insert(reference(attrs)?);
            Ok(())
        }
        (Context::Inline, Node::Text { text, marks }) if !text.is_empty() && text_valid(text) => {
            validate_marks(marks)
        }
        (Context::Inline, Node::HardBreak { marks, .. }) => validate_marks(marks),
        (Context::Block, Node::Heading { .. }) => Err(DocumentError::InvalidHeading),
        (Context::List | Context::FirstItem, _)
        | (Context::Block, Node::OrderedList { .. } | Node::BulletList { .. }) => {
            Err(DocumentError::InvalidList)
        }
        (Context::Inline, _) => Err(DocumentError::InvalidInline),
        _ => Err(invalid),
    }
}

/// Escape plain data exactly once at an HTML text/quoted attribute boundary.
pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        out.push_str(match ch {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&#39;",
            c => {
                out.push(c);
                continue;
            }
        });
    }
    out
}
fn attribute(out: &mut String, name: &str, value: &str) {
    write!(out, " {name}=\"{}\"", escape(value)).expect("String write");
}
fn direction(out: &mut String, dir: Option<Direction>) {
    if let Some(dir) = dir {
        attribute(out, "dir", dir.as_str());
    }
}

fn render_marks(
    marks: &[Mark],
    base: &Url,
    out: &mut String,
    inline: impl FnOnce(&mut String),
) -> R<()> {
    for mark in marks {
        match mark {
            Mark::Bold { .. } => out.push_str("<strong>"),
            Mark::Italic { .. } => out.push_str("<em>"),
            Mark::Link { attrs } => {
                out.push_str("<a");
                attribute(out, "href", link_url(base, &attrs.href)?.as_str());
                if let Some(target) = &attrs.target {
                    attribute(out, "target", target);
                }
                let needs_noopener = attrs.target.as_deref().is_some_and(|t| {
                    !t.is_empty()
                        && !matches!(
                            t.to_ascii_lowercase().as_str(),
                            "_self" | "_parent" | "_top"
                        )
                });
                if needs_noopener {
                    let mut rel = attrs
                        .rel
                        .as_deref()
                        .unwrap_or("")
                        .split_ascii_whitespace()
                        .filter(|s| !s.eq_ignore_ascii_case("opener"))
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    if !rel.iter().any(|s| s.eq_ignore_ascii_case("noopener")) {
                        rel.push("noopener".into());
                    }
                    attribute(out, "rel", &rel.join(" "));
                } else if let Some(rel) = &attrs.rel {
                    attribute(out, "rel", rel);
                }
                if let Some(class) = &attrs.class {
                    attribute(out, "class", class);
                }
                if let Some(title) = &attrs.title {
                    attribute(out, "title", title);
                }
                out.push('>');
            }
        }
    }
    inline(out);
    for mark in marks.iter().rev() {
        out.push_str(match mark {
            Mark::Bold { .. } => "</strong>",
            Mark::Italic { .. } => "</em>",
            Mark::Link { .. } => "</a>",
        });
    }
    Ok(())
}

fn render_image(
    attrs: &MediaAttrs,
    resolve: &mut impl FnMut(&MediaRef, &str) -> R<String>,
    out: &mut String,
) -> R<()> {
    out.push_str("<figure");
    direction(out, attrs.dir);
    out.push('>');
    out.push_str(&resolve(&reference(attrs)?, &attrs.alt)?);
    if let Some(caption) = attrs.caption.as_deref().filter(|v| !v.is_empty()) {
        write!(out, "<figcaption>{}</figcaption>", escape(caption)).expect("String write");
    }
    out.push_str("</figure>");
    Ok(())
}

#[derive(Default)]
struct Outline {
    titles: Vec<String>,
    current: usize,
}
impl Outline {
    fn render(&self, dir: Option<Direction>, out: &mut String) {
        if self.titles.iter().all(|title| title.trim().is_empty()) {
            return;
        }
        out.push_str(r#"<nav class="achrix-contents""#);
        direction(out, dir);
        out.push_str("><ol>");
        for (i, title) in self.titles.iter().enumerate() {
            if !title.trim().is_empty() {
                write!(
                    out,
                    r##"<li><a href="#achrix-heading-{}">{}</a></li>"##,
                    i + 1,
                    escape(title.trim())
                )
                .expect("String write");
            }
        }
        out.push_str("</ol></nav>");
    }
}

fn render_node(
    node: &Node,
    base: &Url,
    resolve: &mut impl FnMut(&MediaRef, &str) -> R<String>,
    out: &mut String,
    outline: &mut Outline,
) -> R<()> {
    let block = |tag: &str,
                 dir,
                 nodes: &[Node],
                 extra: &[(&str, String)],
                 resolve: &mut _,
                 out: &mut String,
                 outline: &mut Outline|
     -> R<()> {
        write!(out, "<{tag}").expect("String write");
        direction(out, dir);
        for (key, value) in extra {
            attribute(out, key, value);
        }
        out.push('>');
        for child in nodes {
            render_node(child, base, resolve, out, outline)?;
        }
        write!(out, "</{tag}>").expect("String write");
        Ok(())
    };
    match node {
        Node::Doc { attrs, content } => {
            block("div", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::Paragraph { attrs, content } => {
            block("p", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::Heading { attrs, content } => {
            let mut extra = Vec::new();
            if !outline.titles.is_empty() {
                outline.current += 1;
                extra.push(("id", format!("achrix-heading-{}", outline.current)));
            }
            block(
                &format!("h{}", attrs.level),
                attrs.dir,
                content,
                &extra,
                resolve,
                out,
                outline,
            )
        }
        Node::Blockquote { attrs, content } => {
            block("blockquote", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::BulletList { attrs, content } => {
            block("ul", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::OrderedList { attrs, content } => {
            let mut extra = Vec::new();
            if attrs.start != 1 {
                extra.push(("start", attrs.start.to_string()));
            }
            if let Some(numbering) = &attrs.numbering {
                extra.push(("type", numbering.clone()));
            }
            block("ol", attrs.dir, content, &extra, resolve, out, outline)
        }
        Node::ListItem { attrs, content } => {
            block("li", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::Shared { attrs, content } => {
            block("div", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::Table { attrs, content } => {
            block("table", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::TableRow { attrs, content } => {
            block("tr", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::TableCell { attrs, content } => {
            block("td", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::TableHeader { attrs, content } => {
            block("th", attrs.dir, content, &[], resolve, out, outline)
        }
        Node::Gallery { attrs, content } => block(
            "div",
            attrs.dir,
            content,
            &[("class", "achrix-gallery".into())],
            resolve,
            out,
            outline,
        ),
        Node::Button { attrs } => {
            out.push_str(r#"<a class="achrix-button""#);
            direction(out, attrs.dir);
            attribute(out, "href", link_url(base, &attrs.href)?.as_str());
            write!(out, ">{}</a>", escape(&attrs.label)).expect("String write");
            Ok(())
        }
        Node::TableOfContents { attrs } => {
            outline.render(attrs.dir, out);
            Ok(())
        }
        Node::CodeBlock { attrs, content } => {
            out.push_str("<pre");
            direction(out, attrs.dir);
            out.push_str("><code");
            if let Some(language) = &attrs.language {
                attribute(out, "data-language", language);
            }
            out.push('>');
            for child in content {
                render_node(child, base, resolve, out, outline)?;
            }
            out.push_str("</code></pre>");
            Ok(())
        }
        Node::MediaReference { attrs } => render_image(attrs, resolve, out),
        Node::Text { text, marks } => {
            render_marks(marks, base, out, |out| out.push_str(&escape(text)))
        }
        Node::HardBreak { attrs, marks } => render_marks(marks, base, out, |out| {
            out.push_str("<br");
            direction(out, attrs.dir);
            out.push('>');
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seo_defaults_and_validation() {
        let mut value = json!({"type":"doc","attrs":{"seo":{"canonical":"../original","title":"  "}},
            "content":[{"type":"paragraph"},{"type":"blockquote","content":[
                {"type":"paragraph","content":[{"type":"text","text":"پیا"},{"type":"text","text":"م","marks":[{"type":"bold"}]},{"type":"hardBreak"},{"type":"text","text":"   Source "}]}
            ]},{"type":"mediaReference","attrs":{"mediaId":"10000000-0000-4000-8000-000000000001","sourceRevision":"10000000-0000-4000-8000-000000000002","alt":"تصویر"}}]});
        let url = Url::parse("https://example.test/guide/site").unwrap();
        let document = Document::parse(1, &value).unwrap();
        let metadata = document
            .render(&url, |_| Some("/photo.jpg".into()))
            .unwrap()
            .seo;
        assert_eq!(metadata.title, None);
        assert_eq!(metadata.excerpt.as_deref(), Some("پیام Source"));
        assert_eq!(
            metadata.canonical.unwrap().as_str(),
            "https://example.test/original"
        );
        assert_eq!(
            metadata.image,
            Some(("https://example.test/photo.jpg".into(), "تصویر".into()))
        );
        for invalid in [
            json!({"canonical":"javascript:bad"}),
            json!({"canonical":"https://u:p@example.test/"}),
            json!({"canonical":"mailto:example@test.invalid"}),
            json!({"title":"x\u{0}"}),
            json!({"title":false}),
            json!({"socialImage":{"mediaId":"invalid","sourceRevision":"invalid","alt":"Photo"}}),
            json!({"unknown":true}),
        ] {
            value["attrs"]["seo"] = invalid;
            assert!(Document::parse(1, &value).is_err());
        }
    }

    #[test]
    fn native_roundtrip_semantics_and_retained_unknowns() {
        let media = "10000000-0000-4000-8000-000000000004";
        let source = "10000000-0000-4000-8000-000000000005";
        let original = json!({"type":"doc","attrs":{"dir":"auto"},"content":[
            {"type":"heading","attrs":{"level":2,"dir":"rtl"},"content":[{"type":"text","text":"عنوان English"}]},
            {"type":"paragraph","attrs":{"dir":"ltr"},"content":[{"type":"text","text":" A & < B ","marks":[{"type":"bold"},{"type":"link","attrs":{"href":"item","title":"Source & details","target":"_blank","rel":"sponsored","class":null}}]},{"type":"hardBreak","attrs":{"dir":"auto"}},{"type":"text","text":"نیم‌فاصله"}]},
            {"type":"orderedList","attrs":{"start":5,"type":null,"dir":"auto"},"content":[{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"Fifth"}]}]}]},
            {"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"تصویر & متن","dir":"auto"}},
            {"type":"paragraph"}
        ]});
        let document = Document::parse(1, &original).unwrap();
        let base = Url::parse("https://example.test/site/post").unwrap();
        let html = document
            .render(&base, |r| {
                assert_eq!(r.media_id, media);
                assert_eq!(r.source_revision, source);
                Some("/site/assets/image.png".into())
            })
            .unwrap()
            .content;
        assert!(html.contains("<h2 dir=\"rtl\">عنوان English</h2>"));
        assert!(html.contains("https://example.test/site/item"));
        assert!(html.contains("rel=\"sponsored noopener\""));
        assert!(!html.contains("nofollow"));
        assert!(html.contains(" A &amp; &lt; B "));
        assert!(html.contains("start=\"5\""));
        assert!(html.contains("alt=\"تصویر &amp; متن\""));
        assert_eq!(document.references().len(), 1);
        assert_eq!(
            document.render(&base, |_| None),
            Err(DocumentError::MissingRepresentation)
        );
        let mut unknown = original.clone();
        unknown["content"][0]["attrs"]["futureField"] = json!("retain this");
        let saved = unknown.clone();
        assert!(matches!(
            Document::parse(1, &unknown),
            Err(DocumentError::UnsupportedStructure)
        ));
        assert_eq!(unknown, saved);
        assert!(matches!(
            Document::parse(2, &original),
            Err(DocumentError::UnsupportedVersion)
        ));
        let mut invalid = original.clone();
        invalid["content"][0]["content"] = json!([{"type":"paragraph"}]);
        assert!(Document::parse(1, &invalid).is_err());
        let mut invalid = original.clone();
        invalid["content"][1]["content"][0]["marks"][1]["attrs"]["href"] =
            json!("javascript:invalid");
        assert!(matches!(
            Document::parse(1, &invalid),
            Err(DocumentError::InvalidLink)
        ));
    }

    #[test]
    fn structured_blocks_share_preview_and_search_semantics() {
        let media = "10000000-0000-4000-8000-000000000004";
        let source = "10000000-0000-4000-8000-000000000005";
        let heading = json!({"type":"heading","attrs":{"level":3},"content":[{"type":"text","text":"تن"},{"type":"text","text":"ظیمات &","marks":[{"type":"bold"}]}]});
        let image = json!({"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"Logo","caption":"<تصویر>"}});
        let value = json!({"type":"doc","content":[
            {"type":"tableOfContents"},heading,
            {"type":"sharedBlock","attrs":{"blockId":media,"revisionId":source},"content":[{"type":"blockquote","content":[heading]}]},
            {"type":"table","content":[{"type":"tableRow","content":[
                {"type":"tableHeader","content":[{"type":"paragraph","content":[{"type":"text","text":"Name"}]}]},
                {"type":"tableCell","content":[{"type":"paragraph","content":[{"type":"text","text":"A"},{"type":"hardBreak"},{"type":"text","text":"B"}]}]}
            ]}]},
            {"type":"codeBlock","attrs":{"language":"html\" >"},"content":[{"type":"text","text":"  <script>\n&"}]},
            {"type":"gallery","content":[image,image]},
            {"type":"button","attrs":{"href":"next","label":"A < B"}}
        ]});
        let doc = Document::parse(1, &value).unwrap();
        assert_eq!(doc.references().len(), 1);
        assert_eq!(
            doc.search_text(),
            "تنظیمات &\nتنظیمات &\nName\nA\nB\n  <script>\n&\nLogo\n<تصویر>\nLogo\n<تصویر>\nA < B"
        );
        let base = Url::parse("https://example.test/site/page").unwrap();
        let html = doc
            .render(&base, |_| Some("/images/one".into()))
            .unwrap()
            .content;
        for i in 1..=2 {
            assert!(html.contains(&format!(
                r##"href="#achrix-heading-{i}">تنظیمات &amp;</a>"##
            )));
            assert!(html.contains(&format!(
                r#"<h3 id="achrix-heading-{i}">تن<strong>ظیمات &amp;</strong></h3>"#
            )));
        }
        assert!(html.contains("<th><p>Name</p></th><td><p>A<br>B</p></td>"));
        assert!(
            html.contains("<code data-language=\"html&quot; &gt;\">  &lt;script&gt;\n&amp;</code>")
        );
        assert_eq!(
            html.matches("<figcaption>&lt;تصویر&gt;</figcaption>")
                .count(),
            2
        );
        assert!(html.contains(r#"href="https://example.test/site/next">A &lt; B</a>"#));
    }

    #[test]
    fn invalid_children_and_unsafe_actions_are_rejected() {
        let cell = json!({"type":"tableCell","content":[{"type":"paragraph"}]});
        let attrs = json!({"blockId":"10000000-0000-4000-8000-000000000004","revisionId":"10000000-0000-4000-8000-000000000005"});
        for node in [
            json!({"type":"button","attrs":{"label":"Click","href":"javaScript:alert(1)"}}),
            json!({"type":"button","attrs":{"label":"  ","href":"/"}}),
            json!({"type":"codeBlock","content":[{"type":"text","text":"code","marks":[{"type":"bold"}]}]}),
            json!({"type":"codeBlock","content":[{"type":"hardBreak"}]}),
            json!({"type":"gallery","content":[]}),
            json!({"type":"gallery","content":[{"type":"paragraph"}]}),
            json!({"type":"table","content":[{"type":"tableRow","content":[cell]},{"type":"tableRow","content":[cell,cell]}]}),
            json!({"type":"sharedBlock","attrs":attrs,"content":[{"type":"blockquote","content":[{"type":"sharedBlock","attrs":attrs,"content":[{"type":"paragraph"}]}]}]}),
            cell,
        ] {
            assert!(
                Document::parse(1, &json!({"type":"doc","content":[node]})).is_err(),
                "{node}"
            );
        }
    }
}
