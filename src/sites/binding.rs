// SPDX-License-Identifier: MPL-2.0
//! Canonical configured address and segment-based route ownership. A binding
//! is not a browser trust boundary or an authorization grant.
use laravel::{Error, Result};
use percent_encoding::percent_decode_str;
use url::Url;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    origin: String,
    base_path: String,
}

impl Binding {
    pub fn parse(address: &str) -> Result<Self> {
        let url = Url::parse(address).map_err(|_| Error::msg("Invalid HTTP(S) binding"))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::msg(
                "Expected an HTTP(S) binding without credentials, query or fragment",
            ));
        }
        Ok(Self {
            origin: url.origin().ascii_serialization(),
            base_path: normalize_path(url.path())?,
        })
    }

    pub fn from_parts(origin: &str, base_path: &str) -> Result<Self> {
        let mut binding = Self::parse(origin)?;
        if binding.base_path != "/" {
            return Err(Error::msg("Expected an HTTP(S) origin without a base path"));
        }
        binding.base_path = normalize_path(base_path)?;
        Ok(binding)
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Cookie hostname boundary is stricter than a browser origin: ports
    /// and schemes cannot independently scope a host-only cookie.
    pub(crate) fn hostname(&self) -> String {
        Url::parse(&self.origin)
            .expect("validated origin")
            .host_str()
            .expect("validated host")
            .trim_end_matches('.')
            .to_owned()
    }
    pub fn base_path(&self) -> &str {
        &self.base_path
    }

    pub fn address(&self) -> String {
        format!("{}{}", self.origin, self.base_path)
    }

    /// Whether a request names the exact configured management address.
    pub(crate) fn is_address_path(&self, path: &str) -> Result<bool> {
        Ok(normalize_path(path)? == self.base_path)
    }

    // The caller supplies a normalized request path, not an arbitrary URL.
    pub(crate) fn owns(&self, path: &str) -> bool {
        self.base_path == "/"
            || path == self.base_path
            || path
                .strip_prefix(&self.base_path)
                .is_some_and(|tail| tail.starts_with('/'))
    }
}

/// Read-only first-use binding preview, without a topology or database.
/// The same parser owns the subsequent native registration. This preview
/// does not grant ownership or replace the actual catalog review.
pub fn installation_preview(
    public: &str,
    management: &str,
    preview: Option<&str>,
) -> Result<serde_json::Value> {
    let public = Binding::parse(public)?;
    let management = Binding::parse(management)?;
    let mut hosts = std::collections::BTreeSet::from([public.hostname(), management.hostname()]);
    let mut result = serde_json::json!({
        "public_url": public.address(),
        "management_url": management.address(),
    });
    if let Some(url) = preview {
        let preview = Binding::from_parts(url, "/")?;
        hosts.insert(preview.hostname());
        if hosts.len() != 3
            || [&public, &management, &preview]
                .iter()
                .any(|b| !b.origin().starts_with("https://"))
        {
            return Err(Error::msg(
                "Use three separate HTTPS hostnames for website, management and Theme preview",
            ));
        }
        result["preview_url"] = preview.origin().into();
    }
    result["hosts"] = serde_json::json!(hosts);
    Ok(result)
}

pub(super) fn request_origin(origin: &str) -> Result<String> {
    Ok(Binding::from_parts(origin, "/")?.origin)
}

// Normalize by URL segment, never by a raw string prefix. Paths which would
// require a different interpretation by another routing/serving layer are
// outside this verified representation. A trailing slash denotes the same
// binding; the original request remains available to native routing.
pub(crate) fn normalize_path(path: &str) -> Result<String> {
    let invalid = || Error::msg("Invalid or ambiguous binding path");
    let Some(path) = path.strip_prefix('/') else {
        return Err(invalid());
    };
    if path.is_empty() {
        return Ok("/".into());
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.is_empty() {
        return Err(invalid());
    }
    let mut canonical = Url::parse("https://binding.invalid/").expect("constant URL");
    {
        let mut parts = canonical.path_segments_mut().expect("HTTP URL");
        parts.clear();
        for raw in path.split('/') {
            if raw.is_empty() || raw.contains(['?', '#']) {
                return Err(invalid());
            }
            let bytes = raw.as_bytes();
            for (i, b) in bytes.iter().enumerate() {
                if *b == b'%'
                    && !bytes
                        .get(i + 1..i + 3)
                        .is_some_and(|p| p.iter().all(u8::is_ascii_hexdigit))
                {
                    return Err(invalid());
                }
            }
            let segment = percent_decode_str(raw)
                .decode_utf8()
                .map_err(|_| invalid())?;
            if matches!(segment.as_ref(), "." | "..")
                || segment.contains(['/', '\\'])
                || segment.chars().any(char::is_control)
            {
                return Err(invalid());
            }
            parts.push(&segment);
        }
    }
    Ok(canonical.path().to_owned())
}

#[cfg(test)]
mod installer_tests {
    use super::*;

    #[test]
    fn custom_theme_setup_previews_canonical_dedicated_origins() {
        let site = "https://example.test";
        let admin = "https://admin.example.test/management";
        let plan =
            installation_preview(site, admin, Some("https://Preview.Example.test:443/")).unwrap();
        assert_eq!(plan["preview_url"], "https://preview.example.test");
        assert_eq!(
            plan["hosts"],
            serde_json::json!(["admin.example.test", "example.test", "preview.example.test"])
        );
        for invalid in [
            "https://example.test:9443",
            "https://admin.example.test.",
            "https://preview.example.test/path",
            "http://preview.example.test",
        ] {
            assert!(installation_preview(site, admin, Some(invalid)).is_err());
        }
        let simple = installation_preview(site, "https://example.test/management", None).unwrap();
        assert!(simple.get("preview_url").is_none());
        assert_eq!(simple["hosts"], serde_json::json!(["example.test"]));
    }
}
