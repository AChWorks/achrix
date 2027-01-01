// SPDX-License-Identifier: MPL-2.0
//! Disposable test HTTP handlers; never registered by the product.
use app::{
    accounts::{self, Accounts, CreateAccount, CreationOutcome, Grants, LoginNamespace, Principal},
    config::topology::{Scope, Topology},
    sites::ingress,
};
use laravel::{
    Result, auth::Auth, config::Env, foundation::ApplicationBuilder, hash::Password,
    session::Session, task, time::ToSpan, validation::Valid,
};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

async fn counter(session: Session) -> Result<String> {
    let scope = ingress::current_management()?.scope;
    let count = session.get::<u64>("fixture.count").unwrap_or(0) + 1;
    session.put("fixture.count", count);
    Ok(format!("{}:{count}", scope.key()))
}

#[laravel::input]
#[validate(anyone)]
struct Login {
    login: String,
    password: Password,
}

async fn local_login(auth: Auth<Principal>, request: laravel::http::Request) -> Result<String> {
    accounts::with_login_namespace(LoginNamespace::Local);
    let network = request.ip_network();
    let form: Login = request.validate().await?;
    let p = Accounts::login(&auth, &network, &form.login, &form.password).await?;
    Ok(format!("{}:{}", p.account_id(), p.login()))
}

async fn shared_login(auth: Auth<Principal>, request: laravel::http::Request) -> Result<String> {
    accounts::with_login_namespace(LoginNamespace::Shared);
    let network = request.ip_network();
    let form: Login = request.validate().await?;
    let p = Accounts::login(&auth, &network, &form.login, &form.password).await?;
    Ok(format!("{}:{}", p.account_id(), p.login()))
}

async fn who(auth: Auth<Principal>) -> Result<String> {
    let p = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    Ok(format!(
        "{}:{}:{}:{}:{}",
        p.scope().key(),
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

async fn change(auth: Auth<Principal>, Valid(form): Valid<Change>) -> Result<&'static str> {
    Accounts::change_password(&auth, &form.current, &form.next).await?;
    Ok("changed")
}

async fn logout(auth: Auth<Principal>) -> Result<&'static str> {
    auth.logout().await?;
    Ok("logged out")
}

// A representative selected-site operation, not a public endpoint.
async fn selected(auth: Auth<Principal>) -> Result<String> {
    let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    let target = Scope::Site(Uuid::parse_str("10000000-0000-4000-8000-000000000003").unwrap());
    let password = Password::from("synthetic-persistent-selected-password".to_owned());
    let created = accounts::create_local(
        &actor,
        target,
        CreateAccount {
            creation_id: Uuid::from_u128(204),
            login: "persistent-selected",
            password: &password,
            grants: Grants {
                administrator: false,
                content_read: true,
                draft_edit: false,
                theme_author: false,
                media_select: false,
            },
        },
    )
    .await?;
    Ok(match created {
        CreationOutcome::Created(id) => format!("created:{id}"),
        CreationOutcome::CurrentStateMatches(id) => format!("retained:{id}"),
    })
}

// One controlled overlapping request in the disposable fixture. No
// checkpoint or artificial delay exists in the product.
pub static ENTERED: AtomicBool = AtomicBool::new(false);
pub static RELEASED: AtomicBool = AtomicBool::new(false);

async fn held_who(auth: Auth<Principal>) -> Result<String> {
    let result = who(auth).await?;
    ENTERED.store(true, Ordering::Release);
    task::timeout(8.seconds(), async {
        while !RELEASED.load(Ordering::Acquire) {
            task::sleep(10.milliseconds()).await;
        }
    })
    .await?;
    Ok(result)
}

pub fn builder(rounds: &str, controlled: bool) -> Result<ApplicationBuilder> {
    let path = std::path::PathBuf::from(
        std::env::var("ACHRIX_TOPOLOGY_FILE")
            .map_err(|_| laravel::Error::msg("Missing disposable fixture topology"))?,
    );
    let topology = Topology::load(&path)?;
    Ok(
        app::app::configure(Env::from_process(), topology, None, false, path)?
            .with_env("BCRYPT_ROUNDS", rounds)
            .with_env("SESSION_COOKIE", "achrix_session")
            .with_env("SESSION_ENCRYPT", "true")
            .with_env("SESSION_LIFETIME", "2")
            .with_routing(move |r, _| {
                r.web(move |r| {
                    r.get("/probe", counter);
                    r.get("/team/probe", counter);
                    r.get("/control/probe", counter);
                    for prefix in ["", "/team", "/control"] {
                        r.post(&format!("{prefix}/login/local"), local_login);
                        r.post(&format!("{prefix}/login/shared"), shared_login);
                        r.get(&format!("{prefix}/who"), who);
                        if controlled {
                            r.get(&format!("{prefix}/held-who"), held_who);
                        }
                        r.post(&format!("{prefix}/change"), change);
                        r.post(&format!("{prefix}/logout"), logout);
                        r.post(&format!("{prefix}/selected"), selected);
                    }
                });
            }),
    )
}
