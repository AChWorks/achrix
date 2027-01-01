// SPDX-License-Identifier: MPL-2.0
//! Installation-owned organization. Group membership is never a site grant.
use super::{Principal, Selection, insights};
use crate::{
    accounts::{self, SiteCapability, oauth},
    config::topology::{Scope, parse_id},
    search::fold,
    sites::catalog,
};
use laravel::{
    Result, db,
    http::{IntoResponse, Json, Request, Response},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize, JsonSchema, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Group {
    /// Group UUID matching the change ID.
    id: String,
    /// Nonblank group name, unique after trimming.
    name: String,
    /// Complete list of active site UUIDs in this group. Use [] for an empty group.
    site_ids: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Groups {
    groups: Vec<Group>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Public,
    Management,
    Status,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    /// Match part of a public URL, management URL or group name.
    search: Option<String>,
    /// Limit sites to a group UUID from site_inventory.
    group_id: Option<String>,
    /// Omit or use true. False returns no sites. See site_availability_list for disabled sites.
    enabled: Option<bool>,
    /// Order sites by public URL (default), management URL or status.
    #[serde(default)]
    sort: Sort,
    /// Reverse the sort order, including site ID ties. Defaults to false.
    #[serde(default)]
    descending: bool,
}

#[derive(Serialize, JsonSchema)]
struct Row {
    site_id: String,
    public_url: String,
    management_url: String,
    enabled: bool,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Listing {
    sites: Vec<Row>,
    groups: Vec<Group>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inspect {
    /// Active site UUID from site_inventory.
    site_id: String,
    /// Set true for build, Theme, Media and connection details where available.
    #[serde(default)]
    details: bool,
}

fn nullable_group(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    generator.subschema_for::<Option<Group>>()
}

// A missing field must never become an implicit deletion.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    /// Fresh UUID for creation or the existing group UUID. Keep it on retry.
    id: String,
    /// Exact prior group, or null for creation.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    #[schemars(schema_with = "nullable_group")]
    expected: Option<Group>,
    /// Desired group, or explicit null to delete.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    #[schemars(schema_with = "nullable_group")]
    group: Option<Group>,
}

pub(super) async fn authorize(actor: &Principal, capability: SiteCapability) -> Result<()> {
    accounts::authorize_management(actor, Scope::Control).await?;
    oauth::owner_permission(actor, capability).await
}
fn id(value: &str) -> Result<String> {
    parse_id(value)
        .map(|v| v.to_string())
        .map_err(|_| laravel::abort(422))
}

async fn groups(conn: &db::Connection, active_only: bool) -> Result<Groups> {
    #[derive(db::FromRow)]
    struct Membership {
        id: String,
        name: String,
        site_id: Option<String>,
    }
    let rows: Vec<Membership> = db::query!(
        conn,
        "SELECT g.id::text AS id,g.name,s.id::text AS site_id
        FROM site_groups g LEFT JOIN site_group_members m ON m.group_id=g.id
        LEFT JOIN sites s ON s.id=m.site_id AND (NOT {active_only} OR s.enabled)
        ORDER BY g.name,g.id,s.id"
    )
    .select_as()
    .await?;
    let mut groups: Vec<Group> = Vec::new();
    for row in rows {
        if groups.last().is_none_or(|g| g.id != row.id) {
            groups.push(Group {
                id: row.id,
                name: row.name,
                site_ids: Vec::new(),
            });
        }
        if let Some(site) = row.site_id {
            groups.last_mut().unwrap().site_ids.push(site);
        }
    }
    Ok(Groups { groups })
}

pub(crate) async fn list(actor: &Principal, q: Query) -> Result<Listing> {
    authorize(actor, SiteCapability::ReadInventory).await?;
    let Groups { groups } = groups(&db::connection("control")?, true).await?;
    let needle = fold(q.search.as_deref().unwrap_or_default());
    let matches: BTreeSet<_> = groups
        .iter()
        .filter(|g| !needle.is_empty() && fold(&g.name).contains(&needle))
        .flat_map(|g| g.site_ids.iter())
        .collect();
    let filter = q.group_id.as_deref().map(id).transpose()?;
    let selected = filter
        .as_ref()
        .map(|id| {
            groups
                .iter()
                .find(|g| g.id == *id)
                .ok_or_else(|| laravel::abort(404))
        })
        .transpose()?;
    let mut sites = Vec::new();
    for s in catalog::inventory(actor).await? {
        if !s.enabled
            || q.enabled == Some(false)
            || selected.is_some_and(|g| g.site_ids.binary_search(&s.id).is_err())
        {
            continue;
        }
        let public_url = s.public_binding()?.address();
        let management_url = s.management_binding()?.address();
        if !needle.is_empty()
            && !matches.contains(&s.id)
            && ![&public_url, &management_url]
                .iter()
                .any(|url| crate::search::head_key("", url, "").contains(&needle))
        {
            continue;
        }
        sites.push(Row {
            site_id: s.id,
            public_url,
            management_url,
            enabled: s.enabled,
        });
    }
    sites.sort_by(|a, b| {
        match q.sort {
            Sort::Public => a.public_url.cmp(&b.public_url),
            Sort::Management => a.management_url.cmp(&b.management_url),
            Sort::Status => a.enabled.cmp(&b.enabled),
        }
        .then(a.site_id.cmp(&b.site_id))
    });
    if q.descending {
        sites.reverse();
    }
    Ok(Listing { sites, groups })
}

pub(crate) async fn observe(actor: &Principal, q: Inspect) -> Result<insights::Observation> {
    authorize(actor, SiteCapability::ReadInventory).await?;
    let site = parse_id(&q.site_id).map_err(|_| laravel::abort(422))?;
    insights::observe(actor, site, q.details).await
}

/// Explicit daily check. Leave ordinary inventory and the switcher catalog-only.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DailyQuery {
    /// Group UUID from site_inventory. Omit for all active sites.
    group_id: Option<String>,
    /// Continue with the preceding page's next value.
    after: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct DailyPage {
    items: Vec<insights::Daily>,
    next: Option<String>,
}

#[derive(db::FromRow, PartialEq)]
struct Target {
    site_id: String,
    public_url: String,
}

const DAILY_PAGE_SIZE: usize = 20;

impl DailyQuery {
    async fn targets(&self) -> Result<Vec<Target>> {
        let limit = (DAILY_PAGE_SIZE + 1) as i64;
        let group = self.group_id.as_deref();
        let after = self.after.as_deref();
        let conn = db::connection("control")?;
        if let Some(key) = group
            && db::query!(
                conn,
                "SELECT EXISTS(SELECT 1 FROM site_groups WHERE id={key}::uuid)"
            )
            .scalar::<bool>()
            .await?
                != Some(true)
        {
            return Err(laravel::abort(404));
        }
        // Keyset paging, including for groups spanning many inventory pages.
        db::query!(conn, "SELECT s.id::text AS site_id, s.public_origin || s.public_base_path AS public_url
             FROM sites s WHERE s.enabled AND ({after}::uuid IS NULL OR s.id>{after}::uuid)
             AND ({group}::uuid IS NULL OR EXISTS (
                 SELECT 1 FROM site_group_members m WHERE m.site_id=s.id AND m.group_id={group}::uuid))
             ORDER BY s.id LIMIT {limit}").select_as().await
    }
}

pub(crate) async fn daily(actor: &Principal, mut query: DailyQuery) -> Result<DailyPage> {
    authorize(actor, SiteCapability::ReadInventory).await?;
    query.group_id = query.group_id.as_deref().map(id).transpose()?;
    query.after = query.after.as_deref().map(id).transpose()?;
    let targets = query.targets().await?;
    let mut items = Vec::new();
    for target in targets.iter().take(DAILY_PAGE_SIZE) {
        let site = parse_id(&target.site_id)?;
        items.push(insights::daily(actor, site, target.public_url.clone()).await?);
    }
    // An observation can span several tenant reads. Never deliver a page
    // from a grant that was revoked or a set that changed during the check.
    authorize(actor, SiteCapability::ReadInventory).await?;
    if query.targets().await? != targets {
        return Err(laravel::abort(409));
    }
    let next =
        (targets.len() > DAILY_PAGE_SIZE).then(|| targets[DAILY_PAGE_SIZE - 1].site_id.clone());
    Ok(DailyPage { items, next })
}

impl Change {
    fn normalize(&mut self) -> Result<()> {
        self.id = id(&self.id)?;
        if self.expected.is_none() && self.group.is_none() {
            return Err(laravel::abort(422));
        }
        for g in [&mut self.expected, &mut self.group].into_iter().flatten() {
            g.id = id(&g.id)?;
            g.name = g.name.trim().to_owned();
            if g.id != self.id || g.name.contains('\0') || fold(&g.name).is_empty() {
                return Err(laravel::abort(422));
            }
            for site in &mut g.site_ids {
                *site = id(site)?;
            }
            g.site_ids.sort();
            g.site_ids.dedup();
        }
        Ok(())
    }
}

pub(crate) async fn save(actor: &Principal, change: Change) -> Result<Groups> {
    change_groups(actor, change, true).await
}

async fn change_groups(actor: &Principal, mut change: Change, active_only: bool) -> Result<Groups> {
    authorize(actor, SiteCapability::ManageInventory).await?;
    change.normalize()?;
    let control = crate::sites::data::Data::registered(Scope::Control).await?;
    control.transaction(async |conn, tx| {
        authorize(actor, SiteCapability::ManageInventory).await?;
        let before = groups(conn, active_only).await?;
        let key = &change.id;
        let current = before.groups.iter().find(|g| g.id == *key);
        // A retry after a lost acknowledgement can safely observe the desired state.
        if current == change.group.as_ref() {
            return Ok(before);
        }
        if current != change.expected.as_ref() {
            return Err(laravel::abort(409));
        }
        if let Some(next) = &change.group {
            let name = &next.name;
            // Only exact matches conflict. Distinct names may share a search key.
            if before.groups.iter().any(|g| g.id != *key && g.name == *name) {
                return Err(laravel::abort(422));
            }
            let ids = &next.site_ids;
            let valid = db::query!(tx, "SELECT count(*) FROM sites WHERE (NOT {active_only} OR enabled)
                AND id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))").scalar::<i64>().await?;
            if valid != Some(ids.len() as i64) {
                return Err(laravel::abort(404));
            }
            db::query!(tx, "INSERT INTO site_groups(id,name) VALUES({key}::uuid,{name})
                ON CONFLICT(id) DO UPDATE SET name=excluded.name").statement().await?;
            db::query!(tx, "DELETE FROM site_group_members m USING sites s WHERE m.site_id=s.id AND m.group_id={key}::uuid
                AND (NOT {active_only} OR s.enabled) AND m.site_id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))").statement().await?;
            db::query!(tx, "INSERT INTO site_group_members(group_id,site_id)
                SELECT {key}::uuid,value::uuid FROM jsonb_array_elements_text({ids}::jsonb) ON CONFLICT DO NOTHING").statement().await?;
        } else {
            // A delegated caller cannot confirm deletion of members missing from its view.
            if active_only && db::query!(tx, "SELECT EXISTS(SELECT 1 FROM site_group_members m
                JOIN sites s ON m.site_id=s.id WHERE m.group_id={key}::uuid AND NOT s.enabled)")
                .scalar::<bool>().await? == Some(true) {
                return Err(laravel::abort(409));
            }
            db::query!(tx, "DELETE FROM site_groups WHERE id={key}::uuid").statement().await?;
        }
        groups(conn, active_only).await
    }).await
}

pub(super) fn private(value: impl Serialize) -> Response {
    Json(value)
        .into_response()
        .with_header("cache-control", "private, no-store")
}
pub(super) async fn get(actor: &Principal, action: &str, q: &Selection) -> Result<Response> {
    if action == "site-daily" {
        return Ok(private(
            daily(
                actor,
                DailyQuery {
                    group_id: q.group_id.clone(),
                    after: q.after.clone(),
                },
            )
            .await?,
        ));
    }
    if action == "site-groups" {
        authorize(actor, SiteCapability::ReadInventory).await?;
        return Ok(private(groups(&db::connection("control")?, false).await?));
    }
    let site_id = q.site.clone().ok_or_else(|| laravel::abort(422))?;
    let details = match q.details.as_deref() {
        None | Some("0") => false,
        Some("1") => true,
        _ => return Err(laravel::abort(422)),
    };
    Ok(private(observe(actor, Inspect { site_id, details }).await?))
}
pub(super) async fn post(actor: &Principal, request: &Request) -> Result<Response> {
    let change = super::editorial::payload(request).await?;
    Ok(private(change_groups(actor, change, false).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nullable_group_keys_are_required_in_schema_and_on_the_wire() {
        let schema = serde_json::to_value(schemars::schema_for!(Change)).unwrap();
        for key in ["expected", "group"] {
            assert!(
                schema["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == key)
            );
            assert!(schema["properties"][key].to_string().contains("null"));
            let mut missing = serde_json::json!({"id":"test","expected":null,"group":null});
            missing.as_object_mut().unwrap().remove(key);
            assert!(serde_json::from_value::<Change>(missing).is_err());
        }
    }
}
