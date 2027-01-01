// SPDX-License-Identifier: MPL-2.0
//! Selected-site summaries: only authorized domain projections, never host
//! tasks, analytics, private cross-site rows or full publication review data.
use crate::{
    accounts::Principal,
    editorial::store::{self as content, Inventory},
    publication::store::{self as publication, Pending},
};
use laravel::Result;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Overview {
    // Distinguish a permission-limited summary from an unavailable observation
    // and an authorized empty inventory. Omitted fields carry no private data.
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<Option<Inventory>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication: Option<Option<Publication>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_schedules: Option<std::collections::BTreeMap<String, crate::schedule::PostStatus>>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Publication {
    status: &'static str,
    pending_count: i64,
    pending: Vec<Pending>,
    theme_pending: bool,
    settings_pending: bool,
    renderer_pending: bool,
    origin_pending: bool,
    active_builtin: bool,
    proposed_builtin: bool,
    active_theme_name: Option<String>,
    proposed_theme_name: String,
}

fn observation<T>(site: Uuid, operation: &str, result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if matches!(error.status().as_u16(), 401 | 403) => Err(error),
        Err(error) => {
            eprintln!(
                "Overview observation failed: site={site} operation={operation} error={error}"
            );
            Ok(None)
        }
    }
}

pub(super) async fn view(
    actor: &Principal,
    site: Uuid,
    mut page: laravel::inertia::Page,
) -> Result<laravel::inertia::Page> {
    let mut overview = projection(actor, site, true, actor.grants().administrator).await?;
    if let Some(schedules) = overview.post_schedules.take() {
        page = page.with("post_schedules", schedules);
    }
    Ok(page.with("overview", overview))
}
pub(super) async fn projection(
    actor: &Principal,
    site: Uuid,
    include_publication: bool,
    include_schedules: bool,
) -> Result<Overview> {
    let grants = actor.grants();
    let content = if grants.can_read() {
        Some(observation(
            site,
            "inventory",
            content::inventory(actor, site).await,
        )?)
    } else {
        None
    };
    let publication = if grants.administrator && include_publication {
        // Reuse the owning review's dependency and root observation; do not
        // independently reinterpret the publication state or transfer host data.
        let review = observation(
            site,
            "publication",
            publication::review(actor, site, None, 4, None).await,
        )?;
        Some(review.map(|r| {
            let status = if r.generation_status == "unpublished" && !r.serving_configured {
                "not_configured"
            } else {
                r.generation_status
            };
            Publication {
                status,
                pending_count: r.pending_count,
                pending: r.pending.items,
                theme_pending: r.theme_pending,
                settings_pending: r.settings_pending,
                renderer_pending: r.renderer_pending,
                origin_pending: r.origin_pending,
                active_builtin: r.active_generation.is_some() && r.active_theme.is_none(),
                proposed_builtin: r.intended_theme.is_none(),
                active_theme_name: r.active_generation.as_ref().map(|_| r.previous_theme_name),
                proposed_theme_name: r.proposed_theme_name,
            }
        }))
    } else {
        None
    };
    let post_schedules = if include_schedules
        && let Some(Some(inventory)) = &content
        && inventory
            .recent
            .iter()
            .any(|row| row.kind == content::Kind::Post.as_str())
    {
        observation(
            site,
            "recent schedules",
            crate::schedule::post_statuses(actor, site, &inventory.recent).await,
        )?
    } else {
        None
    };
    Ok(Overview {
        post_schedules,
        content,
        publication,
    })
}
