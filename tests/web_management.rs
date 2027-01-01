// SPDX-License-Identifier: MPL-2.0
//! Exercise the installed route composition against the disposable PostgreSQL
//! topology. No test-only authentication or management handlers are mounted.
#[path = "support/site_fixture.rs"]
mod site_fixture;
use app::config::topology::Topology;
use laravel::{
    Application, Result,
    config::Env,
    db,
    http::{Middleware, Next, Request, Response},
    task,
    testing::{MakesConsoleRequests, MakesHttpRequests, TestResponse},
    time::ToSpan,
};
use serde_json::{Value, json};
use site_fixture::fixture_connection;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[path = "support/control_inventory.rs"]
mod control_inventory;
#[path = "support/discovery_http.rs"]
mod discovery_http;
#[path = "support/editorial_grants.rs"]
mod editorial_grants;
#[path = "support/media_maintenance.rs"]
mod media_maintenance;
#[path = "support/public_settings.rs"]
mod public_settings;
#[path = "support/publication_http.rs"]
mod publication_http;
#[path = "support/publication_recovery.rs"]
mod publication_recovery;
#[path = "support/themes.rs"]
mod themes;
#[path = "support/transfer_executable.rs"]
mod transfer_executable;

const A: &str = "https://manage-a.example.test/";
const B: &str = "https://manage-a.example.test/team";
const CONTROL: &str = "https://control.other.test:8443/control";
const SITE_B: &str = "10000000-0000-4000-8000-000000000003";

fn fixture_media_a() -> PathBuf {
    std::env::var("FIXTURE_MEDIA_A")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("a"))
}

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
    .with_middleware(|middleware, _| {
        middleware.web(|web| {
            web.append(HoldTransitionResponse);
        });
    })
    .create()
}

// The checkpoint exists only inside this disposable in-process test
// application. It pauses a completed handler before native persistence.
static TRANSITION_ENTERED: AtomicBool = AtomicBool::new(false);
static TRANSITION_RELEASED: AtomicBool = AtomicBool::new(false);

struct HoldTransitionResponse;
impl Middleware for HoldTransitionResponse {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let hold = request.headers().contains_key("x-fixture-hold-transition");
        let response = next.run(request).await;
        if hold {
            TRANSITION_ENTERED.store(true, Ordering::Release);
            task::timeout(8.seconds(), async {
                while !TRANSITION_RELEASED.load(Ordering::Acquire) {
                    task::sleep(10.milliseconds()).await;
                }
            })
            .await?;
        }
        Ok(response)
    }
}
fn reset_transition() {
    TRANSITION_ENTERED.store(false, Ordering::Release);
    TRANSITION_RELEASED.store(false, Ordering::Release);
}
async fn await_transition() -> Result<()> {
    task::timeout(8.seconds(), async {
        while !TRANSITION_ENTERED.load(Ordering::Acquire) {
            task::sleep(10.milliseconds()).await;
        }
    })
    .await
}
fn assert_transition_rejected(response: &TestResponse, associated: bool) {
    response.assert_status(409);
    response.assert_see(if associated {
        "The account association was saved"
    } else {
        "The session changed or expired"
    });
    assert!(response.header("location").is_none());
    assert_eq!(response.headers().get_all("set-cookie").iter().count(), 0);
    assert!(
        response
            .header("cache-control")
            .unwrap_or("")
            .contains("no-store")
    );
}
async fn live_ids(app: &Application, scope: &str) -> Result<Vec<String>> {
    app.scope(async || {
        db::query!(db::connection("control")?, "SELECT id FROM interactive_sessions WHERE scope={scope} AND expires_at>statement_timestamp() ORDER BY id").select_as().await
    }).await
}
fn scoped_cookie_name(site: &str) -> String {
    format!(
        "achrix_session_{}_site_{}",
        std::env::var("CONTROL_ID").unwrap().replace('-', ""),
        site.replace('-', "")
    )
}
async fn assert_only_successor(
    app: &Application,
    scope: &str,
    before: &[String],
    old: &str,
    winner: &str,
) -> Result<()> {
    let after = live_ids(app, scope).await?;
    assert!(!after.iter().any(|id| id == old));
    assert_ne!(old, winner);
    assert_eq!(
        after
            .iter()
            .filter(|id| !before.contains(id))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec![winner]
    );
    Ok(())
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

async fn save_picture(app: &Application, session: &TestResponse, value: &str) -> String {
    let p = props(session);
    let response = app
        .post(format!("{}?action=avatar", p["address"].as_str().unwrap()))
        .header("accept", "application/json")
        .header("x-csrf-token", p["csrf"].as_str().unwrap())
        .with_cookies_from(session)
        .json(json!({"owner":p["avatar_owner"], "value":value}))
        .await;
    response.assert_ok();
    response.json()["value"].as_str().unwrap().to_owned()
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
#[ignore = "requires a populated mixed fixture and reviewed shared relocation target"]
async fn postgres_move_serving_session() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    assert_eq!(std::env::var("ACHRIX_TEST_MIXED").as_deref(), Ok("1"));
    let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    // Retain the same application, topology and native session throughout
    // the external protected move. No reconfiguration or owner DSN in it.
    let app = app::app::configure_serving(Env::from_process(), Topology::load(&path)?, path)?
        .with_env("BCRYPT_ROUNDS", "4")
        .with_env("SESSION_COOKIE", "achrix_session")
        .with_env("SESSION_ENCRYPT", "true")
        .create();
    let a = login(&app, A, "owner", "synthetic-local-a-password", "local").await;
    let b = login(&app, B, "owner", "synthetic-local-b-password", "local").await;
    let original = props(&b)["actor"].clone();
    let binary = std::env::var("ACHRIX_MOVE_APP").unwrap();
    let target = std::env::var("ACHRIX_MOVE_TARGET").unwrap();
    let operation = std::env::var("ACHRIX_MOVE_OPERATION").unwrap();
    let expected = std::env::var("ACHRIX_MOVE_REVIEW").unwrap();
    let result = app
        .scope(async || {
            task::spawn_blocking(move || {
                std::process::Command::new(binary)
                    .args([
                        "achrix:move-site-placement",
                        "--site",
                        SITE_B,
                        "--target-pool",
                        &target,
                        "--operation-id",
                        &operation,
                        "--expected-review",
                        &expected,
                    ])
                    .output()
            })
            .await
        })
        .await??;
    assert!(
        result.status.success(),
        "protected move failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let moved: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(moved["phase"], "committed");
    let after = page(&app, B, Some(&b)).await;
    let current = props(&after);
    assert_eq!(current["actor"], original);
    assert_eq!(current["address"], B);
    assert_eq!(
        props(&page(&app, A, Some(&a)).await)["actor"],
        props(&a)["actor"]
    );
    let relogin = login(&app, B, "owner", "synthetic-local-b-password", "local").await;
    assert_eq!(props(&relogin)["actor"], original);
    println!(
        "PASS: original running serving-only application and native sessions survive committed shared-pool relocation with exact site identity and sibling login"
    );
    Ok(())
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
    let expected_sites = if std::env::var("ACHRIX_TEST_MIXED").as_deref() == Ok("1") {
        3
    } else {
        2
    };
    assert_eq!(c["sites"].as_array().unwrap().len(), expected_sites);
    if expected_sites == 3 {
        assert!(
            c["sites"]
                .as_array()
                .unwrap()
                .iter()
                .any(|site| site["id"] == "10000000-0000-4000-8000-000000000004")
        );
    }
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
        std::env::var("CONTROL_ID").unwrap()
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
    let ops = page(
        &app,
        &format!("{CONTROL}?view=operations&site={SITE_B}"),
        Some(&control),
    )
    .await;
    let operations = props(&ops)["operations"].clone();
    assert_eq!(operations["site"], SITE_B);
    assert_eq!(operations["management_address"], B);
    assert_eq!(operations["database_ready"], true);
    assert!(operations.get("host").is_none());
    assert!(operations.get("configuration").is_none());
    // Actual ordinary HTTP composition must work without an owner
    // connection in the application registry, not merely prefer runtime.
    let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let serving = app::app::configure_serving(Env::from_process(), Topology::load(&path)?, path)?
        .with_env("BCRYPT_ROUNDS", "4")
        .with_env("SESSION_COOKIE", "achrix_session")
        .with_env("SESSION_ENCRYPT", "true")
        .create();
    serving
        .scope(async || {
            let config = laravel::config();
            let scope = app::config::topology::Scope::Site(SITE_B.parse().unwrap());
            let name = config.section::<Topology>().connection_name(scope)?;
            assert!(db::connection(&name).is_err());
            Ok::<(), laravel::Error>(())
        })
        .await?;
    let serving_control = login(
        &serving,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    let serving_ops = page(
        &serving,
        &format!("{CONTROL}?view=operations&site={SITE_B}"),
        Some(&serving_control),
    )
    .await;
    assert_eq!(props(&serving_ops)["operations"]["database_ready"], true);
    let serving_site = login(&serving, A, "owner", "synthetic-local-a-password", "local").await;
    let serving_ops = page(
        &serving,
        &format!("{A}?view=operations"),
        Some(&serving_site),
    )
    .await;
    assert_eq!(props(&serving_ops)["operations"]["database_ready"], true);
    Box::pin(control_inventory::check(
        &app,
        &serving,
        &serving_control,
        &serving_site,
    ))
    .await?;
    let serving_member = login(&serving, B, "owner", "synthetic-local-b-password", "local").await;
    page(
        &serving,
        &format!("{B}?view=operations"),
        Some(&serving_member),
    )
    .await
    .assert_forbidden();
    println!(
        "PASS: actual serving-only registry admits selected-site and local management status without site-owner connections"
    );
    assert!(
        props(&page(&app, &format!("{B}?view=operations"), None).await)
            .get("operations")
            .is_none()
    );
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
        "administrator":false,"content_read":true,"draft_edit":false,"theme_author":false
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
        json!({"account_id":local_id,"administrator":false,"content_read":false,"draft_edit":true,"theme_author":false}),
    )
    .await;
    assert_eq!(props(&granted)["notice"], "grants_saved");
    let member = login(&app, B, login_name, password, "local").await;
    assert_eq!(
        props(&member)["actor"]["grants"],
        json!({"administrator":false,"content_read":false,"draft_edit":true,"theme_author":false,"media_select":false})
    );
    assert_eq!(props(&member)["screen"], "overview");
    assert_eq!(props(&member)["overview"], json!({}));
    page(&app, &format!("{B}?view=operations"), Some(&member))
        .await
        .assert_status(403);
    page(
        &app,
        &format!("{B}?view=operations&site=10000000-0000-4000-8000-000000000002"),
        Some(&member),
    )
    .await
    .assert_status(403);
    println!(
        "PASS: actual selected-site local creation, exact retained retry, grants and whitespace-preserving member login"
    );
    let locked_content = editorial_grants::run(&app, &member, &control).await?;

    let grant_props = props(&granted);
    let promoted = action(
        &app,
        grant_props["navigation"]["set_grants"].as_str().unwrap(),
        &granted,
        json!({"account_id":local_id,"administrator":true,"content_read":true,"draft_edit":true,"theme_author":true}),
    )
    .await;
    assert_eq!(props(&promoted)["notice"], "grants_saved");
    let self_admin = page(&app, &format!("{B}?view=accounts"), Some(&member)).await;
    let self_props = props(&self_admin);
    assert_eq!(self_props["actor"]["grants"]["administrator"], true);
    let edit_lock = uuid::Uuid::new_v4().to_string();
    let lock_request = json!({"content_id":locked_content,"lock_id":edit_lock,"acquire":true});
    let acquire = editorial_action(&app, B, &member, "content-lock", lock_request).await;
    acquire.assert_ok();
    assert_eq!(acquire.json()["status"], "acquired");
    let demoted = action(
        &app,
        self_props["navigation"]["set_grants"].as_str().unwrap(),
        &self_admin,
        json!({"account_id":local_id,"administrator":false,"content_read":false,"draft_edit":true,"theme_author":false}),
    )
    .await;
    assert_eq!(props(&demoted)["screen"], "overview");
    assert_eq!(props(&demoted)["notice"], "grants_saved");
    assert_eq!(props(&demoted)["actor"]["grants"]["administrator"], false);
    let release = json!({"content_id":locked_content,"lock_id":edit_lock,"acquire":false});
    editorial_action(&app, B, &member, "content-lock", release.clone())
        .await
        .assert_status(403);
    let target = format!("{CONTROL}?site={SITE_B}");
    let recovered = editorial_action(&app, &target, &control, "content-lock", release).await;
    recovered.assert_ok();
    assert_eq!(recovered.json()["status"], "released");
    assert!(recovered.json()["edit_lock"].is_null());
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
        "administrator":false,"content_read":false,"draft_edit":false,"theme_author":false}),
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
        "administrator":false,"content_read":true,"draft_edit":false,"theme_author":false}),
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
        "administrator":false,"content_read":false,"draft_edit":true,"theme_author":false}),
    )
    .await;
    assert_eq!(props(&linked_a)["notice"], "created");
    let shared_b = login(&app, B, "web-fixture-shared", shared_password, "shared").await;
    let shared_a = login(&app, A, "web-fixture-shared", shared_password, "shared").await;
    assert_eq!(
        props(&shared_b)["actor"]["grants"],
        json!({"administrator":false,"content_read":true,"draft_edit":false,"theme_author":false,"media_select":false})
    );
    assert_eq!(
        props(&shared_a)["actor"]["grants"],
        json!({"administrator":false,"content_read":false,"draft_edit":true,"theme_author":false,"media_select":false})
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

    qualify_switch(&app, &shared_a, &logout, &b).await?;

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
    qualify_reassociation(&app, &control, &a, &selected_a, &chosen).await?;
    qualify_classification(&app, &control, &selected_a, &chosen).await?;
    qualify_native_rotation(&app).await?;
    Ok(())
}

// Actual owning HTTP operations. Use only disposable fixture identities,
// and model an imported foreign credential reference without changing
// the account's stable identity or permissions.
async fn qualify_reassociation(
    app: &Application,
    control: &TestResponse,
    administrator: &TestResponse,
    selected_a: &TestResponse,
    selected_b: &TestResponse,
) -> Result<()> {
    use app::accounts::{self, Accounts, LoginNamespace};
    use app::config::topology::Scope;
    use laravel::auth::UserProvider;
    use uuid::Uuid;
    const LOCAL: &str = "  synthetic reassociation local  ";
    const SHARED: &str = "  synthetic reassociation shared  ";
    const NAME: &str = "web-reassociation-local";
    const DEST: &str = "web-reassociation-shared";
    let a_id = Uuid::parse_str("10000000-0000-4000-8000-000000000002").unwrap();
    let b_id = Uuid::parse_str(SITE_B).unwrap();
    let selected_a = page(
        app,
        props(selected_a)["navigation"]["accounts"]
            .as_str()
            .unwrap(),
        Some(control),
    )
    .await;
    let original = props(&selected_a);
    let local_id = Uuid::new_v4().to_string();
    let shared_id = Uuid::new_v4().to_string();
    let created = action(
        app,
        original["navigation"]["create_local"].as_str().unwrap(),
        &selected_a,
        json!({"creation_id":local_id,"login":NAME,"password":LOCAL,"password_confirmation":LOCAL,
            "administrator":false,"content_read":false,"draft_edit":true,"theme_author":false}),
    )
    .await;
    assert_eq!(props(&created)["notice"], "created");
    let identity = action(app,props(&created)["navigation"]["create_shared"].as_str().unwrap(),&created,
        json!({"creation_id":shared_id,"login":DEST,"password":SHARED,"password_confirmation":SHARED,
            "administrator":false,"content_read":false,"draft_edit":false,"theme_author":false})).await;
    assert_eq!(props(&identity)["notice"], "created");
    let original_account = props(&identity)["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["creation_id"] == local_id)
        .unwrap()
        .clone();
    let local = login(app, A, NAME, LOCAL, "local").await;
    let other_local = login(app, A, NAME, LOCAL, "local").await;
    let lp = props(&local);
    assert_eq!(lp["can_associate"], true);
    assert_eq!(lp["actor"]["id"], original_account["id"]);
    let associate = lp["navigation"]["associate"].as_str().unwrap();
    let form = |local: &str, shared: &str, confirmed: bool, login: &str| {
        json!({
            "login":login,"current_password":local,"password":shared,"confirmed":confirmed
        })
    };
    let mut current = local;
    for (local, shared, confirmed, login, error) in [
        (LOCAL, SHARED, false, DEST, "confirm_association"),
        (LOCAL.trim(), SHARED, true, DEST, "association_failed"),
        (LOCAL, SHARED.trim(), true, DEST, "association_failed"),
        (
            LOCAL,
            "synthetic-control-password",
            true,
            "owner",
            "association_failed",
        ),
    ] {
        current = action(
            app,
            associate,
            &current,
            form(local, shared, confirmed, login),
        )
        .await;
        let p = props(&current);
        assert_eq!(p["error"], error);
        assert_eq!(p["actor"]["id"], original_account["id"]);
        assert_eq!(p["actor"]["kind"], "local");
        assert!(!current.text().contains(LOCAL));
        assert!(!current.text().contains(SHARED));
    }
    // The authorized identity already linked in this site cannot acquire
    // a second account through association.
    current = action(
        app,
        associate,
        &current,
        form(
            LOCAL,
            "synthetic UI shared password",
            true,
            "web-fixture-shared",
        ),
    )
    .await;
    assert_eq!(props(&current)["actor"]["kind"], "local");
    let converted = action(app, associate, &current, form(LOCAL, SHARED, true, DEST)).await;
    let p = props(&converted);
    assert_eq!(p["notice"], "associated");
    assert_eq!(p["actor"]["id"], original_account["id"]);
    assert_eq!(p["actor"]["grants"], original_account["grants"]);
    assert_eq!(p["actor"]["login"], DEST);
    assert_eq!(p["actor"]["kind"], "shared");
    assert_eq!(p["can_associate"], false);
    assert!(!converted.text().contains(LOCAL) && !converted.text().contains(SHARED));
    assert_eq!(
        props(&page(app, A, Some(&other_local)).await)["screen"],
        "login"
    );
    let guest = page(app, A, None).await;
    let old = action(
        app,
        props(&guest)["navigation"]["sign_in"].as_str().unwrap(),
        &guest,
        json!({"login":NAME,"password":LOCAL,"namespace":"local"}),
    )
    .await;
    assert_eq!(props(&old)["screen"], "login");
    assert_eq!(
        props(&login(app, A, DEST, SHARED, "shared").await)["actor"]["id"],
        original_account["id"]
    );
    app.scope(async || {
        let conn=fixture_connection(Scope::Site(a_id))?;
        assert_eq!(db::query!(conn,"SELECT count(*) FROM accounts WHERE creation_id={local_id}::uuid AND local_credential_id IS NULL AND shared_credential_id={shared_id}::uuid AND draft_edit AND NOT content_read AND epoch=2").scalar::<i64>().await?,Some(1));
        assert_eq!(db::query!(conn,"SELECT count(*) FROM credentials WHERE id={local_id}::uuid").scalar::<i64>().await?,Some(0));
        Ok::<(),laravel::Error>(())
    }).await?;
    println!(
        "PASS: explicit existing local account association, both exact credential proofs, consent, preserved account/grants, native regenerated session and independent old-local revocation"
    );

    let selected_b = page(
        app,
        props(selected_b)["navigation"]["accounts"]
            .as_str()
            .unwrap(),
        Some(control),
    )
    .await;
    let bp = props(&selected_b);
    let member_key = Uuid::new_v4().to_string();
    let member=action(app,bp["navigation"]["create_linked"].as_str().unwrap(),&selected_b,
        json!({"creation_id":member_key,"shared_id":shared_id,"administrator":false,"content_read":true,"draft_edit":false,"theme_author":false})).await;
    assert_eq!(props(&member)["notice"], "created");
    let original_member = props(&member)["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["creation_id"] == member_key)
        .unwrap()
        .clone();
    let member_id = original_member["id"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    let stale_session = login(app, B, DEST, SHARED, "shared").await;
    // Model a retained transferred account using its original foreign
    // reference. Same site account ID and grants remain authoritative.
    app.scope(async || {
        accounts::with_request_scope(Scope::Control);
        accounts::with_login_namespace(LoginNamespace::Local);
        let actor=Accounts.find_for_login("owner").await?.unwrap();
        accounts::unlink_shared(&actor,b_id,member_id).await?;
        let foreign=Uuid::new_v4().to_string();
        db::query!(fixture_connection(Scope::Site(b_id))?,
            "UPDATE accounts SET shared_installation_id={foreign}::uuid, shared_credential_id={shared_id}::uuid WHERE id={member_id}").update().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    let unlinked = page(
        app,
        bp["navigation"]["accounts"].as_str().unwrap(),
        Some(control),
    )
    .await;
    let up = props(&unlinked);
    let row = up["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == original_member["id"])
        .unwrap()
        .clone();
    assert_eq!(row["kind"], "unlinked");
    let recover = up["navigation"]["recover_shared"].as_str().unwrap();
    let form =
        json!({"account_id":row["id"],"epoch":row["epoch"],"shared_id":shared_id,"confirmed":true});
    // Site-local administration cannot bind an installation credential
    // through the Control-only selected-site operation.
    let local_a = props(administrator);
    app.post(local_a["navigation"]["recover_shared"].as_str().unwrap())
        .with_cookies_from(administrator)
        .header("x-csrf-token", local_a["csrf"].as_str().unwrap())
        .json(form.clone())
        .await
        .assert_status(403);
    let denied = action(
        app,
        recover,
        &unlinked,
        json!({"account_id":"1","epoch":"1","shared_id":shared_id,"confirmed":true}),
    )
    .await;
    assert_eq!(props(&denied)["error"], "association_conflict");
    let recovered = action(app, recover, &denied, form.clone()).await;
    let rp = props(&recovered);
    assert_eq!(rp["notice"], "associated");
    assert_eq!(rp["reassociation_result"]["account_id"], row["id"]);
    let linked = rp["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == row["id"])
        .unwrap();
    assert_eq!(linked["kind"], "shared");
    assert_eq!(linked["credential_id"], shared_id);
    assert_eq!(linked["grants"], row["grants"]);
    assert_eq!(linked["creation_id"], row["creation_id"]);
    let retried = action(app, recover, &recovered, form.clone()).await;
    assert_eq!(props(&retried)["notice"], "association_retained");
    assert_eq!(
        props(&page(app, B, Some(&stale_session)).await)["screen"],
        "login"
    );
    assert_eq!(
        props(&login(app, B, DEST, SHARED, "shared").await)["actor"]["id"],
        row["id"]
    );
    app.scope(async || {
        accounts::with_request_scope(Scope::Control);
        accounts::with_login_namespace(LoginNamespace::Local);
        let actor = Accounts.find_for_login("owner").await?.unwrap();
        accounts::unlink_shared(&actor, b_id, member_id).await?;
        Ok::<(), laravel::Error>(())
    })
    .await?;
    let drift = action(app, recover, &retried, form).await;
    let dp = props(&drift);
    assert_eq!(dp["error"], "association_conflict");
    assert_eq!(
        dp["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == row["id"])
            .unwrap()["kind"],
        "unlinked"
    );
    println!(
        "PASS: selected-site transferred-account recovery, existing local credential refusal, exact current-state retry, old session revocation and retained linkage drift"
    );
    Ok(())
}

// A continuation is a native POST, not an Inertia XHR redirect. Simulate
// navigation with the existing isolated request cookies in this fixture.
async fn switch_post(
    app: &Application,
    url: &str,
    session: &TestResponse,
    data: Value,
) -> TestResponse {
    app.post(url)
        .header("x-csrf-token", props(session)["csrf"].as_str().unwrap())
        .with_cookies_from(session)
        .json(data)
        .await
}
fn transition(response: &TestResponse) -> (String, String) {
    response.assert_status(303);
    let mut url = url::Url::parse(response.header("location").unwrap()).unwrap();
    let flow = url.fragment().unwrap().to_string();
    url.set_fragment(None);
    (url.to_string(), flow)
}
async fn qualify_switch(
    app: &Application,
    source: &TestResponse,
    guest: &TestResponse,
    other: &TestResponse,
) -> Result<()> {
    let source_props = props(source);
    let mut discovery = Vec::new();
    for _ in 0..5 {
        let start = std::time::Instant::now();
        let current = page(app, A, Some(source)).await;
        discovery.push(start.elapsed().as_micros());
        assert_eq!(
            props(&current)["switch_destinations"],
            source_props["switch_destinations"]
        );
    }
    discovery.sort();
    println!(
        "Shared discovery: two-site authenticated page median_us={} destinations_bytes={}",
        discovery[2],
        serde_json::to_vec(&source_props["switch_destinations"])?.len()
    );
    assert_eq!(
        source_props["switch_destinations"],
        json!([{"id":SITE_B,"address":B}])
    );
    let begin = source_props["navigation"]["switch_begin"].as_str().unwrap();
    let started = switch_post(app, begin, source, json!({"site":SITE_B})).await;
    let (prepare, flow) = transition(&started);
    let target = page(app, &prepare, Some(guest)).await;
    assert_eq!(props(&target)["screen"], "switching");
    let prepared = switch_post(app, &prepare, &target, json!({"flow":flow})).await;
    let (authorize, challenge) = transition(&prepared);
    let source = page(app, &authorize, Some(source)).await;
    let authorized = switch_post(app, &authorize, &source, json!({"flow":challenge})).await;
    let (complete, challenge) = transition(&authorized);
    let target = page(app, &complete, Some(&target)).await;
    let completed = switch_post(app, &complete, &target, json!({"flow":challenge})).await;
    completed.assert_status(303);
    let logged = app.get(B).with_cookies_from(&completed).await;
    assert_eq!(props(&logged)["actor"]["login"], "web-fixture-shared");
    assert_eq!(
        props(&logged)["actor"]["grants"],
        json!({"administrator":false,"content_read":true,"draft_edit":false,"theme_author":false,"media_select":false})
    );
    let session_cookie = scoped_cookie_name(SITE_B);
    let old = logged
        .cookie(&session_cookie)
        .expect("target scoped session");
    // A second explicit switch keeps the existing native destination ID.
    let started = switch_post(app, begin, &source, json!({"site":SITE_B})).await;
    let (prepare, flow) = transition(&started);
    let target = page(app, &prepare, Some(&logged)).await;
    let (authorize, challenge) =
        transition(&switch_post(app, &prepare, &target, json!({"flow":flow})).await);
    let source = page(app, &authorize, Some(&source)).await;
    let (complete, challenge) =
        transition(&switch_post(app, &authorize, &source, json!({"flow":challenge})).await);
    let target = page(app, &complete, Some(&target)).await;
    let completed = switch_post(app, &complete, &target, json!({"flow":challenge})).await;
    let matching = app.get(B).with_cookies_from(&completed).await;
    assert_eq!(
        matching.cookie(&session_cookie).as_deref(),
        Some(old.as_str())
    );
    // Expire only the destination fixture row. Ordinary source use must
    // not renew it; a later explicit switch may create a fresh session.
    app.scope(async || {
        db::query!(db::connection("control")?, "UPDATE interactive_sessions SET last_activity=statement_timestamp()-interval '2 minutes', expires_at=statement_timestamp()-interval '1 minute' WHERE id={old}").update().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    let source = page(app, A, Some(&source)).await;
    assert_eq!(props(&source)["actor"]["login"], "web-fixture-shared");
    let expired = page(app, B, Some(&matching)).await;
    assert_eq!(props(&expired)["screen"], "login");
    let (prepare, flow) =
        transition(&switch_post(app, begin, &source, json!({"site":SITE_B})).await);
    let target = page(app, &prepare, Some(&expired)).await;
    let (authorize, challenge) =
        transition(&switch_post(app, &prepare, &target, json!({"flow":flow})).await);
    let source = page(app, &authorize, Some(&source)).await;
    let (complete, challenge) =
        transition(&switch_post(app, &authorize, &source, json!({"flow":challenge})).await);
    let target = page(app, &complete, Some(&target)).await;
    let completed = switch_post(app, &complete, &target, json!({"flow":challenge})).await;
    let logged = app.get(B).with_cookies_from(&completed).await;
    assert_eq!(props(&logged)["actor"]["login"], "web-fixture-shared");
    let fresh = logged
        .cookie(&session_cookie)
        .expect("fresh target session");
    assert_ne!(old, fresh);
    app.scope(async || {
        let scope=format!("site:{SITE_B}");
        assert_eq!(db::query!(db::connection("control")?, "SELECT expires_at-last_activity=make_interval(mins=>COALESCE((SELECT session_idle_minutes FROM sites WHERE id={SITE_B}::uuid),(SELECT idle_minutes FROM interactive_session_defaults WHERE singleton))) FROM interactive_sessions WHERE id={fresh} AND scope={scope}").scalar::<bool>().await?,Some(true));
        Ok::<(),laravel::Error>(())
    }).await?;
    println!(
        "PASS: exact matching native destination session retained; destination expiry remains independent; explicit switch creates fresh session"
    );
    // Reusing a matching destination is allowed; another active local
    // account must remain intact even after an explicit source switch.
    let started = switch_post(app, begin, &source, json!({"site":SITE_B})).await;
    let (prepare, flow) = transition(&started);
    let target = page(app, &prepare, Some(other)).await;
    let refusal = switch_post(app, &prepare, &target, json!({"flow":flow})).await;
    refusal.assert_status(303);
    let retained = app.get(B).with_cookies_from(&refusal).await;
    assert_eq!(props(&retained)["actor"]["login"], "owner");
    assert_eq!(props(&retained)["error"], "switch_other_identity");
    println!(
        "PASS: native management switch to a guest destination; target grants and refusal to replace another active identity"
    );
    qualify_handoff_rotation(app, &source).await?;
    Ok(())
}

async fn qualify_native_rotation(app: &Application) -> Result<()> {
    const SITE_A: &str = "10000000-0000-4000-8000-000000000002";
    let guest = page(app, A, None).await;
    let p = props(&guest);
    let cookie = scoped_cookie_name(SITE_A);
    let old = guest.cookie(&cookie).unwrap();
    let scope = format!("site:{SITE_A}");
    let before = live_ids(app, &scope).await?;
    reset_transition();
    let held = app
        .post(p["navigation"]["sign_in"].as_str().unwrap())
        .header("x-fixture-hold-transition", "1")
        .header("x-csrf-token", p["csrf"].as_str().unwrap())
        .with_cookies_from(&guest)
        .json(json!({"login":"owner","password":"synthetic-local-a-password","namespace":"local"}));
    let pending = app
        .scope(async || task::spawn(async move { held.await }))
        .await;
    await_transition().await?;
    let winner = switch_post(
        app,
        p["navigation"]["sign_out"].as_str().unwrap(),
        &guest,
        json!({}),
    )
    .await;
    TRANSITION_RELEASED.store(true, Ordering::Release);
    let rejected = task::timeout(8.seconds(), pending).await??;
    assert_transition_rejected(&rejected, false);
    winner.assert_status(303);
    assert_only_successor(app, &scope, &before, &old, &winner.cookie(&cookie).unwrap()).await?;
    assert_eq!(
        props(&app.get(A).with_cookies_from(&winner).await)["screen"],
        "login"
    );
    println!(
        "PASS: controlled native login/logout overlap; one persisted successor, no stale cookies or success acknowledgement"
    );
    Ok(())
}

async fn qualify_handoff_rotation(app: &Application, source: &TestResponse) -> Result<()> {
    let guest = page(app, B, None).await;
    let scope = format!("site:{SITE_B}");
    let cookie = scoped_cookie_name(SITE_B);
    let old = guest.cookie(&cookie).unwrap();
    let begin = format!("{A}?action=switch-begin");
    let source = page(app, A, Some(source)).await;
    let (prepare, flow) =
        transition(&switch_post(app, &begin, &source, json!({"site":SITE_B})).await);
    let target = page(app, &prepare, Some(&guest)).await;
    let (authorize, challenge) =
        transition(&switch_post(app, &prepare, &target, json!({"flow":flow})).await);
    let source = page(app, &authorize, Some(&source)).await;
    let (complete, challenge) =
        transition(&switch_post(app, &authorize, &source, json!({"flow":challenge})).await);
    let target = page(app, &complete, Some(&target)).await;
    let before = live_ids(app, &scope).await?;
    reset_transition();
    let held = app
        .post(&complete)
        .header("x-fixture-hold-transition", "1")
        .header("x-csrf-token", props(&target)["csrf"].as_str().unwrap())
        .with_cookies_from(&target)
        .json(json!({"flow":challenge}));
    let pending = app
        .scope(async || task::spawn(async move { held.await }))
        .await;
    await_transition().await?;
    let winner = switch_post(
        app,
        props(&guest)["navigation"]["sign_in"].as_str().unwrap(),
        &guest,
        json!({"login":"owner","password":"synthetic-local-b-password","namespace":"local"}),
    )
    .await;
    TRANSITION_RELEASED.store(true, Ordering::Release);
    let rejected = task::timeout(8.seconds(), pending).await??;
    assert_transition_rejected(&rejected, false);
    winner.assert_status(303);
    assert_only_successor(app, &scope, &before, &old, &winner.cookie(&cookie).unwrap()).await?;
    assert_eq!(
        props(&app.get(B).with_cookies_from(&winner).await)["actor"]["login"],
        "owner"
    );
    assert_eq!(
        props(&page(app, A, Some(&source)).await)["actor"]["login"],
        "web-fixture-shared"
    );
    println!(
        "PASS: controlled native destination transition overlap; current winner retained and handoff failure is explicit"
    );
    Ok(())
}

async fn qualify_classification(
    app: &Application,
    control: &TestResponse,
    selected_a: &TestResponse,
    selected_b: &TestResponse,
) -> Result<()> {
    use app::{
        accounts::{self, Accounts, LoginNamespace},
        config::topology::Scope,
    };
    use laravel::{auth::UserProvider, hash::Password};
    use uuid::Uuid;
    let site_b = Uuid::parse_str(SITE_B).unwrap();
    let control_id = Uuid::parse_str(&std::env::var("CONTROL_ID").unwrap()).unwrap();
    let retained_key = Uuid::new_v4().to_string();
    let recovery_key = Uuid::new_v4();
    // Model one inconsistent imported reference without modifying or
    // reclassifying the owning Control credential. No real data is used.
    let retained_id=app.scope(async || {
        accounts::with_request_scope(Scope::Control);
        accounts::with_login_namespace(LoginNamespace::Local);
        let actor=Accounts.find_for_login("owner").await?.unwrap();
        assert!(accounts::list_shared_identities(&actor).await?.iter().all(|i| i.id!=control_id.to_string()));
        assert!(accounts::create_linked(&actor,site_b,Uuid::new_v4(),control_id,accounts::Grants::ADMINISTRATOR).await.is_err());
        let install=control_id.to_string();
        let conn=fixture_connection(Scope::Site(site_b))?;
        let id:i64=db::query!(conn,"INSERT INTO accounts(site_id,creation_id,shared_installation_id,shared_credential_id,content_read) VALUES({SITE_B}::uuid,{retained_key}::uuid,{install}::uuid,{install}::uuid,true) RETURNING id").scalar().await?.unwrap();
        let rows=accounts::list_accounts(&actor,Scope::Site(site_b)).await?;
        let row=rows.iter().find(|r| r.id==id.to_string()).unwrap();
        assert_eq!(row.kind,"unlinked");
        assert!(row.login.is_none());
        accounts::with_request_scope(Scope::Site(site_b));
        accounts::with_login_namespace(LoginNamespace::Shared);
        assert!(Accounts.find_for_login("owner").await?.is_none());
        accounts::with_request_scope(Scope::Control);
        accounts::with_login_namespace(LoginNamespace::Local);
        assert!(Accounts.find_for_login("owner").await?.is_some());
        accounts::create_shared_identity(&actor,recovery_key,"web-classified-recovery",&Password::from("synthetic classified recovery password".to_owned())).await?;
        let recovered=accounts::recover_shared(&actor,site_b,id,1,recovery_key).await?;
        assert_eq!(recovered,accounts::ReassociationOutcome::Associated);
        let rows=accounts::list_accounts(&actor,Scope::Site(site_b)).await?;
        let row=rows.iter().find(|r| r.id==id.to_string()).unwrap();
        assert_eq!(row.kind,"shared");
        assert_eq!(row.credential_id.as_deref(),Some(recovery_key.to_string().as_str()));
        assert!(row.grants.content_read);
        assert_eq!(row.creation_id,retained_key);
        Ok::<i64,laravel::Error>(id)
    }).await?;
    let recovery = login(
        app,
        B,
        "web-classified-recovery",
        "synthetic classified recovery password",
        "shared",
    )
    .await;
    assert_eq!(props(&recovery)["actor"]["id"], retained_id.to_string());
    assert_eq!(props(&recovery)["switch_destinations"], json!([]));
    println!(
        "PASS: shared ownership classification is consistent; retained inconsistent reference is reconciled only by explicit authorized recovery"
    );

    // A committed reassociation and the native successor session are
    // different outcomes. Use a new disposable member and credential.
    let selected_a = page(
        app,
        props(selected_a)["navigation"]["accounts"]
            .as_str()
            .unwrap(),
        Some(control),
    )
    .await;
    let local_key = Uuid::new_v4().to_string();
    let shared_key = Uuid::new_v4().to_string();
    let local_pw = "synthetic concurrent association local";
    let shared_pw = "synthetic concurrent association shared";
    let created=action(app,props(&selected_a)["navigation"]["create_local"].as_str().unwrap(),&selected_a,
        json!({"creation_id":local_key,"login":"web-transition-local","password":local_pw,"password_confirmation":local_pw,"administrator":false,"content_read":true,"draft_edit":false,"theme_author":false})).await;
    assert_eq!(props(&created)["notice"], "created");
    let identity=action(app,props(&created)["navigation"]["create_shared"].as_str().unwrap(),&created,
        json!({"creation_id":shared_key,"login":"web-transition-shared","password":shared_pw,"password_confirmation":shared_pw,"administrator":false,"content_read":false,"draft_edit":false,"theme_author":false})).await;
    assert_eq!(props(&identity)["notice"], "created");
    let member = login(app, A, "web-transition-local", local_pw, "local").await;
    let mp = props(&member);
    let id = mp["actor"]["id"].clone();
    let site_a = "10000000-0000-4000-8000-000000000002";
    let scope = format!("site:{site_a}");
    let cookie = scoped_cookie_name(site_a);
    let old = member.cookie(&cookie).unwrap();
    let before = live_ids(app, &scope).await?;
    reset_transition();
    let held=app.post(mp["navigation"]["associate"].as_str().unwrap())
        .header("x-fixture-hold-transition","1")
        .header("x-csrf-token",mp["csrf"].as_str().unwrap())
        .with_cookies_from(&member)
        .json(json!({"login":"web-transition-shared","current_password":local_pw,"password":shared_pw,"confirmed":true}));
    let pending = app
        .scope(async || task::spawn(async move { held.await }))
        .await;
    await_transition().await?;
    let winner = switch_post(
        app,
        mp["navigation"]["sign_out"].as_str().unwrap(),
        &member,
        json!({}),
    )
    .await;
    TRANSITION_RELEASED.store(true, Ordering::Release);
    let rejected = task::timeout(8.seconds(), pending).await??;
    assert_transition_rejected(&rejected, true);
    winner.assert_status(303);
    assert_only_successor(app, &scope, &before, &old, &winner.cookie(&cookie).unwrap()).await?;
    assert_eq!(
        props(&app.get(A).with_cookies_from(&winner).await)["screen"],
        "login"
    );
    let recovered = login(app, A, "web-transition-shared", shared_pw, "shared").await;
    assert_eq!(props(&recovered)["actor"]["id"], id);
    assert_eq!(props(&recovered)["actor"]["grants"], mp["actor"]["grants"]);
    let b = page(
        app,
        props(selected_b)["navigation"]["accounts"]
            .as_str()
            .unwrap(),
        Some(control),
    )
    .await;
    assert_eq!(props(&b)["screen"], "accounts");
    println!(
        "PASS: controlled reassociation/logout overlap; committed account retained, losing native session explicitly unconfirmed, normal shared reentry preserves ID/grants"
    );
    Ok(())
}

// Bind fixture requests to the actual workspace of the signed-in account.
fn workspace_identity(session: &TestResponse, address: &str) -> (String, String) {
    let p = props(session);
    if let Some(ctx) = p.get("editorial_context").filter(|v| !v.is_null()) {
        return (
            ctx["actor_key"].as_str().unwrap().into(),
            ctx["site"].as_str().unwrap().into(),
        );
    }
    assert_eq!(p["scope"], "control");
    let site = url::Url::parse(address)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "site")
        .unwrap()
        .1
        .into_owned();
    (
        format!(
            "control:{}:{}",
            std::env::var("CONTROL_ID").unwrap(),
            p["actor"]["id"].as_str().unwrap()
        ),
        site,
    )
}
async fn with_review_dependencies(
    app: &Application,
    address: &str,
    session: &TestResponse,
    mut exact: Value,
) -> Value {
    let mut url = url::Url::parse(address).unwrap();
    url.query_pairs_mut()
        .append_pair("action", "publication-review");
    let response = app.get(url.as_str()).with_cookies_from(session).await;
    response.assert_ok();
    let review = response.json();
    assert_eq!(exact["expected_intent"], review["intent_version"]);
    assert_eq!(exact["expected_generation"], review["active_generation"]);
    exact["expected_dependencies"] = review["dependency_digest"].clone();
    exact
}

async fn editorial_action(
    app: &Application,
    address: &str,
    session: &TestResponse,
    name: &str,
    value: Value,
) -> TestResponse {
    let token = props(session)["csrf"].as_str().unwrap().to_owned();
    let (actor, site) = workspace_identity(session, address);
    let mut url = url::Url::parse(address).expect("fixture management address");
    url.query_pairs_mut().append_pair("action", name);
    app.post(url.as_str())
        .header("accept", "application/json")
        .header("x-csrf-token", token)
        .header("x-achrix-workspace-actor", actor)
        .header("x-achrix-workspace-site", site)
        .with_cookies_from(session)
        .json(json!({"draft_json":serde_json::to_string(&value).unwrap()}))
        .await
}

// Keep the observation assertions in their own future instead of retaining
// more HTTP response state throughout the long publication integration test.
async fn check_content_observation(
    app: &Application,
    a: &TestResponse,
    b: &TestResponse,
    id: &str,
    revision: &str,
    active: bool,
) -> Result<()> {
    let observed = app
        .get(format!("{A}?action=content-observation&content={id}"))
        .with_cookies_from(a)
        .await;
    observed.assert_ok();
    let value = observed.json();
    assert_eq!(value["head_revision"], revision);
    assert!(value.get("document").is_none());
    if active {
        assert_eq!(value["publication"]["active_revision"], revision);
        assert_eq!(value["publication"]["intended_revision"], revision);
    } else {
        assert_eq!(
            value["publication"],
            json!({"active_revision":null,"intended_revision":null,"active_route":null})
        );
    }
    app.get(format!("{A}?action=content-observation&content={id}"))
        .header("X-AChrix-Workspace-Actor", "different")
        .header("X-AChrix-Workspace-Site", "different")
        .with_cookies_from(a)
        .await
        .assert_status(412);
    app.get(format!("{B}?action=content-observation&content={id}"))
        .with_cookies_from(b)
        .await
        .assert_status(404);
    Ok(())
}

#[laravel::test]
#[ignore = "requires all four actual DB/Media placement combinations"]
async fn postgres_media_placement() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    use uuid::Uuid;
    let app = application();
    let control = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    assert_eq!(props(&control)["sites"].as_array().unwrap().len(), 4);
    let fixture = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap());
    let a = std::env::var("SITE_A").unwrap();
    let b = SITE_B.to_string();
    let c = "10000000-0000-4000-8000-000000000004".to_string();
    let d = "10000000-0000-4000-8000-000000000005".to_string();
    let sites = [
        (a.clone(), fixture.join("media-pool/sites").join(&a)),
        (b, fixture.join("b")),
        (c.clone(), fixture.join("media-pool/sites").join(&c)),
        (d.clone(), fixture.join("media-dedicated/sites").join(&d)),
    ];
    let media = Uuid::new_v4().to_string();
    let source = Uuid::new_v4().to_string();
    let other_source = Uuid::new_v4().to_string();
    let other_media = Uuid::new_v4().to_string();
    let mut image = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut image, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[3, 29, 81, 255]).unwrap();
    }
    let upload = async |site: &str, media: &str, source: &str| {
        let address = format!("{CONTROL}?site={site}");
        let (actor, workspace) = workspace_identity(&control, &address);
        let response = app
            .post(format!("{address}&action=media-upload"))
            .header("accept", "application/json")
            .header("x-csrf-token", props(&control)["csrf"].as_str().unwrap())
            .header("x-achrix-workspace-actor", actor)
            .header("x-achrix-workspace-site", workspace)
            .with_cookies_from(&control)
            .attach(
                "file",
                laravel::http::client::Attachment::from_data(image.clone(), "placement.png"),
            )
            .form([("media_id", media), ("source_id", source)])
            .await;
        response.assert_ok();
        assert_eq!(response.json()["width"], 1);
        assert_eq!(response.json()["source_id"], source);
    };
    // Same exact IDs and bytes in all four real sites, with isolated
    // metadata, current ownership, permissions and native file paths.
    // First confirm C cannot read A's reference despite sharing storage.
    upload(&a, &media, &source).await;
    app.get(format!(
        "{CONTROL}?site={c}&action=media-original&media={media}&source={source}"
    ))
    .with_cookies_from(&control)
    .await
    .assert_status(404);
    for (site, _) in sites.iter().skip(1) {
        upload(site, &media, &source).await;
    }
    for (site, _) in &sites {
        upload(site, &other_media, &other_source).await;
    }
    let mut inodes = std::collections::BTreeSet::new();
    for (site, root) in &sites {
        let original = std::fs::read_dir(root.join("media/originals").join(&source))?
            .next()
            .unwrap()?
            .path();
        let other = root
            .join("media/originals")
            .join(&other_source)
            .join(original.file_name().unwrap());
        assert_eq!(std::fs::read(&original)?, image);
        let first = original.metadata()?;
        let second = other.metadata()?;
        assert_eq!((first.dev(), first.ino()), (second.dev(), second.ino()));
        assert!(
            inodes.insert((first.dev(), first.ino())),
            "unapproved cross-site reuse"
        );
        app.get(format!(
            "{CONTROL}?site={site}&action=media-original&media={media}&source={source}"
        ))
        .with_cookies_from(&control)
        .await
        .assert_ok();
    }
    // The live application already admitted all four placements. Replace
    // just a disposable pool path with a self-referential alias to exercise
    // a genuine canonicalization error (ELOOP), even as a privileged test
    // runner. Keep the real pool and all bytes intact and restore on unwind.
    struct UnavailableRoot {
        path: PathBuf,
        retained: PathBuf,
    }
    impl UnavailableRoot {
        fn new(path: PathBuf) -> Self {
            let retained = path.with_extension("r187-retained");
            assert!(!retained.exists());
            std::fs::rename(&path, &retained).unwrap();
            let guard = Self { path, retained };
            std::os::unix::fs::symlink(&guard.path, &guard.path).unwrap();
            assert!(guard.path.canonicalize().is_err());
            guard
        }
    }
    impl Drop for UnavailableRoot {
        fn drop(&mut self) {
            // Only the test-owned alias is removed, never a retained root.
            if std::fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_symlink()) {
                std::fs::remove_file(&self.path).unwrap();
            }
            std::fs::rename(&self.retained, &self.path).unwrap();
        }
    }
    let original_url = |site: &str| {
        format!("{CONTROL}?site={site}&action=media-original&media={media}&source={source}")
    };
    {
        let _unavailable = UnavailableRoot::new(fixture.join("media-pool"));
        for site in [&a, &c] {
            let response = app
                .get(original_url(site))
                .with_cookies_from(&control)
                .await;
            assert!(
                !response.status().is_success(),
                "unavailable pool admitted an original"
            );
        }
        // B is site-private and D uses a separate dedicated Media pool.
        // Both reads and uploads must work on this same admitted app.
        for site in [&sites[1].0, &d] {
            app.get(original_url(site))
                .with_cookies_from(&control)
                .await
                .assert_ok();
            upload(
                site,
                &Uuid::new_v4().to_string(),
                &Uuid::new_v4().to_string(),
            )
            .await;
        }
    }
    {
        // The reverse direction must not make the shared pool depend on
        // a dedicated sibling's filesystem.
        let _unavailable = UnavailableRoot::new(fixture.join("media-dedicated"));
        assert!(
            !app.get(original_url(&d))
                .with_cookies_from(&control)
                .await
                .status()
                .is_success()
        );
        for site in [&a, &c, &sites[1].0] {
            app.get(original_url(site))
                .with_cookies_from(&control)
                .await
                .assert_ok();
        }
        upload(&a, &Uuid::new_v4().to_string(), &Uuid::new_v4().to_string()).await;
    }
    {
        // A configured path for an unrelated private/publication root
        // may fail independently of an external Media pool.
        let _unavailable = UnavailableRoot::new(fixture.join("b"));
        assert!(
            !app.get(original_url(&sites[1].0))
                .with_cookies_from(&control)
                .await
                .status()
                .is_success()
        );
        app.get(original_url(&d))
            .with_cookies_from(&control)
            .await
            .assert_ok();
        app.get(original_url(&a))
            .with_cookies_from(&control)
            .await
            .assert_ok();
    }
    for (site, _) in &sites {
        app.get(original_url(site))
            .with_cookies_from(&control)
            .await
            .assert_ok();
    }
    println!(
        "PASS: admitted mixed placement isolates actual unavailable independent Media/private roots, authorized uploads and originals continue, unavailable owners refuse, exact restored paths recover"
    );
    // Both tenants of the shared physical Media pool retain independent
    // files and site-local exact reuse. Only the selected namespace may
    // be affected by ordinary maintenance.
    let orphan = sites[2]
        .1
        .join("media/originals")
        .join(Uuid::new_v4().to_string());
    std::fs::create_dir_all(&orphan)?;
    let c_source = std::fs::read_dir(sites[2].1.join("media/originals").join(&source))?
        .next()
        .unwrap()?
        .path();
    let retained_orphan = orphan.join(c_source.file_name().unwrap());
    std::fs::hard_link(&c_source, &retained_orphan)?;
    app.scope(async || app::media::maintenance::reclaim(Uuid::parse_str(&a)?).await)
        .await?;
    assert_eq!(std::fs::read(&retained_orphan)?, image);
    assert_eq!(std::fs::read(&c_source)?, image);
    let reclaimed = app
        .scope(async || app::media::maintenance::reclaim(Uuid::parse_str(&c)?).await)
        .await?;
    assert_eq!(reclaimed.removed_files, 1);
    assert!(!retained_orphan.exists());
    assert_eq!(std::fs::read(&c_source)?, image);
    std::fs::write(
        fixture.join("media-move-fixture.json"),
        serde_json::to_vec(&json!({
            "media":media, "source":source, "bytes":image,
            "sites":sites.iter().map(|(site,_)|site).collect::<Vec<_>>(),
        }))?,
    )?;
    println!(
        "PASS: actual Media operations in all four independent DB/Media combinations, overlapping logical IDs, per-site inode reuse, shared-pool namespace isolation and scoped reclamation"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires the completed disposable populated Media relocation fixture"]
async fn postgres_media_after_move() -> Result<()> {
    let fixture = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap());
    let identity: Value =
        serde_json::from_slice(&std::fs::read(fixture.join("media-move-fixture.json"))?)?;
    let media = identity["media"].as_str().unwrap();
    let source = identity["source"].as_str().unwrap();
    let app = application();
    let control = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    for site in identity["sites"].as_array().unwrap() {
        let response = app
            .get(format!(
                "{CONTROL}?site={}&action=media-original&media={media}&source={source}",
                site.as_str().unwrap()
            ))
            .with_cookies_from(&control)
            .await;
        response.assert_ok();
    }
    println!(
        "PASS: authenticated originals resolve the committed placement after Media-only and combined moves"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires disposable compatible-domain Media after relocation"]
async fn postgres_compatible_media_reuse() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    use uuid::Uuid;
    let app = application();
    let control = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    let fixture = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap());
    let a = std::env::var("SITE_A").unwrap();
    let b = SITE_B.to_string();
    let c = "10000000-0000-4000-8000-000000000004".to_string();
    let d = "10000000-0000-4000-8000-000000000005".to_string();
    let pool = fixture.join("media-move-shared");
    let sites = [
        (a.clone(), pool.join("sites").join(&a)),
        (b.clone(), pool.join("sites").join(&b)),
        (c.clone(), pool.join("sites").join(&c)),
        (d.clone(), fixture.join("d")),
    ];
    let media = Uuid::new_v4().to_string();
    let source = Uuid::new_v4().to_string();
    let other_source = Uuid::new_v4().to_string();
    let other_media = Uuid::new_v4().to_string();
    let mut image = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut image, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[190, 47, 22, 255]).unwrap();
    }
    let upload = async |site: &str, media: &str, source: &str, head: Option<&str>, bytes: &[u8]| {
        let address = format!("{CONTROL}?site={site}");
        let (actor, workspace) = workspace_identity(&control, &address);
        let mut fields = vec![("media_id", media), ("source_id", source)];
        if let Some(head) = head {
            fields.push(("expected_head", head));
        }
        let response = app
            .post(format!("{address}&action=media-upload"))
            .header("accept", "application/json")
            .header("x-csrf-token", props(&control)["csrf"].as_str().unwrap())
            .header("x-achrix-workspace-actor", actor)
            .header("x-achrix-workspace-site", workspace)
            .with_cookies_from(&control)
            .attach(
                "file",
                laravel::http::client::Attachment::from_data(bytes.to_vec(), "compatible.png"),
            )
            .form(fields)
            .await;
        response.assert_ok();
        assert_eq!(response.json()["width"], 1);
        assert_eq!(response.json()["source_id"], source);
    };
    upload(&a, &media, &source, None, &image).await;
    app.get(format!(
        "{CONTROL}?site={c}&action=media-original&media={media}&source={source}"
    ))
    .with_cookies_from(&control)
    .await
    .assert_status(404);
    for (site, _) in sites.iter().skip(1) {
        upload(site, &media, &source, None, &image).await;
    }
    upload(&a, &other_media, &other_source, None, &image).await;
    let mut originals = Vec::new();
    let mut representations = Vec::new();
    for (site, root) in &sites {
        let original = std::fs::read_dir(root.join("media/originals").join(&source))?
            .next()
            .unwrap()?
            .path();
        let profile = std::fs::read_dir(root.join("media/representations").join(&source))?
            .next()
            .unwrap()?
            .path();
        let representation = std::fs::read_dir(profile)?.next().unwrap()?.path();
        assert_eq!(std::fs::read(&original)?, image);
        let metadata = original.metadata()?;
        originals.push((metadata.dev(), metadata.ino()));
        let metadata = representation.metadata()?;
        representations.push((metadata.dev(), metadata.ino()));
        app.get(format!(
            "{CONTROL}?site={site}&action=media-original&media={media}&source={source}"
        ))
        .with_cookies_from(&control)
        .await
        .assert_ok();
    }
    assert_eq!(originals[0], originals[1]);
    assert_eq!(originals[0], originals[2]);
    assert_ne!(originals[0], originals[3]);
    assert_eq!(representations[0], representations[1]);
    assert_eq!(representations[0], representations[2]);
    assert_ne!(representations[0], representations[3]);
    assert_ne!(originals[0], representations[0]);
    let first = std::fs::read_dir(sites[0].1.join("media/originals").join(&source))?
        .next()
        .unwrap()?
        .path();
    let filename = first.file_name().unwrap();
    let domain = std::fs::read_dir(pool.join(".achrix-objects"))?
        .next()
        .unwrap()?
        .path();
    let orphan_source = Uuid::new_v4().to_string();
    let orphan_key = PathBuf::from("media/originals")
        .join(&orphan_source)
        .join(filename);
    let orphan = sites[0].1.join(&orphan_key);
    let receipt = domain.join("pins").join(&a).join(&orphan_key);
    std::fs::create_dir_all(orphan.parent().unwrap())?;
    std::fs::create_dir_all(receipt.parent().unwrap())?;
    std::fs::hard_link(&first, &orphan)?;
    std::fs::hard_link(&first, &receipt)?;
    let reclaimed = app
        .scope(async || app::media::maintenance::reclaim(Uuid::parse_str(&a)?).await)
        .await?;
    assert_eq!(reclaimed.removed_files, 1);
    assert_eq!(reclaimed.removed_pool_receipts, 1);
    assert_eq!(reclaimed.removed_pool_objects, 0);
    assert!(!orphan.exists() && !receipt.exists());
    for (site, root) in &sites {
        assert_eq!(
            std::fs::read(root.join("media/originals").join(&source).join(filename))?,
            image
        );
        app.get(format!(
            "{CONTROL}?site={site}&action=media-original&media={media}&source={source}"
        ))
        .with_cookies_from(&control)
        .await
        .assert_ok();
    }
    // Extend this already populated, authenticated fixture: publish the
    // exact compatible historical version, then admit a distinct new head.
    // Capture below must preserve the old and new versions and active output.
    let target = format!("{CONTROL}?site={a}");
    let content = Uuid::new_v4();
    let saved = editorial_action(&app, &target, &control, "content-save", json!({
        "operation_id":Uuid::new_v4(),"content_id":content,"expected_head":null,
        "kind":"post","schema_version":1,"title":"Compatible historical Media",
        "description":"Retained compatible reference","route":"/compatible-historical-media",
        "language":"en","direction":"ltr","document":{"type":"doc","content":[
            {"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"Historical compatible image"}}
        ]}
    })).await;
    saved.assert_ok();
    let review = || async {
        let r = app
            .get(format!("{target}&action=publication-review"))
            .with_cookies_from(&control)
            .await;
        r.assert_ok();
        r.json()
    };
    let r = review().await;
    editorial_action(
        &app,
        &target,
        &control,
        "publication-select",
        json!({
            "content_id":content,"revision_id":saved.json()["receipt"]["revision_id"],
            "expected_intent":r["intent_version"],"expected_generation":r["active_generation"]
        }),
    )
    .await
    .assert_ok();
    let r = review().await;
    let applied = editorial_action(&app, &target, &control, "publication-apply", json!({
        "operation_id":Uuid::new_v4(),"expected_intent":r["intent_version"],
        "expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]
    })).await;
    applied.assert_ok();
    assert_eq!(applied.json()["state"], "confirmed");
    let tree = app::publication::tree::Tree::new(fixture.join("publication-a"))?;
    let active = tree.active()?.expect("compatible historical publication");
    let html = tree.artifact_path(active, "/compatible-historical-media", "html")?;
    let before = std::fs::read(&html)?;
    assert!(String::from_utf8_lossy(&before).contains("Compatible historical Media"));
    let mut replacement = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut replacement, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[13, 219, 80, 255]).unwrap();
    }
    let next = Uuid::new_v4().to_string();
    upload(&a, &media, &next, Some(&source), &replacement).await;
    assert_eq!(tree.active()?, Some(active));
    assert_eq!(std::fs::read(&html)?, before);
    app.get(format!(
        "{target}&action=media-original&media={media}&source={source}"
    ))
    .with_cookies_from(&control)
    .await
    .assert_ok();
    std::fs::write(
        fixture.join("compatible-history.json"),
        serde_json::to_vec(&json!({
            "media":media,"historical":source,"head":next,"active_root":active,"content":content
        }))?,
    )?;
    println!(
        "PASS: actual compatible-domain original and representation reuse across shared/dedicated DBs, independent private tenant, authorization, orphan receipt reconciliation and retained published historical reference"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires disposable PostgreSQL and built UI from scripts/check-postgres.sh"]
async fn postgres_editorial_publication() -> Result<()> {
    let app = application();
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
    let posts = page(&app, &format!("{A}?view=posts&new=1"), Some(&a)).await;
    let p = props(&posts);
    assert_eq!(
        p["editorial_context"]["public_address"],
        "https://a.example.test/"
    );
    let id = p["new_content_id"].as_str().unwrap();
    let media = uuid::Uuid::new_v4().to_string();
    let source = uuid::Uuid::new_v4().to_string();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .add_text_chunk("Private".into(), "synthetic-private".into())
            .unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[255, 0, 0, 255, 0, 255, 0, 128])
            .unwrap();
    }
    let uploaded = app
        .post(format!("{A}?action=media-upload"))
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
        .with_cookies_from(&posts)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(png.clone(), "fixture.png"),
        )
        .form([("media_id", media.as_str()), ("source_id", source.as_str())])
        .await;
    uploaded.assert_ok();
    assert_eq!(uploaded.json()["width"], 2);
    assert_eq!(uploaded.json()["height"], 1);
    let original_url = format!("{A}?action=media-original&media={media}&source={source}");
    let original = app.get(&original_url).with_cookies_from(&a).await;
    original.assert_ok();
    assert!(
        original
            .header("content-disposition")
            .unwrap()
            .contains("attachment")
    );
    let draft = json!({"operation_id":uuid::Uuid::new_v4().to_string(),"content_id":id,"expected_head":null,"kind":"post","schema_version":1,"title":"Editorial <fixture>","description":"A saved description","route":"/fixture-publication","language":"fa","direction":"rtl","document":{"type":"doc","attrs":{"byline":"نویسنده <A>","featuredImage":{"mediaId":media,"sourceRevision":source,"alt":"کاور"}},"content":[{"type":"paragraph","content":[{"type":"text","text":"  متن فارسی & English  "}]},{"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"تصویر"}}]}});
    let saved = editorial_action(&app, A, &a, "content-save", draft.clone()).await;
    saved.assert_ok();
    let receipt = saved.json()["receipt"].clone();
    assert_eq!(saved.json()["status"], "saved");
    assert_eq!(receipt["content_id"], id);
    let revision = receipt["revision_id"].as_str().unwrap();
    let overview = page(&app, &format!("{A}?view=overview"), Some(&a)).await;
    let overview = &props(&overview)["overview"];
    assert_eq!(
        overview["content"]["counts"],
        json!([{"kind":"post","total":1,"active":0}])
    );
    assert_eq!(overview["content"]["recent"][0]["id"], id);
    for (query, count) in [
        ("search=EDITORIAL&status=draft", 1),
        ("search=fixture-publication", 1),
        ("search=%25", 0),
        ("status=pending", 0),
        ("status=published", 0),
    ] {
        let listing = page(&app, &format!("{A}?view=posts&{query}"), Some(&a)).await;
        assert_eq!(
            props(&listing)["content_rows"]["items"]
                .as_array()
                .unwrap()
                .len(),
            count,
            "{query}"
        );
    }
    assert_eq!(overview["publication"]["pending_count"], 0);
    Box::pin(check_content_observation(&app, &a, &b, id, revision, false)).await?;

    let replay = editorial_action(&app, A, &a, "content-save", draft.clone()).await;
    replay.assert_ok();
    assert_eq!(replay.json()["status"], "replayed");
    assert_eq!(replay.json()["receipt"], receipt);
    let mut changed = draft.clone();
    changed["title"] = json!("different operation");
    assert_eq!(
        editorial_action(&app, A, &a, "content-save", changed)
            .await
            .json()["status"],
        "operation_conflict"
    );
    let mut stale = draft.clone();
    stale["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
    assert_eq!(
        editorial_action(&app, A, &a, "content-save", stale)
            .await
            .json()["status"],
        "head_conflict"
    );
    let open = page(&app, &format!("{A}?view=posts&content={id}"), Some(&a)).await;
    assert_eq!(props(&open)["open_revision"]["document"], draft["document"]);
    assert_eq!(
        props(&open)["open_revision"]["publication"],
        json!({"intended_revision":null,"active_revision":null,"active_route":null})
    );
    let focused = app
        .get(format!("{A}?action=publication-review&content={id}"))
        .with_cookies_from(&a)
        .await;
    focused.assert_ok();
    assert!(focused.json()["focused_content"].is_null());

    let receipt_url = format!(
        "{A}?action=content-receipt&op={}",
        draft["operation_id"].as_str().unwrap()
    );
    assert_eq!(
        app.get(&receipt_url).with_cookies_from(&a).await.json(),
        receipt
    );
    let preview_url = format!("{A}?action=content-preview&content={id}&revision={revision}");
    // The same address gate applies to reads and writes before dispatch.
    app.get(format!(
        "{A}unexpected?action=content-preview&content={id}&revision={revision}"
    ))
    .with_cookies_from(&a)
    .await
    .assert_status(404);
    editorial_action(
        &app,
        &format!("{A}unexpected"),
        &a,
        "content-save",
        draft.clone(),
    )
    .await
    .assert_status(404);
    let preview = app.get(&preview_url).with_cookies_from(&a).await;
    preview
        .assert_ok()
        .assert_see("پیش‌نمایش خصوصی محتوای ذخیره‌شده")
        .assert_see("متن فارسی");
    assert!(preview.header("x-robots-tag").unwrap().contains("noindex"));
    assert!(preview.text().contains("<p>") && !preview.text().contains("&lt;p&gt;"));
    app.get(&preview_url).await.assert_status(401);
    app.get(format!(
        "{B}?action=content-preview&content={id}&revision={revision}"
    ))
    .with_cookies_from(&b)
    .await
    .assert_status(404);
    let selected = page(
        &app,
        &format!("{CONTROL}?site={SITE_B}&view=posts"),
        Some(&control),
    )
    .await;
    assert_eq!(props(&selected)["content_rows"]["items"], json!([]));
    let selected_overview = page(
        &app,
        &format!("{CONTROL}?site={SITE_B}&view=overview"),
        Some(&control),
    )
    .await;
    assert_eq!(
        props(&selected_overview)["overview"]["content"]["counts"],
        json!([])
    );
    assert_eq!(
        props(&selected_overview)["overview"]["content"]["recent"],
        json!([])
    );

    let root = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("publication-a");
    let tree = app::publication::tree::Tree::new(root.clone())?;
    assert!(tree.active()?.is_none());
    let public_http = publication_http::PublicHttp::start(&root);
    if let Some(http) = &public_http {
        assert_eq!(http.request("/fixture-publication", &[]).status, 404);
    }
    let selection = json!({"content_id":id,"revision_id":revision,"expected_intent":"0","expected_generation":null});
    let select = editorial_action(&app, A, &a, "publication-select", selection).await;
    select.assert_ok();
    assert_eq!(select.json()["intent_version"], "1");
    let overview = page(&app, &format!("{A}?view=overview"), Some(&a)).await;
    assert_eq!(
        props(&overview)["overview"]["publication"]["pending_count"],
        1
    );
    assert_eq!(
        props(&overview)["overview"]["publication"]["pending"][0]["content_id"],
        id
    );

    assert!(tree.active()?.is_none());
    let mismatch = app
        .post(format!(
            "{CONTROL}?site={}&action=publication-apply",
            std::env::var("SITE_A").unwrap()
        ))
        .header("accept", "application/json")
        .header("x-csrf-token", props(&control)["csrf"].as_str().unwrap())
        .header(
            "x-achrix-workspace-actor",
            p["editorial_context"]["actor_key"].as_str().unwrap(),
        )
        .header(
            "x-achrix-workspace-site",
            p["editorial_context"]["site"].as_str().unwrap(),
        )
        .with_cookies_from(&control)
        .json(json!({"draft_json":"{}"}))
        .await;
    mismatch.assert_status(412);
    assert!(tree.active()?.is_none());
    println!(
        "PASS: owning editorial mutation refuses a mismatched retained workspace actor independently of client session refresh"
    );
    let unreviewed = json!({"operation_id":uuid::Uuid::new_v4().to_string(),"expected_intent":"1","expected_generation":null});
    let missing = editorial_action(&app, A, &a, "publication-apply", unreviewed.clone()).await;
    missing.assert_ok();
    assert_eq!(missing.json()["state"], "not_started");
    assert_eq!(
        editorial_action(&app, A, &a, "publication-apply", unreviewed.clone())
            .await
            .json(),
        missing.json()
    );
    assert!(tree.active()?.is_none());
    let mut fresh_review = unreviewed;
    fresh_review["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
    let intent = with_review_dependencies(&app, A, &a, fresh_review).await;
    let mut stale_renderer = intent.clone();
    stale_renderer["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
    stale_renderer["expected_dependencies"] = json!("0".repeat(64));
    let declined = editorial_action(&app, A, &a, "publication-apply", stale_renderer.clone()).await;
    declined.assert_ok();
    assert_eq!(declined.json()["state"], "not_started");
    assert_eq!(
        editorial_action(&app, A, &a, "publication-apply", stale_renderer)
            .await
            .json(),
        declined.json()
    );
    assert!(tree.active()?.is_none());
    println!(
        "PASS: new Apply requires reviewed dependencies; mismatched identity has exact terminal no-effect outcome"
    );
    let published = editorial_action(&app, A, &a, "publication-apply", intent.clone()).await;
    published.assert_ok();
    let result = published.json();
    assert_eq!(result["state"], "confirmed");
    let overview = page(&app, &format!("{A}?view=overview"), Some(&a)).await;
    let overview = &props(&overview)["overview"];
    assert_eq!(
        overview["content"]["counts"],
        json!([{"kind":"post","total":1,"active":1}])
    );
    assert_eq!(overview["publication"]["pending_count"], 0);
    assert_eq!(overview["publication"]["status"], "confirmed");
    let focused = app
        .get(format!("{A}?action=publication-review&content={id}"))
        .with_cookies_from(&a)
        .await;
    focused.assert_ok();
    let review = focused.json();
    assert_eq!(review["public_address"], "https://a.example.test/");
    assert_eq!(review["confirmed_public_address"], review["public_address"]);
    assert_eq!(review["focused_content"]["content_id"], id);
    assert_eq!(review["focused_content"]["active_revision"], revision);
    assert_eq!(review["focused_content"]["intended_revision"], revision);
    assert_eq!(
        review["focused_content"]["active_route"],
        "/fixture-publication"
    );
    assert_eq!(review["pending_count"], 0);
    let open = page(&app, &format!("{A}?view=posts&content={id}"), Some(&a)).await;
    assert_eq!(
        props(&open)["open_revision"]["publication"]["active_revision"],
        revision
    );
    let other_focus = app
        .get(format!(
            "{CONTROL}?site={}&action=publication-review&content={id}",
            props(&page(&app, &format!("{B}?view=overview"), Some(&b)).await)["editorial_context"]
                ["site"]
                .as_str()
                .unwrap()
        ))
        .with_cookies_from(&control)
        .await;
    other_focus.assert_ok();
    assert!(other_focus.json()["focused_content"].is_null());
    Box::pin(check_content_observation(&app, &a, &b, id, revision, true)).await?;

    let first = tree.active()?.unwrap();
    let path = tree.artifact_path(first, "/fixture-publication", "html")?;
    let html = std::fs::read_to_string(path)?;
    assert!(html.contains("متن فارسی &amp; English"));
    for doc in [html.as_str(), preview.text().as_ref()] {
        assert!(doc.contains("نویسنده &lt;A&gt;"));
        assert_eq!(doc.matches("alt=\"کاور\"").count(), 1);
    }
    assert!(html.contains("https://a.example.test/fixture-publication"));
    assert!(html.contains("BlogPosting"));
    assert!(!html.contains("synthetic-private") && !html.contains("Private saved-revision"));
    let media_url = html
        .split("src=\"")
        .nth(1)
        .and_then(|x| x.split('"').next())
        .unwrap();
    let public_media = url::Url::parse(media_url).unwrap().path().to_owned();
    discovery_http::first(&tree, first, id, &html, media_url, public_http.as_ref())?;
    if let Some(http) = &public_http {
        let served = http.request("/fixture-publication", &[]);
        assert_eq!(served.status, 200);
        assert_eq!(served.body, html.as_bytes());
        assert!(
            served
                .header("content-type")
                .unwrap()
                .starts_with("text/html")
        );
        assert_eq!(served.header("cache-control"), Some("no-cache"));
        let image = http.request(&public_media, &[]);
        assert_eq!(image.status, 200);
        assert_eq!(image.header("content-type"), Some("image/png"));
        assert!(image.body.starts_with(b"\x89PNG"));
        assert_eq!(
            http.request("/fixture-publication", &["--head"]).status,
            200
        );
        assert_eq!(
            http.request("/fixture-publication", &["--header", "Range: bytes=0-14"])
                .body,
            &html.as_bytes()[..15]
        );
        assert_eq!(http.request("/current", &[]).status, 404);
        assert_eq!(http.request("/objects-v3/", &[]).status, 404);
        assert_eq!(
            http.request("/fixture%2dpublication?query=1", &[]).body,
            html.as_bytes()
        );
    }
    // A new exact Media source never rewrites an existing saved or active
    // reference. Upload admission compares the owning head, not file names.
    let replacement = uuid::Uuid::new_v4().to_string();
    let mut replacement_png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut replacement_png, 1, 2);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[20, 40, 60, 255, 80, 100, 120, 128])
            .unwrap();
    }
    let upload = |source_id: String, expected: Option<String>, bytes: Vec<u8>, filename: &str| {
        let mut fields = vec![("media_id", media.clone()), ("source_id", source_id)];
        if let Some(expected) = expected {
            fields.push(("expected_head", expected));
        }
        app.post(format!("{A}?action=media-upload"))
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
            .with_cookies_from(&posts)
            .attach(
                "file",
                laravel::http::client::Attachment::from_data(bytes, filename),
            )
            .form(fields)
    };
    // The actual source transaction commits before representation preparation.
    // Observe its native COMMIT in the disposable application and revoke the
    // test owner's Media grant through the same owning database lock.
    let checkpoint = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let observer = checkpoint.clone();
    let scope = app
        .scope(async || {
            let site = std::env::var("SITE_A").unwrap().parse().unwrap();
            let pool = laravel::config()
                .section::<app::config::topology::Topology>()
                .site_data_pool(site)?;
            Ok::<_, laravel::Error>(format!("site-runtime:{pool}"))
        })
        .await?;
    let fixture_site = uuid::Uuid::parse_str(&std::env::var("SITE_A").unwrap())
        .unwrap()
        .to_string();
    let fixture_db = app
        .scope(async || {
            fixture_connection(app::config::topology::Scope::Site(
                fixture_site.parse().unwrap(),
            ))?
            .query("SELECT current_database()")
            .scalar::<String>()
            .await?
            .ok_or_else(|| laravel::Error::msg("Missing disposable fixture database"))
        })
        .await?;
    assert!(fixture_db.starts_with("achrixt_"));
    let owner_id = p["actor"]["id"].as_str().unwrap().parse::<i64>().unwrap();
    app.scope(async || {
        db::listen(move |query|{
            if query.connection!=scope {return;}
            if query.sql.starts_with("INSERT INTO media_sources(") {
                let _=observer.compare_exchange(0,1,Ordering::AcqRel,Ordering::Acquire);
            }
            if query.sql=="COMMIT"&&observer.compare_exchange(1,2,Ordering::AcqRel,Ordering::Acquire).is_ok() {
                let result=std::process::Command::new("psql")
                    .args(["-X","-v","ON_ERROR_STOP=1","-d",&fixture_db,"-c",&format!("BEGIN; SELECT placement_epoch FROM site_enrollments WHERE site_id='{fixture_site}'::uuid FOR UPDATE; UPDATE accounts SET administrator=false WHERE site_id='{fixture_site}'::uuid AND id={owner_id}; COMMIT;")])
                    .output().expect("disposable grant change");
                assert!(result.status.success(),"fixture grant transition failed");
                observer.store(3,Ordering::Release);
            }
        });
        Ok::<(),laravel::Error>(())
    }).await?;
    let uncertain = upload(
        replacement.clone(),
        Some(source.clone()),
        replacement_png.clone(),
        "replacement.png",
    )
    .await;
    assert_eq!(
        checkpoint.load(Ordering::Acquire),
        3,
        "native source commit checkpoint"
    );
    uncertain.assert_status(503);
    assert!(!uncertain.text().contains("replacement.png"));
    let committed=app.scope(async||{
        let conn=fixture_connection(app::config::topology::Scope::Site(std::env::var("SITE_A").unwrap().parse().unwrap()))?;
        let row=db::query!(conn,"SELECT count(*) FROM media_sources WHERE id={replacement}::uuid AND media_id={media}::uuid").scalar::<i64>().await?;
        let ready=db::query!(conn,"SELECT count(*) FROM media_representations WHERE source_id={replacement}::uuid").scalar::<i64>().await?;
        let head=db::query!(conn,"SELECT head_revision::text FROM media_assets WHERE id={media}::uuid").scalar::<String>().await?;
        Ok::<_,laravel::Error>((row,ready,head))
    }).await?;
    assert_eq!(committed, (Some(1), Some(0), Some(replacement.clone())));
    let files = std::fs::read_dir(fixture_media_a().join("media/originals").join(&replacement))?
        .collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::read(files[0].path())?, replacement_png);
    editorial_action(
        &app,
        A,
        &a,
        "media-prepare",
        json!({"media_id":media,"source_id":replacement}),
    )
    .await
    .assert_status(403);
    assert_eq!(tree.active()?, Some(first));
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(first, "/fixture-publication", "html")?)?,
        html
    );
    // Restore the exact original grant using the authorized Control admin.
    let restored=action(&app,&format!("{CONTROL}?site={}&action=set-grants",std::env::var("SITE_A").unwrap()),&control,json!({"account_id":owner_id.to_string(),"administrator":true,"content_read":true,"draft_edit":true,"theme_author":true})).await;
    assert_eq!(props(&restored)["notice"], "grants_saved");
    let new = upload(
        replacement.clone(),
        Some(source.clone()),
        replacement_png.clone(),
        "replacement.png",
    )
    .await;
    new.assert_ok();
    assert_eq!(new.json()["source_id"], replacement);
    assert_eq!(new.json()["width"], 1);
    assert_eq!(new.json()["height"], 2);
    let retry = upload(
        replacement.clone(),
        Some(source.clone()),
        replacement_png.clone(),
        "replacement.png",
    )
    .await;
    retry.assert_ok();
    assert_eq!(retry.json(), new.json());
    assert_eq!(tree.active()?, Some(first));
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(first, "/fixture-publication", "html")?)?,
        html
    );
    let retained = app
        .scope(async || {
            let conn = fixture_connection(app::config::topology::Scope::Site(
                std::env::var("SITE_A").unwrap().parse().unwrap(),
            ))?;
            let count = db::query!(
                conn,
                "SELECT count(*) FROM media_sources WHERE media_id={media}::uuid"
            )
            .scalar::<i64>()
            .await?;
            let head = db::query!(
                conn,
                "SELECT head_revision::text FROM editorial_content WHERE id={id}::uuid"
            )
            .scalar::<String>()
            .await?;
            Ok::<_, laravel::Error>((count, head))
        })
        .await?;
    assert_eq!(retained, (Some(2), Some(revision.to_string())));
    println!(
        "PASS: actual original commit followed by Media grant revocation, unconfirmed outcome without metadata, retained exact original, authorized same-source retry, unchanged editorial and publication references"
    );
    // The old exact upload still replays without moving the current head.
    let original_replay = upload(source.clone(), None, png.clone(), "fixture.png").await;
    original_replay.assert_ok();
    assert_eq!(original_replay.json()["source_id"], source);
    upload(
        replacement.clone(),
        Some(replacement.clone()),
        replacement_png.clone(),
        "replacement.png",
    )
    .await
    .assert_status(409);
    upload(
        uuid::Uuid::new_v4().to_string(),
        Some(source.clone()),
        replacement_png.clone(),
        "stale.png",
    )
    .await
    .assert_status(409);
    let library = app
        .get(format!("{A}?action=media-list"))
        .with_cookies_from(&a)
        .await;
    library.assert_ok();
    let rows = library.json();
    let matching = rows["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["media_id"] == media)
        .unwrap();
    assert_eq!(matching["source_id"], replacement);
    let old = app.get(&original_url).with_cookies_from(&a).await;
    old.assert_ok();
    let private = fixture_media_a().join("media/originals").join(&source);
    let files = std::fs::read_dir(private)?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::read(files[0].path())?, png);
    // Separate asset, same private bytes, independent metadata and history.
    let independent = uuid::Uuid::new_v4().to_string();
    let independent_source = uuid::Uuid::new_v4().to_string();
    let duplicate = app
        .post(format!("{A}?action=media-upload"))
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
        .with_cookies_from(&posts)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(png.clone(), "other.png"),
        )
        .form([
            ("media_id", independent.as_str()),
            ("source_id", independent_source.as_str()),
            ("filename", "renamed.jpeg"),
        ])
        .await;
    duplicate.assert_ok();
    assert_eq!(duplicate.json()["filename"], "renamed.png");
    assert_eq!(duplicate.json()["media_id"], independent);
    assert_ne!(duplicate.json()["source_id"], source);
    let private = fixture_media_a().join("media");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let original_inode = |source: &str| -> Result<u64> {
            Ok(std::fs::read_dir(private.join("originals").join(source))?
                .next()
                .unwrap()?
                .metadata()?
                .ino())
        };
        let representation_inode = |source: &str| -> Result<u64> {
            let dir = std::fs::read_dir(private.join("representations").join(source))?
                .next()
                .unwrap()?
                .path();
            Ok(std::fs::read_dir(dir)?.next().unwrap()?.metadata()?.ino())
        };
        assert_eq!(
            original_inode(&source)?,
            original_inode(&independent_source)?
        );
        assert_eq!(
            representation_inode(&source)?,
            representation_inode(&independent_source)?
        );
    }
    media_maintenance::qualify(&app, &source, &independent_source).await?;
    let history = app
        .get(format!("{A}?action=media-history&media={media}"))
        .with_cookies_from(&a)
        .await;
    history.assert_ok();
    assert_eq!(history.json()["head_revision"], replacement);
    assert_eq!(
        history.json()["versions"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(history.json()["versions"]["items"][1]["source_id"], source);
    let history = app
        .get(format!("{A}?action=media-history&media={independent}"))
        .with_cookies_from(&a)
        .await;
    assert_eq!(
        history.json()["versions"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Reviewed current draft usages: a stale head and a different actor's
    // explicit lock must not prevent a distinct reviewed draft's save.
    let mut selections = Vec::new();
    let mut usage_ids = Vec::new();
    let mut reviewed_drafts = Vec::new();
    for n in 0..3 {
        let mut copy = draft.clone();
        let usage_id = uuid::Uuid::new_v4().to_string();
        copy["content_id"] = json!(usage_id);
        copy["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
        copy["title"] = json!(format!("Media usage fixture {n}"));
        let mut image = copy["document"]["content"][1].clone();
        image["attrs"]["caption"] = json!("Gallery caption");
        copy["document"]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"gallery","content":[image]}));
        copy["route"] = json!(format!("/usage-fixture-{n}"));
        let saved = editorial_action(&app, A, &a, "content-save", copy.clone()).await;
        saved.assert_ok();
        let head = saved.json()["receipt"]["revision_id"].clone();
        selections.push(json!({"content_id":usage_id,"expected_head":head,"operation_id":uuid::Uuid::new_v4().to_string()}));
        usage_ids.push(usage_id);
        reviewed_drafts.push(copy);
    }
    let usage_review = app
        .get(format!(
            "{A}?action=media-usages&media={media}&source={source}"
        ))
        .with_cookies_from(&a)
        .await;
    usage_review.assert_ok();
    assert_eq!(usage_review.json()["items"].as_array().unwrap().len(), 4);
    let mut stale = reviewed_drafts[1].clone();
    stale["expected_head"] = selections[1]["expected_head"].clone();
    stale["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
    stale["title"] = json!("Newer concurrent title");
    editorial_action(&app, A, &a, "content-save", stale.clone())
        .await
        .assert_ok();
    let selected_control = format!("{CONTROL}?site=10000000-0000-4000-8000-000000000002");
    let lock = uuid::Uuid::new_v4().to_string();
    let locked = editorial_action(
        &app,
        &selected_control,
        &control,
        "content-lock",
        json!({"content_id":usage_ids[2],"lock_id":lock,"acquire":true}),
    )
    .await;
    locked.assert_ok();
    assert_eq!(locked.json()["status"], "acquired");
    let batch = json!({"media_id":media,"from_source":source,"to_source":replacement,"selections":selections});
    let updated = editorial_action(&app, A, &a, "media-update-usages", batch.clone()).await;
    updated.assert_ok();
    let updates = updated.json();
    assert_eq!(updates[0]["outcome"]["status"], "saved");
    assert_eq!(updates[1]["outcome"]["status"], "head_conflict");
    assert_eq!(updates[2]["outcome"]["status"], "locked");
    let known_failure=editorial_action(&app,A,&a,"media-update-usages",json!({"media_id":media,"from_source":source,"to_source":replacement,"selections":[{"content_id":usage_ids[0],"expected_head":uuid::Uuid::new_v4().to_string(),"operation_id":uuid::Uuid::new_v4().to_string()}]})).await;
    known_failure.assert_ok();
    assert_eq!(known_failure.json()[0]["status"], "failed");
    assert!(known_failure.json()[0]["outcome"].is_null());
    let saved_revision = updates[0]["outcome"]["receipt"]["revision_id"]
        .as_str()
        .unwrap();
    let saved_usage = app
        .get(format!(
            "{A}?action=content-revision&content={}&revision={saved_revision}",
            usage_ids[0]
        ))
        .with_cookies_from(&a)
        .await;
    saved_usage.assert_ok();
    let mut expected = reviewed_drafts[0]["document"].clone();
    expected["content"][1]["attrs"]["sourceRevision"] = json!(replacement);
    expected["content"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap()["content"][0]["attrs"]["sourceRevision"] = json!(replacement);
    expected["attrs"]["featuredImage"]["sourceRevision"] = json!(replacement);
    assert_eq!(saved_usage.json()["document"], expected);
    let replay = editorial_action(&app, A, &a, "media-update-usages", batch.clone()).await;
    replay.assert_ok();
    assert_eq!(replay.json()[0]["outcome"]["status"], "replayed");
    assert_eq!(
        replay.json()[0]["outcome"]["receipt"],
        updates[0]["outcome"]["receipt"]
    );
    let still_stale = app
        .get(format!(
            "{A}?action=content-revision&content={}",
            usage_ids[1]
        ))
        .with_cookies_from(&a)
        .await;
    assert_eq!(still_stale.json()["title"], "Newer concurrent title");
    assert_eq!(still_stale.json()["document"], stale["document"]);
    editorial_action(
        &app,
        &selected_control,
        &control,
        "content-lock",
        json!({"content_id":usage_ids[2],"lock_id":lock,"acquire":false}),
    )
    .await
    .assert_ok();
    assert_eq!(
        editorial_action(&app, A, &a, "media-update-usages", batch)
            .await
            .json()[2]["outcome"]["status"],
        "saved"
    );
    println!(
        "PASS: independent filename/identity, exact version history, same-site inode reuse, reviewed partial Media updates, lock/stale/replay and preserved unrelated document data"
    );
    let exact_old = page(&app, &format!("{A}?view=posts&content={id}"), Some(&a)).await;
    assert_eq!(
        props(&exact_old)["open_revision"]["document"],
        draft["document"]
    );
    assert_eq!(tree.active()?, Some(first));
    assert_eq!(
        std::fs::read_to_string(tree.artifact_path(first, "/fixture-publication", "html")?)?,
        html
    );
    if let Some(http) = &public_http {
        assert_eq!(http.request(&public_media, &[]).status, 200);
    }
    let review = app
        .get(format!("{A}?action=publication-review"))
        .with_cookies_from(&a)
        .await;
    review.assert_ok();
    assert_eq!(review.json()["pending_count"], 0);
    assert_eq!(review.json()["active_generation"], result["generation"]);
    println!(
        "PASS: exact Media source replacement, parent admission, replay, stale conflict, retained original and unchanged active publication"
    );

    // The original remains recoverable for malformed raster data and
    // a valid combined color signal whose narrow-range fallback is unqualified.
    let mut combined = Vec::new();
    {
        let mut info = png::Info::with_size(2, 1);
        info.color_type = png::ColorType::Rgba;
        info.icc_profile = Some(
            moxcms::ColorProfile::new_display_p3()
                .encode()
                .unwrap()
                .into(),
        );
        let mut encoder = png::Encoder::with_info(&mut combined, info).unwrap();
        encoder
            .add_text_chunk("Private".into(), "specialty fixture".into())
            .unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_chunk(png::chunk::cICP, &[12, 13, 0, 0])
            .unwrap();
        writer
            .write_image_data(&[12, 34, 56, 78, 90, 123, 145, 167])
            .unwrap();
        writer.finish().unwrap();
    }
    {
        let mut reader = png::Decoder::new(std::io::Cursor::new(&combined))
            .read_info()
            .unwrap();
        assert!(reader.info().icc_profile.is_some());
        assert_eq!(
            reader
                .info()
                .coding_independent_code_points
                .unwrap()
                .color_primaries,
            12
        );
        let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut decoded).unwrap();
        assert_eq!(decoded, [12, 34, 56, 78, 90, 123, 145, 167]);
        reader.finish().unwrap();
    }
    let mut supported = Vec::new();
    {
        let mut info = png::Info::with_size(2, 1);
        info.color_type = png::ColorType::Rgba;
        info.icc_profile = Some(
            moxcms::ColorProfile::new_display_p3()
                .encode()
                .unwrap()
                .into(),
        );
        let mut writer = png::Encoder::with_info(&mut supported, info)
            .unwrap()
            .write_header()
            .unwrap();
        writer
            .write_chunk(png::chunk::cICP, &[12, 13, 0, 1])
            .unwrap();
        writer
            .write_image_data(&[12, 34, 56, 78, 90, 123, 145, 167])
            .unwrap();
        writer.finish().unwrap();
    }
    let combined_asset = uuid::Uuid::new_v4().to_string();
    let combined_source = uuid::Uuid::new_v4().to_string();
    let accepted = app
        .post(format!("{A}?action=media-upload"))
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
        .with_cookies_from(&posts)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(supported.clone(), "combined-sdr.png"),
        )
        .form([
            ("media_id", combined_asset.as_str()),
            ("source_id", combined_source.as_str()),
        ])
        .await;
    accepted.assert_ok();
    assert_eq!(accepted.json()["width"], 2);
    assert!(accepted.json()["processing_error"].is_null());
    let retry = editorial_action(
        &app,
        A,
        &a,
        "media-prepare",
        json!({"media_id":combined_asset,"source_id":combined_source}),
    )
    .await;
    retry.assert_ok();
    assert_eq!(retry.json(), accepted.json());
    println!(
        "PASS: combined standard full-range SDR PNG admission and exact clean representation retry"
    );
    for (filename, broken) in [
        ("incomplete.png", png[..8].to_vec()),
        ("combined-colors.png", combined),
    ] {
        let broken_media = uuid::Uuid::new_v4().to_string();
        let broken_source = uuid::Uuid::new_v4().to_string();
        let failed = app
            .post(format!("{A}?action=media-upload"))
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
            .with_cookies_from(&posts)
            .attach(
                "file",
                laravel::http::client::Attachment::from_data(broken.clone(), filename),
            )
            .form([
                ("media_id", broken_media.as_str()),
                ("source_id", broken_source.as_str()),
            ])
            .await;
        failed.assert_ok();
        assert!(failed.json()["width"].is_null());
        assert_eq!(failed.json()["processing_error"], "media_processing_failed");
        let retried = editorial_action(
            &app,
            A,
            &a,
            "media-prepare",
            json!({"media_id":broken_media,"source_id":broken_source}),
        )
        .await;
        retried.assert_ok();
        assert_eq!(retried.json(), failed.json());
        let retained = fixture_media_a()
            .join("media/originals")
            .join(&broken_source);
        let files = std::fs::read_dir(retained)?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(files.len(), 1);
        assert_eq!(std::fs::read(files[0].path())?, broken);
    }
    println!(
        "PASS: malformed and specialty combined ICC/CICP clean preparation failures retain exact private originals and retry outcomes"
    );
    let same = editorial_action(&app, A, &a, "publication-apply", intent).await;
    same.assert_ok();
    assert_eq!(same.json(), result);
    let mut edit = draft;
    edit["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
    edit["expected_head"] = json!(revision);
    const CORRECTED: &str =
        "/fixture-corrected/%D9%85%D8%AA%D9%86%20%D9%81%D8%A7%D8%B1%D8%B3%DB%8C";
    edit["route"] = json!("/fixture-corrected/متن فارسی");
    edit["title"] = json!("Corrected");
    edit["document"]["content"][1]["attrs"]["sourceRevision"] = json!(replacement);
    edit["document"]["attrs"]["featuredImage"]["sourceRevision"] = json!(replacement);

    let saved = editorial_action(&app, A, &a, "content-save", edit).await;
    saved.assert_ok();
    let rev = saved.json()["receipt"]["revision_id"].clone();
    let overview = page(&app, &format!("{A}?view=overview"), Some(&a)).await;
    let overview = &props(&overview)["overview"];
    let recent = overview["content"]["recent"].as_array().unwrap();
    assert_eq!(recent[0]["id"], id);
    assert_eq!(recent[0]["head_revision"], rev);
    assert_eq!(recent[0]["active_revision"], revision);
    assert_eq!(overview["publication"]["pending_count"], 0);

    let select=editorial_action(&app,A,&a,"publication-select",json!({"content_id":id,"revision_id":rev,"expected_intent":"1","expected_generation":result["generation"]})).await;
    select.assert_ok();
    let next_request=with_review_dependencies(&app,A,&a,json!({"operation_id":uuid::Uuid::new_v4().to_string(),"expected_intent":"2","expected_generation":result["generation"]})).await;
    let next = editorial_action(&app, A, &a, "publication-apply", next_request).await;
    next.assert_ok();
    let second = tree.active()?.unwrap();
    assert_ne!(first, second);
    assert_eq!(
        tree.retained_artifact(second, "/fixture-publication")?,
        app::publication::tree::RetainedArtifact::Redirect(format!(
            "https://a.example.test{CORRECTED}"
        ))
    );
    assert!(
        std::fs::read_to_string(tree.artifact_path(second, CORRECTED, "html")?)?
            .contains("Corrected")
    );
    let corrected_html = std::fs::read_to_string(tree.artifact_path(second, CORRECTED, "html")?)?;
    let new_media = url::Url::parse(
        corrected_html
            .split("src=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap(),
    )
    .unwrap()
    .path()
    .to_owned();
    assert_ne!(new_media, public_media);
    assert!(
        tree.retained_artifact(second, &public_media)?
            == app::publication::tree::RetainedArtifact::Gone
    );
    assert!(tree.artifact_path(second, &new_media, "png")?.is_file());
    if let Some(http) = &public_http {
        assert_eq!(http.request(&public_media, &[]).status, 410);
        assert_eq!(http.request(&new_media, &[]).status, 200);
        let redirect = http.request(
            "/fixture-publication",
            &[
                "--header",
                "If-Modified-Since: Sat, 01 Jan 2100 00:00:00 GMT",
            ],
        );
        assert_eq!(redirect.status, 308);
        assert_eq!(
            redirect.header("location"),
            Some(format!("https://a.example.test{CORRECTED}").as_str())
        );
        discovery_http::moved(http, CORRECTED);
        let served = http.request(CORRECTED, &[]);
        assert_eq!(served.status, 200);
        assert!(
            String::from_utf8(served.body)
                .unwrap()
                .contains("Corrected")
        );
    }
    let select=editorial_action(&app,A,&a,"publication-select",json!({"content_id":id,"revision_id":null,"expected_intent":"2","expected_generation":next.json()["generation"]})).await;
    select.assert_ok();
    let withdrawal_request=with_review_dependencies(&app,A,&a,json!({"operation_id":uuid::Uuid::new_v4().to_string(),"expected_intent":"3","expected_generation":next.json()["generation"]})).await;
    let withdrawn =
        editorial_action(&app, A, &a, "publication-apply", withdrawal_request.clone()).await;
    withdrawn.assert_ok();
    let third = tree.active()?.unwrap();
    let site_a = uuid::Uuid::parse_str(&std::env::var("SITE_A").unwrap()).unwrap();
    assert!(
        tree.retained_artifact(third, CORRECTED)? == app::publication::tree::RetainedArtifact::Gone
    );
    assert!(
        tree.retained_artifact(third, "/fixture-publication")?
            == app::publication::tree::RetainedArtifact::Gone
    );
    if let Some(http) = public_http {
        assert_eq!(http.request(CORRECTED, &[]).status, 410);
        assert_eq!(http.request("/fixture-publication", &[]).status, 410);
        assert_eq!(http.request(&public_media, &[]).status, 410);
        assert_eq!(http.request(&new_media, &[]).status, 410);
        let busy = app
            .scope(async || app::publication::maintenance::reclaim(site_a).await)
            .await;
        assert!(busy.unwrap_err().to_string().contains("reader lease"));
        assert!(root.join("objects-v3").join(first.to_string()).is_dir());
        drop(http);
        let restarted = publication_http::PublicHttp::start(&root).unwrap();
        discovery_http::withdrawn(&restarted);
        assert_eq!(restarted.request(CORRECTED, &[]).status, 410);
        assert_eq!(restarted.request("/sitemap.xml", &[]).status, 200);
        assert_eq!(restarted.request("/missing", &[]).status, 404);
        println!(
            "PASS: actual Nginx+njs native HTTP, Unicode, MIME, HEAD/Range, correction, withdrawal and restart without public CMS HTTP"
        );
    }
    // Recreate the durable pre-activation checkpoint of a no-op generation.
    // A newly authenticated session must recover the exact actor-bound
    // request, not invent a new operation or replace the selected root.
    let previous = withdrawn.json()["generation"].as_str().unwrap().to_owned();
    let old_op = withdrawn.json()["operation_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (generation, op) =
        publication_recovery::prepared_noop(&app, site_a, third, &previous, 3, &old_op).await?;
    let fresh = login(&app, A, "owner", "synthetic-local-a-password", "local").await;
    let review = app
        .get(format!("{A}?action=publication-review"))
        .with_cookies_from(&fresh)
        .await;
    review.assert_ok();
    let exact = review.json()["resume_operation"].clone();
    assert_eq!(
        exact,
        json!({"operation_id":op,"expected_intent":"3","expected_generation":previous,"expected_dependencies":withdrawal_request["expected_dependencies"]})
    );
    let different_actor = app
        .get(format!("{CONTROL}?site={site_a}&action=publication-review"))
        .with_cookies_from(&control)
        .await;
    different_actor.assert_ok();
    assert_eq!(different_actor.json()["prepared_operation"], op);
    assert!(different_actor.json()["resume_operation"].is_null());
    // A stage interrupted before SQL registration must not survive reclamation.
    let unrecorded = tree.stage(
        Some(third),
        std::collections::BTreeMap::from([(
            "/unrecorded-stage".to_string(),
            app::publication::tree::Artifact::Html(b"unrecorded".to_vec()),
        )]),
    )?;
    let reclaimed = app
        .scope(async || app::publication::maintenance::reclaim(site_a).await)
        .await?;
    assert!(reclaimed.retained_nodes > 0);
    assert!(reclaimed.removed_nodes > 0);
    assert_eq!(tree.active()?, Some(third));
    for dead in [first, second, unrecorded.root] {
        assert!(!root.join("objects-v3").join(dead.to_string()).exists());
    }
    let repeated = app
        .scope(async || app::publication::maintenance::reclaim(site_a).await)
        .await?;
    assert_eq!(repeated.removed_nodes, 0);
    if let Some(http) = publication_http::PublicHttp::start(&root) {
        assert_eq!(http.request(CORRECTED, &[]).status, 410);
        assert_eq!(http.request("/sitemap.xml", &[]).status, 200);
    }
    println!(
        "PASS: reader-safe graph reclamation, interrupted unrecorded stage, prepared root and idempotent maintenance"
    );
    // An old terminal receipt is independent of the pending operation.
    let old_retry = editorial_action(
        &app,
        A,
        &fresh,
        "publication-apply",
        withdrawal_request.clone(),
    )
    .await;
    old_retry.assert_ok();
    assert_eq!(old_retry.json(), withdrawn.json());
    let resumed = editorial_action(&app, A, &fresh, "publication-apply", exact.clone()).await;
    resumed.assert_ok();
    assert_eq!(resumed.json()["state"], "confirmed");
    assert_eq!(resumed.json()["generation"], generation);
    assert_eq!(tree.active()?, Some(third));
    let replay = editorial_action(&app, A, &fresh, "publication-apply", exact).await;
    replay.assert_ok();
    assert_eq!(replay.json(), resumed.json());
    println!(
        "PASS: exact prepared operation recovery after new session, actor separation, terminal receipts and no-op root reuse"
    );
    // An unreceived request with a superseded review has a known no-effect
    // outcome, distinct from a prepared generation or an unknown failure.
    let stale = json!({"operation_id":uuid::Uuid::new_v4().to_string(),"expected_intent":"3","expected_generation":previous,"expected_dependencies":review.json()["dependency_digest"]});
    let rejected = editorial_action(&app, A, &fresh, "publication-apply", stale.clone()).await;
    rejected.assert_ok();
    assert_eq!(rejected.json()["state"], "not_started");
    assert!(rejected.json()["generation"].is_null());
    assert_eq!(tree.active()?, Some(third));
    let mut changed = stale.clone();
    changed["expected_generation"] = json!(generation);
    editorial_action(&app, A, &fresh, "publication-apply", changed)
        .await
        .assert_status(409);
    editorial_action(
        &app,
        &format!("{CONTROL}?site={site_a}"),
        &control,
        "publication-apply",
        stale.clone(),
    )
    .await
    .assert_status(409);
    app.scope(async || app::publication::maintenance::reclaim(site_a).await)
        .await?;
    let rejected_replay = editorial_action(&app, A, &fresh, "publication-apply", stale).await;
    rejected_replay.assert_ok();
    assert_eq!(rejected_replay.json(), rejected.json());
    println!(
        "PASS: terminal no-effect stale review receipt, exact replay, changed-request and actor conflict, reclamation independence"
    );
    // Normal authoring cannot reassign a retained Gone route or publish
    // into the deeper public binding of the other owned fixture site.
    for route in ["/fixture-publication", "/news/nested-owner"] {
        let review = app
            .get(format!("{A}?action=publication-review"))
            .with_cookies_from(&fresh)
            .await;
        review.assert_ok();
        let review = review.json();
        let content = uuid::Uuid::new_v4().to_string();
        let saved = editorial_action(&app,A,&fresh,"content-save",json!({
            "operation_id":uuid::Uuid::new_v4().to_string(),"content_id":content,
            "expected_head":null,"kind":"post","schema_version":1,
            "title":"Conflicting editorial route","description":"","route":route,
            "language":"en","direction":"ltr",
            "document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Synthetic route ownership fixture"}]}]}
        })).await;
        saved.assert_ok();
        let selected = editorial_action(&app,A,&fresh,"publication-select",json!({
            "content_id":content,"revision_id":saved.json()["receipt"]["revision_id"],
            "expected_intent":review["intent_version"],"expected_generation":review["active_generation"]
        })).await;
        selected.assert_ok();
        editorial_action(&app,A,&fresh,"publication-apply",json!({
            "operation_id":uuid::Uuid::new_v4().to_string(),"expected_intent":selected.json()["intent_version"],
            "expected_generation":review["active_generation"],"expected_dependencies":review["dependency_digest"]
        })).await.assert_status(409);
        assert_eq!(tree.active()?, Some(third));
        let after = app
            .get(format!("{A}?action=publication-review"))
            .with_cookies_from(&fresh)
            .await;
        after.assert_ok();
        assert_eq!(
            after.json()["active_generation"],
            review["active_generation"]
        );
        assert!(after.json()["prepared_operation"].is_null());
        let cleared = editorial_action(&app,A,&fresh,"publication-select",json!({
            "content_id":content,"revision_id":null,"expected_intent":after.json()["intent_version"],
            "expected_generation":after.json()["active_generation"]
        })).await;
        cleared.assert_ok();
    }
    println!(
        "PASS: retained route ownership and deeper site binding conflicts preserve the active generation"
    );
    // Separate the large nested integration futures from this test frame.
    Box::pin(publication_recovery::run(
        &app,
        &fresh,
        &control,
        site_a,
        &tree,
        (id, revision),
        &old_op,
    ))
    .await?;

    Box::pin(public_settings::root(&app, &fresh, &tree, id, revision)).await?;
    let status = page(&app, &format!("{A}?view=operations"), Some(&fresh)).await;
    let status = props(&status)["operations"].clone();
    assert_eq!(status["publication_state"], "confirmed");
    let publication = page(&app, &format!("{A}?view=publication"), Some(&fresh)).await;
    assert_eq!(
        status["active_generation"],
        props(&publication)["publication_review"]["active_generation"]
    );

    println!(
        "PASS: native editorial, exact receipt and conflicts, private Media/preview, site ownership, explicit publication, coherent correction and withdrawal"
    );
    Ok(())
}

/// Use the second owned site and the actual editorial/publication handlers.
/// A local title correction must not rewrite other numbered pages or home;
/// a membership change must coherently reflow the affected month.
#[laravel::test]
#[ignore = "requires disposable PostgreSQL and built UI from scripts/check-postgres.sh"]
async fn postgres_archive_dependencies() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    use std::time::Instant;

    let app = application();
    let b = login(&app, B, "owner", "synthetic-local-b-password", "local").await;
    app.get(format!("{B}?action=publication-review"))
        .with_cookies_from(&b)
        .await
        .assert_status(403);
    let admin = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    let target = format!("{CONTROL}?site={SITE_B}");
    let site = uuid::Uuid::parse_str(SITE_B).unwrap();
    let root = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("publication-b");
    let tree = app::publication::tree::Tree::new(root.clone())?;
    assert!(tree.active()?.is_none());
    // Exercise exact counter transport above JavaScript's safe-integer range.
    app.scope(async || {
        let conn = fixture_connection(app::config::topology::Scope::Site(site))?;
        conn.query("UPDATE publication_state SET intent_version=9007199254740993")
            .statement()
            .await?;
        Ok::<(), laravel::Error>(())
    })
    .await?;
    let mut intent = json!("9007199254740993");
    let mut generation = Value::Null;
    let mut drafts = Vec::new();
    let start = Instant::now();
    for n in 1..=41 {
        let id = format!("{n:02x}000000-0000-4000-8000-000000000001");
        let draft = json!({"operation_id":uuid::Uuid::new_v4().to_string(),"content_id":id,"expected_head":null,
            "kind":"post","schema_version":1,"title":format!("Archive fixture {n:02}"),
            "description":format!("Description {n:02}"),"route":format!("/archive-fixture-{n:02}"),
            "language":"en","direction":"ltr","document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":format!("Body {n:02}")}]}]}});
        let saved = editorial_action(&app, &target, &admin, "content-save", draft.clone()).await;
        saved.assert_ok();
        let revision = saved.json()["receipt"]["revision_id"].clone();
        let selection=editorial_action(&app,&target,&admin,"publication-select",json!({"content_id":id,"revision_id":revision,"expected_intent":intent,"expected_generation":generation})).await;
        selection.assert_ok();
        intent = selection.json()["intent_version"].clone();
        drafts.push((draft, revision));
    }
    assert_eq!(intent, "9007199254741034");
    println!(
        "Archive fixture: 41 actual draft saves and intent selections in {} ms",
        start.elapsed().as_millis()
    );
    let apply = |intent: Value, generation: Value| json!({"operation_id":uuid::Uuid::new_v4().to_string(),"expected_intent":intent,"expected_generation":generation});
    let request =
        with_review_dependencies(&app, &target, &admin, apply(intent.clone(), generation)).await;
    let start = Instant::now();
    let first = editorial_action(&app, &target, &admin, "publication-apply", request).await;
    first.assert_ok();
    generation = first.json()["generation"].clone();
    let initial = tree.active()?.unwrap();
    let month = app
        .scope(async || {
            let conn = fixture_connection(app::config::topology::Scope::Site(site))?;
            conn.query("SELECT bucket FROM publication_collections WHERE kind='archive'")
                .scalar::<String>()
                .await
        })
        .await?
        .expect("archive month");
    let archive = |n| format!("/news/_achrix/archives/{month}/{n}");
    let html = |root, path: &str| -> Result<String> {
        Ok(std::fs::read_to_string(
            tree.artifact_path(root, path, "html")?,
        )?)
    };
    let inode = |root, path: &str| -> Result<u64> {
        Ok(std::fs::metadata(tree.artifact_path(root, path, "html")?)?.ino())
    };
    let page1 = html(initial, &archive(1))?;
    let page2 = html(initial, &archive(2))?;
    let page3 = html(initial, &archive(3))?;
    assert!(
        page1.contains("Archive fixture 41")
            && page1.contains("Archive fixture 22")
            && !page1.contains("Archive fixture 21")
    );
    assert!(
        page2.contains("Archive fixture 21")
            && page2.contains("Archive fixture 02")
            && !page2.contains("Archive fixture 01")
    );
    assert!(page3.contains("Archive fixture 01") && !page3.contains("Archive fixture 02"));
    assert!(page1.contains("Next page") && !page1.contains("Previous page"));
    assert!(page3.contains("Previous page") && !page3.contains("Next page"));
    assert!(html(initial, "/news/")?.contains(&archive(1)));
    let collection_map = "/news/_achrix/sitemaps/collections/1.xml";
    let collection_xml = |root| -> Result<String> {
        Ok(std::fs::read_to_string(tree.artifact_path(
            root,
            collection_map,
            "xml",
        )?)?)
    };
    let map = collection_xml(initial)?;
    assert!(map.contains("<loc>https://a.example.test/news/</loc>"));
    for number in 1..=3 {
        assert!(map.contains(&format!(
            "<loc>https://a.example.test{}</loc>",
            archive(number)
        )));
    }
    assert!(!map.contains("<lastmod>"));
    let map_inode = std::fs::metadata(tree.artifact_path(initial, collection_map, "xml")?)?.ino();

    println!(
        "Archive fixture: first 41-post publication and 3 archive pages in {} ms",
        start.elapsed().as_millis()
    );
    let public = publication_http::PublicHttp::start(&root);
    if let Some(http) = &public {
        assert_eq!(http.request(&archive(1), &[]).body, page1.as_bytes());
        assert_eq!(http.request(&archive(3), &[]).status, 200);
    }
    let (draft, revision) = &drafts[0];
    let mut correction = draft.clone();
    correction["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
    correction["expected_head"] = revision.clone();
    correction["title"] = json!("Corrected archived post");
    let saved = editorial_action(&app, &target, &admin, "content-save", correction.clone()).await;
    saved.assert_ok();
    let corrected_revision = saved.json()["receipt"]["revision_id"].clone();
    let selection=editorial_action(&app,&target,&admin,"publication-select",json!({"content_id":draft["content_id"],"revision_id":corrected_revision,"expected_intent":intent,"expected_generation":generation})).await;
    selection.assert_ok();
    intent = selection.json()["intent_version"].clone();
    let request =
        with_review_dependencies(&app, &target, &admin, apply(intent.clone(), generation)).await;
    let start = Instant::now();
    let corrected = editorial_action(&app, &target, &admin, "publication-apply", request).await;
    corrected.assert_ok();
    generation = corrected.json()["generation"].clone();
    let second = tree.active()?.unwrap();
    assert_eq!(inode(initial, "/news/")?, inode(second, "/news/")?);
    for n in [1, 2] {
        assert_eq!(inode(initial, &archive(n))?, inode(second, &archive(n))?);
    }
    assert_ne!(inode(initial, &archive(3))?, inode(second, &archive(3))?);
    assert!(html(second, &archive(3))?.contains("Corrected archived post"));
    assert_eq!(
        std::fs::metadata(tree.artifact_path(second, collection_map, "xml")?)?.ino(),
        map_inode
    );

    println!(
        "Archive fixture: non-home post correction, only page 3 changed, in {} ms",
        start.elapsed().as_millis()
    );
    // A body-only edit does not affect collection presentation.
    correction["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
    correction["expected_head"] = corrected_revision;
    correction["document"]["content"][0]["content"][0]["text"] = json!("Body-only correction");
    let saved = editorial_action(&app, &target, &admin, "content-save", correction).await;
    saved.assert_ok();
    let selection=editorial_action(&app,&target,&admin,"publication-select",json!({"content_id":draft["content_id"],"revision_id":saved.json()["receipt"]["revision_id"],"expected_intent":intent,"expected_generation":generation})).await;
    selection.assert_ok();
    intent = selection.json()["intent_version"].clone();
    let request =
        with_review_dependencies(&app, &target, &admin, apply(intent.clone(), generation)).await;
    let body_edit = editorial_action(&app, &target, &admin, "publication-apply", request).await;
    body_edit.assert_ok();
    generation = body_edit.json()["generation"].clone();
    let third = tree.active()?.unwrap();
    assert_ne!(
        inode(second, "/news/archive-fixture-01")?,
        inode(third, "/news/archive-fixture-01")?
    );
    assert_eq!(inode(second, "/news/")?, inode(third, "/news/")?);
    for n in [1, 2, 3] {
        assert_eq!(inode(second, &archive(n))?, inode(third, &archive(n))?);
    }
    // Withdrawing the first member changes both remaining pages, and the
    // now-empty final archive page becomes Gone rather than stale HTML.
    let selection=editorial_action(&app,&target,&admin,"publication-select",json!({"content_id":drafts[40].0["content_id"],"revision_id":null,"expected_intent":intent,"expected_generation":generation})).await;
    selection.assert_ok();
    intent = selection.json()["intent_version"].clone();
    let request = with_review_dependencies(&app, &target, &admin, apply(intent, generation)).await;
    let start = Instant::now();
    let withdrawn = editorial_action(&app, &target, &admin, "publication-apply", request).await;
    withdrawn.assert_ok();
    let fourth = tree.active()?.unwrap();
    assert!(html(fourth, &archive(1))?.contains("Archive fixture 21"));
    assert!(html(fourth, &archive(2))?.contains("Corrected archived post"));
    assert!(!html(fourth, &archive(2))?.contains("Next page"));
    assert!(
        tree.retained_artifact(fourth, &archive(3))?
            == app::publication::tree::RetainedArtifact::Gone
    );
    let map = collection_xml(fourth)?;
    assert!(map.contains(&archive(1)) && map.contains(&archive(2)) && !map.contains(&archive(3)));

    if let Some(http) = &public {
        assert_eq!(http.request(&archive(3), &[]).status, 410);
        assert_eq!(http.request(&archive(2), &[]).status, 200);
        assert_eq!(http.request("/news/archive-fixture-41", &[]).status, 410);
    }
    let membership=app.scope(async || {
        let conn=fixture_connection(app::config::topology::Scope::Site(site))?;
        #[derive(db::FromRow)]
        struct Count { page:i32, count:i64 }
        let rows:Vec<Count>=conn.query("SELECT archive_page AS page,count(*) AS count FROM publication_content WHERE active_revision IS NOT NULL GROUP BY archive_page ORDER BY archive_page").select_as().await?;
        Ok::<_,laravel::Error>(rows.into_iter().map(|r|(r.page,r.count)).collect::<Vec<_>>())
    }).await?;
    assert_eq!(membership, vec![(1, 20), (2, 20)]);
    public_settings::nested(&app, &admin, &target, &tree, &archive(1)).await?;
    // Use the retained 40-post indexed archive, not a second corpus or
    // synthetic rows. Reserve a separate host only for this fixture.
    app.scope(async || {
        let control=db::connection("control")?;
        control.query("UPDATE sites SET public_origin='https://b.example.test' WHERE id='10000000-0000-4000-8000-000000000003'").statement().await?;
        let config=laravel::config();
        let public=app::sites::binding::Binding::parse("https://b.example.test/news")?;
        let management=app::sites::binding::Binding::parse(B)?;
        let preview=app::sites::binding::Binding::parse("https://preview-b.example.test/")?;
        app::sites::catalog::register(config.section::<Topology>(),SITE_B,&public,&management,Some(&preview)).await
    }).await?;
    let drifted = page(&app, &format!("{target}&view=overview"), Some(&admin)).await;
    assert_eq!(
        props(&drifted)["overview"]["publication"]["status"],
        "unknown"
    );
    let operations = page(&app, &format!("{target}&view=operations"), Some(&admin)).await;
    assert_eq!(
        props(&operations)["operations"]["publication_state"],
        "unknown"
    );
    let mut theme = app::themes::model::Theme::builtin();
    theme.settings.insert(
        "page_template.wide".into(),
        app::themes::model::Setting::Text("Wide".into()),
    );
    theme.sources.body=r#"{% if page.kind == "post" %}<main>{{ article.date }}<section>{{ article.title }}{{ article.featured }}{{ article.byline }}</section>{{ article.content }}</main>{% else %}{{ body }}{% endif %}"#.into();
    theme.sources.header.push_str(r#"{% for entry in entries %}<span data-entry="{{ entry.revision_id }}">{{ entry.modified_at }}</span>{% endfor %}"#);
    let theme_id = uuid::Uuid::new_v4();
    let theme_revision = uuid::Uuid::new_v4();
    editorial_action(&app,&target,&admin,"theme-save",json!({"theme_id":theme_id,"revision_id":theme_revision,"expected_head":null,"source":theme})).await.assert_ok();
    let current_review = async || {
        let response = app
            .get(format!("{target}&action=publication-review"))
            .with_cookies_from(&admin)
            .await;
        response.assert_ok();
        response.json()
    };
    let apply_current = async || {
        let r = current_review().await;
        editorial_action(&app,&target,&admin,"publication-apply",json!({"operation_id":uuid::Uuid::new_v4(),"expected_intent":r["intent_version"],"expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]})).await.assert_ok();
    };
    let r = current_review().await;
    editorial_action(&app,&target,&admin,"theme-select",json!({"revision_id":theme_revision,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    apply_current().await;
    let themed = tree.active()?.unwrap();
    let new_page = page(&app, &format!("{target}&view=pages&new=1"), Some(&admin)).await;
    assert_eq!(props(&new_page)["page_templates"], json!({"wide":"Wide"}));
    assert!(html(themed, "/news/archive-fixture-01")?.contains("data-achrix-part=\"title\""));
    let observed = page(&app, &format!("{target}&view=overview"), Some(&admin)).await;
    assert_eq!(
        props(&observed)["overview"]["publication"]["status"],
        "confirmed"
    );
    let (draft, old_rev) = &drafts[39];
    assert!(html(themed, "/news/")?.contains(old_rev.as_str().unwrap()));
    assert!(html(themed, &archive(1))?.contains(old_rev.as_str().unwrap()));
    let mut correction = draft.clone();
    correction["operation_id"] = json!(uuid::Uuid::new_v4());
    correction["expected_head"] = old_rev.clone();
    correction["document"]["content"][0]["content"][0]["text"] =
        json!("Custom Theme body-only correction");
    let saved = editorial_action(&app, &target, &admin, "content-save", correction).await;
    saved.assert_ok();
    let new_rev = saved.json()["receipt"]["revision_id"].clone();
    let r = current_review().await;
    editorial_action(&app,&target,&admin,"publication-select",json!({"content_id":draft["content_id"],"revision_id":new_rev,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    apply_current().await;
    let updated = tree.active()?.unwrap();
    for path in ["/news/".to_owned(), archive(1)] {
        let body = html(updated, &path)?;
        assert!(
            body.contains(new_rev.as_str().unwrap()) && !body.contains(old_rev.as_str().unwrap()),
            "current custom projection {path}"
        );
        assert_ne!(inode(themed, &path)?, inode(updated, &path)?);
    }
    assert_eq!(inode(themed, &archive(2))?, inode(updated, &archive(2))?);
    verify_renderer_refresh(&app, &admin, true).await?;
    let r = current_review().await;
    editorial_action(&app,&target,&admin,"theme-select",json!({"revision_id":null,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    app.scope(async || {
        db::connection("control")?.query("UPDATE sites SET preview_origin=NULL,public_origin='https://a.example.test' WHERE id='10000000-0000-4000-8000-000000000003'").statement().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    apply_current().await;
    println!(
        "PASS R1: actual custom entry-revision projection updates home and affected indexed archive page, unchanged page inode retained; built-in body-only path remains selective"
    );

    println!(
        "PASS: actual nested-site archive pagination, immutable unaffected files, body-only edit, indexed page membership, reflow/Gone and exact bigint transport; withdrawal in {} ms",
        start.elapsed().as_millis()
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires the preceding build stopped after the selective archive update in the same disposable fixture"]
async fn postgres_renderer_transition() -> Result<()> {
    let app = application();
    let admin = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    verify_renderer_refresh(&app, &admin, false).await
}

async fn verify_renderer_refresh(
    app: &Application,
    admin: &TestResponse,
    force_stale: bool,
) -> Result<()> {
    let target = format!("{CONTROL}?site={SITE_B}");
    let site = uuid::Uuid::parse_str(SITE_B).unwrap();
    let root = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("publication-b");
    let tree = app::publication::tree::Tree::new(root.clone())?;
    // Force only the saved renderer identity stale on this disposable pool.
    // Compare actual route records, bodies and compressed variants, including
    // Gone and policy metadata, rather than just comparing visible markup.
    fn files(
        dir: &std::path::Path,
        depth: u8,
    ) -> Result<std::collections::BTreeMap<PathBuf, Vec<u8>>> {
        let mut out = std::collections::BTreeMap::new();
        for item in std::fs::read_dir(dir)? {
            let item = item?;
            if depth == 0 {
                assert!(item.file_type()?.is_file());
                out.insert(item.file_name().into(), std::fs::read(item.path())?);
            } else {
                assert!(item.file_type()?.is_symlink());
                for (key, data) in files(&item.path(), depth - 1)? {
                    out.insert(PathBuf::from(item.file_name()).join(key), data);
                }
            }
        }
        Ok(out)
    }
    let snapshot = || {
        files(
            &root
                .join("objects-v3")
                .join(tree.active()?.unwrap().to_string()),
            2,
        )
    };
    let incremental = snapshot()?;
    assert!(!incremental.is_empty());
    if force_stale {
        app.scope(async || {
        fixture_connection(app::config::topology::Scope::Site(site))?
          .query("UPDATE publication_generations SET renderer_digest=repeat('0',64) WHERE id=(SELECT active_generation FROM publication_state)")
          .statement().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    }
    let current_review = async || {
        let response = app
            .get(format!("{target}&action=publication-review"))
            .with_cookies_from(admin)
            .await;
        response.assert_ok();
        response.json()
    };
    let stale = current_review().await;
    assert_eq!(stale["renderer_pending"], true);
    assert_eq!(stale["affected_articles"], 40);
    let applied=editorial_action(app,&target,admin,"publication-apply",json!({"operation_id":uuid::Uuid::new_v4(),"expected_intent":stale["intent_version"],"expected_generation":stale["active_generation"],"expected_dependencies":stale["dependency_digest"]})).await;
    applied.assert_ok();
    assert_eq!(applied.json()["state"], "confirmed");
    let full = snapshot()?;
    assert_eq!(
        incremental.keys().collect::<Vec<_>>(),
        full.keys().collect::<Vec<_>>()
    );
    for (name, data) in &full {
        assert!(
            incremental[name] == *data,
            "projection bytes changed for {name:?}"
        );
    }
    assert_eq!(current_review().await["renderer_pending"], false);
    println!(
        "PASS: {} identical incremental and renderer-refresh files",
        full.len()
    );
    Ok(())
}

#[path = "support/publication_growth.rs"]
mod publication_growth;

#[laravel::test]
#[ignore = "requires disposable PostgreSQL and the preceding archive fixture"]
async fn postgres_publication_growth() -> Result<()> {
    publication_growth::run().await
}

#[laravel::test]
#[ignore = "requires disposable PostgreSQL and built UI from scripts/check-postgres.sh"]
async fn postgres_themes() -> Result<()> {
    themes::run(&application()).await
}

#[laravel::test]
#[ignore = "requires the populated disposable source before capture"]
async fn postgres_transfer_source() -> Result<()> {
    use app::themes::model::Theme;
    use uuid::Uuid;
    let app = application();
    let signed = login(&app, A, "owner", "synthetic-local-a-password", "local").await;
    use base64::{Engine, engine::general_purpose::STANDARD};
    let control = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    assert_eq!(save_picture(&app, &control, "21").await, "21");
    let shared = login(
        &app,
        A,
        "web-fixture-shared",
        "synthetic UI shared password",
        "shared",
    )
    .await;
    assert_eq!(save_picture(&app, &shared, "17").await, "17");
    let photo = save_picture(&app, &signed, &STANDARD.encode(vec![91u8; 128 * 128 * 3])).await;
    assert!(photo.starts_with("data:image/jpeg;base64,"));
    let fixture = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap());
    let root = fixture.join("a/avatars");
    let shared_id = props(&shared)["actor"]["id"].as_str().unwrap().to_owned();
    // Keep the expected identity outside the portable tree. Several shared accounts exist.
    std::fs::write(fixture.join("expected-shared-id"), &shared_id)?;
    assert_eq!(std::fs::read_to_string(root.join("1"))?, photo);
    let accounts_page = page(&app, &format!("{A}?view=accounts"), Some(&signed)).await;
    let accounts_props = props(&accounts_page);
    let icons = accounts_props["account_avatars"]
        .as_object()
        .expect("account icons");
    assert!(icons.values().any(|icon| icon == &photo));
    println!(
        "Account listing: icons={} icons_bytes={} props_bytes={} jpeg_uri_bytes={}",
        icons.len(),
        serde_json::to_vec(icons)?.len(),
        serde_json::to_vec(&accounts_props)?.len(),
        photo.len()
    );
    assert_eq!(std::fs::read_to_string(root.join(&shared_id))?, "17");
    assert_eq!(
        props(&page(&app, CONTROL, Some(&control)).await)["avatar"],
        "21"
    );
    let settings = page(
        &app,
        props(&signed)["navigation"]["settings"].as_str().unwrap(),
        Some(&signed),
    )
    .await;
    let saved = action(
        &app,
        props(&settings)["navigation"]["save_settings"]
            .as_str()
            .unwrap(),
        &settings,
        json!({"minutes":480,"inherit":false}),
    )
    .await;
    assert_eq!(props(&saved)["policy"]["override_minutes"], 480);
    let review = || async {
        let r = app
            .get(format!("{A}?action=publication-review"))
            .with_cookies_from(&signed)
            .await;
        r.assert_ok();
        r.json()
    };
    #[derive(db::FromRow)]
    struct FixtureMedia {
        media_id: String,
        source_id: String,
    }
    let media = app.scope(async || {
        let c = fixture_connection(app::config::topology::Scope::parse("site:10000000-0000-4000-8000-000000000002")?)?;
        c.query("SELECT s.media_id::text AS media_id,s.id::text AS source_id FROM media_sources s JOIN media_representations r ON r.source_id=s.id ORDER BY s.id LIMIT 1").select_one_as::<FixtureMedia>().await
    }).await?.expect("source fixture has prepared Media");
    let term = Uuid::new_v4();
    let mut head = Value::Null;
    for slug in ["transfer-prior", "transfer-current"] {
        let saved=editorial_action(&app,A,&signed,"taxonomy/taxonomy_save",json!({
            "operation_id":Uuid::new_v4(),"term_id":term,"expected_head":head,"kind":"category",
            "slug":slug,"name":"Retained taxonomy","image_id":media.media_id,"image_revision":media.source_id
        })).await;
        saved.assert_ok();
        head = saved.json()["revision_id"].clone();
        let decision = editorial_action(
            &app,
            A,
            &signed,
            "taxonomy/taxonomy_publish_review",
            json!({}),
        )
        .await;
        decision.assert_ok();
        let reviewed = decision.json();
        let activated=editorial_action(&app,A,&signed,"taxonomy/taxonomy_publish",json!({
            "operation_id":Uuid::new_v4(),"conditions":reviewed["conditions"],"taxonomy_digest":reviewed["taxonomy_digest"]
        })).await;
        activated.assert_ok();
        assert_eq!(activated.json()["state"], "confirmed");
    }
    let id = Uuid::new_v4();
    let mut draft = json!({"operation_id":Uuid::new_v4(),"content_id":id,"expected_head":null,
    "terms":[{"term_id":term,"is_primary":true}],
    "kind":"post","schema_version":1,"title":"Transfer active article",
    "description":"Retained transfer projection","route":"/transfer-old",
    "language":"en","direction":"ltr","document":{"type":"doc","content":[
      {"type":"paragraph","content":[{"type":"text","text":"Transfer active body ".repeat(128)}]},
      {"type":"mediaReference","attrs":{"mediaId":media.media_id,"sourceRevision":media.source_id,"alt":"Retained Media"}}
    ]}});
    let mut saved = editorial_action(&app, A, &signed, "content-save", draft.clone()).await;
    saved.assert_ok();
    let mut revision = saved.json()["receipt"]["revision_id"].clone();
    let select = async |content: Value, rev: Value| {
        let r = review().await;
        editorial_action(&app,A,&signed,"publication-select",json!({"content_id":content,"revision_id":rev,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    };
    select(json!(id), revision.clone()).await;
    let apply = || async {
        let r = review().await;
        let result=editorial_action(&app,A,&signed,"publication-apply",json!({"operation_id":Uuid::new_v4(),"expected_intent":r["intent_version"],"expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]})).await;
        result.assert_ok();
        assert_eq!(result.json()["state"], "confirmed");
    };
    apply().await;
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["expected_head"] = revision;
    draft["route"] = json!("/transfer-active");
    saved = editorial_action(&app, A, &signed, "content-save", draft.clone()).await;
    saved.assert_ok();
    revision = saved.json()["receipt"]["revision_id"].clone();
    select(json!(id), revision.clone()).await;
    let mut theme = Theme::builtin();
    theme.name = "Transfer active theme".into();
    theme.settings.insert(
        "qa".into(),
        app::themes::model::Setting::Number(9_007_199_254_740_993_i64.into()),
    );
    theme
        .sources
        .css
        .push_str("\n/* transfer-active-theme */\n");
    let theme_id = Uuid::new_v4();
    let active_theme = Uuid::new_v4();
    editorial_action(
        &app,
        A,
        &signed,
        "theme-save",
        json!({"theme_id":theme_id,"revision_id":active_theme,"expected_head":null,"source":theme}),
    )
    .await
    .assert_ok();
    let view = app
        .get(format!(
            "{A}?action=theme-view&theme={theme_id}&revision={active_theme}"
        ))
        .with_cookies_from(&signed)
        .await;
    view.assert_ok();
    let exact: serde_json::Value =
        serde_json::from_str(view.json()["settings_json"].as_str().unwrap())?;
    assert_eq!(exact["qa"], json!(9_007_199_254_740_993_i64));
    let r = review().await;
    editorial_action(&app,A,&signed,"theme-select",json!({"revision_id":active_theme,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    let settings = app
        .get(format!("{A}?action=public-settings"))
        .with_cookies_from(&signed)
        .await;
    settings.assert_ok();
    let settings = settings.json();
    let mut value = settings["settings"].clone();
    value["title"] = json!("Transfer active site");
    value["redirects"] = json!([
        {"source":"/sibling/old","target":"/transfer-active"},
        {"source":"/legacy-transfer","target":"/transfer-active"}
    ]);
    value["discovery"]["noindex"] = json!(false);
    let active_settings = Uuid::new_v4();
    editorial_action(&app,A,&signed,"public-settings-save",json!({"revision_id":active_settings,"expected_head":settings["head_revision"],"settings":value})).await.assert_ok();
    let r = review().await;
    editorial_action(&app,A,&signed,"public-settings-select",json!({"revision_id":active_settings,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    apply().await;

    editorial_action(
        &app,
        A,
        &signed,
        "taxonomy/taxonomy_save",
        json!({
            "operation_id":Uuid::new_v4(),"term_id":term,"expected_head":head,"kind":"category",
            "slug":"pending-classification","name":"Unpublished taxonomy"
        }),
    )
    .await
    .assert_ok();
    // Pending changes use the actual domain operations, not fixture SQL.
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["expected_head"] = revision;
    draft["title"] = json!("Transfer pending article");
    draft["route"] = json!("/transfer-draft");
    saved = editorial_action(&app, A, &signed, "content-save", draft.clone()).await;
    saved.assert_ok();
    select(json!(id), saved.json()["receipt"]["revision_id"].clone()).await;
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["expected_head"] = Value::Null;
    draft["content_id"] = json!(Uuid::new_v4());
    draft["route"] = json!("/transfer-never-published");
    saved = editorial_action(&app, A, &signed, "content-save", draft.clone()).await;
    saved.assert_ok();
    select(
        draft["content_id"].clone(),
        saved.json()["receipt"]["revision_id"].clone(),
    )
    .await;
    theme.name = "Transfer pending theme".into();
    theme
        .sources
        .css
        .push_str("\n/* transfer-pending-theme */\n");
    let pending_theme = Uuid::new_v4();
    editorial_action(&app,A,&signed,"theme-save",json!({"theme_id":theme_id,"revision_id":pending_theme,"expected_head":active_theme,"source":theme})).await.assert_ok();
    let r = review().await;
    editorial_action(&app,A,&signed,"theme-select",json!({"revision_id":pending_theme,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    value["title"] = json!("Transfer pending site");
    value["discovery"]["noindex"] = json!(true);
    let pending_settings = Uuid::new_v4();
    editorial_action(
        &app,
        A,
        &signed,
        "public-settings-save",
        json!({"revision_id":pending_settings,"expected_head":active_settings,"settings":value}),
    )
    .await
    .assert_ok();
    let r = review().await;
    editorial_action(&app,A,&signed,"public-settings-select",json!({"revision_id":pending_settings,"expected_intent":r["intent_version"],"expected_generation":r["active_generation"]})).await.assert_ok();
    let r = review().await;
    assert_eq!(r["active_theme"], json!(active_theme));
    assert_eq!(r["intended_theme"], json!(pending_theme));
    assert_eq!(r["active_settings"], json!(active_settings));
    assert_eq!(r["intended_settings"], json!(pending_settings));
    assert!(r["pending_count"].as_i64().unwrap() >= 2);
    // Editor activation is scoped even with a dirty sibling, a queued new
    // article and pending public settings and theme on a populated site.
    let sibling = draft["content_id"].clone();
    let queued = saved.json()["receipt"]["revision_id"].clone();
    let direct_id = Uuid::new_v4();
    draft["content_id"] = json!(direct_id);
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["kind"] = json!("page");
    draft.as_object_mut().unwrap().remove("terms");
    draft["title"] = json!("Direct page");
    draft["route"] = json!("/only-this-page");
    let saved = editorial_action(&app, A, &signed, "content-save", draft.clone()).await;
    saved.assert_ok();
    let rev = saved.json()["receipt"]["revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let reviewed = app
        .get(format!(
            "{A}?action=publication-direct-review&content={direct_id}&revision={rev}"
        ))
        .with_cookies_from(&signed)
        .await;
    reviewed.assert_ok();
    let mut exact = reviewed.json();
    exact["operation_id"] = json!(Uuid::new_v4());
    exact["direct"] = json!({"content_id":direct_id,"revision_id":rev});
    let mut stripped = exact.clone();
    stripped["operation_id"] = json!(Uuid::new_v4());
    stripped.as_object_mut().unwrap().remove("direct");
    let refused = editorial_action(&app, A, &signed, "publication-apply", stripped).await;
    assert_eq!(refused.json()["state"], "not_started");
    let interrupt = || async {
        app.scope(async || {
        let conn = fixture_connection(app::config::topology::Scope::parse("site:10000000-0000-4000-8000-000000000002")?)?;
        conn.query("CREATE FUNCTION fixture_stop_source_confirmation() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture source acknowledgement interrupted'; END $$").statement().await?;
        conn.query("CREATE TRIGGER fixture_stop_source_confirmation BEFORE UPDATE OF active_generation ON publication_state FOR EACH ROW EXECUTE FUNCTION fixture_stop_source_confirmation()").statement().await?;
        Ok::<(), laravel::Error>(())
    }).await
    };
    let resume = || async {
        app.scope(async || {
            let conn = fixture_connection(app::config::topology::Scope::parse(
                "site:10000000-0000-4000-8000-000000000002",
            )?)?;
            conn.query("DROP TRIGGER fixture_stop_source_confirmation ON publication_state")
                .statement()
                .await?;
            conn.query("DROP FUNCTION fixture_stop_source_confirmation()")
                .statement()
                .await?;
            Ok::<(), laravel::Error>(())
        })
        .await
    };
    // Force a real pointer switch and a failed DB confirmation, then
    // advance the queue version independently before retry.
    interrupt().await?;
    editorial_action(&app, A, &signed, "publication-apply", exact.clone())
        .await
        .assert_status(500);
    resume().await?;
    let blocked = review().await;
    assert_eq!(blocked["resume_operation"], exact);
    select(sibling.clone(), Value::Null).await;
    select(sibling, queued).await;
    let direct = editorial_action(&app, A, &signed, "publication-apply", exact.clone()).await;
    direct.assert_ok();
    assert_eq!(direct.json()["state"], "confirmed");
    assert_eq!(
        editorial_action(&app, A, &signed, "publication-apply", exact.clone())
            .await
            .json(),
        direct.json()
    );
    exact["direct"]["revision_id"] = json!(Uuid::new_v4());
    editorial_action(&app, A, &signed, "publication-apply", exact)
        .await
        .assert_status(409);
    let before = r;
    let r = review().await;
    for key in [
        "active_theme",
        "intended_theme",
        "active_settings",
        "intended_settings",
        "pending_count",
        "pending",
    ] {
        assert_eq!(before[key], r[key], "direct changed {key}");
    }
    assert_eq!(r["active_generation"], direct.json()["generation"]);
    println!(
        "PASS: exact direct publish preserves pending sibling, theme and public settings, rejects scope loss and altered replay"
    );
    // A request whose response was never received cannot pin a stale
    // retry forever once the saved head advances.
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["expected_head"] = json!(rev);
    draft["title"] = json!("Unpublished intermediate head");
    let intermediate = editorial_action(&app, A, &signed, "content-save", draft.clone()).await;
    intermediate.assert_ok();
    let rev = intermediate.json()["receipt"]["revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut old = app
        .get(format!(
            "{A}?action=publication-direct-review&content={direct_id}&revision={rev}"
        ))
        .with_cookies_from(&signed)
        .await
        .json();
    old["operation_id"] = json!(Uuid::new_v4());
    old["direct"] = json!({"content_id":direct_id,"revision_id":rev});
    draft["operation_id"] = json!(Uuid::new_v4());
    draft["expected_head"] = json!(rev);
    draft["title"] = json!("Newer private head");
    editorial_action(&app, A, &signed, "content-save", draft)
        .await
        .assert_ok();
    for _ in 0..2 {
        let outcome = editorial_action(&app, A, &signed, "publication-apply", old.clone()).await;
        outcome.assert_ok();
        assert_eq!(outcome.json()["state"], "not_started");
    }
    println!("PASS: pointer recovery across sibling changes and terminal stale direct replay");
    // Produce an actual native prepared source operation for the pending
    // content/Theme/Settings. Fail only its acknowledgement, then recreate
    // the earlier unselected boundary inside the disposable source fixture.
    let tree = app::publication::tree::Tree::new(
        PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("publication-a"),
    )?;
    let previous_root = tree.active()?.expect("confirmed source root");
    interrupt().await?;
    let pending_operation = Uuid::new_v4();
    let interrupted = editorial_action(&app,A,&signed,"publication-apply",json!({
        "operation_id":pending_operation,"expected_intent":r["intent_version"],
        "expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]
    })).await;
    interrupted.assert_status(500);
    let selected_root = tree.active()?.expect("selected prepared source root");
    assert_ne!(selected_root, previous_root);
    resume().await?;
    tree.activate(Some(selected_root), previous_root)?;
    let after = review().await;
    assert_eq!(after["active_generation"], r["active_generation"]);
    assert_eq!(after["prepared_operation"], json!(pending_operation));
    assert_eq!(after["pending_count"], r["pending_count"]);
    assert_eq!(after["intended_theme"], r["intended_theme"]);
    assert_eq!(after["intended_settings"], r["intended_settings"]);
    println!(
        "PASS: populated transfer source has active article, redirect, Media, Theme and Settings with actual unselected prepared publication and separate pending intent"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires independent unregistered restored destination from check-site-capture.sh"]
async fn postgres_transfer_access_preparation() -> Result<()> {
    let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let app = app::app::configure_offline(Env::from_process(), Topology::load(&path)?, path)?
        .with_env("BCRYPT_ROUNDS", "4")
        .create();
    let command = "achrix:recover-transferred-admin --site 10000000-0000-4000-8000-000000000002 --operation-id 40000000-0000-4000-8000-000000000009";
    application().command(command).await.assert_failed();
    let credentials = |password: &str, confirm: bool| {
        app.command(command)
            .expects_question("Administrator username", "transfer-recovery")
            .expects_password("Administrator password", password)
            .expects_password("Confirm password", password)
            .expects_confirmation("Create this destination recovery administrator?", confirm)
    };
    credentials("synthetic-transfer-recovery-password", false)
        .await
        .assert_successful();
    credentials("synthetic-transfer-recovery-password", true)
        .await
        .assert_successful();
    credentials("synthetic-transfer-recovery-password", true)
        .await
        .assert_successful();
    credentials("synthetic-different-recovery-password", true)
        .await
        .assert_failed();
    app.scope(async || {
        let site = fixture_connection(app::config::topology::Scope::parse("site:10000000-0000-4000-8000-000000000002")?)?;
        assert_eq!(site.query("SELECT count(*) FROM accounts WHERE creation_id='40000000-0000-4000-8000-000000000009' AND administrator AND enabled").scalar::<i64>().await?, Some(1));
        assert_eq!(db::connection("control")?.query("SELECT count(*) FROM sites").scalar::<i64>().await?, Some(0));
        Ok::<(), laravel::Error>(())
    }).await?;
    println!(
        "PASS: destination recovery administrator cancellation, create, exact retry, mismatched password refusal and no registration"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires independent restored destination from check-site-capture.sh"]
async fn postgres_transferred_site() -> Result<()> {
    let app = application();
    let destination = "https://manage-transfer.example.test/ops";
    let signed = login(
        &app,
        destination,
        "owner",
        "synthetic-local-a-password",
        "local",
    )
    .await;
    assert_eq!(props(&signed)["actor"]["id"], "1");
    let pictures = PathBuf::from(std::env::var("FIXTURE_DIR").unwrap())
        .join("capture-proof/destination/private/avatars");
    let photo = std::fs::read_to_string(pictures.join("1"))?;
    assert!(photo.starts_with("data:image/jpeg;base64,"));
    assert_eq!(props(&signed)["avatar"], photo);
    let recovered = login(
        &app,
        destination,
        "transfer-recovery",
        "synthetic-transfer-recovery-password",
        "local",
    )
    .await;
    assert_ne!(props(&recovered)["actor"]["id"], "1");
    let posts = page(&app, &format!("{destination}?view=posts"), Some(&signed)).await;
    assert_eq!(
        props(&posts)["editorial_context"]["public_address"],
        "https://transfer.example.test/relocated"
    );
    let review = app
        .get(format!("{destination}?action=publication-review"))
        .with_cookies_from(&signed)
        .await;
    review.assert_ok();
    let review = review.json();
    assert!(review["pending_count"].as_i64().unwrap() >= 2);
    assert!(review["settings_pending"].as_bool().unwrap());
    assert!(review["theme_pending"].as_bool().unwrap());
    let tree = app::publication::tree::Tree::new(
        PathBuf::from(std::env::var("CAPTURE_PROOF").unwrap()).join("destination/publication"),
    )?;
    let generation = tree.active()?.expect("active destination generation");
    let taxonomy = editorial_action(
        &app,
        destination,
        &signed,
        "taxonomy/taxonomy_publish_review",
        json!({}),
    )
    .await;
    taxonomy.assert_ok();
    assert_eq!(
        taxonomy.json()["changes"][0]["name"],
        "Unpublished taxonomy"
    );
    assert!(
        tree.artifact_path(
            generation,
            "/relocated/category/pending-classification",
            "html"
        )
        .is_err()
    );
    let html = std::fs::read_to_string(tree.artifact_path(
        generation,
        "/relocated/transfer-active",
        "html",
    )?)?;
    assert!(html.contains("Transfer active article") && html.contains("Transfer active site"));
    assert!(html.contains("https://transfer.example.test/relocated/transfer-active"));
    assert!(html.contains("https://transfer.example.test/relocated/category/transfer-current"));
    let archive = std::fs::read_to_string(tree.artifact_path(
        generation,
        "/relocated/category/transfer-current",
        "html",
    )?)?;
    assert!(
        archive.contains("Transfer active article")
            && archive.contains("Retained taxonomy")
            && !archive.contains("Transfer pending")
    );
    assert_eq!(
        tree.retained_artifact(generation, "/relocated/category/transfer-prior")?,
        app::publication::tree::RetainedArtifact::Redirect(
            "https://transfer.example.test/relocated/category/transfer-current".into()
        )
    );
    assert!(html.contains("https://transfer.example.test/relocated/_achrix/media/"));
    assert!(html.contains("https://transfer.example.test/relocated/_achrix/theme/"));
    assert!(!html.contains("Transfer pending"));
    assert!(
        tree.artifact_path(generation, "/transfer-active", "html")
            .is_err()
    );
    assert!(
        tree.artifact_path(generation, "/relocated/transfer-draft", "html")
            .is_err()
    );
    assert!(
        tree.artifact_path(generation, "/relocated/transfer-never-published", "html")
            .is_err()
    );
    assert_eq!(
        tree.retained_artifact(generation, "/relocated/transfer-old")?,
        app::publication::tree::RetainedArtifact::Redirect(
            "https://transfer.example.test/relocated/transfer-active".into()
        )
    );
    assert_eq!(
        tree.retained_artifact(generation, "/relocated/sibling/old")?,
        app::publication::tree::RetainedArtifact::Gone
    );
    assert_eq!(
        tree.retained_artifact(generation, "/relocated/legacy-transfer")?,
        app::publication::tree::RetainedArtifact::Redirect(
            "https://transfer.example.test/relocated/transfer-active".into()
        )
    );
    let sitemap = std::fs::read_to_string(tree.artifact_path(
        generation,
        "/relocated/sitemap.xml",
        "xml",
    )?)?;
    assert!(sitemap.contains("https://transfer.example.test/relocated/_achrix/sitemaps/"));
    assert!(!sitemap.contains("https://a.example.test"));
    if let Some(public) = publication_http::PublicHttp::start(
        &PathBuf::from(std::env::var("CAPTURE_PROOF").unwrap()).join("destination/publication"),
    ) {
        for query in ["q=Transfer+active+article", "feed=rss"] {
            let response = public.request(&format!("/relocated/?{query}"), &[]);
            assert_eq!(response.status, 200);
            let body = String::from_utf8(response.body).unwrap();
            assert!(body.contains("/relocated/transfer-active"));
            assert!(!body.contains("/transfer-draft") && !body.contains("a.example.test"));
        }
        let active = public.request("/relocated/transfer-active", &[]);
        assert_eq!(active.status, 200);
        assert!(String::from_utf8_lossy(&active.body).contains("Transfer active article"));
        let redirect = public.request("/relocated/transfer-old", &[]);
        assert_eq!(redirect.status, 308);
        assert_eq!(
            redirect.header("Location"),
            Some("https://transfer.example.test/relocated/transfer-active")
        );
        for route in [
            "/transfer-active",
            "/relocated/transfer-draft",
            "/relocated/transfer-never-published",
        ] {
            assert_eq!(public.request(route, &[]).status, 404);
        }
        println!(
            "PASS: transferred active output and canonical redirect through real Nginx/njs; old and draft paths absent"
        );
    }
    app.scope(async || {
        let config = laravel::config();
        let topology = config.section::<Topology>();
        assert_eq!(
            topology
                .identity(app::config::topology::Scope::Control)
                .to_string(),
            "40000000-0000-4000-8000-000000000001"
        );
        let site = fixture_connection(app::config::topology::Scope::parse(
            "site:10000000-0000-4000-8000-000000000002",
        )?)?;
        assert!(
            site.query("SELECT count(*) FROM accounts WHERE shared_installation_id IS NOT NULL")
                .scalar::<i64>()
                .await?
                .unwrap_or_default()
                > 0
        );
        let control = db::connection("control")?;
        assert_eq!(
            control
                .query("SELECT count(*) FROM shared_site_candidates")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        Ok::<(), laravel::Error>(())
    })
    .await?;

    // A genuinely restored second site retains its own local identity and
    // inherited policy. Its independent unpublished state is not affected
    // by the first site's regeneration.
    let sibling = "https://manage-transfer.example.test/sibling";
    let sibling_admin = login(
        &app,
        sibling,
        "guided-owner",
        "synthetic-guided-password",
        "local",
    )
    .await;
    assert_ne!(props(&sibling_admin)["avatar"], photo);
    assert_eq!(props(&sibling_admin)["actor"]["id"], "1");

    // No source Shared credential may be admitted merely because an old
    // site reference survives. Exercise real destination sign-in and the
    // existing Control-authorized selected-site recovery, not a new path.
    let guest = page(&app, destination, None).await;
    let refused = action(&app, props(&guest)["navigation"]["sign_in"].as_str().unwrap(), &guest,
        json!({"login":"web-fixture-shared","password":"synthetic UI shared password","namespace":"shared"})).await;
    assert_eq!(props(&refused)["screen"], "login");
    assert!(props(&refused).get("actor").is_none());
    let control_address = "https://control-transfer.example.test/";
    app.command("achrix:bootstrap-admin control")
        .expects_question("Administrator username", "transfer-control-owner")
        .expects_password(
            "Administrator password",
            "synthetic-transfer-control-password",
        )
        .expects_password("Confirm password", "synthetic-transfer-control-password")
        .expects_confirmation("Initialize this administrator?", true)
        .await
        .assert_successful();
    let control = login(
        &app,
        control_address,
        "transfer-control-owner",
        "synthetic-transfer-control-password",
        "local",
    )
    .await;
    let target = props(&control)["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|site| site["management_address"] == destination)
        .unwrap()["manage_url"]
        .as_str()
        .unwrap()
        .to_owned();
    let selected = page(&app, &target, Some(&control)).await;
    let expected_id = std::fs::read_to_string(
        PathBuf::from(std::env::var("FIXTURE_DIR").unwrap()).join("expected-shared-id"),
    )?;
    let original = app.scope(async || {
        let conn=fixture_connection(app::config::topology::Scope::parse("site:10000000-0000-4000-8000-000000000002")?)?;
        db::query!(conn, "SELECT jsonb_build_object('id',id::text,'epoch',epoch::text,'installation',shared_installation_id::text,'credential',shared_credential_id::text) FROM accounts WHERE enabled AND local_credential_id IS NULL AND shared_installation_id IS NOT NULL AND id={expected_id}::bigint").scalar::<Value>().await?.ok_or_else(|| laravel::Error::msg("Missing retained foreign account fixture"))
    }).await?;
    let account = props(&selected)["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == original["id"])
        .unwrap()
        .clone();
    assert_eq!(account["kind"], "unlinked");
    let new_login = "restored-shared-member";
    let password = "synthetic-restored-shared-password";
    let identity = action(&app, props(&selected)["navigation"]["create_shared"].as_str().unwrap(), &selected,
        json!({"creation_id":props(&selected)["shared_creation_id"],"login":new_login,"password":password,"password_confirmation":password,"administrator":false,"content_read":false,"draft_edit":false,"theme_author":false})).await;
    assert_eq!(props(&identity)["notice"], "created");
    let shared_id = props(&identity)["shared_identities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["login"] == new_login)
        .unwrap()["id"]
        .clone();
    let form = json!({"account_id":account["id"],"epoch":account["epoch"],"shared_id":shared_id,"confirmed":true});
    let recovery_url = props(&identity)["navigation"]["recover_shared"]
        .as_str()
        .unwrap()
        .to_owned();
    let associated = action(&app, &recovery_url, &identity, form.clone()).await;
    assert_eq!(props(&associated)["notice"], "associated");
    let associated_props = props(&associated);
    let row = associated_props["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == account["id"])
        .unwrap();
    assert_eq!(row["creation_id"], account["creation_id"]);
    assert_eq!(row["grants"], account["grants"]);
    let retry = action(&app, &recovery_url, &associated, form).await;
    assert_eq!(props(&retry)["notice"], "association_retained");
    let member = login(&app, destination, new_login, password, "shared").await;
    assert_eq!(props(&member)["avatar"], "17");
    assert_eq!(props(&member)["actor"]["id"], account["id"]);
    assert_eq!(props(&member)["actor"]["grants"], account["grants"]);
    app.scope(async || {
        let conn=fixture_connection(app::config::topology::Scope::parse("site:10000000-0000-4000-8000-000000000002")?)?;
        let id=original["id"].as_str().unwrap();
        let history: Value=db::query!(conn,"SELECT jsonb_build_object('id',account_id::text,'epoch',account_epoch::text,'installation',installation_id::text,'credential',credential_id::text) FROM account_shared_link_history WHERE account_id={id}::bigint AND reason='explicit_recovery' ORDER BY account_epoch DESC LIMIT 1").scalar().await?.expect("retained original shared reference");
        assert_eq!(history,original);
        Ok::<(),laravel::Error>(())
    }).await?;
    assert_eq!(tree.active()?, Some(generation));
    println!(
        "PASS: real restored foreign identity recovery via destination Control administrator, exact retry, real Shared sign-in, preserved IDs/grants/provenance; independently restored sibling signs in without publication"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires the separate disposable executable source in check-site-capture.sh"]
async fn postgres_transfer_executable_source() -> Result<()> {
    transfer_executable::source(&application()).await
}

#[laravel::test]
#[ignore = "requires the independently restored executable destination before regeneration"]
async fn postgres_transfer_executable_reader() -> Result<()> {
    transfer_executable::reader()
}

#[laravel::test]
#[ignore = "requires the independently registered executable destination"]
async fn postgres_transferred_executable_site() -> Result<()> {
    transfer_executable::destination(&application()).await
}

#[laravel::test]
#[ignore = "requires two enrolled sites in the same disposable pool"]
async fn postgres_taxonomy_shared() -> Result<()> {
    use uuid::Uuid;
    assert_eq!(std::env::var("ACHRIX_TEST_MIXED").as_deref(), Ok("1"));
    let app = application();
    let admin = login(
        &app,
        CONTROL,
        "owner",
        "synthetic-control-password",
        "local",
    )
    .await;
    let a = format!("{CONTROL}?site={}", std::env::var("SITE_A").unwrap());
    let b = format!("{CONTROL}?site={SITE_B}");
    let term = Uuid::new_v4();
    let operation = Uuid::new_v4();
    let mut commits = Vec::new();
    for (target, name) in [(&a, "Only A"), (&b, "Only B")] {
        let saved=editorial_action(&app,target,&admin,"taxonomy/taxonomy_save",json!({
            "operation_id":operation,"term_id":term,"kind":"category","name":name,"slug":"same-slug"
        })).await;
        saved.assert_ok();
        commits.push(saved.json());
        let attached=editorial_action(&app,target,&admin,"content-save",json!({
          "operation_id":Uuid::new_v4(),"content_id":Uuid::new_v4(),"kind":"post","schema_version":1,
          "title":name,"description":"","language":"en","direction":"ltr","route":"/same-private-post",
          "terms":[{"term_id":term,"is_primary":true}],
          "document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Draft"}]}]}
        })).await;
        attached.assert_ok();
        if target == &a {
            editorial_action(
                &app,
                &b,
                &admin,
                "taxonomy/taxonomy_open",
                json!({"term_id":term}),
            )
            .await
            .assert_status(404);
        }
    }
    assert_ne!(commits[0], commits[1]);
    for (index, (target, name)) in [(&a, "Only A"), (&b, "Only B")].into_iter().enumerate() {
        let usage = editorial_action(
            &app,
            target,
            &admin,
            "taxonomy/taxonomy_usages",
            json!({"term_id":term}),
        )
        .await;
        usage.assert_ok();
        let data = usage.json();
        assert_eq!(data["items"].as_array().unwrap().len(), 1);
        assert_eq!(data["items"][0]["title"], name);
        let receipt = editorial_action(
            &app,
            target,
            &admin,
            "taxonomy/taxonomy_receipt",
            json!({"operation_id":operation}),
        )
        .await;
        receipt.assert_ok();
        assert_eq!(receipt.json()["receipt"], commits[index]);
    }
    println!(
        "PASS: same term, slug and operation on sibling sites keep assignments and receipts isolated"
    );
    Ok(())
}
