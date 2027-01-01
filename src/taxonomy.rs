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
    /// Limit results to categories or tags. Omit for both.
    kind: Option<Kind>,
    /// Literal substring of the name, alias or slug. Persian and Arabic
    /// variants, whitespace, zero-width joiners and case are folded. Required for taxonomy_resolve.
    search: Option<String>,
    /// Parent category UUID. Empty string selects roots. Omit for all levels except in
    /// taxonomy_tree, which starts at the roots.
    parent_id: Option<String>,
    /// Positive page size. Defaults to 50.
    size: Option<i64>,
    /// Copy next from the previous page with the same filters. Omit to start.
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
    /// Term UUID from taxonomy_list or taxonomy_resolve.
    term_id: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Usages {
    /// Category or tag UUID to look up across draft and live posts.
    term_id: String,
    /// Positive page size. Defaults to 50.
    size: Option<i64>,
    /// Copy next from the previous page with the same filters. Omit to start.
    after: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Save {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Fresh UUID for creation or the existing term UUID to edit.
    term_id: String,
    /// Null on creation. On edit, copy head_revision from taxonomy_open.
    expected_head: Option<String>,
    /// Choose category or tag on creation and preserve it on edits.
    kind: Kind,
    /// Nonblank display name.
    name: String,
    /// Unique path within the kind, relative to its prefix. Subpaths are allowed.
    slug: String,
    /// Parent category UUID. Omit for root categories and tags.
    parent_id: Option<String>,
    /// Archive description. Omit to clear.
    #[serde(default)]
    description: String,
    /// Alternate names for discovery. Omit to clear all aliases.
    #[serde(default)]
    aliases: Vec<String>,
    /// Archive title override. Leave empty to use the term name.
    #[serde(default)]
    seo_title: String,
    /// Archive metadata description. Omit to clear the override.
    #[serde(default)]
    seo_description: String,
    /// Request no indexing of the archive. Defaults to true for tags and false for categories.
    noindex: Option<bool>,
    /// Site Media UUID. New selections require media:manage. Omit both image fields to clear.
    image_id: Option<String>,
    /// Exact prepared source_id UUID belonging to image_id.
    image_revision: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Move {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Category UUID to move.
    term_id: String,
    /// Current head_revision of that category from taxonomy_open.
    expected_head: String,
    /// Parent category UUID outside the moved subtree, or null to make a root.
    parent_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Merge {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// UUID of the term to retire.
    term_id: String,
    /// Current head_revision of the retiring term from taxonomy_open.
    expected_head: String,
    /// Another non-retired term UUID of the same kind. It inherits the source name and aliases.
    replacement_id: String,
    /// Parent UUID for child categories. Defaults to replacement_id. Empty string makes roots.
    children_parent_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delete {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// UUID of the term to retire.
    term_id: String,
    /// Current head_revision of the retiring term from taxonomy_open.
    expected_head: String,
    /// Another non-retired term UUID of the same kind, or null for no replacement.
    replacement_id: Option<String>,
    /// Parent UUID for child categories. Omit for replacement or old parent. Use "" for roots.
    children_parent_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    /// UUID of this connection’s taxonomy save, move, merge or deletion.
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
