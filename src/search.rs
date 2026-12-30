// SPDX-License-Identifier: MPL-2.0
//! Shared Persian and English matching. Original content is never rewritten.
pub(crate) fn fold(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '\u{200c}' | '\u{200d}'))
        .map(|c| match c {
            'ي' | 'ى' => 'ی',
            'ك' => 'ک',
            other => other,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) fn head_key(title: &str, route: &str, body: &str) -> String {
    // Never match across fields or unrelated paragraphs.
    let mut key = fold(title);
    let decoded = percent_encoding::percent_decode_str(route).decode_utf8_lossy();
    for line in std::iter::once(route)
        .chain((decoded != route).then_some(decoded.as_ref()))
        .chain(body.lines())
    {
        key.push('\n');
        key.push_str(&fold(line));
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fold_fields_independently() {
        let key = head_key("My Title", "/مسير", "كتاب‌هاي فارسی\nKeyStone_7%");
        for term in ["my title", "/مسیر", "کتاب های فارسی", "keystone_7%"] {
            assert!(key.contains(&fold(term)));
        }
        for term in ["keyStoneX7%", "title/", "فارسیkey"] {
            assert!(!key.contains(&fold(term)));
        }
    }
}
