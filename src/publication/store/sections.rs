// SPDX-License-Identifier: MPL-2.0
//! Resolve theme queries against the candidate public generation only.
//! A template never receives a database handle or the editorial head.
use super::{
    Binding, Change, Document, Entry, MediaRef, Picture, Plan, RetainedEntry, Revision, Theme,
    editorial, entry, terms, theme_model::Section,
};
use laravel::{Error, Result, db};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Cards = BTreeMap<String, Vec<Entry>>;

pub(super) fn related_count(plan: &Plan<'_>) -> Option<usize> {
    plan.presentation
        .theme
        .theme
        .sections()
        .filter_map(|(_, s)| match s {
            Section::Related { count } => Some(count.unwrap_or(usize::MAX)),
            _ => None,
        })
        .max()
        .filter(|n| *n > 0)
}

fn newest(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    (&b.published_at, &b.content_id).cmp(&(&a.published_at, &a.content_id))
}
fn topics(e: &Entry) -> impl Iterator<Item = &str> {
    e.terms.iter().filter(|t| t.direct).map(|t| t.id.as_str())
}

// Buckets are ordered once. Merge just the needed prefix for each reader,
// even when a large category is shared by every post.
#[derive(Default)]
pub(super) struct Index {
    by_topic: BTreeMap<String, Vec<usize>>,
    cards: Vec<Entry>,
}
impl Index {
    fn new(mut cards: Vec<Entry>, count: usize) -> Self {
        cards.sort_by(newest);
        let mut by_topic = BTreeMap::<String, Vec<usize>>::new();
        for (i, e) in cards.iter().enumerate() {
            for topic in topics(e) {
                let bucket = by_topic.entry(topic.to_owned()).or_default();
                if bucket.len() <= count {
                    bucket.push(i);
                }
            }
        }
        Self { by_topic, cards }
    }
    fn matches<'a>(&'a self, owner: &Entry, count: usize) -> Vec<&'a Entry> {
        let mut positions = BTreeSet::new();
        for term in topics(owner) {
            if let Some(bucket) = self.by_topic.get(term) {
                positions.extend(bucket.iter().take(count.saturating_add(1)).copied());
            }
        }
        positions
            .into_iter()
            .map(|i| &self.cards[i])
            .filter(|e| e.content_id != owner.content_id)
            .take(count)
            .collect()
    }
    pub(super) fn related(&self, theme: &Theme, owner: &Entry) -> Cards {
        theme
            .sections()
            .filter_map(|(key, section)| {
                if let Section::Related { count } = section
                    && owner.kind == "post"
                {
                    Some((
                        key.to_owned(),
                        self.matches(owner, count.unwrap_or(usize::MAX))
                            .into_iter()
                            .cloned()
                            .collect(),
                    ))
                } else {
                    None
                }
            })
            .collect()
    }
}

fn terms_for(
    binding: &Binding,
    terms: &terms::Projection,
    c: &Change,
) -> Result<Vec<super::render::CardTerm>> {
    c.revision_id
        .as_deref()
        .map(|id| terms.card_terms(binding, id))
        .unwrap_or_else(|| Ok(Vec::new()))
}
fn predicates(ids: BTreeSet<String>) -> Value {
    Value::Array(
        ids.into_iter()
            .map(|id| json!([{"id":id,"direct":true}]))
            .collect(),
    )
}

// Only live owners sharing an old or new topic can depend on the change.
// Comparing the two prefixes within those topics is conservative when an
// owner also has unrelated, newer matches. No queued revision is admitted.
pub(super) async fn expand(
    plan: &Plan<'_>,
    terms: &terms::Projection,
    changes: &mut Vec<Change>,
    count: usize,
) -> Result<bool> {
    if plan.refresh_archives || plan.base.is_none() || changes.is_empty() {
        return Ok(false);
    }
    let ids: BTreeSet<_> = changes
        .iter()
        .filter(|c| c.kind == "post")
        .map(|c| c.content_id.clone())
        .collect();
    if ids.is_empty() {
        return Ok(false);
    }
    let mut next = Vec::new();
    let mut keys = BTreeSet::new();
    for c in changes
        .iter()
        .filter(|c| c.kind == "post" && c.revision_id.is_some())
    {
        let e = Entry {
            content_id: c.content_id.clone(),
            published_at: c.published_at.clone(),
            terms: terms_for(&plan.binding, terms, c)?,
            ..Default::default()
        };
        keys.extend(topics(&e).map(str::to_owned));
        next.push(e);
    }
    let conn = plan.conn;
    let changed = serde_json::to_value(&ids)?;
    let prior:Vec<RetainedEntry>=db::query!(conn,"SELECT p.listing,p.archive_page FROM jsonb_array_elements_text({changed}::jsonb) i
        JOIN publication_content p ON p.content_id=i.value::uuid WHERE p.active_revision IS NOT NULL").select_as().await?;
    for row in prior {
        keys.extend(topics(&row.listing).map(str::to_owned));
    }
    if keys.is_empty() {
        return Ok(false);
    }
    let queries = predicates(keys);
    let rows: Vec<RetainedEntry> = db::query!(
        conn,
        "SELECT DISTINCT p.listing,p.archive_page
       FROM jsonb_array_elements({queries}::jsonb) q JOIN publication_content p
       ON (p.listing->'terms') @> q.value WHERE p.kind='post' AND p.active_revision IS NOT NULL"
    )
    .select_as()
    .await?;
    next.extend(
        rows.iter()
            .map(|r| &r.listing)
            .filter(|e| !ids.contains(&e.content_id))
            .cloned(),
    );
    let old = Index::new(rows.iter().map(|r| r.listing.clone()).collect(), count);
    let new = Index::new(next, count);
    let start = changes.len();
    for row in rows {
        let e = row.listing;
        if ids.contains(&e.content_id) {
            continue;
        }
        let affected = |i: &Index| {
            i.matches(&e, count)
                .iter()
                .any(|v| ids.contains(&v.content_id))
        };
        if affected(&old) || affected(&new) {
            changes.push(Change {
                content_id: e.content_id,
                kind: e.kind,
                revision_id: Some(e.revision_id),
                route: Some(e.route),
                archive_month: e.published_at[..7].to_owned(),
                published_at: e.published_at,
                previous_page: row.archive_page,
                dirty: false,
            });
        }
    }
    changes.sort_unstable_by(|a, b| a.content_id.cmp(&b.content_id));
    Ok(changes.len() != start)
}

pub(super) async fn peers(
    plan: &Plan<'_>,
    terms: &terms::Projection,
    changes: &[Change],
    selected: &Value,
    images: &BTreeMap<MediaRef, Picture>,
    count: usize,
) -> Result<Index> {
    let mut cards = Vec::new();
    let mut keys = BTreeSet::new();
    let mut wanted = BTreeMap::new();
    for c in changes
        .iter()
        .filter(|c| c.kind == "post" && c.revision_id.is_some())
    {
        let labels = terms_for(&plan.binding, terms, c)?;
        if labels.iter().any(|t| t.direct) {
            keys.extend(labels.iter().filter(|t| t.direct).map(|t| t.id.clone()));
            wanted.insert(&c.content_id, (c, labels));
        }
    }
    if keys.is_empty() {
        return Ok(Index::default());
    }
    let conn = plan.conn;
    let queries = predicates(keys);
    let excluded = serde_json::to_value(changes.iter().map(|c| &c.content_id).collect::<Vec<_>>())?;
    let n = i64::try_from(count).unwrap_or(i64::MAX);
    if !plan.refresh_archives && plan.base.is_some() {
        let rows:Vec<RetainedEntry>=db::query!(conn,"SELECT DISTINCT m.listing,m.archive_page
          FROM jsonb_array_elements({queries}::jsonb) q CROSS JOIN LATERAL (
             SELECT p.listing,p.archive_page FROM publication_content p
             WHERE p.kind='post' AND p.active_revision IS NOT NULL AND (p.listing->'terms') @> q.value
             AND p.content_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({excluded}::jsonb))
             ORDER BY p.first_published_at DESC,p.content_id DESC LIMIT {n}) m").select_as().await?;
        cards.extend(rows.into_iter().map(Entry::from));
    }
    // The first article may depend on the last. Stream the selected set once
    // for cards rather than retaining a site's worth of documents or HTML.
    editorial::revision_query(conn, selected)
        .each_as(|r: Revision| {
            let result = (|| -> Result<()> {
                if let Some((change, labels)) = wanted.remove(&r.content_id) {
                    let mut c = change.clone();
                    c.route = Some(
                        editorial::canonical_at(&plan.binding, &r.route)?
                            .path()
                            .to_owned(),
                    );
                    let doc = Document::parse(r.schema_version, &r.document)
                        .map_err(|e| editorial::invalid(&e.to_string()))?;
                    let thumb = doc
                        .card_thumbnail(images)
                        .map_err(|e| editorial::invalid(&e.to_string()))?;
                    cards.push(entry(&r, &c, &doc, labels, thumb));
                }
                Ok(())
            })();
            std::future::ready(result)
        })
        .await?;
    if !wanted.is_empty() {
        return Err(Error::msg("Missing related article snapshot"));
    }
    Ok(Index::new(cards, count))
}

pub(super) async fn home(plan: &Plan<'_>, entries: &[Entry], excluded: &Value) -> Result<Cards> {
    let mut cards = Cards::new();
    let conn = plan.conn;
    for (key, section) in plan.presentation.theme.theme.sections() {
        let (term, count, offset) = match section {
            Section::Related { .. } => continue,
            Section::Latest { count, offset } => (None, count, offset),
            Section::Category {
                term,
                count,
                offset,
            } => (Some(("category", term)), count, offset),
            Section::Tag {
                term,
                count,
                offset,
            } => (Some(("tag", term)), count, offset),
            Section::Selected { items } => {
                let routes = items
                    .iter()
                    .map(|s| {
                        editorial::canonical_at(&plan.binding, s).map(|url| url.path().to_owned())
                    })
                    .collect::<Result<Vec<_>>>()?;
                let paths = serde_json::to_value(&routes)?;
                let rows:Vec<RetainedEntry>=db::query!(conn,"SELECT p.listing,p.archive_page
                  FROM jsonb_array_elements_text({paths}::jsonb) x JOIN publication_routes r ON r.route=x.value AND r.status='active'
                  JOIN publication_content p ON p.content_id=CASE WHEN r.owner_key LIKE 'content:%' THEN substring(r.owner_key FROM 9)::uuid END
                  AND p.active_revision IS NOT NULL AND p.active_route=r.route
                  WHERE p.content_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({excluded}::jsonb))").select_as().await?;
                let lookup = rows
                    .iter()
                    .map(|r| &r.listing)
                    .chain(entries)
                    .map(|e| (&e.route, e))
                    .collect::<BTreeMap<_, _>>();
                cards.insert(
                    key.to_owned(),
                    routes
                        .iter()
                        .filter_map(|s| lookup.get(s).copied().cloned())
                        .collect(),
                );
                continue;
            }
        };
        let n =
            i64::try_from(count.unwrap_or(usize::MAX).saturating_add(*offset)).unwrap_or(i64::MAX);
        let filter = term
            .map(|(kind, slug)| json!([{"kind":kind,"slug":slug}]))
            .unwrap_or_else(|| json!([]));
        let rows:Vec<RetainedEntry>=db::query!(conn,"SELECT p.listing,p.archive_page FROM publication_content p
            WHERE p.active_revision IS NOT NULL AND p.kind='post' AND (p.listing->'terms') @> {filter}::jsonb
            AND p.content_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({excluded}::jsonb))
            ORDER BY p.first_published_at DESC,p.content_id DESC LIMIT {n}").select_as().await?;
        let mut list = rows.into_iter().map(Entry::from).collect::<Vec<_>>();
        list.extend(
            entries
                .iter()
                .filter(|e| {
                    e.kind == "post"
                        && term.is_none_or(|(kind, slug)| {
                            e.terms.iter().any(|t| t.kind == kind && t.slug == *slug)
                        })
                })
                .cloned(),
        );
        list.sort_by(newest);
        cards.insert(
            key.to_owned(),
            list.into_iter()
                .skip(*offset)
                .take(count.unwrap_or(usize::MAX))
                .collect(),
        );
    }
    Ok(cards)
}
