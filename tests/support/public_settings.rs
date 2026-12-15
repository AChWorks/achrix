// SPDX-License-Identifier: MPL-2.0
//! Actual selected-site public settings, owned-generation and discovery tests.
use super::{
    A, Application, MakesHttpRequests, Result, SITE_B, TestResponse, db, editorial_action,
};
use app::publication::tree::{RetainedArtifact, Tree};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::MetadataExt};
use uuid::Uuid;

async fn review(app: &Application, session: &TestResponse, target: &str) -> Value {
    let r = app
        .get(format!(
            "{target}{}action=publication-review",
            if target.contains('?') { "&" } else { "?" }
        ))
        .with_cookies_from(session)
        .await;
    r.assert_ok();
    r.json()
}
async fn view(app: &Application, session: &TestResponse, target: &str) -> Value {
    let r = app
        .get(format!(
            "{target}{}action=public-settings",
            if target.contains('?') { "&" } else { "?" }
        ))
        .with_cookies_from(session)
        .await;
    r.assert_ok();
    r.json()
}
async fn select(app: &Application, session: &TestResponse, target: &str, id: Value) {
    let current = review(app, session, target).await;
    editorial_action(app,target,session,"public-settings-select",json!({"revision_id":id,"expected_intent":current["intent_version"],"expected_generation":current["active_generation"]})).await.assert_ok();
}
fn apply_request(review: &Value) -> Value {
    json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":review["intent_version"],"expected_generation":review["active_generation"],"expected_dependencies":review["dependency_digest"]})
}
async fn apply(app: &Application, session: &TestResponse, target: &str) -> Value {
    let review = review(app, session, target).await;
    let request = apply_request(&review);
    let r = editorial_action(app, target, session, "publication-apply", request.clone()).await;
    r.assert_ok();
    assert_eq!(r.json()["state"], "confirmed");
    assert_eq!(
        editorial_action(app, target, session, "publication-apply", request)
            .await
            .json(),
        r.json()
    );
    r.json()
}
async fn save(
    app: &Application,
    session: &TestResponse,
    target: &str,
    id: &str,
    parent: Value,
    settings: Value,
) {
    let request = json!({"revision_id":id,"expected_head":parent,"settings":settings});
    let r = editorial_action(
        app,
        target,
        session,
        "public-settings-save",
        request.clone(),
    )
    .await;
    r.assert_ok();
    assert_eq!(r.json()["status"], "saved");
    assert_eq!(
        editorial_action(app, target, session, "public-settings-save", request)
            .await
            .json()["status"],
        "replayed"
    );
}
async fn move_other_origin(app: &Application, origin: &str) -> Result<()> {
    // Disposable catalog fixture only. No product binding mutation API.
    app.scope(async || {
        let conn = db::connection("control")?;
        conn.transaction(async |tx| {
            tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE")
                .scalar::<bool>()
                .await?;
            db::query!(
                tx,
                "UPDATE sites SET public_origin={origin} WHERE id={SITE_B}::uuid"
            )
            .statement()
            .await?;
            Ok::<(), laravel::Error>(())
        })
        .await
    })
    .await
}
pub(super) async fn root(
    app: &Application,
    session: &TestResponse,
    tree: &Tree,
    content: &str,
    revision: &str,
) -> Result<()> {
    let initial = view(app, session, A).await;
    assert!(initial["head_revision"].is_null());
    assert_eq!(initial["draft_robots"]["owner"], "host");
    assert_eq!(
        initial["draft_robots"]["excluded_bindings"],
        json!(["/news"])
    );
    assert!(
        initial["draft_robots"]["opt_out_agents"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let original = tree.active()?.unwrap();
    let id = Uuid::new_v4().to_string();
    let mut settings = initial["settings"].clone();
    settings["title"] = json!("Public fixture <title>");
    settings["description"] = json!("Public site description");
    settings["language"] = json!("fa");
    settings["direction"] = json!("rtl");
    settings["navigation"] = json!([{"label":"خبرها & home","href":"/fixture-publication"}]);
    settings["discovery"]["openai_training_opt_out"] = json!(true);
    settings["discovery"]["anthropic_search_opt_out"] = json!(true);
    let mut invalid = settings.clone();
    invalid["navigation"][0]["href"] = json!("javascript:alert(1)");
    editorial_action(
        app,
        A,
        session,
        "public-settings-save",
        json!({"revision_id":Uuid::new_v4().to_string(),"expected_head":null,"settings":invalid}),
    )
    .await
    .assert_status(422);
    save(app, session, A, &id, Value::Null, settings.clone()).await;
    assert_eq!(tree.active()?, Some(original));
    let mut stale = settings.clone();
    stale["title"] = json!("Stale draft");
    assert_eq!(
        editorial_action(
            app,
            A,
            session,
            "public-settings-save",
            json!({"revision_id":Uuid::new_v4().to_string(),"expected_head":null,"settings":stale})
        )
        .await
        .json()["status"],
        "head_conflict"
    );
    let current = review(app, session, A).await;
    editorial_action(app,A,session,"publication-select",json!({"content_id":content,"revision_id":revision,"expected_intent":current["intent_version"],"expected_generation":current["active_generation"]})).await.assert_ok();
    select(app, session, A, json!(id)).await;
    let reviewed = review(app, session, A).await;
    assert_eq!(reviewed["settings_pending"], true);
    assert_eq!(reviewed["robots"]["owner"], "host");
    assert_eq!(
        reviewed["robots"]["opt_out_agents"],
        json!(["GPTBot", "Claude-SearchBot"])
    );
    let stale = apply_request(&reviewed);
    move_other_origin(app, "https://separate.example.test").await?;
    // Review captured shared ownership. A later dedicated origin cannot
    // silently activate the same request, even with unchanged content intent.
    let rejected = editorial_action(app, A, session, "publication-apply", stale.clone()).await;
    rejected.assert_ok();
    assert_eq!(rejected.json()["state"], "not_started");
    assert_eq!(tree.active()?, Some(original));
    assert_eq!(
        editorial_action(app, A, session, "publication-apply", stale)
            .await
            .json(),
        rejected.json()
    );
    let current = review(app, session, A).await;
    assert_eq!(current["robots"]["owner"], "site");
    apply(app, session, A).await;
    let root = tree.active()?.unwrap();
    let robots = fs::read_to_string(tree.artifact_path(root, "/robots.txt", "txt")?)?;
    assert!(robots.contains("User-agent: GPTBot\nDisallow: /"));
    assert!(robots.contains("User-agent: Claude-SearchBot\nDisallow: /"));
    assert!(!robots.contains("User-agent: OAI-SearchBot"));
    assert!(robots.contains("Sitemap: https://a.example.test/sitemap.xml"));
    let article = fs::read_to_string(tree.artifact_path(root, "/fixture-publication", "html")?)?;
    let home = fs::read_to_string(tree.artifact_path(root, "/", "html")?)?;
    assert!(article.contains("Public fixture &lt;title&gt;"));
    assert!(article.contains("خبرها &amp; home"));
    assert!(home.contains("Public site description") && home.contains("lang=\"fa\" dir=\"rtl\""));
    assert!(!article.contains("name=\"robots\""));
    let article_path = tree.artifact_path(root, "/fixture-publication", "html")?;
    let article_inode = fs::metadata(&article_path)?.ino();
    if let Some(http) = super::publication_http::PublicHttp::start(
        &std::path::PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("publication-a"),
    ) {
        let response = http.request("/robots.txt", &[]);
        assert_eq!(response.status, 200);
        assert!(
            response
                .header("content-type")
                .unwrap()
                .starts_with("text/plain")
        );
        assert_eq!(response.body, robots.as_bytes());
    }
    let training = Uuid::new_v4().to_string();
    settings["discovery"]["openai_training_opt_out"] = json!(false);
    save(app, session, A, &training, json!(id), settings.clone()).await;
    select(app, session, A, json!(training)).await;
    assert!(review(app, session, A).await["affected_articles"].is_null());
    apply(app, session, A).await;
    let next = tree.active()?.unwrap();
    assert_eq!(
        fs::metadata(tree.artifact_path(next, "/fixture-publication", "html")?)?.ino(),
        article_inode
    );
    let robots = fs::read_to_string(tree.artifact_path(next, "/robots.txt", "txt")?)?;
    assert!(!robots.contains("GPTBot"));
    let hide = Uuid::new_v4().to_string();
    settings["discovery"]["noindex"] = json!(true);
    settings["discovery"]["nosnippet"] = json!(true);
    save(app, session, A, &hide, json!(training), settings.clone()).await;
    select(app, session, A, json!(hide)).await;
    apply(app, session, A).await;
    let hidden = tree.active()?.unwrap();
    let restricted =
        fs::read_to_string(tree.artifact_path(hidden, "/fixture-publication", "html")?)?;
    assert!(restricted.contains("content=\"noindex, nosnippet\""));
    assert!(tree.retained_artifact(hidden, "/sitemap.xml")? == RetainedArtifact::Gone);
    let robots = fs::read_to_string(tree.artifact_path(hidden, "/robots.txt", "txt")?)?;
    assert!(!robots.contains("Sitemap:"));
    let date = |markup: &str| {
        markup
            .split("\"dateModified\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    };
    assert_eq!(date(&article), date(&restricted));
    let current = view(app, session, A).await;
    assert_eq!(current["active_revision"], hide);
    assert_eq!(current["history"]["items"].as_array().unwrap().len(), 3);
    select(app, session, A, json!(id)).await;
    apply(app, session, A).await;
    let restored = tree.active()?.unwrap();
    assert_eq!(
        fs::read_to_string(tree.artifact_path(restored, "/fixture-publication", "html")?)?,
        article
    );
    assert!(
        tree.artifact_path(restored, "/sitemap.xml", "xml")?
            .is_file()
    );
    // Restore shared origin; no site-wide training disallow may take over
    // the other site's public path. The shared host owns the root resource.
    move_other_origin(app, "https://a.example.test").await?;
    let shared = review(app, session, A).await;
    assert_eq!(shared["origin_pending"], true);
    assert_eq!(shared["robots"]["owner"], "host");
    assert_eq!(shared["robots"]["excluded_bindings"], json!(["/news"]));
    apply(app, session, A).await;
    assert!(
        tree.retained_artifact(tree.active()?.unwrap(), "/robots.txt")? == RetainedArtifact::Gone
    );
    select(app, session, A, Value::Null).await;
    apply(app, session, A).await;
    assert!(view(app, session, A).await["active_revision"].is_null());
    println!(
        "PASS: actual public settings draft/version/replay, safe navigation, stale ownership, dedicated robots HTTP, independent provider preferences, noindex/sitemap restoration, unchanged content date and shared host ownership"
    );
    Ok(())
}
pub(super) async fn nested(
    app: &Application,
    session: &TestResponse,
    target: &str,
    tree: &Tree,
    archive: &str,
) -> Result<()> {
    let initial = view(app, session, target).await;
    assert_eq!(initial["draft_robots"]["owner"], "host");
    assert_eq!(initial["draft_robots"]["base_path"], "/news");
    let root = tree.active()?.unwrap();
    let inode = |root, path| -> Result<u64> {
        Ok(fs::metadata(tree.artifact_path(root, path, "html")?)?.ino())
    };
    let article = inode(root, "/news/archive-fixture-01")?;
    let archive_inode = inode(root, archive)?;
    let home = inode(root, "/news/")?;
    let mut settings = initial["settings"].clone();
    settings["description"] = json!("Only home metadata changes");
    let id = Uuid::new_v4().to_string();
    save(app, session, target, &id, Value::Null, settings.clone()).await;
    select(app, session, target, json!(id)).await;
    assert!(review(app, session, target).await["affected_articles"].is_null());
    apply(app, session, target).await;
    let next = tree.active()?.unwrap();
    assert_eq!(inode(next, "/news/archive-fixture-01")?, article);
    assert_eq!(inode(next, archive)?, archive_inode);
    assert_ne!(inode(next, "/news/")?, home);
    let id2 = Uuid::new_v4().to_string();
    settings["language"] = json!("fa");
    settings["direction"] = json!("rtl");
    save(app, session, target, &id2, json!(id), settings).await;
    select(app, session, target, json!(id2)).await;
    apply(app, session, target).await;
    let next = tree.active()?.unwrap();
    assert_eq!(inode(next, "/news/archive-fixture-01")?, article);
    assert_ne!(inode(next, archive)?, archive_inode);
    assert!(
        fs::read_to_string(tree.artifact_path(next, archive, "html")?)?
            .contains("lang=\"fa\" dir=\"rtl\"")
    );
    select(app, session, target, Value::Null).await;
    apply(app, session, target).await;
    println!(
        "PASS: nested public settings dependency scope: description only home, language/direction collections only, article inode unchanged"
    );
    Ok(())
}
