// SPDX-License-Identifier: MPL-2.0
//! Ordinary management session and binding qualification in a disposable
//! application instance. The shared HTTP fixture is test-only.
#[path = "support/site_fixture.rs"]
mod site_fixture;
use site_fixture::fixture_connection;
#[path = "support/management.rs"]
mod management;
use app::{
    accounts::{self, Accounts, CreationOutcome, Grants, LoginNamespace},
    config::topology::{Scope, Topology},
    sessions,
    sites::{
        binding::Binding,
        ingress::{self, Channel},
    },
};
use cookie::Cookie;
use laravel::{
    Application, Result,
    auth::UserProvider,
    db,
    hash::{MAX_PASSWORD_BYTES, Password},
    session::SessionStore,
    task,
    testing::{MakesConsoleRequests, MakesHttpRequests, TestResponse},
    time::ToSpan,
};
use management::{ENTERED, RELEASED};
use serde_json::json;
use std::sync::atomic::Ordering;
use uuid::Uuid;

const A: &str = "10000000-0000-4000-8000-000000000002";
const B: &str = "10000000-0000-4000-8000-000000000003";
const A_URL: &str = "https://manage-a.example.test";
const B_URL: &str = "https://manage-a.example.test/team";
const CONTROL_URL: &str = "https://control.other.test:8443/control";

fn site(id: &str) -> Scope {
    Scope::Site(Uuid::parse_str(id).unwrap())
}

#[test]
fn canonical_binding_addresses() -> Result<()> {
    let b = Binding::parse("HTTPS://Example.TEST:443/caf%C3%A9/")?;
    assert_eq!(b.origin(), "https://example.test");
    assert_eq!(b.base_path(), "/caf%C3%A9");
    assert_eq!(b, Binding::from_parts("https://example.test", "/café")?);
    assert_ne!(b, Binding::parse("https://example.test:8443/caf%C3%A9")?);
    assert_ne!(b, Binding::parse("http://example.test/caf%C3%A9")?);
    Ok(())
}

async fn await_held() -> Result<()> {
    task::timeout(8.seconds(), async {
        while !ENTERED.load(Ordering::Acquire) {
            task::sleep(10.milliseconds()).await;
        }
    })
    .await
}

fn reset_hold() {
    ENTERED.store(false, Ordering::Release);
    RELEASED.store(false, Ordering::Release);
}

fn fixture() -> Application {
    fixture_with_rounds("4")
}

fn fixture_with_rounds(rounds: &str) -> Application {
    management::builder(rounds, true).unwrap().create()
}

fn scoped_cookie(response: &TestResponse, scope: Scope) -> Cookie<'_> {
    let suffix = match scope {
        Scope::Control => "_control".to_owned(),
        Scope::Site(id) => format!("_site_{}", id.simple()),
    };
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|h| Cookie::parse_encoded(h.to_str().ok()?).ok())
        .find(|c| c.name().starts_with("achrix_session_") && c.name().ends_with(&suffix))
        .expect("expected scoped session cookie")
}

fn check_cookie(response: &TestResponse, scope: Scope, path: &str, minutes: i32) {
    let cookie = scoped_cookie(response, scope);
    assert_eq!(cookie.path(), Some(path));
    assert_eq!(cookie.domain(), None);
    assert_eq!(cookie.secure(), Some(true));
    assert_eq!(cookie.http_only(), Some(true));
    assert_eq!(
        cookie.max_age().unwrap().whole_seconds(),
        i64::from(minutes) * 60
    );
}

// Runs before B is registered and before any Control administrator
// exists, using an actual one-site topology without a Control address.
#[laravel::test]
#[ignore = "requires single-site disposable PostgreSQL from scripts/check-postgres.sh"]
async fn postgres_initial_site() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let app = fixture();
    app.scope(async || {
        let config = laravel::config();
        let topology = config.section::<Topology>();
        assert!(topology.control_management().is_none());
        assert!(topology.site(Uuid::parse_str(B).unwrap()).is_err());
        assert_eq!(
            db::query!(db::connection("control")?, "SELECT count(*) FROM sites")
                .scalar::<i64>()
                .await?,
            Some(1)
        );
        Ok::<(), laravel::Error>(())
    })
    .await?;
    let command = format!("achrix:bootstrap-admin site:{A}");
    let password = "synthetic-local-a-password";
    let bootstrap = |login: &str, supplied: &str, confirm: bool| {
        app.command(&command)
            .expects_question("Administrator username", login)
            .expects_password("Administrator password", supplied)
            .expects_password("Confirm password", supplied)
            .expects_confirmation("Initialize this administrator?", confirm)
    };
    app.command(&command).await.assert_failed();
    // The native masked prompts must not impose their own character-content
    // policy. Exercise the actual command before any account is created.
    for accepted in [
        " ".repeat(12),
        "\u{2003}".repeat(12),
        "ش".repeat(12),
        " ".repeat(MAX_PASSWORD_BYTES),
        "  synthetic-local-a-password  ".to_owned(),
    ] {
        accounts::validate_new_password(&Password::from(accepted.clone()))?;
        bootstrap("owner", &accepted, false)
            .await
            .assert_successful()
            .assert_error_output_contains("Cancelled");
    }
    for (invalid, diagnostic) in [
        (String::new(), "at least 12 characters"),
        (" ".repeat(11), "at least 12 characters"),
        (
            "a".repeat(MAX_PASSWORD_BYTES + 1),
            "The password may not be longer than",
        ),
    ] {
        assert!(accounts::validate_new_password(&Password::from(invalid.clone())).is_err());
        app.command(&command)
            .expects_question("Administrator username", "owner")
            .expects_password("Administrator password", invalid)
            .await
            .assert_failed()
            .assert_error_output_contains(diagnostic);
    }
    // Neither prompt trims or silently substitutes input.
    for confirmation in [" ".repeat(13), String::new()] {
        app.command(&command)
            .expects_question("Administrator username", "owner")
            .expects_password("Administrator password", " ".repeat(12))
            .expects_password("Confirm password", confirmation)
            .await
            .assert_failed()
            .assert_error_output_contains("Passwords do not match");
    }
    println!(
        "PASS: native bootstrap password prompts follow owning character/byte policy and exact confirmation"
    );
    app.command(&command)
        .expects_question("Administrator username", "owner")
        .expects_password("Administrator password", password)
        .expects_password("Confirm password", "synthetic-different-password")
        .await
        .assert_failed()
        .assert_error_output_contains("Passwords do not match")
        .assert_output_missing(password)
        .assert_error_output_missing(password);
    bootstrap("owner", password, false)
        .await
        .assert_successful()
        .assert_error_output_contains("Cancelled");
    app.scope(async || {
        for scope in [Scope::Control, site(A)] {
            let conn = fixture_connection(scope)?;
            assert_eq!(
                db::query!(conn, "SELECT count(*) FROM accounts")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            assert_eq!(
                db::query!(conn, "SELECT count(*) FROM credentials")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
        }
        Ok::<(), laravel::Error>(())
    })
    .await?;
    bootstrap("owner", password, true)
        .await
        .assert_successful()
        .assert_error_output_contains("created: account 1")
        .assert_error_output_contains(A_URL)
        .assert_output_missing(password)
        .assert_error_output_missing(password);
    bootstrap("owner", password, true)
        .await
        .assert_successful()
        .assert_error_output_contains("retained match: account 1");
    bootstrap("different", password, true)
        .await
        .assert_failed()
        .assert_error_output_contains("Existing administrator state does not match");
    bootstrap("owner", "synthetic-different-password", true)
        .await
        .assert_failed()
        .assert_error_output_contains("Existing administrator state does not match");
    // The product's real login page works immediately after the protected
    // first administrator, before a separate Control address or account.
    let guest = app.get(A_URL).await;
    let page = guest.assert_inertia();
    page.component("Management")
        .equals("screen", "login")
        .equals("scope", "site")
        .equals("login_options", ["local"]);
    for i in 0..6 {
        let denied = app
            .post(format!("{A_URL}/?action=login"))
            .header("x-inertia", "true")
            .header("x-inertia-version", &page.page().version)
            .header("x-csrf-token", page.prop("csrf").unwrap().as_str().unwrap())
            .with_cookies_from(&guest)
            .json(json!({"login":"missing-login","password":"synthetic-incorrect"}))
            .follow_redirects()
            .await;
        denied.assert_ok().assert_inertia().equals(
            "error",
            if i < 5 {
                "login_failed"
            } else {
                "login_throttled"
            },
        );
    }
    let first = app
        .post(format!("{A_URL}/?action=login"))
        .header("x-inertia", "true")
        .header("x-inertia-version", &page.page().version)
        .header("x-csrf-token", page.prop("csrf").unwrap().as_str().unwrap())
        .with_cookies_from(&guest)
        .json(json!({"login":"owner","password":password}))
        .follow_redirects()
        .await;
    first
        .assert_ok()
        .assert_inertia()
        .equals("screen", "overview")
        .equals("actor.id", "1")
        .equals("actor.login", "owner");
    let id = session_id(&first, site(A));
    assert!(row_exists(&app, &id, site(A)).await?);
    let recreated = fixture();
    recreated
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&first)
        .await
        .assert_ok()
        .assert_see(&format!("site:{A}:1:owner:true:true"));
    recreated
        .get(format!("{CONTROL_URL}/probe"))
        .await
        .assert_not_found();
    recreated
        .scope(async || {
            let conn = db::connection("control")?;
            assert_eq!(
                db::query!(conn, "SELECT count(*) FROM accounts")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            assert_eq!(
                db::query!(conn, "SELECT count(*) FROM credentials")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            let conn = fixture_connection(site(A))?;
            assert_eq!(
                db::query!(conn, "SELECT count(*) FROM accounts")
                    .scalar::<i64>()
                    .await?,
                Some(1)
            );
            assert_eq!(
                db::query!(conn, "SELECT count(*) FROM credentials")
                    .scalar::<i64>()
                    .await?,
                Some(1)
            );
            assert_eq!(
                db::query!(
                    conn,
                    "SELECT hash_revision FROM credentials WHERE id={A}::uuid"
                )
                .scalar::<i64>()
                .await?,
                Some(1)
            );
            Ok::<(), laravel::Error>(())
        })
        .await?;
    // End this fixture device's session normally before the expanded
    // regression, whose ordinary guest-session counts are independent.
    let logged_out = recreated
        .post(format!("{A_URL}/logout"))
        .with_cookies_from(&first)
        .json(json!({}))
        .await;
    logged_out.assert_ok();
    assert!(!row_exists(&recreated, &id, site(A)).await?);
    // Remove only the new anonymous session created by this synthetic
    // device's logout; the following independent fixture starts empty.
    let guest = session_id(&logged_out, site(A));
    let scope = site(A).key();
    recreated
        .scope(async || {
            db::query!(
                db::connection("control")?,
                "DELETE FROM interactive_sessions WHERE id={guest} AND scope={scope}"
            )
            .delete()
            .await?;
            Ok::<(), laravel::Error>(())
        })
        .await?;
    println!(
        "PASS: protected native first-admin setup, actual single-site ingress login and retained PostgreSQL session before Control or second site activation"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires disposable PostgreSQL from scripts/check-postgres.sh"]
async fn postgres_ingress_sessions() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let app = fixture();
    let (default, a, b) = app
        .scope(async || {
            let config = laravel::config();
            let topology = config.section::<Topology>();
            for (origin, path, channel, expected) in [
                (
                    "https://a.example.test",
                    "/news/item",
                    Channel::Public,
                    site(B),
                ),
                (
                    "https://a.example.test",
                    "/newspaper",
                    Channel::Public,
                    site(A),
                ),
                (A_URL, "/team/probe", Channel::Management, site(B)),
                (A_URL, "/probe", Channel::Management, site(A)),
                (
                    "https://control.other.test:8443",
                    "/control/probe",
                    Channel::Management,
                    Scope::Control,
                ),
            ] {
                assert_eq!(
                    ingress::resolve(topology, origin, path, channel)
                        .await?
                        .map(|r| r.scope),
                    Some(expected)
                );
            }
            Ok::<_, laravel::Error>((
                sessions::effective_idle_minutes(Scope::Control).await?,
                sessions::effective_idle_minutes(site(A)).await?,
                sessions::effective_idle_minutes(site(B)).await?,
            ))
        })
        .await?;
    let control = app.get(format!("{CONTROL_URL}/probe")).await;
    control.assert_ok().assert_see("control:1");
    check_cookie(&control, Scope::Control, "/control", default);
    let first = app.get(format!("{A_URL}/probe")).await;
    first.assert_ok().assert_see(&format!("site:{A}:1"));
    check_cookie(&first, site(A), "/", a);
    let second = app
        .get(format!("{A_URL}/probe"))
        .with_cookies_from(&first)
        .await;
    second.assert_ok().assert_see(&format!("site:{A}:2"));
    let other = app.get(format!("{B_URL}/probe")).await;
    other.assert_ok().assert_see(&format!("site:{B}:1"));
    check_cookie(&other, site(B), "/team", b);
    let recreated = fixture();
    let continued = recreated
        .get(format!("{A_URL}/probe"))
        .with_cookies_from(&second)
        .await;
    continued.assert_ok().assert_see(&format!("site:{A}:3"));
    check_cookie(&continued, site(A), "/", a);
    recreated
        .get(format!("{B_URL}/probe"))
        .with_cookies_from(&other)
        .await
        .assert_ok()
        .assert_see(&format!("site:{B}:2"));
    // Ordinary expiry and renewal of the synthetic guest counter. Only
    // fixture timestamps are moved; no waiting or real account is involved.
    let scope_a = site(A).key();
    let scope_b = site(B).key();
    app.scope(async || {
        let c = db::connection("control")?;
        assert_eq!(db::query!(c, "SELECT count(*) FROM interactive_sessions WHERE scope={scope_a}").scalar::<i64>().await?, Some(1));
        db::query!(c, "UPDATE interactive_sessions SET last_activity=last_activity-interval '10 minutes', expires_at=expires_at-interval '10 minutes' WHERE scope={scope_a}").update().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    let renewed = recreated
        .get(format!("{A_URL}/probe"))
        .with_cookies_from(&continued)
        .await;
    renewed.assert_ok().assert_see(&format!("site:{A}:4"));
    app.scope(async || {
        let c=db::connection("control")?;
        assert!(db::query!(c,"SELECT last_activity > statement_timestamp()-interval '1 minute' AND expires_at-last_activity=make_interval(mins=>{a}) FROM interactive_sessions WHERE scope={scope_a}").scalar::<bool>().await?.unwrap_or(false));
        // Advance this guest's stored idle age beyond its configured lifetime.
        db::query!(c,"UPDATE interactive_sessions SET last_activity=statement_timestamp()-make_interval(mins=>{b})-interval '1 minute', expires_at=statement_timestamp()-interval '1 minute' WHERE scope={scope_b}").update().await?;
        sessions::ScopedStore.collect_garbage(std::time::Duration::from_secs(1)).await?;
        assert_eq!(db::query!(c,"SELECT count(*) FROM interactive_sessions WHERE scope={scope_b}").scalar::<i64>().await?,Some(0));
        assert_eq!(db::query!(c,"SELECT count(*) FROM interactive_sessions WHERE scope={scope_a}").scalar::<i64>().await?,Some(1));
        Ok::<(),laravel::Error>(())
    }).await?;
    let expired = recreated
        .get(format!("{B_URL}/probe"))
        .with_cookies_from(&other)
        .await;
    expired.assert_ok().assert_see(&format!("site:{B}:1"));
    check_cookie(&expired, site(B), "/team", b);
    println!(
        "PASS: catalog binding ownership, native cookie attributes, persisted ordinary sessions, renewal, expiry and scoped cleanup"
    );
    // A disabled deeper declaration still owns its path. Verify the
    // public resolver and actual management middleware without falling
    // back to the parent binding. Only synthetic catalog rows are changed.
    let b_id = B;
    recreated
        .scope(async || {
            db::query!(
                db::connection("control")?,
                "UPDATE sites SET enabled=false WHERE id={b_id}::uuid"
            )
            .update()
            .await?;
            let config = laravel::config();
            let topology = config.section::<Topology>();
            assert!(
                ingress::resolve(
                    topology,
                    "https://a.example.test",
                    "/news/item",
                    Channel::Public
                )
                .await?
                .is_none()
            );
            assert_eq!(
                ingress::resolve(
                    topology,
                    "https://a.example.test",
                    "/newspaper",
                    Channel::Public
                )
                .await?
                .unwrap()
                .scope,
                site(A)
            );
            Ok::<(), laravel::Error>(())
        })
        .await?;
    recreated
        .get(format!("{B_URL}/probe"))
        .await
        .assert_not_found();
    recreated
        .get(format!("{A_URL}/probe"))
        .with_cookies_from(&renewed)
        .await
        .assert_ok();
    recreated
        .scope(async || {
            db::query!(
                db::connection("control")?,
                "UPDATE sites SET enabled=true WHERE id={b_id}::uuid"
            )
            .update()
            .await?;
            Ok::<(), laravel::Error>(())
        })
        .await?;
    println!("PASS: disabled deeper binding retains path ownership without parent fallback");
    authenticated_journey(&recreated).await
}

fn session_id(response: &TestResponse, scope: Scope) -> String {
    response
        .cookie(scoped_cookie(response, scope).name())
        .expect("expected persisted scoped session cookie")
}

async fn row_exists(app: &Application, id: &str, scope: Scope) -> Result<bool> {
    let scope = scope.key();
    app.scope(async || {
        Ok(db::query!(
            db::connection("control")?,
            "SELECT EXISTS(SELECT 1 FROM interactive_sessions WHERE id={id} AND scope={scope})"
        )
        .scalar::<bool>()
        .await?
        .unwrap_or(false))
    })
    .await
}

async fn row_lifetime(app: &Application, id: &str, minutes: i32) -> Result<bool> {
    app.scope(async || {
        Ok(db::query!(db::connection("control")?,
            "SELECT expires_at-last_activity=make_interval(mins=>{minutes}) FROM interactive_sessions WHERE id={id}")
            .scalar::<bool>().await?.unwrap_or(false))
    }).await
}

async fn local_session(app: &Application, base: &str, login: &str, password: &str) -> TestResponse {
    let response = app
        .post(format!("{base}/login/local"))
        .json(json!({"login":login,"password":password}))
        .await;
    response.assert_ok();
    response
}

// The shell fixture runs postgres_accounts first. Its three owner accounts
// have equal local IDs and independent credentials; use those retained
// identities, then create a separate shared credential for this journey.
async fn authenticated_journey(app: &Application) -> Result<()> {
    const CONTROL_PASSWORD: &str = "synthetic-control-password";
    const A_PASSWORD: &str = "synthetic-local-a-password";
    const B_PASSWORD: &str = "synthetic-local-b-password";
    const SHARED: &str = "synthetic-persistent-shared-password";
    const CHANGED: &str = "synthetic-persistent-new-password";
    let member = Grants {
        administrator: false,
        content_read: true,
        draft_edit: false,
        theme_author: false,
        media_select: false,
    };
    let editor = Grants {
        administrator: false,
        content_read: false,
        draft_edit: true,
        theme_author: false,
        media_select: false,
    };
    let shared_id = Uuid::from_u128(201);
    let (control, a_link, b_link) = app
        .scope(async || {
            accounts::with_request_scope(Scope::Control);
            accounts::with_login_namespace(LoginNamespace::Local);
            let control = Accounts
                .find_for_login("owner")
                .await?
                .expect("fixture Control owner");
            let password = Password::from(SHARED.to_owned());
            assert_eq!(
                accounts::create_shared_identity(
                    &control,
                    shared_id,
                    "persistent-shared",
                    &password
                )
                .await?,
                CreationOutcome::Created(shared_id)
            );
            let CreationOutcome::Created(a_link) = accounts::create_linked(
                &control,
                Uuid::parse_str(A).unwrap(),
                Uuid::from_u128(202),
                shared_id,
                editor,
            )
            .await?
            else {
                panic!("fresh A link")
            };
            let CreationOutcome::Created(b_link) = accounts::create_linked(
                &control,
                Uuid::parse_str(B).unwrap(),
                Uuid::from_u128(203),
                shared_id,
                member,
            )
            .await?
            else {
                panic!("fresh B link")
            };
            Ok::<_, laravel::Error>((control, a_link, b_link))
        })
        .await?;

    let failed = async |base: &str, kind: &str, login: &str, ip: &str| {
        app.post(format!("{base}/login/{kind}"))
            .with_ip(ip.parse::<std::net::IpAddr>().unwrap())
            .json(json!({"login":login,"password":"synthetic-incorrect"}))
            .await
    };
    app.freeze_time();
    let ip = "2001:db8:1::1";
    for _ in 0..5 {
        failed(A_URL, "local", "owner", ip)
            .await
            .assert_unprocessable();
    }
    failed(A_URL, "local", "owner", "2001:db8:1::2")
        .await
        .assert_status(429);
    for (base, kind, user, network) in [
        (B_URL, "local", "owner", ip),
        (CONTROL_URL, "local", "owner", ip),
        (A_URL, "shared", "owner", ip),
        (A_URL, "local", "Owner", ip),
        (A_URL, "local", "owner", "2001:db8:2::1"),
    ] {
        failed(base, kind, user, network)
            .await
            .assert_unprocessable();
    }
    for _ in 0..4 {
        failed(A_URL, "local", "owner", "192.0.2.5")
            .await
            .assert_unprocessable();
    }
    app.post(format!("{A_URL}/login/local"))
        .with_ip([192, 0, 2, 5])
        .json(json!({"login":"owner","password":A_PASSWORD}))
        .await
        .assert_ok();
    for _ in 0..5 {
        failed(A_URL, "local", "owner", "192.0.2.5")
            .await
            .assert_unprocessable();
    }
    failed(A_URL, "local", "owner", "192.0.2.5")
        .await
        .assert_status(429);
    failed(A_URL, "local", "owner", "192.0.2.6")
        .await
        .assert_unprocessable();
    app.travel(59.seconds());
    failed(A_URL, "local", "owner", ip).await.assert_status(429);
    app.travel(1.second());
    failed(A_URL, "local", "owner", ip)
        .await
        .assert_unprocessable();
    app.travel_back();
    println!(
        "PASS: login throttle isolates scope, account type, exact name and network and resets on success"
    );
    let guest = app.get(format!("{A_URL}/probe")).await;
    guest.assert_ok();
    let guest_id = session_id(&guest, site(A));
    let a = app
        .post(format!("{A_URL}/login/local"))
        .with_cookies_from(&guest)
        .json(json!({"login":"owner","password":A_PASSWORD}))
        .await;
    a.assert_ok().assert_see("1:owner");
    let a_id = session_id(&a, site(A));
    assert_ne!(a_id, guest_id);
    assert!(!row_exists(app, &guest_id, site(A)).await?);
    assert!(row_exists(app, &a_id, site(A)).await?);
    let b = local_session(app, B_URL, "owner", B_PASSWORD).await;
    let c = local_session(app, CONTROL_URL, "owner", CONTROL_PASSWORD).await;
    assert!(row_exists(app, &session_id(&b, site(B)), site(B)).await?);
    assert!(row_exists(app, &session_id(&c, Scope::Control), Scope::Control).await?);
    let restarted = fixture();
    for (url, response, expected) in [
        (A_URL, &a, format!("site:{A}:1:owner:true:true")),
        (B_URL, &b, format!("site:{B}:1:owner:true:false")),
        (CONTROL_URL, &c, "control:1:owner:true:true".to_owned()),
    ] {
        restarted
            .get(format!("{url}/who"))
            .with_cookies_from(response)
            .await
            .assert_ok()
            .assert_see(&expected);
    }
    println!(
        "PASS: equal local IDs authenticated through verified management ingress, native rotation and PostgreSQL persistence across application recreation"
    );

    // Native verified Control authority can perform one selected-site
    // operation without borrowing a site's authenticated identity.
    restarted
        .post(format!("{A_URL}/selected"))
        .with_cookies_from(&a)
        .json(json!({}))
        .await
        .assert_forbidden();
    restarted
        .post(format!("{B_URL}/selected"))
        .with_cookies_from(&b)
        .json(json!({}))
        .await
        .assert_forbidden();
    let selected = restarted
        .post(format!("{CONTROL_URL}/selected"))
        .with_cookies_from(&c)
        .json(json!({}))
        .await;
    selected.assert_ok();
    let selected_id = selected
        .text()
        .strip_prefix("created:")
        .expect("fresh selected-site account")
        .to_owned();
    restarted
        .post(format!("{CONTROL_URL}/selected"))
        .with_cookies_from(&c)
        .json(json!({}))
        .await
        .assert_ok()
        .assert_see(&format!("retained:{selected_id}"));
    let selected_login = local_session(
        &restarted,
        B_URL,
        "persistent-selected",
        "synthetic-persistent-selected-password",
    )
    .await;
    restarted
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&selected_login)
        .await
        .assert_ok()
        .assert_see(&format!(
            "site:{B}:{selected_id}:persistent-selected:true:false"
        ));
    println!(
        "PASS: selected-site current authority and exact retained account retry through verified ingress"
    );

    // Same-session ordinary requests overlap with a legitimate policy
    // change. Both authorized reads may finish; subsequent renewal uses
    // the current policy, not the value from request start.
    reset_hold();
    let held = restarted
        .get(format!("{A_URL}/held-who"))
        .with_cookies_from(&a);
    let pending = restarted
        .scope(async || task::spawn(async move { held.await }))
        .await;
    await_held().await?;
    let ordinary = restarted
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&a)
        .await;
    ordinary.assert_ok();
    restarted
        .scope(async || sessions::set_idle_minutes(&control, site(A), Some(180)).await)
        .await?;
    RELEASED.store(true, Ordering::Release);
    let completed = task::timeout(8.seconds(), pending).await??;
    completed.assert_ok();
    assert!(row_lifetime(&restarted, &a_id, 180).await?);
    check_cookie(&completed, site(A), "/", 180);
    restarted
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&completed)
        .await
        .assert_ok();
    // The current Control default changes inherited sessions, not
    // independent site overrides. Check the actual retained auth rows.
    restarted
        .scope(async || sessions::set_idle_minutes(&control, Scope::Control, Some(120)).await)
        .await?;
    assert!(row_lifetime(&restarted, &session_id(&c, Scope::Control), 120).await?);
    assert!(row_lifetime(&restarted, &session_id(&b, site(B)), 240).await?);
    assert!(row_lifetime(&restarted, &a_id, 180).await?);
    restarted
        .scope(async || sessions::set_idle_minutes(&control, Scope::Control, None).await)
        .await?;
    println!("PASS: overlapping ordinary authenticated requests and current idle-policy renewal");

    // Ordinary logout invalidates only this device's session. An already
    // admitted read may finish, but must not renew the destroyed record.
    let a_other = local_session(&restarted, A_URL, "owner", A_PASSWORD).await;
    reset_hold();
    let held = restarted
        .get(format!("{A_URL}/held-who"))
        .with_cookies_from(&completed);
    let pending = restarted
        .scope(async || task::spawn(async move { held.await }))
        .await;
    await_held().await?;
    let logged_out = restarted
        .post(format!("{A_URL}/logout"))
        .with_cookies_from(&completed)
        .json(json!({}))
        .await;
    logged_out.assert_ok();
    RELEASED.store(true, Ordering::Release);
    let completed_read = task::timeout(8.seconds(), pending).await??;
    completed_read.assert_ok();
    assert!(!row_exists(&restarted, &a_id, site(A)).await?);
    assert!(
        completed_read
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|h| Cookie::parse_encoded(h.to_str().ok()?).ok())
            .all(|cookie| !cookie.name().starts_with("achrix_session_"))
    );
    restarted
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&logged_out)
        .await
        .assert_unauthorized();
    restarted
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&a_other)
        .await
        .assert_ok();
    println!(
        "PASS: ordinary device logout and concurrent read preserve independent session lifecycle"
    );

    let a_shared = restarted
        .post(format!("{A_URL}/login/shared"))
        .json(json!({"login":"persistent-shared","password":SHARED}))
        .await;
    let b_shared = restarted
        .post(format!("{B_URL}/login/shared"))
        .json(json!({"login":"persistent-shared","password":SHARED}))
        .await;
    a_shared.assert_ok();
    b_shared.assert_ok();
    restarted
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&a_shared)
        .await
        .assert_ok()
        .assert_see(&format!("{a_link}:persistent-shared:false:true"));
    restarted
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b_shared)
        .await
        .assert_ok()
        .assert_see(&format!("{b_link}:persistent-shared:true:false"));
    restarted
        .scope(async || accounts::set_grants(&control, site(A), a_link, member).await)
        .await?;
    restarted
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&a_shared)
        .await
        .assert_ok()
        .assert_see(&format!("{a_link}:persistent-shared:true:false"));
    // Password change uses the native provider, fingerprint and ID
    // rotation. The other linked site has its own session and current
    // access is governed by the one changed credential.
    let old_a = session_id(&a_shared, site(A));
    let changed = restarted
        .post(format!("{A_URL}/change"))
        .with_cookies_from(&a_shared)
        .json(json!({"current":SHARED,"next":CHANGED}))
        .await;
    changed.assert_ok();
    let new_a = session_id(&changed, site(A));
    assert_ne!(old_a, new_a);
    assert!(!row_exists(&restarted, &old_a, site(A)).await?);
    let rehashed = fixture_with_rounds("5");
    rehashed
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&changed)
        .await
        .assert_ok();
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b_shared)
        .await
        .assert_unauthorized();
    let b_new = rehashed
        .post(format!("{B_URL}/login/shared"))
        .json(json!({"login":"persistent-shared","password":CHANGED}))
        .await;
    b_new.assert_ok();
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b_new)
        .await
        .assert_ok();
    let shared_key = shared_id.to_string();
    rehashed
        .scope(async || {
            assert_eq!(
                db::query!(
                    db::connection("control")?,
                    "SELECT hash_revision FROM credentials WHERE id={shared_key}::uuid"
                )
                .scalar::<i64>()
                .await?,
                Some(3)
            );
            accounts::set_account_enabled(&control, site(B), b_link, false).await?;
            accounts::set_account_enabled(&control, site(B), b_link, true).await
        })
        .await?;
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b_new)
        .await
        .assert_unauthorized();
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b)
        .await
        .assert_ok();
    rehashed
        .get(format!("{CONTROL_URL}/who"))
        .with_cookies_from(&c)
        .await
        .assert_ok();
    // Reestablish current sessions after rehash/membership rotation.
    // Unlinking A leaves B's membership and shared credential current.
    let a_current = rehashed
        .post(format!("{A_URL}/login/shared"))
        .json(json!({"login":"persistent-shared","password":CHANGED}))
        .await;
    let b_current = rehashed
        .post(format!("{B_URL}/login/shared"))
        .json(json!({"login":"persistent-shared","password":CHANGED}))
        .await;
    a_current.assert_ok();
    b_current.assert_ok();
    rehashed
        .scope(async || {
            accounts::unlink_shared(&control, Uuid::parse_str(A).unwrap(), a_link).await
        })
        .await?;
    rehashed
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&a_current)
        .await
        .assert_unauthorized();
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b_current)
        .await
        .assert_ok();
    rehashed
        .scope(async || {
            accounts::set_credential_enabled(&control, Scope::Control, shared_id, false).await?;
            accounts::set_credential_enabled(&control, Scope::Control, shared_id, true).await
        })
        .await?;
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b_current)
        .await
        .assert_unauthorized();
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b)
        .await
        .assert_ok();
    rehashed
        .get(format!("{CONTROL_URL}/who"))
        .with_cookies_from(&c)
        .await
        .assert_ok();
    println!(
        "PASS: shared credential, current independent grants, native password rotation, rehash, membership unlink and credential revocation using persisted sessions"
    );

    // Expiry/cleanup on an authenticated session using fixture timestamps.
    let other_id = session_id(&a_other, site(A));
    rehashed.scope(async || {
        let conn=db::connection("control")?;
        db::query!(conn,"UPDATE interactive_sessions SET last_activity=statement_timestamp()-interval '10 minutes',expires_at=statement_timestamp()+interval '170 minutes' WHERE id={other_id}").update().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    let renewed = rehashed
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&a_other)
        .await;
    renewed.assert_ok();
    assert!(row_lifetime(&rehashed, &other_id, 180).await?);
    rehashed.scope(async || {
        let conn=db::connection("control")?;
        assert!(db::query!(conn,"SELECT last_activity > statement_timestamp()-interval '1 minute' FROM interactive_sessions WHERE id={other_id}").scalar::<bool>().await?.unwrap_or(false));
        db::query!(conn,"UPDATE interactive_sessions SET last_activity=statement_timestamp()-interval '181 minutes',expires_at=statement_timestamp()-interval '1 minute' WHERE id={other_id}").update().await?;
        sessions::ScopedStore.collect_garbage(std::time::Duration::from_secs(1)).await
    }).await?;
    assert!(!row_exists(&rehashed, &other_id, site(A)).await?);
    rehashed
        .get(format!("{A_URL}/who"))
        .with_cookies_from(&renewed)
        .await
        .assert_unauthorized();
    rehashed
        .get(format!("{B_URL}/who"))
        .with_cookies_from(&b)
        .await
        .assert_ok();
    println!("PASS: authenticated persistent renewal, expiry and scoped cleanup");
    Ok(())
}
