// SPDX-License-Identifier: MPL-2.0
//! Linked blocks pin an immutable snapshot. Neither updating the library nor
//! rendering a previously saved revision follows a moving library head.
use super::{
    Page, SaveOutcome, draft_from_revision, exact_revision, invalid, page, page_fetch, save_inner,
    uuid,
};
use crate::accounts::{
    self, Principal,
    SiteCapability::{EditDraft, ReadContent},
    oauth::SiteAccess,
};
use laravel::{Result, db};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

fn children(doc: &Value) -> Result<&[Value]> {
    doc["content"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("unsupported_document_structure"))
}

/// Normalize identities once, before digesting, validating or indexing the
/// document. Never rewrite titles, routes or any other author-entered text.
pub(crate) fn canonicalize(node: &mut Value) -> Result<()> {
    if node["type"] == "sharedBlock" {
        for field in ["blockId", "revisionId"] {
            let id = uuid(node["attrs"][field].as_str().unwrap_or_default())?;
            node["attrs"][field] = Value::String(id);
        }
    }
    if let Some(children) = node.get_mut("content").and_then(Value::as_array_mut) {
        for child in children {
            canonicalize(child)?;
        }
    }
    Ok(())
}

fn links(node: &Value, found: &mut Vec<Value>) -> Result<()> {
    if node["type"] == "sharedBlock" {
        let attrs = &node["attrs"];
        found.push(json!({"block_id":uuid(attrs["blockId"].as_str().unwrap_or_default())?,
            "revision_id":uuid(attrs["revisionId"].as_str().unwrap_or_default())?,"snapshot":node["content"]}));
    } else if let Some(children) = node["content"].as_array() {
        for child in children {
            links(child, found)?
        }
    }
    Ok(())
}

pub(super) async fn verify(
    tx: &mut db::Transaction<'_>,
    actor: &Principal,
    site: Uuid,
    document: &Value,
) -> Result<()> {
    let mut found = Vec::new();
    links(document, &mut found)?;
    if found.is_empty() {
        return Ok(());
    }
    accounts::authorize_site(actor, site, ReadContent).await?;
    let wanted = Value::Array(found);
    if db::query!(tx,"SELECT bool_and(b.revision_id IS NOT NULL)
        FROM jsonb_to_recordset({wanted}::jsonb) w(block_id uuid,revision_id uuid,snapshot jsonb)
        LEFT JOIN editorial_blocks b ON b.block_id=w.block_id AND b.revision_id=w.revision_id AND b.snapshot=w.snapshot")
        .scalar::<bool>().await?!=Some(true){return Err(invalid("invalid_shared_block"))}
    Ok(())
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    /// Limit results to one reusable block UUID. Omit to browse all block heads.
    block_id: Option<String>,
    /// Copy next from the previous page with the same filters. Omit to start.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
    size: Option<i64>,
}
#[derive(JsonSchema, Serialize, db::FromRow)]
pub(crate) struct Block {
    block_id: String,
    revision_id: String,
    label: String,
    #[schemars(schema_with = "crate::editorial::document::block_array")]
    snapshot: Value,
}
impl List {
    pub(crate) async fn handle(self, actor: &Principal, site: Uuid) -> Result<Page<Block>> {
        let id = self.block_id.as_deref().map(uuid).transpose()?;
        let after = self.after.as_deref().map(uuid).transpose()?;
        let size = self.size.unwrap_or(25);
        let fetch = page_fetch(size)?;
        accounts::read_site(actor,site,ReadContent,async |conn|{
            let rows=db::query!(conn,"SELECT b.block_id::text AS block_id,b.revision_id::text AS revision_id,b.label,b.snapshot
                FROM editorial_blocks b WHERE ({id}::uuid IS NULL OR b.block_id={id}::uuid)
                AND ({after}::uuid IS NULL OR b.block_id>{after}::uuid)
                AND NOT EXISTS(SELECT 1 FROM editorial_blocks n WHERE n.block_id=b.block_id AND n.parent_id=b.revision_id)
                ORDER BY b.block_id LIMIT {fetch}").select_as().await?;
            Ok(page(rows,size,|b:&Block|&b.block_id))
        }).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Keep {
    /// Fresh UUID for a new block or the existing block_id from block_list.
    block_id: String,
    /// Fresh block revision UUID. Keep it on an identical retry.
    revision_id: String,
    /// Current block revision_id from block_list, or null for a new block.
    expected_revision: Option<String>,
    /// Nonblank library name for the block.
    label: String,
    /// Post or page UUID containing the source block.
    content_id: String,
    /// Saved content revision UUID containing the block. The block cannot contain a sharedBlock.
    source_revision: String,
    /// Zero-based top-level block in the specified saved source revision.
    index: i32,
}
impl Keep {
    pub(crate) async fn handle(self, actor: &Principal, site: Uuid) -> Result<Block> {
        accounts::authorize_site(actor, site, EditDraft).await?;
        let key = accounts::site_actor_key(actor);
        let block = uuid(&self.block_id)?;
        let revision = uuid(&self.revision_id)?;
        let previous = self.expected_revision.as_deref().map(uuid).transpose()?;
        let source = uuid(&self.source_revision)?;
        let index = self.index;
        let label = self.label.trim();
        if label.is_empty() || label.contains('\0') || index < 0 {
            return Err(invalid("invalid_shared_block"));
        }
        let snapshot = accounts::read_site(actor, site, ReadContent, async |conn| {
            let saved = exact_revision(conn, &self.content_id, Some(&source)).await?;
            let value = children(&saved.document)?
                .get(index as usize)
                .ok_or_else(|| invalid("invalid_shared_block"))?;
            let mut found = Vec::new();
            links(value, &mut found)?;
            if !found.is_empty() {
                return Err(invalid("invalid_shared_block"));
            }
            Ok(json!([value]))
        })
        .await?;
        accounts::site_connection(site).await?.transaction(async |_,tx|{
            accounts::admit_site_mutation(actor,site,EditDraft).await?;
            accounts::authorize_site(actor,site,ReadContent).await?;
            let same=db::query!(tx,"SELECT label={label} AND parent_id IS NOT DISTINCT FROM {previous}::uuid
                AND source_id={source}::uuid AND source_index={index} AND actor_key={key}
                FROM editorial_blocks WHERE block_id={block}::uuid AND revision_id={revision}::uuid").scalar::<bool>().await?;
            if same==Some(false){return Err(laravel::abort(409))}
            if same.is_none() && (previous.as_ref()==Some(&revision) || db::query!(tx,"INSERT INTO editorial_blocks(block_id,revision_id,parent_id,label,source_id,source_index,snapshot,actor_key)
                    SELECT {block}::uuid,{revision}::uuid,{previous}::uuid,{label},{source}::uuid,{index},{snapshot}::jsonb,{key}
                    WHERE {previous}::uuid IS NULL OR EXISTS(SELECT 1 FROM editorial_blocks WHERE block_id={block}::uuid AND revision_id={previous}::uuid)
                    ON CONFLICT DO NOTHING RETURNING true").scalar::<bool>().await?!=Some(true)){return Err(laravel::abort(409))}
            Ok(Block{block_id:block,revision_id:revision,label:label.to_owned(),snapshot})
        }).await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Compare {
    /// Copy id from the post or page returned by content_list.
    content_id: String,
    /// Baseline revision UUID from content_history.
    left_revision: String,
    /// Revision UUID of the same item to compare against the baseline.
    right_revision: String,
}
#[derive(JsonSchema, Serialize)]
pub(crate) struct Comparison {
    changes: Vec<Difference>,
}
#[derive(JsonSchema, Serialize)]
#[schemars(transform = crate::schema::portable_integers)]
struct Difference {
    index: usize,
    left: Option<Value>,
    right: Option<Value>,
}
impl Compare {
    pub(crate) async fn handle(self, actor: &Principal, site: Uuid) -> Result<Comparison> {
        accounts::read_site(actor, site, ReadContent, async |conn| {
            let left = exact_revision(conn, &self.content_id, Some(&self.left_revision)).await?;
            let right = exact_revision(conn, &self.content_id, Some(&self.right_revision)).await?;
            let a = children(&left.document)?;
            let b = children(&right.document)?;
            Ok(Comparison {
                changes: (0..a.len().max(b.len()))
                    .filter(|&i| a.get(i) != b.get(i))
                    .map(|index| Difference {
                        index,
                        left: a.get(index).cloned(),
                        right: b.get(index).cloned(),
                    })
                    .collect(),
            })
        })
        .await
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
#[schemars(transform = crate::schema::portable_integers)]
pub(crate) struct Patch {
    /// Copy id from the post or page returned by content_list.
    content_id: String,
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Current head_revision from content_open or content_observation.
    expected_head: String,
    /// Zero-based top-level position, including the end when inserting.
    index: usize,
    /// Number of consecutive top-level blocks to remove at index. Use zero for insertion only.
    remove: usize,
    /// Replacement blocks in draft_save document.content format. Empty deletes the range.
    #[schemars(schema_with = "crate::editorial::document::block_array")]
    insert: Vec<Value>,
}
impl Patch {
    pub(crate) async fn handle(self, actor: &Principal, site: Uuid) -> Result<SaveOutcome> {
        let revision = accounts::read_site(actor, site, ReadContent, async |conn| {
            exact_revision(conn, &self.content_id, Some(&self.expected_head)).await
        })
        .await?;
        let mut draft = draft_from_revision(revision, self.operation_id, self.expected_head)?;
        let content = draft.document["content"]
            .as_array_mut()
            .ok_or_else(|| invalid("unsupported_document_structure"))?;
        let end = self
            .index
            .checked_add(self.remove)
            .filter(|&n| n <= content.len())
            .ok_or_else(|| invalid("invalid_block_range"))?;
        content.splice(self.index..end, self.insert);
        save_inner(actor, site, draft, Some(super::MutationProvenance::Patch)).await
    }
}

macro_rules! transport {
    ($input:ty,$output:ty) => {
        impl $input {
            pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<$output> {
                let (actor, site) = a.target_actor();
                self.handle(actor, site).await
            }
        }
    };
}
transport!(List, Page<Block>);
transport!(Keep, Block);
transport!(Compare, Comparison);
transport!(Patch, SaveOutcome);
