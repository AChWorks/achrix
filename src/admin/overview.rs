// SPDX-License-Identifier: MPL-2.0
//! Selected-site summaries: only authorized domain projections, never host
//! tasks, analytics, private cross-site rows or full publication review data.
use crate::{
    accounts::{self, Principal, SiteCapability},
    editorial::store::{self as content, Inventory},
    publication::store::{self as publication, Pending},
};
use laravel::Result;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
pub(super) struct Overview {
    // Distinguish a permission-limited summary from an unavailable observation
    // and an authorized empty inventory. Omitted fields carry no private data.
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<Option<Inventory>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication: Option<Option<Publication>>,
}

#[derive(Serialize)]
struct Publication {
    status: &'static str,
    pending_count: i64,
    pending: Vec<Pending>,
    theme_pending: bool,
    settings_pending: bool,
    renderer_pending: bool,
    origin_pending: bool,
    active_theme_name: Option<String>,
    proposed_theme_name: String,
}

fn unavailable<T>(site: Uuid, operation: &str, result: Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!(
                "Overview observation failed: site={site} operation={operation} error={error}"
            );
            None
        }
    }
}

pub(super) async fn view(actor: &Principal, site: Uuid) -> Result<Overview> {
    let grants = actor.grants();
    let content = if grants.can_read() {
        accounts::authorize_site(actor, site, SiteCapability::ReadContent).await?;
        Some(unavailable(
            site,
            "inventory",
            content::inventory(actor, site).await,
        ))
    } else {
        None
    };
    let publication = if grants.administrator {
        accounts::authorize_site(actor, site, SiteCapability::Publish).await?;
        // Reuse the owning review's dependency and root observation; do not
        // independently reinterpret the publication state or transfer host data.
        let review = unavailable(
            site,
            "publication",
            publication::review(actor, site, None, 4).await,
        );
        Some(review.map(|r| {
            let status = if r.prepared_operation.is_some() {
                "recovery"
            } else if !r.pointer_matches {
                "unknown"
            } else if !r.serving_configured {
                "not_configured"
            } else if r.active_generation.is_some() {
                "confirmed"
            } else {
                "unpublished"
            };
            Publication {
                status,
                pending_count: r.pending_count,
                pending: r.pending.items,
                theme_pending: r.theme_pending,
                settings_pending: r.settings_pending,
                renderer_pending: r.renderer_pending,
                origin_pending: r.origin_pending,
                active_theme_name: r.active_generation.as_ref().map(|_| r.previous_theme_name),
                proposed_theme_name: r.proposed_theme_name,
            }
        }))
    } else {
        None
    };
    Ok(Overview {
        content,
        publication,
    })
}
