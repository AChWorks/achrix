// SPDX-License-Identifier: MPL-2.0
//! Actual owning management routes in the disposable two-site fixture.
use super::*;
use app::{
    publication::tree::{RetainedArtifact, Tree},
    sites::{binding::Binding, catalog},
    themes::model::{Layout, ResourceKind, Theme},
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
async fn theme_view(app: &Application, session: &TestResponse) -> Value {
    let r = app
        .get(format!("{A}?action=theme-view"))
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
    let initial_appearance = theme_view(app, &author).await;
    let initial_review = review(app, &a).await;
    assert_eq!(
        initial_appearance["active_generation"],
        initial_review["active_generation"]
    );
    assert_eq!(
        initial_appearance["active_revision"],
        initial_review["active_theme"]
    );
    assert_eq!(
        initial_appearance["intended_revision"],
        initial_review["intended_theme"]
    );
    assert_eq!(
        initial_appearance["intended_theme_name"],
        initial_review["proposed_theme_name"]
    );
    if initial_review["active_generation"].is_null() {
        assert!(initial_appearance["active_theme_name"].is_null());
    } else {
        assert_eq!(
            initial_appearance["active_theme_name"],
            initial_review["previous_theme_name"]
        );
    }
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
    let declared = "https://theme-resources.example.test";
    source
        .external_resources
        .insert(ResourceKind::Image, vec![declared.into()]);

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
    let proposed = review(app, &a).await;
    let selection = theme_view(app, &author).await;
    assert_eq!(
        selection["active_generation"],
        initial_appearance["active_generation"]
    );
    assert_eq!(
        selection["active_revision"],
        initial_appearance["active_revision"]
    );
    assert_eq!(selection["intended_theme_name"], json!("Disposable Theme"));
    assert_eq!(selection["intended_theme_id"], json!(theme));
    assert_eq!(selection["intended_revision"], json!(rev));
    assert_eq!(proposed["intended_theme_id"], json!(theme));
    assert_eq!(proposed["intended_theme"], json!(rev));
    assert_eq!(
        proposed["proposed_theme_resources"]["image"],
        json!([declared])
    );
    apply(app, &a).await;
    let recorded = review(app, &a).await;
    assert_eq!(recorded["active_theme"], json!(rev));
    let appearance = theme_view(app, &author).await;
    assert_eq!(
        appearance["active_generation"],
        recorded["active_generation"]
    );
    assert_eq!(appearance["active_theme_id"], json!(theme));
    assert_eq!(appearance["active_theme_name"], json!("Disposable Theme"));
    assert_eq!(appearance["active_revision"], json!(rev));
    let css_route = format!("/_achrix/theme/{}/site.css", source.asset_identity()?);
    let css_root = tree.active()?.unwrap();
    use sha2::{Digest, Sha256};
    let font = include_bytes!("../../resources/fonts/vazirmatn/Vazirmatn-NL.woff2");
    let digest = Sha256::digest(font)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let filename = format!("vazirmatn-{digest}.woff2");
    let font_route = css_route.replace("site.css", &filename);
    assert_eq!(
        std::fs::read(tree.artifact_path(css_root, &font_route, "woff2")?)?.as_slice(),
        font
    );
    let html = std::fs::read_to_string(tree.artifact_path(css_root, "/", "html")?)?;
    assert!(
        html.contains("Content-Security-Policy") && html.contains(declared),
        "code-free Theme declares effective resource policy"
    );
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(css_root, &css_route, "css")?)?,
        source.sources.css
    );
    if let Some(http) = publication_http::PublicHttp::start(&root) {
        let r = http.request(&font_route, &[]);
        assert_eq!(r.status, 200);
        assert_eq!(r.header("content-type"), Some("font/woff2"));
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
    let svg=br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="green"/></svg>"#;
    let p = props(&view);
    let uploaded = app
        .post(format!("{A}?action=theme-asset-upload"))
        .header("accept", "application/json")
        .header("x-csrf-token", p["csrf"].as_str().unwrap())
        .header(
            "x-achrix-workspace-actor",
            p["editorial_context"]["actor_key"].as_str().unwrap(),
        )
        .header(
            "x-achrix-workspace-site",
            p["editorial_context"]["site"].as_str().unwrap(),
        )
        .with_cookies_from(&view)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(svg.to_vec(), "fixture.svg"),
        )
        .form([("path", "assets/fixture.svg")])
        .await;
    uploaded.assert_ok();
    source.assets.insert(
        "assets/fixture.svg".into(),
        serde_json::from_value(uploaded.json())?,
    );

    source.name = "Disposable Theme — newer saved head".into();
    source.sources.layouts.insert(
        Layout::NotFound,
        r#"{% include "parts/missing.html" %}"#.into(),
    );
    source.sources.parts.insert(
        "missing.html".into(),
        r#"<main class="custom-missing">{{ body }}</main>"#.into(),
    );
    source.settings.insert(
        "appearance.link".into(),
        app::themes::model::Setting::Text("#234987".into()),
    );
    source.settings.insert(
        "appearance.font".into(),
        app::themes::model::Setting::Text("وزیر".into()),
    );
    source.settings.insert(
        "lead".into(),
        serde_json::from_value(json!({"source":"latest","count":15}))?,
    );
    source.sources.layouts.insert(Layout::Home,r#"<main>{{ listing.header }}<h2>مجله</h2>{% for card in sections.lead %}<a href="{{ card.url }}">{{ card.title }}</a>{% endfor %}{{ listing.navigation }}</main>"#.into());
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
    let appearance = theme_view(app, &author).await;
    assert_eq!(appearance["active_revision"], json!(rev));
    assert_eq!(appearance["active_theme_name"], json!("Disposable Theme"));
    assert_eq!(appearance["intended_revision"], json!(rev));
    assert_eq!(appearance["intended_theme_name"], json!("Disposable Theme"));
    let current = appearance["themes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["theme_id"] == json!(theme))
        .unwrap();
    assert_eq!(current["head_revision"], json!(executable));
    assert_eq!(current["name"], json!(source.name));
    println!(
        "PASS: authorized Theme appearance names preserve exact recorded/selected revisions independently of the saved head"
    );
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
        catalog::register(topology,&site_id,&public,&management,Some(&Binding::parse(preview)?)).await?;
        catalog::register(topology,SITE_B,&Binding::parse("https://b.example.test/news")?,&Binding::parse(B)?,Some(&Binding::parse("https://preview-b.example.test/")?)).await
    }).await?;
    Box::pin(reuse_on_second_site(app, &author, executable, &source)).await?;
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
    let error_preview = editorial_action(
        app,
        A,
        &author,
        "theme-preview",
        json!({"revision_id":executable,"sample":"404","allow_external":false}),
    )
    .await;
    error_preview.assert_ok();
    let error_preview = error_preview.json();
    let error_preview = app.get(error_preview["url"].as_str().unwrap()).await;
    error_preview.assert_ok();
    assert!(error_preview.text().contains("custom-missing"));
    assert!(
        error_preview
            .header("cache-control")
            .unwrap()
            .contains("no-store")
    );
    let preview_font = app.get(format!("{url}{filename}")).await;
    assert_eq!(
        preview_font.status().as_u16(),
        200,
        "preview font unavailable"
    );
    assert!(
        preview_font
            .header("cache-control")
            .unwrap()
            .contains("no-store")
    );
    assert_eq!(preview_font.header("content-type").unwrap(), "font/woff2");
    let preview_css = app.get(format!("{url}site.css")).await;
    preview_css.assert_ok();
    assert!(preview_css.text().contains("a{color:#234987}"));
    assert!(preview_css.text().contains("وزیر"));
    let script = app.get(format!("{url}site.js")).await;
    assert_eq!(script.status().as_u16(), 200, "preview script unavailable");
    assert_eq!(script.text(), source.sources.javascript);
    assert!(
        !r.text().contains(declared),
        "default preview does not admit external resource origin"
    );
    let svg_preview = app.get(format!("{url}assets/fixture.svg")).await;
    svg_preview.assert_ok();
    assert!(
        !svg_preview
            .header("content-security-policy")
            .unwrap()
            .contains(declared)
    );
    let opted=editorial_action(app,A,&author,"theme-preview",json!({"revision_id":executable,"content_id":null,"content_revision":null,"allow_external":true})).await;
    opted.assert_ok();
    let opted_json = opted.json();
    let opted_url = opted_json["url"].as_str().unwrap();
    let opted_html = app.get(opted_url).await;
    assert!(opted_html.text().contains(declared));
    let opted_svg = app.get(format!("{opted_url}assets/fixture.svg")).await;
    assert!(
        opted_svg
            .header("content-security-policy")
            .unwrap()
            .contains(declared)
    );

    // Use the actual earlier editorial fixture, including a retained
    // exact Media representation, rather than inventing a private row.
    let (content_id, content_revision, media_id, source_id) = app.scope(async || {
        let connection = super::fixture_connection(app::config::topology::Scope::Site(site_id.parse().unwrap()))?;
        let row = connection.query("SELECT r.content_id::text AS content_id,r.id::text AS revision_id,m.media_id::text AS media_id,m.source_id::text AS source_id FROM editorial_revisions r JOIN editorial_revision_media m ON m.revision_id=r.id JOIN media_representations p ON p.source_id=m.source_id WHERE r.route='/fixture-publication' ORDER BY r.created_at,r.id LIMIT 1").select().await?.into_iter().next().expect("retained editorial fixture");
        Ok::<_,laravel::Error>((row.try_get::<String>("content_id")?,row.try_get::<String>("revision_id")?,row.try_get::<String>("media_id")?,row.try_get::<String>("source_id")?))
    }).await?;
    let request = json!({"revision_id":executable,"content_id":content_id,"content_revision":content_revision,"allow_external":false});
    editorial_action(app, A, &author, "theme-preview", request.clone())
        .await
        .assert_status(403);
    let authorized = editorial_action(app, A, &a, "theme-preview", request.clone()).await;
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
    assert!(!private_markup.text().contains(declared));
    let mut opt_in = request;
    opt_in["allow_external"] = json!(true);
    let allowed = editorial_action(app, A, &a, "theme-preview", opt_in).await;
    allowed.assert_ok();
    let allowed_json = allowed.json();
    let allowed_markup = app.get(allowed_json["url"].as_str().unwrap()).await;
    allowed_markup.assert_ok();
    assert!(
        allowed_markup.text().contains(declared)
            && allowed_markup.text().contains(&content_revision)
    );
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
    Box::pin(identity(app, &a, &author, &tree, site)).await?;
    select(app, &a, json!(executable)).await.assert_ok();
    apply(app, &a).await;
    let js_route = format!("/_achrix/theme/{}/site.js", source.asset_identity()?);
    let active = tree.active()?.unwrap();
    let themed_css = format!("/_achrix/theme/{}/site.css", source.asset_identity()?);
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(active, &themed_css, "css")?)?,
        preview_css.text()
    );
    let svg_route = format!(
        "/_achrix/theme/{}/assets/fixture.svg",
        source.asset_identity()?
    );
    assert_eq!(
        std::fs::read(tree.artifact_path(active, &svg_route, "svg")?)?,
        svg
    );
    let policy = |root| -> Result<String> {
        match tree.retained_artifact(root, &svg_route)? {
            RetainedArtifact::Body {
                suffix: "svg",
                policy: Some(value),
                ..
            } => Ok(value),
            _ => Err(laravel::Error::msg("Expected exact retained SVG policy")),
        }
    };
    let missing = std::fs::read(tree.artifact_path(active, "//achrix/404", "html")?)?;
    assert!(
        std::str::from_utf8(&missing)
            .unwrap()
            .contains("custom-missing")
    );
    let stored_policy = policy(active)?;
    assert!(stored_policy.contains(declared));
    assert!(std::fs::read_to_string(tree.artifact_path(active, "/", "html")?)?.contains(declared));
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(active, &js_route, "js")?)?,
        source.sources.javascript
    );
    if let Some(http) = publication_http::PublicHttp::start(&root) {
        let absent = http.request(
            "/unknown-theme-route?q=never-echo",
            &["-H", "If-None-Match: *"],
        );
        assert_eq!(absent.status, 404);
        assert_eq!(absent.header("x-robots-tag"), Some("noindex"));
        assert_eq!(absent.body, missing);
        assert_eq!(
            http.request("/unknown-theme-route", &["--head"]).status,
            404
        );
        let r = http.request(&js_route, &[]);
        assert_eq!(r.status, 200);
        assert!(r.header("content-type").unwrap().contains("javascript"));
        let r = http.request(&svg_route, &[]);
        assert_eq!(r.status, 200);
        assert_eq!(r.body, svg);
        assert_eq!(
            r.header("content-security-policy"),
            Some(stored_policy.as_str())
        );
        assert!(
            http.request("/", &[])
                .header("content-security-policy")
                .is_none()
        );
    }
    let update = Uuid::new_v4();
    source.sources.header.push_str("\n<p>Second revision</p>");
    source.sources.layouts.clear();
    let replacement_origin = "https://theme-resources-next.example.test";
    source
        .external_resources
        .insert(ResourceKind::Image, vec![replacement_origin.into()]);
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
    let next = tree.active()?.unwrap();
    assert!(tree.artifact_path(next, "//achrix/404", "html").is_err());
    let next_policy = policy(next)?;
    assert!(next_policy.contains(replacement_origin) && !next_policy.contains(declared));
    assert_eq!(policy(active)?, stored_policy);
    if let Some(http) = publication_http::PublicHttp::start(&root) {
        assert_eq!(
            http.request(&svg_route, &[])
                .header("content-security-policy"),
            Some(next_policy.as_str())
        );
        let absent = http.request("/unknown-theme-route", &[]);
        assert_eq!(absent.status, 404);
        assert_ne!(absent.body, missing);
        assert!(!String::from_utf8_lossy(&absent.body).contains("custom-missing"));
    }
    println!(
        "PASS R2: code-free/public and executable policy, exact review declarations, standalone SVG immutable header and policy update, preview external opt-in"
    );
    let earlier = app.get(url).await;
    assert_eq!(earlier.status().as_u16(), 200);
    assert!(!earlier.text().contains("Second revision"));
    import_assets(app, &view).await?;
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
      conn.query("UPDATE sites SET preview_origin=NULL,public_origin='https://a.example.test' WHERE id='10000000-0000-4000-8000-000000000003'").statement().await?;
      Ok::<(),laravel::Error>(())
    }).await?;
    println!(
        "PASS: executable profile refusal and reservation, exact isolated temporary preview, source retention, logout revocation, static JS, unchanged asset reuse and builtin republish"
    );
    Ok(())
}

async fn identity(
    app: &Application,
    owner: &TestResponse,
    author: &TestResponse,
    tree: &Tree,
    site: Uuid,
) -> Result<()> {
    // The earlier image preparation journey retained an unused exact PNG.
    let (media, source) = app.scope(async || {
        let conn = super::fixture_connection(app::config::topology::Scope::Site(site))?;
        let row = conn.query("SELECT media_id::text AS media,id::text AS source FROM media_sources WHERE filename='combined-sdr.png'").select().await?.into_iter().next().expect("prepared fixture PNG");
        Ok::<_,laravel::Error>((row.try_get::<String>("media")?,row.try_get::<String>("source")?))
    }).await?;
    let image = json!({"mediaId":media,"sourceRevision":source});
    let view = app
        .get(format!("{A}?action=public-settings"))
        .with_cookies_from(owner)
        .await
        .json();
    let id = Uuid::new_v4();
    let mut settings = view["settings"].clone();
    settings["logo"] = image.clone();
    settings["favicon"] = image;
    let save = json!({"expected_head":view["head_revision"],"revision_id":id,"settings":settings});
    editorial_action(app, A, author, "public-settings-save", save.clone())
        .await
        .assert_status(403);
    let before = tree.active()?;
    editorial_action(app, A, owner, "public-settings-save", save)
        .await
        .assert_ok();
    let queue = async |revision: Value| {
        let r = review(app, owner).await;
        editorial_action(app,A,owner,"public-settings-select",json!({"revision_id":revision,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    };
    queue(json!(id)).await;
    assert_eq!(tree.active()?, before);

    let request = json!({"revision_id":null,"content_id":null,"content_revision":null,"allow_external":false});
    let sample = editorial_action(app, A, author, "theme-preview", request.clone())
        .await
        .json();
    let limited = sample["url"].as_str().unwrap();
    app.get(limited).await.assert_ok();
    app.get(format!("{limited}identity/logo"))
        .await
        .assert_status(404);
    let sample = editorial_action(app, A, owner, "theme-preview", request)
        .await
        .json();
    let private = sample["url"].as_str().unwrap();
    let html = app.get(private).await;
    html.assert_ok();
    assert!(html.text().contains("identity/favicon"));
    assert!(!html.text().contains(&media));
    for slot in ["logo", "favicon"] {
        let response = app.get(format!("{private}identity/{slot}")).await;
        response.assert_ok();
        assert!(
            response
                .header("cache-control")
                .unwrap()
                .contains("no-store")
        );
        assert!(
            response
                .header("content-type")
                .unwrap()
                .starts_with("image/png")
        );
    }
    app.get(format!("{private}identity/{source}"))
        .await
        .assert_status(404);

    apply(app, owner).await;
    let public = tree.active()?.unwrap();
    let html = std::fs::read_to_string(tree.artifact_path(public, "/", "html")?)?;
    let route = {
        let dom = scraper::Html::parse_document(&html);
        let icon = dom
            .select(&scraper::Selector::parse("link[rel=icon]").unwrap())
            .next()
            .unwrap()
            .value()
            .attr("href")
            .unwrap();
        let logo = dom
            .select(&scraper::Selector::parse("header img.achrix-logo").unwrap())
            .next()
            .unwrap()
            .value()
            .attr("src")
            .unwrap();
        assert_eq!(icon, logo);
        assert!(icon.contains(&format!("/_achrix/media/{source}/")));
        url::Url::parse(icon)?.path().to_owned()
    };
    assert!(tree.artifact_path(public, &route, "png")?.is_file());
    app.get(format!("{limited}identity/logo")).await.assert_ok();
    queue(view["intended_revision"].clone()).await;
    apply(app, owner).await;
    assert_eq!(
        tree.retained_artifact(tree.active()?.unwrap(), &route)?,
        RetainedArtifact::Gone
    );
    app.get(format!("{limited}identity/logo"))
        .await
        .assert_status(404);
    // The owner still holds a private ticket pinned to the earlier selection.
    app.get(format!("{private}identity/favicon"))
        .await
        .assert_ok();
    editorial_action(
        app,
        A,
        owner,
        "public-settings-save",
        json!({"expected_head":id,"revision_id":Uuid::new_v4(),"settings":view["settings"]}),
    )
    .await
    .assert_ok();
    println!(
        "PASS: exact shared logo and favicon, permission-scoped previews, activation and withdrawal"
    );
    Ok(())
}

// A second site receives portable source and its own copies of declared assets.
// Neither the source authority nor its resolved public cards are transferred.
async fn reuse_on_second_site(
    app: &Application,
    author: &TestResponse,
    revision: Uuid,
    source: &Theme,
) -> Result<()> {
    let export = app
        .get(format!("{A}?action=theme-export&revision={revision}"))
        .with_cookies_from(author)
        .await;
    export.assert_ok();
    // Site B's local fixture account only has content read access.
    let reader = login(app, B, "owner", "synthetic-local-b-password", "local").await;
    page(app, &format!("{B}?view=themes"), Some(&reader))
        .await
        .assert_forbidden();
    let owner = login(app, CONTROL, "owner", "synthetic-control-password", "local").await;
    let destination = format!("{CONTROL}?site={SITE_B}");
    let session = page(app, &format!("{destination}&view=themes"), Some(&owner)).await;
    let p = props(&session);
    assert_eq!(p["editorial_context"]["site"], SITE_B);
    let theme = Uuid::new_v4();
    let id = Uuid::new_v4();
    let imported = app
        .post(format!("{destination}&action=theme-import"))
        .header("accept", "application/json")
        .header("x-csrf-token", p["csrf"].as_str().unwrap())
        .header(
            "x-achrix-workspace-actor",
            p["editorial_context"]["actor_key"].as_str().unwrap(),
        )
        .header(
            "x-achrix-workspace-site",
            p["editorial_context"]["site"].as_str().unwrap(),
        )
        .with_cookies_from(&session)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(export.bytes().to_vec(), "magazine.zip"),
        )
        .form([
            ("theme_id", theme.to_string()),
            ("revision_id", id.to_string()),
        ])
        .await;
    imported.assert_ok();
    assert_eq!(imported.json()["status"], "saved");
    let ticket = editorial_action(
        app,
        &destination,
        &session,
        "theme-preview",
        json!({"revision_id":id,"sample":"home","allow_external":false}),
    )
    .await;
    ticket.assert_ok();
    let ticket = ticket.json();
    assert_eq!(ticket["theme_revision"], json!(id));
    let url = ticket["url"].as_str().unwrap();
    assert!(url.starts_with("https://preview-b.example.test/"));
    let sample = app.get(url).await;
    assert_eq!(sample.status().as_u16(), 200);
    assert!(sample.text().contains("<h2>مجله</h2>"));
    assert!(sample.header("cache-control").unwrap().contains("no-store"));
    let result = app
        .get(format!("{destination}&action=theme-view&theme={theme}"))
        .with_cookies_from(&owner)
        .await;
    result.assert_ok();
    let view = result.json();
    assert_eq!(view["revision"]["source"], json!(source));
    assert_eq!(view["head_revision"], json!(id));
    assert_ne!(view["active_revision"], json!(id));
    assert_ne!(view["intended_revision"], json!(id));
    println!(
        "PASS: portable magazine ZIP on another site, isolated destination preview, identical source and independent inactive revision"
    );
    Ok(())
}

async fn import_assets(app: &Application, session: &TestResponse) -> Result<()> {
    use std::{
        io::{Cursor, Write},
        sync::{Arc, Mutex},
    };
    use zip::{ZipWriter, write::SimpleFileOptions};
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    archive.start_file("theme.json", options).unwrap();
    serde_json::to_writer(
        &mut archive,
        &json!({"format_version":1,"name":"Batch fixture","assets":{"assets/a.css":"css","assets/b.css":"css","assets/c.css":"css"}}),
    )?;
    for (name, body) in Theme::builtin().sources.files().into_iter().chain([
        ("assets/a.css", "a{}"),
        ("assets/b.css", "b{}"),
        ("assets/c.css", "a{}"),
    ]) {
        archive.start_file(name, options).unwrap();
        archive.write_all(body.as_bytes())?;
    }
    let bytes = archive.finish().unwrap().into_inner();
    let queries = Arc::new(Mutex::new((0, 0)));
    let observe = queries.clone();
    app.scope(async move || {
        laravel::db::listen(move |q| {
            if q.sql.contains("INSERT INTO theme_assets") {
                observe.lock().unwrap().0 += 1;
            }
            if q.sql.contains("JOIN theme_assets") {
                observe.lock().unwrap().1 += 1;
            }
        });
    })
    .await;
    let p = props(session);
    for _ in 0..2 {
        let imported = app
            .post(format!("{A}?action=theme-import"))
            .header("accept", "application/json")
            .header("x-csrf-token", p["csrf"].as_str().unwrap())
            .header(
                "x-achrix-workspace-actor",
                p["editorial_context"]["actor_key"].as_str().unwrap(),
            )
            .header(
                "x-achrix-workspace-site",
                p["editorial_context"]["site"].as_str().unwrap(),
            )
            .with_cookies_from(session)
            .attach(
                "file",
                laravel::http::client::Attachment::from_data(bytes.clone(), "fixture.zip"),
            )
            .form([
                ("theme_id", Uuid::new_v4().to_string()),
                ("revision_id", Uuid::new_v4().to_string()),
            ])
            .await;
        imported.assert_ok();
        assert_eq!(imported.json()["status"], "saved");
    }
    assert_eq!(*queries.lock().unwrap(), (2, 2));
    Ok(())
}
