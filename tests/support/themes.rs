// SPDX-License-Identifier: MPL-2.0
//! Actual owning management routes in the disposable two-site fixture.
use super::*;
use app::{
    publication::tree::Tree,
    sites::{binding::Binding, catalog},
    themes::model::Theme,
};
use uuid::Uuid;

async fn review(app: &Application, session: &TestResponse) -> Value {
    let r = app
        .get(format!("{A}?action=publication-review"))
        .with_cookies_from(session)
        .await;
    r.assert_ok();
    r.json()
}
async fn select(app: &Application, session: &TestResponse, revision: Value) -> TestResponse {
    let r = review(app, session).await;
    editorial_action(app,A,session,"theme-select",json!({"revision_id":revision,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await
}
async fn apply(app: &Application, session: &TestResponse) {
    let r = review(app, session).await;
    let exact = json!({"operation_id":Uuid::new_v4(),"expected_intent":r["intent_version"],"expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]});
    let out = editorial_action(app, A, session, "publication-apply", exact).await;
    out.assert_ok();
    assert_eq!(out.json()["state"], "confirmed");
}
pub(super) async fn run(app: &Application) -> Result<()> {
    let a = login(app, A, "owner", "synthetic-local-a-password", "local").await;
    let accounts = page(app, &format!("{A}?view=accounts"), Some(&a)).await;
    let p = props(&accounts);
    let created=action(app,p["navigation"]["create_local"].as_str().unwrap(),&accounts,json!({
      "creation_id":p["creation_id"],"login":"theme-fixture-author","password":"synthetic-theme-author-password","password_confirmation":"synthetic-theme-author-password","administrator":false,"content_read":false,"draft_edit":false,"theme_author":true
    })).await;
    assert_eq!(props(&created)["creation_result"]["message"], "created");
    let author = login(
        app,
        A,
        "theme-fixture-author",
        "synthetic-theme-author-password",
        "local",
    )
    .await;
    let view = page(app, &format!("{A}?view=themes"), Some(&author)).await;
    let p = props(&view);
    assert!(p["theme_view"]["builtin"].is_object());
    assert_eq!(p["editorial_context"]["can_theme"], true);
    assert_eq!(p["editorial_context"]["can_publish"], false);
    app.get(format!("{A}?action=theme-preview-content&view=posts"))
        .with_cookies_from(&author)
        .await
        .assert_status(403);
    app.get(format!("{A}?action=publication-review"))
        .with_cookies_from(&author)
        .await
        .assert_status(403);
    let site = Uuid::parse_str(&std::env::var("SITE_A").unwrap()).unwrap();
    let site_id = site.to_string();
    let root = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("publication-a");
    let tree = Tree::new(root.clone())?;
    let original = tree.active()?;
    let theme = Uuid::new_v4();
    let rev = Uuid::new_v4();
    let mut source = Theme::builtin();
    source.name = "Disposable Theme".into();
    source.sources.css.push_str("\n/* fixture CSS */\n");
    let exact = json!({"theme_id":theme,"revision_id":rev,"expected_head":null,"source":source});
    let saved = editorial_action(app, A, &author, "theme-save", exact.clone()).await;
    saved.assert_ok();
    assert_eq!(saved.json()["status"], "saved");
    assert_eq!(
        editorial_action(app, A, &author, "theme-save", exact.clone())
            .await
            .json()["status"],
        "replayed"
    );
    let mut stale = exact.clone();
    stale["revision_id"] = json!(Uuid::new_v4());
    assert_eq!(
        editorial_action(app, A, &author, "theme-save", stale)
            .await
            .json()["status"],
        "head_conflict"
    );
    let mut changed = exact;
    changed["source"]["name"] = json!("other");
    assert_eq!(
        editorial_action(app, A, &author, "theme-save", changed)
            .await
            .json()["status"],
        "operation_conflict"
    );
    assert_eq!(tree.active()?, original);
    let r = review(app, &a).await;
    editorial_action(app,A,&author,"theme-select",json!({"revision_id":rev,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_status(403);
    app.get(format!("{A}?action=theme-export&revision={rev}"))
        .with_cookies_from(&author)
        .await
        .assert_ok();
    select(app, &a, json!(rev)).await.assert_ok();
    assert_eq!(tree.active()?, original);
    apply(app, &a).await;
    assert_eq!(review(app, &a).await["active_theme"], json!(rev));
    let css_route = format!("/_achrix/theme/{}/site.css", source.asset_identity()?);
    let css_root = tree.active()?.unwrap();
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(css_root, &css_route, "css")?)?,
        source.sources.css
    );
    if let Some(http) = publication_http::PublicHttp::start(&root) {
        let r = http.request(&css_route, &[]);
        assert_eq!(r.status, 200);
        assert!(r.header("content-type").unwrap().starts_with("text/css"));
    }
    println!(
        "PASS: Theme author-only draft, exact replay and conflicts, separate publication, code-free shared-origin CSS, static bytes and MIME"
    );

    // Preserve existing paths in the ordinary fixture; reserve a dedicated
    // execution profile only after moving the synthetic B public hostname.
    let executable = Uuid::new_v4();
    source.sources.javascript = "document.body.dataset.fixtureTheme = 'yes';".into();
    source
        .sources
        .header
        .push_str("\n<p>Fixture executable theme</p>");
    editorial_action(
        app,
        A,
        &author,
        "theme-save",
        json!({"theme_id":theme,"revision_id":executable,"expected_head":rev,"source":source}),
    )
    .await
    .assert_ok();
    select(app, &a, json!(executable)).await.assert_status(422);
    let preview = "https://preview-a.example.test/";
    app.scope(async ||{
        let conn=db::connection("control")?;
        conn.query("UPDATE sites SET public_origin='https://b.example.test' WHERE id='10000000-0000-4000-8000-000000000003'").statement().await?;
        let config=laravel::config();
        let topology=config.section::<Topology>();
        let public=Binding::parse("https://a.example.test/")?;
        let management=Binding::parse(A)?;
        let collision=Binding::parse("https://manage-a.example.test:9443/")?;
        assert!(catalog::register(topology,&site_id,&public,&management,Some(&collision)).await.is_err());
        catalog::register(topology,&site_id,&public,&management,Some(&Binding::parse(preview)?)).await
    }).await?;
    let r=editorial_action(app,A,&author,"theme-preview",json!({"revision_id":executable,"content_id":null,"content_revision":null,"allow_external":false})).await;
    // Do not print the temporary preview URL.
    assert_eq!(r.status().as_u16(), 200, "preview issuance failed");
    let p = r.json();
    assert_eq!(p["theme_revision"], json!(executable));
    let url = p["url"].as_str().unwrap();
    assert!(url.starts_with(preview));
    let r = app.get(url).await;
    assert_eq!(r.status().as_u16(), 200, "sample preview unavailable");
    assert!(r.text().contains("Fixture executable theme"));
    assert!(r.header("cache-control").unwrap().contains("no-store"));
    assert!(r.header("x-robots-tag").unwrap().contains("noindex"));
    assert_eq!(r.headers().get_all("set-cookie").iter().count(), 0);
    let script = app.get(format!("{url}site.js")).await;
    assert_eq!(script.status().as_u16(), 200, "preview script unavailable");
    assert_eq!(script.text(), source.sources.javascript);
    // Use the actual earlier editorial fixture, including a retained
    // exact Media representation, rather than inventing a private row.
    let (content_id, content_revision, media_id, source_id) = app.scope(async || {
        let connection = db::connection(&format!("site:{site_id}"))?;
        let row = connection.query("SELECT r.content_id::text AS content_id,r.id::text AS revision_id,m.media_id::text AS media_id,m.source_id::text AS source_id FROM editorial_revisions r JOIN editorial_revision_media m ON m.revision_id=r.id JOIN media_representations p ON p.source_id=m.source_id WHERE r.route='/fixture-publication' ORDER BY r.created_at,r.id LIMIT 1").select().await?.into_iter().next().expect("retained editorial fixture");
        Ok::<_,laravel::Error>((row.try_get::<String>("content_id")?,row.try_get::<String>("revision_id")?,row.try_get::<String>("media_id")?,row.try_get::<String>("source_id")?))
    }).await?;
    let request = json!({"revision_id":executable,"content_id":content_id,"content_revision":content_revision,"allow_external":false});
    editorial_action(app, A, &author, "theme-preview", request.clone())
        .await
        .assert_status(403);
    let authorized = editorial_action(app, A, &a, "theme-preview", request).await;
    assert_eq!(
        authorized.status().as_u16(),
        200,
        "authorized preview issuance failed"
    );
    let data = authorized.json();
    assert_eq!(data["content_revision"], json!(content_revision));
    let private_url = data["url"].as_str().unwrap();
    let media_route = format!("media/{media_id}/{source_id}");
    let private_markup = app.get(private_url).await;
    assert_eq!(
        private_markup.status().as_u16(),
        200,
        "saved content preview failed"
    );
    assert!(private_markup.text().contains(&media_route));
    assert!(private_markup.text().contains(&content_revision));
    let private_image = app.get(format!("{private_url}{media_route}")).await;
    assert_eq!(
        private_image.status().as_u16(),
        200,
        "referenced preview image unavailable"
    );
    assert!(
        private_image
            .header("content-type")
            .unwrap()
            .starts_with("image/")
    );
    assert!(
        private_image
            .header("cache-control")
            .unwrap()
            .contains("no-store")
    );
    assert_eq!(
        app.get(format!("{url}{media_route}"))
            .await
            .status()
            .as_u16(),
        404,
        "sample preview must not authorize private Media"
    );
    println!(
        "PASS: authorized exact saved content and Media in isolated Theme preview; author-only/sample scopes refuse private access"
    );
    select(app, &a, json!(executable)).await.assert_ok();
    apply(app, &a).await;
    let js_route = format!("/_achrix/theme/{}/site.js", source.asset_identity()?);
    let active = tree.active()?.unwrap();
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(active, &js_route, "js")?)?,
        source.sources.javascript
    );
    if let Some(http) = publication_http::PublicHttp::start(&root) {
        let r = http.request(&js_route, &[]);
        assert_eq!(r.status, 200);
        assert!(r.header("content-type").unwrap().contains("javascript"));
    }
    let update = Uuid::new_v4();
    source.sources.header.push_str("\n<p>Second revision</p>");
    editorial_action(
        app,
        A,
        &author,
        "theme-save",
        json!({"theme_id":theme,"revision_id":update,"expected_head":executable,"source":source}),
    )
    .await
    .assert_ok();
    select(app, &a, json!(update)).await.assert_ok();
    apply(app, &a).await;
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        std::fs::metadata(tree.artifact_path(active, &js_route, "js")?)?.ino(),
        std::fs::metadata(tree.artifact_path(tree.active()?.unwrap(), &js_route, "js")?)?.ino()
    );
    let earlier = app.get(url).await;
    assert_eq!(earlier.status().as_u16(), 200);
    assert!(!earlier.text().contains("Second revision"));
    let logout = props(&author)["navigation"]["sign_out"]
        .as_str()
        .unwrap()
        .to_owned();
    let _ = action(app, &logout, &author, json!({})).await;
    assert_eq!(app.get(url).await.status().as_u16(), 410);
    select(app, &a, Value::Null).await.assert_ok();
    apply(app, &a).await;
    if let Some(http) = publication_http::PublicHttp::start(&root) {
        assert_eq!(http.request(&js_route, &[]).status, 410);
    }
    app.scope(async || {
      let conn=db::connection("control")?;
      db::query!(conn,"UPDATE sites SET preview_origin=NULL WHERE id={site_id}::uuid").statement().await?;
      conn.query("UPDATE sites SET public_origin='https://a.example.test' WHERE id='10000000-0000-4000-8000-000000000003'").statement().await?;
      Ok::<(),laravel::Error>(())
    }).await?;
    println!(
        "PASS: executable profile refusal and reservation, exact isolated temporary preview, source retention, logout revocation, static JS, unchanged asset reuse and builtin republish"
    );
    Ok(())
}
