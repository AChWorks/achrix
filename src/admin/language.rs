// SPDX-License-Identifier: MPL-2.0
//! Installed, data-only Fluent catalogs. Fallback resolves in the language
//! that owns each message, not in the locale of the selected UI.
use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use laravel::{Error, Result};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use unic_langid::LanguageIdentifier;

struct Language {
    code: String,
    name: String,
    direction: String,
    resource: Arc<FluentResource>,
    bundle: FluentBundle<Arc<FluentResource>>,
}

#[derive(Clone, Serialize)]
pub(super) struct LanguageOption {
    code: String,
    name: String,
}

#[derive(Serialize)]
pub(super) struct LanguageSource<'a> {
    pub locale: &'a str,
    pub source: &'a str,
}

struct Catalog {
    languages: BTreeMap<String, Language>,
}

impl Language {
    fn read(path: &Path, code: &str) -> Result<Self> {
        let locale: LanguageIdentifier = code
            .parse()
            .map_err(|_| Error::msg("Invalid interface language identifier"))?;
        let canonical = locale.to_string();
        if canonical != code {
            return Err(Error::msg(
                "Use the canonical language identifier as the filename",
            ));
        }
        let source = std::fs::read_to_string(path)?;
        let resource = FluentResource::try_new(source)
            .map_err(|(_, errors)| Error::msg(format!("Invalid Fluent syntax: {errors:?}")))?;
        let resource = Arc::new(resource);
        let mut bundle = FluentBundle::new_concurrent(vec![locale]);
        bundle
            .add_resource(Arc::clone(&resource))
            .map_err(|errors| Error::msg(format!("Invalid Fluent messages: {errors:?}")))?;
        let mut language = Self {
            code: canonical,
            name: String::new(),
            direction: String::new(),
            resource,
            bundle,
        };
        language.name = language
            .format("language-name", None)
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| Error::msg("Missing language-name"))?;
        language.direction = language
            .format("language-direction", None)
            .filter(|direction| matches!(direction.as_str(), "ltr" | "rtl"))
            .ok_or_else(|| Error::msg("Expected language-direction: ltr or rtl"))?;
        Ok(language)
    }

    fn format(&self, key: &str, args: Option<&FluentArgs<'_>>) -> Option<String> {
        let message = self.bundle.get_message(key)?;
        let pattern = message.value()?;
        let mut errors = Vec::new();
        let value = self.bundle.format_pattern(pattern, args, &mut errors);
        errors.is_empty().then(|| value.into_owned())
    }

    fn source(&self) -> LanguageSource<'_> {
        // The bundle owns precisely the validated installed source. Send only
        // the selected catalog and fallback, not every installed language.
        LanguageSource {
            locale: &self.code,
            source: self.resource.source(),
        }
    }
}

impl Catalog {
    fn read(path: &Path) -> Result<Self> {
        // English is an actual required fallback; an unrelated optional
        // translation cannot prevent otherwise valid management sessions.
        let english = Language::read(&path.join("en.ftl"), "en")
            .map_err(|e| Error::msg(format!("English interface fallback unavailable: {e}")))?;
        let mut languages = BTreeMap::from([("en".to_owned(), english)]);
        for entry in std::fs::read_dir(path)? {
            let file = entry?.path();
            if file.extension().and_then(|s| s.to_str()) != Some("ftl") {
                continue;
            }
            let Some(code) = file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if code == "en" {
                continue;
            }
            match Language::read(&file, code) {
                Ok(language) => {
                    languages.insert(code.to_owned(), language);
                }
                Err(error) => {
                    // Operator-owned installed catalog; report once per load.
                    eprintln!("AChrix interface language {code:?} skipped: {error}");
                }
            }
        }
        Ok(Self { languages })
    }
}

// Process-local installed resource snapshot. A service restart reloads the
// catalog data; no application rebuild. The path key also supports separate
// application configurations in native tests without stale cross-use.
type CachedCatalog = Option<(PathBuf, Arc<Catalog>)>;
static CATALOG: Mutex<CachedCatalog> = Mutex::new(None);

pub(super) struct Translation {
    pub locale: String,
    pub direction: String,
    pub options: Vec<LanguageOption>,
    catalog: Arc<Catalog>,
}

impl Translation {
    pub fn load(requested: &str) -> Result<Self> {
        let path = laravel::config().app.resource_path("lang");
        let mut cache = CATALOG
            .lock()
            .map_err(|_| Error::msg("Interface catalog cache unavailable"))?;
        let catalog = match cache.as_ref() {
            Some((cached_path, catalog)) if cached_path == &path => Arc::clone(catalog),
            _ => {
                let catalog = Arc::new(Catalog::read(&path)?);
                *cache = Some((path, Arc::clone(&catalog)));
                catalog
            }
        };
        Ok(Self::select(catalog, requested))
    }

    fn select(catalog: Arc<Catalog>, requested: &str) -> Self {
        let selected = catalog
            .languages
            .get(requested)
            .unwrap_or(&catalog.languages["en"]);
        Self {
            locale: selected.code.clone(),
            direction: selected.direction.clone(),
            options: catalog
                .languages
                .values()
                .map(|language| LanguageOption {
                    code: language.code.clone(),
                    name: language.name.clone(),
                })
                .collect(),
            catalog,
        }
    }

    pub fn sources(&self) -> Vec<LanguageSource<'_>> {
        let selected = &self.catalog.languages[&self.locale];
        let mut sources = vec![selected.source()];
        if self.locale != "en" {
            sources.push(self.catalog.languages["en"].source());
        }
        sources
    }

    pub fn format(&self, key: &str, args: Option<&FluentArgs<'_>>) -> Option<String> {
        self.catalog.languages[&self.locale]
            .format(key, args)
            .or_else(|| {
                (self.locale != "en")
                    .then(|| self.catalog.languages["en"].format(key, args))
                    .flatten()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_catalogs_preserve_source_locale_and_fallback() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        std::fs::write(
            dir.join("en.ftl"),
            "language-name = English\nlanguage-direction = ltr\ncount = { $n ->\n    [one] one\n   *[other] other\n}\nwelcome = Welcome { $name }\n",
        )?;
        std::fs::write(
            dir.join("fa.ftl"),
            "language-name = Persian\nlanguage-direction = rtl\ncount = { $n ->\n    [one] singular\n   *[other] plural\n}\n",
        )?;
        std::fs::write(
            dir.join("ar.ftl"),
            "language-name = Arabic\nlanguage-direction = rtl\n",
        )?;
        std::fs::write(dir.join("de.ftl"), "not a fluent message")?;
        let catalog = Arc::new(Catalog::read(dir)?);
        let fa = Translation::select(Arc::clone(&catalog), "fa");
        assert_eq!(fa.direction, "rtl");
        assert_eq!(
            fa.sources()
                .iter()
                .map(|source| source.locale)
                .collect::<Vec<_>>(),
            ["fa", "en"]
        );
        assert!(fa.options.iter().any(|option| option.code == "ar"));
        assert!(!fa.options.iter().any(|option| option.code == "de"));
        let mut args = FluentArgs::new();
        for (number, expected_en, expected_fa) in [
            (0, "other", "singular"),
            (1, "one", "singular"),
            (2, "other", "plural"),
        ] {
            args.set("n", number);
            assert_eq!(
                fa.format("count", Some(&args)).as_deref(),
                Some(expected_fa)
            );
            let ar = Translation::select(Arc::clone(&catalog), "ar");
            assert_eq!(
                ar.format("count", Some(&args)).as_deref(),
                Some(expected_en)
            );
        }
        args.set("name", "A & B");
        let welcome = fa.format("welcome", Some(&args)).unwrap();
        assert!(welcome.contains("\u{2068}A & B\u{2069}"));
        assert_eq!(fa.format("welcome", None), None);
        assert_eq!(Translation::select(catalog, "missing").locale, "en");
        Ok(())
    }

    #[test]
    fn shipped_catalogs_have_matching_required_keys() -> Result<()> {
        let catalog = Catalog::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("resources/lang")
                .as_path(),
        )?;
        assert_eq!(catalog.languages["fa"].direction, "rtl");
        for (prefix, values) in [
            (
                "phase",
                "review_required prepared in_progress migrating switching activation_pending capturing restoring capture_verified restore_verified verified cancelled",
            ),
            (
                "service",
                "active inactive failed activating deactivating reloading",
            ),
            ("publication", "unknown recovery unpublished confirmed"),
            ("kind", "update capture restore"),
            ("effect", "update capture restore"),
        ] {
            for value in values.split_whitespace() {
                let key = format!("operations_{prefix}_{value}");
                for locale in ["en", "fa"] {
                    assert!(
                        catalog.languages[locale].format(&key, None).is_some(),
                        "{locale}: {key}"
                    );
                }
            }
        }
        for key in [
            "sign_in",
            "save_draft",
            "association_session_unconfirmed",
            "session_transition_conflict",
        ] {
            assert!(catalog.languages["en"].format(key, None).is_some(), "{key}");
            assert!(catalog.languages["fa"].format(key, None).is_some(), "{key}");
        }
        Ok(())
    }
}
