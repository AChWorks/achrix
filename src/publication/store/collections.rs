// SPDX-License-Identifier: MPL-2.0
//! Indexed public collection projections. Membership is derived from active
//! immutable publication state, never from unsaved or merely intended drafts.
use super::{
    ArchiveMembership, Change, Collection, Entry, Plan, RetainedEntry, absolute, path_at, render,
};
use crate::sites::binding::Binding;
use laravel::{Error, Result, db};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const ARCHIVE_PAGE_SIZE: usize = 20;
pub(super) type Collections = BTreeMap<(String, String), Collection>;

pub(super) async fn latest_entries(conn: &db::Connection, excluded: &Value) -> Result<Vec<Entry>> {
    let rows:Vec<RetainedEntry>=db::query!(conn,"SELECT COALESCE(p.thumbnail,'null'::jsonb) AS thumbnail,p.archive_page,p.content_id::text AS content_id,p.active_revision::text AS revision_id,r.title,r.description,p.active_route AS route,p.kind,to_char(p.first_published_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS published_at,to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS modified_at
        FROM (SELECT p.* FROM publication_content p WHERE p.active_revision IS NOT NULL AND p.kind='post' AND p.content_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({excluded}::jsonb)) ORDER BY p.first_published_at DESC,p.content_id DESC LIMIT 10) p
        CROSS JOIN LATERAL (SELECT r.title,r.description,r.created_at FROM editorial_revisions r WHERE r.id=p.active_revision OFFSET 0) r
        ORDER BY p.first_published_at DESC,p.content_id DESC").select_as().await?;
    Ok(rows.into_iter().map(Entry::from).collect())
}

async fn archive_entries(
    conn: &db::Connection,
    month: &str,
    pages: &[i32],
) -> Result<Vec<RetainedEntry>> {
    // A stable-membership edit reads the requested indexed pages together,
    // while a membership change reads its affected month. Separate branches
    // avoid a nullable page predicate weakening the archive-page lookup.
    let whole_month = pages.is_empty();
    let pages = serde_json::to_value(pages)?;
    db::query!(conn,"WITH members AS (
        SELECT p.* FROM publication_content p WHERE {whole_month}::boolean AND p.active_revision IS NOT NULL AND p.kind='post' AND p.archive_month={month}
        UNION ALL
        SELECT p.* FROM jsonb_array_elements_text({pages}::jsonb) AS wanted(page)
        CROSS JOIN LATERAL (SELECT p.* FROM publication_content p WHERE p.active_revision IS NOT NULL AND p.kind='post' AND p.archive_month={month} AND p.archive_page=wanted.page::integer OFFSET 0) p
    )
    SELECT COALESCE(p.thumbnail,'null'::jsonb) AS thumbnail,p.archive_page,p.content_id::text AS content_id,p.active_revision::text AS revision_id,r.title,r.description,p.active_route AS route,p.kind,to_char(p.first_published_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS published_at,to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS modified_at
    FROM members p CROSS JOIN LATERAL (SELECT r.title,r.description,r.created_at FROM editorial_revisions r WHERE r.id=p.active_revision OFFSET 0) r
    ORDER BY p.first_published_at DESC,p.content_id DESC").select_as().await
}

pub(super) fn same_listing(a: &[Entry], b: &[Entry], custom_markup: bool) -> bool {
    // Custom slots consume the complete typed Entry projection. Keep the
    // built-in path selective; byte comparison still decides actual writes.
    if custom_markup {
        return a == b;
    }
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.content_id == b.content_id
                && a.route == b.route
                && a.title == b.title
                && a.description == b.description
                && a.thumbnail == b.thumbnail
        })
}

pub(super) fn archive_path(binding: &Binding, month: &str, page: i32) -> String {
    path_at(binding, &format!("/_achrix/archives/{month}/{page}"))
}

pub(super) fn archive_navigation(
    binding: &Binding,
    collections: &Collections,
) -> Vec<(String, String)> {
    collections
        .values()
        .rev()
        .filter(|c| c.kind == "archive")
        .map(|c| {
            (
                absolute(binding, &archive_path(binding, &c.bucket, 1)),
                format!("Archive {}", c.bucket),
            )
        })
        .collect()
}

fn page_navigation(binding: &Binding, month: &str, page: i32, count: i32) -> Vec<(String, String)> {
    let mut nav = Vec::new();
    if page > 1 {
        nav.push((
            absolute(binding, &archive_path(binding, month, page - 1)),
            "Previous page".into(),
        ));
    }
    if page < count {
        nav.push((
            absolute(binding, &archive_path(binding, month, page + 1)),
            "Next page".into(),
        ));
    }
    nav
}

struct ArchivePage<'a> {
    month: &'a str,
    number: i32,
    previous_count: i32,
    count: i32,
    previous: &'a [Entry],
    current: &'a [Entry],
}

fn render_page(plan: &mut Plan<'_>, page: ArchivePage<'_>) -> Result<()> {
    let binding = &plan.binding;
    let path = archive_path(binding, page.month, page.number);
    let owner = format!("archive:{}", page.month);
    if page.current.is_empty() {
        return plan.add(path, owner, super::Artifact::Gone);
    }
    let navigation = page_navigation(binding, page.month, page.number, page.count);
    if !plan.refresh_archives
        && same_listing(
            page.previous,
            page.current,
            plan.presentation.custom_markup(),
        )
        && navigation == page_navigation(binding, page.month, page.number, page.previous_count)
        && plan.retained_html(&path)
    {
        return Ok(());
    }
    let title = format!("Archive {} - Page {}", page.month, page.number);
    let canonical = absolute(binding, &path);
    let body = render::collection(
        &title,
        &canonical,
        page.current,
        &navigation,
        &plan.presentation,
        false,
    )?;
    plan.work.collections += 1;
    plan.add(path, owner, super::Artifact::Html(body))
}

fn merged(
    previous: &[Entry],
    changed: &[&Change],
    selected: &BTreeMap<&str, &Entry>,
) -> Vec<Entry> {
    let excluded = changed
        .iter()
        .map(|c| c.content_id.as_str())
        .collect::<BTreeSet<_>>();
    let mut current = previous
        .iter()
        .filter(|e| !excluded.contains(e.content_id.as_str()))
        .cloned()
        .chain(
            changed
                .iter()
                .filter_map(|c| selected.get(c.content_id.as_str()).map(|e| (*e).clone())),
        )
        .collect::<Vec<_>>();
    current.sort_by(|a, b| {
        b.published_at
            .cmp(&a.published_at)
            .then_with(|| b.content_id.cmp(&a.content_id))
    });
    current
}

pub(super) fn count_pages(len: usize) -> Result<i32> {
    i32::try_from(len.div_ceil(ARCHIVE_PAGE_SIZE))
        .map_err(|_| Error::msg("Archive page identity exceeds database representation"))
}

pub(super) async fn archives(
    plan: &mut Plan<'_>,
    changes: &[Change],
    entries: &[Entry],
    collections: &mut Collections,
    updated: &mut Vec<Collection>,
) -> Result<Vec<ArchiveMembership>> {
    let selected = entries
        .iter()
        .map(|e| (e.content_id.as_str(), e))
        .collect::<BTreeMap<_, _>>();
    let mut months = BTreeMap::<&str, Vec<&Change>>::new();
    for change in changes
        .iter()
        .filter(|c| crate::editorial::kind::archived(&c.kind))
    {
        months
            .entry(&change.archive_month)
            .or_default()
            .push(change);
    }
    let refresh_months = if plan.refresh_archives {
        collections
            .keys()
            .filter(|(kind, _)| kind == "archive")
            .map(|(_, month)| month.clone())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    for month in &refresh_months {
        months.entry(month).or_default();
    }
    let mut memberships = Vec::new();
    for (month, changed) in months {
        let key = ("archive".to_owned(), month.to_owned());
        let previous_count = collections.get(&key).map_or(0, |c| c.pages);
        // An existing active post's first-publication date and identity
        // never change on revision correction, so pagination membership is
        // unchanged. Resolve only the pages containing those posts.
        if !plan.refresh_archives
            && changed
                .iter()
                .all(|c| c.previous_page.is_some() && c.revision_id.is_some())
        {
            let mut pages = BTreeMap::<i32, Vec<&Change>>::new();
            for change in changed {
                let page = change.previous_page.expect("stable archive membership");
                pages.entry(page).or_default().push(change);
            }
            let requested = pages.keys().copied().collect::<Vec<_>>();
            let rows = archive_entries(plan.conn, month, &requested).await?;
            plan.work.archive_rows += rows.len();
            let mut retained = BTreeMap::<i32, Vec<Entry>>::new();
            for row in rows {
                let page = row
                    .archive_page
                    .ok_or_else(|| Error::msg("Missing retained archive page"))?;
                retained.entry(page).or_default().push(row.into());
            }
            for (page, group) in pages {
                let previous = retained.remove(&page).unwrap_or_default();
                if page > previous_count
                    || previous.is_empty()
                    || previous.len() > ARCHIVE_PAGE_SIZE
                    || group
                        .iter()
                        .any(|c| !previous.iter().any(|e| e.content_id == c.content_id))
                {
                    return Err(Error::msg("Retained archive membership is inconsistent"));
                }
                let current = merged(&previous, &group, &selected);
                render_page(
                    plan,
                    ArchivePage {
                        month,
                        number: page,
                        previous_count,
                        count: previous_count,
                        previous: &previous,
                        current: &current,
                    },
                )?;
            }
            if !retained.is_empty() {
                return Err(Error::msg("Unexpected retained archive page"));
            }
            continue;
        }
        // Insertions and withdrawals can shift subsequent numbered pages.
        // Recompute this affected month; compare projections before rendering
        // and write only changed membership identities.
        let previous = archive_entries(plan.conn, month, &[])
            .await?
            .into_iter()
            .map(Entry::from)
            .collect::<Vec<_>>();
        plan.work.archive_rows += previous.len();
        if count_pages(previous.len())? != previous_count {
            return Err(Error::msg("Retained archive page count is inconsistent"));
        }
        let current = merged(&previous, &changed, &selected);
        let count = count_pages(current.len())?;
        let old_positions = previous
            .iter()
            .enumerate()
            .map(|(i, e)| (e.content_id.as_str(), i / ARCHIVE_PAGE_SIZE))
            .collect::<BTreeMap<_, _>>();
        for (i, entry) in current.iter().enumerate() {
            let position = i / ARCHIVE_PAGE_SIZE;
            if old_positions.get(entry.content_id.as_str()) != Some(&position) {
                memberships.push(ArchiveMembership {
                    content_id: entry.content_id.clone(),
                    page: i32::try_from(position + 1).map_err(|_| {
                        Error::msg("Archive page identity exceeds database representation")
                    })?,
                });
            }
        }
        for i in 0..previous_count.max(count) as usize {
            let old = previous.get(i * ARCHIVE_PAGE_SIZE..).unwrap_or_default();
            let new = current.get(i * ARCHIVE_PAGE_SIZE..).unwrap_or_default();
            render_page(
                plan,
                ArchivePage {
                    month,
                    number: i as i32 + 1,
                    previous_count,
                    count,
                    previous: &old[..old.len().min(ARCHIVE_PAGE_SIZE)],
                    current: &new[..new.len().min(ARCHIVE_PAGE_SIZE)],
                },
            )?;
        }
        if count != previous_count {
            let collection = Collection {
                kind: "archive".into(),
                bucket: month.into(),
                pages: count,
            };
            if count == 0 {
                collections.remove(&key);
            } else {
                collections.insert(key, collection.clone());
            }
            updated.push(collection);
        }
    }
    Ok(memberships)
}
