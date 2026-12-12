// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{Scope, Topology, parse_id},
    sites::{binding::Binding, catalog, ownership},
};
use laravel::console::{Console, command};

/// Verify the initialized Control database, or an explicitly selected site.
#[command("achrix:ready")]
async fn ready(#[arg(long)] site: Option<String>, console: &mut Console) -> laravel::Result<()> {
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let scope = match site {
        Some(id) => Scope::Site(parse_id(&id)?),
        None => Scope::Control,
    };
    ownership::verify_ready(topology, scope).await?;
    if let Scope::Site(id) = scope {
        if catalog::find(&id.to_string()).await?.is_none() {
            return Err(laravel::Error::msg("Site is not registered in Control"));
        }
        crate::sites::private_root::verify(topology, id)?;
    }
    console.success(format!(
        "{}: initialized database verified",
        scope.connection_name()
    ));
    Ok(())
}

/// Register an already initialized, independently bound site in Control.
#[command("achrix:register-site")]
async fn register_site(
    id: String,
    #[arg(long)] public_origin: String,
    #[arg(long)] management_origin: String,
    #[arg(long)] public_base_path: Option<String>,
    #[arg(long)] management_base_path: Option<String>,
    console: &mut Console,
) -> laravel::Result<()> {
    let public = Binding::from_parts(&public_origin, public_base_path.as_deref().unwrap_or("/"))?;
    let management = Binding::from_parts(
        &management_origin,
        management_base_path.as_deref().unwrap_or("/"),
    )?;
    catalog::register(
        laravel::config().section::<Topology>(),
        &id,
        &public,
        &management,
    )
    .await?;
    crate::accounts::reconcile_registered_site(parse_id(&id)?).await.map_err(|e|
        e.context("Site registration retained; shared membership discovery reconciliation incomplete. Retry the exact registered site"))?;
    console.success(format!("Site {id}: catalog registration verified"));
    Ok(())
}

/// Inspect the declared site without opening the site's database.
#[command("achrix:site")]
async fn site(id: String, console: &mut Console) -> laravel::Result<()> {
    let site = catalog::find(&id)
        .await?
        .ok_or_else(|| laravel::Error::msg("Site not registered"))?;
    console.info(format!(
        "{} enabled={} public={} management={}",
        site.id,
        site.enabled,
        site.public_binding()?.address(),
        site.management_binding()?.address()
    ));
    Ok(())
}

/// Initialize the first local administrator in one explicitly owned scope.
/// The operator already has protected installation configuration access.
/// This is neither password recovery nor an ordinary account-creation path.
#[command("achrix:bootstrap-admin")]
async fn bootstrap_admin(scope: String, console: &mut Console) -> laravel::Result<()> {
    use crate::accounts::{self, CreationOutcome};
    use laravel::{Error, hash::Password};

    let scope = Scope::parse(&scope)?;
    let config = laravel::config();
    let topology = config.section::<Topology>();
    ownership::verify_ready(topology, scope).await?;
    let address = match scope {
        Scope::Control => topology.control_management().map(Binding::address),
        Scope::Site(id) => {
            let site = catalog::find(&id.to_string())
                .await?
                .filter(|site| site.enabled)
                .ok_or_else(|| Error::msg("Site is not registered or enabled"))?;
            crate::sites::private_root::verify(topology, id)?;
            Some(site.management_binding()?.address())
        }
    };
    console.info(format!(
        "Initial local administrator: {}",
        scope.connection_name()
    ));
    if let Some(address) = &address {
        console.info(format!("Configured management address: {address}"));
    }
    console.info("Creates the first administrator or verifies an exact retained match; does not reset an existing account.");
    let login = console.ask("Administrator username").required(true).await?;
    // Let the owning password validator decide validity; the native
    // required prompt additionally rejects whitespace-only input.
    let password = Password::from(console.password("Administrator password").await?);
    accounts::validate_new_password(&password)?;
    let confirmation = Password::from(console.password("Confirm password").await?);
    if password.as_str() != confirmation.as_str() {
        return Err(Error::msg("Passwords do not match; no account was changed"));
    }
    drop(confirmation);
    if !console
        .confirm("Initialize this administrator?")
        .default(false)
        .await?
    {
        console.info("Cancelled; no account was changed.");
        return Ok(());
    }
    let outcome = accounts::bootstrap_initial(scope, &login, &password).await
        .map_err(|error| {
            if error.status().as_u16() == 409 {
                Error::msg("Existing administrator state does not match; no account was changed. Use authorized account management or recovery.")
            } else {
                error
            }
        })?;
    match outcome {
        CreationOutcome::Created(id) => {
            console.success(format!("Initial administrator created: account {id}"))
        }
        CreationOutcome::CurrentStateMatches(id) => console.success(format!(
            "Initial administrator retained match: account {id}"
        )),
    }
    Ok(())
}
