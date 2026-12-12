// SPDX-License-Identifier: MPL-2.0
//! Optional representative scale journey through ordinary authorized
//! product handlers. No bulk SQL seeding or privileged product test route.
use super::{CONTROL, SITE_B, application, editorial_action, login, page, props, publication_http};
use app::publication::tree::Tree;
use laravel::{Result, testing::MakesHttpRequests};
use serde_json::json;
use std::{os::unix::fs::MetadataExt, path::PathBuf, time::Instant};
use uuid::Uuid;

fn memory() -> String {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("VmRSS:") || line.starts_with("VmHWM:"))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) async fn run() -> Result<()> {
    let app = application();
    let admin = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    let address = format!("{CONTROL}?site={SITE_B}");
    let fixture = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap());
    let root = fixture.join("publication-b");
    let tree = Tree::new(root.clone())?;
    let other = Tree::new(fixture.join("publication-a"))?;
    let other_root = other.active()?;
    let mut image = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut image, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[0, 30, 60, 255, 90, 120, 150, 128])
            .unwrap();
    }
    let media = Uuid::new_v4().to_string();
    let source = Uuid::new_v4().to_string();
    let uploaded = app
        .post(format!("{address}&action=media-upload"))
        .header("accept", "application/json")
        .header("x-csrf-token", props(&admin)["csrf"].as_str().unwrap())
        .with_cookies_from(&admin)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(image, "growth.png"),
        )
        .form([("media_id", media.as_str()), ("source_id", source.as_str())])
        .await;
    uploaded.assert_ok();
    assert_eq!(uploaded.json()["width"], 2);
    let document = json!({"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Synthetic publication growth, Persian and English"}]},{"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"Shared synthetic image"}}]});
    let response = app
        .get(format!("{address}&action=publication-review"))
        .with_cookies_from(&admin)
        .await;
    response.assert_ok();
    let mut review = response.json();
    assert_eq!(review["pending_count"], 0);
    let mut previous = 0;
    let mut image_route = String::new();
    let mut image_inode = None;
    let mut sample_inode = None;
    let read = |root, path: &str, suffix: &str| -> Result<String> {
        Ok(std::fs::read_to_string(
            tree.artifact_path(root, path, suffix)?,
        )?)
    };
    let inode = |root, path: &str, suffix: &str| -> Result<u64> {
        Ok(std::fs::metadata(tree.artifact_path(root, path, suffix)?)?.ino())
    };
    let public = publication_http::PublicHttp::start(&root);
    let old_id = "01000000-0000-4000-8000-000000000001";
    for total in [128, 512, 1024] {
        let start = Instant::now();
        let mut intent = review["intent_version"].clone();
        let generation = review["active_generation"].clone();
        for n in previous + 1..=total {
            let id = Uuid::new_v4().to_string();
            let draft = json!({"operation_id":Uuid::new_v4().to_string(),"content_id":id,"expected_head":null,
                "kind":"post","schema_version":1,"title":format!("Growth {n}"),"description":"Synthetic description",
                "route":format!("/growth-{n}"),"language":"en","direction":"ltr","document":document});
            let saved = editorial_action(&app, &address, &admin, "content-save", draft).await;
            saved.assert_ok();
            let selected=editorial_action(&app,&address,&admin,"publication-select",json!({"content_id":id,"revision_id":saved.json()["receipt"]["revision_id"],"expected_intent":intent,"expected_generation":generation})).await;
            selected.assert_ok();
            intent = selected.json()["intent_version"].clone();
        }
        println!(
            "Growth fixture: {} actual draft saves and selections in {} ms",
            total - previous,
            start.elapsed().as_millis()
        );
        let response = app
            .get(format!("{address}&action=publication-review"))
            .with_cookies_from(&admin)
            .await;
        response.assert_ok();
        assert_eq!(response.json()["pending_count"], total - previous);
        assert_eq!(response.json()["intent_version"], intent);
        let operation = json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":intent,"expected_generation":generation});
        let start = Instant::now();
        let applied =
            editorial_action(&app, &address, &admin, "publication-apply", operation).await;
        applied.assert_ok();
        assert_eq!(applied.json()["state"], "confirmed");
        println!(
            "Growth publish: total={} added={} duration_ms={} {}",
            40 + total,
            total - previous,
            start.elapsed().as_millis(),
            memory()
        );
        let active = tree.active()?.unwrap();
        let first_html = read(active, "/news/growth-1", "html")?;
        assert!(first_html.contains("Synthetic publication growth"));
        let newest = format!("/news/growth-{total}");
        assert!(read(active, &newest, "html")?.contains("Synthetic publication growth"));
        if image_route.is_empty() {
            let image = first_html
                .split("src=\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .unwrap();
            image_route = url::Url::parse(image).unwrap().path().to_owned();
            image_inode = Some(inode(active, &image_route, "png")?);
            sample_inode = Some(inode(active, "/news/growth-1", "html")?);
        } else {
            assert_eq!(Some(inode(active, &image_route, "png")?), image_inode);
            assert_eq!(Some(inode(active, "/news/growth-1", "html")?), sample_inode);
        }
        let old = page(
            &app,
            &format!("{address}&view=posts&content={old_id}"),
            Some(&admin),
        )
        .await;
        let old = props(&old)["open_revision"].clone();
        assert_eq!(old["content_id"], old_id);
        let draft = json!({"operation_id":Uuid::new_v4().to_string(),"content_id":old_id,"expected_head":old["revision_id"],"kind":"post","schema_version":1,
            "title":format!("Local correction at {total}"),"description":old["description"],"route":old["route"],"language":old["language"],"direction":old["direction"],"document":old["document"]});
        let saved = editorial_action(&app, &address, &admin, "content-save", draft).await;
        saved.assert_ok();
        let generation = applied.json()["generation"].clone();
        let selected=editorial_action(&app,&address,&admin,"publication-select",json!({"content_id":old_id,"revision_id":saved.json()["receipt"]["revision_id"],"expected_intent":intent,"expected_generation":generation})).await;
        selected.assert_ok();
        let operation = json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":selected.json()["intent_version"],"expected_generation":generation});
        let start = Instant::now();
        let corrected =
            editorial_action(&app, &address, &admin, "publication-apply", operation).await;
        corrected.assert_ok();
        assert_eq!(corrected.json()["state"], "confirmed");
        println!(
            "Growth local correction: total={} duration_ms={} {}",
            40 + total,
            start.elapsed().as_millis(),
            memory()
        );
        let next = tree.active()?.unwrap();
        assert_eq!(
            inode(active, "/news/", "html")?,
            inode(next, "/news/", "html")?
        );
        assert_eq!(
            inode(active, &newest, "html")?,
            inode(next, &newest, "html")?
        );
        assert_ne!(
            inode(active, "/news/archive-fixture-01", "html")?,
            inode(next, "/news/archive-fixture-01", "html")?
        );
        assert!(
            read(next, "/news/archive-fixture-01", "html")?
                .contains(&format!("Local correction at {total}"))
        );
        assert_eq!(
            inode(active, &image_route, "png")?,
            inode(next, &image_route, "png")?
        );
        assert_eq!(other.active()?, other_root);
        if let Some(http) = &public {
            assert_eq!(http.request(&newest, &[]).status, 200);
            assert_eq!(http.request(&image_route, &[]).status, 200);
            assert_eq!(http.request("/news/archive-fixture-01", &[]).status, 200);
        }
        let response = app
            .get(format!("{address}&action=publication-review"))
            .with_cookies_from(&admin)
            .await;
        response.assert_ok();
        review = response.json();
        assert_eq!(review["active_generation"], corrected.json()["generation"]);
        assert_eq!(review["pending_count"], 0);
        previous = total;
    }
    println!(
        "PASS: growing 168/552/1064-post actual publication, exact shared image reuse, unchanged inode and cross-site isolation"
    );
    Ok(())
}
