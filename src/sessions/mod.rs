// SPDX-License-Identifier: MPL-2.0
//! Native Laravel session driver and browser-cookie adaptation for verified
//! management scope. Session payload and authentication remain native.
mod cookies;
mod policy;
mod store;

pub use cookies::ScopedCookies;
pub(crate) use policy::captured_override;
pub use policy::{IdlePolicy, effective_idle_minutes, idle_policy, set_idle_minutes};
pub use store::ScopedStore;
pub(crate) use store::{renew_activity_only, require_retained_response};
// The owning account operation and response persistence have distinct
// commit boundaries. Preserve the known domain result in this request.
const ASSOCIATION_COMMITTED: &str = "achrix.session.association_committed";

pub(crate) fn mark_association_committed() {
    laravel::context::add_hidden(ASSOCIATION_COMMITTED, true);
}

pub(crate) fn association_committed() -> bool {
    laravel::context::get_hidden::<bool>(ASSOCIATION_COMMITTED).unwrap_or(false)
}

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
