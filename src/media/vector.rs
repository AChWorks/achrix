// SPDX-License-Identifier: MPL-2.0
//! Standalone static Media only. Theme code uses the separate Theme policy.
//! Rebuild from a parsed tree so declarations, comments, metadata and foreign
//! namespaces never become part of the public SVG.
use super::codec::ImageInfo;
use roxmltree::{Document, Node};
use std::{error::Error, fs, path::Path};
type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const SVG: &str = "http://www.w3.org/2000/svg";
const XLINK: &str = "http://www.w3.org/1999/xlink";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const UNSAFE: &str = "SVG needs a self-contained static representation";

pub(super) fn recognize(path: &Path) -> bool {
    let Ok(data) = fs::read_to_string(path) else {
        return false;
    };
    Document::parse(&data).is_ok_and(|doc| doc.root_element().has_tag_name((SVG, "svg")))
}

fn dimension(s: &str) -> Option<f64> {
    let s = s.trim();
    s.strip_suffix("px")
        .unwrap_or(s)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)
}
fn dimensions(n: Node<'_, '_>) -> Result<ImageInfo> {
    let vb = n.attribute("viewBox").and_then(|value| {
        let values: Vec<_> = value
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|v| !v.is_empty())
            .collect();
        if values.len() != 4 {
            return None;
        }
        Some((dimension(values[2])?, dimension(values[3])?))
    });
    let w = n.attribute("width").and_then(dimension);
    let h = n.attribute("height").and_then(dimension);
    let (width, height) = match (w, h, vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((a, b))) => (w, w * b / a),
        (None, Some(h), Some((a, b))) => (h * a / b, h),
        (None, None, Some(size)) => size,
        _ => return Err("SVG has no intrinsic dimensions".into()),
    };
    if !width.is_finite()
        || !height.is_finite()
        || width > i32::MAX as f64
        || height > i32::MAX as f64
    {
        return Err(UNSAFE.into());
    }
    Ok(ImageInfo {
        width: width.round().max(1.) as u32,
        height: height.round().max(1.) as u32,
    })
}

fn fragment(v: &str) -> bool {
    v.strip_prefix('#').is_some_and(|id| {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
    })
}
fn local_style(v: &str) -> bool {
    let folded = v.to_ascii_lowercase();
    if [
        "@",
        "\\",
        "/*",
        "animation",
        "transition",
        "image-set(",
        "image(",
        "src(",
        "expression(",
        "javascript:",
        "-moz-binding",
    ]
    .iter()
    .any(|x| folded.contains(x))
    {
        return false;
    }
    let mut rest = folded.as_str();
    while let Some((_, tail)) = rest.split_once("url(") {
        let Some((target, remain)) = tail.split_once(')') else {
            return false;
        };
        if !fragment(target.trim().trim_matches(['\'', '"'])) {
            return false;
        }
        rest = remain;
    }
    true
}
fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

fn element(tag: &str) -> bool {
    matches!(
        tag,
        "svg"
            | "g"
            | "defs"
            | "symbol"
            | "use"
            | "title"
            | "desc"
            | "style"
            | "circle"
            | "ellipse"
            | "line"
            | "path"
            | "polygon"
            | "polyline"
            | "rect"
            | "text"
            | "tspan"
            | "textPath"
            | "linearGradient"
            | "radialGradient"
            | "stop"
            | "clipPath"
            | "mask"
            | "marker"
            | "pattern"
            | "filter"
            | "feBlend"
            | "feColorMatrix"
            | "feComponentTransfer"
            | "feFuncA"
            | "feFuncR"
            | "feFuncG"
            | "feFuncB"
            | "feComposite"
            | "feConvolveMatrix"
            | "feDiffuseLighting"
            | "feDisplacementMap"
            | "feDistantLight"
            | "feDropShadow"
            | "feFlood"
            | "feGaussianBlur"
            | "feMerge"
            | "feMergeNode"
            | "feMorphology"
            | "feOffset"
            | "fePointLight"
            | "feSpecularLighting"
            | "feSpotLight"
            | "feTile"
            | "feTurbulence"
    )
}

fn sanitized(data: &str) -> Result<(String, ImageInfo)> {
    let doc = Document::parse(data)?;
    let root = doc.root_element();
    if !root.has_tag_name((SVG, "svg")) || doc.descendants().any(|n| n.is_pi()) {
        return Err(UNSAFE.into());
    }
    let info = dimensions(root)?;
    let mut out = String::new();
    let mut stack = vec![(root, true)];
    while let Some((n, open)) = stack.pop() {
        if !open {
            out.push_str("</");
            out.push_str(n.tag_name().name());
            out.push('>');
        } else if n.is_text() {
            escape(n.text().unwrap_or_default(), &mut out);
        } else if n.is_element() && !n.has_tag_name((SVG, "metadata")) {
            let tag = n.tag_name();
            if tag.namespace() != Some(SVG) || !element(tag.name()) {
                return Err(UNSAFE.into());
            }
            out.push('<');
            out.push_str(tag.name());
            if n == root {
                out.push_str(r#" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink""#)
            }
            for a in n.attributes() {
                let name = a.name();
                let value = a.value();
                let prefix = match (a.namespace(), name) {
                    (None, _) => "",
                    (Some(XLINK), "href") => "xlink:",
                    (Some(XML), "space" | "lang") => "xml:",
                    _ => return Err(UNSAFE.into()),
                };
                let normalized = name.to_ascii_lowercase();
                if normalized.starts_with("on")
                    || matches!(
                        normalized.as_str(),
                        "src" | "base" | "target" | "externalresourcesrequired"
                    )
                    || (normalized == "href" && !fragment(value))
                    || !local_style(value)
                {
                    return Err(UNSAFE.into());
                }
                out.push(' ');
                out.push_str(prefix);
                out.push_str(name);
                out.push_str("=\"");
                escape(value, &mut out);
                out.push('"');
            }
            out.push('>');
            stack.push((n, false));
            if n.has_tag_name((SVG, "style")) {
                if n.children().any(|c| c.is_element()) {
                    return Err(UNSAFE.into());
                }
                let css = n
                    .children()
                    .filter(|c| c.is_text())
                    .filter_map(|c| c.text())
                    .collect::<String>();
                if !local_style(&css) {
                    return Err(UNSAFE.into());
                }
                escape(&css, &mut out);
            } else {
                stack.extend(n.children().rev().map(|c| (c, true)));
            }
        }
    }
    Ok((out, info))
}
pub(super) fn clean(source: &Path, destination: &Path) -> Result<ImageInfo> {
    let (output, info) = sanitized(&fs::read_to_string(source)?)?;
    fs::write(destination, output)?;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_vector_preserves_geometry_and_private_metadata_stays_out() {
        let (s,info)=sanitized(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20" width="80px"><metadata>private</metadata><!--private--><defs><linearGradient id="x"/></defs><path fill="url(#x)" d="M0 0h40v20z"/><text>سلام &amp; سلام</text></svg>"##).unwrap();
        assert_eq!((info.width, info.height), (80, 40));
        assert!(!s.contains("private"));
        assert!(s.contains("url(#x)") && s.contains("سلام &amp; سلام"));
        Document::parse(&s).unwrap();
    }

    #[test]
    fn active_animated_or_external_svg_remains_private() {
        for child in [
            r#"<script/>"#,
            r#"<image href="https://example.org/a.png"/>"#,
            r#"<use href="https://example.org/a.svg#x"/>"#,
            r#"<rect onload="run()"/>"#,
            r#"<animate/>"#,
            r#"<foreignObject/>"#,
            r#"<style>@import 'external.css'</style>"#,
            r#"<g style="fill:url(https://example.org)"/>"#,
            r#"<g xml:base="https://example.org"/>"#,
            r#"<path style="animation: pulse 1s"/>"#,
        ] {
            assert!(
                sanitized(&format!(
                    r#"<svg xmlns="{SVG}" viewBox="0 0 1 1">{child}</svg>"#
                ))
                .is_err()
            );
        }
    }
}
