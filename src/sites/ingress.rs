// SPDX-License-Identifier: MPL-2.0
//! Verified route ownership for management and public consumers. Authorization
//! is still enforced by the native guard and owning operations.
use super::{
    binding::{Binding, normalize_path, request_origin},
    catalog,
};
use crate::{
    accounts,
    config::topology::{Scope, Topology, parse_id},
};
use laravel::{
    Error, Result, context,
    http::{Next, Request, Response, middleware},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Public,
    Management,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedBinding {
    pub scope: Scope,
    pub binding: Binding,
}

struct Claim {
    scope: Scope,
    binding: Binding,
    channel: Channel,
    enabled: bool,
}

pub async fn resolve(
    topology: &Topology,
    origin: &str,
    path: &str,
    channel: Channel,
) -> Result<Option<ResolvedBinding>> {
    let origin = request_origin(origin).map_err(|_| laravel::abort(400))?;
    let path = normalize_path(path).map_err(|_| laravel::abort(400))?;
    let mut claims = Vec::new();
    if let Some(binding) = topology.control_management() {
        claims.push(Claim {
            scope: Scope::Control,
            binding: binding.clone(),
            channel: Channel::Management,
            enabled: true,
        });
    }
    for site in catalog::at_origin(&origin).await? {
        let scope = Scope::Site(parse_id(&site.id)?);
        claims.push(Claim {
            scope,
            binding: site.public_binding()?,
            channel: Channel::Public,
            enabled: site.enabled,
        });
        claims.push(Claim {
            scope,
            binding: site.management_binding()?,
            channel: Channel::Management,
            enabled: site.enabled,
        });
    }
    select(claims, &origin, &path, channel)
}

fn select(
    claims: Vec<Claim>,
    origin: &str,
    path: &str,
    channel: Channel,
) -> Result<Option<ResolvedBinding>> {
    let mut candidates: Vec<_> = claims
        .into_iter()
        .filter(|c| c.binding.origin() == origin && c.binding.owns(path))
        .collect();
    let Some(depth) = candidates.iter().map(|c| c.binding.base_path().len()).max() else {
        return Ok(None);
    };
    candidates.retain(|c| c.binding.base_path().len() == depth);
    let scope = candidates[0].scope;
    if candidates.iter().any(|c| c.scope != scope) {
        return Err(Error::msg("Ambiguous configured route ownership"));
    }
    // A deeper disabled or differently purposed binding must not fall back
    // to a parent site's management or publication context.
    Ok(candidates
        .into_iter()
        .find(|c| c.channel == channel && c.enabled)
        .map(|c| ResolvedBinding {
            scope: c.scope,
            binding: c.binding,
        }))
}

const MANAGEMENT_BINDING: &str = "achrix.management.binding";

pub fn current_management() -> Result<ResolvedBinding> {
    let (scope, origin, base_path) =
        context::get_hidden::<(String, String, String)>(MANAGEMENT_BINDING)
            .ok_or_else(|| laravel::abort(404))?;
    Ok(ResolvedBinding {
        scope: Scope::parse(&scope)?,
        binding: Binding::from_parts(&origin, &base_path)?,
    })
}

// Prepend to a management web group before native session/model/guard work.
// The native kernel applies trusted-proxy configuration before this runs.
#[middleware]
pub async fn verified_management(request: Request, next: Next) -> Result<Response> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let resolved = resolve(
        topology,
        &request.origin(),
        request.path(),
        Channel::Management,
    )
    .await?
    .ok_or_else(|| laravel::abort(404))?;
    if let Scope::Site(id) = resolved.scope {
        topology.site(id)?;
    }
    accounts::with_request_scope(resolved.scope);
    context::add_hidden(
        MANAGEMENT_BINDING,
        (
            resolved.scope.connection_name(),
            resolved.binding.origin(),
            resolved.binding.base_path(),
        ),
    );
    Ok(next.run(request).await)
}
