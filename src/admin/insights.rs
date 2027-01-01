// SPDX-License-Identifier: MPL-2.0
//! Read one explicitly selected Control row. The switcher and initial site
//! catalog never enter tenant databases to populate these observations.
use crate::{
    accounts::{self, Principal},
    config::topology::Scope,
    lifecycle,
    publication::store,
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
    /// Content whose intended revision differs from its active revision.
    pending: Option<i64>,
    /// Scheduled posts requiring attention, independent of tenant availability.
    attention: Option<i64>,
    /// Earliest queued instant (UTC), without disclosing any draft identity.
    next_scheduled_at: Option<String>,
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
               (SELECT to_char(scheduled_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"')
                FROM scheduled_posts WHERE site_id=s.id AND state='scheduled' ORDER BY scheduled_at,id LIMIT 1) AS next_scheduled_at,
               (SELECT count(*) FROM scheduled_posts WHERE site_id=s.id AND state='attention') AS attention,
               CASE WHEN {details} THEN (
                   SELECT count(*) FROM oauth_connections g
                   JOIN oauth_owners o USING(owner_key)
                   WHERE g.owner_key={owner} AND o.enabled AND g.token_digest IS NOT NULL
                     AND COALESCE(g.grant_expires_at,g.expires_at)>statement_timestamp()
                     AND g.resource IN (s.management_origin || rtrim(s.management_base_path,'/') || '/mcp',
                                        s.management_origin || rtrim(s.management_base_path,'/') || '/api')
               ) END AS connections
           FROM sites s WHERE s.id={site_id}::uuid AND s.enabled"#
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort(404))?;

    // A tenant outage must not erase the independent Control observations.
    let address = Binding::from_parts(&control.public_origin, &control.public_base_path)?.address();
    let row = match site_summary(site, details, &address).await {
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
    Ok(project(site_id, control, row, details))
}

async fn site_summary(site: Uuid, details: bool, address: &str) -> Result<(SiteRow, &'static str)> {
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
                          (SELECT count(*) FROM publication_content WHERE dirty) AS pending,
                          t.name AS theme,
                          CASE WHEN {details} THEN (
                              COALESCE((SELECT sum(byte_count) FROM media_sources),0)
                            + COALESCE((SELECT sum(byte_count) FROM media_representations),0)
                          )::text END AS media_bytes
                   FROM publication_state s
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
        pending,
        attention: Some(control.attention),
        next_scheduled_at: control.next_scheduled_at,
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
            let detail = value.details.unwrap();
            assert_eq!(detail.theme, expected);
            assert_eq!(detail.media_bytes.as_deref(), Some("9007199254740993"));
        }
    }
}
