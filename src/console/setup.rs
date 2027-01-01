// SPDX-License-Identifier: MPL-2.0
//! Guided setup for the protected, pre-provisioned host profile. The
//! recorded owning state is the progress record; no second migration or
//! account engine, password journal, or public setup endpoint.
use super::{initial_credentials, initialize_admin};
use crate::{
    accounts::{self, InitialAccountState},
    config::topology::{DatabaseTarget, Scope, Topology, parse_id},
    lifecycle::{self, SetupContext},
    sites::{binding::Binding, catalog, migrations::Progress, ownership, private_root, runtime},
};
use laravel::{
    Application, Error, Result,
    console::{Console, command},
    db,
};
use uuid::Uuid;

struct Observed {
    control: Progress,
    site: Progress,
    inventory: Vec<catalog::Site>,
    root_owned: bool,
    account_state: InitialAccountState,
    control_database: String,
    site_database: String,
    control_identity: String,
    site_identity: String,
}

impl Observed {
    async fn read(topology: &Topology, id: Uuid) -> Result<Self> {
        let control =
            ownership::inspect(&db::connection("control")?, topology, Scope::Control, true).await?;
        let inventory = catalog::setup_inventory(&control).await?;
        catalog::validate_inventory(topology, &inventory)?;
        Self::read_with_control(topology, id, control, inventory).await
    }

    async fn read_with_control(
        topology: &Topology,
        id: Uuid,
        control: Progress,
        inventory: Vec<catalog::Site>,
    ) -> Result<Self> {
        let scope = Scope::Site(id);
        let placement = if control.initialized() {
            catalog::data_placement(topology, id).await?
        } else {
            None
        };
        let epoch = match &placement {
            Some(placement) => placement.epoch,
            None => ownership::INITIAL_PLACEMENT_EPOCH,
        };
        let pool = match &placement {
            Some(placement) => placement.pool_id()?,
            None => topology.site_data_pool(id)?,
        };
        let resolved = topology.bound_to_pool(id, pool)?;
        let topology = &resolved;
        let connection = topology.connection(scope)?;
        let (site, enrolled) = ownership::inspect_site_preparation(
            &connection,
            topology,
            id,
            placement.is_some(),
            true,
            epoch,
        )
        .await?;
        verify_site_runtime(topology, id, &connection, &site).await?;
        let config = laravel::config();
        for (target, progress) in [(Scope::Control, &control), (scope, &site)] {
            if !progress.ready() {
                crate::app::verify_migration_artifact(
                    topology,
                    topology.database_target(target)?,
                    &config.app.base_path,
                )?;
            }
        }
        let root_owned = private_root::inspect(topology, id)?;
        let account_state = if enrolled {
            // A compatible physical suffix never removes an enrollment or
            // changes the account projection. Use the protected owner read
            // even before ordinary runtime admission becomes available.
            accounts::inspect_initial_accounts(id, control.initialized()).await?
        } else {
            InitialAccountState::Empty
        };
        // The actual connected database names, not a credential-bearing DSN,
        // identify the reviewed resources for the operator.
        let database_name = async |target: Scope| -> Result<String> {
            topology
                .connection(target)?
                .query("SELECT current_database()::text")
                .scalar::<String>()
                .await?
                .ok_or_else(|| Error::msg("Cannot determine database name"))
        };
        let result = Self {
            control_database: database_name(Scope::Control).await?,
            site_database: database_name(scope).await?,
            control_identity: ownership::physical_identity(&db::connection("control")?).await?,
            site_identity: ownership::physical_identity(&connection).await?,
            control,
            site,
            inventory,
            root_owned,
            account_state,
        };
        if result.registered(id).is_some() && !root_owned {
            return Err(Error::msg(
                "Registered site has no matching private-root ownership marker; inspect retained state",
            ));
        }
        Ok(result)
    }

    fn registered(&self, id: Uuid) -> Option<&catalog::Site> {
        let id = id.to_string();
        self.inventory.iter().find(|site| site.id == id)
    }

    fn verify_claim(
        &self,
        topology: &Topology,
        id: Uuid,
        public: &Binding,
        management: &Binding,
        preview: Option<&Binding>,
    ) -> Result<()> {
        if let Some(site) = self.registered(id)
            && (!site.matches(public, management)? || site.preview_binding()?.as_ref() != preview)
        {
            return Err(Error::msg(
                "Site binding changed since review; retained binding unchanged. Run setup again.",
            ));
        }
        catalog::validate_claim(
            topology,
            &id.to_string(),
            public,
            management,
            preview,
            &self.inventory,
        )
    }
}

fn ensure_topology(context: &SetupContext, topology: &Topology) -> Result<()> {
    if Topology::load(&context.topology_path)?.revision() != topology.revision() {
        return Err(Error::msg(
            "Protected topology changed; run setup again to review the current targets",
        ));
    }
    Ok(())
}

async fn selected_site(
    topology: &Topology,
    explicit: Option<String>,
    console: &mut Console,
) -> Result<Uuid> {
    if let Some(id) = explicit {
        let id = parse_id(&id)?;
        topology.site(id)?;
        return Ok(id);
    }
    let ids: Vec<_> = topology.site_ids().collect();
    match ids.as_slice() {
        [] => Err(Error::msg(
            "No site is configured. Add the site's database and private root to the protected topology first.",
        )),
        [id] => Ok(*id),
        _ => {
            console.info("Multiple sites are configured. Choose the site to set up:");
            let mut details = console.verbosity() != laravel::console::Verbosity::Normal;
            loop {
                let mut options: Vec<_> = ids
                    .iter()
                    .enumerate()
                    .map(|(index, id)| {
                        let label = if details {
                            format!(
                                "Site {} — {} ({})",
                                index + 1,
                                id,
                                topology
                                    .site(*id)
                                    .expect("configured site")
                                    .private_root
                                    .display()
                            )
                        } else {
                            format!("Site {}", index + 1)
                        };
                        laravel::console::Choice::new(id.to_string(), label)
                    })
                    .collect();
                if !details {
                    options.push(laravel::console::Choice::new(
                        "details".to_owned(),
                        "Details (site identifiers and private roots)".to_owned(),
                    ));
                }
                let id = console.choice("Site", options).await?;
                if id != "details" {
                    return parse_id(&id);
                }
                details = true;
            }
        }
    }
}

fn show_administrator_state(console: &mut Console, state: InitialAccountState) {
    use InitialAccountState::*;
    match state {
        Empty => console.info("Initial administrator: missing"),
        NoEnabledAdministrator => console.warn("Administrator access unavailable: no enabled administrator account."),
        NoEnabledCredential => console.warn("Administrator access unavailable: no enabled administrator has an enabled local or installation-owned shared credential."),
        SharedUnverified => console.warn("Administrator access unverified: shared credential ownership must be checked after Control initialization."),
        AdministratorObserved => console.info("Enabled administrator and credential observed."),
    }
}

fn show_progress(console: &mut Console, label: &str, progress: &Progress) {
    if progress.ready() {
        console.success(format!("{label}: ready"));
    } else {
        console.info(format!(
            "{label}: {} native migration(s) pending",
            progress.pending().len()
        ));
    }
}

/// Inspect the protected installation without initializing, migrating,
/// registering, provisioning or starting any resource. This deliberately
/// distinguishes local preparation from actual live service/login.
#[command("achrix:status")]
async fn status(
    #[arg(long)] site: Option<String>,
    #[arg(long)] summary_json: bool,
    #[arg(long)] operator_account: Option<i64>,
    console: &mut Console,
    app: &Application,
) -> Result<()> {
    let config = app.config();
    let context = config
        .get::<SetupContext>()
        .ok_or_else(|| Error::msg("Run achrix:status directly as a protected host command"))?;
    let topology = config.section::<Topology>();
    let _lock = lifecycle::lock(&context.topology_path)?;
    ensure_topology(context, topology)?;
    let build = lifecycle::build_info();
    if let Some(account) = operator_account {
        let scope = match site.as_deref() {
            Some(id) => Scope::Site(parse_id(id)?),
            None => Scope::Control,
        };
        println!(
            "{}",
            accounts::host_operator_identity(scope, account).await?
        );
        return Ok(());
    }
    if summary_json {
        let control =
            ownership::inspect(&db::connection("control")?, topology, Scope::Control, true).await?;
        let inventory = catalog::setup_inventory(&control).await?;
        catalog::validate_inventory(topology, &inventory)?;
        let selected = site.as_deref().map(parse_id).transpose()?;
        if let Some(id) = selected {
            topology.site(id)?;
        }
        let sites = inventory
            .iter()
            .map(|site| {
                let mut record = serde_json::json!({
                    "id": site.id,
                    "enabled": site.enabled,
                    "management_address": site.management_binding()?.address()
                });
                if let Some(preview) = site.preview_binding()? {
                    record["preview_address"] = preview.origin().into();
                }
                Ok(record)
            })
            .collect::<Result<Vec<_>>>()?;
        let control_ready = control.ready();
        let selected_site = if let Some(id) = selected {
            let observed = Observed::read_with_control(topology, id, control, inventory).await?;
            Some(serde_json::json!({
                "id": id,
                "site_ready": observed.site.ready(),
                "private_root_owned": observed.root_owned,
                "registered": observed.registered(id).is_some(),
                "enabled": observed.registered(id).is_some_and(|site| site.enabled),
                "administrator_observed": observed.account_state == InitialAccountState::AdministratorObserved
            }))
        } else {
            None
        };
        println!(
            "{}",
            serde_json::json!({
                "installation": topology.identity(Scope::Control),
                "build": build,
                "control_ready": control_ready,
                "sites": sites,
                "selected_site": selected_site
            })
        );
        return Ok(());
    }
    console.info(format!(
        "AChrix {} ({}, {})",
        build.version, build.target, build.profile
    ));
    console.info(format!(
        "Source: {}",
        build.source_commit.unwrap_or("not recorded in this build")
    ));
    console.info(format!(
        "Installation: {}",
        topology.identity(Scope::Control)
    ));
    if let Some(address) = topology.control_management() {
        console.info(format!("Control management URL: {}", address.address()));
    }
    let control =
        ownership::inspect(&db::connection("control")?, topology, Scope::Control, true).await?;
    show_progress(console, "Control database", &control);
    let inventory = catalog::setup_inventory(&control).await?;
    catalog::validate_inventory(topology, &inventory)?;
    let configured: Vec<_> = topology.site_ids().collect();
    console.info(format!(
        "Sites: {} configured, {} registered",
        configured.len(),
        inventory.len()
    ));
    let selected = match site {
        Some(id) => {
            let id = parse_id(&id)?;
            topology.site(id)?;
            Some(id)
        }
        None if configured.len() == 1 => configured.first().copied(),
        None => None,
    };
    if let Some(id) = selected {
        let observed = Observed::read_with_control(topology, id, control, inventory).await?;
        console.info(format!("Site: {id}"));
        show_progress(
            console,
            &format!("Site database ({})", observed.site_database),
            &observed.site,
        );
        console.info(if observed.root_owned {
            "Private root: retained ownership verified"
        } else {
            "Private root: empty, not initialized"
        });
        if let Some(site) = observed.registered(id) {
            console.info(format!(
                "Site registration: {}",
                if site.enabled { "enabled" } else { "disabled" }
            ));
            console.info(format!("Website: {}", site.public_binding()?.address()));
            console.info(format!(
                "Configured management URL: {}",
                site.management_binding()?.address()
            ));
            if let Some(binding) = site.preview_binding()? {
                console.info(format!("Preview: {}", binding.address()));
            }
            if observed.site.ready() {
                match private_root::verify_publication(topology, id)? {
                    Some(_) => console.success("Publication root: ownership verified"),
                    None => console.info("Publication root: not configured"),
                }
            }
        } else {
            console.info("Site registration: missing");
            if observed.site.ready() && observed.root_owned {
                match ownership::verified_restore(topology, id).await {
                    Ok(Some(metadata)) => {
                        console.info(format!(
                            "Independent restore verified; site session override: {}",
                            metadata
                                .session_idle_minutes
                                .map(|minutes| minutes.to_string())
                                .unwrap_or_else(|| "inherit".into())
                        ));
                        let publication = crate::publication::store::transfer_status(id).await?;
                        console.info(format!(
                            "Retained publication: {}",
                            serde_json::to_string(&publication)?
                        ));
                    }
                    Ok(None) => {}
                    Err(error) => console.warn(error.to_string()),
                }
            }
        }
        show_administrator_state(console, observed.account_state);
    } else if configured.len() > 1 {
        console.info("Select a site with --site UUID to inspect its database and private root.");
        for site in inventory {
            console.info(format!(
                "{}  {}  {}",
                site.id,
                if site.enabled { "enabled" } else { "disabled" },
                site.management_binding()?.address()
            ));
        }
    }
    match app.encrypter() {
        Ok(_) => console.success("Native application key: available"),
        Err(_) => console.warn("Native application key: missing or invalid; configure APP_KEY"),
    }
    match crate::admin::verify_setup_resources() {
        Ok(()) => console.success("Management build resources: available"),
        Err(e) => console.warn(format!("Management build resources: {e}")),
    }
    console.info("Live service, ingress and administrator login are not verified by this command.");
    Ok(())
}

// A complete current schema is not evidence that the serving identity
// can use it. First-use checks the separate runtime role before atomic
// native initialization installs the complete grants.
async fn verify_site_runtime(
    topology: &Topology,
    site: Uuid,
    owner: &db::Connection,
    progress: &Progress,
) -> Result<()> {
    if progress.initialized() {
        runtime::verify_profile(topology, site, owner).await
    } else {
        runtime::preflight(topology, topology.site_data_pool(site)?, owner).await
    }
}

/// Machine-readable preflight for the protected native service adapter.
/// Only registered scopes are considered for an installation-wide update;
/// ordinary guided setup owns initial site registration and credentials.
/// Do not emit protected configuration, passwords or connection URLs.
#[command("achrix:host-plan")]
async fn host_plan(app: &Application) -> Result<()> {
    let config = app.config();
    let context = config
        .get::<SetupContext>()
        .ok_or_else(|| Error::msg("Run host-plan directly as a protected host command"))?;
    let topology = config.section::<Topology>();
    let _lock = lifecycle::lock(&context.topology_path)?;
    ensure_topology(context, topology)?;
    app.encrypter()?;
    crate::admin::verify_setup_resources()?;
    let control_connection = db::connection("control")?;
    let control = ownership::inspect(&control_connection, topology, Scope::Control, true).await?;
    crate::app::verify_migration_artifact(
        topology,
        DatabaseTarget::Control,
        &config.app.base_path,
    )?;
    let inventory = catalog::setup_inventory(&control).await?;
    catalog::validate_inventory(topology, &inventory)?;
    let mut targets = vec![serde_json::json!({
        "scope": "control", "pending": control.pending(),
        "database_identity": ownership::physical_identity(&control_connection).await?
    })];
    let mut sites = Vec::new();
    let mut planned_pools = std::collections::BTreeSet::new();
    for site in inventory {
        let id = parse_id(&site.id)?;
        let scope = Scope::Site(id);
        let placement = catalog::data_placement(topology, id)
            .await?
            .ok_or_else(|| Error::msg("Registered site data placement missing"))?;
        let resolved = topology.bound_to_pool(id, placement.pool_id()?)?;
        let topology = &resolved;
        let connection = topology.connection(scope)?;
        let progress =
            ownership::inspect_at_epoch(&connection, topology, scope, false, placement.epoch)
                .await?;
        verify_site_runtime(topology, id, &connection, &progress).await?;
        crate::app::verify_migration_artifact(
            topology,
            topology.database_target(scope)?,
            &config.app.base_path,
        )?;
        private_root::verify(topology, id)?;
        crate::media::placement::root(id).await?;
        private_root::verify_publication(topology, id)?;
        let target = topology.database_target(scope)?;
        if planned_pools.insert(target) {
            targets.push(serde_json::json!({
                "scope": target.key(), "pending": progress.pending(),
                "database_identity": ownership::physical_identity(&connection).await?
            }));
        }
        let mut record = serde_json::json!({
            "id": id, "enabled": site.enabled,
            "management_url": site.management_binding()?.address(),
            "public_url": site.public_binding()?.address()
        });
        if let Some(preview) = site.preview_binding()? {
            record["preview_url"] = preview.origin().into();
        }
        sites.push(record);
    }
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "installation": topology.identity(Scope::Control),
            "build": lifecycle::build_info(),
            "targets": targets,
            "registered_sites": sites,
            "configured_sites": topology.site_ids().count(),
        }))?
    );
    Ok(())
}

async fn ask_binding(
    console: &mut Console,
    label: &str,
    topology: &Topology,
    id: Uuid,
    observed: &Observed,
) -> Result<Binding> {
    let topology = topology.clone();
    let inventory = observed.inventory.clone();
    let value = console
        .ask(label)
        .required(true)
        .validate(move |value: &String| {
            let binding = Binding::parse(value)?;
            catalog::validate_claim(
                &topology,
                &id.to_string(),
                &binding,
                &binding,
                None,
                &inventory,
            )
        })
        .await?;
    Binding::parse(&value)
}

fn show_setup_plan(
    console: &mut Console,
    observed: &Observed,
    id: Uuid,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
    create_admin: bool,
) {
    console.new_line();
    console.markup("<options=bold>Review setup</>");
    console.info(format!("Website: {}", public.address()));
    console.info(format!("Management: {}", management.address()));
    if let Some(preview) = preview {
        console.info(format!("Theme preview: {}", preview.origin()));
    }
    for (label, progress) in [
        ("Control database", &observed.control),
        ("Site database", &observed.site),
    ] {
        if !progress.ready() {
            console.info(format!(
                "{label}: apply {} pending migration(s)",
                progress.pending().len()
            ));
            if console.verbosity() != laravel::console::Verbosity::Normal {
                console.info(progress.pending().join(", "));
            }
        }
    }
    console.info(if observed.registered(id).is_some() {
        "Retain site registration and reconcile membership discovery"
    } else {
        "Register site and initialize its owned private root"
    });
    if create_admin {
        console.info("Create the first site administrator; no separate Control administrator");
    }
    console.info("Existing data, accounts and configuration are not replaced.");
}

async fn migrate(
    context: &SetupContext,
    topology: &Topology,
    scope: Scope,
    identity: &str,
    console: &mut Console,
) -> Result<()> {
    let target = match scope {
        Scope::Control => DatabaseTarget::Control,
        Scope::Site(site) => {
            DatabaseTarget::SitePool(catalog::effective_pool(topology, site).await?)
        }
    };
    let normal = console.verbosity() == laravel::console::Verbosity::Normal;
    let label = if normal {
        match target {
            DatabaseTarget::Control => "Control database".to_owned(),
            DatabaseTarget::SitePool(_) => "Site database".to_owned(),
        }
    } else {
        target.key()
    };
    console.step(format!("{label}: applying migrations"));
    if let Err(error) =
        lifecycle::migrate_physical(context, topology, target, Some(identity), false).await
    {
        if !normal {
            return Err(error);
        }
        // The child may repeat the physical target or include database diagnostics.
        let message = error.to_string().to_ascii_lowercase();
        let action = if message.contains("permission denied") {
            "Check database permissions."
        } else if message.contains("connection refused") {
            "Check database availability and connection settings."
        } else if message.contains("no space left") {
            "Free disk space before retrying."
        } else {
            "Check the database logs."
        };
        return Err(Error::msg(format!(
            "{label}: migration incomplete. {action} Resume setup after correcting the problem. Use verbose setup for technical details."
        )));
    }
    console.success(format!("{label}: migrations completed"));
    Ok(())
}

/// Inspect and prepare one explicitly owned site using the native lifecycle.
#[command("achrix:setup")]
async fn setup(
    /// Select an existing physical site binding by UUID (otherwise choose interactively).
    #[arg(long)]
    site: Option<String>,
    /// Previously reviewed website address from the host installer.
    #[arg(long)]
    public_url: Option<String>,
    /// Previously reviewed management address from the host installer.
    #[arg(long)]
    management_url: Option<String>,
    /// Dedicated Theme preview origin reviewed during first use.
    #[arg(long)]
    preview_origin: Option<String>,
    console: &mut Console,
    app: &Application,
) -> Result<()> {
    let config = app.config();
    let context = config
        .get::<SetupContext>()
        .ok_or_else(|| Error::msg("Run achrix:setup directly as a protected host command"))?;
    let topology = config.section::<Topology>();
    app.encrypter().map_err(|e| {
        Error::msg(format!(
            "Configure a valid persistent APP_KEY before setup: {e}"
        ))
    })?;
    crate::admin::verify_setup_resources()?;

    console.markup("<fg=cyan;options=bold>AChrix / Guided setup</>");
    let id = selected_site(topology, site, console).await?;
    let scope = Scope::Site(id);
    let details = console.verbosity() != laravel::console::Verbosity::Normal;
    if details {
        console.info(format!(
            "Installation: {}",
            topology.identity(Scope::Control)
        ));
        console.info(format!("Site: {id}"));
        console.info(format!(
            "Private root: {}",
            topology.site(id)?.private_root.display()
        ));
    }
    let lock = lifecycle::lock(&context.topology_path)?;
    ensure_topology(context, topology)?;
    let observed = Observed::read(topology, id).await?;
    console.new_line();
    console.markup("<options=bold>Current state</>");
    let database_label = |name: &str, database: &str| {
        if details {
            format!("{name} database ({database})")
        } else {
            format!("{name} database")
        }
    };
    show_progress(
        console,
        &database_label("Control", &observed.control_database),
        &observed.control,
    );
    show_progress(
        console,
        &database_label("Site", &observed.site_database),
        &observed.site,
    );
    console.info(if observed.root_owned {
        "Private root: retained ownership verified"
    } else {
        "Private root: empty, ready to initialize"
    });
    console.success("Management build and native application key available");

    let (public, management, enabled) = if let Some(site) = observed.registered(id) {
        console.success("Site registration retained");
        (
            site.public_binding()?,
            site.management_binding()?,
            site.enabled,
        )
    } else {
        console.info("Site registration: not yet created");
        let public = if let Some(value) = public_url.as_deref() {
            Binding::parse(value)?
        } else {
            ask_binding(
                console,
                "Website URL (HTTP or HTTPS)",
                topology,
                id,
                &observed,
            )
            .await?
        };
        let management = if let Some(value) = management_url.as_deref() {
            Binding::parse(value)?
        } else {
            ask_binding(
                console,
                "Management URL (HTTP or HTTPS)",
                topology,
                id,
                &observed,
            )
            .await?
        };
        (public, management, true)
    };
    // A resumed host installer must never silently replace a retained binding
    // or claim its old reviewed address is the currently registered one.
    for (supplied, retained) in [
        (public_url.as_deref(), &public),
        (management_url.as_deref(), &management),
    ] {
        if let Some(value) = supplied
            && Binding::parse(value)? != *retained
        {
            return Err(Error::msg(
                "Retained site binding differs from the installer review",
            ));
        }
    }
    let preview = match preview_origin {
        Some(value) => Some(Binding::from_parts(&value, "/")?),
        None => match observed.registered(id) {
            Some(site) => site.preview_binding()?,
            None => None,
        },
    };
    observed.verify_claim(topology, id, &public, &management, preview.as_ref())?;
    let credentials = if !enabled {
        console.warn("Site is disabled; setup will preserve that state.");
        None
    } else if !observed.account_state.bootstrap_eligible() {
        console.info("Existing accounts retained; no administrator password requested or reset");
        show_administrator_state(console, observed.account_state);
        None
    } else {
        show_administrator_state(console, observed.account_state);
        Some(initial_credentials(console, true).await?)
    };

    show_setup_plan(
        console,
        &observed,
        id,
        &public,
        &management,
        preview.as_ref(),
        credentials.is_some(),
    );
    if !console
        .confirm("Apply this setup plan?")
        .default(false)
        .await?
    {
        console.info("Cancelled; no setup changes were made.");
        return Ok(());
    }
    // Release the same host lock only for the native command phase, which
    // acquires it itself. Each mutation is serialized. Reentry observes
    // durable native state; there is no cross-database transaction.
    drop(lock);
    for (target, progress, identity) in [
        (
            Scope::Control,
            &observed.control,
            &observed.control_identity,
        ),
        (scope, &observed.site, &observed.site_identity),
    ] {
        if !progress.ready() {
            ensure_topology(context, topology)?;
            migrate(context, topology, target, identity, console).await?;
        }
    }
    let _lock = lifecycle::lock(&context.topology_path)?;
    ensure_topology(context, topology)?;
    let current = Observed::read(topology, id).await?;
    if current.control_identity != observed.control_identity
        || current.site_identity != observed.site_identity
    {
        return Err(Error::msg(
            "Database targets changed since review. Run setup again.",
        ));
    }
    if !current.control.ready() || !current.site.ready() {
        return Err(Error::msg(
            "Migration state is incomplete. Run setup again to resume.",
        ));
    }
    current.verify_claim(topology, id, &public, &management, preview.as_ref())?;
    if current
        .registered(id)
        .is_some_and(|site| site.enabled != enabled)
        || (!observed.account_state.bootstrap_eligible()
            && current.account_state.bootstrap_eligible())
    {
        return Err(Error::msg(
            "Site or account state changed since review. Run setup again to inspect current state.",
        ));
    }
    console.step("Verifying site registration and owned private root");
    lifecycle::register_site(topology, id, &public, &management,preview.as_ref()).await
        .map_err(|e| e.context("Native migrations retained; site registration not confirmed. Inspect the error and run setup again."))?;
    let initialized_login = if let Some((login, password)) = credentials {
        console.step("Initializing the first site administrator");
        initialize_admin(scope, &login, &password).await
            .map_err(|e| e.context("Site registration retained; initial administrator not confirmed. Inspect current account state and run setup again."))?;
        // Display only this invocation's confirmed input. Reentry never
        // fetches existing login names or stores a credential summary.
        (login != password.as_str()).then_some(login)
    } else {
        None
    };
    ownership::verify_ready(topology, Scope::Control).await?;
    ownership::verify_ready(topology, scope).await?;
    private_root::verify(topology, id)?;
    let registered = catalog::find(&id.to_string())
        .await?
        .ok_or_else(|| Error::msg("Site registration could not be confirmed"))?;
    if !registered.matches(&public, &management)? || registered.preview_binding()? != preview {
        return Err(Error::msg(
            "Retained site binding changed; inspect current registration",
        ));
    }
    crate::sites::catalog::verify_inventory(topology).await?;
    crate::admin::verify_setup_resources()?;
    console.new_line();
    console.success("Database, registration, private root and management resources verified.");
    console.info(format!(
        "Configured management URL: {}",
        management.address()
    ));
    if !registered.enabled {
        console.warn("Site is disabled; administrator sign-in is unavailable. Use authorized Control management or recovery where available; retained state has not been reset or enabled.");
    } else {
        let state = accounts::inspect_initial_accounts(id, true).await?;
        show_administrator_state(console, state);
        match state {
            InitialAccountState::AdministratorObserved => {
                if let Some(login) = initialized_login {
                    console.info(format!("Administrator username: {login:?}"));
                    console.info("Sign in with the password you chose during setup.");
                }
                console.info("Start or restart the configured service and verify administrator sign-in at this URL.");
            }
            InitialAccountState::Empty => console.warn(
                "Initial administrator is missing. Run guided setup again to inspect and initialize the empty account scope."
            ),
            _ => console.warn(
                "Use an authorized Control administrator, if available, to inspect this site's accounts and credentials; otherwise follow authorized recovery. Setup does not reset retained accounts or credentials."
            ),
        }
    }
    console.info("Live service and login have not been verified by this command.");
    Ok(())
}
