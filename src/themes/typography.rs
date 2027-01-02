// SPDX-License-Identifier: MPL-2.0
//! The same original WOFF2 serves management, static sites and private previews.
use std::sync::LazyLock;

pub(crate) const FONT: &[u8] = include_bytes!("../../resources/fonts/vazirmatn/Vazirmatn-NL.woff2");
pub(crate) static NAME: LazyLock<String> =
    LazyLock::new(|| format!("vazirmatn-{}.woff2", crate::digest::bytes(FONT)));

// Only the exact management address serves this asset. A query-only URL
// works for both site and Control, including nested management paths.
pub(crate) fn management_css() -> String {
    face(&format!("?asset={}", NAME.as_str()))
}

pub(crate) fn site_css(base: &url::Url) -> laravel::Result<String> {
    let url = base.join(NAME.as_str())?;
    Ok(face(url.path()))
}

// Only application-generated URLs appear here. Keep Latin glyphs and digits
// in their existing families, including in mixed-language controls.
fn face(path: &str) -> String {
    format!(
        r#"@font-face{{font-family:Vazirmatn;src:url("{path}") format("woff2");font-style:normal;font-weight:100 900;font-display:swap;unicode-range:U+0600-06FF,U+0750-077F,U+08A0-08FF,U+FB50-FDFF,U+FE70-FEFF}}"#
    )
}
