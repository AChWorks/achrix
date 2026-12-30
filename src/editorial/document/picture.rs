// SPDX-License-Identifier: MPL-2.0
//! Typed public Media URLs. No private path or raw markup is stored with a card.
use super::attribute;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub url: String,
    pub mime: String,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Picture {
    pub fallback: Candidate,
    pub variants: Vec<Candidate>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Thumbnail {
    pub picture: Picture,
    pub alt: String,
}

#[derive(Clone, Copy)]
pub(crate) enum Slot {
    Content,
    Thumbnail,
}

// A browser stops at the first supported source, even if that format is
// available only at a small width. Keep the higher resolution fallback
// reachable on wider and high-density displays.
fn coverage(width: i32, card: bool) -> String {
    (1..=3)
        .map(|density| {
            let pixels = width / density;
            let max_width = if card && pixels >= 240 {
                String::new()
            } else {
                format!("(max-width: {pixels}px) and ")
            };
            format!("{max_width}(max-resolution: {density}dppx)")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn candidates(out: &mut String, items: &BTreeMap<i32, &str>, sizes: &str) {
    let srcset = items
        .iter()
        .map(|(width, url)| format!("{url} {width}w"))
        .collect::<Vec<_>>()
        .join(", ");
    attribute(out, "srcset", &srcset);
    attribute(out, "sizes", sizes);
}

impl Picture {
    pub(crate) fn render(
        &self,
        alt: &str,
        slot: Slot,
        priority: bool,
        custom_layout: bool,
    ) -> String {
        let fallback = &self.fallback;
        let mut groups = BTreeMap::<&str, BTreeMap<i32, &str>>::new();
        for image in self.variants.iter().chain([fallback]) {
            groups
                .entry(&image.mime)
                .or_default()
                .insert(image.width, &image.url);
        }
        let default = groups
            .remove(fallback.mime.as_str())
            .expect("fallback included");
        // The built-in styles constrain the column and thumbnail width.
        // Author styles may be full-bleed. Lazy images use their actual
        // layout size in browsers supporting sizes=auto.
        let card = matches!(slot, Slot::Thumbnail) && !custom_layout;
        let size = if custom_layout {
            "100vw"
        } else if card {
            "min(240px, calc(100vw - 6rem))"
        } else {
            "min(72ch, calc(100vw - 3rem))"
        };
        let sizes = if priority {
            size.into()
        } else {
            format!("auto, {size}")
        };
        let mut out = String::from(if matches!(slot, Slot::Thumbnail) {
            r#"<picture class="achrix-thumbnail">"#
        } else {
            "<picture>"
        });
        // AVIF and WebP precede the universal fallback. Widths within a
        // format are sorted independently of preparation completion order.
        for mime in ["image/avif", "image/webp"] {
            if let Some(items) = groups.get(mime) {
                out.push_str("<source");
                attribute(&mut out, "type", mime);
                if let Some((&max, _)) = items.last_key_value()
                    && max < fallback.width
                {
                    attribute(&mut out, "media", &coverage(max, card));
                }
                candidates(&mut out, items, &sizes);
                out.push('>');
            }
        }
        out.push_str("<img");
        attribute(&mut out, "src", &fallback.url);
        attribute(&mut out, "alt", alt);
        attribute(&mut out, "width", &fallback.width.to_string());
        attribute(&mut out, "height", &fallback.height.to_string());
        if default.len() > 1 {
            candidates(&mut out, &default, &sizes);
        }
        if priority {
            out.push_str(r#" loading="eager" fetchpriority="high""#);
        } else {
            out.push_str(r#" loading="lazy" decoding="async""#);
        }
        out.push_str("></picture>");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editorial::document::Document;
    use serde_json::json;
    use url::Url;

    fn candidate(mime: &str, width: i32) -> Candidate {
        Candidate {
            width,
            height: width / 2,
            mime: mime.into(),
            url: format!(
                "https://example.org/{}.{}",
                width,
                mime.split_once('/').unwrap().1
            ),
        }
    }

    #[test]
    fn featured_and_inline_share_candidates_but_not_alt_or_priority() {
        let feature = json!({"mediaId":"10000000-0000-4000-8000-000000000004","sourceRevision":"10000000-0000-4000-8000-000000000005","alt":"Cover <&>"});
        let mut inline = feature.clone();
        inline["alt"] = json!("متن");
        let value = json!({"type":"doc","attrs":{"featuredImage":feature},"content":[{"type":"mediaReference","attrs":inline}]});
        let doc = Document::parse(1, &value).unwrap();
        let picture = Picture {
            fallback: candidate("image/jpeg", 1600),
            variants: vec![
                candidate("image/webp", 1600),
                candidate("image/jpeg", 360),
                candidate("image/avif", 800),
                candidate("image/webp", 360),
            ],
        };
        let url = Url::parse("https://example.org/post").unwrap();
        let set = BTreeMap::from([(doc.references().first().unwrap().clone(), picture.clone())]);
        let (body, thumbnail) = doc.render_public(&url, &set, false, None).unwrap();
        assert!(
            body.featured
                .starts_with("<figure><picture><source type=\"image/avif\" media=\"")
        );
        assert!(
            body.featured
                .contains("(max-width: 400px) and (max-resolution: 2dppx)")
        );
        assert!(body.featured.contains(r#"type="image/webp" srcset="https://example.org/360.webp 360w, https://example.org/1600.webp 1600w""#));
        assert!(body.featured.contains(r#"alt="Cover &lt;&amp;&gt;" width="1600" height="800" srcset="https://example.org/360.jpeg 360w, https://example.org/1600.jpeg 1600w""#));
        assert!(
            body.featured
                .contains(r#"loading="eager" fetchpriority="high""#)
        );
        assert!(!body.content.contains("fetchpriority"));
        assert!(body.content.contains(r#"alt="متن""#));
        assert!(body.content.contains(r#"loading="lazy""#));
        assert!(body.content.contains(r#"sizes="auto, "#));
        let thumbnail = thumbnail.unwrap();
        assert_eq!(thumbnail.alt, "Cover <&>");
        assert_eq!(thumbnail.picture, picture);
        let mut no_cover = value;
        no_cover["attrs"] = json!({});
        let (body, thumbnail) = Document::parse(1, &no_cover)
            .unwrap()
            .render_public(&url, &set, false, None)
            .unwrap();
        assert!(thumbnail.is_none());
        assert!(body.content.contains(r#"fetchpriority="high""#));
    }
}
