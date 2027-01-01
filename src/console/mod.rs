// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{Scope, Topology, parse_id},
    sites::{binding::Binding, catalog, ownership},
};
use laravel::console::{Console, command};

mod enrollment;
mod managed_domain;
mod setup;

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
    if let Scope::Site(site) = scope {
        ownership::verify_runtime_profile(topology, site).await?;
    }
    if let Scope::Site(id) = scope {
        if catalog::find(&id.to_string()).await?.is_none() {
            return Err(laravel::Error::msg("Site is not registered in Control"));
        }
        crate::sites::private_root::verify(topology, id)?;
        crate::media::placement::root(id).await?;
    }
    console.success(format!("{}: initialized database verified", scope.key()));
    Ok(())
}

fn site_bindings(
    public_origin: &str,
    management_origin: &str,
    public_base_path: Option<String>,
    management_base_path: Option<String>,
    preview_origin: Option<String>,
) -> laravel::Result<(Binding, Binding, Option<Binding>)> {
    let public = Binding::from_parts(public_origin, public_base_path.as_deref().unwrap_or("/"))?;
    let management = Binding::from_parts(
        management_origin,
        management_base_path.as_deref().unwrap_or("/"),
    )?;
    let preview = preview_origin
        .as_deref()
        .map(|value| Binding::from_parts(value, "/"))
        .transpose()?;
    Ok((public, management, preview))
}

/// Register an already initialized, independently bound site in Control.
#[command("achrix:register-site")]
async fn register_site(
    id: String,
    #[arg(long)] public_origin: String,
    #[arg(long)] management_origin: String,
    #[arg(long)] public_base_path: Option<String>,
    #[arg(long)] management_base_path: Option<String>,
    #[arg(long)] preview_origin: Option<String>,
    #[arg(long)] managed_domain: bool,
    #[arg(long)] activate_control: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let (public, management, preview) = site_bindings(
        &public_origin,
        &management_origin,
        public_base_path,
        management_base_path,
        preview_origin,
    )?;
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let site = parse_id(&id)?;
    if activate_control && !managed_domain {
        return Err(laravel::Error::msg(
            "Control activation requires managed domain setup",
        ));
    }
    if managed_domain {
        managed_domain::register(topology, site, &public, &management, preview.as_ref()).await?;
    } else {
        crate::lifecycle::register_site(topology, site, &public, &management, preview.as_ref())
            .await?;
    }
    console.success(format!("Site {id}: catalog registration verified"));
    Ok(())
}

/// Capture the selected site into a private, portable file under its
/// native and local operation fences. Source data is not changed.
#[command("achrix:capture-site")]
async fn capture_site(
    #[arg(long)] site: String,
    #[arg(long)] output: std::path::PathBuf,
    #[arg(long)] operation_id: Option<String>,
    #[arg(long)] expected_review: Option<String>,
    #[arg(long)] plan: bool,
    #[arg(long)] json: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let site = parse_id(&site)?;
    let operation_id = operation_id.as_deref().map(parse_id).transpose()?;
    if plan {
        let reviewed = crate::lifecycle::capture::review(site, output, operation_id).await?;
        println!("{}", serde_json::to_string_pretty(&reviewed)?);
        return Ok(());
    }
    let result =
        crate::lifecycle::capture::capture(site, output, operation_id, expected_review.as_deref())
            .await?;
    if json {
        println!("{}", serde_json::to_string(&result)?);
        return Ok(());
    }
    console.success(format!(
        "Site capture {}: {}",
        if result.retained_match {
            "retained and verified"
        } else {
            "written"
        },
        result.path.display()
    ));
    console.info(format!("SHA256: {}", result.sha256));
    console.info(format!("Bytes: {}", result.bytes));
    console.info("Capture integrity verified. Keep this private file and its digest protected; independent restoration and activation have not been performed.");
    Ok(())
}

/// Review or move the selected site's independently chosen placement components.
/// Omit unchanged components; other private/public roots and identity remain.
#[command("achrix:move-site-placement")]
async fn move_site_placement(
    #[arg(long)] site: String,
    #[arg(long)] target_pool: Option<String>,
    #[arg(long)] target_media_pool: Option<String>,
    #[arg(long)] operation_id: String,
    #[arg(long)] expected_review: Option<String>,
    #[arg(long)] plan: bool,
) -> laravel::Result<()> {
    let site = parse_id(&site)?;
    let target = target_pool.as_deref().map(parse_id).transpose()?;
    let target_media = target_media_pool
        .as_deref()
        .map(|value| {
            if value == "private" {
                Ok(None)
            } else {
                parse_id(value).map(Some)
            }
        })
        .transpose()?;
    let operation = parse_id(&operation_id)?;
    let result = if plan {
        crate::lifecycle::capture::review_move(site, target, target_media, operation).await?
    } else {
        let expected = expected_review.as_deref().ok_or_else(|| {
            laravel::Error::msg(
                "Review the selected data move with --plan, then supply --expected-review",
            )
        })?;
        crate::lifecycle::capture::move_site_placement(
            site,
            target,
            target_media,
            operation,
            expected,
        )
        .await?
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

/// Restore a trusted exact capture into an independent, empty owned target.
/// This does not register or activate the destination.
#[command("achrix:restore-site")]
async fn restore_site(
    #[arg(long)] site: String,
    #[arg(long)] bundle: std::path::PathBuf,
    #[arg(long)] sha256: String,
    #[arg(long)] expected_review: Option<String>,
    #[arg(long)] check_cancel: bool,
    #[arg(long)] plan: bool,
    #[arg(long)] json: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let site = parse_id(&site)?;
    if check_cancel {
        if plan {
            return Err(laravel::Error::msg(
                "Select either review or cancellation proof",
            ));
        }
        let digest = expected_review
            .as_deref()
            .ok_or_else(|| laravel::Error::msg("Cancellation requires the retained review"))?;
        let proof = crate::lifecycle::capture::check_cancel(site, bundle, sha256, digest).await?;
        println!("{proof}");
        return Ok(());
    }
    if plan {
        let review = crate::lifecycle::capture::review_restore(site, bundle, sha256).await?;
        println!("{}", serde_json::to_string_pretty(&review)?);
        return Ok(());
    }
    let result =
        crate::lifecycle::capture::restore(site, bundle, sha256, expected_review.as_deref())
            .await?;
    if json {
        println!("{}", serde_json::to_string(&result)?);
    } else {
        console.success(result.description());
    }
    Ok(())
}

/// Review or explicitly reconcile historical links returning to this installation.
#[command("achrix:reconcile-transferred-links")]
async fn reconcile_transferred_links(
    #[arg(long)] site: String,
    #[arg(long)] expected_links: Option<String>,
    console: &mut Console,
) -> laravel::Result<()> {
    let site = parse_id(&site)?;
    if let Some(expected) = expected_links {
        let result = crate::accounts::transfer::reconcile_returning(site, &expected).await?;
        console.success(format!(
            "Returning-link reconciliation: {}",
            serde_json::to_string(&result)?
        ));
    } else {
        let review = crate::accounts::transfer::review_returning(site).await?;
        console.info(format!(
            "Returning-link review: {}",
            serde_json::to_string(&review)?
        ));
        console.info("Review the account references; supply --expected-links with this digest to detach them while retaining provenance. No changes made.");
    }
    Ok(())
}

/// Create a separate local recovery administrator for a verified unregistered restore.
#[command("achrix:recover-transferred-admin")]
async fn recover_transferred_admin(
    #[arg(long)] site: String,
    #[arg(long)] operation_id: String,
    console: &mut Console,
) -> laravel::Result<()> {
    use crate::accounts::CreationOutcome;
    let site = parse_id(&site)?;
    let operation_id = parse_id(&operation_id)?;
    crate::accounts::transfer::review_returning(site).await?;
    console.info(format!(
        "Independent destination {site}, recovery operation {operation_id}"
    ));
    console.info("Creates a distinct local administrator or verifies an exact retained match. Existing accounts and credentials are not reset.");
    let (login, password) = initial_credentials(console, false).await?;
    if !console
        .confirm("Create this destination recovery administrator?")
        .default(false)
        .await?
    {
        console.info("Cancelled; no account was changed.");
        return Ok(());
    }
    match crate::accounts::recover_transferred_administrator(site, operation_id, &login, &password)
        .await?
    {
        CreationOutcome::Created(id) => {
            console.success(format!("Destination administrator created: account {id}"))
        }
        CreationOutcome::CurrentStateMatches(id) => console.success(format!(
            "Destination administrator retained match: account {id}"
        )),
    }
    Ok(())
}

/// Rebuild only the active publication for a verified unregistered restore.
#[command("achrix:prepare-transferred-publication")]
async fn prepare_transferred_publication(
    #[arg(long)] site: String,
    #[arg(long)] public_origin: String,
    #[arg(long)] management_origin: String,
    #[arg(long)] public_base_path: Option<String>,
    #[arg(long)] management_base_path: Option<String>,
    #[arg(long)] preview_origin: Option<String>,
    #[arg(long)] operation_id: String,
    #[arg(long)] expected_generation: String,
    console: &mut Console,
) -> laravel::Result<()> {
    let (public, management, preview) = site_bindings(
        &public_origin,
        &management_origin,
        public_base_path,
        management_base_path,
        preview_origin,
    )?;
    console.info(format!("Destination site {site}: public={} management={}; reviewed active generation {expected_generation}", public.address(), management.address()));
    let result = crate::publication::store::prepare_transferred_publication(
        parse_id(&site)?,
        public,
        management,
        preview,
        operation_id,
        expected_generation,
    )
    .await?;
    console.success(format!(
        "Destination publication operation {}: {} generation {}",
        result.operation_id,
        result.state,
        result.generation.as_deref().unwrap_or("none")
    ));
    if result.state == "confirmed" {
        console.info("Only the retained active publication was regenerated. No registration, ingress activation, source retirement or draft publication was performed.");
    } else {
        console.warn("The unselected preparation is stale; no publication selection was made by this operation. Review the current destination before creating another operation.");
    }
    Ok(())
}

/// Verify an exact portable capture without extracting or restoring it.
#[command("achrix:verify-capture")]
async fn verify_capture(
    #[arg(long)] bundle: std::path::PathBuf,
    #[arg(long)] sha256: String,
    #[arg(long)] json: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let observed = laravel::task::spawn_blocking(move || {
        crate::lifecycle::capture::verify(&bundle, &sha256, json)
    })
    .await??;
    if json {
        println!("{observed}");
    } else {
        console.success(observed);
    }
    Ok(())
}

/// Reclaim only unreachable publication artifacts after the serving profile
/// has drained its shared reader leases. Retain exact operation receipts.
#[command("achrix:reclaim-publication")]
async fn reclaim_publication(
    #[arg(long)] site: String,
    console: &mut Console,
) -> laravel::Result<()> {
    let result = crate::publication::maintenance::reclaim(parse_id(&site)?).await?;
    console.success(format!(
        "Site {site}: retained {} publication nodes; reclaimed {}",
        result.retained_nodes, result.removed_nodes
    ));
    Ok(())
}

/// Reclaim only unpinned canonical objects in an explicitly compatible Media pool.
#[command("achrix:reclaim-media-pool")]
async fn reclaim_media_pool(
    #[arg(long)] pool: String,
    console: &mut Console,
) -> laravel::Result<()> {
    let count = crate::media::maintenance::reclaim_pool(parse_id(&pool)?).await?;
    console.success(format!(
        "Media pool {pool}: reclaimed {count} unpinned objects"
    ));
    Ok(())
}

/// Reclaim unrecorded private Media files and abandoned stages only.
/// All committed source and representation versions remain retained.
#[command("achrix:reclaim-media")]
async fn reclaim_media(#[arg(long)] site: String, console: &mut Console) -> laravel::Result<()> {
    let result = crate::media::maintenance::reclaim(parse_id(&site)?).await?;
    console.success(format!("Site {site}: retained {} Media files; reclaimed {} unrecorded files and {} abandoned stages",result.retained_files,result.removed_files,result.removed_stages));
    if result.removed_pool_receipts != 0 || result.removed_pool_objects != 0 {
        console.info(format!("Compatible Media pool: reconciled {} unrecorded reference receipts; reclaimed {} unpinned objects",
            result.removed_pool_receipts, result.removed_pool_objects));
    }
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
    if let Some(binding) = site.preview_binding()? {
        console.info(format!("preview={}", binding.address()));
    }
    Ok(())
}

/// Initialize the first local administrator in one explicitly owned scope.
/// The operator already has protected installation configuration access.
/// This is neither password recovery nor an ordinary account-creation path.
#[command("achrix:bootstrap-admin")]
async fn bootstrap_admin(
    scope: String,
    #[arg(long)] managed_control_url: Option<String>,
    console: &mut Console,
) -> laravel::Result<()> {
    use crate::accounts::CreationOutcome;
    use laravel::Error;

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
    if let Some(expected) = &managed_control_url {
        if scope != Scope::Control || address.as_ref() != Some(expected) {
            return Err(Error::msg("Control address changed since review"));
        }
        if crate::accounts::control_administrator_present().await? {
            console.success("Enabled Control administrator retained");
            return Ok(());
        }
    }
    console.info(format!("Initial local administrator: {}", scope.key()));
    if let Some(address) = &address {
        console.info(format!("Configured management address: {address}"));
    }
    console.info("Creates the first administrator or verifies an exact retained match; does not reset an existing account.");
    let (login, password) = initial_credentials(console, managed_control_url.is_some()).await?;
    if !console
        .confirm("Initialize this administrator?")
        .default(false)
        .await?
    {
        console.info("Cancelled; no account was changed.");
        if managed_control_url.is_some()
            && !crate::accounts::control_administrator_present().await?
        {
            return Err(Error::msg("Control administrator setup was not completed"));
        }
        return Ok(());
    }
    let outcome = initialize_admin(scope, &login, &password).await?;
    if managed_control_url.is_some() && !crate::accounts::control_administrator_present().await? {
        return Err(Error::msg("Control administrator was not verified"));
    }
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

// The guided flow keeps already valid answers while retrying invalid
// password input or confirmation. The direct bootstrap command retains
// its existing prompt and failure contract.
async fn initial_credentials(
    console: &mut Console,
    guided: bool,
) -> laravel::Result<(String, laravel::hash::Password)> {
    use laravel::{Error, hash::Password};
    let login = console.ask("Administrator username").required(true).await?;
    let retry = guided && console.is_interactive();
    let password = loop {
        let password = Password::from(console.password("Administrator password").await?);
        match crate::accounts::validate_new_password(&password) {
            Ok(()) => break password,
            Err(error) if retry => console.warn(error.to_string()),
            Err(error) => return Err(error),
        }
    };
    loop {
        let confirmation = Password::from(console.password("Confirm password").await?);
        if password.as_str() == confirmation.as_str() {
            return Ok((login, password));
        }
        if !retry {
            return Err(Error::msg("Passwords do not match; no account was changed"));
        }
        console.warn("Passwords do not match. Confirm the same password again.");
    }
}

async fn initialize_admin(
    scope: Scope,
    login: &str,
    password: &laravel::hash::Password,
) -> laravel::Result<crate::accounts::CreationOutcome<i64>> {
    crate::accounts::bootstrap_initial(scope, login, password).await.map_err(|error| {
        if error.status().as_u16() == 409 {
            laravel::Error::msg("Existing administrator state does not match; no account was changed. Use authorized account management or recovery.")
        } else {
            error
        }
    })
}
