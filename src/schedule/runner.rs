// SPDX-License-Identifier: MPL-2.0
use super::*;
use laravel::time::ToSpan;

/// A serving process checks a single indexed queue. Missed leases are retried
/// under the original publication operation, including its exact conditions.
pub(crate) fn start() {
    std::mem::drop(laravel::task::spawn(async {
        loop {
            match tick().await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => eprintln!("AChrix: schedule check failed, retrying"),
            }
            laravel::task::sleep(5.seconds()).await;
        }
    }));
}

async fn tick() -> Result<bool> {
    let conn = db::connection("control")?;
    // Keep the idle path to one index probe. Check installation ownership
    // and schema readiness before the first write to a nonempty queue.
    if conn
        .query("SELECT EXISTS(SELECT 1 FROM scheduled_posts WHERE next_check <= statement_timestamp())")
        .scalar::<bool>()
        .await?
        != Some(true)
    {
        return Ok(false);
    }
    Data::registered(Scope::Control).await?;
    let next=conn.query("WITH due AS (SELECT id FROM scheduled_posts WHERE next_check<=statement_timestamp()
        ORDER BY next_check,id FOR UPDATE SKIP LOCKED LIMIT 1)
        UPDATE scheduled_posts s SET state='processing',next_check=clock_timestamp()+interval '60 seconds'
        FROM due WHERE s.id=due.id RETURNING s.id::text").scalar::<String>().await?;
    let Some(item) = next else { return Ok(false) };
    execute(&item).await?;
    Ok(true)
}

#[derive(db::FromRow)]
struct Job {
    site: String,
    content: String,
    revision: String,
    attempt: String,
    authority: Value,
    conditions: Option<Value>,
    data_epoch: i64,
    settlement_error: Option<String>,
    publication_baseline: String,
}
pub(super) async fn execute(item: &str) -> Result<()> {
    let conn = db::connection("control")?;
    let Some(site) = db::query!(
        conn,
        "SELECT site_id::text FROM scheduled_posts WHERE id={item}::uuid AND state='processing'"
    )
    .scalar::<String>()
    .await?
    else {
        return Ok(());
    };
    // Re-read the attempt under the site lease. A claim made just before
    // suspension may now be held for review or eligible for settlement only.
    let _site_lease = crate::lifecycle::site_operation_lease(parse_id(&site)?).await?;
    let Some(job)=db::query!(conn,"SELECT j.site_id::text AS site,j.content_id::text AS content,j.revision_id::text AS revision,
            j.attempt_id::text AS attempt,j.authority,j.conditions,j.publication_baseline,j.data_epoch,j.error AS settlement_error
            FROM scheduled_posts j JOIN sites s ON s.id=j.site_id WHERE j.id={item}::uuid AND j.state='processing' AND s.enabled AND j.site_id={site}::uuid")
        .select_one_as::<Job>().await? else{return Ok(())};
    let attempt = &job.attempt;
    // A held attempt may only settle an existing effect. Keep the original
    // reason if no publication was confirmed, even with a valid grant.
    let (error, url) = if let Some(reason) = job.settlement_error.as_deref() {
        (Some(reason), None)
    } else {
        match job.publish(&conn, item).await {
            Ok(applied) if applied.state == "confirmed" => (None, applied.public_url),
            Ok(applied) if applied.state == "prepared" => return Ok(()),
            Ok(applied) => (
                Some(match applied.rejection {
                    Some(store::Rejection::RouteAlreadyOwned) => "route_already_owned",
                    None => "publication_conflict",
                }),
                None,
            ),
            Err(error) => match error.status().as_u16() {
                401 | 403 | 404 | 410 => (Some("authority_unavailable"), None),
                409 if error.to_string() == "site_placement_changed" => {
                    (Some("site_placement_changed"), None)
                }
                409 => (Some("schedule_conflict"), None),
                400 | 422 => (Some("invalid_publication"), None),
                _ => {
                    eprintln!("AChrix: retrying scheduled publication {item}");
                    return Ok(());
                }
            },
        }
    };
    // A failed authorization may follow a crash after the pointer switch.
    // Before making a job cancellable, settle the already admitted effect.
    // Never activate after an epoch change. Reconcile an existing attempt
    // on the currently admitted pool, even if the journal moved. Persist
    // this decision before looking up a temporarily unavailable site.
    let (error,url)=if error.is_some() && db::query!(conn,
        "UPDATE scheduled_posts SET error={error} WHERE id={item}::uuid AND attempt_id={attempt}::uuid
            AND state='processing' AND conditions IS NOT NULL RETURNING true")
        .scalar::<bool>().await?==Some(true) {
        let authority:ScheduledAuthority=serde_json::from_value(job.authority.clone())?;
        match store::settle_schedule(parse_id(&job.site)?,&authority.actor_key,attempt,&job.content,&job.revision).await?{
            Some(result) if result.state=="confirmed"=>(None,result.public_url),
            _=>(error,url)
        }
    }else{(error,url)};
    let state = if error.is_none() {
        "confirmed"
    } else {
        "attention"
    };
    db::query!(
        conn,
        "UPDATE scheduled_posts SET state={state},next_check=NULL,error={error},public_url={url}
        WHERE id={item}::uuid AND attempt_id={attempt}::uuid AND state='processing'"
    )
    .statement()
    .await?;
    Ok(())
}
impl Job {
    async fn publish(&self, conn: &db::Connection, item: &str) -> Result<store::Applied> {
        let key = &self.site;
        let epoch = self.data_epoch;
        if db::query!(
            conn,
            "SELECT enabled AND data_epoch={epoch} FROM sites WHERE id={key}::uuid"
        )
        .scalar::<bool>()
        .await?
            != Some(true)
        {
            return Err(laravel::abort_with(409, "site_placement_changed"));
        }
        let site = parse_id(&self.site)?;
        let authority: ScheduledAuthority = serde_json::from_value(self.authority.clone())?;
        let actor = authority.resolve(site).await?;
        let attempt = &self.attempt;
        let conditions = match &self.conditions {
            Some(c) => c.clone(),
            None => {
                let c = serde_json::to_value(
                    store::direct_review(&actor, site, &self.content, &self.revision).await?,
                )?;
                if publication_baseline(&actor, site, &self.content, &self.revision).await?
                    != self.publication_baseline
                {
                    return Err(conflict());
                }
                db::query!(conn,"UPDATE scheduled_posts SET conditions=COALESCE(conditions,{c}::jsonb)
                    WHERE id={item}::uuid AND state='processing' AND attempt_id={attempt}::uuid RETURNING conditions")
                    .scalar::<Value>().await?.ok_or_else(conflict)?
            }
        };
        store::publish_one(
            &actor,
            site,
            self.attempt.clone(),
            serde_json::from_value(conditions)?,
            Some(self.content.clone()),
            self.revision.clone(),
        )
        .await
    }
}
