// SPDX-License-Identifier: MPL-2.0
//! Logical publication is site-owned; a host serving profile consumes only
//! prepared immutable artifacts, not the CMS database or management session.
// Roots owned by generated resources, independent of whether a site
// already has a first article, image, Theme asset or sitemap page.
const ARCHIVES: &str = "/_achrix/archives";
const MEDIA: &str = "/_achrix/media";
const THEME: &str = "/_achrix/theme";
const SITEMAPS: &str = "/_achrix/sitemaps";

pub mod maintenance;
pub(crate) mod render;
pub(crate) mod reuse;
pub mod settings;
pub mod store;
pub mod tree;
