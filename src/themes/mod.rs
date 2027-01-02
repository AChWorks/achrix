// SPDX-License-Identifier: MPL-2.0
//! Site-owned code-first Theme sources. The portable bundle is a presentation
//! contract, never a server-side plugin or a second content authority.
pub mod bundle;
pub(crate) mod checks;
pub mod model;
pub mod store;

pub(crate) mod profile;

pub(crate) mod preview;
pub(crate) mod typography;
