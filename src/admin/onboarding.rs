// SPDX-License-Identifier: MPL-2.0
//! Control site creation. Only the locked native lifecycle command has access
//! to the physical owner roles. Both transports submit the same typed request.
use crate::{
    accounts::{self, Principal, SiteCapability, oauth},
    config::topology::{Scope, Topology, parse_id},
    sites::{binding::Binding, catalog},
};
use laravel::{
    Result,
    http::{Request, Response},
    process::Process,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Targets {
    targets: Vec<Target>,
}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Target {
    site_id: String,
    data_pool_id: String,
    data_placement: &'static str,
    media_pool_id: Option<String>,
    media_placement: &'static str,
    publication: bool,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    /// Host-prepared destination UUID from site_create_options.
    pub(crate) site_id: String,
    /// Full HTTP(S) public base URL without credentials, query or fragment.
    pub(crate) public_url: String,
    /// Full HTTP(S) management URL including its base path, such as /management.
    pub(crate) management_url: String,
    /// Dedicated HTTP(S) origin without a path for isolated Theme previews. Omit if unused.
    pub(crate) preview_url: Option<String>,
}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Review {
    input: Input,
    target: Target,
    review_digest: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Apply {
    /// Canonical input returned by site_create_review. Keep it unchanged on retry.
    input: Input,
    /// Digest from that review after checking the addresses and storage placement.
    review_digest: String,
}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Created {
    site_id: String,
    registered: bool,
}

pub(crate) use super::operations::restore_targets;

pub(crate) async fn authorize(actor: &Principal) -> Result<()> {
    accounts::authorize_management(actor, Scope::Control).await?;
    oauth::owner_permission(actor, SiteCapability::CreateSite).await
}

pub(crate) fn target(topology: &Topology, site: Uuid) -> Result<Target> {
    let slot = topology.site(site).map_err(|_| laravel::abort(404))?;
    if slot.reserved_for_restore {
        return Err(laravel::abort(404));
    }
    let data = topology.site_data_pool(site)?;
    let media = topology.proposed_media_pool(site)?;
    Ok(Target {
        site_id: site.to_string(),
        data_pool_id: data.to_string(),
        data_placement: topology.pool_placement(data)?.key(),
        media_pool_id: media.map(|id| id.to_string()),
        media_placement: match media {
            Some(id) => topology.media_pool(id)?.placement.key(),
            None => "private",
        },
        publication: slot.publication_root.is_some(),
    })
}
pub(crate) async fn options(actor: &Principal, _: Options) -> Result<Targets> {
    authorize(actor).await?;
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let used: std::collections::HashSet<_> =
        catalog::all().await?.into_iter().map(|s| s.id).collect();
    let reserved = super::operations::restore_targets()?;
    let mut targets = Vec::new();
    for site in topology.site_ids() {
        if !used.contains(&site.to_string())
            && !topology.site(site)?.reserved_for_restore
            && !reserved.contains(&site)
        {
            targets.push(target(topology, site)?);
        }
    }
    Ok(Targets { targets })
}

// Passed on the native child's standard input only. No bearer, cookies,
// password, user-selected executable, root path or database credentials.
#[derive(Deserialize, Serialize)]
pub(crate) struct Intent {
    pub(crate) input: Input,
    pub(crate) expected: Option<String>,
    pub(crate) topology_revision: String,
    account: i64,
    identity: (String, i64),
    connection: Option<String>,
}
impl Intent {
    pub(crate) async fn principal(&self, site: Uuid) -> Result<Principal> {
        let actor = match &self.connection {
            Some(id) => oauth::preview_principal(Scope::Control, site, id).await?,
            None => {
                accounts::preview_actor(
                    Scope::Control,
                    self.account,
                    &self.identity.0,
                    self.identity.1,
                )
                .await?
            }
        };
        if actor.account_id() != self.account || accounts::preview_identity(&actor) != self.identity
        {
            return Err(laravel::abort(403));
        }
        authorize(&actor).await?;
        Ok(actor)
    }
}
#[derive(Deserialize, Serialize)]
pub(crate) struct Outcome {
    pub(crate) status: u16,
    pub(crate) digest: Option<String>,
}

async fn submit(actor: &Principal, input: Input, expected: Option<String>) -> Result<Review> {
    authorize(actor).await?;
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let site = parse_id(&input.site_id).map_err(|_| laravel::abort(422))?;
    let target = target(topology, site)?;
    if super::operations::restore_targets()?.contains(&site) {
        return Err(laravel::abort(404));
    }
    let parse = |address: &str| Binding::parse(address).map_err(|_| laravel::abort(422));
    let public = parse(&input.public_url)?;
    let management = parse(&input.management_url)?;
    let preview = input.preview_url.as_deref().map(parse).transpose()?;
    if preview.as_ref().is_some_and(|b| b.base_path() != "/") {
        return Err(laravel::abort(422));
    }
    let intent = Intent {
        input: Input {
            site_id: site.to_string(),
            public_url: public.address(),
            management_url: management.address(),
            preview_url: preview.map(|v| v.address()),
        },
        topology_revision: topology.revision().to_owned(),
        account: actor.account_id(),
        connection: oauth::connection_id(actor).map(str::to_owned),
        identity: accounts::preview_identity(actor),
        expected,
    };
    let unavailable = || laravel::abort_with(503, "site_enrollment_unconfirmed");
    let exe = std::env::current_exe().map_err(|_| unavailable())?;
    let result = Process::new([exe.into_os_string(), "achrix:control-site".into()])
        .input(serde_json::to_vec(&intent)?)
        .forever()
        .run()
        .await
        .map_err(|_| unavailable())?;
    if result.failed() {
        eprintln!(
            "Control enrollment not confirmed: site={site} exit={:?}",
            result.exit_code()
        );
        return Err(unavailable());
    }
    let outcome: Outcome =
        serde_json::from_slice(result.output_bytes()).map_err(|_| unavailable())?;
    match outcome.status {
        200 => Ok(Review {
            input: intent.input,
            target,
            review_digest: outcome.digest.ok_or_else(unavailable)?,
        }),
        401 | 403 | 410 => Err(laravel::abort(403)),
        409 => Err(laravel::abort(409)),
        _ => Err(unavailable()),
    }
}
pub(crate) async fn review(actor: &Principal, q: Input) -> Result<Review> {
    submit(actor, q, None).await
}
pub(crate) async fn create(actor: &Principal, q: Apply) -> Result<Created> {
    let checked = submit(actor, q.input, Some(q.review_digest)).await?;
    Ok(Created {
        site_id: checked.input.site_id,
        registered: true,
    })
}
pub(super) async fn post(actor: &Principal, action: &str, request: &Request) -> Result<Response> {
    use super::{editorial::payload, inventory::private};
    Ok(match action {
        "site-create-options" => private(options(actor, payload(request).await?).await?),
        "site-create-review" => private(review(actor, payload(request).await?).await?),
        "site-create" => private(create(actor, payload(request).await?).await?),
        _ => return Err(laravel::abort(404)),
    })
}
