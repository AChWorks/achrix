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
    local_day: String,
    next_day_at: String,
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
    local_day: String,
    next_day_at: String,
    attention: i64,
    next_schedule_id: Option<String>,
    queued: Option<i64>,
    scheduled_today: Option<bool>,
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

/// An explicit network check uses the same per-site observations as the
/// light inventory. Only this path inspects the remainder of the queue.
#[derive(Serialize, JsonSchema)]
#[schemars(transform = crate::schema::portable_integers)]
pub(crate) struct Daily {
    site_id: String,
    public_url: String,
    observation: Option<Observation>,
    /// Overlapping facts in the site's publication zone.
    statuses: Vec<Status>,
    /// A future queued instant on this local day. Null during uncertain delivery.
    scheduled_today: Option<bool>,
    /// Number of queued posts with warnings, not the number of reasons.
    /// Null if a full check is unavailable or not authorized.
    warning_count: Option<usize>,
    first_warning: Option<schedule::Warning>,
}

#[derive(Serialize, JsonSchema, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Posted,
    Scheduled,
    /// No new live post today and no remaining post scheduled today.
    Missing,
    Warning,
    Error,
    Unknown,
}

struct Reading {
    value: Observation,
    scheduled_today: Option<bool>,
    queue: Option<schedule::QueueReview>,
}

impl Reading {
    fn statuses(&self) -> Vec<Status> {
        let mut result = Vec::new();
        if self.value.posted_today == Some(true) {
            result.push(Status::Posted);
        }
        if self.scheduled_today == Some(true) {
            result.push(Status::Scheduled);
        } else if self.scheduled_today == Some(false) && self.value.posted_today == Some(false) {
            result.push(Status::Missing);
        }
        if self.queue.as_ref().is_some_and(|q| q.warnings > 0) {
            result.push(Status::Warning);
        }
        if self.value.attention.is_some_and(|n| n > 0) {
            result.push(Status::Error);
        }
        if self.value.posted_today.is_none()
            || self.scheduled_today.is_none()
            || self.queue.as_ref().is_none_or(|q| q.uncertain)
        {
            result.push(Status::Unknown);
        }
        result
    }
}

pub(super) async fn daily(actor: &Principal, site: Uuid, public_url: String) -> Result<Daily> {
    let site_id = site.to_string();
    match read(actor, site, false, true).await {
        Ok(reading) => Ok(Daily {
            site_id,
            public_url,
            statuses: reading.statuses(),
            observation: Some(reading.value),
            scheduled_today: reading.scheduled_today,
            warning_count: reading.queue.as_ref().map(|r| r.warnings),
            first_warning: reading.queue.and_then(|r| r.first_warning),
        }),
        Err(error) if error.status().is_server_error() || error.status().as_u16() == 404 => {
            // Validate the catalog again before returning this page. A failed
            // tenant read does not imply that the site needs another post.
            eprintln!(
                "Control daily observation unavailable: site={site} status={}",
                error.status()
            );
            Ok(Daily {
                site_id,
                public_url,
                statuses: vec![Status::Unknown],
                observation: None,
                scheduled_today: None,
                warning_count: None,
                first_warning: None,
            })
        }
        Err(error) => Err(error),
    }
}

// The caller admits the specific inventory operation for delegated clients.
// Check current Control management and the enabled target at observation time.
pub(crate) async fn observe(actor: &Principal, site: Uuid, details: bool) -> Result<Observation> {
    Ok(read(actor, site, details, false).await?.value)
}

async fn read(actor: &Principal, site: Uuid, details: bool, daily: bool) -> Result<Reading> {
    accounts::authorize_management(actor, Scope::Control).await?;
    let site_id = site.to_string();
    let owner = Scope::Site(site).key();
    let local_day = include_str!("local_day.sql");
    let control: ControlRow = db::connection("control")?.query(db::AssertSqlSafe(format!(
        r#"SELECT s.public_origin,s.public_base_path,to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS observed_at,
               s.publication_zone,
               to_char(day.local_date,'YYYY-MM-DD') AS local_day,
               to_char(day.next_day_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS next_day_at,
               d.queued, d.scheduled_today,
               q.id::text AS next_schedule_id,
               to_char(q.scheduled_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS next_scheduled_at,
               (SELECT count(*) FROM scheduled_posts WHERE site_id=s.id AND state='attention') AS attention,
               CASE WHEN $3 THEN (
                   SELECT count(*) FROM oauth_connections g
                   JOIN oauth_owners o USING(owner_key)
                   WHERE g.owner_key=$4 AND o.enabled AND g.token_digest IS NOT NULL
                     AND COALESCE(g.grant_expires_at,g.expires_at)>statement_timestamp()
                     AND g.resource IN (s.management_origin || rtrim(s.management_base_path,'/') || '/mcp',
                                        s.management_origin || rtrim(s.management_base_path,'/') || '/api')
               ) END AS connections
           FROM (SELECT *,statement_timestamp() AS observed FROM sites) s
           CROSS JOIN LATERAL ({local_day}) day
           LEFT JOIN LATERAL (
               SELECT count(*) FILTER (WHERE state='scheduled') AS queued,
                      CASE WHEN bool_or(state='scheduled' AND scheduled_at>statement_timestamp()
                                   AND (scheduled_at AT TIME ZONE s.publication_zone)::date=day.local_date) THEN true
                           WHEN bool_or(state='processing' OR scheduled_at<=statement_timestamp()) THEN NULL
                           ELSE false END AS scheduled_today
               FROM scheduled_posts WHERE $2 AND site_id=s.id AND state IN ('scheduled','processing')
           ) d ON $2
           LEFT JOIN LATERAL (
               SELECT id,scheduled_at FROM scheduled_posts
               WHERE site_id=s.id AND state='scheduled' ORDER BY scheduled_at,id LIMIT 1
           ) q ON true WHERE s.id=$1::uuid AND s.enabled"#
    )))
    .bind(site_id.clone()).bind(daily).bind(details).bind(owner)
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
    let scheduled_today = control.scheduled_today;
    let expected_count = control.queued;
    let mut value = project(site_id, control, row, details);
    let mut queue = match (id, value.next_scheduled_at.as_deref()) {
        (None, None) => Some(schedule::QueueReview::default()),
        (Some(id), Some(at)) if value.available => {
            match schedule::review_queue(actor, site, &id, at, expected_count).await {
                Ok(review) => review,
                Err(error) if error.status().as_u16() == 403 => {
                    // A grant can allow inventory only. Do not mask loss of that access.
                    super::inventory::authorize(actor, accounts::SiteCapability::ReadInventory)
                        .await?;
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
            }
        }
        _ => None,
    };
    value.next_schedule = queue.as_mut().and_then(|r| r.next.take());
    Ok(Reading {
        value,
        scheduled_today,
        queue,
    })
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
        local_day: control.local_day,
        next_day_at: control.next_day_at,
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
            local_day: "2026-12-30".into(),
            next_day_at: "2026-12-30T20:30:00Z".into(),
            queued: None,
            scheduled_today: None,
            attention: 2,
            next_schedule_id: Some(Uuid::new_v4().to_string()),
            next_scheduled_at: Some("2027-01-01T12:00:00Z".into()),
            publication_zone: "Asia/Tehran".into(),
            connections: Some(0),
        }
    }

    #[test]
    fn daily_statuses_preserve_overlap_without_guessing_a_missing_post() {
        let mut reading = Reading {
            value: project(Uuid::new_v4().to_string(), control(), None, false),
            scheduled_today: Some(false),
            queue: None,
        };
        use Status::*;
        assert_eq!(reading.statuses(), [Error, Unknown]);
        reading.value.posted_today = Some(false);
        reading.scheduled_today = None;
        assert_eq!(reading.statuses(), [Error, Unknown]);
        reading.value.attention = Some(0);
        reading.queue = Some(schedule::QueueReview::default());
        reading.scheduled_today = Some(false);
        assert_eq!(reading.statuses(), [Missing]);
        reading.scheduled_today = Some(true);
        assert_eq!(reading.statuses(), [Scheduled]);
        reading.value.posted_today = Some(true);
        reading.queue.as_mut().unwrap().warnings = 2;
        assert_eq!(reading.statuses(), [Posted, Scheduled, Warning]);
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
