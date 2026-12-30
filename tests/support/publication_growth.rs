// SPDX-License-Identifier: MPL-2.0
//! Optional representative scale journey through ordinary authorized
//! product handlers. No bulk SQL seeding or privileged product test route.
use super::{
    Application, CONTROL, SITE_B, TestResponse, application, editorial_action, login, page, props,
    publication_http, with_review_dependencies, workspace_identity,
};
use app::publication::tree::{RetainedArtifact, Tree};
use laravel::{Result, testing::MakesHttpRequests};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    time::Instant,
};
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

#[derive(Default)]
struct Queries {
    total: usize,
    statements: BTreeMap<String, usize>,
}
impl Queries {
    fn count(&self, fragment: &str) -> usize {
        self.statements
            .iter()
            .filter(|(sql, _)| sql.contains(fragment))
            .map(|(_, n)| *n)
            .sum()
    }
    fn check_readiness(&self) {
        // Check query shape per observation, without freezing the number
        // of authorization boundaries or unrelated session queries.
        for (probe, companions) in [
            (
                "pg_get_userbyid(datdba)",
                &[
                    "current_schema()",
                    r#"to_regclass('"achrix_ownership"') AND relkind IN ('r', 'p')"#,
                    r#"to_regclass('"migrations"') AND relkind IN ('r', 'p')"#,
                ][..],
            ),
            (
                "s.preview_origin",
                &[
                    "public.site_placement_moves",
                    "SELECT migration, batch FROM public.migrations LEFT JOIN (",
                    "AS catalog_shape ON true ORDER BY public.migrations.id",
                ][..],
            ),
        ] {
            assert!(self.count(probe) > 0);
            for sql in self.statements.keys().filter(|sql| sql.contains(probe)) {
                for companion in companions {
                    assert!(
                        sql.contains(companion),
                        "split readiness probe: {probe}, missing {companion}"
                    );
                }
            }
        }
        let checks = self.count("pg_get_userbyid(datdba)");
        assert_eq!(
            checks,
            self.count("SELECT kind, identity::text AS identity"),
            "one ownership identity observation per Control check"
        );
        assert_eq!(
            checks,
            self.count("s.preview_origin"),
            "one history and catalog shape observation per Control check"
        );
    }
    fn report(&self, label: &str, total: usize, selected: usize) {
        let revisions = self.count("WHERE r.content_id=c.id AND r.id=COALESCE");
        let representations = self.count("WHERE r.source_id=s.id AND r.profile=");
        let sitemap = self.count("AS wanted(bucket)");
        let archive = self.count("WITH members AS (");
        println!(
            "Growth queries: {label} total_posts={total} selected={selected} all_calls={} unique_sql={} exact_revision_reads={revisions} representation_reads={representations} sitemap_set_reads={sitemap} archive_month_reads={archive}",
            self.total,
            self.statements.len()
        );
        assert_eq!(self.count("INSERT INTO publication_nodes"), 1);
        assert_eq!(self.count("INSERT INTO publication_edges"), 1);
        assert!(
            self.statements
                .keys()
                .any(|sql| sql.contains("INSERT INTO publication_nodes")
                    && sql.contains("INSERT INTO publication_edges")),
            "one graph write"
        );
        assert_eq!(
            self.count("AS changed(id)"),
            2,
            "prior routes and Media each read once for dirty content"
        );
        assert_eq!(revisions, 1, "one native stream for selected revisions");
        assert!(
            representations <= 1,
            "one exact Media representation set read"
        );
        assert_eq!(
            sitemap, 0,
            "sitemap and search share immutable affected partitions"
        );
        assert_eq!(archive, 1, "one affected archive month in this fixture");
    }
}

// Optional server-side measurement from the disposable cluster. Capture
// deltas without resetting shared statistics or logging bind values.
struct PgStats(Option<Value>);
impl PgStats {
    fn snapshot() -> Result<Self> {
        if std::env::var("ACHRIX_TEST_PUBLICATION_STATS").as_deref() != Ok("1") {
            return Ok(Self(None));
        }
        let prefix = std::env::var("FIXTURE_PREFIX")
            .map_err(|_| laravel::Error::msg("Missing fixture prefix"))?;
        assert!(
            prefix.starts_with("achrixt_")
                && prefix.len() == 20
                && prefix[8..].bytes().all(|c| c.is_ascii_hexdigit())
        );
        let sql=format!("WITH rows AS (SELECT * FROM pg_stat_statements WHERE dbid=(SELECT oid FROM pg_database WHERE datname='{prefix}_b')),
        categories AS (SELECT 'all' AS category,* FROM rows UNION ALL SELECT 'revision',* FROM rows WHERE query LIKE '%WHERE r.content_id=c.id AND r.id=COALESCE%' UNION ALL SELECT 'sitemap',* FROM rows WHERE query LIKE '%AS wanted(bucket)%' UNION ALL SELECT 'media',* FROM rows WHERE query LIKE '%WHERE r.source_id=s.id AND r.profile=%' UNION ALL SELECT 'archive',* FROM rows WHERE query LIKE '%WITH members AS (%' UNION ALL SELECT 'routes',* FROM rows WHERE query LIKE '%FROM publication_routes r WHERE%')
        SELECT COALESCE(jsonb_object_agg(category,metrics),'{{}}'::jsonb) FROM (SELECT category,jsonb_build_object('calls',sum(calls),'rows',sum(rows),'hits',sum(shared_blks_hit),'reads',sum(shared_blks_read)) AS metrics FROM categories GROUP BY category) q");
        let output = Command::new("psql")
            .args([
                "-X",
                "-At",
                "-v",
                "ON_ERROR_STOP=1",
                "-d",
                "postgres",
                "-c",
                &sql,
            ])
            .output()?;
        if !output.status.success() {
            return Err(laravel::Error::msg(format!(
                "Disposable pg_stat_statements snapshot: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(Self(Some(serde_json::from_slice(&output.stdout)?)))
    }
    fn report(self, label: &str, total: usize) -> Result<()> {
        let Some(before) = self.0 else { return Ok(()) };
        let after = Self::snapshot()?.0.expect("enabled server statistics");
        for category in ["all", "revision", "sitemap", "media", "archive", "routes"] {
            let value = |v: &Value, key: &str| v[category][key].as_i64().unwrap_or(0);
            let delta = |key: &str| value(&after, key) - value(&before, key);
            let calls = delta("calls");
            assert!(calls >= 0, "fixture query counter reset");
            println!(
                "Growth PostgreSQL: {label} total_posts={total} category={category} calls={calls} result_rows={} shared_hits={} shared_reads={}",
                delta("rows"),
                delta("hits"),
                delta("reads")
            );
            if matches!(category, "revision" | "sitemap" | "archive") {
                assert_eq!(calls, 1);
            }
        }
        Ok(())
    }
}

async fn upload_image(
    app: &Application,
    address: &str,
    admin: &TestResponse,
    media: &str,
    source: &str,
    head: Option<&str>,
    pixels: [u8; 8],
) {
    let mut image = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut image, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }
    let mut fields = vec![("media_id", media), ("source_id", source)];
    if let Some(head) = head {
        fields.push(("expected_head", head));
    }
    let (workspace_actor, workspace_site) = workspace_identity(admin, address);
    let uploaded = app
        .post(format!("{address}&action=media-upload"))
        .header("accept", "application/json")
        .header("x-csrf-token", props(admin)["csrf"].as_str().unwrap())
        .header("x-achrix-workspace-actor", workspace_actor)
        .header("x-achrix-workspace-site", workspace_site)
        .with_cookies_from(admin)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(image, "growth.png"),
        )
        .form(fields)
        .await;
    uploaded.assert_ok();
    assert_eq!(uploaded.json()["width"], 2);
    assert_eq!(uploaded.json()["source_id"], source);
}

pub(super) async fn run() -> Result<()> {
    let app = application();
    let queries = Arc::new(Mutex::new(Queries::default()));
    let observe = queries.clone();
    app.scope(async || {
        laravel::db::listen(move |query| {
            let mut q = observe.lock().unwrap();
            q.total += 1;
            *q.statements.entry(query.sql.clone()).or_default() += 1;
        });
        Ok::<(), laravel::Error>(())
    })
    .await?;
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
    let media = Uuid::new_v4().to_string();
    let source = Uuid::new_v4().to_string();
    upload_image(
        &app,
        &address,
        &admin,
        &media,
        &source,
        None,
        [0, 30, 60, 255, 90, 120, 150, 128],
    )
    .await;
    // A draft without publication intent exercises the same exact identities
    // in both preview and individual image admission, without changing totals.
    let mut blocks = Vec::new();
    let sibling = login(
        &app,
        super::A,
        "owner",
        "synthetic-local-a-password",
        "local",
    )
    .await;
    let probe = || async {
        let start = Instant::now();
        app.get(format!("{}?action=publication-review", super::A))
            .with_cookies_from(&sibling)
            .await
            .assert_ok();
        start.elapsed().as_micros()
    };
    let idle = probe().await;
    let mut sibling_times = Vec::new();
    let started = Instant::now();
    for n in 1..=8 {
        let m = Uuid::new_v4().to_string();
        let r = Uuid::new_v4().to_string();
        let (_, elapsed) = tokio::join!(
            upload_image(
                &app,
                &address,
                &admin,
                &m,
                &r,
                None,
                [n, 30, 60, 255, 90, 120, 150, 128],
            ),
            probe()
        );
        sibling_times.push(elapsed);
        blocks.push(json!({"type":"mediaReference","attrs":{"mediaId":m,"sourceRevision":r,"alt":"Preview sample"}}));
    }
    println!(
        "Growth Media: eight uploads_ms={} {}",
        started.elapsed().as_millis(),
        memory()
    );
    sibling_times.sort();
    println!("Growth sibling: idle_us={idle} concurrent_us={sibling_times:?}");
    let content = Uuid::new_v4();
    let saved = editorial_action(
        &app,
        &address,
        &admin,
        "content-save",
        json!({
            "operation_id":Uuid::new_v4(),"content_id":content,"expected_head":null,
            "kind":"page","schema_version":1,"title":"Preview sample","description":"",
            "route":"/preview-sample","language":"en","direction":"ltr",
            "document":{"type":"doc","content":blocks}
        }),
    )
    .await;
    saved.assert_ok();
    let revision = saved.json()["receipt"]["revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    *queries.lock().unwrap() = Queries::default();
    let started = Instant::now();
    let preview = app
        .get(format!(
            "{address}&action=content-preview&content={content}&revision={revision}"
        ))
        .with_cookies_from(&admin)
        .await;
    preview.assert_ok();
    {
        let doc = scraper::Html::parse_document(&preview.text());
        let images = scraper::Selector::parse(r#"img[src*="revision-image"]"#).unwrap();
        let card = scraper::Selector::parse(r#"meta[property="og:image"]"#).unwrap();
        let sources: Vec<_> = doc
            .select(&images)
            .map(|img| img.attr("src").unwrap())
            .collect();
        assert_eq!(sources.len(), 8);
        assert_eq!(
            doc.select(&card).next().unwrap().attr("content"),
            Some(sources[0])
        );
    }
    {
        let q = queries.lock().unwrap();
        let reads = q.count("WHERE r.source_id=s.id AND r.profile=");
        assert_eq!(
            reads, 1,
            "preview must resolve the exact image set together"
        );
        println!(
            "Growth preview: images=8 reads={reads} calls={} elapsed_us={} {}",
            q.total,
            started.elapsed().as_micros(),
            memory()
        );
    }
    let mut shared_posts = Vec::new();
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
            let revision = saved.json()["receipt"]["revision_id"]
                .as_str()
                .unwrap()
                .to_owned();
            shared_posts.push((n, id.clone(), revision.clone()));
            let selected=editorial_action(&app,&address,&admin,"publication-select",json!({"content_id":id,"revision_id":revision,"expected_intent":intent,"expected_generation":generation})).await;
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
        let operation = json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":intent,"expected_generation":generation,"expected_dependencies":response.json()["dependency_digest"]});
        let stats = PgStats::snapshot()?;
        *queries.lock().unwrap() = Queries::default();
        let start = Instant::now();
        let applied =
            editorial_action(&app, &address, &admin, "publication-apply", operation).await;
        applied.assert_ok();
        queries
            .lock()
            .unwrap()
            .report("batch", 40 + total, total - previous);
        assert_eq!(applied.json()["state"], "confirmed");
        println!(
            "Growth publish: total={} added={} duration_ms={} {}",
            40 + total,
            total - previous,
            start.elapsed().as_millis(),
            memory()
        );
        stats.report("batch", 40 + total)?;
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
        let operation = with_review_dependencies(&app,&address,&admin,json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":selected.json()["intent_version"],"expected_generation":generation})).await;
        let stats = PgStats::snapshot()?;
        *queries.lock().unwrap() = Queries::default();
        let start = Instant::now();
        let corrected =
            editorial_action(&app, &address, &admin, "publication-apply", operation).await;
        corrected.assert_ok();
        queries.lock().unwrap().report("local", 40 + total, 1);
        assert_eq!(corrected.json()["state"], "confirmed");
        println!(
            "Growth local correction: total={} duration_ms={} {}",
            40 + total,
            start.elapsed().as_millis(),
            memory()
        );
        stats.report("local", 40 + total)?;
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

    // The same shared source is deliberately superseded, but no reference
    // is rewritten by uploading alone. Explicitly save/select a small set,
    // then the remaining dependent corpus, using actual product operations.
    let original_root = tree.active()?.unwrap();
    let replacement = Uuid::new_v4().to_string();
    upload_image(
        &app,
        &address,
        &admin,
        &media,
        &replacement,
        Some(&source),
        [10, 20, 30, 255, 40, 50, 60, 128],
    )
    .await;
    assert_eq!(tree.active()?, Some(original_root));
    let after_upload = app
        .get(format!("{address}&action=publication-review"))
        .with_cookies_from(&admin)
        .await;
    after_upload.assert_ok();
    assert_eq!(after_upload.json()["pending_count"], 0);
    let mut replacement_doc = document;
    replacement_doc["content"][1]["attrs"]["sourceRevision"] = json!(replacement);
    let mut new_image_route = String::new();
    let mut replacement_inode = None;
    let mut first_changed_inode = None;
    let mut prior = original_root;
    for (label, subset) in [
        ("shared-subset", &shared_posts[..2]),
        ("shared-remainder", &shared_posts[2..]),
    ] {
        let start = Instant::now();
        let mut intent = review["intent_version"].clone();
        let generation = review["active_generation"].clone();
        for (index, (n, id, head)) in subset.iter().enumerate() {
            let draft = json!({"operation_id":Uuid::new_v4().to_string(),"content_id":id,"expected_head":head,
                "kind":"post","schema_version":1,"title":format!("Growth {n}"),"description":"Synthetic description",
                "route":format!("/growth-{n}"),"language":"en","direction":"ltr","document":replacement_doc});
            if index == 0 {
                *queries.lock().unwrap() = Queries::default();
            }
            let saved = editorial_action(&app, &address, &admin, "content-save", draft).await;
            if index == 0 {
                let save_queries = std::mem::take(&mut *queries.lock().unwrap());
                save_queries.check_readiness();
                println!(
                    "Growth shared save: {label} all_calls={}",
                    save_queries.total
                );
            }
            saved.assert_ok();
            assert_eq!(saved.json()["status"], "saved");
            let selected=editorial_action(&app,&address,&admin,"publication-select",json!({"content_id":id,"revision_id":saved.json()["receipt"]["revision_id"],"expected_intent":intent,"expected_generation":generation})).await;
            if index == 0 {
                let select_queries = std::mem::take(&mut *queries.lock().unwrap());
                select_queries.check_readiness();
                println!(
                    "Growth shared select: {label} all_calls={}",
                    select_queries.total
                );
                assert_eq!(
                    select_queries.count("WHERE r.content_id=c.id AND r.id=COALESCE"),
                    1
                );
                assert_eq!(
                    select_queries.count("SELECT kind FROM editorial_content WHERE id="),
                    0
                );
            }
            selected.assert_ok();
            intent = selected.json()["intent_version"].clone();
        }
        println!(
            "Growth shared changes: {label} selected={} save_select_ms={}",
            subset.len(),
            start.elapsed().as_millis()
        );
        let operation=with_review_dependencies(&app,&address,&admin,json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":intent,"expected_generation":generation})).await;
        let stats = PgStats::snapshot()?;
        *queries.lock().unwrap() = Queries::default();
        let start = Instant::now();
        let applied =
            editorial_action(&app, &address, &admin, "publication-apply", operation).await;
        applied.assert_ok();
        assert_eq!(applied.json()["state"], "confirmed");
        queries.lock().unwrap().report(label, 1064, subset.len());
        println!(
            "Growth shared publish: {label} selected={} duration_ms={} {}",
            subset.len(),
            start.elapsed().as_millis(),
            memory()
        );
        stats.report(label, 1064)?;
        let active = tree.active()?.unwrap();
        assert_eq!(
            inode(prior, "/news/", "html")?,
            inode(active, "/news/", "html")?
        );
        let html = read(active, "/news/growth-1", "html")?;
        assert!(html.contains(&replacement) && !html.contains(&source));
        if label == "shared-subset" {
            let image = html
                .split("src=\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .unwrap();
            new_image_route = url::Url::parse(image).unwrap().path().to_owned();
            replacement_inode = Some(inode(active, &new_image_route, "png")?);
            first_changed_inode = Some(inode(active, "/news/growth-1", "html")?);
            assert_eq!(
                inode(prior, "/news/growth-1024", "html")?,
                inode(active, "/news/growth-1024", "html")?
            );
            assert_eq!(Some(inode(active, &image_route, "png")?), image_inode);
            if let Some(http) = &public {
                assert_eq!(http.request(&image_route, &[]).status, 200);
                assert_eq!(http.request(&new_image_route, &[]).status, 200);
            }
        } else {
            assert_eq!(
                Some(inode(active, &new_image_route, "png")?),
                replacement_inode
            );
            assert_eq!(
                Some(inode(active, "/news/growth-1", "html")?),
                first_changed_inode
            );
            assert!(tree.retained_artifact(active, &image_route)? == RetainedArtifact::Gone);
            for (n, _, _) in &shared_posts {
                let html = read(active, &format!("/news/growth-{n}"), "html")?;
                assert!(html.contains(&replacement) && !html.contains(&source));
            }
            if let Some(http) = &public {
                assert_eq!(http.request(&image_route, &[]).status, 410);
                assert_eq!(http.request(&new_image_route, &[]).status, 200);
            }
        }
        assert_eq!(other.active()?, other_root);
        let response = app
            .get(format!("{address}&action=publication-review"))
            .with_cookies_from(&admin)
            .await;
        response.assert_ok();
        review = response.json();
        assert_eq!(review["pending_count"], 0);
        prior = active;
    }
    println!(
        "PASS: actual shared Media replacement, subset preserves old public bytes, all 1024 explicitly updated dependents use new source and old public route is Gone; unchanged home/previously updated inode retained"
    );
    // Unlike a local revision, a site-wide rendered title affects all
    // selected articles. No content revisions or Media replacements follow.
    let previous = app
        .get(format!("{address}&action=public-settings"))
        .with_cookies_from(&admin)
        .await;
    previous.assert_ok();
    let previous = previous.json();
    let mut settings = previous["settings"].clone();
    settings["title"] = json!("Growth global site title");
    let revision = Uuid::new_v4().to_string();
    let saved = editorial_action(&app,&address,&admin,"public-settings-save",json!({"revision_id":revision,"expected_head":previous["head_revision"],"settings":settings})).await;
    saved.assert_ok();
    assert_eq!(saved.json()["status"], "saved");
    editorial_action(&app,&address,&admin,"public-settings-select",json!({"revision_id":revision,"expected_intent":review["intent_version"],"expected_generation":review["active_generation"]})).await.assert_ok();
    let reviewed = app
        .get(format!("{address}&action=publication-review"))
        .with_cookies_from(&admin)
        .await;
    reviewed.assert_ok();
    let reviewed = reviewed.json();
    assert_eq!(reviewed["affected_articles"], 1064);
    let date = |html: &str| {
        html.split("\"dateModified\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    };
    let prior_date = date(&read(prior, "/news/growth-1", "html")?);
    let before_sitemap = read(prior, "/news/sitemap.xml", "xml")?;
    *queries.lock().unwrap() = Queries::default();
    let start = Instant::now();
    let applied=editorial_action(&app,&address,&admin,"publication-apply",json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":reviewed["intent_version"],"expected_generation":reviewed["active_generation"],"expected_dependencies":reviewed["dependency_digest"]})).await;
    applied.assert_ok();
    assert_eq!(applied.json()["state"], "confirmed");
    let elapsed = start.elapsed().as_millis();
    let active = tree.active()?.unwrap();
    let q = queries.lock().unwrap();
    println!(
        "Growth global settings: affected=1064 duration_ms={elapsed} all_calls={} exact_revision_reads={} representation_reads={} {}",
        q.total,
        q.count("WHERE r.content_id=c.id AND r.id=COALESCE"),
        q.count("WHERE r.source_id=s.id AND r.profile="),
        memory()
    );
    assert_eq!(
        q.count("AS changed(id)"),
        0,
        "presentation-only rebuild needs no prior dirty owners"
    );
    assert_eq!(q.count("WHERE r.content_id=c.id AND r.id=COALESCE"), 1);
    assert!(q.count("WHERE r.source_id=s.id AND r.profile=") <= 1);
    drop(q);
    for (n, _, _) in &shared_posts {
        assert!(
            read(active, &format!("/news/growth-{n}"), "html")?
                .contains("Growth global site title")
        );
    }
    assert_eq!(date(&read(active, "/news/growth-1", "html")?), prior_date);
    assert_eq!(read(active, "/news/sitemap.xml", "xml")?, before_sitemap);
    assert_eq!(
        Some(inode(active, &new_image_route, "png")?),
        replacement_inode
    );
    assert_eq!(other.active()?, other_root);
    println!(
        "PASS: site-wide title update renders selected articles, preserves content date, sitemap, exact Media inode and other site"
    );
    Ok(())
}
