// SPDX-License-Identifier: MPL-2.0
//! Native Laravel session driver and browser-cookie adaptation for verified
//! management scope. Session payload and authentication remain native.
mod cookies;
mod policy;
mod store;

pub use cookies::ScopedCookies;
pub use policy::{effective_idle_minutes, idle_policy, set_idle_minutes};
pub use store::ScopedStore;
pub(crate) use store::require_current_rotation;

use crate::sites::ingress::verified_management;
use laravel::{
    cookie::EncryptCookies,
    http::{MiddlewareConfig, MiddlewareGroup, middleware::PreventRequestForgery},
    session::StartSession,
};

pub const DRIVER: &str = "achrix-scoped";

// Install before any actual management handler. Keep the native encryption,
// StartSession and CSRF middleware, adapting only product scope and policy.
pub fn configure_web(middleware: &mut MiddlewareConfig) {
    middleware.web(|web| {
        web.remove::<EncryptCookies>();
        web.remove::<StartSession>();
        web.remove::<PreventRequestForgery>();
        web.prepend(
            MiddlewareGroup::new()
                .with(verified_management)
                .with(crate::admin::serve_asset)
                .with(EncryptCookies::default())
                .with(ScopedCookies)
                .with(StartSession)
                .with(PreventRequestForgery::default()),
        );
    });
}
