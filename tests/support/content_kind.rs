// SPDX-License-Identifier: MPL-2.0
//! Compiled only into the library test executable. The dedicated installation
//! has no shared database, account or root with the ordinary fixtures.
use crate::config::topology::{Scope, Topology};
use laravel::{
    Result,
    config::Env,
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use serde_json::{Value, json};
use std::{env, path::PathBuf};
use uuid::Uuid;

#[laravel::test]
#[ignore = "dedicated synthetic kind installation from check-postgres.sh"]
async fn postgres_third_kind() -> Result<()> {
    assert_eq!(env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let prefix = env::var("FIXTURE_PREFIX").unwrap();
    assert!(
        prefix.starts_with("achrixt_")
            && prefix.len() == 20
            && prefix[8..].bytes().all(|c| c.is_ascii_hexdigit())
    );
    let base = PathBuf::from(env::var("FIXTURE_DIR").unwrap());
    let path = base.join("kind.json");
    assert_eq!(
        path,
        PathBuf::from(env::var("ACHRIX_TOPOLOGY_FILE").unwrap())
    );
    let topology = Topology::load(&path)?;
    let site = topology.site_ids().next().unwrap();
    let address = "https://manage-kind.example.test/";
    let password = "temporary-test-password";
    let setup = crate::app::configure_setup(
        Env::from_process(),
        topology.clone(),
        path.clone(),
        env::var("KIND_NATIVE").unwrap().into(),
    )?
    .create();
    setup
        .command(&format!(
            "achrix:setup --public-url https://kind.example.test/ --management-url {address}"
        ))
        .expects_question("Administrator username", "kind-owner")
        .expects_password("Administrator password", password)
        .expects_password("Confirm password", password)
        .expects_confirmation("Apply this setup plan?", true)
        .await
        .assert_successful();
    setup.scope(async || {
        let owner=topology.connection(Scope::Site(site))?;
        assert_eq!(owner.query("SELECT current_database()::text").scalar::<String>().await?,Some(format!("{prefix}_kind_site")));
        owner.transaction(async |tx|{
            tx.query("ALTER TABLE editorial_content DROP CONSTRAINT editorial_content_kind_check, ADD CHECK(kind IN ('post','page','note'))").statement().await?;
            tx.query("ALTER TABLE publication_content DROP CONSTRAINT publication_content_kind_check, ADD CHECK(kind IN ('post','page','note'))").statement().await?;
            Ok::<_,laravel::Error>(())
        }).await
    }).await?;
    let app = crate::app::configure(Env::from_process(), topology, None, false, path)?.create();
    let guest = app.get(address).await;
    let page = guest.assert_inertia();
    let session = app
        .post(format!("{address}?action=login"))
        .header("x-inertia", "true")
        .header("x-inertia-version", &page.page().version)
        .header("x-csrf-token", page.prop("csrf").unwrap().as_str().unwrap())
        .with_cookies_from(&guest)
        .json(json!({"login":"kind-owner","password":password}))
        .follow_redirects()
        .await;
    let signed = session.assert_inertia();
    let ctx = signed.prop("editorial_context").unwrap();
    let action = async |name: &str, draft: Value| {
        let response = app
            .post(format!("{address}?action={name}"))
            .header("accept", "application/json")
            .header(
                "x-csrf-token",
                signed.prop("csrf").unwrap().as_str().unwrap(),
            )
            .header(
                "x-achrix-workspace-actor",
                ctx["actor_key"].as_str().unwrap(),
            )
            .header("x-achrix-workspace-site", site.to_string())
            .with_cookies_from(&session)
            .json(json!({"draft_json":draft.to_string()}))
            .await;
        response.assert_ok();
        response.json()
    };
    let id = Uuid::new_v4();
    let draft = json!({"operation_id":Uuid::new_v4(),"content_id":id,"expected_head":null,
        "kind":"note","schema_version":1,"title":"A private test note","description":"",
        "route":"/note","language":"en","direction":"ltr","document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Example body"}]}]}});
    let saved = action("content-save", draft.clone()).await;
    assert_eq!(
        action("content-save", draft).await["receipt"],
        saved["receipt"]
    );
    let view = app
        .get(format!("{address}?view=notes&content={id}"))
        .with_cookies_from(&session)
        .await;
    assert_eq!(
        view.assert_inertia().prop("open_revision").unwrap()["kind"],
        "note"
    );
    app.get(format!("{address}?view=pages&content={id}"))
        .with_cookies_from(&session)
        .await
        .assert_status(404);
    let review = async || {
        app.get(format!("{address}?action=publication-review"))
            .with_cookies_from(&session)
            .await
            .json()
    };
    let old = review().await;
    action("publication-select",json!({"content_id":id,"revision_id":saved["receipt"]["revision_id"],"expected_intent":old["intent_version"],"expected_generation":old["active_generation"]})).await;
    let r = review().await;
    let applied=action("publication-apply",json!({"operation_id":Uuid::new_v4(),"expected_intent":r["intent_version"],"expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]})).await;
    assert_eq!(applied["state"], "confirmed");
    let tree = crate::publication::tree::Tree::new(base.join("kind-public"))?;
    let root = tree.active()?.unwrap();
    let read = |route: &str| {
        std::fs::read_to_string(tree.artifact_path(root, route, "html").unwrap()).unwrap()
    };
    let html = read("/note");
    assert!(html.contains("CreativeWork") && html.contains("Example body"));
    assert!(!read("/").contains("A private test note"));
    println!(
        "PASS: test-only Note saved and replayed, exact view, Page mismatch, standalone publication and exclusion from latest posts"
    );
    Ok(())
}
