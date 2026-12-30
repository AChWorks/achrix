// SPDX-License-Identifier: MPL-2.0
//! Standalone static Media only. Theme code uses the separate Theme policy.
//! Rebuild from a parsed tree so declarations, comments, metadata and foreign
//! namespaces never become part of the public SVG.
use super::codec::ImageInfo;
use roxmltree::{Document, Node};
use std::{collections::BTreeSet, error::Error, fs, path::Path};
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
// Examine CSS tokens, including escapes. Quoted labels, classes and paint
// server IDs can legitimately contain words such as "animation". Restarting
// the parser at the next token walks nested groups without recursive descent.
fn local_style(
    mut css: &str,
    references_attributes: &mut bool,
    private_names: &BTreeSet<&str>,
) -> Result<String> {
    let mut output = String::with_capacity(css.len());
    use cssparser::{Parser, Token};
    loop {
        let mut parser = Parser::new(css);
        let Ok(token) = parser.next_including_whitespace_and_comments() else {
            return Ok(output);
        };
        let mut comment = false;
        match token {
            Token::Comment(_) => comment = true,
            Token::Ident(name) | Token::Hash(name) | Token::IDHash(name)
                if private_names.contains(name.as_ref()) =>
            {
                return Err(UNSAFE.into());
            }
            Token::Ident(name) => {
                let name = name.to_ascii_lowercase();
                let property = name.strip_prefix("-webkit-").unwrap_or(&name);
                if (matches!(
                    property,
                    "animation" | "transition" | "-moz-binding" | "behavior"
                ) || property.starts_with("animation-")
                    || property.starts_with("transition-"))
                    && parser.try_parse(|p| p.expect_colon()).is_ok()
                {
                    return Err(UNSAFE.into());
                }
            }
            Token::AtKeyword(name)
                if !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "media" | "supports" | "layer" | "container" | "scope"
                ) =>
            {
                return Err(UNSAFE.into());
            }
            Token::UnquotedUrl(url) if !fragment(url) => return Err(UNSAFE.into()),
            Token::BadUrl(_) | Token::BadString(_) => return Err(UNSAFE.into()),
            Token::SquareBracketBlock => *references_attributes = true,
            Token::Function(name) => match name.to_ascii_lowercase().as_str() {
                "url" => {
                    let local: std::result::Result<_, cssparser::ParseError<()>> = parser
                        .parse_nested_block(|value| {
                            value.expect_string_cloned().map_err(Into::into)
                        });
                    let target = local.map_err(|_| UNSAFE)?;
                    if !fragment(&target) {
                        return Err(UNSAFE.into());
                    }
                    // Exact CSS attribute selectors can depend on the original
                    // quote style and spacing. Rewrite only to redact comments.
                    let (raw, rest) = css.split_at(parser.position().byte_index());
                    if raw.contains("/*") {
                        output.push_str(&format!(r#"url("{target}")"#));
                        css = rest;
                        continue;
                    }
                }
                "attr" | "has" => *references_attributes = true,
                "src" | "image" | "image-set" | "-webkit-image-set" | "expression" | "paint" => {
                    return Err(UNSAFE.into());
                }
                _ => {}
            },
            _ => {}
        }
        let (raw, rest) = css.split_at(parser.position().byte_index());
        output.push_str(if comment { "/**/" } else { raw });
        css = rest;
    }
}

fn presentation(name: &str) -> bool {
    matches!(
        name,
        "style"
            | "fill"
            | "stroke"
            | "mask"
            | "clip-path"
            | "filter"
            | "cursor"
            | "marker"
            | "marker-start"
            | "marker-mid"
            | "marker-end"
            | "color-profile"
    )
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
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
    let private_names: BTreeSet<&str> = doc
        .descendants()
        .filter(|n| n.has_tag_name((SVG, "metadata")))
        .flat_map(|n| [n.attribute("class"), n.attribute("id")])
        .flatten()
        .flat_map(str::split_ascii_whitespace)
        .collect();
    let mut stripped = false;
    let mut references_attributes = false;
    let mut stack = vec![(root, true)];
    while let Some((n, open)) = stack.pop() {
        if !open {
            out.push_str("</");
            out.push_str(n.tag_name().name());
            out.push('>');
        } else if n.is_text() {
            escape(n.text().unwrap_or_default(), &mut out);
        } else if n.has_tag_name((SVG, "metadata")) {
            // Preserve sibling indices for selectors such as :nth-child.
            // Content and attributes are private, including foreign namespaces.
            let nonempty = n.children().any(|c| c.is_text() || c.is_element());
            out.push_str(if nonempty {
                "<metadata>.</metadata>"
            } else {
                "<metadata/>"
            });
            stripped = true;
        } else if n.is_element() {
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
                if normalized.starts_with("data-") {
                    stripped = true;
                    continue;
                }
                if normalized.starts_with("on")
                    || matches!(
                        normalized.as_str(),
                        "src" | "base" | "target" | "externalresourcesrequired"
                    )
                    || (normalized == "href" && !fragment(value))
                {
                    return Err(UNSAFE.into());
                }
                out.push(' ');
                out.push_str(prefix);
                out.push_str(name);
                out.push_str("=\"");
                if presentation(&normalized) {
                    let clean = local_style(value, &mut references_attributes, &private_names)?;
                    stripped |= clean != value;
                    escape(&clean, &mut out);
                } else {
                    escape(value, &mut out);
                }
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
                escape(
                    &local_style(&css, &mut references_attributes, &private_names)?,
                    &mut out,
                );
            } else {
                stack.extend(n.children().rev().map(|c| (c, true)));
            }
        }
    }
    if stripped && references_attributes {
        // Metadata-dependent selectors could change the picture.
        return Err(UNSAFE.into());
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
    fn labels_and_fragment_names_are_not_css_declarations() {
        let (clean,_)=sanitized(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
          <style>.transition-logo {fill:url('#animation-blue')}</style>
          <defs><linearGradient id="animation-blue"/></defs>
          <rect id="animation-logo" class="transition-logo" aria-label="Design @ A" width="10" height="10" data-private-note="draft123"/>
        </svg>"##).unwrap();
        assert!(
            clean.contains("animation-logo")
                && clean.contains("transition-logo")
                && clean.contains("Design @ A")
        );
        assert!(!clean.contains("draft123"));
    }

    #[test]
    fn retain_selector_structure_without_metadata_or_css_notes() {
        let (text,_)=sanitized(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><style>metadata:empty + rect{fill:red}/*draft*/</style><metadata>draft</metadata><rect width="10" height="10" style="opacity:1/*draft*/"/></svg>"#).unwrap();
        assert!(!text.contains("draft"));
        assert!(text.contains("<metadata>.</metadata>"));
        assert!(text.contains("opacity:1/**/"));
    }

    #[test]
    fn preserve_paint_attribute_spelling_for_exact_selectors() {
        let (text,_)=sanitized(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><style>rect[fill="url('#g')"]{fill:red}</style><rect fill="url('#g')" width="10" height="10"/></svg>"##).unwrap();
        let doc = Document::parse(&text).unwrap();
        assert_eq!(
            doc.root_element()
                .last_element_child()
                .unwrap()
                .attribute("fill"),
            Some("url('#g')")
        );
    }

    #[test]
    fn active_animated_or_external_svg_remains_private() {
        for child in [
            r#"<style>[data-v]{fill:red}</style><rect data-v="private"/>"#,
            r#"<path style="anim\61 tion-name:pulse"/>"#,
            r#"<g style="fill:u\72l('https://example.org')"/>"#,
            r#"<path style="transition-property:fill"/>"#,
            r#"<metadata class="private"/><style>metadata.private + rect {fill:red}</style><rect/>"#,
            r#"<metadata id="private"/><style>#private + rect {fill:red}</style><rect/>"#,
            r#"<style>rect[style="opacity:1/*private*/"] {fill:red}</style><rect style="opacity:1/*private*/"/>"#,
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
                .is_err(),
                "{child}"
            );
        }
    }
}
