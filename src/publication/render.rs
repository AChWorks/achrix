// SPDX-License-Identifier: MPL-2.0
//! Public presentation over typed, already-resolved semantic content.
//! The default template uses its own MiniJinja environment, not privileged
//! application views or a browser-generated HTML representation.
use super::settings::{NavLink, Settings};
use crate::editorial::{document::escape, store::Revision};
use crate::sites::binding::Binding;
use laravel::{Error, Result};
use serde::Serialize;
use url::Url;

// Exact source dependency, not a manually maintained release counter.
// Settings snapshots are recorded separately on each logical generation.
pub(crate) fn identity() -> String {
    static ID: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        crate::digest::bytes(
            concat!(
                include_str!("render.rs"),
                include_str!("settings.rs"),
                include_str!("store/collections.rs"),
                include_str!("store.rs"),
                include_str!("../../Cargo.lock"),
                include_str!("../editorial/document.rs")
            )
            .as_bytes(),
        )
    });
    ID.clone()
}
#[derive(Default)]
pub(crate) struct Presentation {
    settings: Settings,
    links: Vec<NavLink>,
    robots: String,
    home: String,
    sitemap: String,
    origin: String,
}
impl Presentation {
    pub(crate) fn new(binding: &Binding, settings: &Settings) -> Result<Self> {
        Ok(Self {
            settings: settings.clone(),
            links: settings.links(binding)?,
            robots: settings.discovery.meta(),
            home: format!("{}/", binding.address().trim_end_matches('/')),
            sitemap: format!("{}/sitemap.xml", binding.address().trim_end_matches('/')),
            origin: binding.origin().into(),
        })
    }
    fn home_label(&self) -> &str {
        if self.settings.title.is_empty() {
            "Home"
        } else {
            &self.settings.title
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Entry {
    pub content_id: String,
    pub revision_id: String,
    pub title: String,
    pub description: String,
    pub route: String,
    pub kind: String,
    pub published_at: String,
    pub modified_at: String,
}

const DEFAULT: &str = r#"<!doctype html>
<html lang="{{ language }}" dir="{{ direction }}">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{{ title }}</title><meta name="description" content="{{ description }}">
<link rel="canonical" href="{{ canonical }}">
{% if robots %}<meta name="robots" content="{{ robots }}">{% endif %}
{% if structured %}<script type="application/ld+json">{{ structured }}</script>{% endif %}
<style>body{max-width:72ch;margin:0 auto;padding:1.5rem;font:1.05rem/1.7 system-ui,sans-serif;overflow-wrap:anywhere}header,footer{margin-block:1rem}main img{max-width:100%;height:auto}a{color:#174b87}blockquote{border-inline-start:.2rem solid #cbd5e1;padding-inline-start:1rem}nav ul{padding-inline-start:1.25rem}time{color:#526070;font-size:.9rem}</style>
</head>
<body><header><nav aria-label="{{ home_label }}"><a href="{{ home }}">{{ home_label }}</a>{% if navigation %}<ul>{% for link in navigation %}<li><a href="{{ link.href }}">{{ link.label }}</a></li>{% endfor %}</ul>{% endif %}</nav></header>
<main>{% if article %}<article><h1>{{ title }}</h1>{% if published_at %}<p><time datetime="{{ published_at }}">{{ published_at[:10] }}</time></p>{% endif %}{{ body }}</article>{% else %}<h1>{{ title }}</h1>{{ body }}{% endif %}</main>
<footer>{% if sitemap %}<a href="{{ sitemap }}">Sitemap</a>{% endif %}</footer></body></html>"#;

#[derive(Serialize)]
struct Context<'a> {
    title: &'a str,
    description: &'a str,
    language: &'a str,
    direction: &'a str,
    canonical: &'a str,
    home: &'a str,
    sitemap: &'a str,
    home_label: &'a str,
    robots: &'a str,
    navigation: &'a [NavLink],
    article: bool,
    published_at: Option<&'a str>,
    body: minijinja::Value,
    structured: Option<minijinja::Value>,
}
// This compiled immutable default source is shared by public render and
// private preview. Do not parse the same template once per article.
static DEFAULT_ENVIRONMENT: std::sync::LazyLock<
    std::result::Result<minijinja::Environment<'static>, minijinja::Error>,
> = std::sync::LazyLock::new(|| {
    let mut environment = minijinja::Environment::new();
    environment.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
    environment.add_template("default.html", DEFAULT)?;
    Ok(environment)
});
fn render(context: Context<'_>) -> Result<Vec<u8>> {
    let environment = DEFAULT_ENVIRONMENT
        .as_ref()
        .map_err(|e| Error::msg(format!("Default template: {e}")))?;
    Ok(environment
        .get_template("default.html")
        .and_then(|t| t.render(context))
        .map_err(|e| Error::msg(format!("Default rendering: {e}")))?
        .into_bytes())
}
fn structured(value: serde_json::Value) -> Result<minijinja::Value> {
    let text = serde_json::to_string(&value)?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    Ok(minijinja::Value::from_safe_string(text))
}
pub(crate) fn article(
    revision: &Revision,
    entry: &Entry,
    canonical: &Url,
    body: String,
    presentation: &Presentation,
) -> Result<Vec<u8>> {
    let ty = if revision.kind == "post" {
        "BlogPosting"
    } else {
        "WebPage"
    };
    let json = serde_json::json!({"@context":"https://schema.org","@type":ty,"headline":revision.title,
        "description":revision.description,"url":canonical.as_str(),"inLanguage":revision.language,
        "datePublished":entry.published_at,"dateModified":entry.modified_at});
    render(Context {
        title: &revision.title,
        description: &revision.description,
        language: &revision.language,
        direction: &revision.direction,
        canonical: canonical.as_str(),
        home: &presentation.home,
        sitemap: if presentation.settings.discovery.noindex {
            ""
        } else {
            &presentation.sitemap
        },
        home_label: presentation.home_label(),
        robots: &presentation.robots,
        navigation: &presentation.links,
        article: true,
        published_at: Some(&entry.published_at),
        body: minijinja::Value::from_safe_string(body),
        structured: Some(structured(json)?),
    })
}
pub(crate) fn collection(
    title: &str,
    canonical: &str,
    entries: &[Entry],
    navigation: &[(String, String)],
    presentation: &Presentation,
    is_home: bool,
) -> Result<Vec<u8>> {
    let mut body = String::from("<ul>");
    for e in entries {
        body.push_str(&format!(
            "<li><a href=\"{}\">{}</a>{}</li>",
            escape(&format!("{}{}", presentation.origin, e.route)),
            escape(&e.title),
            if e.description.is_empty() {
                String::new()
            } else {
                format!("<p>{}</p>", escape(&e.description))
            }
        ));
    }
    body.push_str("</ul><nav aria-label=\"More content\"><ul>");
    for (url, label) in navigation {
        body.push_str(&format!(
            "<li><a href=\"{}\">{}</a></li>",
            escape(url),
            escape(label)
        ));
    }
    body.push_str("</ul></nav>");
    render(Context {
        title: if is_home {
            presentation.home_label()
        } else {
            title
        },
        description: if is_home {
            &presentation.settings.description
        } else {
            ""
        },
        language: &presentation.settings.language,
        direction: presentation.settings.direction.as_str(),
        canonical,
        home: &presentation.home,
        sitemap: if presentation.settings.discovery.noindex {
            ""
        } else {
            &presentation.sitemap
        },
        home_label: presentation.home_label(),
        robots: &presentation.robots,
        navigation: &presentation.links,
        article: false,
        published_at: None,
        body: minijinja::Value::from_safe_string(body),
        structured: None,
    })
}

/// Private presentation reuses the same environment and sanitized body,
/// without asserting that the revision is publicly active.
pub(crate) fn preview(revision: &Revision, canonical: &Url, body: String) -> Result<String> {
    let markup = format!(
        "<p><strong>Private saved-revision preview</strong> · {}</p>{}",
        escape(&revision.revision_id),
        body
    );
    let bytes = render(Context {
        title: &revision.title,
        description: &revision.description,
        language: &revision.language,
        direction: &revision.direction,
        canonical: canonical.as_str(),
        home: canonical.as_str(),
        sitemap: canonical.as_str(),
        home_label: "Home",
        robots: "noindex",
        navigation: &[],
        article: true,
        published_at: None,
        body: minijinja::Value::from_safe_string(markup),
        structured: None,
    })?;
    String::from_utf8(bytes).map_err(|e| Error::msg(format!("Preview encoding: {e}")))
}
