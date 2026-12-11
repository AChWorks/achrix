// SPDX-License-Identifier: MPL-2.0
//! Real PostgreSQL and native middleware/guard regression. Test routes are
//! compiled only into this integration test, not the AChrix application.
use app::{
    accounts::{self, Accounts, CreateAccount, Grants, LoginNamespace, Principal},
    config::topology::{Scope, Topology},
};
use laravel::{
    auth::{Auth, Authenticatable, UserProvider},
    config::Env,
    hash::{MAX_PASSWORD_BYTES, Password},
    http::{Next, middleware},
    prelude::*,
    testing::MakesHttpRequests,
};
use serde_json::json;
use uuid::Uuid;

const A: &str = "10000000-0000-4000-8000-000000000002";
const B: &str = "10000000-0000-4000-8000-000000000003";
const OWNER: &str = "synthetic-control-password";
const LOCAL_A: &str = "synthetic-local-a-password";
const LOCAL_B: &str = "synthetic-local-b-password";
const SHARED: &str = "synthetic-shared-password";
const CHANGED: &str = "synthetic-new-password";
const MEMBER: Grants = Grants {
    administrator: false,
    content_read: true,
    draft_edit: false,
};
const EDITOR: Grants = Grants {
    administrator: false,
    content_read: false,
    draft_edit: true,
};

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn site(s: &str) -> Scope {
    Scope::Site(Uuid::parse_str(s).unwrap())
}
fn create<'a>(
    key: u128,
    login: &'a str,
    password: &'a Password,
    grants: Grants,
) -> CreateAccount<'a> {
    CreateAccount {
        creation_id: id(key),
        login,
        password,
        grants,
    }
}

#[test]
fn native_password_bounds_preserve_unicode_and_no_composition_rule() {
    for (s, expected) in [
        ("aaaaaaaaaaaa".to_owned(), true),
        ("a".repeat(11), false),
        ("ش".repeat(12), true),
        ("ش".repeat(MAX_PASSWORD_BYTES / 2), true),
        ("ش".repeat(MAX_PASSWORD_BYTES / 2 + 1), false),
        ("a".repeat(MAX_PASSWORD_BYTES), true),
        ("a".repeat(MAX_PASSWORD_BYTES + 1), false),
    ] {
        assert_eq!(
            accounts::validate_new_password(&Password::from(s)).is_ok(),
            expected
        );
    }
    assert!(accounts::validate_password_input(&Password::from("short".to_owned())).is_ok());
    assert!(
        accounts::validate_password_input(&Password::from("x".repeat(MAX_PASSWORD_BYTES + 1)))
            .is_err()
    );
}

#[middleware]
async fn fixture_scope(request: Request, next: Next) -> laravel::Result<Response> {
    let scope = match request.path().split('/').nth(1) {
        Some("control") => Scope::Control,
        Some("a") => site(A),
        Some("b") => site(B),
        _ => return Err(laravel::abort(404)),
    };
    accounts::with_request_scope(scope);
    if request.path().ends_with("/shared") {
        accounts::with_login_namespace(LoginNamespace::Shared);
    } else {
        accounts::with_login_namespace(LoginNamespace::Local);
    }
    Ok(next.run(request).await)
}

#[laravel::input]
#[validate(anyone)]
struct Login {
    login: String,
    password: Password,
}
async fn login(auth: Auth<Principal>, Valid(form): Valid<Login>) -> laravel::Result<String> {
    let principal = Accounts::login(&auth, &form.login, &form.password).await?;
    Ok(format!("{}:{}", principal.account_id(), principal.login()))
}
async fn who(auth: Auth<Principal>) -> laravel::Result<String> {
    let p = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    Ok(format!(
        "{}:{}:{}:{}",
        p.account_id(),
        p.login(),
        p.grants().can_read(),
        p.grants().can_edit_draft()
    ))
}
#[laravel::input]
#[validate(anyone)]
struct Change {
    current: Password,
    next: Password,
}
async fn change(
    auth: Auth<Principal>,
    Valid(form): Valid<Change>,
) -> laravel::Result<&'static str> {
    Accounts::change_password(&auth, &form.current, &form.next).await?;
    Ok("changed")
}

async fn selected(auth: Auth<Principal>) -> laravel::Result<String> {
    let p = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    let password = Password::from("synthetic-selected-password".to_owned());
    let id = accounts::create_local(&p, site(B), create(99, "selected", &password, MEMBER)).await?;
    Ok(id.to_string())
}

fn fixture() -> Application {
    let path = std::path::PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let topology = Topology::load(&path).unwrap();
    app::app::configure(Env::from_process(), topology, None, false, path)
        .unwrap()
        .with_env("SESSION_DRIVER", "memory")
        .with_env("BCRYPT_ROUNDS", "4")
        .with_middleware(|mw, _| {
            mw.web(|web| {
                web.prepend(fixture_scope);
            });
        })
        .with_routing(|routing, _| {
            routing.web(|r| {
                r.post("/{scope}/login/local", login);
                r.post("/{scope}/login/shared", login);
                r.get("/{scope}/who", who);
                r.post("/{scope}/change", change);
                r.post("/{scope}/selected", selected);
            });
        })
        .create()
}

// Used solely to seed and inspect the domain within the isolated test.
// Actual HTTP authentication and authorization are exercised separately below.
async fn fixture_principal(scope: Scope, namespace: LoginNamespace, login: &str) -> Principal {
    accounts::with_request_scope(scope);
    accounts::with_login_namespace(namespace);
    Accounts.find_for_login(login).await.unwrap().unwrap()
}

#[laravel::test]
#[ignore = "requires the disposable PostgreSQL topology from scripts/check-postgres.sh"]
async fn postgres_accounts() -> laravel::Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let app = fixture();
    let (control, a_shared, b_shared) = app
        .scope(async || -> laravel::Result<_> {
            let password = Password::from(OWNER.to_owned());
            let control_id =
                accounts::bootstrap_control(create(10, "owner", &password, Grants::ADMINISTRATOR))
                    .await?;
            assert_eq!(control_id, 1);
            assert_eq!(
                accounts::bootstrap_control(create(10, "owner", &password, Grants::ADMINISTRATOR))
                    .await?,
                control_id
            );
            assert!(
                accounts::bootstrap_control(create(11, "other", &password, Grants::ADMINISTRATOR))
                    .await
                    .is_err()
            );
            let control = fixture_principal(Scope::Control, LoginNamespace::Local, "owner").await;
            let a_pw = Password::from(LOCAL_A.to_owned());
            let b_pw = Password::from(LOCAL_B.to_owned());
            assert_eq!(
                accounts::create_local(
                    &control,
                    site(A),
                    create(20, "owner", &a_pw, Grants::ADMINISTRATOR)
                )
                .await?,
                1
            );
            assert_eq!(
                accounts::create_local(&control, site(B), create(30, "owner", &b_pw, MEMBER))
                    .await?,
                1
            );
            let local = fixture_principal(site(A), LoginNamespace::Local, "owner").await;
            assert_ne!(local.auth_id(), control.auth_id());
            assert!(
                accounts::create_local(&local, site(B), create(31, "outside", &b_pw, MEMBER))
                    .await
                    .is_err()
            );
            let shared_pw = Password::from(SHARED.to_owned());
            accounts::create_shared_identity(&control, id(40), "owner-shared", &shared_pw).await?;
            accounts::create_shared_identity(&control, id(40), "owner-shared", &shared_pw).await?;
            assert!(
                accounts::create_shared_identity(&control, id(41), "owner-shared", &shared_pw)
                    .await
                    .is_err()
            );
            let a_shared = accounts::create_linked(
                &control,
                Uuid::parse_str(A).unwrap(),
                id(50),
                id(40),
                EDITOR,
            )
            .await?;
            let b_shared = accounts::create_linked(
                &control,
                Uuid::parse_str(B).unwrap(),
                id(60),
                id(40),
                MEMBER,
            )
            .await?;
            assert_eq!(
                accounts::create_linked(
                    &control,
                    Uuid::parse_str(A).unwrap(),
                    id(50),
                    id(40),
                    EDITOR
                )
                .await?,
                a_shared
            );
            assert!(
                accounts::create_linked(
                    &control,
                    Uuid::parse_str(A).unwrap(),
                    id(51),
                    id(40),
                    MEMBER
                )
                .await
                .is_err()
            );
            assert!(
                accounts::create_linked(
                    &control,
                    Uuid::parse_str(A).unwrap(),
                    id(50),
                    id(40),
                    MEMBER
                )
                .await
                .is_err()
            );
            // Equal local account IDs and a same-name credential in another
            // namespace remain distinct. No name-based linking or authorization.
            accounts::create_local(&control, site(A), create(70, "owner-shared", &a_pw, MEMBER))
                .await?;
            let a = control.clone();
            let b = control.clone();
            let one = laravel::task::spawn(async move {
                accounts::create_local(
                    &a,
                    site(A),
                    create(
                        80,
                        "concurrent",
                        &Password::from(LOCAL_A.to_owned()),
                        MEMBER,
                    ),
                )
                .await
            });
            let two = laravel::task::spawn(async move {
                accounts::create_local(
                    &b,
                    site(A),
                    create(
                        80,
                        "concurrent",
                        &Password::from(LOCAL_A.to_owned()),
                        MEMBER,
                    ),
                )
                .await
            });
            assert_eq!(one.await.unwrap()?, two.await.unwrap()?);
            Ok((control, a_shared, b_shared))
        })
        .await?;

    let control_session = app
        .post("/control/login/local")
        .json(json!({"login":"owner","password":OWNER}))
        .await;
    control_session.assert_ok().assert_see("1:owner");
    let a_local = app
        .post("/a/login/local")
        .json(json!({"login":"owner","password":LOCAL_A}))
        .await;
    a_local.assert_ok().assert_see("1:owner");
    let b_local = app
        .post("/b/login/local")
        .json(json!({"login":"owner","password":LOCAL_B}))
        .await;
    b_local.assert_ok().assert_see("1:owner");
    app.post("/b/login/local")
        .json(json!({"login":"owner","password":LOCAL_A}))
        .await
        .assert_unprocessable();
    app.post("/control/login/shared")
        .json(json!({"login":"owner-shared","password":SHARED}))
        .await
        .assert_unprocessable();
    app.post("/a/login/local")
        .json(json!({"login":"owner-shared","password":SHARED}))
        .await
        .assert_unprocessable();
    app.post("/a/login/local")
        .json(json!({"login":"owner-shared","password":LOCAL_A}))
        .await
        .assert_ok();
    let a = app
        .post("/a/login/shared")
        .json(json!({"login":"owner-shared","password":SHARED}))
        .await;
    let b = app
        .post("/b/login/shared")
        .json(json!({"login":"owner-shared","password":SHARED}))
        .await;
    a.assert_ok();
    b.assert_ok();
    app.get("/a/who")
        .with_cookies_from(&a)
        .await
        .assert_ok()
        .assert_see(&format!("{a_shared}:owner-shared:false:true"));
    app.get("/b/who")
        .with_cookies_from(&b)
        .await
        .assert_ok()
        .assert_see(&format!("{b_shared}:owner-shared:true:false"));
    app.post("/a/selected")
        .with_cookies_from(&a)
        .json(json!({}))
        .await
        .assert_forbidden();
    app.post("/a/selected")
        .with_cookies_from(&a_local)
        .json(json!({}))
        .await
        .assert_forbidden();
    // The native guard invalidates an unresolvable session; do this
    // after verifying the original site's authorization behavior.
    app.get("/b/who")
        .with_cookies_from(&a_local)
        .await
        .assert_unauthorized();
    app.post("/control/selected")
        .with_cookies_from(&control_session)
        .json(json!({}))
        .await
        .assert_ok();
    app.post("/control/selected")
        .with_cookies_from(&control_session)
        .json(json!({}))
        .await
        .assert_ok();

    app.scope(async || accounts::set_grants(&control, site(A), a_shared, MEMBER).await)
        .await?;
    app.get("/a/who")
        .with_cookies_from(&a)
        .await
        .assert_ok()
        .assert_see(&format!("{a_shared}:owner-shared:true:false"));
    app.scope(async || {
        accounts::set_account_enabled(&control, site(A), a_shared, false).await?;
        accounts::set_account_enabled(&control, site(A), a_shared, true).await
    })
    .await?;
    // Even a disable/enable pair between requests invalidates old access.
    app.get("/a/who")
        .with_cookies_from(&a)
        .await
        .assert_unauthorized();
    app.get("/b/who").with_cookies_from(&b).await.assert_ok();
    let a = app
        .post("/a/login/shared")
        .json(json!({"login":"owner-shared","password":SHARED}))
        .await;
    a.assert_ok();
    let changed = app
        .post("/a/change")
        .with_cookies_from(&a)
        .json(json!({"current":SHARED,"next":CHANGED}))
        .await;
    changed.assert_ok();
    app.get("/b/who")
        .with_cookies_from(&b)
        .await
        .assert_unauthorized();
    app.get("/a/who")
        .with_cookies_from(&changed)
        .await
        .assert_ok();
    app.post("/b/login/shared")
        .json(json!({"login":"owner-shared","password":SHARED}))
        .await
        .assert_unprocessable();
    let b = app
        .post("/b/login/shared")
        .json(json!({"login":"owner-shared","password":CHANGED}))
        .await;
    b.assert_ok();
    app.scope(async || {
        accounts::unlink_shared(&control, Uuid::parse_str(A).unwrap(), a_shared).await
    })
    .await?;
    app.get("/a/who")
        .with_cookies_from(&changed)
        .await
        .assert_unauthorized();
    app.get("/b/who").with_cookies_from(&b).await.assert_ok();
    app.scope(async || {
        accounts::set_credential_enabled(&control, Scope::Control, id(40), false).await?;
        accounts::set_credential_enabled(&control, Scope::Control, id(40), true).await
    })
    .await?;
    app.get("/b/who")
        .with_cookies_from(&b)
        .await
        .assert_unauthorized();
    app.get("/b/who")
        .with_cookies_from(&b_local)
        .await
        .assert_ok();
    app.get("/control/who")
        .with_cookies_from(&control_session)
        .await
        .assert_ok();

    // Native hash accepts the first 72 bytes; the owning login and current
    // password wrappers must reject extra bytes instead of truncating them.
    let long = "\u{0634}".repeat(MAX_PASSWORD_BYTES / 2);
    app.scope(async || {
        accounts::create_local(
            &control,
            site(B),
            create(90, "byte-boundary", &Password::from(long.clone()), MEMBER),
        )
        .await
    })
    .await?;
    let boundary = app
        .post("/b/login/local")
        .json(json!({"login":"byte-boundary","password":long}))
        .await;
    boundary.assert_ok();
    app.post("/b/login/local")
        .json(json!({"login":"byte-boundary","password":format!("{long}x")}))
        .await
        .assert_unprocessable();
    app.post("/b/change")
        .with_cookies_from(&boundary)
        .json(json!({"current":format!("{long}x"),"next":CHANGED}))
        .await
        .assert_unprocessable();
    Ok(())
}
