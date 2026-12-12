// SPDX-License-Identifier: MPL-2.0
//! Resolve only the generated entry assets. They use the exact management
//! address, so nested sites do not need a global reserved asset path.
use crate::sites::{binding::Binding, ingress::current_management};
use laravel::{
    Error, Result,
    http::{File, IntoResponse, Method, Next, Request, Response, middleware},
};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Deserialize)]
struct Entry {
    file: String,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    imports: Vec<String>,
    #[serde(default, rename = "dynamicImports")]
    dynamic_imports: Vec<String>,
}

pub(super) struct Assets {
    pub script: String,
    pub css: Vec<String>,
}

impl Assets {
    pub(super) fn load() -> Result<Self> {
        let path = laravel::config()
            .app
            .public_path("build/.vite/manifest.json");
        let bytes = std::fs::read(&path).map_err(|e| {
            Error::msg(format!(
                "Management build manifest unavailable; run npm run build: {e}"
            ))
        })?;
        let mut manifest: BTreeMap<String, Entry> = serde_json::from_slice(&bytes)
            .map_err(|e| Error::msg(format!("Invalid management build manifest: {e}")))?;
        let entry = manifest
            .remove("resources/js/app.tsx")
            .ok_or_else(|| Error::msg("Management entry is missing from the build manifest"))?;
        // This initial shell uses one statically imported JS entry and CSS.
        // Qualify chunk resolution when the UI introduces split bundles.
        if !entry.imports.is_empty() || !entry.dynamic_imports.is_empty() {
            return Err(Error::msg(
                "Management build contains unqualified split bundles",
            ));
        }
        fn output(file: &str, extension: &str) -> Result<()> {
            let valid = file.strip_prefix("assets/").is_some_and(|name| {
                !name.is_empty()
                    && name.ends_with(extension)
                    && !name.contains('/')
                    && !name.contains('\\')
                    && !name.starts_with('.')
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            });
            if !valid {
                return Err(Error::msg("Invalid generated management asset name"));
            }
            Ok(())
        }
        output(&entry.file, ".js")?;
        for file in &entry.css {
            output(file, ".css")?;
        }
        Ok(Self {
            script: entry.file,
            css: entry.css,
        })
    }

    pub(super) fn url(binding: &Binding, file: &str) -> String {
        let mut url = url::Url::parse(&binding.address()).expect("validated binding");
        url.query_pairs_mut().append_pair("asset", file);
        url.to_string()
    }

    fn file(&self, requested: &str) -> Option<PathBuf> {
        // Do not resolve a client-supplied filesystem path. Only select one
        // of the exact trusted Vite manifest values.
        let file = std::iter::once(&self.script)
            .chain(self.css.iter())
            .find(|file| file.as_str() == requested)?;
        Some(laravel::config().app.public_path("build").join(file))
    }
}

pub(super) fn verify_setup_resources() -> Result<()> {
    let assets = Assets::load()?;
    for file in std::iter::once(&assets.script).chain(assets.css.iter()) {
        let path = laravel::config().app.public_path("build").join(file);
        if !path.is_file() {
            return Err(Error::msg(format!(
                "Management build asset unavailable: {file}"
            )));
        }
        std::fs::File::open(path)
            .map_err(|e| Error::msg(format!("Cannot open management build asset {file}: {e}")))?;
    }
    Ok(())
}

#[middleware]
pub async fn serve_asset(request: Request, next: Next) -> Result<Response> {
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        let asset = request.uri().query().and_then(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "asset")
                .map(|(_, value)| value.into_owned())
        });
        if let Some(asset) = asset {
            let binding = current_management()?.binding;
            if !binding.is_address_path(request.path())? {
                return Ok(next.run(request).await);
            }
            let file = Assets::load()?
                .file(&asset)
                .ok_or_else(|| laravel::abort(404))?;
            return Ok(File::new(file)
                .with_header("cache-control", "public, max-age=31536000, immutable")
                .into_response());
        }
    }
    Ok(next.run(request).await)
}
