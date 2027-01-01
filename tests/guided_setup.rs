// SPDX-License-Identifier: MPL-2.0
//! Actual native guided setup using an independently provisioned disposable
//! Control/site topology and the built executable's native migration commands.
#[path = "support/site_fixture.rs"]
mod site_fixture;
use app::config::topology::{Scope, Topology};
use laravel::{
    Application, Result,
    config::Env,
    db,
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use serde_json::json;
use site_fixture::fixture_connection;
use std::path::PathBuf;

const SITE: &str = "20000000-0000-4000-8000-000000000002";
const RESUME_SITE: &str = "20000000-0000-4000-8000-000000000003";
const PUBLIC: &str = "https://first.guided.example.test/";
const PREVIEW: &str = "https://preview.guided.example.test";
const MANAGEMENT: &str = "https://manage.guided.example.test/admin";
const LOGIN: &str = "guided-owner";
const PASSWORD: &str = "synthetic-guided-password";

fn configuration(variable: &str) -> (PathBuf, Topology) {
    let path = PathBuf::from(std::env::var(variable).unwrap());
    let topology = Topology::load(&path).unwrap();
    (path, topology)
}

fn native_executable() -> &'static str {
    option_env!("CARGO_BIN_EXE_achrix-evolution")
        .or(option_env!("CARGO_BIN_EXE_achrix"))
        .expect("native fixture executable")
}

fn guided(variable: &str) -> Application {
    let (path, topology) = configuration(variable);
    app::app::configure_setup(
        Env::from_process(),
        topology,
        path,
        native_executable().into(),
    )
    .unwrap()
    .create()
}

fn regular() -> Application {
    let (path, topology) = configuration("GUIDED_TOPOLOGY_FILE");
    app::app::configure(Env::from_process(), topology, None, false, path)
        .unwrap()
        .create()
}

async fn assert_empty(app: &Application) -> Result<()> {
    app.scope(async || {
        for name in ["control".to_string(), format!("site:{SITE}")] {
            let conn = fixture_connection(Scope::parse(&name)?)?;
            assert_eq!(
                conn.query("SELECT to_regclass('public.migrations') IS NULL")
                    .scalar::<bool>()
                    .await?,
                Some(true)
            );
        }
        let topology = laravel::config();
        let root = &topology
            .section::<Topology>()
            .site(SITE.parse().unwrap())?
            .private_root;
        assert!(std::fs::read_dir(root).unwrap().next().is_none());
        Ok::<_, laravel::Error>(())
    })
    .await
}

async fn retained(app: &Application, expected_sites: i64) -> Result<(i64, String)> {
    app.scope(async || {
        let control = db::connection("control")?;
        assert_eq!(
            control
                .query("SELECT count(*) FROM accounts")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        assert_eq!(
            control
                .query("SELECT count(*) FROM sites")
                .scalar::<i64>()
                .await?,
            Some(expected_sites)
        );
        let site = fixture_connection(Scope::Site(SITE.parse().unwrap()))?;
        assert_eq!(
            site.query("SELECT count(*) FROM accounts")
                .scalar::<i64>()
                .await?,
            Some(1)
        );
        let id = site
            .query("SELECT id FROM accounts WHERE administrator AND enabled")
            .scalar::<i64>()
            .await?
            .expect("initial administrator");
        // Compare retained credential identity, never print password material.
        let credential = site
            .query("SELECT local_credential_id::text FROM accounts WHERE administrator")
            .scalar::<String>()
            .await?
            .expect("local credential");
        Ok::<_, laravel::Error>((id, credential))
    })
    .await
}

// Compare the complete retained owning account/credential rows without
// exposing their contents. The enclosing script provisions only disposable
// fixtures. Setup is never allowed to repair these representative states.
async fn account_snapshot(app: &Application, site: &str) -> Result<Vec<String>> {
    app.scope(async || {
        let mut values = Vec::new();
        for target in ["control".to_string(), format!("site:{site}")] {
            let conn = fixture_connection(Scope::parse(&target)?)?;
            for statement in [
                "SELECT md5(COALESCE(string_agg(row_to_json(a)::text, ',' ORDER BY id),'')) FROM accounts a",
                "SELECT md5(COALESCE(string_agg(row_to_json(c)::text, ',' ORDER BY id),'')) FROM credentials c",
            ] {
                values.push(conn.query(statement).scalar::<String>().await?.expect("snapshot"));
            }
        }
        Ok::<_, laravel::Error>(values)
    }).await
}

async fn assert_retained_access(
    app: &Application,
    site: &str,
    diagnostic: &str,
    available: bool,
) -> Result<()> {
    let before = account_snapshot(app, site).await?;
    // Exact scripted confirmation: an unexpected bootstrap question fails.
    let result = app
        .command(&format!("achrix:setup --site {site}"))
        .expects_confirmation("Apply this setup plan?", true)
        .await;
    result
        .assert_successful()
        .assert_error_output_contains("Existing accounts retained")
        .assert_error_output_contains(diagnostic)
        .assert_error_output_contains("Live service and login have not been verified");
    if available {
        result.assert_error_output_contains(
            "Start or restart the configured service and verify administrator sign-in",
        );
    } else {
        result
            .assert_error_output_contains("Use an authorized Control administrator")
            .assert_error_output_contains("Setup does not reset retained accounts or credentials")
            .assert_error_output_missing(
                "Start or restart the configured service and verify administrator sign-in",
            );
    }
    assert_eq!(account_snapshot(app, site).await?, before);
    Ok(())
}

#[laravel::test]
#[ignore = "requires the separate disposable guided setup topology from scripts/check-postgres.sh"]
async fn postgres_guided_setup() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let app = guided("GUIDED_TOPOLOGY_FILE");
    app.boot().await?;
    assert!(regular().boot().await.is_err());
    assert_empty(&app).await?;
    let plan = |confirm| {
        app.command(&format!("achrix:setup --preview-origin {PREVIEW}"))
            .expects_question("Website URL (HTTP or HTTPS)", PUBLIC)
            .expects_question("Management URL (HTTP or HTTPS)", MANAGEMENT)
            .expects_question("Administrator username", LOGIN)
            .expects_password("Administrator password", PASSWORD)
            .expects_password("Confirm password", PASSWORD)
            .expects_confirmation("Apply this setup plan?", confirm)
    };
    plan(false)
        .await
        .assert_successful()
        .assert_error_output_contains("Cancelled")
        .assert_error_output_missing("Installation: ")
        .assert_error_output_missing("Site: ")
        .assert_error_output_missing("Control database (")
        .assert_error_output_missing("Site database (")
        .assert_output_missing(PASSWORD)
        .assert_error_output_missing(PASSWORD);
    assert_empty(&app).await?;
    app.command(&format!(
        "achrix:setup --public-url {PUBLIC} --management-url {MANAGEMENT}"
    ))
    .expects_question("Administrator username", LOGIN)
    .expects_password("Administrator password", PASSWORD)
    .expects_password("Confirm password", PASSWORD)
    .expects_confirmation("Apply this setup plan?", false)
    .await
    .assert_successful()
    .assert_error_output_contains("Cancelled");
    assert_empty(&app).await?;
    app.command(&format!("achrix:setup --public-url {PUBLIC} --management-url {MANAGEMENT} --preview-origin {PREVIEW}"))
        .expects_question("Administrator username", LOGIN)
        .expects_password("Administrator password", PASSWORD)
        .expects_password("Confirm password", PASSWORD)
        .expects_confirmation("Apply this setup plan?", false)
        .await.assert_successful().assert_error_output_contains(&format!("Theme preview: {PREVIEW}"));
    assert_empty(&app).await?;
    // A failed child can echo a physical connection key even in ordinary setup.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("failed-migration");
        std::fs::write(
            &child,
            format!("#!/bin/sh\necho 'permission denied: site-pool:{SITE}' >&2\nexit 1\n"),
        )
        .unwrap();
        std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (path, topology) = configuration("GUIDED_TOPOLOGY_FILE");
        let failed =
            app::app::configure_setup(Env::from_process(), topology, path, child)?.create();
        failed
            .command(&format!(
                "achrix:setup --public-url {PUBLIC} --management-url {MANAGEMENT}"
            ))
            .expects_question("Administrator username", LOGIN)
            .expects_password("Administrator password", PASSWORD)
            .expects_password("Confirm password", PASSWORD)
            .expects_confirmation("Apply this setup plan?", true)
            .await
            .assert_failed()
            .assert_error_output_contains(
                "Control database: migration incomplete. Check database permissions.",
            )
            .assert_error_output_missing("site-pool:")
            .assert_output_missing("site-pool:");
        assert_empty(&app).await?;
    }
    plan(true)
        .await
        .assert_successful()
        .assert_error_output_contains("Control database: migrations completed")
        .assert_error_output_contains("Site database: migrations completed")
        .assert_output_missing("site-pool:")
        .assert_error_output_missing("site-pool:")
        .assert_error_output_contains(
            "Database, registration, private root and management resources verified",
        )
        .assert_error_output_contains(MANAGEMENT)
        .assert_error_output_contains(&format!("Administrator username: {LOGIN:?}"))
        .assert_error_output_contains("Enabled administrator and credential observed")
        .assert_error_output_contains("Live service and login have not been verified")
        .assert_output_missing(PASSWORD)
        .assert_error_output_missing(PASSWORD);

    let serving = regular();
    serving.boot().await?;
    let original = retained(&serving, 1).await?;
    serving
        .scope(async || {
            let preview = db::connection("control")?
                .query("SELECT preview_origin FROM sites")
                .scalar::<String>()
                .await?;
            assert_eq!(preview.as_deref(), Some(PREVIEW));
            Ok::<_, laravel::Error>(())
        })
        .await?;
    verify_login(&serving).await;
    guided("GUIDED_TOPOLOGY_FILE")
        .command("achrix:setup --preview-origin https://other.example.test")
        .await
        .assert_failed()
        .assert_error_output_contains("Site binding changed since review");
    assert_eq!(retained(&regular(), 1).await?, original);
    // Reentry must not ask for bindings or the retained administrator.
    // The scripted prompt API fails if any additional question is asked.
    guided("GUIDED_TOPOLOGY_FILE")
        .command("achrix:setup")
        .expects_confirmation("Apply this setup plan?", true)
        .await
        .assert_successful()
        .assert_error_output_contains("Existing accounts retained")
        .assert_error_output_missing("Administrator username:");
    assert_eq!(retained(&regular(), 1).await?, original);
    guided("GUIDED_TOPOLOGY_FILE")
        .command(&format!(
            "achrix:setup --public-url {PUBLIC} --management-url https://other.example.test/admin"
        ))
        .await
        .assert_failed()
        .assert_error_output_contains("Retained site binding differs");
    assert_eq!(retained(&regular(), 1).await?, original);
    println!(
        "PASS: guided setup from empty resources, cancellation, native migrations, retained reentry, and actual site management sign-in without Control administrator"
    );
    // Simulate interruption after the ordinary native migration and site
    // registration phases, before the operator has created the administrator.
    // Only the new disposable site is initialized by these direct commands.
    let (expanded_path, expanded_topology) = configuration("GUIDED_EXPANDED_TOPOLOGY_FILE");
    let execute = |args: &[&str], target: Option<String>| {
        let mut command = std::process::Command::new(native_executable());
        command
            .env("ACHRIX_TOPOLOGY_FILE", &expanded_path)
            .env_remove("ACHRIX_MIGRATION_TARGET")
            .args(args);
        if let Some(target) = target {
            command.env("ACHRIX_MIGRATION_TARGET", target);
        }
        let output = command
            .output()
            .expect("disposable native lifecycle command");
        assert!(
            output.status.success(),
            "native lifecycle command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    execute(
        &["migrate", "--force", "--no-interaction"],
        Some(
            expanded_topology
                .database_target(Scope::Site(RESUME_SITE.parse().unwrap()))?
                .key(),
        ),
    );
    execute(
        &[
            "achrix:register-site",
            RESUME_SITE,
            "--public-origin",
            "https://guided.example.test",
            "--public-base-path",
            "/second",
            "--management-origin",
            "https://manage.guided.example.test",
            "--management-base-path",
            "/second",
        ],
        None,
    );

    let expanded = guided("GUIDED_EXPANDED_TOPOLOGY_FILE");
    expanded
        .command("achrix:setup")
        .expects_choice("Site", RESUME_SITE.to_owned())
        .expects_question("Administrator username", "second-owner")
        .expects_password("Administrator password", PASSWORD)
        .expects_password("Confirm password", PASSWORD)
        .expects_confirmation("Apply this setup plan?", true)
        .await
        .assert_successful()
        .assert_error_output_contains("Site registration retained")
        .assert_error_output_contains("https://manage.guided.example.test/second");
    assert_eq!(retained(&expanded, 2).await?, original);
    expanded
        .scope(async || {
            let conn = fixture_connection(app::config::topology::Scope::Site(
                RESUME_SITE.parse().unwrap(),
            ))?;
            assert_eq!(
                conn.query("SELECT count(*) FROM accounts WHERE administrator AND enabled")
                    .scalar::<i64>()
                    .await?,
                Some(1)
            );
            Ok::<_, laravel::Error>(())
        })
        .await?;
    println!(
        "PASS: native guided setup resumes registered second site with only missing administrator inputs and preserves the first site"
    );
    // Retained account states are legal outcomes of ordinary management
    // operations. Model those states directly in this owned disposable
    // fixture, and never use setup to change grants or recover credentials.
    for (change, restore, diagnostic) in [
        (
            "UPDATE accounts SET administrator=false",
            "UPDATE accounts SET administrator=true",
            "Administrator access unavailable: no enabled administrator account.",
        ),
        (
            "UPDATE accounts SET enabled=false",
            "UPDATE accounts SET enabled=true",
            "Administrator access unavailable: no enabled administrator account.",
        ),
        (
            "UPDATE credentials SET enabled=false",
            "UPDATE credentials SET enabled=true",
            "Administrator access unavailable: no enabled administrator has an enabled local or installation-owned shared credential.",
        ),
    ] {
        expanded
            .scope(async || {
                fixture_connection(app::config::topology::Scope::Site(SITE.parse().unwrap()))?
                    .query(change)
                    .statement()
                    .await
            })
            .await?;
        assert_retained_access(&expanded, SITE, diagnostic, false).await?;
        expanded
            .scope(async || {
                fixture_connection(app::config::topology::Scope::Site(SITE.parse().unwrap()))?
                    .query(restore)
                    .statement()
                    .await
            })
            .await?;
    }
    assert_retained_access(
        &expanded,
        SITE,
        "Enabled administrator and credential observed",
        true,
    )
    .await?;
    assert_eq!(retained(&expanded, 2).await?, original);
    println!(
        "PASS: guided readiness distinguishes demotion, disabled account and disabled local credential; no bootstrap prompt or retained mutation"
    );

    // The second disposable site has a retained local account without an
    // enabled credential plus an independently owned shared administrator.
    // The existing Control ownership view must determine whether that
    // shared credential is really available to the installation.
    let shared = "20000000-0000-4000-8000-000000000004";
    let install = "20000000-0000-4000-8000-000000000001";
    expanded.scope(async || {
        let control = db::connection("control")?;
        let hash = laravel::hash::make(&laravel::hash::Password::from(PASSWORD.to_owned())).await?;
        db::query!(control, "INSERT INTO credentials(id,login,password_hash) VALUES({shared}::uuid,'synthetic-guided-shared',{hash})").statement().await?;
        let conn = fixture_connection(app::config::topology::Scope::Site(RESUME_SITE.parse().unwrap()))?;
        conn.query("UPDATE credentials SET enabled=false").statement().await?;
        db::query!(conn, "INSERT INTO accounts(site_id,creation_id,shared_installation_id,shared_credential_id,administrator) VALUES({RESUME_SITE}::uuid,{shared}::uuid,{install}::uuid,{shared}::uuid,true)").statement().await?;
        Ok::<_, laravel::Error>(())
    }).await?;
    assert_retained_access(
        &expanded,
        RESUME_SITE,
        "Enabled administrator and credential observed",
        true,
    )
    .await?;
    // Earlier prerelease history must not trigger a historical migration,
    // bootstrap, or retained account mutation through guided setup.
    let before = account_snapshot(&expanded, RESUME_SITE).await?;
    expanded
        .scope(async || {
            db::connection("control")?
                .query("UPDATE migrations SET migration='0001_control_inventory_schema' WHERE migration='0001_control_daily_schema'")
                .statement()
                .await
        })
        .await?;
    expanded
        .command(&format!("achrix:setup --site {RESUME_SITE}"))
        .await
        .assert_failed()
        .assert_error_output_contains("incompatible migration history");
    assert_eq!(account_snapshot(&expanded, RESUME_SITE).await?, before);
    expanded
        .scope(async || {
            db::connection("control")?
                .query("UPDATE migrations SET migration='0001_control_daily_schema' WHERE migration='0001_control_inventory_schema'")
                .statement()
                .await
        })
        .await?;
    assert_retained_access(
        &expanded,
        RESUME_SITE,
        "Enabled administrator and credential observed",
        true,
    )
    .await?;
    println!(
        "PASS: guided setup refuses historical Control history without mutating retained account state"
    );
    let unavailable = "Administrator access unavailable: no enabled administrator has an enabled local or installation-owned shared credential.";
    expanded
        .scope(async || {
            db::query!(
                db::connection("control")?,
                "UPDATE credentials SET enabled=false WHERE id={shared}::uuid"
            )
            .statement()
            .await
        })
        .await?;
    assert_retained_access(&expanded, RESUME_SITE, unavailable, false).await?;
    expanded.scope(async || {
        db::query!(db::connection("control")?, "UPDATE credentials SET enabled=true WHERE id={shared}::uuid").statement().await?;
        db::query!(fixture_connection(app::config::topology::Scope::Site(RESUME_SITE.parse().unwrap()))?, "UPDATE accounts SET shared_installation_id='30000000-0000-4000-8000-000000000001'::uuid WHERE shared_credential_id={shared}::uuid").statement().await
    }).await?;
    assert_retained_access(&expanded, RESUME_SITE, unavailable, false).await?;
    expanded.scope(async || {
        db::query!(fixture_connection(app::config::topology::Scope::Site(RESUME_SITE.parse().unwrap()))?, "UPDATE accounts SET shared_installation_id={install}::uuid WHERE shared_credential_id={shared}::uuid").statement().await?;
        db::query!(db::connection("control")?, "INSERT INTO accounts(creation_id,local_credential_id,administrator) VALUES({shared}::uuid,{shared}::uuid,true)").statement().await
    }).await?;
    assert_retained_access(&expanded, RESUME_SITE, unavailable, false).await?;
    println!(
        "PASS: guided readiness uses current installation-owned enabled shared credentials, not foreign or Control-owned references; retained rows unchanged"
    );
    Ok(())
}

#[laravel::test]
#[ignore = "requires disposable database swap from scripts/check-postgres.sh"]
async fn postgres_guided_swap() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let (path, topology) = configuration("GUIDED_TOPOLOGY_FILE");
    let child = PathBuf::from(std::env::var("GUIDED_SWAP").unwrap());
    let app = app::app::configure_setup(Env::from_process(), topology, path, child)?.create();
    app.boot().await?;
    app.command(&format!(
        "achrix:setup --public-url {PUBLIC} --management-url {MANAGEMENT} -v"
    ))
    .expects_question("Administrator username", LOGIN)
    .expects_password("Administrator password", PASSWORD)
    .expects_password("Confirm password", PASSWORD)
    .expects_confirmation("Apply this setup plan?", true)
    .await
    .assert_failed()
    .assert_error_output_contains("Physical PostgreSQL identity changed");
    Ok(())
}

async fn verify_login(serving: &Application) {
    let guest = serving.get(MANAGEMENT).await;
    let page = guest.assert_inertia();
    page.component("Management")
        .equals("screen", "login")
        .equals("login_options", ["local"]);
    let logged = serving
        .post(format!("{MANAGEMENT}?action=login"))
        .header("x-inertia", "true")
        .header("x-inertia-version", &page.page().version)
        .header("x-csrf-token", page.prop("csrf").unwrap().as_str().unwrap())
        .with_cookies_from(&guest)
        .json(json!({"login": LOGIN, "password": PASSWORD}))
        .follow_redirects()
        .await;
    logged
        .assert_inertia()
        .component("Management")
        .equals("screen", "overview")
        .equals("actor.login", LOGIN);
}

#[laravel::test]
#[ignore = "requires the protected guided topology and the disposable evolution binary"]
async fn postgres_guided_evolution() -> Result<()> {
    assert!(option_env!("CARGO_BIN_EXE_achrix-evolution").is_some());
    let setup = guided("GUIDED_TOPOLOGY_FILE");
    setup.boot().await?;
    let before = account_snapshot(&setup, SITE).await?;
    setup
        .command(&format!("achrix:setup --site {SITE}"))
        .expects_confirmation("Apply this setup plan?", true)
        .await
        .assert_successful()
        .assert_error_output_contains("Existing accounts retained")
        .assert_error_output_contains("Enabled administrator and credential observed")
        .assert_error_output_missing("Initializing the first site administrator");
    let serving = regular();
    serving.boot().await?;
    assert_eq!(before, account_snapshot(&serving, SITE).await?);
    verify_login(&serving).await;
    println!(
        "PASS: guided physical upgrade requires only confirmation, retains account rows and accepts original login"
    );
    Ok(())
}
