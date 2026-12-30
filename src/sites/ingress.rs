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
    http::{Method, Next, Request, Response, middleware},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Public,
    Management,
    Preview,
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

/// A single observed origin inventory for a bounded operation. Never cache
/// this across requests. Ordinary ingress and publication share resolution.
pub(crate) struct OriginClaims {
    origin: String,
    claims: Vec<Claim>,
}

impl OriginClaims {
    pub(crate) async fn load(topology: &Topology, origin: &str) -> Result<Self> {
        let origin = request_origin(origin).map_err(|_| laravel::abort(400))?;
        Self::from_inventory(topology, &origin, &catalog::at_origin(&origin).await?)
    }

    /// The exact same resolver also evaluates a reviewed proposed catalog
    /// before an offline transfer registers its destination.
    pub(crate) fn from_inventory(
        topology: &Topology,
        origin: &str,
        inventory: &[catalog::Site],
    ) -> Result<Self> {
        let origin = request_origin(origin).map_err(|_| laravel::abort(400))?;
        let mut claims = Vec::new();
        if let Some(binding) = topology
            .control_management()
            .filter(|b| b.origin() == origin)
        {
            claims.push(Claim {
                scope: Scope::Control,
                binding: binding.clone(),
                channel: Channel::Management,
                enabled: true,
            });
        }
        for site in inventory {
            let scope = Scope::Site(parse_id(&site.id)?);
            let mut bindings = vec![
                (site.public_binding()?, Channel::Public),
                (site.management_binding()?, Channel::Management),
            ];
            if let Some(preview) = site.preview_binding()? {
                bindings.push((preview, Channel::Preview));
            }
            for (binding, channel) in bindings {
                if binding.origin() == origin {
                    claims.push(Claim {
                        scope,
                        binding,
                        channel,
                        enabled: site.enabled,
                    });
                }
            }
        }
        Ok(Self { origin, claims })
    }

    // Disabled bindings reserve the same paths. A sibling's availability
    // alone must not invalidate this site's publication or reviewed routes.
    pub(crate) fn identity(&self) -> Result<String> {
        let mut fields = self
            .claims
            .iter()
            .map(|c| {
                (
                    c.scope.key(),
                    c.binding.base_path(),
                    match c.channel {
                        Channel::Public => 0,
                        Channel::Management => 1,
                        Channel::Preview => 2,
                    },
                )
            })
            .collect::<Vec<_>>();
        fields.sort_unstable();
        Ok(crate::digest::bytes(&serde_json::to_vec(&(
            &self.origin,
            fields,
        ))?))
    }

    // A path-bound or shared origin cannot independently publish the
    // origin-level robots resource. Include disabled and management claims.
    pub(crate) fn dedicated_robots_owner(&self, site: uuid::Uuid) -> bool {
        self.claims.len() == 1
            && self.claims[0].scope == Scope::Site(site)
            && self.claims[0].channel == Channel::Public
            && self.claims[0].binding.base_path() == "/"
            && self.claims[0].enabled
    }
    pub(crate) fn other_paths(&self, site: uuid::Uuid, binding: &Binding) -> Vec<String> {
        let mut paths = self
            .claims
            .iter()
            .filter(|c| {
                !(c.scope == Scope::Site(site) && c.channel == Channel::Public)
                    && binding.owns(c.binding.base_path())
            })
            .map(|c| c.binding.base_path().to_owned())
            .collect::<Vec<_>>();
        paths.sort();
        paths.dedup();
        paths
    }

    // A metadata URL must never take over an exact address, including
    // a disabled reservation. The resource still needs its own route check.
    fn management_lookup<'a>(&self, path: &'a str) -> &'a str {
        let Some(suffix) = path
            .strip_prefix(crate::integrations::AUTH_SERVER)
            .or_else(|| path.strip_prefix(crate::integrations::RESOURCE))
            .filter(|suffix| suffix.starts_with('/'))
        else {
            return path;
        };
        let Ok(normalized) = normalize_path(path) else {
            return path;
        };
        if self.claims.iter().any(|c| {
            c.binding.base_path() == normalized
                || (c.channel == Channel::Management
                    && c.binding.base_path() != "/"
                    && c.binding.owns(&normalized))
        }) {
            path
        } else {
            suffix
        }
    }

    /// Check the same lookup as dispatch. A new management prefix can
    /// intercept discovery even when it is nowhere near the resource URL.
    pub(crate) fn preserves_discovery(&self, next: &Self, added: Scope) -> Result<bool> {
        use crate::integrations::{AUTH_SERVER, RESOURCE};
        let changes: Vec<_> = next.claims.iter().filter(|c| c.scope == added).collect();
        for claim in next
            .claims
            .iter()
            .filter(|c| c.channel == Channel::Management && c.enabled)
        {
            let base = claim.binding.base_path().trim_end_matches('/');
            for (prefix, suffix) in [
                (AUTH_SERVER, "/oauth"),
                (RESOURCE, "/api"),
                (RESOURCE, "/mcp"),
            ] {
                let resource = format!("{base}{suffix}");
                let path = format!("{prefix}{resource}");
                if claim.scope != added
                    && !changes.iter().any(|c| {
                        c.binding.base_path() == path
                            || (c.channel == Channel::Management
                                && c.binding.base_path() != "/"
                                && c.binding.owns(&path))
                            || (c.binding.owns(&resource)
                                && c.binding.base_path().len() > base.len())
                    })
                {
                    continue;
                }
                let resolves = |claims: &Self| -> Result<bool> {
                    let lookup = claims.management_lookup(&path);
                    Ok(lookup == resource
                        && claims
                            .resolve(lookup, Channel::Management)?
                            .is_some_and(|r| r.scope == claim.scope))
                };
                if !resolves(next)? && (claim.scope == added || resolves(self)?) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn resolve(&self, path: &str, channel: Channel) -> Result<Option<ResolvedBinding>> {
        let path = normalize_path(path).map_err(|_| laravel::abort(400))?;
        let candidates = self.claims.iter().filter(|c| c.binding.owns(&path));
        let Some(depth) = candidates
            .clone()
            .map(|c| c.binding.base_path().len())
            .max()
        else {
            return Ok(None);
        };
        let mut deepest = candidates.filter(|c| c.binding.base_path().len() == depth);
        let first = deepest.next().expect("observed deepest claim");
        let mut selected = (first.channel == channel && first.enabled).then_some(first);
        for candidate in deepest {
            if candidate.scope != first.scope {
                return Err(Error::msg("Ambiguous configured route ownership"));
            }
            if candidate.channel == channel && candidate.enabled {
                selected = Some(candidate);
            }
        }
        // A deeper disabled or differently purposed binding must not fall
        // back to a parent site's management or publication context.
        Ok(selected.map(|c| ResolvedBinding {
            scope: c.scope,
            binding: c.binding.clone(),
        }))
    }
}

pub async fn resolve(
    topology: &Topology,
    origin: &str,
    path: &str,
    channel: Channel,
) -> Result<Option<ResolvedBinding>> {
    normalize_path(path).map_err(|_| laravel::abort(400))?;
    OriginClaims::load(topology, origin)
        .await?
        .resolve(path, channel)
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

// A single native internal route, not a second routing table or a public
// management prefix. NUL is excluded by the existing canonical binding
// contract and cannot name a real filesystem asset.
pub(crate) const MANAGEMENT_ROUTE: &str = "/%00achrix-management";

#[derive(Clone)]
struct ManagementDispatch {
    original: laravel::axum::http::Uri,
    resolved: ResolvedBinding,
}

/// Select the exact management resource against the current catalog before
/// native route matching. Other paths continue through ordinary native
/// routing/static serving. No catalog snapshot, host rewrite or new cookie.
#[middleware]
pub(crate) async fn dispatch_management(request: Request, next: Next) -> Result<Response> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let claims = OriginClaims::load(topology, &request.origin()).await?;
    if claims.claims.iter().any(|c| c.channel == Channel::Preview) {
        let resolved = claims
            .resolve(request.path(), Channel::Preview)?
            .ok_or_else(|| laravel::abort(404))?;
        let Scope::Site(site) = resolved.scope else {
            return Err(laravel::abort(404));
        };
        return crate::themes::preview::serve(site, &resolved.binding, &request).await;
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD | Method::POST) {
        return Ok(next.run(request).await);
    }
    let path = request.path();
    let lookup = claims.management_lookup(path);
    let candidate = claims.resolve(lookup, Channel::Management)?;
    if let Some(resolved) = &candidate
        && let Some(endpoint) =
            crate::integrations::endpoint(path, &resolved.binding).map(str::to_owned)
    {
        if let Scope::Site(site) = resolved.scope {
            topology.site(site)?;
        }
        accounts::with_request_scope(resolved.scope);
        return Ok(crate::integrations::serve(
            resolved.scope,
            &resolved.binding,
            &endpoint,
            request,
        )
        .await);
    }
    let binding = if lookup == path {
        candidate
    } else {
        claims.resolve(path, Channel::Management)?
    };
    let Some(resolved) = binding else {
        return Ok(next.run(request).await);
    };
    if !resolved.binding.is_address_path(request.path())? {
        return Ok(next.run(request).await);
    }
    let original = request.uri().clone();
    let mut request = request.into_http();
    let mut parts = original.clone().into_parts();
    parts.path_and_query = Some(MANAGEMENT_ROUTE.parse().expect("constant internal route"));
    *request.uri_mut() = laravel::axum::http::Uri::from_parts(parts)
        .map_err(|_| Error::msg("Cannot address native management handler"))?;
    request
        .extensions_mut()
        .insert(ManagementDispatch { original, resolved });
    Ok(next.run(Request::from_http(request)).await)
}

// Prepend to a management web group before native session/model/guard work.
// The native kernel applies trusted-proxy configuration before this runs.
#[middleware]
pub async fn verified_management(request: Request, next: Next) -> Result<Response> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    // Native route matching has completed. Restore the original URI before
    // cookies, session, CSRF, validation, Inertia and all product operations.
    let (request, resolved) =
        if let Some(dispatch) = request.extension::<ManagementDispatch>().cloned() {
            let mut raw = request.into_http();
            *raw.uri_mut() = dispatch.original.clone();
            raw.extensions_mut()
                .insert(laravel::axum::extract::OriginalUri(dispatch.original));
            raw.extensions_mut().remove::<ManagementDispatch>();
            (Request::from_http(raw), dispatch.resolved)
        } else {
            let resolved = resolve(
                topology,
                &request.origin(),
                request.path(),
                Channel::Management,
            )
            .await?
            .ok_or_else(|| laravel::abort(404))?;
            (request, resolved)
        };
    if let Scope::Site(id) = resolved.scope {
        topology.site(id)?;
    }
    accounts::with_request_scope(resolved.scope);
    context::add_hidden(
        MANAGEMENT_BINDING,
        (
            resolved.scope.key(),
            resolved.binding.origin(),
            resolved.binding.base_path(),
        ),
    );
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_respects_management_and_disabled_reservations() -> Result<()> {
        let origin = "https://example.test";
        let path = "/.well-known/oauth-protected-resource/team/mcp";
        let mut inventory = OriginClaims {
            origin: origin.into(),
            claims: vec![Claim {
                scope: Scope::Site(uuid::Uuid::new_v4()),
                binding: Binding::from_parts(origin, "/team")?,
                channel: Channel::Management,
                enabled: true,
            }],
        };
        assert_eq!(inventory.management_lookup(path), "/team/mcp");
        inventory.claims.push(Claim {
            scope: Scope::Control,
            binding: Binding::from_parts(origin, path)?,
            channel: Channel::Management,
            enabled: true,
        });
        assert_eq!(
            inventory
                .resolve(inventory.management_lookup(path), Channel::Management)?
                .unwrap()
                .scope,
            Scope::Control
        );
        // Ordinary endpoints under a binding that happens to use a
        // discovery prefix must also resolve under that binding.
        for suffix in ["/mcp", "/oauth/token", "/api/content_list"] {
            let child = format!("{path}{suffix}");
            assert_eq!(inventory.management_lookup(&child), child);
        }
        inventory.claims[1].enabled = false;
        assert!(
            inventory
                .resolve(inventory.management_lookup(path), Channel::Management)?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn origin_inventory_identity_and_ownership() -> Result<()> {
        let origin = "https://example.test";
        let root = Scope::Site(parse_id("10000000-0000-4000-8000-000000000001")?);
        let nested = Scope::Site(parse_id("10000000-0000-4000-8000-000000000002")?);
        let mut inventory = OriginClaims {
            origin: origin.into(),
            claims: vec![
                Claim {
                    scope: root,
                    binding: Binding::from_parts(origin, "/")?,
                    channel: Channel::Public,
                    enabled: true,
                },
                Claim {
                    scope: nested,
                    binding: Binding::from_parts(origin, "/news")?,
                    channel: Channel::Public,
                    enabled: true,
                },
            ],
        };
        let initial = inventory.identity()?;
        inventory.claims.reverse();
        assert_eq!(inventory.identity()?, initial);
        assert_eq!(
            inventory
                .resolve("/news/story", Channel::Public)?
                .unwrap()
                .scope,
            nested
        );
        assert_eq!(
            inventory
                .resolve("/newspaper", Channel::Public)?
                .unwrap()
                .scope,
            root
        );
        inventory.claims[0].enabled = false;
        // Delivery changes, but the nested reservation still excludes the parent.
        assert_eq!(inventory.identity()?, initial);
        assert!(inventory.resolve("/news/story", Channel::Public)?.is_none());
        inventory.claims[0].enabled = true;
        assert_eq!(inventory.identity()?, initial);
        inventory.claims[0].channel = Channel::Management;
        assert_ne!(inventory.identity()?, initial);
        assert!(inventory.resolve("/news/story", Channel::Public)?.is_none());
        Ok(())
    }
}
