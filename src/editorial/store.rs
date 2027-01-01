// SPDX-License-Identifier: MPL-2.0
//! Site-owned immutable revisions and draft receipts. HTTP/UI are consumers
//! of these operations, not a second authority or serialization model.
use super::document::{Direction, Document, MediaRef, SCHEMA_VERSION};
use crate::{
    accounts::{self, Principal, SiteCapability},
    config::topology::parse_id,
    media::REPRESENTATION_PROFILE,
    sites::{binding::normalize_path, catalog},
};
use laravel::{Error, Result, db};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub use super::kind::Kind;
pub(crate) mod blocks;
pub(crate) mod bulk;

#[derive(schemars::JsonSchema, Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TermLink {
    /// Category or tag UUID from taxonomy_list. Include each term once. Add only current terms.
    pub term_id: String,
    /// Set true for at most one category. Defaults to false.
    #[serde(default)]
    pub is_primary: bool,
}

fn validate_terms(kind: Kind, terms: &mut [TermLink]) -> Result<()> {
    if kind != Kind::Post && !terms.is_empty() {
        return Err(invalid("invalid_term_assignment"));
    }
    for term in terms.iter_mut() {
        term.term_id = uuid(&term.term_id)?;
    }
    terms.sort_unstable_by(|a, b| a.term_id.cmp(&b.term_id));
    if terms.windows(2).any(|p| p[0].term_id == p[1].term_id)
        || terms.iter().filter(|t| t.is_primary).count() > 1
    {
        return Err(invalid("invalid_term_assignment"));
    }
    Ok(())
}

#[derive(schemars::JsonSchema, Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    pub operation_id: String,
    /// Fresh UUID for new content. Keep this ID across all revisions.
    pub content_id: String,
    /// Null on creation. For edits, copy head_revision from content_open or content_observation.
    pub expected_head: Option<String>,
    /// Choose post or page on creation and preserve it on edits.
    pub kind: Kind,
    /// Post assignments only. Omit to keep existing terms or send an empty array to clear them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<Vec<TermLink>>,
    /// Use the version returned by draft_defaults.
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: i32,
    /// Visible title. Use nonblank text when saving a revision.
    pub title: String,
    /// Summary for discovery metadata. Use an empty string for no summary.
    pub description: String,
    /// Site path starting with /, without a query or fragment. For example, /news/first-post.
    pub route: String,
    /// Content language tag such as fa or en-US. Start with draft_defaults.
    pub language: String,
    /// Base text direction for the revision. Use auto for automatic detection.
    pub direction: Direction,
    /// Complete doc with at least one block. Start with the document from draft_defaults.
    #[schemars(schema_with = "super::document::schema")]
    pub document: Value,
}

#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Eq, Serialize, db::FromRow)]
pub struct Receipt {
    pub action: String,
    pub source_content_id: Option<String>,
    pub source_revision_id: Option<String>,
    pub operation_id: String,
    pub content_id: String,
    pub revision_id: String,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[schemars(extend("type" = "object"))]
pub enum SaveOutcome {
    Saved { receipt: Receipt },
    Replayed { receipt: Receipt },
    HeadConflict,
    OperationConflict,
    Locked,
    Trashed,
}

#[derive(db::FromRow)]
struct RetainedReceipt {
    request_digest: String,
    content_id: String,
    revision_id: String,
}

#[derive(schemars::JsonSchema, Debug, db::FromRow, Serialize)]
pub struct Summary {
    pub trashed: bool,
    pub id: String,
    pub kind: String,
    pub head_revision: String,
    pub title: String,
    pub route: String,
    pub created_at: String,
    pub modified_at: String,
    pub intended_revision: Option<String>,
    pub active_revision: Option<String>,
}

#[derive(schemars::JsonSchema, Debug, db::FromRow, Serialize)]
pub struct RevisionInfo {
    pub id: String,
    pub parent_revision: Option<String>,
    pub title: String,
    pub route: String,
    pub created_at: String,
    pub actor_key: String,
}

#[derive(schemars::JsonSchema, Debug, db::FromRow, Serialize)]
pub struct Revision {
    pub trashed: bool,
    pub content_id: String,
    pub kind: String,
    pub head_revision: String,
    pub revision_id: String,
    pub parent_revision: Option<String>,
    pub schema_version: i32,
    pub title: String,
    pub description: String,
    pub route: String,
    pub language: String,
    pub direction: String,
    #[schemars(with = "std::collections::BTreeMap<String,Value>")]
    pub document: Value,
    #[schemars(with = "Vec<TermLink>")]
    pub terms: Value,
    pub actor_key: String,
    pub created_at: String,
}

/// Recorded editorial publication state, not a network reachability claim.
#[derive(schemars::JsonSchema, Debug, Default, Serialize, db::FromRow)]
pub struct ContentPublication {
    pub intended_revision: Option<String>,
    pub active_revision: Option<String>,
    pub active_route: Option<String>,
}

/// A lightweight, current read of the owning content head, intent, active
/// revision and lock. No document body is transferred for reconciliation.
#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct ContentObservation {
    pub trashed: bool,
    pub content_id: String,
    pub head_revision: String,
    pub publication: ContentPublication,
    pub edit_lock: Option<EditLock>,
}

#[derive(db::FromRow)]
struct ObservationRow {
    trashed: bool,
    content_id: String,
    head_revision: String,
    intended_revision: Option<String>,
    active_revision: Option<String>,
    active_route: Option<String>,
    lock_id: Option<String>,
    lock_actor: Option<String>,
    lock_acquired: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OpenRevision {
    #[serde(flatten)]
    pub revision: Revision,
    pub document_error: Option<String>,
    pub edit_lock: Option<EditLock>,
    pub publication: ContentPublication,
}

#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
}

pub fn invalid(reason: &str) -> Error {
    laravel::abort_with(422, reason.to_owned())
}
pub(crate) fn uuid(value: &str) -> Result<String> {
    Ok(parse_id(value)
        .map_err(|_| invalid("invalid_identity"))?
        .to_string())
}
pub(crate) fn page_fetch(size: i64) -> Result<i64> {
    size.checked_add(1)
        .filter(|_| size > 0)
        .ok_or_else(|| invalid("invalid_page_size"))
}
pub(crate) fn page<T>(mut items: Vec<T>, size: i64, id: impl Fn(&T) -> &str) -> Page<T> {
    let next = if items.len() as u64 > size as u64 {
        items.pop();
        items.last().map(|item| id(item).to_owned())
    } else {
        None
    };
    Page { items, next }
}

fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            let mut result = serde_json::Map::new();
            for k in keys {
                result.insert(k.clone(), canonical_json(&object[k]));
            }
            Value::Object(result)
        }
        Value::Array(values) => Value::Array(values.iter().map(canonical_json).collect()),
        value => value.clone(),
    }
}

impl Draft {
    fn prepare(mut self) -> Result<(Self, Document, String)> {
        self.operation_id = uuid(&self.operation_id)?;
        self.content_id = uuid(&self.content_id)?;
        self.expected_head = self.expected_head.as_deref().map(uuid).transpose()?;
        if let Some(terms) = &mut self.terms {
            validate_terms(self.kind, terms)?;
        }
        self.route = normalize_path(&self.route).map_err(|_| invalid("invalid_content_route"))?;
        if self.title.trim().is_empty()
            || self.title.contains('\0')
            || self.description.contains('\0')
        {
            return Err(invalid("invalid_content_title_or_description"));
        }
        // BCP47-shaped language tags, without a hardcoded language registry.
        // Do not reinterpret the interface locale as document language.
        if self.language.is_empty()
            || !self
                .language
                .split('-')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(invalid("invalid_content_language"));
        }
        blocks::canonicalize(&mut self.document)?;
        let document = Document::parse(self.schema_version, &self.document)
            .map_err(|e| invalid(&e.to_string()))?;
        if self.kind != Kind::Page && document.template().is_some() {
            return Err(invalid("invalid_document_template"));
        }
        let canonical = canonical_json(&serde_json::to_value(&self)?);
        let digest = crate::digest::bytes(&serde_json::to_vec(&canonical)?);
        Ok((self, document, digest))
    }
}

/// Current site actor and capability are checked before looking at any
/// site-specific state, and again under the existing site mutation gate.
pub async fn save(actor: &Principal, site: Uuid, draft: Draft) -> Result<SaveOutcome> {
    save_inner(actor, site, draft, None).await
}

async fn save_inner(
    actor: &Principal,
    site: Uuid,
    draft: Draft,
    provenance: Option<MutationProvenance>,
) -> Result<SaveOutcome> {
    accounts::authorize_site(actor, site, SiteCapability::EditDraft).await?;
    let (draft, document, digest) = draft.prepare()?;
    let digest = match &provenance {
        Some(MutationProvenance::Restore(source)) => {
            crate::digest::bytes(format!("restore:{source}:{digest}").as_bytes())
        }
        Some(MutationProvenance::MediaUpdate(from, to)) => {
            crate::digest::bytes(&serde_json::to_vec(&("media_update", from, to, &digest))?)
        }
        Some(MutationProvenance::Duplicate { content, head }) => {
            crate::digest::bytes(&serde_json::to_vec(&("duplicate", content, head))?)
        }
        Some(MutationProvenance::Patch) => {
            crate::digest::bytes(format!("block:{digest}").as_bytes())
        }
        None => digest,
    };
    let (action, source_id, source_revision) = match &provenance {
        Some(MutationProvenance::Duplicate { content, head }) => {
            ("duplicate", Some(content.clone()), Some(head.clone()))
        }
        Some(MutationProvenance::MediaUpdate(..)) => ("media_update", None, None),
        Some(MutationProvenance::Restore(_)) => ("restore_revision", None, None),
        Some(MutationProvenance::Patch) => ("block_patch", None, None),
        None => ("save", None, None),
    };
    let conn = accounts::site_connection(site).await?;
    let key = accounts::site_actor_key(actor);
    conn.transaction(async |_, tx| {
        accounts::admit_site_mutation(actor,site,SiteCapability::EditDraft).await?;
        if provenance.is_some() {
            accounts::authorize_site(actor,site,SiteCapability::ReadContent).await?;
        }
        if matches!(&provenance,Some(MutationProvenance::MediaUpdate(..))) {
            accounts::authorize_site(actor,site,SiteCapability::ManageMedia).await?;
        }
        let op=&draft.operation_id;
        let id=&draft.content_id;
        let retained = retained_receipt(tx,&key,op).await?;
        if let Some(retained)=retained {
            return Ok(if retained.request_digest==digest {
                SaveOutcome::Replayed{receipt:Receipt{action:action.into(),source_content_id:source_id,source_revision_id:source_revision,operation_id:op.clone(),content_id:retained.content_id,revision_id:retained.revision_id}}
            } else {SaveOutcome::OperationConflict});
        }
        if let Some(MutationProvenance::Duplicate{content,head})=&provenance {
            // Check the source under the same write gate that creates the
            // independent draft. Never copy a newer, unreviewed revision.
            if !db::query!(tx,"SELECT EXISTS(SELECT 1 FROM editorial_content WHERE id={content}::uuid AND head_revision={head}::uuid)").scalar::<bool>().await?.unwrap_or(false){
                return Ok(SaveOutcome::HeadConflict);
            }
        }
        let current:Option<(String,String)>={
            #[derive(db::FromRow)]
            struct Head { kind:String, head:String, trashed:bool }
            let current:Option<Head>=db::query!(tx,"SELECT kind,head_revision::text AS head,trashed FROM editorial_content WHERE id={id}::uuid").select_one_as().await?;
            if current.as_ref().is_some_and(|h|h.trashed && draft.expected_head.as_ref()==Some(&h.head)){
                return Ok(SaveOutcome::Trashed);
            }
            current.map(|h|(h.kind,h.head))
        };
        match (&current,&draft.expected_head) {
            (None,None)=>{},
            (Some((kind,head)),Some(expected)) if kind==draft.kind.as_str() && head==expected=>{},
            _=>return Ok(SaveOutcome::HeadConflict),
        }
        // Serialize with explicit lock acquisition/recovery through the same
        // owning site gate. An exact committed receipt above remains replayable.
        if locked_by_other(tx,source_id.as_ref().unwrap_or(id),&key).await? {
            return Ok(SaveOutcome::Locked);
        }
        blocks::verify(tx,actor,site,&draft.document).await?;
        // Draft-only access does not silently expand to Media selection.
        // It can retain references already present in its exact expected
        // head; a newly introduced reference requires current selection
        // authority. Check both exact site-owned source and readiness.
        let references=serde_json::to_value(document.references())?;
        if !document.references().is_empty() {
            #[derive(db::FromRow)]
            struct ReferenceAdmission { all_retained:bool, all_ready:bool }
            let head=&draft.expected_head;
            let admission:ReferenceAdmission=db::query!(tx,r#"SELECT
                bool_and(old.revision_id IS NOT NULL) AS all_retained,
                bool_and(r.source_id IS NOT NULL) AS all_ready
                FROM jsonb_to_recordset({references}::jsonb) AS wanted("mediaId" uuid,"sourceRevision" uuid)
                LEFT JOIN editorial_revision_media old ON old.revision_id={head}::uuid AND old.media_id=wanted."mediaId" AND old.source_id=wanted."sourceRevision"
                LEFT JOIN media_sources s ON s.media_id=wanted."mediaId" AND s.id=wanted."sourceRevision"
                LEFT JOIN media_representations r ON r.source_id=s.id AND r.profile={REPRESENTATION_PROFILE}"#).select_one_as().await?.ok_or_else(||Error::msg("Missing Media reference admission"))?;
            if !admission.all_retained {
                // A manager may attach a source it just prepared, even without
                // consent to browse the private library.
                if let Err(e) = accounts::authorize_site(actor,site,SiteCapability::SelectMedia).await {
                    if e.status().as_u16()!=403 { return Err(e); }
                    accounts::authorize_site(actor,site,SiteCapability::ManageMedia).await?;
                }
            }
            if !admission.all_ready {return Err(invalid("media_representation_unavailable"));}
        }
        let revision=Uuid::new_v4().to_string();
        let kind=draft.kind.as_str();
        // Only the head is searchable. Refresh this projection in the same
        // transaction as the head, without copying it into historical revisions.
        let search_key=crate::search::head_key(&draft.title,&draft.route,&document.search_text());
        if current.is_none(){
            db::query!(tx,"INSERT INTO editorial_content(id,kind,head_revision,search_key) VALUES({id}::uuid,{kind},{revision}::uuid,{search_key})").statement().await?;
        }
        let parent=&draft.expected_head;
        let version=draft.schema_version;
        let title=&draft.title;
        let description=&draft.description;
        let route=&draft.route;
        let language=&draft.language;
        let direction=draft.direction.as_str();
        let json=&draft.document;
        db::query!(tx,"INSERT INTO editorial_revisions(id,content_id,parent_revision,schema_version,title,description,route,language,direction,document,actor_key) VALUES({revision}::uuid,{id}::uuid,{parent}::uuid,{version},{title},{description},{route},{language},{direction},{json}::jsonb,{key})").statement().await?;
        if !document.references().is_empty() {
            db::query!(tx,r#"INSERT INTO editorial_revision_media(revision_id,media_id,source_id)
                SELECT {revision}::uuid,wanted."mediaId",wanted."sourceRevision"
                FROM jsonb_to_recordset({references}::jsonb) AS wanted("mediaId" uuid,"sourceRevision" uuid)"#).statement().await?;
        }
        // Omitted membership retains the same stable IDs even during a queued
        // merge. Only an explicit edit changes the original assignment history.
        match &draft.terms {
            None if parent.is_some() => {
                db::query!(tx,"INSERT INTO editorial_revision_terms(revision_id,term_id,is_primary)
                    SELECT {revision}::uuid,term_id,is_primary FROM editorial_revision_terms WHERE revision_id={parent}::uuid").statement().await?;
            }
            Some(terms) if !terms.is_empty() => {
                let links=serde_json::to_value(terms)?;
                let source=match &provenance {
                    Some(MutationProvenance::Restore(source) | MutationProvenance::Duplicate{head:source,..})=>Some(source.clone()),
                    _=>parent.clone()
                };
                let valid=db::query!(tx,r"SELECT bool_and(t.id IS NOT NULL AND (NOT w.is_primary OR t.kind='category')
                    AND (NOT r.retired OR old.term_id IS NOT NULL))
                    FROM jsonb_to_recordset({links}::jsonb) AS w(term_id uuid,is_primary boolean)
                    LEFT JOIN taxonomy_terms t ON t.id=w.term_id
                    LEFT JOIN taxonomy_revisions r ON r.id=t.head_revision
                    LEFT JOIN editorial_revision_terms old ON old.revision_id={source}::uuid AND old.term_id=w.term_id")
                    .scalar::<bool>().await?.unwrap_or(false);
                if !valid {return Err(invalid("invalid_term_assignment"));}
                db::query!(tx,"INSERT INTO editorial_revision_terms(revision_id,term_id,is_primary)
                    SELECT {revision}::uuid,term_id,is_primary FROM jsonb_to_recordset({links}::jsonb) AS w(term_id uuid,is_primary boolean)").statement().await?;
            }
            _=>{}
        }
        if current.is_some(){db::query!(tx,"UPDATE editorial_content SET head_revision={revision}::uuid,search_key={search_key} WHERE id={id}::uuid").statement().await?;}
        let receipt=Receipt{action:action.into(),source_content_id:source_id,source_revision_id:source_revision,operation_id:op.clone(),content_id:id.clone(),revision_id:revision};
        record_receipt(tx,&key,&digest,&receipt).await?;
        Ok(SaveOutcome::Saved{receipt})
    }).await
}

async fn locked_by_other(tx: &mut db::Transaction<'_>, id: &str, key: &str) -> Result<bool> {
    Ok(db::query!(tx,"SELECT actor_key FROM editorial_edit_locks WHERE content_id={id}::uuid AND released_at IS NULL")
        .scalar::<String>().await?.is_some_and(|owner| owner!=key))
}

async fn retained_receipt(
    tx: &mut db::Transaction<'_>,
    key: &str,
    op: &str,
) -> Result<Option<RetainedReceipt>> {
    db::query!(tx,"SELECT request_digest,content_id::text AS content_id,revision_id::text AS revision_id FROM editorial_receipts WHERE actor_key={key} AND operation_id={op}::uuid").select_one_as().await
}

async fn record_receipt(
    tx: &mut db::Transaction<'_>,
    key: &str,
    digest: &str,
    receipt: &Receipt,
) -> Result<()> {
    let Receipt {
        action,
        source_content_id,
        source_revision_id,
        operation_id,
        content_id,
        revision_id,
    } = receipt;
    db::query!(tx,"INSERT INTO editorial_receipts(actor_key,operation_id,request_digest,action,source_content_id,source_revision_id,content_id,revision_id)
        VALUES({key},{operation_id}::uuid,{digest},{action},{source_content_id}::uuid,{source_revision_id}::uuid,{content_id}::uuid,{revision_id}::uuid)").statement().await?;
    Ok(())
}

pub async fn receipt(actor: &Principal, site: Uuid, operation: &str) -> Result<Option<Receipt>> {
    accounts::read_site(actor, site, SiteCapability::EditDraft, async |conn| {
    let operation = uuid(operation)?;
    let key = accounts::site_actor_key(actor);
    db::query!(conn,"SELECT action,source_content_id::text AS source_content_id,source_revision_id::text AS source_revision_id,operation_id::text AS operation_id,content_id::text AS content_id,revision_id::text AS revision_id FROM editorial_receipts WHERE actor_key={key} AND operation_id={operation}::uuid").select_one_as().await
    }).await
}

pub async fn list(
    actor: &Principal,
    site: Uuid,
    kind: Kind,
    after: Option<&str>,
    size: i64,
) -> Result<Page<Summary>> {
    filtered_list(actor, site, kind, after, size, Filter::default()).await
}

#[derive(Default)]
pub(crate) struct Filter<'a> {
    pub search: &'a str,
    pub status: &'a str,
    pub term_id: Option<&'a str>,
    pub block_id: Option<&'a str>,
}

pub(crate) async fn filtered_list(
    actor: &Principal,
    site: Uuid,
    kind: Kind,
    after: Option<&str>,
    size: i64,
    filter: Filter<'_>,
) -> Result<Page<Summary>> {
    let Filter {
        search,
        status,
        term_id,
        block_id,
    } = filter;
    accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
        let kind = kind.as_str();
        let fetch = page_fetch(size)?;
        let search = crate::search::fold(search);
        let term=term_id.map(uuid).transpose()?;
        let block=block_id.map(uuid).transpose()?;
        if !matches!(status, "" | "published" | "draft" | "pending" | "trash") {
            return Err(invalid("invalid_content_status"));
        }
        let cursor = after.map(uuid).transpose()?.unwrap_or_default();
        if after.is_some() && !db::query!(
            conn,
            "SELECT EXISTS(SELECT 1 FROM editorial_content WHERE id={cursor}::uuid AND kind={kind})"
        ).scalar::<bool>().await?.unwrap_or(false) {
            return Err(invalid("invalid_content_cursor"));
        }
        // Classify the selected revision separately from any unselected head edits.
        // Search literally, before keyset pagination, including percent and underscore.
        let rows: Vec<Summary> = db::query!(conn, r#"
            SELECT c.id::text AS id,c.kind,c.trashed,c.head_revision::text AS head_revision,
                   r.title,r.route,c.created_at::text AS created_at,
                   to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS modified_at,
                   p.intended_revision::text AS intended_revision,p.active_revision::text AS active_revision
            FROM editorial_content c JOIN editorial_revisions r ON r.id=c.head_revision
            LEFT JOIN publication_content p ON p.content_id=c.id
            WHERE c.kind={kind} AND c.trashed=({status}::text='trash')
            AND ({block}::text IS NULL OR jsonb_path_exists(r.document,
                'lax $.** ? (@.type == "sharedBlock" && @.attrs.blockId == $id)',
                jsonb_build_object('id',{block}::text),true))
            AND ({term}::uuid IS NULL OR c.head_revision IN (
                WITH RECURSIVE descendants(id) AS (
                    SELECT {term}::uuid
                    UNION
                    SELECT child.id FROM descendants d
                    JOIN taxonomy_revisions tr ON tr.parent_id=d.id AND NOT tr.retired
                    JOIN taxonomy_terms child ON child.head_revision=tr.id
                )
                SELECT l.revision_id FROM descendants d
                JOIN taxonomy_resolved(false) t ON t.resolved_id=d.id
                JOIN editorial_revision_terms l ON l.term_id=t.term_id))
            AND ({cursor}::text='' OR (c.created_at,c.id)<(
                SELECT created_at,id FROM editorial_content WHERE id=NULLIF({cursor}::text,'')::uuid))
            AND ({search}::text='' OR strpos(c.search_key,{search}::text)>0)
            AND ({status}::text IN ('','trash') OR {status}::text=CASE
                WHEN p.intended_revision IS DISTINCT FROM p.active_revision THEN 'pending'
                WHEN p.active_revision IS NULL THEN 'draft' ELSE 'published' END)
            ORDER BY c.created_at DESC,c.id DESC LIMIT {fetch}"#).select_as().await?;
    Ok(page(rows, size, |r| &r.id))
    }).await
}

/// A bounded selected-site inventory, independent of list pagination. Count
/// active revisions separately from saved heads: a live article can have edits.
#[derive(Debug, Serialize, db::FromRow, schemars::JsonSchema)]
pub(crate) struct InventoryCount {
    pub kind: String,
    pub total: i64,
    pub active: i64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct Inventory {
    pub counts: Vec<InventoryCount>,
    pub recent: Vec<Summary>,
}

pub(crate) async fn inventory(actor: &Principal, site: Uuid) -> Result<Inventory> {
    accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
        let counts = conn
            .query(
                "SELECT c.kind,count(*) AS total,count(p.active_revision) AS active
         FROM editorial_content c LEFT JOIN publication_content p ON p.content_id=c.id
         WHERE NOT c.trashed GROUP BY c.kind ORDER BY c.kind",
            )
            .select_as()
            .await?;
        let recent = conn
            .query(
                r#"SELECT c.id::text AS id,c.kind,c.trashed,c.head_revision::text AS head_revision,
        r.title,r.route,c.created_at::text AS created_at,
        to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS modified_at,
        p.intended_revision::text AS intended_revision,p.active_revision::text AS active_revision
        FROM editorial_content c JOIN editorial_revisions r ON r.id=c.head_revision
        LEFT JOIN publication_content p ON p.content_id=c.id
        WHERE NOT c.trashed ORDER BY r.created_at DESC,c.id DESC LIMIT 6"#,
            )
            .select_as()
            .await?;
        Ok(Inventory { counts, recent })
    })
    .await
}

/// The exact owning revision projection is shared by ordinary single reads
/// and publication's streamed set read. A null revision explicitly means head;
/// publication always passes an immutable non-null revision identity.
/// Keep both exact key lookups parameterized: PostgreSQL estimates JSON
/// recordsets independently of their actual length, and a flattened join
/// can otherwise scan the entire content/history table for a single edit.
pub(crate) fn revision_query(conn: &db::Connection, selected: &Value) -> db::Query<'static> {
    db::query!(conn,"SELECT c.id::text AS content_id,c.kind,c.trashed,c.head_revision::text AS head_revision,r.id::text AS revision_id,r.parent_revision::text AS parent_revision,r.schema_version,r.title,r.description,r.route,r.language,r.direction,r.document,
        COALESCE((SELECT jsonb_agg(jsonb_build_object('term_id',l.term_id,'is_primary',l.is_primary) ORDER BY l.term_id)
            FROM editorial_revision_terms l WHERE l.revision_id=r.id),'[]'::jsonb) AS terms,
        r.actor_key,to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at
        FROM jsonb_to_recordset({selected}::jsonb) AS wanted(content_id uuid,revision_id uuid)
        CROSS JOIN LATERAL (SELECT c.* FROM editorial_content c WHERE c.id=wanted.content_id OFFSET 0) c
        CROSS JOIN LATERAL (SELECT r.* FROM editorial_revisions r WHERE r.content_id=c.id AND r.id=COALESCE(wanted.revision_id,c.head_revision) OFFSET 0) r
        ORDER BY c.id")
}

pub(crate) async fn exact_revision(
    conn: &db::Connection,
    id: &str,
    revision: Option<&str>,
) -> Result<Revision> {
    let id = uuid(id)?;
    let revision = revision.map(uuid).transpose()?;
    let selected = serde_json::json!([{"content_id":id,"revision_id":revision}]);
    revision_query(conn, &selected)
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::abort(404))
}

async fn observe_connection(conn: &db::Connection, id: &str) -> Result<ContentObservation> {
    let id = uuid(id)?;
    let row: ObservationRow = db::query!(conn,"SELECT c.id::text AS content_id,c.trashed,c.head_revision::text AS head_revision,p.intended_revision::text AS intended_revision,p.active_revision::text AS active_revision,p.active_route,l.id::text AS lock_id,l.actor_key AS lock_actor,l.acquired_at::text AS lock_acquired FROM editorial_content c LEFT JOIN publication_content p ON p.content_id=c.id LEFT JOIN editorial_edit_locks l ON l.content_id=c.id AND l.released_at IS NULL WHERE c.id={id}::uuid")
        .select_one_as().await?.ok_or_else(||laravel::abort(404))?;
    let edit_lock = match (row.lock_id, row.lock_actor, row.lock_acquired) {
        (Some(id), Some(actor_key), Some(acquired_at)) => Some(EditLock {
            id,
            actor_key,
            acquired_at,
        }),
        (None, None, None) => None,
        _ => return Err(Error::msg("Incomplete editorial lock observation")),
    };
    Ok(ContentObservation {
        trashed: row.trashed,
        content_id: row.content_id,
        head_revision: row.head_revision,
        publication: ContentPublication {
            intended_revision: row.intended_revision,
            active_revision: row.active_revision,
            active_route: row.active_route,
        },
        edit_lock,
    })
}

pub async fn observe(actor: &Principal, site: Uuid, id: &str) -> Result<ContentObservation> {
    accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
        observe_connection(conn, id).await
    })
    .await
}

pub async fn open(
    actor: &Principal,
    site: Uuid,
    id: &str,
    revision: Option<&str>,
) -> Result<OpenRevision> {
    accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
        let revision = exact_revision(conn, id, revision).await?;
        let document_error = Document::parse(revision.schema_version, &revision.document)
            .err()
            .map(|e| e.to_string());
        let observation = observe_connection(conn, &revision.content_id).await?;
        Ok(OpenRevision {
            revision,
            document_error,
            edit_lock: observation.edit_lock,
            publication: observation.publication,
        })
    })
    .await
}

/// Render one exact private revision. The transport supplies image locations,
/// but only for the retained pairs checked under current read authority.
pub(crate) async fn preview(
    actor: &Principal,
    site: Uuid,
    content: &str,
    revision: &str,
    mut image_url: impl FnMut(&MediaRef) -> String,
) -> Result<String> {
    let saved = open(actor, site, content, Some(revision)).await?.revision;
    let document = Document::parse(saved.schema_version, &saved.document)
        .map_err(|e| invalid(&e.to_string()))?;
    let binding = public_binding(site).await?;
    let canonical = canonical_at(&binding, &saved.route)?;
    crate::media::store::revision_images(actor, site, content, revision, document.references())
        .await?;
    let body = document
        .render(&canonical, |reference| Some(image_url(reference)))
        .map_err(|e| invalid(&e.to_string()))?;
    crate::publication::render::preview(&binding, &saved, &canonical, body)
}

pub async fn history(
    actor: &Principal,
    site: Uuid,
    id: &str,
    after: Option<&str>,
    size: i64,
) -> Result<Page<RevisionInfo>> {
    accounts::read_site(actor, site, SiteCapability::ReadContent, async |conn| {
    let id = uuid(id)?;
    let fetch = page_fetch(size)?;
    if !db::query!(
        conn,
        "SELECT EXISTS(SELECT 1 FROM editorial_content WHERE id={id}::uuid)"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false)
    {
        return Err(laravel::abort(404));
    }
    let rows: Vec<RevisionInfo> = if let Some(after) = after {
        let cursor = uuid(after)?;
        if !db::query!(conn,"SELECT EXISTS(SELECT 1 FROM editorial_revisions WHERE content_id={id}::uuid AND id={cursor}::uuid)").scalar::<bool>().await?.unwrap_or(false) {
            return Err(invalid("invalid_history_cursor"));
        }
        db::query!(conn,"SELECT id::text AS id,parent_revision::text AS parent_revision,title,route,to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at,actor_key FROM editorial_revisions WHERE content_id={id}::uuid AND (created_at,id)<(SELECT created_at,id FROM editorial_revisions WHERE id={cursor}::uuid) ORDER BY created_at DESC,id DESC LIMIT {fetch}").select_as().await?
    } else {
        db::query!(conn,"SELECT id::text AS id,parent_revision::text AS parent_revision,title,route,to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at,actor_key FROM editorial_revisions WHERE content_id={id}::uuid ORDER BY created_at DESC,id DESC LIMIT {fetch}").select_as().await?
    };
    Ok(page(rows, size, |r| &r.id))
    }).await
}

/// A lock identity is never reused. Retained acquisition/release metadata
/// records actual effects; a stale unlock cannot remove a newer lock.
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, db::FromRow)]
pub struct EditLock {
    pub id: String,
    pub actor_key: String,
    pub acquired_at: String,
}
#[derive(schemars::JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockChange {
    /// Copy id from the post or page returned by content_list.
    pub content_id: String,
    /// Fresh UUID to acquire. Use the exact current edit_lock.id to release.
    pub lock_id: String,
    /// True to lock, false to release. Releasing another actor’s lock requires locks:recover.
    pub acquire: bool,
}
#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct LockOutcome {
    pub status: &'static str,
    pub edit_lock: Option<EditLock>,
}
pub async fn change_lock(actor: &Principal, site: Uuid, change: LockChange) -> Result<LockOutcome> {
    accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
    accounts::authorize_site(actor, site, SiteCapability::EditDraft).await?;
    let id = uuid(&change.content_id)?;
    accounts::authorize_site(actor, site, SiteCapability::ManageEditLock).await?;
    let lock_id = uuid(&change.lock_id)?;
    let key = accounts::site_actor_key(actor);
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |_, tx| {
        accounts::admit_site_mutation(actor, site, SiteCapability::EditDraft).await?;
        accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
        accounts::authorize_site(actor, site, SiteCapability::ManageEditLock).await?;
        if !db::query!(tx,"SELECT EXISTS(SELECT 1 FROM editorial_content WHERE id={id}::uuid)").scalar::<bool>().await?.unwrap_or(false) {
            return Err(laravel::abort(404));
        }
        let current: Option<EditLock> = db::query!(tx,"SELECT id::text AS id,actor_key,acquired_at::text AS acquired_at FROM editorial_edit_locks WHERE content_id={id}::uuid AND released_at IS NULL").select_one_as().await?;
        let status = if change.acquire {
            match &current {
                Some(lock) if lock.id == lock_id && lock.actor_key == key => "unchanged",
                Some(_) => "conflict",
                None => {
                    let inserted = db::query!(tx,"INSERT INTO editorial_edit_locks(id,content_id,actor_key) VALUES({lock_id}::uuid,{id}::uuid,{key}) ON CONFLICT(site_id,id) DO NOTHING RETURNING id::text").scalar::<String>().await?;
                    if inserted.is_some() { "acquired" } else { "conflict" }
                }
            }
        } else if let Some(lock) = &current {
            if lock.id != lock_id {
                "conflict"
            } else {
                if lock.actor_key != key {
                    accounts::authorize_site(actor,site,SiteCapability::RecoverEditLock).await?;
                }
                db::query!(tx,"UPDATE editorial_edit_locks SET released_at=statement_timestamp(),released_by={key} WHERE id={lock_id}::uuid AND released_at IS NULL").statement().await?;
                "released"
            }
        } else {
            "unchanged"
        };
        let edit_lock = db::query!(tx,"SELECT id::text AS id,actor_key,acquired_at::text AS acquired_at FROM editorial_edit_locks WHERE content_id={id}::uuid AND released_at IS NULL").select_one_as().await?;
        Ok(LockOutcome { status, edit_lock })
    }).await
}

#[derive(schemars::JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restore {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    pub operation_id: String,
    /// Copy id from the post or page returned by content_list.
    pub content_id: String,
    /// Historical revision UUID to copy into a new draft.
    pub revision_id: String,
    /// Current head_revision from content_open or content_observation.
    pub expected_head: String,
}
/// Restore the authoritative retained source, not a browser reserialization.
/// The normal save path admits its references, respects locks, and records
/// a new immutable revision and exact receipt.
pub async fn restore(actor: &Principal, site: Uuid, request: Restore) -> Result<SaveOutcome> {
    accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
    accounts::authorize_site(actor, site, SiteCapability::EditDraft).await?;
    let conn = accounts::site_connection(site).await?;
    let revision = conn
        .read(async |conn| {
            exact_revision(conn, &request.content_id, Some(&request.revision_id)).await
        })
        .await?;
    let source = revision.revision_id.clone();
    let draft = draft_from_revision(revision, request.operation_id, request.expected_head)?;
    save_inner(
        actor,
        site,
        draft,
        Some(MutationProvenance::Restore(source)),
    )
    .await
}

enum MutationProvenance {
    Patch,
    Duplicate { content: String, head: String },
    Restore(String),
    MediaUpdate(MediaRef, MediaRef),
}

fn draft_from_revision(
    revision: Revision,
    operation_id: String,
    expected_head: String,
) -> Result<Draft> {
    let kind = super::kind::definition(&revision.kind)
        .ok_or_else(|| invalid("invalid_content_kind"))?
        .kind;
    let direction = match revision.direction.as_str() {
        "ltr" => Direction::Ltr,
        "rtl" => Direction::Rtl,
        "auto" => Direction::Auto,
        _ => return Err(invalid("invalid_content_direction")),
    };
    Ok(Draft {
        operation_id,
        content_id: revision.content_id,
        expected_head: Some(expected_head),
        kind,
        schema_version: revision.schema_version,
        title: revision.title,
        description: revision.description,
        route: revision.route,
        language: revision.language,
        direction,
        terms: Some(serde_json::from_value(revision.terms)?),
        document: revision.document,
    })
}

#[derive(schemars::JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageSelection {
    /// Fresh UUID per item. Keep it on an identical retry.
    pub operation_id: String,
    /// Copy id from the post or page returned by content_list.
    pub content_id: String,
    /// Current head_revision from content_open or content_observation.
    pub expected_head: String,
}

/// Edit only the exact reviewed source reference in the reviewed immutable
/// document. Reuse the regular draft admission, locks and exact receipt;
/// a concurrent edit cannot be overwritten by this operation.
pub(crate) async fn replace_media_usage(
    actor: &Principal,
    site: Uuid,
    selection: UsageSelection,
    from: &MediaRef,
    to: &MediaRef,
) -> Result<Option<SaveOutcome>> {
    accounts::authorize_site(actor, site, SiteCapability::ManageMedia).await?;
    accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
    let conn = accounts::site_connection(site).await?;
    let revision = conn
        .read(async |conn| {
            exact_revision(conn, &selection.content_id, Some(&selection.expected_head)).await
        })
        .await?;
    let document = Document::parse(revision.schema_version, &revision.document)
        .map_err(|e| invalid(&e.to_string()))?;
    if !document.references().contains(from) {
        return Ok(None);
    }
    let mut draft = draft_from_revision(revision, selection.operation_id, selection.expected_head)?;
    fn replace(value: &mut Value, from: &MediaRef, to: &MediaRef) {
        fn update(image: Option<&mut Value>, from: &MediaRef, to: &MediaRef) {
            if let Some(attrs) = image.and_then(Value::as_object_mut)
                && attrs
                    .get("mediaId")
                    .and_then(Value::as_str)
                    .and_then(|s| parse_id(s).ok())
                    .is_some_and(|u| u.to_string() == from.media_id)
                && attrs
                    .get("sourceRevision")
                    .and_then(Value::as_str)
                    .and_then(|s| parse_id(s).ok())
                    .is_some_and(|u| u.to_string() == from.source_revision)
            {
                attrs.insert(
                    "sourceRevision".into(),
                    Value::String(to.source_revision.clone()),
                );
            }
        }
        match value.get("type").and_then(Value::as_str) {
            Some("sharedBlock") => return,
            Some("mediaReference") => update(value.get_mut("attrs"), from, to),
            Some("doc") => {
                update(value.pointer_mut("/attrs/featuredImage"), from, to);
                update(value.pointer_mut("/attrs/seo/socialImage"), from, to);
            }
            _ => {}
        }
        if let Some(children) = value.get_mut("content").and_then(Value::as_array_mut) {
            for child in children {
                replace(child, from, to);
            }
        }
    }
    let before = draft.document.clone();
    replace(&mut draft.document, from, to);
    if before == draft.document {
        return Ok(None);
    }
    Ok(Some(
        save_inner(
            actor,
            site,
            draft,
            Some(MutationProvenance::MediaUpdate(from.clone(), to.clone())),
        )
        .await?,
    ))
}

/// Resolve the document's canonical public address from its owning site,
/// independently of the management address and interface locale.
pub(crate) async fn canonical(site: Uuid, route: &str) -> Result<url::Url> {
    canonical_at(&public_binding(site).await?, route)
}

async fn public_binding(site: Uuid) -> Result<crate::sites::binding::Binding> {
    catalog::find(&site.to_string())
        .await?
        .filter(|s| s.enabled)
        .ok_or_else(|| laravel::abort(404))?
        .public_binding()
}

pub(crate) fn canonical_at(
    binding: &crate::sites::binding::Binding,
    route: &str,
) -> Result<url::Url> {
    let path = normalize_path(route).map_err(|_| invalid("invalid_content_route"))?;
    let full = if binding.base_path() == "/" {
        path
    } else if path == "/" {
        format!("{}/", binding.base_path())
    } else {
        format!("{}{path}", binding.base_path())
    };
    url::Url::parse(&format!("{}{full}", binding.origin()))
        .map_err(|_| invalid("invalid_content_route"))
}

pub fn new_document() -> Value {
    serde_json::json!({"type":"doc","attrs":{"dir":"auto"},"content":[{"type":"paragraph","attrs":{"dir":"auto"}}]})
}

pub fn schema_version() -> i32 {
    SCHEMA_VERSION
}
