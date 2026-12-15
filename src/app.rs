// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{Scope, Topology},
    sites::{migrations, ownership},
};
use laravel::{Application, config::Env, foundation::ApplicationBuilder};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct MigrationTarget {
    pub scope: Scope,
    pub identity: Uuid,
}

pub fn configure(
    env: Env,
    topology: Topology,
    target: Option<Scope>,
    allow_initial: bool,
    topology_path: PathBuf,
) -> laravel::Result<ApplicationBuilder> {
    configure_inner(env, topology, target, allow_initial, topology_path, None)
}

/// Ordinary HTTP serving uses only the configured restricted site roles.
pub fn configure_serving(
    env: Env,
    topology: Topology,
    topology_path: PathBuf,
) -> laravel::Result<ApplicationBuilder> {
    configure_inner(env, topology.serving(), None, false, topology_path, None)
}

pub fn configure_offline(
    env: Env,
    topology: Topology,
    topology_path: PathBuf,
) -> laravel::Result<ApplicationBuilder> {
    Ok(
        configure_inner(env, topology, None, false, topology_path, None)?.with_config(
            |config, _| {
                config.set(crate::lifecycle::OfflineMaintenance);
            },
        ),
    )
}

pub fn configure_setup(
    env: Env,
    topology: Topology,
    topology_path: PathBuf,
    executable: PathBuf,
) -> laravel::Result<ApplicationBuilder> {
    let setup = crate::lifecycle::SetupContext {
        topology_path: topology_path.clone(),
        executable,
    };
    configure_inner(env, topology, None, false, topology_path, Some(setup))
}

pub(crate) fn verify_migration_artifact(
    topology: &Topology,
    scope: Scope,
    base_path: &Path,
) -> laravel::Result<()> {
    if laravel::db::SchemaDumps::default()
        .for_connection(&topology.connection_name(scope)?, base_path)?
        .is_some()
    {
        return Err(laravel::Error::msg(
            "Unsupported schema artifact in forward migration profile",
        ));
    }
    Ok(())
}

fn configure_inner(
    env: Env,
    topology: Topology,
    target: Option<Scope>,
    allow_initial: bool,
    topology_path: PathBuf,
    setup: Option<crate::lifecycle::SetupContext>,
) -> laravel::Result<ApplicationBuilder> {
    let guided = setup.is_some();
    let database = topology.database(target)?;
    let boot_topology = topology.clone();
    let migration_target = target
        .map(|scope| -> laravel::Result<_> {
            Ok(MigrationTarget {
                scope,
                identity: topology.database_identity(scope)?,
            })
        })
        .transpose()?;
    let expected_database = env.get::<String>("ACHRIX_EXPECT_DATABASE_IDENTITY");
    let body_bytes = env.get::<usize>("ACHRIX_REQUEST_BODY_BYTES");
    let upload_bytes = env.get::<usize>("ACHRIX_UPLOAD_BODY_BYTES");
    let default_name = env.get::<String>("APP_NAME").is_none();
    let default_cache = env.get::<String>("CACHE_STORE").is_none();
    let mut builder = Application::configure().replace_env(env);
    if default_name {
        builder = builder.with_env("APP_NAME", "AChrix");
    }
    if default_cache {
        builder = builder.with_env("CACHE_STORE", "memory");
    }
    let mut builder = builder
        .with_env("SESSION_DRIVER", crate::sessions::DRIVER)
        .with_config(move |config, _| {
            config.set(database);
            config.set(topology);
            if let Some(setup) = setup {
                config.set(setup);
            }
        })
        .with_services(|services| {
            services.singleton(|_| async { Ok(crate::accounts::Accounts) });
            services
                .sessions()
                .extend(crate::sessions::DRIVER, |_| async {
                    Ok(crate::sessions::ScopedStore)
                });
        })
        .with_auth(|auth, _| {
            auth.session::<crate::accounts::Accounts>();
        })
        .with_middleware(move |middleware, config| {
            config.section::<Topology>().configure_ingress(middleware);
            // The owning credential store compares login identifiers exactly.
            // Preserve already-valid CLI/domain identifiers in the web form.
            middleware.replace(laravel::http::middleware::TrimStrings::except([
                "login",
                "draft_json",
            ]));
            if let Some(bytes) = body_bytes {
                middleware.append(laravel::http::middleware::LimitBody::bytes(bytes));
            }
            if let Some(bytes) = upload_bytes {
                middleware.append(laravel::http::middleware::LimitUploads::bytes(bytes));
            }
            crate::sessions::configure_web(middleware);
            middleware.append(crate::sites::ingress::dispatch_management);
        })
        .with_routing(move |routing, _| {
            if !guided {
                routing.health("/up");
                routing.web(crate::admin::routes);
            }
        })
        .booted(move |app| async move {
            let config = app.config();
            boot_topology.validate_serving_layout(&topology_path, config)?;
            let scope = target.unwrap_or(Scope::Control);
            if target.is_some() {
                verify_migration_artifact(&boot_topology, scope, &config.app.base_path)?;
                let connection = boot_topology.connection(scope)?;
                if let Some(expected) = expected_database
                    && ownership::physical_identity(&connection).await? != expected
                {
                    return Err(laravel::Error::msg("Physical PostgreSQL identity changed since the host plan; review the actual target before migration"));
                }
                if let Scope::Site(site) = scope {
                    // A registered site may never be reinitialized on an
                    // empty/rebound database just because its configured
                    // pool UUID was retained. Keep Control off the named
                    // native migration target registry.
                    let control = boot_topology.migration_control_connection()?;
                    let progress = ownership::inspect(&control, &boot_topology, Scope::Control, false).await?;
                    let placement = if progress.has("0002_control_catalog") {
                        crate::sites::catalog::dedicated_placement_on(&control, &boot_topology, site).await?
                    } else { None };
                    let epoch = match &placement {
                        Some(placement) => placement.epoch,
                        None => ownership::INITIAL_PLACEMENT_EPOCH,
                    };
                    ownership::inspect_site_preparation(&connection, &boot_topology, site, placement.is_some(), allow_initial, epoch).await?;
                    crate::sites::runtime::preflight(&boot_topology, site, &connection).await
                } else {
                    ownership::verify(&connection, &boot_topology, scope, allow_initial).await.map(|_| ())
                }
            } else if guided {
                // Only the explicitly selected host setup command may inspect
                // an uninitialized Control database. No HTTP entry uses this mode.
                Ok(())
            } else {
                ownership::verify_ready(&boot_topology, scope).await?;
                crate::sites::catalog::verify_control_binding(&boot_topology).await
            }
        });
    if let Some(target) = migration_target {
        let migrations = migrations::composition(target.scope);
        builder = builder
            .with_config(move |config, _| {
                config.set(target);
            })
            .with_migrations(migrations);
    }
    Ok(builder)
}
