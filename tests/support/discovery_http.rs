// SPDX-License-Identifier: MPL-2.0
//! Check the selected tree, and its actual native HTTP projection when enabled.
use super::publication_http::PublicHttp;
use app::publication::tree::Tree;
use laravel::Result;
use std::fs;

fn read(http: &PublicHttp, path: &str) -> String {
    let r = http.request(path, &[]);
    assert_eq!(r.status, 200, "{path}");
    if path.contains("?q=") {
        assert_eq!(r.header("x-robots-tag"), Some("noindex"));
    }
    String::from_utf8(r.body).unwrap()
}
pub(super) fn first(
    tree: &Tree,
    root: uuid::Uuid,
    id: &str,
    html: &str,
    image: &str,
    http: Option<&PublicHttp>,
) -> Result<()> {
    assert!(html.contains("role=\"search\""));
    assert!(html.contains("?feed=rss") && html.contains("og:image"));
    let rss = fs::read_to_string(tree.artifact_path(root, "//achrix/rss", "xml")?)?;
    let feed = roxmltree::Document::parse(&rss).unwrap();
    assert!(
        feed.descendants()
            .any(|n| n.has_tag_name("title") && n.text() == Some("Editorial <fixture>"))
    );
    let map = fs::read_to_string(tree.artifact_path(
        root,
        &format!("/_achrix/sitemaps/{}/1.xml", &id[..2]),
        "xml",
    )?)?;
    let map = roxmltree::Document::parse(&map).unwrap();
    assert!(map.descendants().any(|n| {
        n.has_tag_name(("http://www.google.com/schemas/sitemap-image/1.1", "loc"))
            && n.text() == Some(image)
    }));
    if let Some(http) = http {
        assert_eq!(read(http, "/?feed=rss"), rss);
        for term in [
            "EDITORIAL",
            "fixture-publication",
            "%D9%85%D8%AA%D9%86+%D9%81%D8%A7%D8%B1%D8%B3%D9%8A",
        ] {
            let found = read(http, &format!("/?q={term}"));
            assert!(
                found.contains("href=\"/fixture-publication\"")
                    && found.contains("Editorial &lt;fixture&gt;"),
                "{term}"
            );
        }
        let missing = read(http, "/?q=%3Cscript%3E");
        assert!(!missing.contains("<script>") && missing.contains("&lt;script&gt;"));
        assert_eq!(http.request("//achrix/discovery", &[]).status, 404);
        assert_eq!(http.request("/?q=editorial", &["--head"]).status, 200);
    }
    Ok(())
}
pub(super) fn moved(http: &PublicHttp, route: &str) {
    assert!(!read(http, "/?q=editorial").contains("href=\"/fixture-publication\""));
    assert!(read(http, "/?q=Corrected").contains(route));
    assert!(read(http, "/?feed=rss").contains(route));
}
pub(super) fn withdrawn(http: &PublicHttp) {
    assert!(!read(http, "/?q=Corrected").contains("<article"));
    assert!(!read(http, "/?feed=rss").contains("<item>"));
    println!(
        "PASS: native Persian and English discovery, escaped results, image sitemap, RSS, route move and withdrawal"
    );
}
