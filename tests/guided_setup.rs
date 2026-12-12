// SPDX-License-Identifier: MPL-2.0
//! Actual native guided setup using an independently provisioned disposable
//! Control/site topology and the built executable's native migration commands.
use app::config::topology::{Scope, Topology};
use laravel::{
    Application, Result,
    config::Env,
    db,
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use serde_json::json;
use std::path::PathBuf;

const SITE: &str = "20000000-0000-4000-8000-000000000002";
const RESUME_SITE: &str = "20000000-0000-4000-8000-000000000003";
const PUBLIC: &str = "https://guided.example.test/";
const MANAGEMENT: &str = "https://manage.guided.example.test/admin";
const LOGIN: &str = "guided-owner";
const PASSWORD: &str = "synthetic-guided-password";

fn configuration(variable: &str) -> (PathBuf, Topology) {
    let path = PathBuf::from(std::env::var(variable).unwrap());
    let topology = Topology::load(&path).unwrap();
    (path, topology)
}

fn guided(variable: &str) -> Application {
    let (path, topology) = configuration(variable);
    app::app::configure_setup(
        Env::from_process(),
        topology,
        path,
        PathBuf::from(env!("CARGO_BIN_EXE_achrix")),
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
            let conn = db::connection(&name)?;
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
        let site = db::connection(&Scope::Site(SITE.parse().unwrap()).connection_name())?;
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

#[laravel::test]
#[ignore = "requires the separate disposable guided setup topology from scripts/check-postgres.sh"]
async fn postgres_guided_setup() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let app = guided("GUIDED_TOPOLOGY_FILE");
    app.boot().await?;
    assert!(regular().boot().await.is_err());
    assert_empty(&app).await?;
    let plan = |confirm| {
        app.command("achrix:setup")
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
        .assert_output_missing(PASSWORD)
        .assert_error_output_missing(PASSWORD);
    assert_empty(&app).await?;
    plan(true)
        .await
        .assert_successful()
        .assert_error_output_contains(
            "Database, registration, private root and management resources verified",
        )
        .assert_error_output_contains(MANAGEMENT)
        .assert_error_output_contains("Live service and login have not been verified")
        .assert_output_missing(PASSWORD)
        .assert_error_output_missing(PASSWORD);

    let serving = regular();
    serving.boot().await?;
    let original = retained(&serving, 1).await?;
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
    // Reentry must not ask for bindings or the retained administrator.
    // The scripted prompt API fails if any additional question is asked.
    guided("GUIDED_TOPOLOGY_FILE")
        .command("achrix:setup")
        .expects_confirmation("Apply this setup plan?", true)
        .await
        .assert_successful()
        .assert_error_output_contains("Existing accounts retained");
    assert_eq!(retained(&regular(), 1).await?, original);
    println!(
        "PASS: guided setup from empty resources, cancellation, native migrations, retained reentry, and actual site management sign-in without Control administrator"
    );
    // Simulate interruption after the ordinary native migration and site
    // registration phases, before the operator has created the administrator.
    // Only the new disposable site is initialized by these direct commands.
    let (expanded_path, _) = configuration("GUIDED_EXPANDED_TOPOLOGY_FILE");
    let execute = |args: &[&str], target: Option<String>| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_achrix"));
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
        Some(format!("site:{RESUME_SITE}")),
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
            let conn = db::connection(&format!("site:{RESUME_SITE}"))?;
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
    Ok(())
}
