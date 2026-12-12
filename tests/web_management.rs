// SPDX-License-Identifier: MPL-2.0
//! Exercise the installed route composition against the disposable PostgreSQL
//! topology. No test-only authentication or management handlers are mounted.
use app::config::topology::Topology;
use laravel::{
    Application, Result,
    config::Env,
    db,
    testing::{MakesHttpRequests, TestResponse},
};
use serde_json::{Value, json};
use std::path::PathBuf;

const A: &str = "https://manage-a.example.test/";
const B: &str = "https://manage-a.example.test/team";
const CONTROL: &str = "https://control.other.test:8443/control";
const SITE_B: &str = "10000000-0000-4000-8000-000000000003";

fn application() -> Application {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    app::app::configure(
        Env::from_process(),
        Topology::load(&path).unwrap(),
        None,
        false,
        path,
    )
    .unwrap()
    .with_env("BCRYPT_ROUNDS", "4")
    .with_env("SESSION_COOKIE", "achrix_session")
    .with_env("SESSION_ENCRYPT", "true")
    .create()
}

fn props(response: &TestResponse) -> Value {
    response.assert_ok();
    let asserted = response.assert_inertia();
    asserted.component("Management");
    assert!(
        response
            .header("cache-control")
            .unwrap_or("")
            .contains("no-store")
    );
    Value::Object(asserted.page().props.clone())
}

async fn page(app: &Application, address: &str, session: Option<&TestResponse>) -> TestResponse {
    let mut request = app.get(address);
    if let Some(session) = session {
        request = request
            .header("x-inertia", "true")
            .header(
                "x-inertia-version",
                &session.assert_inertia().page().version,
            )
            .with_cookies_from(session);
    }
    request.await
}

async fn action(app: &Application, url: &str, session: &TestResponse, data: Value) -> TestResponse {
    let token = props(session)["csrf"].as_str().unwrap().to_owned();
    app.post(url)
        .header("x-inertia", "true")
        .header(
            "x-inertia-version",
            &session.assert_inertia().page().version,
        )
        .header("x-csrf-token", token)
        .with_cookies_from(session)
        .json(data)
        .follow_redirects()
        .await
}

async fn login(
    app: &Application,
    address: &str,
    name: &str,
    password: &str,
    namespace: &str,
) -> TestResponse {
    let guest = page(app, address, None).await;
    let guest_props = props(&guest);
    assert_eq!(guest_props["screen"], "login");
    assert_eq!(guest_props["address"], address);
    assert!(guest_props.get("actor").is_none());
    let response = action(
        app,
        guest_props["navigation"]["sign_in"].as_str().unwrap(),
        &guest,
        json!({"login":name,"password":password,"namespace":namespace}),
    )
    .await;
    let signed = props(&response);
    assert_eq!(signed["actor"]["login"], name);
    assert_eq!(signed["address"], address);
    assert!(!response.text().contains(password));
    response
}

#[laravel::test]
#[ignore = "requires the disposable PostgreSQL and built UI from scripts/check-postgres.sh"]
async fn postgres_web_management() -> Result<()> {
    let app = application();
    let root = app.get(A).await;
    root.assert_ok().assert_see("AChrix");
    let a = login(&app, A, "owner", "synthetic-local-a-password", "local").await;
    let b = login(&app, B, "owner", "synthetic-local-b-password", "local").await;
    let control = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    for response in [&a, &b, &control] {
        assert_eq!(props(response)["actor"]["id"], "1");
    }
    let c = props(&control);
    assert_eq!(c["screen"], "sites");
    assert_eq!(c["sites"].as_array().unwrap().len(), 2);
    let b_site = c["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|site| site["id"] == SITE_B)
        .unwrap();
    assert_eq!(b_site["management_address"], B);
    let chosen = page(&app, b_site["manage_url"].as_str().unwrap(), Some(&control)).await;
    let selected = props(&chosen);
    assert_eq!(selected["screen"], "accounts");
    assert_eq!(selected["selected_address"], B);
    assert_eq!(selected["target_kind"], "site");
    assert_eq!(selected["creation_context"]["actor_scope"], "control");
    assert_eq!(
        selected["creation_context"]["target_scope"],
        format!("site:{SITE_B}")
    );
    assert_eq!(
        selected["creation_context"]["installation"],
        "10000000-0000-4000-8000-000000000001"
    );
    assert_eq!(selected["actor"]["id"], "1");
    assert_ne!(selected["creation_id"], selected["link_creation_id"]);
    assert_ne!(selected["creation_id"], selected["shared_creation_id"]);
    println!(
        "PASS: installed native root, nested and Control login, selected-site inventory and exact scoped navigation"
    );

    let settings = page(
        &app,
        selected["navigation"]["settings"].as_str().unwrap(),
        Some(&chosen),
    )
    .await;
    let policy = props(&settings);
    assert_eq!(policy["selected_address"], B);
    let original = policy["policy"]["override_minutes"].clone();
    let saved = action(
        &app,
        policy["navigation"]["save_settings"].as_str().unwrap(),
        &settings,
        json!({"minutes":240,"inherit":false}),
    )
    .await;
    assert_eq!(props(&saved)["notice"], "saved");
    assert_eq!(props(&saved)["policy"]["effective_minutes"], 240);
    let restored = action(
        &app,
        props(&saved)["navigation"]["save_settings"]
            .as_str()
            .unwrap(),
        &saved,
        json!({"minutes":original,"inherit":original.is_null()}),
    )
    .await;
    assert_eq!(props(&restored)["policy"]["override_minutes"], original);
    println!("PASS: actual selected-site idle setting, readback and restoration");

    // All actions use the real, approved management handlers and synthetic
    // accounts in the selected disposable site, including exact retry.
    let accounts = page(
        &app,
        selected["navigation"]["accounts"].as_str().unwrap(),
        Some(&restored),
    )
    .await;
    let initial = props(&accounts);
    let password = "  synthetic UI local password  ";
    let login_name = "  web-fixture-local  ";
    let local_form = json!({
        "creation_id":initial["creation_id"],"login":login_name,
        "password":password,"password_confirmation":password,
        "administrator":false,"content_read":true,"draft_edit":false
    });
    let mut mismatch = local_form.clone();
    mismatch["password_confirmation"] = json!("different synthetic confirmation");
    let refused = action(
        &app,
        initial["navigation"]["create_local"].as_str().unwrap(),
        &accounts,
        mismatch,
    )
    .await;
    assert_eq!(props(&refused)["error"], "password_mismatch");
    assert_eq!(
        props(&refused)["creation_result"],
        json!({
            "action":"create-local","id":initial["creation_id"],"message":"password_mismatch","success":false
        })
    );
    assert!(
        !props(&refused)["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["login"] == login_name)
    );
    let created = action(
        &app,
        initial["navigation"]["create_local"].as_str().unwrap(),
        &refused,
        local_form.clone(),
    )
    .await;
    let created_props = props(&created);
    assert_eq!(created_props["notice"], "created");
    assert_eq!(
        created_props["creation_result"],
        json!({
            "action":"create-local","id":initial["creation_id"],"message":"created","success":true
        })
    );
    assert!(
        created_props["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["creation_id"] == initial["creation_id"]
                && row["credential_id"] == initial["creation_id"])
    );
    assert!(!created.text().contains(password));
    let local_id = created_props["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["login"] == login_name)
        .unwrap()["id"]
        .clone();
    let retained = action(
        &app,
        initial["navigation"]["create_local"].as_str().unwrap(),
        &created,
        local_form,
    )
    .await;
    let retained_props = props(&retained);
    assert_eq!(retained_props["notice"], "retained");
    assert_eq!(
        retained_props["creation_result"],
        json!({
            "action":"create-local","id":initial["creation_id"],"message":"retained","success":true
        })
    );
    assert_eq!(
        retained_props["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["login"] == login_name)
            .count(),
        1
    );
    let granted = action(
        &app,
        retained_props["navigation"]["set_grants"].as_str().unwrap(),
        &retained,
        json!({"account_id":local_id,"administrator":false,"content_read":false,"draft_edit":true}),
    )
    .await;
    assert_eq!(props(&granted)["notice"], "grants_saved");
    let member = login(&app, B, login_name, password, "local").await;
    assert_eq!(
        props(&member)["actor"]["grants"],
        json!({"administrator":false,"content_read":false,"draft_edit":true})
    );
    assert_eq!(props(&member)["screen"], "overview");
    println!(
        "PASS: actual selected-site local creation, exact retained retry, grants and whitespace-preserving member login"
    );

    let grant_props = props(&granted);
    let promoted = action(
        &app,
        grant_props["navigation"]["set_grants"].as_str().unwrap(),
        &granted,
        json!({"account_id":local_id,"administrator":true,"content_read":true,"draft_edit":true}),
    )
    .await;
    assert_eq!(props(&promoted)["notice"], "grants_saved");
    let self_admin = page(&app, &format!("{B}?view=accounts"), Some(&member)).await;
    let self_props = props(&self_admin);
    assert_eq!(self_props["actor"]["grants"]["administrator"], true);
    let demoted = action(
        &app,
        self_props["navigation"]["set_grants"].as_str().unwrap(),
        &self_admin,
        json!({"account_id":local_id,"administrator":false,"content_read":false,"draft_edit":true}),
    )
    .await;
    assert_eq!(props(&demoted)["screen"], "overview");
    assert_eq!(props(&demoted)["notice"], "grants_saved");
    assert_eq!(props(&demoted)["actor"]["grants"]["administrator"], false);
    println!(
        "PASS: current grant changes and deliberate self-demotion report success in the remaining view"
    );

    let granted = promoted;
    let grant_props = props(&granted);
    let shared_password = "synthetic UI shared password";
    let identity = action(
        &app,
        grant_props["navigation"]["create_shared"].as_str().unwrap(),
        &granted,
        json!({"creation_id":grant_props["shared_creation_id"],"login":"web-fixture-shared",
        "password":shared_password,"password_confirmation":shared_password,
        "administrator":false,"content_read":false,"draft_edit":false}),
    )
    .await;
    let identity_props = props(&identity);
    assert_eq!(identity_props["notice"], "created");
    assert_eq!(
        identity_props["creation_result"],
        json!({
            "action":"create-shared","id":grant_props["shared_creation_id"],"message":"created","success":true
        })
    );
    let shared_id = identity_props["shared_identities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["login"] == "web-fixture-shared")
        .unwrap()["id"]
        .clone();
    let linked = action(
        &app,
        identity_props["navigation"]["create_linked"]
            .as_str()
            .unwrap(),
        &identity,
        json!({"creation_id":identity_props["link_creation_id"],"shared_id":shared_id,
        "administrator":false,"content_read":true,"draft_edit":false}),
    )
    .await;
    let linked_props = props(&linked);
    assert_eq!(linked_props["notice"], "created");
    assert_eq!(
        linked_props["creation_result"],
        json!({
            "action":"create-linked","id":identity_props["link_creation_id"],"message":"created","success":true
        })
    );
    assert!(
        linked_props["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |row| row["creation_id"] == identity_props["link_creation_id"]
                    && row["credential_id"] == shared_id
            )
    );
    assert!(
        linked_props["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["login"] == "web-fixture-shared" && row["kind"] == "shared")
    );
    let a_site = c["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|site| site["management_address"] == A)
        .unwrap();
    let selected_a = page(&app, a_site["manage_url"].as_str().unwrap(), Some(&linked)).await;
    let selected_a_props = props(&selected_a);
    let linked_a = action(
        &app,
        selected_a_props["navigation"]["create_linked"]
            .as_str()
            .unwrap(),
        &selected_a,
        json!({"creation_id":selected_a_props["link_creation_id"],"shared_id":shared_id,
        "administrator":false,"content_read":false,"draft_edit":true}),
    )
    .await;
    assert_eq!(props(&linked_a)["notice"], "created");
    let shared_b = login(&app, B, "web-fixture-shared", shared_password, "shared").await;
    let shared_a = login(&app, A, "web-fixture-shared", shared_password, "shared").await;
    assert_eq!(
        props(&shared_b)["actor"]["grants"],
        json!({"administrator":false,"content_read":true,"draft_edit":false})
    );
    assert_eq!(
        props(&shared_a)["actor"]["grants"],
        json!({"administrator":false,"content_read":false,"draft_edit":true})
    );
    let logout = action(
        &app,
        props(&shared_b)["navigation"]["sign_out"].as_str().unwrap(),
        &shared_b,
        json!({}),
    )
    .await;
    assert_eq!(props(&logout)["screen"], "login");
    assert_eq!(
        props(&page(&app, A, Some(&shared_a)).await)["actor"]["login"],
        "web-fixture-shared"
    );
    println!(
        "PASS: actual shared identity creation, independent site links/grants, ordinary separate shared login and scoped logout"
    );

    // Native Inertia returns the requested client URL, not its internal route.
    let persian = page(&app, &format!("{B}?lang=fa&view=overview"), Some(&b)).await;
    let p = props(&persian);
    assert_eq!(p["locale"], "fa");
    assert_eq!(p["direction"], "rtl");
    assert_eq!(p["address"], B);
    persian.assert_inertia().url("/team?lang=fa&view=overview");
    let version = persian.assert_inertia().page().version.clone();
    assert!(!version.is_empty());
    app.get(format!("{B}?view=overview"))
        .header("x-inertia", "true")
        .header("x-inertia-version", "synthetic-old-build")
        .with_cookies_from(&persian)
        .await
        .assert_status(409)
        .assert_header("x-inertia-location", &format!("{B}?view=overview"));
    println!("PASS: actual Inertia client URL, locale, RTL and asset-version reload");

    // Use a different, valid synthetic catalog binding while the same
    // application remains alive. Product registration/lifecycle isn't
    // implemented by this fixture preparation.
    let changed = "/team/office";
    app.scope(async || {
        db::query!(
            db::connection("control")?,
            "UPDATE sites SET management_base_path={changed} WHERE id={SITE_B}::uuid"
        )
        .update()
        .await?;
        Ok::<(), laravel::Error>(())
    })
    .await?;
    let moved = page(
        &app,
        &format!("https://manage-a.example.test{changed}"),
        None,
    )
    .await;
    let moved_props = props(&moved);
    assert_eq!(moved_props["screen"], "login");
    assert_eq!(
        moved_props["address"],
        format!("https://manage-a.example.test{changed}")
    );
    app.get(B).await.assert_not_found();
    app.scope(async || {
        db::query!(
            db::connection("control")?,
            "UPDATE sites SET management_base_path='/team' WHERE id={SITE_B}::uuid"
        )
        .update()
        .await?;
        Ok::<(), laravel::Error>(())
    })
    .await?;
    assert_eq!(props(&page(&app, B, Some(&b)).await)["actor"]["id"], "1");
    println!(
        "PASS: current catalog binding resolved in a running application without rebuilding the native routes"
    );

    let recreated = application();
    for (address, session) in [(A, &a), (B, &b), (CONTROL, &control)] {
        assert_eq!(
            props(&page(&recreated, address, Some(session)).await)["actor"]["id"],
            "1"
        );
    }
    println!("PASS: actual product route sessions survive application recreation");
    Ok(())
}
