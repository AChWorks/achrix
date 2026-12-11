// SPDX-License-Identifier: MPL-2.0
//! Ordinary management session and binding qualification in a disposable
//! application instance. The handler is only a synthetic counter.
use app::{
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
    config::Env,
    db,
    session::{Session, SessionStore},
    testing::{MakesHttpRequests, TestResponse},
};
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

async fn counter(session: Session) -> Result<String> {
    let scope = ingress::current_management()?.scope;
    let count = session.get::<u64>("fixture.count").unwrap_or(0) + 1;
    session.put("fixture.count", count);
    Ok(format!("{}:{count}", scope.connection_name()))
}

fn fixture() -> Application {
    let path = std::path::PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let topology = Topology::load(&path).unwrap();
    app::app::configure(Env::from_process(), topology, None, false, path)
        .unwrap()
        .with_env("SESSION_COOKIE", "achrix_session")
        .with_env("SESSION_ENCRYPT", "true")
        .with_env("SESSION_LIFETIME", "2")
        .with_routing(|r, _| {
            r.web(|r| {
                r.get("/probe", counter);
                r.get("/team/probe", counter);
                r.get("/control/probe", counter);
            });
        })
        .create()
}

fn check_cookie(response: &TestResponse, scope: Scope, path: &str, minutes: i32) {
    let suffix = match scope {
        Scope::Control => "_control".to_owned(),
        Scope::Site(id) => format!("_site_{}", id.simple()),
    };
    let cookie = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|h| Cookie::parse_encoded(h.to_str().ok()?).ok())
        .find(|c| c.name().starts_with("achrix_session_") && c.name().ends_with(&suffix))
        .expect("expected scoped session cookie");
    assert_eq!(cookie.path(), Some(path));
    assert_eq!(cookie.domain(), None);
    assert_eq!(cookie.secure(), Some(true));
    assert_eq!(cookie.http_only(), Some(true));
    assert_eq!(
        cookie.max_age().unwrap().whole_seconds(),
        i64::from(minutes) * 60
    );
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
    let scope_a = site(A).connection_name();
    let scope_b = site(B).connection_name();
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
    Ok(())
}
