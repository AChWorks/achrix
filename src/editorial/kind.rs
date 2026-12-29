// SPDX-License-Identifier: MPL-2.0
//! Stable saved identity, management address and publication semantics.
//! SQL archive predicates remain literals to match the physical partial indexes.
use serde::{Deserialize, Serialize};

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Post,
    Page,
    #[cfg(test)]
    Note,
}

pub(crate) struct Definition {
    pub kind: Kind,
    pub key: &'static str,
    pub view: &'static str,
    pub archived: bool,
    pub structured_type: &'static str,
}

const DEFINITIONS: &[Definition] = &[
    Definition {
        kind: Kind::Post,
        key: "post",
        view: "posts",
        archived: true,
        structured_type: "BlogPosting",
    },
    Definition {
        kind: Kind::Page,
        key: "page",
        view: "pages",
        archived: false,
        structured_type: "WebPage",
    },
    #[cfg(test)]
    Definition {
        kind: Kind::Note,
        key: "note",
        view: "notes",
        archived: false,
        structured_type: "CreativeWork",
    },
];

impl Kind {
    pub fn as_str(self) -> &'static str {
        DEFINITIONS
            .iter()
            .find(|d| d.kind == self)
            .expect("declared content kind")
            .key
    }
    pub(crate) fn from_view(view: &str) -> Option<Self> {
        DEFINITIONS.iter().find(|d| d.view == view).map(|d| d.kind)
    }
}

pub(crate) fn definition(key: &str) -> Option<&'static Definition> {
    DEFINITIONS.iter().find(|d| d.key == key)
}

pub(crate) fn archived(key: &str) -> bool {
    definition(key).is_some_and(|d| d.archived)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_kinds_round_trip_to_views_and_archive_profile() {
        for d in DEFINITIONS {
            assert_eq!(d.kind.as_str(), d.key);
            assert_eq!(definition(d.key).unwrap().kind, d.kind);
            assert_eq!(Kind::from_view(d.view), Some(d.kind));
            assert_eq!(serde_json::to_value(d.kind).unwrap(), d.key);
            assert_eq!(
                serde_json::from_value::<Kind>(serde_json::json!(d.key)).unwrap(),
                d.kind
            );
        }
        assert_eq!(
            DEFINITIONS
                .iter()
                .filter(|d| d.archived)
                .map(|d| d.key)
                .collect::<Vec<_>>(),
            ["post"]
        );
        assert!(Kind::from_view("other").is_none());
        assert!(definition("other").is_none());
    }
}

#[cfg(test)]
#[path = "../../tests/support/content_kind.rs"]
mod fixture;
