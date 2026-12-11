// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{Scope, Topology, parse_id},
    sites::{catalog, ownership},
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
    console: &mut Console,
) -> laravel::Result<()> {
    catalog::register(
        laravel::config().section::<Topology>(),
        &id,
        &public_origin,
        &management_origin,
    )
    .await?;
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
        site.id, site.enabled, site.public_origin, site.management_origin
    ));
    Ok(())
}
