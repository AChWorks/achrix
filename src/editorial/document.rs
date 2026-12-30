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

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MediaRef {
    pub media_id: String,
    pub source_revision: String,
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirAttrs {
    #[serde(default)]
    dir: Option<Direction>,
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentAttrs {
    dir: Option<Direction>,
    byline: Option<String>,
    featured_image: Option<MediaAttrs>,
    /// Pages only. Leave unset for a post.
    page_template: Option<String>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeadingAttrs {
    #[schemars(range(min = 1, max = 6))]
    level: u8,
    #[serde(default)]
    dir: Option<Direction>,
}

fn one() -> i32 {
    1
}

#[derive(JsonSchema, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderedAttrs {
    #[serde(default)]
    dir: Option<Direction>,
    #[serde(default = "one")]
    start: i32,
    #[serde(default, rename = "type")]
    #[schemars(extend("enum" = [null, "1", "a", "A", "i", "I"]))]
    numbering: Option<String>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MediaAttrs {
    /// Site Media UUID. Adding a new reference requires media:manage.
    media_id: String,
    /// Exact prepared source_id UUID of that Media item.
    source_revision: String,
    alt: String,
    #[serde(default)]
    dir: Option<Direction>,
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkAttrs {
    /// Relative URL or an absolute URL with one of the listed schemes.
    #[schemars(extend("minLength" = 1, "x-allowed-schemes" = LINK_SCHEMES))]
    href: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    rel: Option<String>,
    #[serde(default)]
    class: Option<String>,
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
        #[serde(default)]
        attrs: NoAttrs,
    },
    Italic {
        #[serde(default)]
        attrs: NoAttrs,
    },
    Link {
        attrs: LinkAttrs,
    },
}

#[derive(JsonSchema, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Node {
    Doc {
        #[serde(default)]
        attrs: DocumentAttrs,
        #[schemars(transform = blocks)]
        content: Vec<Node>,
    },
    Paragraph {
        #[serde(default)]
        attrs: DirAttrs,
        #[serde(default)]
        #[schemars(transform = inline)]
        content: Vec<Node>,
    },
    Heading {
        attrs: HeadingAttrs,
        #[serde(default)]
        #[schemars(transform = inline)]
        content: Vec<Node>,
    },
    Blockquote {
        #[serde(default)]
        attrs: DirAttrs,
        #[schemars(transform = blocks)]
        content: Vec<Node>,
    },
    BulletList {
        #[serde(default)]
        attrs: DirAttrs,
        #[schemars(transform = list)]
        content: Vec<Node>,
    },
    OrderedList {
        attrs: OrderedAttrs,
        #[schemars(transform = list)]
        content: Vec<Node>,
    },
    ListItem {
        #[serde(default)]
        attrs: DirAttrs,
        #[schemars(transform = list_item)]
        content: Vec<Node>,
    },
    MediaReference {
        attrs: MediaAttrs,
    },
    Text {
        #[schemars(extend("minLength" = 1))]
        text: String,
        #[serde(default)]
        #[schemars(transform = unique_marks)]
        marks: Vec<Mark>,
    },
    HardBreak {
        #[serde(default)]
        attrs: DirAttrs,
        #[serde(default)]
        #[schemars(transform = unique_marks)]
        marks: Vec<Mark>,
    },
}

// Derive the wire shape from the actual tagged types. Narrow the recursive
// Node at each position to the children accepted by validate(). JSON Schema
// 2020-12 applies these constraints alongside the generated $ref.
pub(super) fn schema(generator: &mut SchemaGenerator) -> Schema {
    let mut schema = generator.subschema_for::<Node>();
    schema.insert("properties".into(), json!({"type":{"const":"doc"}}));
    schema.insert("examples".into(), json!([super::store::new_document()]));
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
            "mediaReference",
        ],
        1,
    );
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
    FirstItem,
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Rendered {
    pub content: String,
    pub byline: Option<String>,
    pub featured: String,
    pub template: Option<String>,
}

pub struct Document {
    root: Node,
    references: BTreeSet<MediaRef>,
}

impl Document {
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
    fn attrs(&self) -> &DocumentAttrs {
        let Node::Doc { attrs, .. } = &self.root else {
            unreachable!("validated document root")
        };
        attrs
    }
    pub(crate) fn template(&self) -> Option<&str> {
        self.attrs().page_template.as_deref()
    }
    /// Both preview and publication use this renderer, with an owning
    /// operation resolving the exact authorized representation URL.
    pub(crate) fn render(
        &self,
        canonical: &Url,
        mut resolve: impl FnMut(&MediaRef) -> Option<String>,
    ) -> R<Rendered> {
        self.render_images(canonical, |reference, alt| {
            let url = resolve(reference).ok_or(DocumentError::MissingRepresentation)?;
            let url = link_url(canonical, &url)?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(DocumentError::InvalidReference);
            }
            let mut img = String::from("<img");
            attribute(&mut img, "src", url.as_str());
            attribute(&mut img, "alt", alt);
            img.push('>');
            Ok(img)
        })
    }

    pub(crate) fn render_public(
        &self,
        canonical: &Url,
        images: &std::collections::BTreeMap<MediaRef, Picture>,
        custom_layout: bool,
    ) -> R<(Rendered, Option<Thumbnail>)> {
        let mut priority = true;
        let mut thumbnail = None;
        let rendered = self.render_images(canonical, |reference, alt| {
            let picture = images
                .get(reference)
                .ok_or(DocumentError::MissingRepresentation)?;
            // Featured precedes inline content; no implicit thumbnail from an
            // unrelated image when the author has not chosen a featured one.
            if priority && self.attrs().featured_image.is_some() {
                thumbnail = Some(Thumbnail {
                    picture: picture.clone(),
                    alt: alt.to_owned(),
                });
            }
            let markup = picture.render(alt, Slot::Content, priority, custom_layout);
            priority = false;
            Ok(markup)
        })?;
        Ok((rendered, thumbnail))
    }

    fn render_images(
        &self,
        canonical: &Url,
        mut resolve: impl FnMut(&MediaRef, &str) -> R<String>,
    ) -> R<Rendered> {
        let attrs = self.attrs();
        let mut html = Rendered {
            byline: attrs
                .byline
                .as_deref()
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_owned),
            template: attrs.page_template.clone(),
            ..Default::default()
        };
        if let Some(image) = &attrs.featured_image {
            render_image(image, &mut resolve, &mut html.featured)?;
        }
        render_node(&self.root, canonical, &mut resolve, &mut html.content)?;
        Ok(html)
    }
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
            if let Some(image) = &attrs.featured_image {
                if !text_valid(&image.alt) {
                    return Err(invalid);
                }
                references.insert(reference(image)?);
            }
            children(content, Context::Block, references)
        }
        (Context::Block | Context::FirstItem, Node::Paragraph { content, .. }) => {
            children(content, Context::Inline, references)
        }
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
        (Context::Block, Node::MediaReference { attrs }) => {
            if !text_valid(&attrs.alt) {
                return Err(invalid);
            }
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
    out.push_str("</figure>");
    Ok(())
}

fn render_node(
    node: &Node,
    base: &Url,
    resolve: &mut impl FnMut(&MediaRef, &str) -> R<String>,
    out: &mut String,
) -> R<()> {
    let block = |tag: &str,
                 dir,
                 nodes: &[Node],
                 extra: &[(&str, String)],
                 resolve: &mut _,
                 out: &mut String|
     -> R<()> {
        write!(out, "<{tag}").expect("String write");
        direction(out, dir);
        for (key, value) in extra {
            attribute(out, key, value);
        }
        out.push('>');
        for child in nodes {
            render_node(child, base, resolve, out)?;
        }
        write!(out, "</{tag}>").expect("String write");
        Ok(())
    };
    match node {
        Node::Doc { attrs, content } => block("div", attrs.dir, content, &[], resolve, out),
        Node::Paragraph { attrs, content } => block("p", attrs.dir, content, &[], resolve, out),
        Node::Heading { attrs, content } => block(
            &format!("h{}", attrs.level),
            attrs.dir,
            content,
            &[],
            resolve,
            out,
        ),
        Node::Blockquote { attrs, content } => {
            block("blockquote", attrs.dir, content, &[], resolve, out)
        }
        Node::BulletList { attrs, content } => block("ul", attrs.dir, content, &[], resolve, out),
        Node::OrderedList { attrs, content } => {
            let mut extra = Vec::new();
            if attrs.start != 1 {
                extra.push(("start", attrs.start.to_string()));
            }
            if let Some(numbering) = &attrs.numbering {
                extra.push(("type", numbering.clone()));
            }
            block("ol", attrs.dir, content, &extra, resolve, out)
        }
        Node::ListItem { attrs, content } => block("li", attrs.dir, content, &[], resolve, out),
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
}
