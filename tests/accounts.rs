// SPDX-License-Identifier: MPL-2.0
//! Real PostgreSQL and native middleware/guard regression. Test routes are
//! compiled only into this integration test, not the AChrix application.
#[path = "support/oauth.rs"]
mod oauth;
#[path = "support/site_fixture.rs"]
mod site_fixture;
use CreationOutcome::{Created, CurrentStateMatches};
use app::{
    accounts::{self, Accounts, CreateAccount, CreationOutcome, Grants, LoginNamespace, Principal},
    config::topology::{Scope, Topology, database_connection},
};
use laravel::{
    auth::{Auth, Authenticatable, UserProvider},
    config::Env,
    context, db,
    foundation::ApplicationBuilder,
    hash::{MAX_PASSWORD_BYTES, Password, PasswordHash},
    http::{Next, middleware},
    prelude::*,
    task,
    testing::{MakesConsoleRequests, MakesHttpRequests, TestRequest, TestResponse},
    time::ToSpan,
};
use serde_json::json;
use site_fixture::fixture_connection;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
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
    theme_author: false,
    media_select: false,
};
const EDITOR: Grants = Grants {
    administrator: false,
    content_read: false,
    draft_edit: true,
    theme_author: false,
    media_select: false,
};

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
// Only the admission tests join the actual product runtime pool. All
// direct fixture observations use the independent owner connection.
fn domain_connection(scope: Scope) -> laravel::Result<db::Connection> {
    match scope {
        Scope::Control => database_connection(scope),
        Scope::Site(site) => {
            let config = laravel::config();
            let pool = config.section::<Topology>().site_data_pool(site)?;
            db::connection(&format!("site-runtime:{pool}"))
        }
    }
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
    context::add_hidden("fixture.pause", request.path().contains("/held-"));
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
async fn login(auth: Auth<Principal>, request: laravel::http::Request) -> laravel::Result<String> {
    let network = request.ip_network();
    let form: Login = request.validate().await?;
    let principal = Accounts::login(&auth, &network, &form.login, &form.password).await?;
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
    Ok(match id {
        Created(id) => format!("created:{id}"),
        CurrentStateMatches(id) => format!("retained:{id}"),
    })
}

#[laravel::input]
#[validate(anyone)]
struct PendingCreation {
    key: u64,
    site: Option<String>,
}

async fn pending_create(
    auth: Auth<Principal>,
    Valid(form): Valid<PendingCreation>,
) -> laravel::Result<&'static str> {
    let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    let target = if actor.scope() == Scope::Control {
        form.site.as_deref().map(site).unwrap_or_else(|| site(B))
    } else {
        actor.scope()
    };
    let login = format!("admission-{}", form.key);
    accounts::create_local(
        &actor,
        target,
        create(
            form.key.into(),
            &login,
            &Password::from(LOCAL_A.to_owned()),
            MEMBER,
        ),
    )
    .await?;
    Ok("created")
}

async fn pending_link(auth: Auth<Principal>) -> laravel::Result<&'static str> {
    let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    accounts::create_linked(
        &actor,
        Uuid::parse_str(B).unwrap(),
        id(121),
        id(120),
        MEMBER,
    )
    .await?;
    Ok("linked")
}

fn fixture_routes(builder: ApplicationBuilder, rounds: &str) -> Application {
    builder
        .with_env("SESSION_DRIVER", "memory")
        .with_env("CACHE_STORE", "memory")
        .with_env("BCRYPT_ROUNDS", rounds)
        .with_middleware(|mw, _| {
            mw.web(|web| {
                // This older fixture deliberately exercises native memory sessions.
                web.remove::<app::sites::ingress::verified_management>();
                web.remove::<app::sessions::ScopedCookies>();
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
                r.post("/{scope}/pending-create", pending_create);
                r.post("/{scope}/pending-link", pending_link);
                r.post("/{scope}/held-change", change);
                r.post("/{scope}/held-login/local", login);
            });
        })
        .create()
}

fn fixture() -> Application {
    let path = std::path::PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let topology = Topology::load(&path).unwrap();
    fixture_routes(
        app::app::configure(Env::from_process(), topology, None, false, path).unwrap(),
        "4",
    )
}

// A test-only provider decorator delegates every operation to Accounts.
// The checkpoint is available only in this synthetic in-process fixture.
#[derive(Default)]
struct Pause {
    entered: AtomicBool,
    released: AtomicBool,
}
impl Pause {
    async fn entered(&self) -> laravel::Result<()> {
        task::timeout(8.seconds(), async {
            while !self.entered.load(Ordering::Acquire) {
                task::sleep(10.milliseconds()).await;
            }
        })
        .await
    }
    async fn after_write(&self) -> laravel::Result<()> {
        self.entered.store(true, Ordering::Release);
        task::timeout(8.seconds(), async {
            while !self.released.load(Ordering::Acquire) {
                task::sleep(10.milliseconds()).await;
            }
        })
        .await
    }
    fn release(&self) {
        self.released.store(true, Ordering::Release);
    }
}
struct PausedProvider(Arc<Pause>);
impl UserProvider for PausedProvider {
    type User = Principal;
    async fn find(&self, id: &String) -> laravel::Result<Option<Principal>> {
        Accounts.find(id).await
    }
    async fn find_for_login(&self, login: &str) -> laravel::Result<Option<Principal>> {
        Accounts.find_for_login(login).await
    }
    async fn update_password(
        &self,
        user: &Principal,
        password: &PasswordHash,
    ) -> laravel::Result<()> {
        Accounts.update_password(user, password).await?;
        if context::get_hidden::<bool>("fixture.pause").unwrap_or(false) {
            self.0.after_write().await?;
        }
        Ok(())
    }
    async fn update_remember_token(&self, user: &Principal, token: &str) -> laravel::Result<()> {
        Accounts.update_remember_token(user, token).await
    }
}

fn controlled_fixture(rounds: &str) -> (Application, Arc<Pause>) {
    let path = std::path::PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let topology = Topology::load(&path).unwrap();
    let database = topology.database(None).unwrap();
    let lease_directory = app::lifecycle::SiteLeaseDirectory::for_topology(&path).unwrap();
    let pause = Arc::new(Pause::default());
    let provider = PausedProvider(pause.clone());
    let builder = Application::configure()
        .replace_env(Env::from_process())
        .with_config(move |config, _| {
            config.set(topology);
            config.set(database);
            config.set(lease_directory);
        })
        .with_services(move |services| {
            services.instance(provider);
        })
        .with_auth(|auth, _| {
            auth.session::<PausedProvider>();
        });
    (fixture_routes(builder, rounds), pause)
}

// Hold the existing owner gate until PostgreSQL confirms the pending
// authenticated request is waiting, then commit the authorized state change.
// No timings are used to guess whether the operation reached admission.
async fn gated_request(
    app: &Application,
    target: Scope,
    owner_gate: bool,
    request: TestRequest,
    change: impl AsyncFnOnce() -> laravel::Result<()>,
) -> laravel::Result<TestResponse> {
    app.scope(async || {
        let conn = if owner_gate { database_connection(target)? } else { domain_connection(target)? };
        let mut tx = conn.begin().await?;
        match target {
            Scope::Control => { tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE").scalar::<bool>().await?; }
            Scope::Site(site) => {
                let key=site.to_string();
                if owner_gate {
                    db::query!(tx,"SELECT placement_epoch FROM site_enrollments WHERE site_id={key}::uuid FOR UPDATE").scalar::<i64>().await?;
                } else {
                    let config=laravel::config();
                    let topology=config.section::<Topology>();
                    let pool=topology.site_data_pool(site)?.to_string();
                    let installation=topology.identity(Scope::Control).to_string();
                    let control=db::connection("control")?;
                    let claim=db::query!(control,"SELECT instance_id::text AS instance,placement FROM site_data_pools WHERE id={pool}::uuid").select_one().await?.unwrap();
                    let instance=claim.try_get::<String>("instance")?;
                    let placement=claim.try_get::<String>("placement")?;
                    assert_eq!(db::query!(tx,"SELECT public.achrix_lock_site({key}::uuid,{pool}::uuid,{installation}::uuid,{instance}::uuid,{placement},1,true)").scalar::<bool>().await?,Some(true));
                }
                db::query!(tx,"SELECT set_config('achrix.site_id',{key},true)").scalar::<String>().await?;
            }
        }
        let pending = task::spawn(async move { request.await });
        task::timeout(8.seconds(), async {
            loop {
                let waiting = tx.query("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted AND pid IS NOT NULL AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))")
                    .scalar::<bool>().await?.unwrap_or(false);
                if waiting { return Ok::<(), laravel::Error>(()); }
                task::sleep(10.milliseconds()).await;
            }
        }).await??;
        tx.scope(async |_| change().await).await?;
        tx.commit().await?;
        Ok(task::timeout(8.seconds(), pending).await??)
    }).await
}

async fn assert_absent(app: &Application, scope: Scope, keys: &[u128]) -> laravel::Result<()> {
    app.scope(async || {
        let conn = fixture_connection(scope)?;
        for key in keys {
            let key = id(*key).to_string();
            assert_eq!(
                db::query!(
                    conn,
                    "SELECT count(*) FROM accounts WHERE creation_id={key}::uuid"
                )
                .scalar::<i64>()
                .await?,
                Some(0)
            );
            assert_eq!(
                db::query!(
                    conn,
                    "SELECT count(*) FROM credentials WHERE id={key}::uuid"
                )
                .scalar::<i64>()
                .await?,
                Some(0)
            );
        }
        Ok(())
    })
    .await
}

// Cancel an actual admitted domain mutation after its credential insert,
// while PostgreSQL blocks the account insert. Use one runtime connection
// only in this fixture to make cleanup/reacquisition deterministic.
async fn cancellation_regression(control: &Principal) -> laravel::Result<()> {
    let path = std::path::PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let topology = Topology::load(&path)?;
    let mut database = topology.database(None)?;
    let pool = topology.site_data_pool(Uuid::parse_str(A).unwrap())?;
    database
        .connections
        .get_mut(&format!("site-runtime:{pool}"))
        .unwrap()
        .max_connections = 1;
    let app = fixture_routes(
        app::app::configure(Env::from_process(), topology, None, false, path)?.with_config(
            move |config, _| {
                config.set(database);
            },
        ),
        "4",
    );
    let key = 118;
    app.scope(async || {
        let runtime = domain_connection(site(A))?;
        let owner = database_connection(site(A))?;
        let mut gate = owner.begin().await?;
        // SHARE permits the admission checks and account reads, but
        // conflicts with the RowExclusiveLock for the account insertion.
        gate.query("LOCK TABLE public.accounts IN SHARE MODE").statement().await?;
        let actor = control.clone();
        let pending = task::spawn(async move {
            accounts::create_local(&actor, site(A), create(key, "cancelled-admission", &Password::from(LOCAL_A.to_owned()), MEMBER)).await
        });
        let blocked = task::timeout(8.seconds(), async {
            loop {
                if let Some(pid) = gate.query("SELECT pid FROM pg_locks WHERE relation='public.accounts'::regclass AND mode='RowExclusiveLock' AND NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid))").scalar::<i32>().await? {
                    return Ok::<i32, laravel::Error>(pid);
                }
                task::sleep(10.milliseconds()).await;
            }
        }).await;
        // Do not leave a detached mutation running even on fixture failure.
        pending.abort();
        assert!(pending.await.expect_err("cancelled domain operation").is_cancelled());
        gate.rollback().await?;
        let blocked = blocked??;
        // The native transaction must be rolled back/discarded, the
        // enrollment gate released, and the only runtime slot usable.
        task::timeout(8.seconds(), async {
            assert_eq!(runtime.query("SELECT public.achrix_current_site() IS NULL").scalar::<bool>().await?,Some(true));
            assert_eq!(runtime.query("SELECT count(*) FROM accounts").scalar::<i64>().await?,Some(0));
            loop {
                if !db::query!(owner, "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE pid={blocked} AND relation='public.site_enrollments'::regclass)").scalar::<bool>().await?.unwrap_or(false) {
                    break;
                }
                task::sleep(10.milliseconds()).await;
            }
            Ok::<(), laravel::Error>(())
        }).await??;
        Ok::<(), laravel::Error>(())
    }).await?;
    assert_absent(&app, site(A), &[key]).await?;
    app.scope(async || {
        let password = Password::from(LOCAL_A.to_owned());
        let Created(account) = accounts::create_local(
            control,
            site(A),
            create(key, "cancelled-admission", &password, MEMBER),
        )
        .await?
        else {
            panic!("cancelled creation must not retain a receipt");
        };
        assert_eq!(
            accounts::create_local(
                control,
                site(A),
                create(key, "cancelled-admission", &password, MEMBER)
            )
            .await?,
            CurrentStateMatches(account)
        );
        Ok::<(), laravel::Error>(())
    })
    .await?;
    println!(
        "PASS: cancelled actual account mutation rolls back credential and account, clears tenant context and enrollment gate, exact retry succeeds"
    );
    Ok(())
}

async fn admission_regression(app: &Application, control: &Principal) -> laravel::Result<()> {
    let (local_id, control_id) = app
        .scope(async || -> laravel::Result<_> {
            let pw = Password::from(LOCAL_A.to_owned());
            let Created(local_id) = accounts::create_local(
                control,
                site(A),
                create(100, "site-admission", &pw, Grants::ADMINISTRATOR),
            )
            .await?
            else {
                panic!("expected fixture account")
            };
            let Created(control_id) = accounts::create_local(
                control,
                Scope::Control,
                create(101, "control-admission", &pw, Grants::ADMINISTRATOR),
            )
            .await?
            else {
                panic!("expected fixture account")
            };
            accounts::create_shared_identity(control, id(120), "link-admission", &pw).await?;
            Ok((local_id, control_id))
        })
        .await?;
    let local = app
        .post("/a/login/local")
        .json(json!({"login":"site-admission","password":LOCAL_A}))
        .await;
    local.assert_ok();
    let operator = app
        .post("/control/login/local")
        .json(json!({"login":"control-admission","password":LOCAL_A}))
        .await;
    operator.assert_ok();
    let primary = app
        .post("/control/login/local")
        .json(json!({"login":"owner","password":OWNER}))
        .await;
    primary.assert_ok();
    // Preserve the normal not-found outcome for missing/disabled sites,
    // without treating them as provisioning candidates. A disabled site
    // remains a retained pool owner, even if its protected binding differs.
    let absent = id(114).to_string();
    app.post("/control/pending-create")
        .with_cookies_from(&primary)
        .json(json!({"key":114,"site":absent}))
        .await
        .assert_not_found();
    let old_pool: String = app.scope(async || {
        let control = db::connection("control")?;
        let pool = control.query("SELECT data_pool_id::text FROM sites WHERE id='10000000-0000-4000-8000-000000000003'").scalar().await?
            .ok_or_else(|| laravel::Error::msg("Missing fixture site"))?;
        let drifted = id(115).to_string();
        db::query!(control, "INSERT INTO site_data_pools VALUES ({drifted}::uuid,{drifted}::uuid,'dedicated')").insert().await?;
        db::query!(control, "UPDATE sites SET enabled=false,data_pool_id={drifted}::uuid WHERE id={B}::uuid").statement().await?;
        Ok::<String, laravel::Error>(pool)
    }).await?;
    app.post("/control/pending-create")
        .with_cookies_from(&primary)
        .json(json!({"key":115}))
        .await
        .assert_not_found();
    app.scope(async || {
        let control = db::connection("control")?;
        db::query!(
            control,
            "UPDATE sites SET enabled=true,data_pool_id={old_pool}::uuid WHERE id={B}::uuid"
        )
        .statement()
        .await?;
        let drifted = id(115).to_string();
        db::query!(
            control,
            "DELETE FROM site_data_pools WHERE id={drifted}::uuid"
        )
        .statement()
        .await?;
        Ok::<(), laravel::Error>(())
    })
    .await?;
    assert_absent(app, site(B), &[114, 115]).await?;
    app.scope(async || {
        let target = site(B);
        let conn = domain_connection(target)?;
        let password = Password::from(LOCAL_A.to_owned());
        let mut tx = conn.begin().await?;
        let result = tx
            .scope(async |_| {
                accounts::create_local(
                    control,
                    target,
                    create(116, "nested-unadmitted", &password, MEMBER),
                )
                .await
            })
            .await;
        assert!(
            result
                .expect_err("unadmitted nested operation refused")
                .to_string()
                .contains("Nested tenant operation")
        );
        tx.rollback().await?;
        let mut tx = conn.begin().await?;
        db::query!(tx, "SELECT set_config('achrix.site_id',{A},true)")
            .scalar::<String>()
            .await?;
        let result = tx
            .scope(async |_| {
                accounts::create_local(
                    control,
                    target,
                    create(117, "nested-wrong-tenant", &password, MEMBER),
                )
                .await
            })
            .await;
        assert!(
            result
                .expect_err("cross-tenant nested operation refused")
                .to_string()
                .contains("Cannot change tenant")
        );
        tx.rollback().await?;
        assert_eq!(
            conn.query("SELECT public.achrix_current_site() IS NULL")
                .scalar::<bool>()
                .await?,
            Some(true)
        );
        Ok::<(), laravel::Error>(())
    })
    .await?;
    assert_absent(app, site(B), &[116, 117]).await?;
    println!(
        "PASS: actual account mutation refuses unadmitted or wrong-site nested context and retains no account or credential effect"
    );
    println!(
        "PASS: absent and disabled sites retain ordinary runtime not-found behavior without admitting writes"
    );
    let response = gated_request(
        app,
        site(A),
        false,
        app.post("/a/pending-create")
            .with_cookies_from(&local)
            .json(json!({"key":110})),
        async || accounts::set_grants(control, site(A), local_id, MEMBER).await,
    )
    .await?;
    response.assert_forbidden();
    app.scope(async || {
        accounts::set_grants(control, site(A), local_id, Grants::ADMINISTRATOR).await
    })
    .await?;
    let response = gated_request(
        app,
        site(A),
        false,
        app.post("/a/pending-create")
            .with_cookies_from(&local)
            .json(json!({"key":111})),
        async || accounts::set_account_enabled(control, site(A), local_id, false).await,
    )
    .await?;
    response.assert_forbidden();
    let response = gated_request(
        app,
        site(B),
        false,
        app.post("/control/pending-create")
            .with_cookies_from(&operator)
            .json(json!({"key":112})),
        async || accounts::set_credential_enabled(control, Scope::Control, id(101), false).await,
    )
    .await?;
    response.assert_forbidden();
    let response = gated_request(
        app,
        site(B),
        false,
        app.post("/control/pending-link")
            .with_cookies_from(&primary)
            .json(json!({})),
        async || accounts::set_credential_enabled(control, Scope::Control, id(120), false).await,
    )
    .await?;
    response.assert_status(404);
    // A real already-waiting owning operation cannot admit against a
    // newly fenced physical epoch merely because its earlier readiness
    // observation was valid. The fixture changes only the disposable
    // site enrollment; Control still retains the previous assignment.
    let response = gated_request(
        app,
        site(B),
        true,
        app.post("/control/pending-create")
            .with_cookies_from(&primary)
            .json(json!({"key":113})),
        async || {
            database_connection(site(B))?
                .query("UPDATE site_enrollments SET placement_epoch=2")
                .statement()
                .await?;
            Ok(())
        },
    )
    .await?;
    response.assert_status(500);
    app.scope(async || {
        database_connection(site(B))?
            .query("UPDATE site_enrollments SET placement_epoch=1")
            .statement()
            .await?;
        Ok::<(), laravel::Error>(())
    })
    .await?;
    assert_absent(app, site(A), &[110, 111]).await?;
    assert_absent(app, site(B), &[112, 113, 121]).await?;
    app.get("/control/who")
        .with_cookies_from(&primary)
        .await
        .assert_ok();
    app.scope(async || {
        accounts::set_account_enabled(control, site(A), local_id, true).await?;
        accounts::set_credential_enabled(control, Scope::Control, id(101), true).await?;
        accounts::set_credential_enabled(control, Scope::Control, id(120), true).await?;
        // Verify the authorized operator retains its stable identity.
        let conn = db::connection("control")?;
        let key = id(101).to_string();
        assert_eq!(
            db::query!(
                conn,
                "SELECT id FROM accounts WHERE creation_id={key}::uuid"
            )
            .scalar::<i64>()
            .await?,
            Some(control_id)
        );
        Ok::<(), laravel::Error>(())
    })
    .await?;
    app.post("/control/pending-create")
        .with_cookies_from(&primary)
        .json(json!({"key":113}))
        .await
        .assert_ok();
    app.post("/control/pending-link")
        .with_cookies_from(&primary)
        .json(json!({}))
        .await
        .assert_ok();
    println!(
        "PASS: native authenticated admission after owner-gate waits; retained effects verified"
    );
    Ok(())
}

async fn credential_regression(app: &Application, control: &Principal) -> laravel::Result<()> {
    app.scope(async || {
        let pw = Password::from(LOCAL_A.to_owned());
        for (key, login) in [
            (130, "revision-local"),
            (131, "revision-rehash"),
            (132, "rehash-normal"),
        ] {
            accounts::create_local(control, site(B), create(key, login, &pw, MEMBER)).await?;
        }
        Ok::<(), laravel::Error>(())
    })
    .await?;
    let (auth_app, pause) = controlled_fixture("4");
    let session = auth_app
        .post("/b/login/local")
        .json(json!({"login":"revision-local","password":LOCAL_A}))
        .await;
    session.assert_ok();
    let other = auth_app
        .post("/b/login/local")
        .json(json!({"login":"revision-local","password":LOCAL_A}))
        .await;
    other.assert_ok();
    let held = auth_app
        .post("/b/held-change")
        .with_cookies_from(&session)
        .json(json!({"current":LOCAL_A,"next":CHANGED}));
    let pending = auth_app
        .scope(async || task::spawn(async move { held.await }))
        .await;
    pause.entered().await?;
    let renewed = auth_app
        .post("/b/login/local")
        .json(json!({"login":"revision-local","password":CHANGED}))
        .await;
    renewed.assert_ok();
    let latest = auth_app
        .post("/b/change")
        .with_cookies_from(&renewed)
        .json(json!({"current":CHANGED,"next":LOCAL_B}))
        .await;
    latest.assert_ok();
    pause.release();
    let superseded = task::timeout(8.seconds(), pending).await??;
    superseded.assert_conflict();
    auth_app
        .get("/b/who")
        .with_cookies_from(&superseded)
        .await
        .assert_unauthorized();
    auth_app
        .get("/b/who")
        .with_cookies_from(&other)
        .await
        .assert_unauthorized();
    auth_app
        .get("/b/who")
        .with_cookies_from(&latest)
        .await
        .assert_ok();
    let (rehash_app, pause) = controlled_fixture("5");
    let normal = rehash_app
        .post("/b/login/local")
        .json(json!({"login":"rehash-normal","password":LOCAL_A}))
        .await;
    normal.assert_ok();
    rehash_app
        .get("/b/who")
        .with_cookies_from(&normal)
        .await
        .assert_ok();
    let held = rehash_app
        .post("/b/held-login/local")
        .json(json!({"login":"revision-rehash","password":LOCAL_A}));
    let pending = rehash_app
        .scope(async || task::spawn(async move { held.await }))
        .await;
    pause.entered().await?;
    let current = rehash_app
        .post("/b/login/local")
        .json(json!({"login":"revision-rehash","password":LOCAL_A}))
        .await;
    current.assert_ok();
    let latest = rehash_app
        .post("/b/change")
        .with_cookies_from(&current)
        .json(json!({"current":LOCAL_A,"next":CHANGED}))
        .await;
    latest.assert_ok();
    pause.release();
    let superseded = task::timeout(8.seconds(), pending).await??;
    superseded.assert_unprocessable();
    rehash_app
        .get("/b/who")
        .with_cookies_from(&superseded)
        .await
        .assert_unauthorized();
    rehash_app
        .get("/b/who")
        .with_cookies_from(&latest)
        .await
        .assert_ok();
    rehash_app
        .get("/b/who")
        .with_cookies_from(&normal)
        .await
        .assert_ok();
    app.scope(async || {
        let conn = fixture_connection(site(B))?;
        for (key, revision) in [(130, 3), (131, 3), (132, 2)] {
            let key = id(key).to_string();
            assert_eq!(
                db::query!(
                    conn,
                    "SELECT hash_revision FROM credentials WHERE id={key}::uuid"
                )
                .scalar::<i64>()
                .await?,
                Some(revision)
            );
        }
        Ok::<(), laravel::Error>(())
    })
    .await?;
    println!(
        "PASS: native password change and automatic rehash retain only current credential revision"
    );
    Ok(())
}

async fn reconciliation_regression(app: &Application, control: &Principal) -> laravel::Result<()> {
    let local = app
        .scope(async || -> laravel::Result<_> {
            let pw = Password::from(LOCAL_A.to_owned());
            let Created(local) =
                accounts::create_local(control, site(B), create(140, "retry-local", &pw, MEMBER))
                    .await?
            else {
                panic!("expected fresh local")
            };
            Ok(local)
        })
        .await?;
    let session = app
        .post("/b/login/local")
        .json(json!({"login":"retry-local","password":LOCAL_A}))
        .await;
    session.assert_ok();
    let changed = app
        .post("/b/change")
        .with_cookies_from(&session)
        .json(json!({"current":LOCAL_A,"next":CHANGED}))
        .await;
    changed.assert_ok();
    app.scope(async || {
        accounts::set_grants(control, site(B), local, EDITOR).await?;
        let old = Password::from(LOCAL_A.to_owned());
        let current = Password::from(CHANGED.to_owned());
        assert!(accounts::create_local(control,site(B),create(140,"retry-local",&old,MEMBER)).await.is_err());
        assert_eq!(accounts::create_local(control,site(B),create(140,"retry-local",&current,EDITOR)).await?,CurrentStateMatches(local));
        assert!(accounts::create_local(control,site(B),create(141,"retry-local",&current,EDITOR)).await.is_err());
        let old_shared = Password::from(SHARED.to_owned());
        assert!(accounts::create_shared_identity(control,id(40),"owner-shared",&old_shared).await.is_err());
        assert_eq!(accounts::create_shared_identity(control,id(40),"owner-shared",&current).await?,CurrentStateMatches(id(40)));
        // A removed membership stays removed; the original creation ID
        // cannot restore an obsolete link or its grants.
        assert!(accounts::create_linked(control,Uuid::parse_str(A).unwrap(),id(50),id(40),EDITOR).await.is_err());
        let conn = fixture_connection(site(B))?;
        assert_eq!(conn.query("SELECT count(*) FROM credentials WHERE login='retry-local'").scalar::<i64>().await?,Some(1));
        let conn = fixture_connection(site(A))?;
        let key = id(50).to_string();
        assert_eq!(db::query!(conn,"SELECT count(*) FROM accounts WHERE creation_id={key}::uuid AND shared_credential_id IS NULL").scalar::<i64>().await?,Some(1));
        Ok::<(), laravel::Error>(())
    }).await?;
    app.get("/b/who")
        .with_cookies_from(&changed)
        .await
        .assert_ok();
    println!(
        "PASS: typed creation/current-state outcomes preserve evolved credentials and memberships"
    );
    Ok(())
}

// Used solely to seed and inspect the domain within the isolated test.
// Actual HTTP authentication and authorization are exercised separately below.
async fn fixture_principal(scope: Scope, namespace: LoginNamespace, login: &str) -> Principal {
    accounts::with_request_scope(scope);
    accounts::with_login_namespace(namespace);
    Accounts.find_for_login(login).await.unwrap().unwrap()
}

#[laravel::test]
#[ignore = "requires a registered disposable site with a deliberately invalid runtime profile"]
async fn postgres_runtime_refusal() -> laravel::Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let expected = std::env::var("ACHRIX_TEST_RUNTIME_REFUSAL").unwrap();
    let path = std::path::PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let app =
        app::app::configure_serving(Env::from_process(), Topology::load(&path)?, path)?.create();
    app.scope(async || {
        accounts::with_request_scope(site(A));
        accounts::with_login_namespace(LoginNamespace::Local);
        let error = Accounts
            .find_for_login("owner")
            .await
            .err()
            .expect("ordinary serving must refuse the invalid runtime profile");
        assert!(error.to_string().contains(&expected), "{error}");
        Ok::<(), laravel::Error>(())
    })
    .await?;
    println!("PASS: ordinary serving refuses invalid native runtime authority");
    Ok(())
}

#[laravel::test]
#[ignore = "requires the retained disposable site after runtime password rotation"]
async fn postgres_rotated_runtime() -> laravel::Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let path = std::path::PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let app =
        app::app::configure_serving(Env::from_process(), Topology::load(&path)?, path)?.create();
    app.scope(async || {
        let principal = fixture_principal(site(A), LoginNamespace::Local, "owner").await;
        let recovered = Accounts
            .find(&principal.auth_id())
            .await?
            .expect("retained site account");
        assert_eq!(principal.account_id(), recovered.account_id());
        assert_eq!(principal.credential_id()?, recovered.credential_id()?);
        assert!(recovered.is_local_site());
        let config = laravel::config();
        assert!(db::connection(&config.section::<Topology>().connection_name(site(A))?).is_err());
        Ok::<(), laravel::Error>(())
    })
    .await?;
    println!(
        "PASS: retained account resolves with rotated runtime credentials and no serving owner connection"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires the disposable PostgreSQL topology from scripts/check-postgres.sh"]
async fn postgres_accounts() -> laravel::Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let app = fixture();
    app.scope(async || {
        let conn=domain_connection(site(A))?;
        assert_eq!(conn.query("SELECT current_user<>pg_get_userbyid(datdba) FROM pg_database WHERE datname=current_database()").scalar::<bool>().await?,Some(true));
        assert_eq!(conn.query("SELECT count(*) FROM accounts").scalar::<i64>().await?,Some(0));
        assert!(conn.query("UPDATE site_enrollments SET placement_epoch=2").statement().await.is_err());
        assert!(conn.query("TRUNCATE accounts").statement().await.is_err());
        Ok::<(),laravel::Error>(())
    }).await?;
    println!(
        "PASS: actual registered runtime role cannot enumerate unscoped accounts, change enrollment or truncate domain tables"
    );
    app.scope(async || {
        let principal = fixture_principal(site(A), LoginNamespace::Local, "owner").await;
        let identity = principal.auth_id();
        let owner = fixture_connection(site(A))?;
        owner
            .query("ALTER FUNCTION public.achrix_current_site() SECURITY DEFINER")
            .statement()
            .await?;
        let observed = Accounts.find(&identity).await;
        owner
            .query("ALTER FUNCTION public.achrix_current_site() SECURITY INVOKER")
            .statement()
            .await?;
        assert!(
            observed
                .err()
                .expect("runtime refuses drifted context function")
                .to_string()
                .contains("grants or RLS policy coverage differ")
        );
        assert_eq!(
            Accounts
                .find(&identity)
                .await?
                .expect("restored profile")
                .auth_id(),
            identity
        );
        Ok::<(), laravel::Error>(())
    })
    .await?;
    println!(
        "PASS: ordinary runtime lookup refuses context function drift and recovers after exact owner correction"
    );
    // Same bounded ordinary provider lookup before and after admission
    // changes. No password hashing, HTTP overhead or fixture SQL in sample.
    if std::env::var("ACHRIX_TEST_ADMISSION_SAMPLE").as_deref() == Ok("1") {
        use std::sync::atomic::AtomicUsize;
        let active = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let site_calls = Arc::new(AtomicUsize::new(0));
        app.scope(async || {
            let watched = active.clone();
            let total = calls.clone();
            let site_total = site_calls.clone();
            db::listen(move |q| {
                if watched.load(Ordering::Relaxed) {
                    total.fetch_add(1, Ordering::Relaxed);
                    if q.connection.starts_with("site-runtime:") {
                        site_total.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
            let principal = fixture_principal(site(A), LoginNamespace::Local, "owner").await;
            let identity = principal.auth_id();
            const SAMPLES: usize = 20;
            active.store(true, Ordering::Relaxed);
            let started = std::time::Instant::now();
            for _ in 0..SAMPLES {
                let found = Accounts.find(&identity).await?.expect("retained owner");
                assert_eq!(found.auth_id(), identity);
            }
            active.store(false, Ordering::Relaxed);
            println!(
                "ADMISSION_SAMPLE lookups={SAMPLES} all_calls={} site_calls={} elapsed_us={}",
                calls.load(Ordering::Relaxed),
                site_calls.load(Ordering::Relaxed),
                started.elapsed().as_micros()
            );
            Ok::<(), laravel::Error>(())
        })
        .await?;
    }
    // Site A already has its first administrator from the actual
    // single-site setup phase of check-postgres.sh. The expanded topology
    // must preserve that site-local account and its independent password.
    let first = app
        .post("/a/login/local")
        .json(json!({"login":"owner","password":LOCAL_A}))
        .await;
    first.assert_ok().assert_see("1:owner");
    app.get("/a/who")
        .with_cookies_from(&first)
        .await
        .assert_ok()
        .assert_see("1:owner:true:true");
    let bootstrap = |command: &str, login: &str, password: &str| {
        app.command(command)
            .expects_question("Administrator username", login)
            .expects_password("Administrator password", password)
            .expects_password("Confirm password", password)
            .expects_confirmation("Initialize this administrator?", true)
    };
    // Expand with a separate Control administrator; no change to site A.
    bootstrap("achrix:bootstrap-admin control", "owner", OWNER)
        .await
        .assert_successful()
        .assert_error_output_contains("created: account 1");
    bootstrap("achrix:bootstrap-admin control", "owner", OWNER)
        .await
        .assert_successful()
        .assert_error_output_contains("retained match: account 1");
    bootstrap("achrix:bootstrap-admin control", "other", OWNER)
        .await
        .assert_failed()
        .assert_error_output_contains("Existing administrator state does not match");
    app.scope(async || {
        let conn = fixture_connection(site(A))?;
        assert_eq!(db::query!(conn,"SELECT count(*) FROM accounts WHERE id=1 AND creation_id={A}::uuid AND local_credential_id={A}::uuid AND administrator AND content_read AND draft_edit AND enabled AND epoch=1").scalar::<i64>().await?, Some(1));
        assert_eq!(db::query!(conn,"SELECT hash_revision FROM credentials WHERE id={A}::uuid").scalar::<i64>().await?, Some(1));
        Ok::<(),laravel::Error>(())
    }).await?;
    println!(
        "PASS: expanded topology establishes separate Control administrator and retains original site account/credential"
    );
    let (control, a_shared, b_shared) = app
        .scope(async || -> laravel::Result<_> {
            let control = fixture_principal(Scope::Control, LoginNamespace::Local, "owner").await;
            let a_pw = Password::from(LOCAL_A.to_owned());
            let b_pw = Password::from(LOCAL_B.to_owned());
            assert_eq!(
                accounts::create_local(&control, site(B), create(30, "owner", &b_pw, MEMBER))
                    .await?,
                Created(1)
            );
            let local = fixture_principal(site(A), LoginNamespace::Local, "owner").await;
            assert_ne!(local.auth_id(), control.auth_id());
            assert!(
                accounts::create_local(&local, site(B), create(31, "outside", &b_pw, MEMBER))
                    .await
                    .is_err()
            );
            let shared_pw = Password::from(SHARED.to_owned());
            assert_eq!(
                accounts::create_shared_identity(&control, id(40), "owner-shared", &shared_pw)
                    .await?,
                Created(id(40))
            );
            assert_eq!(
                accounts::create_shared_identity(&control, id(40), "owner-shared", &shared_pw)
                    .await?,
                CurrentStateMatches(id(40))
            );
            assert!(
                accounts::create_shared_identity(&control, id(41), "owner-shared", &shared_pw)
                    .await
                    .is_err()
            );
            let Created(a_shared) = accounts::create_linked(
                &control,
                Uuid::parse_str(A).unwrap(),
                id(50),
                id(40),
                EDITOR,
            )
            .await?
            else {
                panic!("expected fresh A membership")
            };
            let Created(b_shared) = accounts::create_linked(
                &control,
                Uuid::parse_str(B).unwrap(),
                id(60),
                id(40),
                MEMBER,
            )
            .await?
            else {
                panic!("expected fresh B membership")
            };
            assert_eq!(
                accounts::create_linked(
                    &control,
                    Uuid::parse_str(A).unwrap(),
                    id(50),
                    id(40),
                    EDITOR
                )
                .await?,
                CurrentStateMatches(a_shared)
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
            let one = one.await.unwrap()?;
            let two = two.await.unwrap()?;
            match (one, two) {
                (Created(a), CurrentStateMatches(b)) | (CurrentStateMatches(a), Created(b)) => {
                    assert_eq!(a, b)
                }
                other => panic!("expected one creation and one retained match: {other:?}"),
            }
            Ok((control, a_shared, b_shared))
        })
        .await?;

    // Direct owning reads deliberately retain the earlier Principal across
    // changes. The native HTTP guard must not be the only revocation check.
    let (stale_shared_a, stale_shared_b) = app
        .scope(async || -> laravel::Result<_> {
            use app::{editorial::store as content, media::store as media};
            use std::sync::atomic::AtomicUsize;
            let a = Uuid::parse_str(A).unwrap();
            let b = Uuid::parse_str(B).unwrap();
            let local = fixture_principal(site(A), LoginNamespace::Local, "owner").await;
            let member = fixture_principal(site(B), LoginNamespace::Local, "owner").await;
            assert_eq!(local.account_id(), member.account_id());
            let shared_a = fixture_principal(site(A), LoginNamespace::Shared, "owner-shared").await;
            let shared_b = fixture_principal(site(B), LoginNamespace::Shared, "owner-shared").await;

            // One actual freshly admitted site operation, not two separate
            // role/RLS and placement checks. Exercise a local and shared identity.
            let checks = Arc::new(AtomicUsize::new(0));
            let active = Arc::new(AtomicBool::new(false));
            let watched = active.clone();
            let observed = checks.clone();
            db::listen(move |q| {
                if watched.load(Ordering::Relaxed)
                    && q.connection.starts_with("site-runtime:")
                    && q.sql.contains("grants_valid")
                {
                    observed.fetch_add(1, Ordering::Relaxed);
                }
            });
            for (actor, site) in [(&local, a), (&shared_b, b)] {
                checks.store(0, Ordering::Relaxed);
                active.store(true, Ordering::Relaxed);
                let result = content::list(actor, site, content::Kind::Post, None, 30).await;
                active.store(false, Ordering::Relaxed);
                result?;
                assert_eq!(checks.load(Ordering::Relaxed), 1);
            }
            // Account inventory must likewise use exactly one site admission,
            // with current administrator authority and independently current
            // shared credentials. Cross-owner Control remains authorized.
            let shared_key = Uuid::new_v4();
            accounts::create_shared_identity(
                &control,
                shared_key,
                "account-read-admin",
                &Password::from(SHARED.to_owned()),
            )
            .await?;
            let CreationOutcome::Created(shared_admin_id) = accounts::create_linked(
                &control,
                b,
                Uuid::new_v4(),
                shared_key,
                Grants::ADMINISTRATOR,
            )
            .await?
            else {
                panic!("expected new shared administrator");
            };
            let shared_admin =
                fixture_principal(site(B), LoginNamespace::Shared, "account-read-admin").await;
            for (actor, scope) in [
                (&local, site(A)),
                (&shared_admin, site(B)),
                (&control, site(B)),
            ] {
                checks.store(0, Ordering::Relaxed);
                active.store(true, Ordering::Relaxed);
                let rows = accounts::list_accounts(actor, scope).await;
                active.store(false, Ordering::Relaxed);
                assert!(!rows?.is_empty());
                assert_eq!(checks.load(Ordering::Relaxed), 1);
            }
            assert!(
                !accounts::list_accounts(&control, Scope::Control)
                    .await?
                    .is_empty()
            );
            assert!(!accounts::list_shared_identities(&control).await?.is_empty());
            for (actor, target) in [
                (&local, site(B)),
                (&shared_b, site(A)),
                (&member, site(B)),
                (&shared_a, Scope::Control),
            ] {
                assert_eq!(
                    accounts::list_accounts(actor, target)
                        .await
                        .err()
                        .unwrap()
                        .status()
                        .as_u16(),
                    403
                );
            }
            assert_eq!(
                accounts::list_shared_identities(&local)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );

            accounts::set_credential_enabled(&control, Scope::Control, shared_key, false).await?;
            accounts::set_credential_enabled(&control, Scope::Control, shared_key, true).await?;
            assert_eq!(
                accounts::list_accounts(&shared_admin, site(B))
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            let current_shared_admin =
                fixture_principal(site(B), LoginNamespace::Shared, "account-read-admin").await;
            assert!(
                !accounts::list_accounts(&current_shared_admin, site(B))
                    .await?
                    .is_empty()
            );
            accounts::set_grants(&control, site(B), shared_admin_id, MEMBER).await?;
            assert_eq!(
                accounts::list_accounts(&current_shared_admin, site(B))
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );

            // Equal site-local IDs or a valid credential in a sibling must not
            // make a different site available, including in a shared pool.
            assert_eq!(
                content::list(&local, b, content::Kind::Post, None, 30)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            assert_eq!(
                content::list(&shared_b, a, content::Kind::Post, None, 30)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            assert_eq!(
                media::list(&member, b, None, 30)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            assert_eq!(
                content::list(&shared_a, a, content::Kind::Post, None, 30)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            content::receipt(&shared_a, a, &id(900).to_string()).await?;
            media::list(&control, b, None, 30).await?;

            // A retained local member sees current grant changes, not the grants
            // in its Principal. Restore the fixture's original grants afterwards.
            let local_member =
                fixture_principal(site(A), LoginNamespace::Local, "concurrent").await;
            assert!(local_member.grants().can_read());
            accounts::set_grants(&control, site(A), local_member.account_id(), EDITOR).await?;
            assert_eq!(
                content::list(&local_member, a, content::Kind::Post, None, 30)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            content::receipt(&local_member, a, &id(900).to_string()).await?;
            accounts::set_grants(&control, site(A), local_member.account_id(), MEMBER).await?;
            accounts::set_account_enabled(&control, site(A), local_member.account_id(), false)
                .await?;
            accounts::set_account_enabled(&control, site(A), local_member.account_id(), true)
                .await?;
            assert_eq!(
                content::list(&local_member, a, content::Kind::Post, None, 30)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            let current = fixture_principal(site(A), LoginNamespace::Local, "concurrent").await;
            content::list(&current, a, content::Kind::Post, None, 30).await?;

            // A retained same-owner administrator must be refused after a
            // grant change or local credential epoch rotation, not just
            // when the native HTTP guard loads the next session.
            accounts::set_grants(
                &control,
                site(A),
                current.account_id(),
                Grants::ADMINISTRATOR,
            )
            .await?;
            let current_admin =
                fixture_principal(site(A), LoginNamespace::Local, "concurrent").await;
            assert!(
                !accounts::list_accounts(&current_admin, site(A))
                    .await?
                    .is_empty()
            );
            accounts::set_grants(&control, site(A), current.account_id(), MEMBER).await?;
            assert_eq!(
                accounts::list_accounts(&current_admin, site(A))
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            accounts::set_grants(
                &control,
                site(A),
                current.account_id(),
                Grants::ADMINISTRATOR,
            )
            .await?;
            let current_admin =
                fixture_principal(site(A), LoginNamespace::Local, "concurrent").await;
            let key = current_admin.credential_id()?;
            accounts::set_credential_enabled(&control, site(A), key, false).await?;
            accounts::set_credential_enabled(&control, site(A), key, true).await?;
            assert_eq!(
                accounts::list_accounts(&current_admin, site(A))
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            accounts::set_grants(&control, site(A), current.account_id(), MEMBER).await?;

            // Retained principal cannot bypass live native profile verification.
            let owner = fixture_connection(site(A))?;
            owner
                .query("ALTER FUNCTION public.achrix_current_site() SECURITY DEFINER")
                .statement()
                .await?;
            let refused = content::list(&local, a, content::Kind::Post, None, 30).await;
            let accounts_refused = accounts::list_accounts(&local, site(A)).await;
            owner
                .query("ALTER FUNCTION public.achrix_current_site() SECURITY INVOKER")
                .statement()
                .await?;
            assert!(
                refused
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("grants or RLS policy coverage differ")
            );
            assert!(
                accounts_refused
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("grants or RLS policy coverage differ")
            );
            content::list(&local, a, content::Kind::Post, None, 30).await?;
            accounts::list_accounts(&local, site(A)).await?;

            // The read helper must not serve a stale committed placement epoch.
            let catalog = db::connection("control")?;
            db::query!(
                catalog,
                "UPDATE sites SET data_epoch=data_epoch+1 WHERE id={A}::uuid"
            )
            .update()
            .await?;
            let refused = content::list(&local, a, content::Kind::Post, None, 30).await;
            let accounts_refused = accounts::list_accounts(&local, site(A)).await;
            db::query!(
                catalog,
                "UPDATE sites SET data_epoch=data_epoch-1 WHERE id={A}::uuid"
            )
            .update()
            .await?;
            assert!(
                refused
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("Physical site enrollment")
            );
            assert!(
                accounts_refused
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("Physical site enrollment")
            );
            content::list(&local, a, content::Kind::Post, None, 30).await?;
            accounts::list_accounts(&local, site(A)).await?;
            Ok((shared_a, shared_b))
        })
        .await?;

    // A nonempty scope is not a new setup target, even if the supplied
    // password belongs to an existing ordinary member.
    bootstrap(
        &format!("achrix:bootstrap-admin site:{B}"),
        "owner",
        LOCAL_B,
    )
    .await
    .assert_failed()
    .assert_error_output_contains("Existing administrator state does not match");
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
    app.scope(async || -> laravel::Result<()> {
        use app::editorial::store as content;
        let a = Uuid::parse_str(A).unwrap();
        content::list(&stale_shared_a, a, content::Kind::Post, None, 30).await?;
        assert_eq!(
            content::receipt(&stale_shared_a, a, &id(900).to_string())
                .await
                .err()
                .unwrap()
                .status()
                .as_u16(),
            403
        );
        Ok(())
    })
    .await?;

    app.scope(async || {
        assert!(
            accounts::create_linked(
                &control,
                Uuid::parse_str(A).unwrap(),
                id(50),
                id(40),
                EDITOR
            )
            .await
            .is_err()
        );
        assert_eq!(
            accounts::create_linked(
                &control,
                Uuid::parse_str(A).unwrap(),
                id(50),
                id(40),
                MEMBER
            )
            .await?,
            CurrentStateMatches(a_shared)
        );
        Ok::<(), laravel::Error>(())
    })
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
    app.scope(async || -> laravel::Result<()> {
        use app::editorial::store as content;
        assert_eq!(
            content::list(
                &stale_shared_a,
                Uuid::parse_str(A).unwrap(),
                content::Kind::Post,
                None,
                30
            )
            .await
            .err()
            .unwrap()
            .status()
            .as_u16(),
            403
        );
        content::list(
            &stale_shared_b,
            Uuid::parse_str(B).unwrap(),
            content::Kind::Post,
            None,
            30,
        )
        .await?;
        Ok(())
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
    let rotated_shared_b = app
        .scope(async || -> laravel::Result<_> {
            use app::editorial::store as content;
            let b = Uuid::parse_str(B).unwrap();
            assert_eq!(
                content::list(&stale_shared_b, b, content::Kind::Post, None, 30)
                    .await
                    .err()
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            let current = fixture_principal(site(B), LoginNamespace::Shared, "owner-shared").await;
            content::list(&current, b, content::Kind::Post, None, 30).await?;
            Ok(current)
        })
        .await?;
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
    app.scope(async || -> laravel::Result<()> {
        use app::editorial::store as content;
        assert_eq!(
            content::list(
                &rotated_shared_b,
                Uuid::parse_str(B).unwrap(),
                content::Kind::Post,
                None,
                30
            )
            .await
            .err()
            .unwrap()
            .status()
            .as_u16(),
            403
        );
        Ok(())
    })
    .await?;
    println!(
        "PASS: one freshly admitted owning read, current local/shared grants and revocation, equal-ID sibling refusal, Control authority, native profile and placement drift refusal"
    );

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
    reconciliation_regression(&app, &control).await?;
    admission_regression(&app, &control).await?;
    cancellation_regression(&control).await?;
    credential_regression(&app, &control).await?;
    // Ordinary authorized settings changes through the existing current
    // Control administrator. Exercise inheritance and site override.
    app.scope(async || {
        use app::sessions::{effective_idle_minutes, set_idle_minutes};
        assert_eq!(effective_idle_minutes(Scope::Control).await?, 90 * 24 * 60);
        // Synthetic guest-session metadata exercises policy changes on
        // retained rows independently of any authentication credential.
        let conn=db::connection("control")?;
        let scope_a=site(A).key();
        let scope_b=site(B).key();
        for (id, scope) in [("fixture-policy-a", &scope_a),("fixture-policy-b",&scope_b)] {
            db::query!(conn,"INSERT INTO interactive_sessions (id,scope,payload,last_activity,expires_at) VALUES ({id},{scope},'{{}}',statement_timestamp()-interval '10 minutes',statement_timestamp()-interval '10 minutes'+interval '90 days')").insert().await?;
        }
        set_idle_minutes(&control, Scope::Control, Some(120)).await?;
        set_idle_minutes(&control, site(B), Some(240)).await?;
        assert_eq!(effective_idle_minutes(site(A)).await?, 120);
        assert_eq!(effective_idle_minutes(site(B)).await?, 240);
        assert!(conn.query("SELECT expires_at-last_activity=interval '120 minutes' FROM interactive_sessions WHERE id='fixture-policy-a'").scalar::<bool>().await?.unwrap_or(false));
        assert!(conn.query("SELECT expires_at-last_activity=interval '240 minutes' FROM interactive_sessions WHERE id='fixture-policy-b'").scalar::<bool>().await?.unwrap_or(false));
        set_idle_minutes(&control, site(A), Some(5)).await?;
        set_idle_minutes(&control, site(A), None).await?;
        assert_eq!(conn.query("SELECT count(*) FROM interactive_sessions WHERE id='fixture-policy-a'").scalar::<i64>().await?,Some(0));
        assert!(conn.query("SELECT expires_at-last_activity=interval '240 minutes' FROM interactive_sessions WHERE id='fixture-policy-b'").scalar::<bool>().await?.unwrap_or(false));
        conn.query("DELETE FROM interactive_sessions WHERE id='fixture-policy-b'").delete().await?;
        set_idle_minutes(&control, site(B), None).await?;
        assert_eq!(effective_idle_minutes(site(B)).await?, 120);
        set_idle_minutes(&control, Scope::Control, None).await?;
        assert_eq!(effective_idle_minutes(site(A)).await?, 90 * 24 * 60);
        // Keep a configured site override for the subsequent ordinary
        // persistent-session fixture in this disposable database.
        set_idle_minutes(&control, site(B), Some(240)).await?;
        Ok::<(), laravel::Error>(())
    })
    .await?;
    println!("PASS: authorized interactive lifetime settings, inheritance and reset");
    Ok(())
}
