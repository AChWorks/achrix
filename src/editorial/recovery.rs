// SPDX-License-Identifier: MPL-2.0
//! A private working copy has no public or revision identity. Replace or
//! dismiss only the observed snapshot. Concurrent tabs cannot clobber it.
use super::{
    document::Document,
    store::{self, Draft, Kind, Page, invalid, uuid},
};
use crate::accounts::{self, Principal, SiteCapability::EditDraft, oauth::SiteAccess};
use laravel::{Result, db};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    /// Private working draft. Title, route and language may be incomplete, but document structure
    /// must be valid.
    pub draft: Draft,
    /// True if the writer manually changed the route.
    pub route_edited: bool,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Write {
    /// Fresh UUID for this snapshot. Keep it on an identical retry.
    pub id: String,
    /// ID of the same item’s recovery copy to replace, or null to start a separate copy.
    pub previous_id: Option<String>,
    /// Complete private working copy. Saving it creates no content revision.
    pub snapshot: Snapshot,
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Exact {
    /// Copy id from one of your draft_recoveries entries.
    pub id: String,
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    /// Choose the post or page recovery list.
    pub kind: Kind,
    /// Limit to one content UUID. Omit to list your copies across documents of this kind.
    pub content_id: Option<String>,
    /// Select only copies that have no saved base revision.
    #[serde(default)]
    pub new_only: bool,
    /// Copy next from the previous page with the same filters. Omit to start.
    pub after: Option<String>,
    /// Positive page size. Defaults to 25.
    pub size: Option<i64>,
}
#[derive(JsonSchema, Serialize, db::FromRow)]
pub(crate) struct Entry {
    id: String,
    title: String,
    saved_at: String,
}
#[derive(JsonSchema, Serialize)]
pub(crate) struct Changed {
    pub id: String,
}

pub(crate) async fn list(actor: &Principal, site: Uuid, input: List) -> Result<Page<Entry>> {
    let key = accounts::site_actor_key(actor);
    let kind = input.kind.as_str();
    let content = input.content_id.as_deref().map(uuid).transpose()?;
    let new_only = input.new_only;
    // A working copy may be dismissed or replaced between requests.
    // The cursor must outlive the row, and never identifies an actor.
    let (time, after) = match input.after.as_deref() {
        None => (None, None),
        Some(cursor) => {
            let bad = || invalid("invalid_content_cursor");
            let (time, id) = cursor.split_once('|').ok_or_else(bad)?;
            let instant = time.strip_suffix('Z').ok_or_else(bad)?;
            if instant.parse::<laravel::time::civil::DateTime>().is_err() {
                return Err(bad());
            }
            (Some(time), Some(uuid(id)?))
        }
    };
    let size = input.size.unwrap_or(25);
    let fetch = store::page_fetch(size)?;
    accounts::read_site(actor,site,EditDraft,async |conn|{
        let rows=db::query!(conn,r#"SELECT id::text AS id,snapshot->'draft'->>'title' AS title,
            to_char(saved_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS saved_at
            FROM editorial_recoveries WHERE actor_key={key} AND kind={kind}
            AND ({content}::uuid IS NULL OR content_id={content}::uuid) AND (NOT {new_only} OR base_revision IS NULL)
            AND ({after}::uuid IS NULL OR (saved_at,id)<({time}::timestamptz,{after}::uuid))
            ORDER BY saved_at DESC,id DESC LIMIT {fetch}"#).select_as().await?;
        let mut page=store::page(rows,size,|row:&Entry|&row.id);
        if let (Some(next),Some(last))=(&mut page.next,page.items.last()){
            *next=format!("{}|{}",last.saved_at,last.id);
        }
        Ok(page)
    }).await
}

pub(crate) async fn open(actor: &Principal, site: Uuid, input: Exact) -> Result<Snapshot> {
    let key = accounts::site_actor_key(actor);
    let id = uuid(&input.id)?;
    accounts::read_site(actor, site, EditDraft, async |conn| {
        let value = db::query!(
            conn,
            "SELECT snapshot FROM editorial_recoveries WHERE actor_key={key} AND id={id}::uuid"
        )
        .scalar::<serde_json::Value>()
        .await?
        .ok_or_else(|| laravel::abort(404))?;
        Ok(serde_json::from_value(value)?)
    })
    .await
}

pub(crate) async fn write(actor: &Principal, site: Uuid, input: Write) -> Result<Changed> {
    accounts::authorize_site(actor, site, EditDraft).await?;
    let key = accounts::site_actor_key(actor);
    let id = uuid(&input.id)?;
    let previous = input.previous_id.as_deref().map(uuid).transpose()?;
    let mut snapshot = input.snapshot;
    store::blocks::canonicalize(&mut snapshot.draft.document)?;
    let draft = &snapshot.draft;
    let content = uuid(&draft.content_id)?;
    let base = draft.expected_head.as_deref().map(uuid).transpose()?;
    let kind = draft.kind.as_str();
    if previous.as_ref() == Some(&id) {
        return Err(invalid("invalid_identity"));
    }
    // Titles, routes and language may still be incomplete. Never pass
    // unvalidated editor nodes to another session or grant Media access.
    Document::parse(draft.schema_version, &draft.document).map_err(|e| invalid(&e.to_string()))?;
    let snapshot = serde_json::to_value(snapshot)?;
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |_,tx|{
        accounts::admit_site_mutation(actor,site,EditDraft).await?;
        if let Some(matches)=db::query!(tx,"SELECT snapshot={snapshot}::jsonb AND previous_id IS NOT DISTINCT FROM {previous}::uuid FROM editorial_recoveries WHERE actor_key={key} AND id={id}::uuid").scalar::<bool>().await?{
            if !matches{return Err(laravel::abort(409))}
            return Ok(Changed{id})
        }
        // A replacement needs its predecessor to exist. Only first writes
        // need a retained identity after discard. Never keep the retired body.
        if previous.is_none() && db::query!(tx,"INSERT INTO editorial_recovery_starts(actor_key,id)
            VALUES({key},{id}::uuid) ON CONFLICT DO NOTHING RETURNING true").scalar::<bool>().await?!=Some(true){
            return Err(laravel::abort(409))
        }
        if let Some(prev)=&previous{
            db::query!(tx,"DELETE FROM editorial_recoveries WHERE actor_key={key} AND id={prev}::uuid AND content_id={content}::uuid AND kind={kind} RETURNING true").scalar::<bool>().await?.ok_or_else(||laravel::abort(409))?;
        }
        db::query!(tx,"INSERT INTO editorial_recoveries(actor_key,id,previous_id,content_id,kind,base_revision,snapshot) VALUES({key},{id}::uuid,{previous}::uuid,{content}::uuid,{kind},{base}::uuid,{snapshot}::jsonb)").statement().await?;
        Ok(Changed{id})
    }).await
}

pub(crate) async fn discard(actor: &Principal, site: Uuid, input: Exact) -> Result<Changed> {
    accounts::authorize_site(actor, site, EditDraft).await?;
    let key = accounts::site_actor_key(actor);
    let id = uuid(&input.id)?;
    let conn = accounts::site_connection(site).await?;
    conn.transaction(async |_, tx| {
        accounts::admit_site_mutation(actor, site, EditDraft).await?;
        db::query!(
            tx,
            "DELETE FROM editorial_recoveries WHERE actor_key={key} AND id={id}::uuid"
        )
        .statement()
        .await?;
        Ok(Changed { id })
    })
    .await
}

impl List {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Page<Entry>> {
        let (actor, site) = a.target_actor();
        list(actor, site, self).await
    }
}
impl Write {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Changed> {
        let (actor, site) = a.target_actor();
        write(actor, site, self).await
    }
}
impl Exact {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Snapshot> {
        let (actor, site) = a.target_actor();
        open(actor, site, self).await
    }
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Discard {
    /// Exact snapshot UUID from draft_recoveries to discard.
    id: String,
}
impl Discard {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Changed> {
        let (actor, site) = a.target_actor();
        discard(actor, site, Exact { id: self.id }).await
    }
}
