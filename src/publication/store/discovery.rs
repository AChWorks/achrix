// SPDX-License-Identifier: MPL-2.0
//! Generation-local projections. Only selected revisions and retained public
//! shards participate. The serving adapter never needs a CMS connection.
use super::{Artifact, Binding, Entry, Plan, Settings, absolute, escape, path_at};
use crate::{editorial::document::Document, search::fold};
use cookie::time::{
    OffsetDateTime,
    format_description::well_known::{Rfc2822, Rfc3339},
};
use laravel::{Error, Result};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
    sync::LazyLock,
};

const CONFIG: &str = "//achrix/discovery";
const NOT_FOUND: &str = "//achrix/404";
const FEED: &str = "//achrix/rss";
fn shard(prefix: &str) -> String {
    format!("//achrix/search/{prefix}")
}

#[derive(Serialize, Deserialize)]
struct Index {
    version: u8,
    home: String,
    language: String,
    direction: String,
    title: String,
    #[serde(default)]
    shell: Option<super::render::DiscoveryShell>,
    record_missing: bool,
    #[serde(default)]
    custom_not_found: bool,
    not_found_title: String,
    not_found_message: String,
    shards: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Row {
    pub route: String,
    pub modified: String,
    pub indexable: bool,
    pub images: BTreeSet<String>,
    title: String,
    description: String,
    fields: [String; 3],
}

impl Row {
    pub fn new(e: &Entry, document: &Document, canonical: &url::Url, html: &[u8]) -> Result<Self> {
        // Read the exact public representation, including effective per-page
        // SEO overrides and the URLs chosen by the active image profile.
        static META: LazyLock<Selector> = LazyLock::new(|| {
            Selector::parse("head meta, head link[rel=canonical], img[src]").unwrap()
        });
        let markup = Html::parse_document(
            std::str::from_utf8(html).map_err(|_| Error::msg("Invalid public HTML"))?,
        );
        let mut images = BTreeSet::new();
        let mut indexable = true;
        let mut description = e.description.clone();
        for el in markup.select(&META) {
            let node = el.value();
            let content = node.attr("content").unwrap_or_default();
            match (node.name(), node.attr("name")) {
                ("meta", Some("robots")) if content.split(',').any(|v| v.trim() == "noindex") => {
                    indexable = false
                }
                ("link", _) if node.attr("href") != Some(canonical.as_str()) => indexable = false,
                ("meta", Some("description")) => description = content.to_owned(),
                _ => {}
            }
            let source = if node.name() == "img" {
                node.attr("src")
            } else if node.attr("property") == Some("og:image") {
                Some(content)
            } else {
                None
            };
            if let Some(source) = source
                && !source.is_empty()
                && let Ok(url) = canonical.join(source)
                && matches!(url.scheme(), "https" | "http")
                && url.username().is_empty()
                && url.password().is_none()
            {
                images.insert(url.into());
            }
        }
        let decoded = percent_encoding::percent_decode_str(&e.route).decode_utf8_lossy();
        let fields = [
            fold(&e.title),
            fold(&decoded),
            document
                .search_text()
                .lines()
                .map(fold)
                .collect::<Vec<_>>()
                .join("\n"),
        ];
        Ok(Self {
            title: e.title.clone(),
            description,
            route: e.route.clone(),
            modified: e.modified_at.clone(),
            indexable,
            images,
            fields,
        })
    }
}

type Rows = BTreeMap<String, Row>;
pub(super) struct Projection {
    index: Index,
    source: Option<uuid::Uuid>,
    touched: BTreeMap<String, Rows>,
}

impl Projection {
    pub fn new(plan: &Plan<'_>, settings: &Settings, rebuild: bool) -> Result<Self> {
        let source = plan.base.filter(|_| !rebuild);
        let shards = if let Some(root) = source {
            let bytes = fs::read(plan.tree.artifact_path(root, CONFIG, "txt")?)?;
            let prior: Index = serde_json::from_slice(&bytes)?;
            if prior.version != 1
                || !prior
                    .shards
                    .iter()
                    .all(|k| k.len() == 2 && k.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(Error::msg("Invalid public search projection"));
            }
            prior.shards
        } else {
            BTreeSet::new()
        };
        let index = Index {
            version: 1,
            home: path_at(&plan.binding, "/"),
            title: settings.title.clone(),
            shell: Some(plan.presentation.discovery_shell()?),
            language: settings.language.clone(),
            direction: settings.direction.as_str().into(),
            record_missing: settings.record_missing,
            custom_not_found: plan.presentation.has_not_found(),
            not_found_title: settings.not_found_title.clone(),
            not_found_message: settings.not_found_message.clone(),
            shards,
        };
        Ok(Self {
            source,
            index,
            touched: BTreeMap::new(),
        })
    }
    pub fn update(&mut self, plan: &Plan<'_>, id: &str, row: Option<Row>) -> Result<()> {
        let prefix = &id[..2];
        if !self.touched.contains_key(prefix) {
            let rows = if let Some(root) = self.source
                && self.index.shards.contains(prefix)
            {
                let path = plan.tree.artifact_path(root, &shard(prefix), "txt")?;
                serde_json::from_slice(&fs::read(path)?)?
            } else {
                Rows::new()
            };
            self.touched.insert(prefix.to_owned(), rows);
        }
        let rows = self.touched.get_mut(prefix).unwrap();
        if let Some(row) = row {
            rows.insert(id.into(), row);
        } else {
            rows.remove(id);
        }
        Ok(())
    }
    pub fn finish(
        mut self,
        plan: &mut Plan<'_>,
        settings: &Settings,
        latest: &[Entry],
        collections: &mut super::collections::Collections,
        updated: &mut Vec<super::Collection>,
    ) -> Result<()> {
        for (prefix, rows) in self.touched {
            plan.work.sitemap_rows += rows.len();
            let pages = if settings.discovery.noindex {
                Vec::new()
            } else {
                super::sitemap_with_images(
                    &plan.binding,
                    rows.values()
                        .filter(|r| r.indexable)
                        .map(|r| (r.route.as_str(), Some(r.modified.as_str()), Some(&r.images))),
                )?
            };
            super::update_sitemap_partition(plan, collections, updated, &prefix, pages)?;
            if rows.is_empty() {
                self.index.shards.remove(&prefix);
            } else {
                self.index.shards.insert(prefix.clone());
            }
            store(
                plan,
                shard(&prefix),
                Artifact::Text(serde_json::to_vec(&rows)?),
            )?;
        }
        if self.index.custom_not_found {
            let html = super::render::not_found(&plan.presentation)?;
            store(plan, NOT_FOUND.into(), Artifact::Html(html))?;
        } else if plan.base.is_some_and(|root| {
            plan.tree
                .artifact_path(root, NOT_FOUND, "html")
                .is_ok_and(|p| p.is_file())
        }) {
            plan.artifacts.insert(NOT_FOUND.into(), Artifact::Gone);
        }
        store(
            plan,
            CONFIG.into(),
            Artifact::Text(serde_json::to_vec(&self.index)?),
        )?;
        store(
            plan,
            FEED.into(),
            Artifact::Xml(feed(&plan.binding, settings, latest)?),
        )
    }
}

fn store(plan: &mut Plan<'_>, key: String, artifact: Artifact) -> Result<()> {
    if let Some(root) = plan.base
        && let Ok(path) = plan.tree.artifact_path(root, &key, artifact.suffix()?)
        && let Artifact::Text(data) | Artifact::Xml(data) | Artifact::Html(data) = &artifact
        && fs::read(path)? == *data
    {
        return Ok(());
    }
    plan.artifacts.insert(key, artifact);
    Ok(())
}

// Mirror the current home listing. This is a recent posts feed, not a
// separate archive with a second publication schedule.
fn feed(binding: &Binding, settings: &Settings, latest: &[Entry]) -> Result<Vec<u8>> {
    let home = absolute(binding, &path_at(binding, "/"));
    let title = if settings.title.is_empty() {
        &home
    } else {
        &settings.title
    };
    let description = if settings.description.is_empty() {
        title
    } else {
        &settings.description
    };
    let mut rss = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel><title>{}</title><link>{}</link><description>{}</description><language>{}</language>"#,
        xml(title),
        xml(&home),
        xml(description),
        xml(&settings.language)
    );
    for entry in latest {
        let date = OffsetDateTime::parse(&entry.published_at, &Rfc3339)
            .map_err(|_| Error::msg("Invalid publication timestamp"))?
            .format(&Rfc2822)
            .map_err(|_| Error::msg("Invalid RSS timestamp"))?;
        rss.push_str(&format!(r#"<item><guid isPermaLink="false">urn:uuid:{}</guid><title>{}</title><link>{}</link><description>{}</description><pubDate>{}</pubDate></item>"#,
            xml(&entry.content_id),xml(&entry.title),xml(&absolute(binding,&entry.route)),xml(&entry.description),date));
    }
    rss.push_str("</channel></rss>");
    Ok(rss.into_bytes())
}
fn xml(s: &str) -> String {
    escape(&s.chars().filter(|c|matches!(c,'\t'|'\n'|'\r'|'\u{20}'..='\u{d7ff}'|'\u{e000}'..='\u{fffd}'|'\u{10000}'..='\u{10ffff}')).collect::<String>())
}

pub(super) fn missing_paths(root: &Path) -> Result<BTreeMap<String, u64>> {
    use std::os::unix::fs::MetadataExt;
    let filename = root.join("missing-paths.log");
    // A missing journal can also mean a split-user adapter cannot write it.
    // Report unavailable until provisioned or the first successful append.
    let observed = fs::symlink_metadata(&filename)?;
    if !observed.is_file() {
        return Err(Error::msg("Invalid missing path log"));
    }
    let file = fs::File::open(filename)?;
    let actual = file.metadata()?;
    if (actual.dev(), actual.ino()) != (observed.dev(), observed.ino()) {
        return Err(Error::msg("Missing path log rotated, retry"));
    }
    let mut counts = BTreeMap::new();
    for line in BufReader::new(file).lines() {
        let path = line?;
        if path.starts_with('/') && !path.chars().any(char::is_control) {
            *counts.entry(path).or_default() += 1;
        }
    }
    Ok(counts)
}

#[test]
fn a_large_gallery_preserves_all_images_across_url_elements() -> Result<()> {
    let site = Binding::parse("https://site.test/blog")?;
    let images = (0..1001)
        .map(|i| format!("https://site.test/i/{i}"))
        .collect();
    let pages = super::sitemap_with_images(&site, [("/blog/news", None, Some(&images))])?;
    assert_eq!(pages.len(), 1);
    let xml = roxmltree::Document::parse(std::str::from_utf8(&pages[0]).unwrap()).unwrap();
    let groups = xml
        .root_element()
        .children()
        .filter(|n| n.is_element())
        .map(|n| {
            n.children()
                .filter(|c| c.tag_name().name() == "image")
                .count()
        })
        .collect::<Vec<_>>();
    assert_eq!(groups, vec![1000, 1]);
    Ok(())
}
