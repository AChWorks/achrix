// SPDX-License-Identifier: MPL-2.0
//! Installation-owned, one-shot post publication. The Control database
//! indexes due intents. The site retains its articles and publication journal.
use crate::{
    accounts::{self, Principal, ScheduledAuthority, SiteCapability, oauth::SiteAccess},
    config::topology::{Scope, parse_id},
    editorial::store::invalid,
    publication::store,
    sites::{catalog::publication_zone, data::Data},
};
use laravel::{Error, Result, db};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
mod runner;
pub(crate) use runner::start;

#[derive(JsonSchema, Serialize, Deserialize, Clone, db::FromRow)]
pub(crate) struct Schedule {
    schedule_id: String,
    content_id: String,
    revision_id: String,
    title: String,
    local_time: String,
    time_zone: String,
    publish_at: String,
    state: String,
    error: Option<String>,
    /// Advisory for pending work: route_already_owned or revision_changed.
    revision_warning: Option<String>,
    /// authority_unavailable, renewal_needed, grant_expires_before_publication or check_unavailable.
    /// A connection can be renewed or revoked before publication.
    connection_warning: Option<String>,
    // Service-only input to the live authority check. Never part of a
    // saved receipt, response or schema.
    #[serde(skip)]
    delegated_authority: Option<String>,
    // Panel calendar only. Never change the original local_time or a saved receipt.
    #[serde(skip)]
    calendar_time: Option<String>,
    public_url: Option<String>,
}
#[derive(JsonSchema, Serialize)]
pub(crate) struct Page {
    time_zone: String,
    items: Vec<Schedule>,
    next: Option<String>,
}
#[derive(JsonSchema, Serialize)]
pub(crate) struct Zones {
    zones: Vec<String>,
}
#[derive(JsonSchema, Serialize, Deserialize)]
pub(crate) struct Zone {
    time_zone: String,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    /// Limit results to one post UUID.
    content_id: Option<String>,
    /// Include a specific schedule even after confirmation or cancellation.
    schedule_id: Option<String>,
    /// Calendar month (YYYY-MM) of the scheduled instant in the current site zone.
    month: Option<String>,
    /// Only schedules that need a decision from the publisher.
    attention_only: Option<bool>,
    /// Copy next from the previous page with the same filters. Omit to start.
    after: Option<String>,
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ZoneList {}
#[derive(JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetZone {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Current site time_zone from schedule_list.
    expected_zone: String,
    /// New zone name from schedule_zones. Existing publication instants stay fixed.
    time_zone: String,
}
#[derive(JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Save {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Post UUID from content_list. Pages cannot be scheduled.
    content_id: String,
    /// Current post head_revision. It must differ from the live revision and match any pending
    /// selection.
    revision_id: String,
    /// Current schedule UUID when rescheduling, null for a new schedule.
    expected_schedule: Option<String>,
    /// Future site-local Gregorian minute in YYYY-MM-DDTHH:mm format without an offset.
    local_time: String,
    /// IANA time zone from schedule_list. Stored with this exact instant.
    time_zone: String,
}
#[derive(JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cancel {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Post UUID from the schedule_list entry.
    content_id: String,
    /// Current schedule_id of the entry to cancel.
    expected_schedule: String,
}
#[derive(JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishNow {
    /// Fresh UUID for this operation. Retry the identical request with the same UUID.
    operation_id: String,
    /// Post UUID from the schedule_list entry.
    content_id: String,
    /// Current schedule_id to run immediately using its pinned revision.
    expected_schedule: String,
}

macro_rules! entrypoints {
    ($($op:ident ($input:ident) -> $output:ident;)+)=>{
        $(impl $input{
            pub(crate) async fn run(self,a:SiteAccess<'_>)->Result<$output>{
                let (actor,site)=a.target_actor();
                self.handle(actor,site).await
            }
        })+
        pub(crate) async fn panel(actor:&Principal,site:Uuid,name:&str,input:Value)->Result<Value>{
            match name{
                "calendar"=>calendar(actor,site,input).await,
                $(stringify!($op)=>{
                    let body:$input=serde_json::from_value(input).map_err(|_|invalid("invalid_schedule"))?;
                    Ok(serde_json::to_value(body.handle(actor,site).await?)?)
                })+
                _=>Err(laravel::abort(404))
            }
        }
    }
}
entrypoints! {
    schedule_list(List)->Page;
    schedule_zones(ZoneList)->Zones;
    schedule_timezone(SetZone)->Zone;
    schedule_save(Save)->Schedule;
    schedule_cancel(Cancel)->Schedule;
    schedule_publish_now(PublishNow)->Schedule;
}

fn conflict() -> Error {
    laravel::abort_with(409, "schedule_conflict")
}
fn id(raw: &str) -> Result<String> {
    Ok(parse_id(raw)
        .map_err(|_| invalid("invalid_identity"))?
        .to_string())
}
async fn authorize(actor: &Principal, site: Uuid) -> Result<()> {
    accounts::admit_site_mutation(actor, site, SiteCapability::PublishContent).await
}

impl ZoneList {
    async fn handle(self, actor: &Principal, site: Uuid) -> Result<Zones> {
        authorize(actor, site).await?;
        #[derive(db::FromRow)]
        struct Name {
            name: String,
        }
        let zones:Vec<Name>=db::connection("control")?.query(
            "SELECT name FROM pg_timezone_names WHERE name NOT LIKE 'posix/%' AND name NOT LIKE 'right/%' ORDER BY name"
        ).select_as().await?;
        Ok(Zones {
            zones: zones.into_iter().map(|z| z.name).collect(),
        })
    }
}
// Read only the exact revisions in this page or save. A publish-only
// receipt must never include titles, routes or the other route owner.
async fn inspect_revisions(
    actor: &Principal,
    site: Uuid,
    items: &mut [Schedule],
    include_titles: bool,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    #[derive(db::FromRow)]
    struct Check {
        id: String,
        title: String,
        warning: Option<String>,
    }
    let ids = serde_json::to_value(items.iter().map(|s| &s.revision_id).collect::<Vec<_>>())?;
    let capability = if include_titles {
        SiteCapability::ReadContent
    } else {
        SiteCapability::PublishContent
    };
    // Stored revision routes are normalized and site-relative. Publication
    // owns the full URL path, including a possible nested site prefix.
    let binding = crate::publication::settings::binding(site).await?;
    let base = crate::editorial::store::canonical_at(&binding, "/")?;
    let prefix = base.path().trim_end_matches('/');
    let rows: Vec<Check> =
        accounts::read_site(actor, site, capability, async |conn| {
            db::query!(
                conn,
                "SELECT r.id::text AS id, CASE WHEN {include_titles} THEN r.title ELSE '' END AS title,
                  CASE WHEN c.head_revision<>r.id THEN 'revision_changed'
                       WHEN p.owner_key<>('content:' || r.content_id::text) THEN 'route_already_owned'
                  END AS warning
                 FROM editorial_revisions r JOIN editorial_content c ON c.id=r.content_id
                 LEFT JOIN publication_routes p ON p.route=({prefix}::text || r.route)
                 WHERE r.id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))"
            )
            .select_as()
            .await
        })
        .await?;
    let mut map = rows
        .into_iter()
        .map(|r| (r.id, (r.title, r.warning)))
        .collect::<std::collections::BTreeMap<_, _>>();
    for i in items {
        if let Some((title, warning)) = map.remove(&i.revision_id) {
            i.title = title;
            if i.state == "scheduled" {
                i.revision_warning = warning;
            }
        }
    }
    Ok(())
}

#[derive(Serialize, schemars::JsonSchema, db::FromRow)]
pub(crate) struct PostStatus {
    content_id: String,
    revision_id: String,
    publish_at: String,
    time_zone: String,
    state: String,
}

/// Bounded by the visible page. Do not page the schedule queue or expose
/// other scheduled titles and diagnostics to the content inventory.
pub(crate) async fn post_statuses(
    actor: &Principal,
    site: Uuid,
    posts: &[crate::editorial::store::Summary],
) -> Result<std::collections::BTreeMap<String, PostStatus>> {
    authorize(actor, site).await?;
    accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
    let ids = serde_json::to_value(posts.iter().map(|row| &row.id).collect::<Vec<_>>())?;
    let site = site.to_string();
    let conn = db::connection("control")?;
    let rows:Vec<PostStatus>=db::query!(conn,r#"SELECT p.content_id::text AS content_id,p.revision_id::text AS revision_id,
        to_char(p.scheduled_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS publish_at,
        s.publication_zone AS time_zone,p.state
        FROM scheduled_posts p JOIN sites s ON s.id=p.site_id
        WHERE s.enabled AND p.site_id={site}::uuid AND p.state IN ('scheduled','attention','processing')
        AND p.content_id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))"#).select_as().await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.content_id.clone(), row))
        .collect())
}

async fn rows(
    conn: &db::Connection,
    site: &str,
    content: Option<&str>,
    schedule: Option<&str>,
    after: Option<&str>,
    period: Option<(&str, &str)>,
    attention_only: bool,
) -> Result<Vec<Schedule>> {
    let (month, zone) = period.unzip();
    db::query!(conn,r#"SELECT id::text AS schedule_id,content_id::text AS content_id,revision_id::text AS revision_id,
       ''::text AS title,local_time,time_zone,to_char(scheduled_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS publish_at,
       to_char(scheduled_at AT TIME ZONE {zone}::text,'YYYY-MM-DD"T"HH24:MI') AS calendar_time,
       state,error,public_url,NULL::text AS revision_warning,
       CASE WHEN state='scheduled' AND authority->>'connection' IS NOT NULL THEN authority::text END AS delegated_authority,
       CASE WHEN state='scheduled' AND authority->>'connection' IS NOT NULL THEN
           CASE WHEN deadline IS NULL OR deadline<=statement_timestamp() THEN 'authority_unavailable'
                WHEN deadline<=scheduled_at AND renewable THEN 'renewal_needed'
                WHEN deadline<=scheduled_at THEN 'grant_expires_before_publication' END
       END AS connection_warning
       FROM scheduled_posts q
       LEFT JOIN LATERAL (
           SELECT COALESCE(g.grant_expires_at,g.expires_at) AS deadline,g.renewable
           FROM oauth_connections g
           WHERE g.id=(q.authority->>'connection')::uuid AND g.token_digest IS NOT NULL
       ) grant_status ON TRUE
       WHERE site_id={site}::uuid
       AND (NOT {attention_only} OR state='attention')
       AND ({month}::text IS NULL OR to_char(scheduled_at AT TIME ZONE {zone}::text,'YYYY-MM')={month}::text)
       AND ({content}::uuid IS NULL OR content_id={content}::uuid)
       AND (CASE WHEN {schedule}::uuid IS NULL THEN state IN ('scheduled','attention','processing') ELSE id={schedule}::uuid END)
       AND ({after}::uuid IS NULL OR (scheduled_at,id)>(SELECT scheduled_at,id FROM scheduled_posts WHERE site_id={site}::uuid AND id={after}::uuid))
       ORDER BY scheduled_at,id LIMIT 26"#).select_as().await
}
// A valid renewal window alone does not imply the user is still a
// publisher. Check each distinct delegated authority on the visible page
// once, using the same account, binding and permission rules as the runner.
async fn inspect_connections(site: Uuid, items: &mut [Schedule]) -> Result<()> {
    let mut checked = std::collections::BTreeMap::new();
    for item in items {
        let Some(encoded) = item.delegated_authority.take() else {
            continue;
        };
        if item.connection_warning.as_deref() == Some("authority_unavailable") {
            continue;
        }
        let status = if let Some(previous) = checked.get(&encoded) {
            *previous
        } else {
            let authority: ScheduledAuthority = serde_json::from_str(&encoded)?;
            let status = match authority.resolve(site).await {
                Ok(_) => None,
                Err(e) if matches!(e.status().as_u16(), 401 | 403 | 404 | 410) => {
                    Some("authority_unavailable")
                }
                Err(_) => Some("check_unavailable"),
            };
            checked.insert(encoded, status);
            status
        };
        if let Some(code) = status {
            item.connection_warning = Some(code.to_owned());
        }
    }
    Ok(())
}

/// Minimal link and preflight for an observed schedule. Use the real list
/// authorization and warnings even when called from a Control inventory row.
#[derive(Serialize, JsonSchema)]
pub(crate) struct NextSchedule {
    schedule_id: String,
    content_id: String,
    revision_warning: Option<String>,
    connection_warning: Option<String>,
}

/// A single preflight link, even when the first risky post is not next.
#[derive(Serialize, JsonSchema)]
pub(crate) struct Warning {
    pub(crate) publish_at: String,
    #[serde(flatten)]
    item: NextSchedule,
}

impl From<&Schedule> for NextSchedule {
    fn from(item: &Schedule) -> Self {
        Self {
            schedule_id: item.schedule_id.clone(),
            content_id: item.content_id.clone(),
            revision_warning: item.revision_warning.clone(),
            connection_warning: item.connection_warning.clone(),
        }
    }
}

#[derive(Default)]
pub(crate) struct QueueReview {
    pub(crate) next: Option<NextSchedule>,
    pub(crate) warnings: usize,
    pub(crate) first_warning: Option<Warning>,
    pub(crate) uncertain: bool,
}

/// Ordinary observations inspect only the expected next UUID. The explicit
/// daily view follows the same authorized schedule pages as an editor. Never
/// report an all-clear when the observed queue changed while being read.
pub(crate) async fn review_queue(
    actor: &Principal,
    site: Uuid,
    schedule_id: &str,
    publish_at: &str,
    expected_count: Option<i64>,
) -> Result<Option<QueueReview>> {
    let mut review = QueueReview::default();
    let mut after = None;
    let mut count = 0;
    loop {
        let page = List {
            schedule_id: expected_count.is_none().then(|| schedule_id.to_owned()),
            content_id: None,
            after,
            attention_only: None,
            month: None,
        }
        .handle(actor, site)
        .await?;
        for item in page.items.iter().filter(|s| s.state == "scheduled") {
            if count == 0 {
                if item.schedule_id != schedule_id || item.publish_at != publish_at {
                    return Ok(None);
                }
                review.next = Some(item.into());
            }
            count += 1;
            if expected_count.is_some_and(|expected| count > expected) {
                return Ok(None);
            }
            if item.revision_warning.is_some() || item.connection_warning.is_some() {
                review.warnings += 1;
                review.uncertain |= item.connection_warning.as_deref() == Some("check_unavailable");
                review.first_warning.get_or_insert_with(|| Warning {
                    publish_at: item.publish_at.clone(),
                    item: item.into(),
                });
            }
        }
        let Some(cursor) = page.next else { break };
        after = Some(cursor);
    }
    Ok((count == expected_count.unwrap_or(1)).then_some(review))
}

// PostgreSQL owns both month membership and wall time. Browser tzdata may
// differ or omit an alias that the operator can select on this installation.
async fn calendar(actor: &Principal, site: Uuid, input: Value) -> Result<Value> {
    let list: List = serde_json::from_value(input).map_err(|_| invalid("invalid_schedule"))?;
    let (page, month) = list.read(actor, site, true).await?;
    let items = page
        .items
        .into_iter()
        .map(|row| {
            json!({
                "schedule_id":row.schedule_id, "content_id":row.content_id,
                "revision_id":row.revision_id, "title":row.title, "state":row.state,
                "publish_at":row.publish_at, "calendar_time":row.calendar_time,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"month":month,"time_zone":page.time_zone,"items":items,"next":page.next}))
}

impl List {
    async fn handle(self, actor: &Principal, site: Uuid) -> Result<Page> {
        Ok(self.read(actor, site, false).await?.0)
    }

    async fn read(
        mut self,
        actor: &Principal,
        site: Uuid,
        calendar: bool,
    ) -> Result<(Page, Option<String>)> {
        authorize(actor, site).await?;
        accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
        let conn = db::connection("control")?;
        let key = site.to_string();
        let time_zone = publication_zone(&conn, &key).await?;
        if calendar && self.month.is_none() {
            self.month = Some(
                db::query!(
                    conn,
                    "SELECT to_char(statement_timestamp() AT TIME ZONE {time_zone}::text,'YYYY-MM')"
                )
                .scalar::<String>()
                .await?
                .ok_or_else(|| invalid("invalid_schedule_time"))?,
            );
        }
        if let Some(month) = &self.month
            && !(month.len() == 7
                && month.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                && month.as_bytes()[4] == b'-'
                && month[5..]
                    .parse::<u8>()
                    .is_ok_and(|n| (1..=12).contains(&n))
                && month.as_bytes()[5..].iter().all(u8::is_ascii_digit))
        {
            return Err(invalid("invalid_schedule_time"));
        }
        let mut items = rows(
            &conn,
            &key,
            self.content_id.as_deref().map(id).transpose()?.as_deref(),
            self.schedule_id.as_deref().map(id).transpose()?.as_deref(),
            self.after.as_deref().map(id).transpose()?.as_deref(),
            self.month.as_deref().map(|m| (m, time_zone.as_str())),
            self.attention_only.unwrap_or(false),
        )
        .await?;
        let next = if items.len() > 25 {
            items.pop();
            items.last().map(|s| s.schedule_id.clone())
        } else {
            None
        };
        inspect_connections(site, &mut items).await?;
        inspect_revisions(actor, site, &mut items, true).await?;
        Ok((
            Page {
                time_zone,
                items,
                next,
            },
            self.month,
        ))
    }
}

#[derive(Serialize)]
enum Command {
    Zone(SetZone),
    Save(Save),
    Cancel(Cancel),
    Now(PublishNow),
}
macro_rules! mutation {
    ($ty:ident,$kind:ident,$output:ident) => {
        impl $ty {
            async fn handle(self, actor: &Principal, site: Uuid) -> Result<$output> {
                let key = id(&self.operation_id)?;
                let result = Command::$kind(self).write(actor, site, key).await?;
                Ok(serde_json::from_value(result)?)
            }
        }
    };
}
mutation!(SetZone, Zone, Zone);
mutation!(Save, Save, Schedule);
mutation!(Cancel, Cancel, Schedule);
mutation!(PublishNow, Now, Schedule);

async fn one(conn: &db::Connection, key: &str, item: &str) -> Result<Schedule> {
    rows(conn, key, None, Some(item), None, None, false)
        .await?
        .pop()
        .ok_or_else(conflict)
}

// Distinguish a first draft from an already withdrawn post. Publishing
// manually and subsequently withdrawing it must not resurrect it on a timer.
async fn publication_baseline(
    actor: &Principal,
    site: Uuid,
    content: &str,
    revision: &str,
) -> Result<String> {
    accounts::read_site(actor, site, SiteCapability::PublishContent, async |conn| {
        db::query!(
            conn,
            "SELECT COALESCE(p.active_revision::text,
                CASE WHEN p.first_published_at IS NULL THEN 'draft' ELSE 'withdrawn' END)
            FROM editorial_content e
            LEFT JOIN publication_content p ON p.content_id=e.id
            WHERE NOT e.trashed AND e.kind='post' AND e.id={content}::uuid AND e.head_revision={revision}::uuid
            AND p.active_revision IS DISTINCT FROM {revision}::uuid
            AND (p.dirty IS NOT TRUE OR p.intended_revision={revision}::uuid)"
        )
        .scalar::<String>()
        .await
    })
    .await?
    .ok_or_else(conflict)
}

fn bad_time() -> Error {
    invalid("invalid_schedule_time")
}
fn local_minute(local: &str) -> Result<()> {
    use laravel::time::civil::DateTime;
    const FORMAT: &str = "%Y-%m-%dT%H:%M";
    if local.len() != 16
        || DateTime::strptime(FORMAT, local)
            .map_err(|_| bad_time())?
            .strftime(FORMAT)
            .to_string()
            != local
        || local.starts_with("0000")
    {
        return Err(bad_time());
    }
    Ok(())
}
async fn cancel(conn: &db::Connection, key: &str, content: &str, item: &str) -> Result<()> {
    db::query!(
        conn,
        "UPDATE scheduled_posts SET state='cancelled',next_check=NULL
      WHERE id={item}::uuid AND site_id={key}::uuid AND content_id={content}::uuid
      AND state IN ('scheduled','attention') RETURNING true"
    )
    .scalar::<bool>()
    .await?
    .ok_or_else(conflict)?;
    Ok(())
}
/// Called only with the site writer gate held. New and rescheduled posts
/// take the same gate through the commit of their Control queue entry.
pub(crate) async fn pending(site: Uuid, content: &str) -> Result<bool> {
    let key = site.to_string();
    Ok(db::query!(
        db::connection("control")?,
        "SELECT EXISTS(SELECT 1 FROM scheduled_posts
        WHERE site_id={key}::uuid AND content_id={content}::uuid
        AND state IN ('scheduled','attention','processing'))"
    )
    .scalar::<bool>()
    .await?
        == Some(true))
}

// Keep disabled jobs out of the indexed due queue without losing their
// original deadlines, actor, attempts or publication settlement evidence.
pub(crate) async fn suspend(tx: &mut db::Transaction<'_>, site: &str) -> Result<()> {
    db::query!(
        tx,
        "UPDATE scheduled_posts SET next_check='infinity'
        WHERE site_id={site}::uuid AND state IN ('scheduled','processing')"
    )
    .statement()
    .await?;
    Ok(())
}
pub(crate) async fn resume(tx: &mut db::Transaction<'_>, site: &str) -> Result<()> {
    // Never start an overdue publication. An interrupted attempt which may
    // already have switched its pointer must be settled, never issued again.
    db::query!(tx,"UPDATE scheduled_posts SET
        state=CASE WHEN state='scheduled' AND scheduled_at>statement_timestamp() THEN 'scheduled'
                   WHEN state='processing' AND conditions IS NOT NULL THEN 'processing' ELSE 'attention' END,
        next_check=CASE WHEN state='scheduled' AND scheduled_at>statement_timestamp() THEN scheduled_at
                        WHEN state='processing' AND conditions IS NOT NULL THEN statement_timestamp() ELSE NULL END,
        error=CASE WHEN state='scheduled' AND scheduled_at>statement_timestamp() THEN NULL
                   ELSE COALESCE(error,'site_disabled') END
        WHERE site_id={site}::uuid AND state IN ('scheduled','processing')").statement().await?;
    Ok(())
}

impl Command {
    async fn write(&self, actor: &Principal, site: Uuid, op: String) -> Result<Value> {
        authorize(actor, site).await?;
        if matches!(self, Self::Save(_)) {
            return accounts::site_connection(site)
                .await?
                .transaction(async |_, _| {
                    authorize(actor, site).await?;
                    self.write_control(actor, site, op).await
                })
                .await;
        }
        self.write_control(actor, site, op).await
    }
    async fn write_control(&self, actor: &Principal, site: Uuid, op: String) -> Result<Value> {
        let key = site.to_string();
        let caller = accounts::site_actor_key(actor);
        let digest = crate::digest::bytes(&serde_json::to_vec(self)?);
        let (result,claimed)=Data::registered(Scope::Control).await?.transaction(async |conn,_|{
            #[derive(db::FromRow)] struct Receipt{request_digest:String,result:Value}
            let prior:Option<Receipt>=db::query!(conn,"SELECT request_digest,result FROM schedule_receipts
                WHERE site_id={key}::uuid AND actor_key={caller} AND operation_id={op}::uuid").select_one_as().await?;
            if let Some(prior)=prior{
                if prior.request_digest!=digest{return Err(conflict())}
                return Ok((prior.result,false))
            }
            let result=self.change(conn,actor,site,&key).await?;
            db::query!(conn,"INSERT INTO schedule_receipts(site_id,actor_key,operation_id,request_digest,result)
                VALUES({key}::uuid,{caller},{op}::uuid,{digest},{result}::jsonb)").statement().await?;
            Ok((result,true))
        }).await?;
        if let Self::Now(v) = self {
            let item = id(&v.expected_schedule)?;
            if claimed {
                runner::execute(&item).await?;
            }
            return Ok(serde_json::to_value(
                one(&db::connection("control")?, &key, &item).await?,
            )?);
        }
        Ok(result)
    }
    async fn change(
        &self,
        conn: &db::Connection,
        actor: &Principal,
        site: Uuid,
        key: &str,
    ) -> Result<Value> {
        let current = publication_zone(conn, key).await?;
        let authority = serde_json::to_value(ScheduledAuthority::of(actor))?;
        let attempt = Uuid::new_v4().to_string();
        let item = match self {
            Self::Zone(v) => {
                if current != v.expected_zone {
                    return Err(conflict());
                }
                let tz = &v.time_zone;
                db::query!(conn,"UPDATE sites SET publication_zone={tz} WHERE id={key}::uuid
                    AND EXISTS(SELECT 1 FROM pg_timezone_names WHERE name={tz} AND name NOT LIKE 'posix/%' AND name NOT LIKE 'right/%')
                    RETURNING true").scalar::<bool>().await?.ok_or_else(bad_time)?;
                return Ok(json!({"time_zone":tz}));
            }
            Self::Save(v) => {
                if current != v.time_zone {
                    return Err(conflict());
                }
                let content = id(&v.content_id)?;
                let revision = id(&v.revision_id)?;
                let local = &v.local_time;
                local_minute(local)?;
                let baseline = publication_baseline(actor, site, &content, &revision).await?;
                if let Some(old) = &v.expected_schedule {
                    cancel(conn, key, &content, &id(old)?).await?;
                }
                let item = Uuid::new_v4().to_string();
                let inserted=db::query!(conn,"WITH t AS (SELECT {local}::text::timestamp AT TIME ZONE {current} AS instant)
                    INSERT INTO scheduled_posts(id,site_id,content_id,revision_id,scheduled_at,local_time,time_zone,authority,attempt_id,data_epoch,publication_baseline,state,next_check)
                    SELECT {item}::uuid,s.id,{content}::uuid,{revision}::uuid,t.instant,{local},{current},{authority}::jsonb,{attempt}::uuid,s.data_epoch,{baseline},'scheduled',t.instant
                    FROM sites s CROSS JOIN t WHERE s.id={key}::uuid AND t.instant>clock_timestamp()
                    AND t.instant AT TIME ZONE {current}={local}::text::timestamp
                    ON CONFLICT DO NOTHING RETURNING true").scalar::<bool>().await?;
                if inserted.is_none() {
                    if rows(conn, key, Some(&content), None, None, None, false)
                        .await?
                        .is_empty()
                    {
                        return Err(bad_time());
                    }
                    return Err(conflict());
                }
                item
            }
            Self::Cancel(v) => {
                let item = id(&v.expected_schedule)?;
                cancel(conn, key, &id(&v.content_id)?, &item).await?;
                item
            }
            Self::Now(v) => {
                let item = id(&v.expected_schedule)?;
                let content = id(&v.content_id)?;
                db::query!(conn,"UPDATE scheduled_posts SET state='processing',next_check=clock_timestamp()+interval '60 seconds',
                    authority={authority}::jsonb,attempt_id={attempt}::uuid,conditions=NULL,error=NULL
                    WHERE id={item}::uuid AND site_id={key}::uuid AND content_id={content}::uuid AND state IN ('scheduled','attention')
                    RETURNING true").scalar::<bool>().await?.ok_or_else(conflict)?;
                item
            }
        };
        let mut result = one(conn, key, &item).await?;
        if matches!(self, Self::Save(_)) {
            inspect_revisions(actor, site, std::slice::from_mut(&mut result), false).await?;
        }
        Ok(serde_json::to_value(result)?)
    }
}
