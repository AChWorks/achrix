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
    let (base, path, topology, site, prefix) = installation().await?;
    let setup = crate::app::configure(
        Env::from_process(),
        topology.clone(),
        None,
        false,
        path.clone(),
    )?
    .create();
    let address = ADDRESS;
    let password = PASSWORD;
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
    native_connections(&app, address, &session).await?;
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
    taxonomy_publication::exercise(&tree, action, review).await?;
    println!(
        "PASS: test-only Note saved and replayed, exact view, Page mismatch, standalone publication and exclusion from latest posts"
    );
    Ok(())
}

#[path = "taxonomy_publication.rs"]
mod taxonomy_publication;
const ADDRESS: &str = "https://manage-kind.example.test/";
const PASSWORD: &str = "temporary-test-password";

#[laravel::test]
#[ignore = "dedicated connections installation from check-postgres.sh"]
async fn postgres_connection_setup() -> Result<()> {
    let (_, path, topology, _, _) = installation().await?;
    let app = crate::app::configure(Env::from_process(), topology, None, false, path)?.create();
    app.command("achrix:bootstrap-admin control")
        .expects_question("Administrator username", "kind-owner")
        .expects_password("Administrator password", PASSWORD)
        .expects_password("Confirm password", PASSWORD)
        .expects_confirmation("Initialize this administrator?", true)
        .await
        .assert_successful();
    Ok(())
}

async fn installation() -> Result<(PathBuf, PathBuf, Topology, Uuid, String)> {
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
    let address = ADDRESS;
    let password = PASSWORD;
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
    Ok((base, path, topology, site, prefix))
}

// Exercise the deployed routing pipeline without a second authentication adapter.
async fn native_connections(
    app: &laravel::Application,
    address: &str,
    session: &laravel::testing::TestResponse,
) -> Result<()> {
    let base = address.trim_end_matches('/');
    let metadata = format!("{base}/.well-known/oauth-protected-resource/mcp");
    assert_eq!(app.get(&metadata).await.status(), 404);
    let change = async |data: Value| {
        let r = app
            .post(format!("{address}?action=connections"))
            .with_cookies_from(session)
            .header(
                "x-csrf-token",
                session
                    .assert_inertia()
                    .prop("csrf")
                    .unwrap()
                    .as_str()
                    .unwrap(),
            )
            .json(data)
            .await;
        assert_eq!(r.status(), 303);
    };
    change(json!({"command":"enable"})).await;
    let callback = "https://client.example.test/callback?fixed=1";
    let client = json!({"client_id":"fixture","redirect_uris":[callback],"token_endpoint_auth_method":"none"});
    change(json!({"command":"register","metadata":client.to_string()})).await;
    let settings = app
        .get(format!("{address}?view=settings"))
        .with_cookies_from(session)
        .await;
    assert_eq!(
        settings
            .assert_inertia()
            .prop("integration_settings")
            .unwrap()["clients"][0]["client_id"],
        "fixture"
    );
    assert_eq!(
        app.get(&metadata).await.json()["authorization_servers"][0],
        format!("{base}/oauth")
    );
    let spec = app.get(format!("{base}/api/openapi.json")).await.json();
    let paths = spec["paths"].as_object().unwrap();
    assert!(paths.contains_key("/connection_capabilities"));
    for name in ["media_upload_file", "theme_import_file", "theme_asset_file"] {
        assert!(!paths.contains_key(&format!("/{name}")));
    }
    for name in ["list", "zones", "timezone", "save", "cancel", "publish_now"] {
        assert!(paths.contains_key(&format!("/schedule_{name}")));
    }
    assert!(paths.contains_key("/taxonomy_tree") && paths.contains_key("/taxonomy_publish"));
    let authorize = app
        .get(format!(
            "{base}/.well-known/oauth-authorization-server/oauth"
        ))
        .await
        .json()["authorization_endpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    let original = app
        .post(format!("{base}/mcp"))
        .with_cookies_from(session)
        .json(json!({}))
        .await;
    assert_eq!(original.status(), 401);
    assert!(
        original
            .header("www-authenticate")
            .unwrap()
            .contains(&metadata)
    );
    let authorize = async |channel: &str, redirect: &str, decision: &str| {
        let mut url = url::Url::parse(&authorize).unwrap();
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", "fixture"),
            ("redirect_uri", redirect),
            ("scope", "content:read draft:write"),
            ("resource", &format!("{base}/{channel}")),
            ("state", "a+b & c"),
            ("code_challenge_method", "S256"),
            (
                "code_challenge",
                "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            ),
        ]);
        let review = app.get(url.as_str()).with_cookies_from(session).await;
        if redirect != callback {
            assert_eq!(review.status(), 403);
            return String::new();
        }
        let page = review.assert_inertia();
        let consent = page.prop("consent").unwrap();
        assert_eq!(consent["client"], "fixture");
        if decision == "allow" {
            for selected in ["", "accounts:manage", "content:read theme:publish"] {
                let refused = app
                    .post(consent["action"].as_str().unwrap())
                    .with_cookies_from(&review)
                    .form(
                        json!({"_token":page.prop("csrf"),"decision":"allow","selected":selected}),
                    )
                    .await;
                assert!(matches!(refused.status().as_u16(), 400 | 403 | 422));
                assert!(refused.header("location").is_none());
            }
        }
        let submit = async || {
            app.post(consent["action"].as_str().unwrap())
                .with_cookies_from(&review)
                .form(json!({"_token":page.prop("csrf"),"decision":decision,"selected":consent["scope"]}))
                .await
        };
        // Two real requests can race with the same browser session.
        let (first, second) = tokio::join!(submit(), submit());
        let (reply, duplicate) = if first.status() == 303 {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!(duplicate.status(), 409);
        assert!(duplicate.header("location").is_none());
        assert_eq!(reply.status(), 303);
        let location = url::Url::parse(reply.header("location").unwrap()).unwrap();
        assert_eq!(location.host_str(), Some("client.example.test"));
        let args = crate::integrations::fields(location.query().unwrap().as_bytes()).unwrap();
        assert_eq!(args["state"], "a+b & c");
        assert_eq!(args["fixed"], "1");
        if decision == "deny" {
            assert_eq!(args["error"], "access_denied");
            assert!(args["code"].is_null());
            return String::new();
        }
        let exchange = async || {
            app.post(format!("{base}/oauth/token")).form(json!({"grant_type":"authorization_code","client_id":"fixture","code":args["code"],
            "redirect_uri":callback,"resource":format!("{base}/{channel}"),"code_verifier":"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"})).await
        };
        let token = exchange().await;
        assert_eq!(token.status(), 200);
        token.json()["access_token"].as_str().unwrap().to_owned()
    };
    authorize("api", "https://other.example.test/", "allow").await;
    authorize("api", callback, "deny").await;
    let api = authorize("api", callback, "allow").await;
    let mcp = authorize("mcp", callback, "allow").await;
    let list = async |token: &str| {
        app.post(format!("{base}/api/content_list"))
            .header("authorization", format!("Bearer {token}"))
            .json(json!({"kind":"post"}))
            .await
    };
    assert_eq!(list(&mcp).await.status(), 401);
    assert_eq!(list(&api).await.status(), 200);
    let bad = app
        .post(format!("{base}/api/content_list"))
        .header("authorization", format!("Bearer {api}"))
        .json(json!({"kind":"post","status":"unknown"}))
        .await;
    assert_eq!(bad.status(), 422);
    assert_eq!(bad.json()["error"], "invalid_content_status");
    let rpc = async |method: &str, params: Value| {
        app.post(format!("{base}/mcp"))
            .header("host", "manage-kind.example.test")
            .header("authorization", format!("Bearer {mcp}"))
            .header("mcp-protocol-version", "2025-11-25")
            .json(json!({"jsonrpc":"2.0","method":method,"params":params,"id":1}))
            .header("accept", "application/json, text/event-stream")
            .await
    };
    let tools = rpc("tools/list", json!({})).await;
    assert_eq!(tools.status(), 200);
    if std::env::var_os("ACHRIX_REQUEST_BODY_BYTES").is_none() {
        let padded = rpc(
            "tools/list",
            json!({"_meta":{"testPadding":" ".repeat(4*1024*1024)}}),
        )
        .await;
        assert_eq!(padded.status(), 200);
    }
    assert_eq!(
        tools.json()["result"]["tools"].as_array().unwrap().len(),
        paths.len()
    );
    let called = rpc(
        "tools/call",
        json!({"name":"content_list","arguments":{"kind":"post"}}),
    )
    .await;
    assert!(called.json()["result"]["structuredContent"]["items"].is_array());
    let home = app.get(address).with_cookies_from(session).await;
    let grants = home.assert_inertia().prop("connections").unwrap().clone();
    assert_eq!(grants.as_array().unwrap().len(), 2);
    let id = &grants
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["resource"] == format!("{base}/api"))
        .unwrap()["id"];
    change(json!({"command":"disconnect","connection":id})).await;
    assert_eq!(list(&api).await.status(), 401);
    change(json!({"command":"disable"})).await;
    assert_eq!(rpc("tools/list", json!({})).await.status(), 404);
    Ok(())
}
