// SPDX-License-Identifier: MPL-2.0
//! Shared schema transforms for HTTP and MCP operations.
use schemars::{Schema, transform::transform_subschemas};

/// Keep integer types, nullability and bounds. Rust unsigned format names
/// are implementation details unknown to standard client validators.
pub(crate) fn portable_integers(schema: &mut Schema) {
    if matches!(
        schema.get("format").and_then(|v| v.as_str()),
        Some("uint" | "uint8" | "uint16" | "uint32" | "uint64" | "uint128")
    ) {
        schema.remove("format");
    }
    transform_subschemas(&mut portable_integers, schema);
}
