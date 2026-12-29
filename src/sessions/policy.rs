// SPDX-License-Identifier: MPL-2.0
use crate::{accounts::Principal, config::topology::Scope};
use laravel::{Error, Result, db};

#[derive(db::FromRow)]
struct SitePolicy {
    session_idle_minutes: Option<i32>,
    enabled: bool,
}

fn missing() -> Error {
    Error::msg("Interactive session policy is missing")
}

/// Capture only the selected site's explicit policy, not the source
/// installation default or any interactive session payload.
pub(crate) async fn captured_override(site: uuid::Uuid) -> Result<Option<i32>> {
    let id = site.to_string();
    let policy: SitePolicy = db::query!(
        db::connection("control")?,
        "SELECT session_idle_minutes, enabled FROM sites WHERE id={id}::uuid"
    )
    .select_one_as()
    .await?
    .ok_or_else(missing)?;
    Ok(policy.session_idle_minutes)
}

pub async fn effective_idle_minutes(scope: Scope) -> Result<i32> {
    let connection = db::connection("control")?;
    match scope {
        Scope::Control => connection
            .query("SELECT idle_minutes FROM interactive_session_defaults WHERE singleton")
            .scalar()
            .await?
            .ok_or_else(missing),
        Scope::Site(id) => {
            let id = id.to_string();
            db::query!(connection, "SELECT COALESCE(s.session_idle_minutes,d.idle_minutes) FROM sites s CROSS JOIN interactive_session_defaults d WHERE s.id={id}::uuid AND s.enabled AND d.singleton").scalar().await?.ok_or_else(|| laravel::abort(404))
        }
    }
}

// Store writes and policy changes coordinate on the same Control policy
// rows. Ordinary requests share the policy locks; no global request mutex.
pub(super) async fn locked_minutes(tx: &mut db::Transaction<'_>, scope: Scope) -> Result<i32> {
    // Lock only the site row when it has its own policy. A default
    // change must not block renewal of unrelated overridden sessions.
    if let Scope::Site(id) = scope {
        let id = id.to_string();
        let policy: SitePolicy = db::query!(
            tx,
            "SELECT session_idle_minutes, enabled FROM sites WHERE id={id}::uuid FOR SHARE"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::abort(404))?;
        if !policy.enabled {
            return Err(laravel::abort(404));
        }
        if let Some(minutes) = policy.session_idle_minutes {
            return Ok(minutes);
        }
    }
    tx.query("SELECT idle_minutes FROM interactive_session_defaults WHERE singleton FOR SHARE")
        .scalar()
        .await?
        .ok_or_else(missing)
}

// Owning operation used by the verified management settings surface.
// None resets the Control default or removes a site's override. Site
// overrides govern installation-owned interactive sessions, not site data.
pub async fn set_idle_minutes(
    actor: &Principal,
    target: Scope,
    minutes: Option<i32>,
) -> Result<()> {
    if minutes.is_some_and(|m| m <= 0) {
        return Err(laravel::abort(422));
    }
    crate::accounts::authorize_settings(actor, target).await?;
    let _lease = match target {
        Scope::Site(site) => Some(crate::lifecycle::site_operation_lease(site).await?),
        Scope::Control => None,
    };
    let connection = db::connection("control")?;
    connection.transaction(async |tx| {
        tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE").scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        match target {
            Scope::Control => {
                let default: i32 = tx.query("SELECT idle_minutes FROM interactive_session_defaults WHERE singleton FOR UPDATE").scalar().await?.ok_or_else(missing)?;
                // Check current authority after acquiring the affected policy
                // boundary. The Control owner gate serializes policy changes.
                crate::accounts::authorize_settings(actor, target).await?;
                let minutes: i32 = match minutes {
                    Some(minutes) => db::query!(tx, "UPDATE interactive_session_defaults SET idle_minutes={minutes} WHERE singleton RETURNING idle_minutes").scalar().await?.ok_or_else(missing)?,
                    None => tx.query("UPDATE interactive_session_defaults SET idle_minutes=DEFAULT WHERE singleton RETURNING idle_minutes").scalar().await?.ok_or_else(missing)?,
                };
                if default == minutes { return Ok(()); }
                db::query!(tx, "UPDATE interactive_sessions SET expires_at=last_activity + make_interval(mins=>{minutes}) WHERE expires_at > statement_timestamp() AND (scope='control' OR scope IN (SELECT 'site:' || id::text FROM sites WHERE session_idle_minutes IS NULL))").update().await?;
                tx.query("DELETE FROM interactive_sessions WHERE expires_at <= statement_timestamp()").delete().await?;
            }
            Scope::Site(id) => {
                let id = id.to_string();
                let site: SitePolicy = db::query!(tx, "SELECT session_idle_minutes, enabled FROM sites WHERE id={id}::uuid FOR UPDATE").select_one_as().await?.ok_or_else(|| laravel::abort(404))?;
                if !site.enabled { return Err(laravel::abort(404)); }
                crate::accounts::authorize_settings(actor, target).await?;
                if site.session_idle_minutes == minutes { return Ok(()); }
                let scope = target.key();
                // Other settings mutations cannot change the default while
                // we own the Control gate. Overridden sites need not lock it.
                let effective = match minutes {
                    Some(minutes) => minutes,
                    None => tx.query("SELECT idle_minutes FROM interactive_session_defaults WHERE singleton").scalar().await?.ok_or_else(missing)?,
                };
                db::query!(tx, "UPDATE interactive_sessions SET expires_at=last_activity + make_interval(mins=>{effective}) WHERE scope={scope} AND expires_at > statement_timestamp()").update().await?;
                db::query!(tx, "DELETE FROM interactive_sessions WHERE scope={scope} AND expires_at <= statement_timestamp()").delete().await?;
                db::query!(tx, "UPDATE sites SET session_idle_minutes={minutes} WHERE id={id}::uuid").update().await?;
            }
        }
        Ok(())
    }).await
}

#[derive(db::FromRow, serde::Serialize, schemars::JsonSchema)]
pub struct IdlePolicy {
    pub default_minutes: i32,
    pub override_minutes: Option<i32>,
    pub effective_minutes: i32,
}

pub async fn idle_policy(actor: &Principal, target: Scope) -> Result<IdlePolicy> {
    crate::accounts::authorize_settings(actor, target).await?;
    let conn = db::connection("control")?;
    match target {
        Scope::Control => conn.query("SELECT idle_minutes AS default_minutes, NULL::integer AS override_minutes, idle_minutes AS effective_minutes FROM interactive_session_defaults WHERE singleton").select_one_as().await?.ok_or_else(missing),
        Scope::Site(id) => {
            let id = id.to_string();
            db::query!(conn, "SELECT d.idle_minutes AS default_minutes, s.session_idle_minutes AS override_minutes, COALESCE(s.session_idle_minutes,d.idle_minutes) AS effective_minutes FROM sites s CROSS JOIN interactive_session_defaults d WHERE s.id={id}::uuid AND s.enabled AND d.singleton").select_one_as().await?.ok_or_else(|| laravel::abort(404))
        }
    }
}
