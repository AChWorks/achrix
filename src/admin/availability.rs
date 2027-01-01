// SPDX-License-Identifier: MPL-2.0
//! Control owns availability independently of tenant data and placement.
//! A durable intermediate state keeps ordinary admission closed while the
//! public adapter is switched. Either side of a lost response is retryable.
use crate::{
    accounts::{self, Principal, SiteCapability, oauth},
    config::topology::{Scope, Topology, parse_id},
    lifecycle,
    publication::tree::Tree,
    sites::{catalog, data::Data, private_root},
};
use laravel::{
    Result, db,
    http::{Request, Response},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Listing {
    sites: Vec<Status>,
}
#[derive(Serialize, JsonSchema)]
struct Status {
    site_id: String,
    public_url: String,
    management_url: String,
    enabled: bool,
    /// If set, resume this exact direction before starting another change.
    pending_enabled: Option<bool>,
}
impl Status {
    fn of(site: catalog::Site) -> Result<Self> {
        Ok(Self {
            public_url: site.public_binding()?.address(),
            management_url: site.management_binding()?.address(),
            site_id: site.id,
            enabled: site.enabled,
            pending_enabled: site.availability_pending,
        })
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    /// Site UUID from site_availability_list, including disabled sites.
    site_id: String,
    /// True to reactivate, false to disable. Match pending_enabled if present.
    enabled: bool,
}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Plan {
    site: Status,
    enabled: bool,
    /// The standard adapter returns 503 while disabled. External caches are independent.
    publication_configured: bool,
    /// Posts due during suspension require review. Future schedules are retained.
    scheduled_posts: i64,
    review_digest: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Apply {
    /// Exact site UUID from the reviewed plan.
    site_id: String,
    /// Reviewed target state from the plan's top-level enabled field.
    enabled: bool,
    /// Exact digest from site_availability_review. Retry the same request on uncertainty.
    review_digest: String,
    /// Set true after reviewing delivery and scheduled post impact.
    confirm: bool,
}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Receipt {
    site_id: String,
    enabled: bool,
    replayed: bool,
}

async fn authorize(actor: &Principal) -> Result<()> {
    accounts::authorize_management(actor, Scope::Control).await?;
    oauth::owner_permission(actor, SiteCapability::ManageAvailability).await
}
fn conflict() -> laravel::Error {
    laravel::abort(409)
}
fn id(key: &str) -> Result<Uuid> {
    parse_id(key).map_err(|_| laravel::abort(422))
}

impl List {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Listing> {
        authorize(actor).await?;
        Ok(Listing {
            sites: catalog::inventory(actor)
                .await?
                .into_iter()
                .map(Status::of)
                .collect::<Result<_>>()?,
        })
    }
}
#[derive(db::FromRow)]
struct State {
    revision: String,
    receipt: Option<String>,
    paused_root: Option<String>,
    scheduled: i64,
    epoch: i64,
}
struct Observation {
    plan: Plan,
    state: State,
    tree: Option<Tree>,
    root: String,
}
async fn observe(site: Uuid, enabled: bool) -> Result<Observation> {
    let cfg = laravel::config();
    let topology = cfg.section::<Topology>();
    let key = site.to_string();
    let row = catalog::find(&key)
        .await?
        .ok_or_else(|| laravel::abort(404))?;
    let preview = row.preview_origin.clone();
    let status = Status::of(row)?;
    let state: State = db::query!(
        db::connection("control")?,
        "SELECT availability_revision::text AS revision,availability_receipt AS receipt,paused_root,data_epoch AS epoch,
        (SELECT count(*) FROM scheduled_posts WHERE site_id={key}::uuid AND state IN ('scheduled','processing')) AS scheduled
        FROM sites WHERE id={key}::uuid"
    ).select_one_as().await?.ok_or_else(conflict)?;
    let tree = private_root::verify_publication(topology, site)?
        .map(Tree::open)
        .transpose()?;
    let root = match &tree {
        None => "unconfigured".to_owned(),
        Some(tree) => tree
            .active()?
            .map_or_else(|| "unpublished".to_owned(), |v| v.to_string()),
    };
    let digest = crate::digest::bytes(&serde_json::to_vec(&(
        topology.identity(Scope::Control),
        &key,
        &status.public_url,
        &status.management_url,
        preview,
        state.epoch,
        state.scheduled,
        &state.revision,
        &root,
        enabled,
    ))?);
    Ok(Observation {
        plan: Plan {
            site: status,
            enabled,
            publication_configured: tree.is_some(),
            scheduled_posts: state.scheduled,
            review_digest: digest,
        },
        state,
        tree,
        root,
    })
}
impl Observation {
    fn check(&self) -> Result<()> {
        let status = &self.plan.site;
        if !self.can_change()
            || self
                .state
                .paused_root
                .as_ref()
                .is_some_and(|r| r != &self.root)
        {
            return Err(conflict());
        }
        if let Some(tree) = &self.tree {
            tree.check_availability(status.enabled, status.pending_enabled)?;
        }
        Ok(())
    }
    fn can_change(&self) -> bool {
        let site = &self.plan.site;
        site.pending_enabled
            .map_or(site.enabled != self.plan.enabled, |pending| {
                pending == self.plan.enabled
            })
    }
}
impl Review {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Plan> {
        authorize(actor).await?;
        let observed = observe(id(&self.site_id)?, self.enabled).await?;
        observed.check()?;
        Ok(observed.plan)
    }
}

impl Apply {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Receipt> {
        authorize(actor).await?;
        if !self.confirm {
            return Err(laravel::abort(422));
        }
        let site = id(&self.site_id)?;
        let key = site.to_string();
        let enabled = self.enabled;
        let digest = &self.review_digest;
        let control = Data::registered(Scope::Control).await?;
        // The site lease excludes publication, placement and admitted site
        // operations through both commits. Never wait for a busy site while
        // holding the Control mutation gate.
        let reservation = control
            .transaction(async |_, tx| {
                authorize(actor).await?;
                // Concurrent readers must not hide a superseded review. Under a
                // shared lease we can reject stale input but never admit a write.
                let busy = |_| laravel::abort_with(503, "site_maintenance_active");
                let (lease, exclusive) = match lifecycle::site_lease(site, true) {
                    Ok(lease) => (lease, true),
                    Err(_) => (lifecycle::site_lease(site, false).map_err(busy)?, false),
                };
                catalog::ensure_no_pending_move(site).await?;
                let observed = observe(site, enabled).await?;
                let current = &observed.plan.site;
                let replay = current.pending_enabled.is_none()
                    && current.enabled == enabled
                    && observed.state.receipt.as_ref() == Some(digest);
                if !replay && observed.plan.review_digest != *digest {
                    return Err(conflict());
                }
                if !exclusive {
                    return Err(laravel::abort_with(503, "site_maintenance_active"));
                }
                if replay {
                    if let Some(tree) = &observed.tree {
                        tree.check_availability(enabled, None)?;
                    }
                    return Ok(None);
                }
                observed.check()?;
                if current.pending_enabled.is_none() {
                    let root = &observed.root;
                    db::query!(
                        tx,
                        "UPDATE sites SET enabled=false,availability_pending={enabled},
                    paused_root={root} WHERE id={key}::uuid"
                    )
                    .statement()
                    .await?;
                    crate::schedule::suspend(tx, &key).await?;
                }
                Ok(Some(lease))
            })
            .await?;
        let Some(lease) = reservation else {
            return Ok(Receipt {
                site_id: key,
                enabled,
                replayed: true,
            });
        };
        control
            .transaction(async |_, tx| {
                authorize(actor).await?;
                let observed = observe(site, enabled).await?;
                observed.check()?;
                if observed.plan.site.pending_enabled != Some(enabled)
                    || observed.plan.review_digest != *digest
                {
                    return Err(conflict());
                }
                if let Some(tree) = observed.tree {
                    let retained = lease.clone();
                    laravel::task::spawn_blocking(move || {
                        let _lease = retained;
                        tree.set_enabled(enabled)
                    })
                    .await??;
                }
                if enabled {
                    crate::schedule::resume(tx, &key).await?;
                }
                db::query!(
                    tx,
                    "UPDATE sites SET enabled={enabled},availability_revision=gen_random_uuid(),
                    availability_pending=NULL,availability_receipt={digest},
                    paused_root=CASE WHEN {enabled} THEN NULL ELSE paused_root END
                    WHERE id={key}::uuid"
                )
                .statement()
                .await?;
                Ok(())
            })
            .await?;
        Ok(Receipt {
            site_id: key,
            enabled,
            replayed: false,
        })
    }
}

pub(super) async fn post(actor: &Principal, action: &str, request: &Request) -> Result<Response> {
    use super::{editorial::payload, inventory::private};
    Ok(match action {
        "site-availability-review" => {
            private(payload::<Review>(request).await?.run_owner(actor).await?)
        }
        "site-availability-apply" => {
            private(payload::<Apply>(request).await?.run_owner(actor).await?)
        }
        _ => return Err(laravel::abort(404)),
    })
}
