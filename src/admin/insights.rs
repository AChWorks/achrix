// SPDX-License-Identifier: MPL-2.0
//! Read one explicitly selected Control row. The switcher and initial site
//! catalog never enter tenant databases to populate these observations.
use crate::{
    accounts::{self, Principal},
    config::topology::Scope,
    lifecycle,
    publication::store,
    schedule,
    sites::binding::Binding,
    themes::model::Theme,
};
use laravel::{Error, Result, db};
use schemars::JsonSchema;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize, JsonSchema)]
pub(crate) struct Observation {
    site_id: String,
    observed_at: String,
    /// Site data was readable. This is not a public HTTP health check.
    available: bool,
    /// confirmed, unpublished, recovery or unknown. Independent of site reachability.
    publication_state: &'static str,
    /// Activation of the last confirmed generation, not a scheduled time.
    last_publication: Option<String>,
    /// First publication instant (UTC) of the newest currently live post.
    last_post_at: Option<String>,
    /// The same post's original public calendar day, kept across zone changes.
    last_post_on: Option<String>,
    /// Did a live post first publish today in the current site zone? Null when unconfirmed.
    posted_today: Option<bool>,
    /// Content whose intended revision differs from its active revision.
    pending: Option<i64>,
    /// Scheduled posts requiring attention, independent of tenant availability.
    attention: Option<i64>,
    /// Earliest queued instant (UTC), without disclosing any draft identity.
    next_scheduled_at: Option<String>,
    /// Only with content:read and content:publish. Null when absent, changed or unavailable.
    next_schedule: Option<schedule::NextSchedule>,
    publication_zone: String,
    details: Option<Details>,
}

#[derive(Serialize, JsonSchema)]
struct Details {
    theme: Option<String>,
    build: String,
    /// Logical source and representation bytes including retained revisions.
    media_bytes: Option<String>,
    /// Unexpired direct grants on this binding, not online users.
    connections: Option<i64>,
    backup: Option<String>,
    tls: Option<String>,
}

#[derive(db::FromRow)]
struct ControlRow {
    public_origin: String,
    public_base_path: String,
    observed_at: String,
    attention: i64,
    next_schedule_id: Option<String>,
    next_scheduled_at: Option<String>,
    publication_zone: String,
    connections: Option<i64>,
}

#[derive(db::FromRow)]
struct SiteRow {
    active: Option<String>,
    root: Option<String>,
    prepared: bool,
    last_publication: Option<String>,
    last_post_at: Option<String>,
    last_post_on: Option<String>,
    posted_today: Option<bool>,
    pending: i64,
    theme: Option<String>,
    media_bytes: Option<String>,
}

// The caller admits the specific inventory operation for delegated clients.
// Check current Control management and the enabled target at observation time.
pub(crate) async fn observe(actor: &Principal, site: Uuid, details: bool) -> Result<Observation> {
    accounts::authorize_management(actor, Scope::Control).await?;
    let site_id = site.to_string();
    let owner = Scope::Site(site).key();
    let control: ControlRow = db::query!(
        db::connection("control")?,
        r#"SELECT s.public_origin,s.public_base_path,to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS observed_at,
               s.publication_zone,
               q.id::text AS next_schedule_id,
               to_char(q.scheduled_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS next_scheduled_at,
               (SELECT count(*) FROM scheduled_posts WHERE site_id=s.id AND state='attention') AS attention,
               CASE WHEN {details} THEN (
                   SELECT count(*) FROM oauth_connections g
                   JOIN oauth_owners o USING(owner_key)
                   WHERE g.owner_key={owner} AND o.enabled AND g.token_digest IS NOT NULL
                     AND COALESCE(g.grant_expires_at,g.expires_at)>statement_timestamp()
                     AND g.resource IN (s.management_origin || rtrim(s.management_base_path,'/') || '/mcp',
                                        s.management_origin || rtrim(s.management_base_path,'/') || '/api')
               ) END AS connections
           FROM sites s
           LEFT JOIN LATERAL (
               SELECT id,scheduled_at FROM scheduled_posts
               WHERE site_id=s.id AND state='scheduled' ORDER BY scheduled_at,id LIMIT 1
           ) q ON true WHERE s.id={site_id}::uuid AND s.enabled"#
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort(404))?;

    // A tenant outage must not erase the independent Control observations.
    let address = Binding::from_parts(&control.public_origin, &control.public_base_path)?.address();
    let row = match site_summary(site, details, &address, &control).await {
        Ok(value) => Some(value),
        Err(error) if matches!(error.status().as_u16(), 401 | 403 | 404) => return Err(error),
        Err(error) => {
            eprintln!(
                "Control inventory site data unavailable: site={site} status={}",
                error.status()
            );
            None
        }
    };
    let id = control.next_schedule_id.clone();
    let mut result = project(site_id, control, row, details);
    if result.available
        && let (Some(id), Some(at)) = (id, result.next_scheduled_at.as_deref())
    {
        result.next_schedule = match schedule::next_schedule(actor, site, &id, at).await {
            Ok(next) => next,
            Err(error) if error.status().as_u16() == 403 => {
                // A grant can allow inventory only. Do not mask loss of that access.
                super::inventory::authorize(actor, accounts::SiteCapability::ReadInventory).await?;
                None
            }
            Err(error) if error.status().is_server_error() => {
                eprintln!(
                    "Control inventory schedule unavailable: site={site} status={}",
                    error.status()
                );
                None
            }
            Err(error) => return Err(error),
        };
    }
    Ok(result)
}

async fn site_summary(
    site: Uuid,
    details: bool,
    address: &str,
    control: &ControlRow,
) -> Result<(SiteRow, &'static str)> {
    let observed = control.observed_at.as_str();
    let zone = control.publication_zone.as_str();
    accounts::site_connection(site)
        .await?
        .read(async |conn| {
            // RLS and the placement lease cover every read, including both
            // Media subqueries. Skip Media totals until details are requested.
            let row: SiteRow = db::query!(
                conn,
                r#"SELECT g.id::text AS active, g.root_id::text AS root,
                          EXISTS(SELECT 1 FROM publication_operations WHERE state='prepared') AS prepared,
                          to_char(g.activated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS last_publication,
                          to_char(p.first_published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS last_post_at,
                          to_char(p.first_published_on,'YYYY-MM-DD') AS last_post_on,
                          CASE WHEN p.first_published_at IS NULL THEN false
                               WHEN p.first_published_at <= {observed}::timestamptz THEN
                                   (p.first_published_at AT TIME ZONE {zone})::date =
                                   ({observed}::timestamptz AT TIME ZONE {zone})::date
                          END AS posted_today,
                          (SELECT count(*) FROM publication_content WHERE dirty) AS pending,
                          t.name AS theme,
                          CASE WHEN {details} THEN (
                              COALESCE((SELECT sum(byte_count) FROM media_sources),0)
                            + COALESCE((SELECT sum(byte_count) FROM media_representations),0)
                          )::text END AS media_bytes
                   FROM publication_state s
                   LEFT JOIN LATERAL (
                       SELECT first_published_at,first_published_on FROM publication_content
                       WHERE site_id=s.site_id AND active_revision IS NOT NULL AND kind='post'
                       ORDER BY first_published_at DESC,content_id DESC LIMIT 1
                   ) p ON true
                   LEFT JOIN publication_generations g ON g.site_id=s.site_id AND g.id=s.active_generation
                   LEFT JOIN theme_revisions t ON t.site_id=g.site_id AND t.id=g.theme_revision AND {details}"#
            )
            .select_one_as()
            .await?
            .ok_or_else(|| Error::msg("Missing site publication state"))?;
            let status = store::observed_generation_status(
                conn, site, row.active.as_deref(), row.root.as_deref(), address, row.prepared,
            ).await.unwrap_or("unknown");
            Ok((row, status))
        })
        .await
}

fn project(
    site_id: String,
    control: ControlRow,
    row: Option<(SiteRow, &'static str)>,
    details: bool,
) -> Observation {
    let available = row.is_some();
    let publication_state = row.as_ref().map_or("unknown", |(_, state)| *state);
    let (last_post_at, last_post_on, posted_today) = match &row {
        Some((r, "confirmed")) => (
            r.last_post_at.clone(),
            r.last_post_on.clone(),
            r.posted_today,
        ),
        Some((_, "unpublished")) => (None, None, Some(false)),
        _ => (None, None, None),
    };
    let (last_publication, pending, theme, media_bytes) = match row.map(|(r, _)| r) {
        Some(r) => (r.last_publication, Some(r.pending), r.theme, r.media_bytes),
        None => (None, None, None, None),
    };
    let details = details.then(|| {
        let build = lifecycle::build_info();
        let theme = last_publication
            .as_ref()
            .filter(|_| publication_state == "confirmed")
            .map(|_| theme.unwrap_or_else(|| Theme::builtin().name));
        Details {
            theme,
            build: match build.source_commit {
                Some(source) => format!("{} ({source})", build.version),
                None => build.version.to_owned(),
            },
            media_bytes,
            connections: control.connections,
            // Neither a site transfer archive nor an HTTPS address proves
            // a verified installation backup or a current TLS observation.
            backup: None,
            tls: None,
        }
    });
    Observation {
        site_id,
        observed_at: control.observed_at,
        available,
        publication_state,
        last_publication,
        last_post_at,
        last_post_on,
        posted_today,
        pending,
        attention: Some(control.attention),
        next_scheduled_at: control.next_scheduled_at,
        next_schedule: None,
        publication_zone: control.publication_zone,
        details,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control() -> ControlRow {
        ControlRow {
            public_origin: "https://example.test".into(),
            public_base_path: "/".into(),
            observed_at: "2026-12-30T10:00:00Z".into(),
            attention: 2,
            next_schedule_id: Some(Uuid::new_v4().to_string()),
            next_scheduled_at: Some("2027-01-01T12:00:00Z".into()),
            publication_zone: "Asia/Tehran".into(),
            connections: Some(0),
        }
    }

    #[test]
    fn unavailable_site_preserves_control_facts_without_inventing_zeroes() {
        let value = project(Uuid::new_v4().to_string(), control(), None, true);
        assert!(!value.available);
        assert_eq!(value.pending, None);
        assert_eq!(value.posted_today, None);
        assert!(value.next_schedule.is_none());
        assert_eq!(value.attention, Some(2));
        assert_eq!(
            value.next_scheduled_at.as_deref(),
            Some("2027-01-01T12:00:00Z")
        );
        let detail = value.details.unwrap();
        assert_eq!(detail.connections, Some(0));
        assert_eq!(detail.media_bytes, None);
        assert_eq!(detail.theme, None);
        assert_eq!(detail.backup, None);
        assert_eq!(detail.tls, None);
    }

    #[test]
    fn only_a_confirmed_generation_has_an_active_theme() {
        for (activated, name, expected) in [
            (false, None, None),
            (true, None, Some(Theme::builtin().name)),
            (true, Some("مجله"), Some("مجله".into())),
        ] {
            let row = SiteRow {
                active: None,
                root: None,
                prepared: false,
                last_publication: activated.then(|| "2026-12-29T10:00:00Z".into()),
                last_post_at: None,
                last_post_on: None,
                posted_today: Some(false),
                pending: 0,
                theme: name.map(str::to_owned),
                media_bytes: Some("9007199254740993".into()),
            };
            let value = project(
                Uuid::new_v4().to_string(),
                control(),
                Some((
                    row,
                    if activated {
                        "confirmed"
                    } else {
                        "unpublished"
                    },
                )),
                true,
            );
            assert!(value.available);
            assert_eq!(value.pending, Some(0));
            assert_eq!(value.posted_today, Some(false));
            let detail = value.details.unwrap();
            assert_eq!(detail.theme, expected);
            assert_eq!(detail.media_bytes.as_deref(), Some("9007199254740993"));
        }
    }
}
