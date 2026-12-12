// SPDX-License-Identifier: MPL-2.0
//! Logical publication is site-owned; a host serving profile consumes only
//! prepared immutable artifacts, not the CMS database or management session.
pub mod maintenance;
pub(crate) mod render;
pub mod settings;
pub mod store;
pub mod tree;
