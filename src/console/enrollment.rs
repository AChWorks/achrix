// SPDX-License-Identifier: MPL-2.0
//! Fixed native entry point for Control. The lifecycle lock is acquired before
//! loading the protected topology, just as for achrix:register-site.
use crate::{
    admin::onboarding::{self, Intent, Outcome},
    config::topology::{Scope, Topology, parse_id},
    lifecycle,
    media::placement,
    publication::store,
    sites::{
        binding::Binding, catalog, data::Data, ingress::OriginClaims, ownership, private_root,
    },
};
use laravel::{Result, console::command, db};

#[command("achrix:control-site")]
async fn control_site() -> Result<()> {
    let intent: Intent = serde_json::from_reader(std::io::stdin().lock())?;
    let reply = match Box::pin(execute(intent)).await {
        Ok(digest) => Outcome {
            status: 200,
            digest: Some(digest),
        },
        Err(error) => {
            let status = error.status().as_u16();
            eprintln!("Native site enrollment check failed (status {status})");
            Outcome {
                status,
                digest: None,
            }
        }
    };
    println!("{}", serde_json::to_string(&reply)?);
    Ok(())
}

fn conflict() -> laravel::Error {
    laravel::abort(409)
}

async fn execute(intent: Intent) -> Result<String> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    if topology.revision() != intent.topology_revision {
        return Err(conflict());
    }
    let q = &intent.input;
    let site = parse_id(&q.site_id)?;
    let actor = intent.principal(site).await?;
    let target = onboarding::target(topology, site)?;
    if onboarding::restore_targets()?.contains(&site) {
        return Err(conflict());
    }
    let public = Binding::parse(&q.public_url)?;
    let management = Binding::parse(&q.management_url)?;
    let preview = q.preview_url.as_deref().map(Binding::parse).transpose()?;
    let mut inventory = catalog::all().await?;
    let existing = inventory.iter().find(|s| s.id == q.site_id).cloned();
    if let Some(s) = &existing {
        if intent.expected.is_none()
            || !s.enabled
            || !s.matches(&public, &management)?
            || s.preview_binding()? != preview
        {
            return Err(conflict());
        }
        let retained = catalog::registered_data_placement(topology, site)
            .await?
            .ok_or_else(conflict)?;
        if retained.pool_id()? != topology.site_data_pool(site)?
            || retained.epoch != ownership::INITIAL_PLACEMENT_EPOCH
        {
            return Err(conflict());
        }
        inventory.retain(|s| s.id != q.site_id);
    }
    // Disabled sites retain route and discovery ownership for reactivation.
    for owner in &mut inventory {
        owner.enabled = true;
    }
    let proposed = catalog::proposed_registration(
        topology,
        &q.site_id,
        &public,
        &management,
        preview.as_ref(),
        &inventory,
    )
    .map_err(|_| conflict())?;
    let mut origins = Vec::new();
    let mut affected = vec![public.origin()];
    if management.origin() != public.origin() {
        affected.push(management.origin());
    }
    for origin in affected {
        let before = OriginClaims::from_inventory(topology, origin, &inventory)?;
        let after = OriginClaims::from_inventory(topology, origin, &proposed)?;
        if !before.preserves_discovery(&after, Scope::Site(site))? {
            return Err(conflict());
        }
        for item in proposed
            .iter()
            .filter(|s| s.enabled && s.public_origin == origin)
        {
            let parent = item.public_binding()?;
            let id = parse_id(&item.id)?;
            if id != site
                && ![&public, &management]
                    .iter()
                    .any(|b| b.origin() == origin && parent.owns(b.base_path()))
            {
                continue;
            }
            if topology.site(id)?.publication_root.is_some() {
                store::verify_required_routes(id, &parent, (id != site).then_some(&before), &after)
                    .map_err(|_| conflict())?;
            }
        }
        origins.push(before.identity()?);
    }
    let pool = topology.site_data_pool(site)?;
    let control = db::connection("control")?;
    catalog::verify_pool_available(&control, topology, pool, site)
        .await
        .map_err(|_| conflict())?;
    let owner = topology.connection(Scope::Site(site))?;
    let (progress, _) = ownership::inspect_site_preparation(
        &owner,
        topology,
        site,
        existing.is_some(),
        false,
        ownership::INITIAL_PLACEMENT_EPOCH,
    )
    .await?;
    if !progress.ready() || ownership::restore_receipt(&owner, site).await?.is_some() {
        return Err(conflict());
    }
    ownership::verify_runtime_profile(topology, site).await?;
    let instance = ownership::physical_pool_claim(&owner, topology, pool)
        .await?
        .instance;
    private_root::inspect(topology, site)?;
    private_root::inspect_publication(topology, site)?;
    let media = placement::registration_target(topology, site).await?;
    if media.pool != topology.proposed_media_pool(site)? {
        return Err(conflict());
    }
    // Exclude our own registration and markers. The same approved request can
    // resume after a committed enrollment or a lost Control acknowledgement.
    let digest = crate::digest::bytes(&serde_json::to_vec(&(
        &intent.topology_revision,
        q,
        target,
        origins,
        instance,
        media,
        crate::accounts::preview_identity(&actor),
        ownership::physical_identity(&control).await?,
        ownership::physical_identity(&owner).await?,
    ))?);
    if intent
        .expected
        .as_ref()
        .is_some_and(|expected| *expected != digest)
    {
        return Err(conflict());
    }
    let _locks = protect_routes(
        topology,
        &inventory,
        [&public, &management],
        intent.expected.is_some(),
    )
    .await?;
    if intent.expected.is_none() {
        return Ok(digest);
    }
    onboarding::authorize(&actor).await?;
    if existing.is_none() {
        catalog::register_checked(
            topology,
            &q.site_id,
            &public,
            &management,
            preview.as_ref(),
            catalog::Registration::Control(&actor),
        )
        .await?;
    }
    lifecycle::finish_registration(site).await?;
    ownership::verify_ready(topology, Scope::Site(site)).await?;
    private_root::verify(topology, site)?;
    private_root::verify_publication(topology, site)?;
    placement::root(site).await?;
    Ok(digest)
}

// A legal nested binding may still cover a published page or redirect.
// Only inspect affected owners. On apply use their publication locks in
// stable catalog order so the observed route cannot change before admission.
async fn protect_routes(
    topology: &Topology,
    sites: &[catalog::Site],
    new: [&Binding; 2],
    applying: bool,
) -> Result<Vec<store::FileMutation>> {
    for old in std::iter::once(new[1].clone())
        .chain(topology.control_management().cloned())
        .chain(
            sites
                .iter()
                .map(|s| s.management_binding())
                .collect::<Result<Vec<_>>>()?,
        )
    {
        let base = old.base_path().trim_end_matches('/');
        for address in new {
            if old.origin() != address.origin() {
                continue;
            }
            let path = address.base_path();
            if crate::integrations::endpoint(path, &old).is_some()
                || ["/api", "/oauth", "/mcp"]
                    .iter()
                    .any(|part| path == format!("{base}{part}"))
            {
                return Err(conflict());
            }
        }
    }
    protect_public_routes(topology, sites, &new, applying).await
}

pub(super) async fn protect_public_routes(
    topology: &Topology,
    sites: &[catalog::Site],
    new: &[&Binding],
    applying: bool,
) -> Result<Vec<store::FileMutation>> {
    let mut locks = Vec::new();
    for old in sites {
        let parent = old.public_binding()?;
        let mut paths = Vec::new();
        for address in new {
            if parent.origin() == address.origin() && parent.owns(address.base_path()) {
                paths.push(address.base_path());
            }
        }
        if paths.is_empty() {
            continue;
        }
        let site = parse_id(&old.id)?;
        if applying && let Some(path) = private_root::verify_publication(topology, site)? {
            locks.push(store::file_lock(site, path).await?);
        }
        Data::lifecycle(site)?.read(async |conn|{
            for &path in &paths{
                if db::query!(conn,"SELECT EXISTS(SELECT 1 FROM publication_routes WHERE route={path} OR starts_with(route,{path} || '/')) OR EXISTS(SELECT 1 FROM publication_operations WHERE state='prepared')")
                    .scalar::<bool>().await?==Some(true){return Err(conflict())}
            }
            Ok(())
        }).await?;
    }
    Ok(locks)
}
