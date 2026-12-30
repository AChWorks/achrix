// SPDX-License-Identifier: MPL-2.0
//! Site-owned vocabularies. Editorial revisions keep the original identity;
//! resolving a retirement follows the selected (head or published) vocabulary.
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::parse_id,
    editorial::store::{invalid, page, page_fetch},
};
use laravel::{Result, db};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

mod read;
mod write;

/// Resolve editorial slugs and Theme selectors against the same URL spelling.
pub(crate) fn slug(input: &str) -> Result<String> {
    let relative = input.strip_prefix('/').unwrap_or(input);
    let path = crate::sites::binding::normalize_path(&format!("/{relative}"))
        .map_err(|_| invalid("taxonomy_invalid_slug"))?;
    if path == "/" {
        return Err(invalid("taxonomy_invalid_slug"));
    }
    Ok(path[1..].into())
}

// Anchor at live terms and walk backwards. A retired chain without a live
// successor disappears. Reads never mix unpublished replacement decisions
// into the published view, even for an already activated source term.
pub(crate) const RESOLVED_BODY: &str = r"
    WITH RECURSIVE selected AS (
        SELECT t.id,r.retired,r.replacement_id FROM public.taxonomy_terms t
        JOIN public.taxonomy_revisions r ON r.site_id=t.site_id AND r.term_id=t.id
          AND r.id=CASE WHEN active THEN t.active_revision ELSE t.head_revision END
        WHERE t.site_id=public.achrix_current_site()
    ), resolved(source,target) AS (
        SELECT id,id FROM selected WHERE NOT retired
        UNION ALL
        SELECT s.id,r.target FROM selected s JOIN resolved r ON r.source=s.replacement_id
        WHERE s.retired
    )
    SELECT source,target FROM resolved
";

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Category,
    Tag,
}
impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Category => "category",
            Self::Tag => "tag",
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    /// Select only these site-local identities, including retired terms.
    /// Omit for ordinary discovery. An empty array selects nothing.
    term_ids: Option<Vec<String>>,
    kind: Option<Kind>,
    /// Literal substring of the name, alias or slug. Persian and Arabic
    /// variants, whitespace, zero-width joiners and case are folded.
    search: Option<String>,
    /// Empty selects roots. Omit for all levels, or roots for taxonomy_tree.
    parent_id: Option<String>,
    size: Option<i64>,
    after: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub(crate) struct Tree(List);
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub(crate) struct Resolve(List);
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Open {
    term_id: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Usages {
    term_id: String,
    size: Option<i64>,
    after: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Save {
    operation_id: String,
    /// New UUID for creation. On edits provide its observed expected_head.
    term_id: String,
    expected_head: Option<String>,
    kind: Kind,
    name: String,
    /// Site-local path relative to the kind prefix, with optional subpaths.
    slug: String,
    parent_id: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    seo_title: String,
    #[serde(default)]
    seo_description: String,
    /// Default true for tags and false for categories.
    noindex: Option<bool>,
    image_id: Option<String>,
    image_revision: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Move {
    operation_id: String,
    term_id: String,
    expected_head: String,
    /// Null moves the category to the root.
    parent_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Merge {
    operation_id: String,
    term_id: String,
    expected_head: String,
    replacement_id: String,
    /// Default to replacement, empty string for roots.
    children_parent_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delete {
    operation_id: String,
    term_id: String,
    expected_head: String,
    replacement_id: Option<String>,
    /// Default to replacement or old parent, empty string for roots.
    children_parent_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    operation_id: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Saved {
    operation_id: String,
    term_id: String,
    revision_id: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Term {
    term_id: String,
    kind: Kind,
    head_revision: String,
    active_revision: Option<String>,
    parent_id: Option<String>,
    name: String,
    slug: String,
    description: String,
    aliases: Vec<String>,
    seo_title: String,
    seo_description: String,
    noindex: bool,
    image_id: Option<String>,
    image_revision: Option<String>,
    retired: bool,
    replacement_id: Option<String>,
    /// Number of live posts including descendants, deduplicated.
    count: i64,
    has_children: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Terms {
    items: Vec<Term>,
    next: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema, db::FromRow)]
struct Usage {
    content_id: String,
    title: String,
    active: bool,
    draft: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct UsagePage {
    items: Vec<Usage>,
    next: Option<String>,
}

use crate::search::fold;
fn id(input: &str) -> Result<String> {
    parse_id(input)
        .map(|id| id.to_string())
        .map_err(|_| invalid("taxonomy_invalid_identity"))
}
fn parse<T: serde::de::DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input).map_err(|_| invalid("taxonomy_invalid_request"))
}

pub(crate) async fn run(actor: &Principal, site: Uuid, op: &str, input: Value) -> Result<Value> {
    match op {
        "taxonomy_save" | "taxonomy_move" | "taxonomy_merge" | "taxonomy_delete" =>
            write::mutate(actor, site, op, input).await,
        "taxonomy_receipt" => accounts::read_site(actor, site, SiteCapability::TaxonomyManage, async |conn| {
            let operation = id(&parse::<Receipt>(input)?.operation_id)?;
            let key = accounts::site_actor_key(actor);
            let record: Option<write::Record> = db::query!(conn,
                "SELECT request_digest,response FROM taxonomy_receipts WHERE actor_key={key} AND operation_id={operation}::uuid"
            ).select_one_as().await?;
            Ok(record.map_or(Value::Null, |r| r.response))
        }).await,
        _ => accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
            match op {
                "taxonomy_list" | "taxonomy_resolve" | "taxonomy_tree" => {
                    let mut query: List = parse(input)?;
                    if op == "taxonomy_tree" { query.parent_id.get_or_insert_default(); }
                    if op == "taxonomy_resolve" && query.search.as_deref().is_none_or(|s| fold(s).is_empty()) {
                        return Err(invalid("taxonomy_invalid_request"));
                    }
                    Ok(serde_json::to_value(read::terms(conn, query).await?)?)
                }
                "taxonomy_open" => {
                    let term = parse::<Open>(input)?.term_id;
                    let query = List { term_ids: Some(vec![term]), ..List::default() };
                    let mut result = read::terms(conn, query).await?;
                    let item = result.items.pop().ok_or_else(|| laravel::abort(404))?;
                    Ok(serde_json::to_value(item)?)
                }
                "taxonomy_usages" => Ok(serde_json::to_value(read::usages(conn, parse(input)?).await?)?),
                _ => Err(laravel::abort(404))
            }
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folds_for_discovery_only() {
        assert_eq!(fold("هوش مصنوعي"), fold("هوش‌مصنوعی"));
        assert_eq!(fold("كي"), fold("کی"));
        assert_eq!(fold("OpenAI"), fold("open ai"));
        assert_ne!(fold("C++"), fold("C"));
    }
}
