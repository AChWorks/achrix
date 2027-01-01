// SPDX-License-Identifier: MPL-2.0
//! Locate malformed fields only after normal document validation failed.
//! The tagged enum parser can lose nested paths. Follow the same generated
//! node and mark schemas. Never echo submitted keys, values or parser errors.
use super::{DocumentError, Node};
use serde_json::Value;
use std::{fmt, sync::LazyLock};

#[derive(Debug)]
pub(crate) struct Diagnostic {
    pub field: String,
    pub advice: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&DocumentError::UnsupportedStructure, f)
    }
}

impl std::error::Error for Diagnostic {}

pub(super) fn locate(value: &Value) -> Option<Diagnostic> {
    // With inlining the only recursive reference is Node itself (#).
    static NODE: LazyLock<Value> = LazyLock::new(|| {
        schemars::generate::SchemaSettings::draft2020_12()
            .with(|s| s.inline_subschemas = true)
            .into_generator()
            .into_root_schema_for::<Node>()
            .to_value()
    });
    if value["type"] != "doc" {
        return Some(issue("type", "Use doc at the root."));
    }
    inspect(&NODE, value, &NODE, "")
}

fn issue(field: &str, advice: &str) -> Diagnostic {
    Diagnostic {
        field: field.trim_start_matches('.').to_owned(),
        advice: advice.to_owned(),
    }
}

fn inspect(root: &Value, value: &Value, schema: &Value, path: &str) -> Option<Diagnostic> {
    let schema = if schema["$ref"] == "#" { root } else { schema };
    let schema = if let Some(tags) = schema["oneOf"].as_array() {
        let Some(tag) = tags
            .iter()
            .find(|n| n["properties"]["type"]["const"] == value["type"])
        else {
            return Some(issue(
                &format!("{path}.type"),
                "Use a listed node or mark type.",
            ));
        };
        tag
    } else {
        schema
    };
    let kind = &schema["type"];
    let accepts =
        |name: &str| kind == name || kind.as_array().is_some_and(|k| k.iter().any(|s| s == name));
    if value.is_null() && accepts("null") {
        return None;
    }
    if let Some(properties) = schema["properties"].as_object() {
        let Some(object) = value.as_object() else {
            return Some(issue(path, "Use an object with the listed fields."));
        };
        for key in schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !object.contains_key(key) {
                return Some(issue(
                    &format!("{path}.{key}"),
                    "Supply this required field.",
                ));
            }
        }
        for (key, item) in object {
            if let Some(sub) = properties.get(key) {
                if let Some(error) = inspect(root, item, sub, &format!("{path}.{key}")) {
                    return Some(error);
                }
            } else if schema["additionalProperties"] == false {
                return Some(issue(path, "Remove unrecognized fields from this object."));
            }
        }
    } else if let Some(items) = schema.get("items") {
        let Some(array) = value.as_array() else {
            return Some(issue(path, "Use an array."));
        };
        if array.is_empty() && schema["minItems"].as_u64().unwrap_or(0) > 0 {
            return Some(issue(path, "Supply at least one item."));
        }
        for (index, item) in array.iter().enumerate() {
            if let Some(types) = items["properties"]["type"]["enum"].as_array()
                && !types.contains(&item["type"])
            {
                return Some(issue(
                    &format!("{path}[{index}].type"),
                    &format!(
                        "Choose a child type from {}.",
                        items["properties"]["type"]["enum"]
                    ),
                ));
            }
            if let Some(error) = inspect(root, item, items, &format!("{path}[{index}]")) {
                return Some(error);
            }
        }
    } else if accepts("string") && !value.is_string() {
        return Some(issue(path, "Use a string."));
    } else if accepts("boolean") && !value.is_boolean() {
        return Some(issue(path, "Use a boolean."));
    } else if accepts("integer") {
        let min = schema["minimum"].as_f64();
        let max = schema["maximum"].as_f64();
        if !value.is_i64()
            || value
                .as_f64()
                .is_some_and(|v| min.is_some_and(|n| v < n) || max.is_some_and(|n| v > n))
        {
            let example = min.or(max).unwrap_or(1.0);
            return Some(issue(
                path,
                &format!("Use an integer within the declared range, for example {example}."),
            ));
        }
    } else if let Some(options) = schema["enum"].as_array()
        && !options.contains(value)
    {
        return Some(issue(path, &format!("Choose one of {}.", schema["enum"])));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editorial::document::Document;
    use serde_json::json;

    #[test]
    fn uses_declared_fields_and_indices_without_echoing_input() {
        for (item, expected) in [
            (
                json!({"type":"gallery","content":[{"type":"mediaReference","attrs":{"mediaId":"private","sourceRevision":"private"}}]}),
                "content[0].content[0].attrs.alt",
            ),
            (
                json!({"type":"paragraph","content":[{"type":"text","text":"private","marks":[{"type":"link","attrs":{}}]}]}),
                "content[0].content[0].marks[0].attrs.href",
            ),
            (
                json!({"type":"heading","attrs":{"level":-1}}),
                "content[0].attrs.level",
            ),
            (
                json!({"type":"heading","attrs":{"level":256}}),
                "content[0].attrs.level",
            ),
            (json!({"type":"private"}), "content[0].type"),
            (json!({"type":"paragraph","private":true}), "content[0]"),
        ] {
            let doc = json!({"type":"doc","content":[item]});
            let error = Document::parse_input(1, &doc).err().unwrap();
            assert_eq!(error.to_string(), "unsupported_document_structure");
            let diagnostic = error.downcast_ref::<Diagnostic>().unwrap();
            assert_eq!(diagnostic.field, expected);
            assert!(!diagnostic.advice.contains("private"));
        }
    }
}
