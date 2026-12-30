// SPDX-License-Identifier: MPL-2.0
//! Site-owned structured content. The authoritative document is versioned JSON,
//! never the editor's reserialized HTML or a Theme program.
pub mod document;
pub(crate) mod kind;
pub mod store;
pub(crate) mod recovery;

pub(crate) mod access;
