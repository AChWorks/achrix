// SPDX-License-Identifier: MPL-2.0
//! Match editorial heads, but only suggest link destinations and link text
//! from active revisions. Never turn unpublished changes into a public URL.
use super::store::{Page, page, page_fetch, uuid};
use crate::{
    accounts::{self, Principal, SiteCapability, oauth::SiteAccess},
    search::fold,
};
use laravel::{Result, db};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Suggest {
    /// Use a title for similar posts or a search phrase for link candidates.
    query: String,
    /// Content UUID to skip, typically the item being edited.
    exclude: Option<String>,
    /// Copy next from the previous page with the same filters. Omit to start.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
    size: Option<i64>,
}
#[derive(JsonSchema, Serialize, db::FromRow)]
pub(crate) struct Suggestion {
    id: String,
    kind: String,
    title: String,
    active_title: Option<String>,
    active_route: Option<String>,
    public_url: Option<String>,
}
impl Suggest {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Page<Suggestion>> {
        let (actor, site) = a.target_actor();
        self.handle(actor, site).await
    }
    pub(crate) async fn handle(self, actor: &Principal, site: Uuid) -> Result<Page<Suggestion>> {
        let exclude = self.exclude.as_deref().map(uuid).transpose()?;
        let after = self.after.as_deref().map(uuid).transpose()?;
        let size = self.size.unwrap_or(25);
        let fetch = page_fetch(size)?;
        let phrase = fold(&self.query);
        let words = serde_json::to_value(
            self.query
                .split_whitespace()
                .map(fold)
                .filter(|s| !s.is_empty())
                .collect::<std::collections::BTreeSet<_>>(),
        )?;
        accounts::read_site(actor,site,SiteCapability::ReadContent,async |conn|{
            let rows=db::query!(conn,r"WITH ranked AS (
                SELECT c.id,c.kind,c.head_revision,
                  (strpos(split_part(c.search_key,chr(10),1),{phrase}::text)>0) AS full_title,
                  m.hits,m.title_hits
                FROM editorial_content c CROSS JOIN LATERAL (
                    SELECT count(*) AS hits,count(*) FILTER (WHERE strpos(split_part(c.search_key,chr(10),1),word)>0) AS title_hits
                    FROM jsonb_array_elements_text({words}::jsonb) AS w(word) WHERE strpos(c.search_key,word)>0
                ) m
                WHERE NOT c.trashed AND c.id IS DISTINCT FROM {exclude}::uuid AND m.hits>0
            )
            SELECT a.id::text AS id,a.kind,r.title,live.title AS active_title,p.active_route,
                (op.delta->>'origin')||p.active_route AS public_url
            FROM ranked a JOIN editorial_revisions r ON r.id=a.head_revision
            LEFT JOIN publication_content p ON p.content_id=a.id
            LEFT JOIN editorial_revisions live ON live.id=p.active_revision
            LEFT JOIN publication_state s ON s.site_id=p.site_id
            LEFT JOIN publication_operations op ON op.generation=s.active_generation AND op.state='confirmed'
            WHERE {after}::uuid IS NULL OR (a.full_title,a.title_hits,a.hits,a.id)<(
                SELECT full_title,title_hits,hits,id FROM ranked WHERE id={after}::uuid)
            ORDER BY a.full_title DESC,a.title_hits DESC,a.hits DESC,a.id DESC LIMIT {fetch}").select_as().await?;
            Ok(page(rows,size,|row:&Suggestion|&row.id))
        }).await
    }
}
