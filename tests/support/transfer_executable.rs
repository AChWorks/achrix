// SPDX-License-Identifier: MPL-2.0
//! Native executable-Theme transfer, using only independently owned fixtures.
use super::*;
use app::config::topology::database_connection;
use app::{publication::tree::Tree, themes::model::Theme};
use uuid::Uuid;

const SITE: &str = "20000000-0000-4000-8000-000000000003";
const SOURCE: &str = "https://manage.guided.example.test/second";
const DESTINATION: &str = "https://manage-transfer.example.test/exec";
const PREVIEW: &str = "https://exec-preview.example.test/";
const ACTIVE_SCRIPT: &str = "document.body.dataset.transferredTheme = 'active';";
const DRAFT_SCRIPT: &str = "document.body.dataset.transferredTheme = 'draft';";

async fn review(app: &Application, at: &str, session: &TestResponse) -> Value {
    let response = app
        .get(format!("{at}?action=publication-review"))
        .with_cookies_from(session)
        .await;
    response.assert_ok();
    response.json()
}
async fn apply(app: &Application, at: &str, session: &TestResponse) {
    let r = review(app, at, session).await;
    let response=editorial_action(app,at,session,"publication-apply",json!({
        "operation_id":Uuid::new_v4(),"expected_intent":r["intent_version"],
        "expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]
    })).await;
    response.assert_ok();
    assert_eq!(response.json()["state"], "confirmed");
}
async fn select_theme(app: &Application, at: &str, session: &TestResponse, revision: Uuid) {
    let r = review(app, at, session).await;
    editorial_action(app,at,session,"theme-select",json!({
        "revision_id":revision,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]
    })).await.assert_ok();
}
async fn select_content(
    app: &Application,
    at: &str,
    session: &TestResponse,
    id: Uuid,
    revision: Value,
) {
    let r = review(app, at, session).await;
    editorial_action(app,at,session,"publication-select",json!({
        "content_id":id,"revision_id":revision,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]
    })).await.assert_ok();
}
async fn preview(
    app: &Application,
    at: &str,
    session: &TestResponse,
    revision: Value,
    origin: &str,
    script: &str,
) {
    let issued = editorial_action(
        app,
        at,
        session,
        "theme-preview",
        json!({
            "revision_id":revision,"content_id":null,"content_revision":null,"allow_external":false
        }),
    )
    .await;
    assert_eq!(issued.status().as_u16(), 200, "native preview issuance");
    let data = issued.json();
    let locator = data["url"].as_str().unwrap();
    assert!(locator.starts_with(origin));
    let rendered = app.get(locator).await;
    assert_eq!(rendered.status().as_u16(), 200, "isolated preview");
    assert!(
        rendered
            .header("cache-control")
            .unwrap()
            .contains("no-store")
    );
    assert_eq!(rendered.headers().get_all("set-cookie").iter().count(), 0);
    let js = app.get(format!("{locator}site.js")).await;
    assert_eq!(js.status().as_u16(), 200, "isolated preview script");
    assert_eq!(js.text(), script);
}

pub(super) async fn source(app: &Application) -> Result<()> {
    let admin = login(
        app,
        SOURCE,
        "second-owner",
        "synthetic-guided-password",
        "local",
    )
    .await;
    let id = Uuid::new_v4();
    let mut draft = json!({"operation_id":Uuid::new_v4(),"content_id":id,"expected_head":null,
        "kind":"post","schema_version":1,"title":"Executable transfer active","description":"",
        "route":"/formerly","language":"en","direction":"ltr",
        "document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Retained executable theme article"}]}]}
    });
    let saved = editorial_action(app, SOURCE, &admin, "content-save", draft.clone()).await;
    saved.assert_ok();
    let previous = saved.json()["receipt"]["revision_id"].clone();
    select_content(app, SOURCE, &admin, id, previous.clone()).await;
    let mut theme = Theme::builtin();
    theme.name = "Executable transfer theme".into();
    theme.sources.javascript = ACTIVE_SCRIPT.into();
    let theme_id = Uuid::new_v4();
    let active = Uuid::new_v4();
    editorial_action(
        app,
        SOURCE,
        &admin,
        "theme-save",
        json!({
            "theme_id":theme_id,"revision_id":active,"expected_head":null,"source":theme
        }),
    )
    .await
    .assert_ok();
    select_theme(app, SOURCE, &admin, active).await;
    apply(app, SOURCE, &admin).await;
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["expected_head"] = previous;
    draft["route"] = json!("/active");
    let saved = editorial_action(app, SOURCE, &admin, "content-save", draft.clone()).await;
    saved.assert_ok();
    select_content(
        app,
        SOURCE,
        &admin,
        id,
        saved.json()["receipt"]["revision_id"].clone(),
    )
    .await;
    apply(app, SOURCE, &admin).await;
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["expected_head"] = saved.json()["receipt"]["revision_id"].clone();
    draft["route"] = json!("/unpublished");
    draft["title"] = json!("Executable transfer draft");
    let saved = editorial_action(app, SOURCE, &admin, "content-save", draft).await;
    saved.assert_ok();
    select_content(
        app,
        SOURCE,
        &admin,
        id,
        saved.json()["receipt"]["revision_id"].clone(),
    )
    .await;
    theme.sources.javascript = DRAFT_SCRIPT.into();
    let pending = Uuid::new_v4();
    editorial_action(
        app,
        SOURCE,
        &admin,
        "theme-save",
        json!({
            "theme_id":theme_id,"revision_id":pending,"expected_head":active,"source":theme
        }),
    )
    .await
    .assert_ok();
    select_theme(app, SOURCE, &admin, pending).await;
    let r = review(app, SOURCE, &admin).await;
    assert_eq!(r["active_theme"], json!(active));
    assert_eq!(r["intended_theme"], json!(pending));
    preview(
        app,
        SOURCE,
        &admin,
        json!(active),
        "https://preview-source.example.test/",
        ACTIVE_SCRIPT,
    )
    .await;
    println!(
        "PASS: native independent executable source, actual dedicated preview and separately retained active/pending theme and content"
    );
    Ok(())
}

fn root() -> PathBuf {
    PathBuf::from(std::env::var("CAPTURE_PROOF").unwrap())
        .join("destination/executable-publication")
}

pub(super) fn reader() -> Result<()> {
    let Some(public) = publication_http::PublicHttp::start(&root()) else {
        return Ok(());
    };
    assert_eq!(public.request("/second/active", &[]).status, 200);
    let output = std::process::Command::new(std::env::var_os("CAPTURE_APP").unwrap())
        .args([
            "achrix:prepare-transferred-publication",
            "--site",
            SITE,
            "--public-origin",
            "https://exec-transfer.example.test",
            "--public-base-path",
            "/moved",
            "--management-origin",
            "https://manage-transfer.example.test",
            "--management-base-path",
            "/exec",
            "--preview-origin",
            "https://exec-preview.example.test",
            "--operation-id",
            "40000000-0000-4000-8000-000000000030",
            "--expected-generation",
            &std::env::var("CAPTURE_EXEC_GENERATION").unwrap(),
        ])
        .output()?;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("Drain the destination publication readers before regeneration")
    );
    assert_eq!(public.request("/second/active", &[]).status, 200);
    drop(public);
    println!(
        "PASS: actual enrolled destination Nginx reader prevents reprojection until its owned workers drain"
    );
    Ok(())
}

pub(super) async fn destination(app: &Application) -> Result<()> {
    let admin = login(
        app,
        DESTINATION,
        "second-owner",
        "synthetic-guided-password",
        "local",
    )
    .await;
    let r = review(app, DESTINATION, &admin).await;
    assert!(r["theme_pending"].as_bool().unwrap());
    assert_eq!(r["pending_count"], 1);
    assert_ne!(r["active_theme"], r["intended_theme"]);
    let tree = Tree::new(root())?;
    let generation = tree.active()?.expect("transferred executable generation");
    let html = std::fs::read_to_string(tree.artifact_path(generation, "/moved/active", "html")?)?;
    assert!(html.contains("Executable transfer active"));
    assert!(html.contains("https://exec-transfer.example.test/moved/active"));
    assert!(!html.contains("Executable transfer draft"));
    let src=app.scope(async || {
        let site=database_connection(app::config::topology::Scope::Site(SITE.parse().unwrap()))?;
        let theme: Value=site.query("SELECT source FROM theme_revisions WHERE id=(SELECT theme_revision FROM publication_generations WHERE id=(SELECT active_generation FROM publication_state))").scalar().await?.expect("retained active theme");
        Ok::<_,laravel::Error>(serde_json::from_value::<Theme>(theme)?)
    }).await?;
    let route = format!("/moved/_achrix/theme/{}/site.js", src.asset_identity()?);
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(generation, &route, "js")?)?,
        ACTIVE_SCRIPT
    );
    if let Some(public) = publication_http::PublicHttp::start(&root()) {
        assert_eq!(public.request("/moved/active", &[]).status, 200);
        let js = public.request(&route, &[]);
        assert_eq!(js.status, 200);
        assert_eq!(js.body, ACTIVE_SCRIPT.as_bytes());
        assert!(js.header("content-type").unwrap().contains("javascript"));
        let redirect = public.request("/moved/formerly", &[]);
        assert_eq!(redirect.status, 308);
        assert_eq!(
            redirect.header("location"),
            Some("https://exec-transfer.example.test/moved/active")
        );
        for path in ["/moved/unpublished", "/second/active"] {
            assert_eq!(public.request(path, &[]).status, 404);
        }
    }
    preview(
        app,
        DESTINATION,
        &admin,
        r["active_theme"].clone(),
        PREVIEW,
        ACTIVE_SCRIPT,
    )
    .await;
    preview(
        app,
        DESTINATION,
        &admin,
        r["intended_theme"].clone(),
        PREVIEW,
        DRAFT_SCRIPT,
    )
    .await;
    assert_eq!(tree.active()?, Some(generation));
    println!(
        "PASS: actual restored executable Theme and isolated destination preview, active script and canonical redirect, pending draft remains unpublished"
    );
    Ok(())
}
