// SPDX-License-Identifier: MPL-2.0
//! Exact-source private Media and separately prepared public-safe representations.
pub const REPRESENTATION_PROFILE: &str = "clean-image-v1";

mod codec;
mod vector;
pub(crate) use codec::is_avif;
pub(crate) const SVG_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox; base-uri 'none'; frame-ancestors 'none'";

pub mod maintenance;
mod objects;
pub(crate) mod placement;
pub mod store;

pub(crate) mod access;
