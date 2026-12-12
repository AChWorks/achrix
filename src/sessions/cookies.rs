// SPDX-License-Identifier: MPL-2.0
use super::store::{COOKIE_WRITE, ROTATION_REJECTED, reset_request_state};
use crate::{
    config::topology::{Scope, Topology},
    sites::ingress::current_management,
};
use cookie::Cookie;
use laravel::{
    Error, Result, context,
    http::{HeaderValue, Middleware, Next, Request, Response, header},
};

pub struct ScopedCookies;

fn scope_name(base: &str, topology: &Topology, scope: Scope) -> String {
    let installation = topology.identity(Scope::Control).simple();
    match scope {
        Scope::Control => format!("{base}_{installation}_control"),
        Scope::Site(id) => format!("{base}_{installation}_site_{}", id.simple()),
    }
}

impl Middleware for ScopedCookies {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let resolved = current_management()?;
        let config = laravel::config();
        let native_name = &config.session.cookie;
        let scoped_name = scope_name(native_name, config.section::<Topology>(), resolved.scope);
        // Native EncryptCookies has already validated the browser cookie
        // under its actual name. StartSession receives only this scope's
        // native ID; do not accept a global/native-name cookie from outside.
        let prefix = format!(
            "{native_name}_{}_",
            config
                .section::<Topology>()
                .identity(Scope::Control)
                .simple()
        );
        let mut incoming = Vec::new();
        let mut selected = Vec::new();
        for value in request.headers().get_all(header::COOKIE) {
            if let Ok(value) = value.to_str() {
                for mut cookie in
                    Cookie::split_parse_encoded(value).filter_map(std::result::Result::ok)
                {
                    if cookie.name() == scoped_name {
                        cookie.set_name(native_name.clone());
                        selected.push(cookie.encoded().to_string());
                    } else if cookie.name() != native_name && !cookie.name().starts_with(&prefix) {
                        incoming.push(cookie.encoded().to_string());
                    }
                }
            }
        }
        if selected.len() == 1 {
            incoming.extend(selected);
        }
        request.headers_mut().remove(header::COOKIE);
        if !incoming.is_empty() {
            request.headers_mut().insert(
                header::COOKIE,
                HeaderValue::from_str(&incoming.join("; "))
                    .map_err(|_| Error::msg("Invalid native cookie header"))?,
            );
        }
        reset_request_state();
        context::forget_hidden(super::ASSOCIATION_COMMITTED);
        let mut response = next.run(request).await;
        if context::get_hidden::<bool>(ROTATION_REJECTED).unwrap_or(false) {
            // Never forward the losing transition's success redirect, flash,
            // or cookies. The winning response owns the current browser state.
            return crate::admin::session_transition_failure(409);
        }
        if super::association_committed() && response.status().is_server_error() {
            return crate::admin::session_transition_failure(response.status().as_u16());
        }
        let result = context::get_hidden::<(i32, bool)>(COOKIE_WRITE);
        let values: Vec<_> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .cloned()
            .collect();
        response.headers_mut().remove(header::SET_COOKIE);
        for value in values {
            let parsed = value
                .to_str()
                .ok()
                .and_then(|s| Cookie::parse_encoded(s).ok());
            let Some(mut cookie) = parsed else {
                response.headers_mut().append(header::SET_COOKIE, value);
                continue;
            };
            let session = cookie.name() == native_name;
            if !session && cookie.name() != "XSRF-TOKEN" {
                response.headers_mut().append(header::SET_COOKIE, value);
                continue;
            }
            let (minutes, stored) = result.ok_or_else(|| {
                Error::msg("Scoped cookie requires a native scoped session write")
            })?;
            if !stored {
                continue;
            }
            if session {
                cookie.set_name(scoped_name.clone());
            }
            cookie.set_path(resolved.binding.base_path().to_owned());
            cookie.unset_domain();
            cookie.set_secure(
                cookie.secure().unwrap_or(false)
                    || resolved.binding.origin().starts_with("https://"),
            );
            cookie.set_http_only(session);
            // Native session policy is server-authoritative. Browser-specific
            // maximum retention remains an intrinsic client limitation.
            cookie.set_max_age(cookie::time::Duration::minutes(i64::from(minutes)));
            cookie.unset_expires();
            response.headers_mut().append(
                header::SET_COOKIE,
                HeaderValue::from_str(&cookie.encoded().to_string())
                    .map_err(|_| Error::msg("Invalid scoped cookie header"))?,
            );
        }
        Ok(response)
    }
}
