// SPDX-License-Identifier: MPL-2.0
//! Structural checks on the actual rendered HTML. Never return ticket URLs,
//! authored markup, or the contents of links in diagnostic output.
use schemars::JsonSchema;
use scraper::{Html, Selector};
use serde::Serialize;

#[derive(JsonSchema, Serialize)]
#[schemars(transform = crate::schema::portable_integers)]
pub(crate) struct Checks {
    language: String,
    direction: String,
    title_present: bool,
    description_present: bool,
    canonical_present: bool,
    h1_count: usize,
    images: usize,
    images_without_alt: usize,
    images_without_source: usize,
    links: usize,
    links_leaving_preview: usize,
    broken_fragments: usize,
    /// Empty means no structural warnings. This does not test browser layout or fetch URLs.
    warnings: Vec<&'static str>,
}
pub(crate) fn inspect(html: &str) -> Checks {
    let d = Html::parse_document(html);
    let select = |s: &str| Selector::parse(s).expect("static selector");
    let attr = |s: &str, key: &str| {
        d.select(&select(s))
            .next()
            .and_then(|e| e.value().attr(key))
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let count = |s: &str| d.select(&select(s)).count();
    let ids = d
        .select(&select("[id]"))
        .filter_map(|e| e.value().attr("id"))
        .collect::<std::collections::BTreeSet<_>>();
    let mut report = Checks {
        language: attr("html", "lang"),
        direction: attr("html", "dir"),
        title_present: d
            .select(&select("title"))
            .any(|e| e.text().any(|s| !s.trim().is_empty())),
        description_present: !attr("meta[name=description]", "content").is_empty(),
        canonical_present: !attr("link[rel=canonical]", "href").is_empty(),
        h1_count: count("h1"),
        images: count("img"),
        images_without_alt: count("img:not([alt])"),
        images_without_source: d
            .select(&select("img"))
            .filter(|e| {
                ["src", "srcset"]
                    .iter()
                    .all(|k| e.value().attr(k).is_none_or(|v| v.trim().is_empty()))
            })
            .count(),
        links: 0,
        links_leaving_preview: 0,
        broken_fragments: 0,
        warnings: Vec::new(),
    };
    for link in d.select(&select("a[href]")) {
        report.links += 1;
        let href = link.value().attr("href").unwrap().trim();
        if let Some(fragment) = href.strip_prefix('#') {
            let id = percent_encoding::percent_decode_str(fragment).decode_utf8_lossy();
            if !id.is_empty() && !ids.contains(id.as_ref()) {
                report.broken_fragments += 1
            }
        } else if href.starts_with('/') || url::Url::parse(href).is_ok() {
            report.links_leaving_preview += 1
        }
    }
    for (problem, key) in [
        (report.h1_count != 1, "check_h1_count"),
        (!report.title_present, "missing_title"),
        (!report.description_present, "missing_description"),
        (report.images_without_alt > 0, "missing_image_alt"),
        (report.images_without_source > 0, "missing_image_source"),
        (report.broken_fragments > 0, "broken_fragment"),
    ] {
        if problem {
            report.warnings.push(key)
        }
    }
    report
}

#[test]
fn reports_structure_without_echoing_private_data() {
    let r = inspect(
        r##"<html lang="fa" dir="rtl"><title>قاب</title><h1 id="آ">a</h1><h1>b</h1><img alt="" src="x"><img><a href="#%D8%A2">ok</a><a href="#bad">broken</a><a href="https://private.invalid">out</a>"##,
    );
    assert_eq!(
        (
            r.h1_count,
            r.images,
            r.images_without_alt,
            r.images_without_source,
            r.broken_fragments,
            r.links_leaving_preview
        ),
        (2, 2, 1, 1, 1, 1)
    );
    assert!(
        !serde_json::to_string(&r)
            .unwrap()
            .contains("private.invalid")
    );
}
