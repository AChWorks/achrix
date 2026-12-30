// SPDX-License-Identifier: MPL-2.0
use super::*;

#[derive(db::FromRow)]
struct TermRow {
    data: Value,
}

pub(super) async fn terms(conn: &db::Connection, query: List) -> Result<Terms> {
    let selected_ids = query.term_ids.is_some();
    let ids = query
        .term_ids
        .unwrap_or_default()
        .iter()
        .map(|s| id(s))
        .collect::<Result<Vec<_>>>()?;
    let ids = serde_json::to_value(ids)?;
    let size = query.size.unwrap_or(50);
    let fetch = page_fetch(size)?;
    let kind = query.kind.map(Kind::label).unwrap_or_default();
    let search = fold(query.search.as_deref().unwrap_or_default());
    if search.contains('\0') {
        return Err(invalid("taxonomy_invalid_request"));
    }
    let all_parents = query.parent_id.is_none();
    let parent = query
        .parent_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(id)
        .transpose()?;
    let cursor = query.after.as_deref().map(id).transpose()?;
    // The page is selected before counting posts. Expand only these roots
    // through the published tree. New draft children cannot affect counts.
    let rows: Vec<TermRow> = db::query!(
        conn,
        r"
        WITH RECURSIVE candidates AS (
            SELECT t.id, r.name, CASE WHEN {search}::text=ANY(string_to_array(r.search_key,chr(10)))
                THEN 0 ELSE 1 END AS rank
            FROM taxonomy_terms t JOIN taxonomy_revisions r ON r.id=t.head_revision
            WHERE CASE WHEN {selected_ids}::boolean THEN
                t.id IN (SELECT jsonb_array_elements_text({ids}::jsonb)::uuid)
                ELSE NOT r.retired END
            AND ({kind}::text='' OR t.kind={kind})
            AND ({all_parents}::boolean OR r.parent_id IS NOT DISTINCT FROM {parent}::uuid)
            AND ({search}::text='' OR strpos(r.search_key,{search})>0)
        ), selected AS (
            SELECT * FROM candidates
            WHERE {cursor}::uuid IS NULL OR (rank,name,id)>(
                SELECT rank,name,id FROM candidates WHERE id={cursor}::uuid)
            ORDER BY rank,name,id LIMIT {fetch}
        ), descendants(root,member) AS (
            SELECT id,id FROM selected
            UNION
            SELECT d.root,t.id FROM descendants d
            JOIN taxonomy_revisions r ON r.parent_id=d.member AND NOT r.retired
            JOIN taxonomy_terms t ON t.active_revision=r.id
        ), counts AS (
            SELECT d.root,count(DISTINCT p.content_id) AS posts
            FROM descendants d JOIN public.taxonomy_resolved(true) m ON m.resolved_id=d.member
            JOIN editorial_revision_terms x ON x.term_id=m.term_id
            JOIN publication_content p ON p.active_revision=x.revision_id
            GROUP BY d.root
        )
        SELECT jsonb_build_object(
            'term_id',t.id,'kind',t.kind,'head_revision',t.head_revision,
            'active_revision',t.active_revision,'parent_id',r.parent_id,'name',r.name,
            'slug',r.slug,'description',r.description,'aliases',r.aliases,
            'seo_title',r.seo_title,'seo_description',r.seo_description,'noindex',r.noindex,
            'image_id',r.image_id,'image_revision',r.image_revision,
            'retired',r.retired,'replacement_id',r.replacement_id,'count',coalesce(c.posts,0),
            'has_children',EXISTS(SELECT 1 FROM taxonomy_revisions ch
                JOIN taxonomy_terms child ON child.head_revision=ch.id
                WHERE ch.parent_id=t.id AND NOT ch.retired)
        ) AS data
        FROM selected s JOIN taxonomy_terms t ON t.id=s.id
        JOIN taxonomy_revisions r ON r.id=t.head_revision
        LEFT JOIN counts c ON c.root=t.id
        ORDER BY s.rank,s.name,s.id
    "
    )
    .select_as()
    .await?;
    let items = rows
        .into_iter()
        .map(|r| serde_json::from_value(r.data))
        .collect::<serde_json::Result<Vec<Term>>>()?;
    let result = page(items, size, |t| &t.term_id);
    Ok(Terms {
        items: result.items,
        next: result.next,
    })
}

pub(super) async fn usages(conn: &db::Connection, query: Usages) -> Result<UsagePage> {
    let term = id(&query.term_id)?;
    let size = query.size.unwrap_or(50);
    let fetch = page_fetch(size)?;
    let cursor = query.after.as_deref().map(id).transpose()?;
    if !db::query!(
        conn,
        "SELECT EXISTS(SELECT 1 FROM taxonomy_terms WHERE id={term}::uuid)"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false)
    {
        return Err(laravel::abort(404));
    }
    let rows:Vec<Usage>=db::query!(conn,r"
        WITH RECURSIVE descendants(member,live) AS (
            VALUES ({term}::uuid,false),({term}::uuid,true)
            UNION
            SELECT t.id,d.live FROM descendants d
            JOIN taxonomy_revisions r ON r.parent_id=d.member AND NOT r.retired
            JOIN taxonomy_terms t ON (CASE WHEN d.live THEN t.active_revision ELSE t.head_revision END)=r.id
        ), uses AS (
            SELECT c.id,false AS live FROM descendants d
            JOIN public.taxonomy_resolved(false) m ON m.resolved_id=d.member
            JOIN editorial_revision_terms x ON x.term_id=m.term_id
            JOIN editorial_content c ON c.head_revision=x.revision_id WHERE NOT d.live AND NOT c.trashed
            UNION ALL
            SELECT p.content_id,true FROM descendants d
            JOIN public.taxonomy_resolved(true) m ON m.resolved_id=d.member
            JOIN editorial_revision_terms x ON x.term_id=m.term_id
            JOIN publication_content p ON p.active_revision=x.revision_id WHERE d.live
        ), grouped AS (
            SELECT id,bool_or(live) AS active,bool_or(NOT live) AS draft FROM uses
            WHERE {cursor}::uuid IS NULL OR id>{cursor}::uuid
            GROUP BY id ORDER BY id LIMIT {fetch}
        )
        SELECT g.id::text AS content_id,r.title,g.active,g.draft FROM grouped g
        JOIN editorial_content c ON c.id=g.id JOIN editorial_revisions r ON r.id=c.head_revision
        ORDER BY g.id
    ").select_as().await?;
    let result = page(rows, size, |u| &u.content_id);
    Ok(UsagePage {
        items: result.items,
        next: result.next,
    })
}
