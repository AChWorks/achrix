// SPDX-License-Identifier: MPL-2.0
//! Data-only interface messages; English is the fallback for missing keys.
use laravel::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Language {
    name: String,
    direction: String,
    messages: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub(super) struct LanguageOption {
    code: String,
    name: String,
}

pub(super) struct Translation {
    pub locale: String,
    pub direction: String,
    pub options: Vec<LanguageOption>,
    pub messages: BTreeMap<String, String>,
}

impl Translation {
    pub fn load(requested: &str) -> Result<Self> {
        let path = laravel::config().app.base_path.join("resources/lang");
        let entries = std::fs::read_dir(&path)
            .map_err(|e| Error::msg(format!("Interface languages unavailable: {e}")))?;
        let mut catalog = BTreeMap::new();
        for entry in entries {
            let file = entry
                .map_err(|e| Error::msg(format!("Cannot read language directory: {e}")))?
                .path();
            if file.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(code) = file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let bytes = std::fs::read(&file)
                .map_err(|e| Error::msg(format!("Cannot read interface language {code}: {e}")))?;
            let data: Language = serde_json::from_slice(&bytes)
                .map_err(|e| Error::msg(format!("Invalid interface language {code}: {e}")))?;
            if !matches!(data.direction.as_str(), "ltr" | "rtl") {
                return Err(Error::msg(format!(
                    "Invalid interface direction for {code}"
                )));
            }
            catalog.insert(code.to_owned(), data);
        }
        let fallback = catalog
            .get("en")
            .ok_or_else(|| Error::msg("English interface fallback is missing"))?;
        let locale = if catalog.contains_key(requested) {
            requested
        } else {
            "en"
        };
        let selected = &catalog[locale];
        let mut messages = fallback.messages.clone();
        messages.extend(selected.messages.clone());
        Ok(Self {
            locale: locale.to_owned(),
            direction: selected.direction.clone(),
            messages,
            options: catalog
                .iter()
                .map(|(code, data)| LanguageOption {
                    code: code.clone(),
                    name: data.name.clone(),
                })
                .collect(),
        })
    }
}
