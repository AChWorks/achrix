// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{DatabaseTarget, Scope, Topology},
    sites::{migrations, ownership},
};
use laravel::{Application, config::Env, foundation::ApplicationBuilder};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct MigrationTarget {
    pub target: DatabaseTarget,
    pub identity: Uuid,
}

pub fn configure(
    env: Env,
    topology: Topology,
    target: Option<DatabaseTarget>,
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
    configure_inner(env, topology.serving(), None, false, topology_path, None).map(|builder| {
        builder.booted(|_| async {
            crate::schedule::start();
            crate::media::store::start();
        })
    })
}

pub fn configure_scoped_maintenance(
    env: Env,
    topology: Topology,
    topology_path: PathBuf,
) -> laravel::Result<ApplicationBuilder> {
    Ok(
        configure_inner(env, topology, None, false, topology_path, None)?.with_config(
            |config, _| {
                config.set(crate::lifecycle::ScopedMaintenance);
            },
        ),
    )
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

pub fn configure_restore(
    env: Env,
    topology: Topology,
    topology_path: PathBuf,
    executable: PathBuf,
) -> laravel::Result<ApplicationBuilder> {
    let context = crate::lifecycle::RestoreContext(crate::lifecycle::SetupContext {
        topology_path: topology_path.clone(),
        executable,
    });
    Ok(
        configure_offline(env, topology, topology_path)?.with_config(move |config, _| {
            config.set(context);
        }),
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
    target: DatabaseTarget,
    base_path: &Path,
) -> laravel::Result<()> {
    topology.target_identity(target)?;
    if laravel::db::SchemaDumps::default()
        .for_connection(&target.key(), base_path)?
        .is_some()
    {
        return Err(laravel::Error::msg(
            "Unsupported schema artifact in native initialization profile",
        ));
    }
    Ok(())
}

fn configure_inner(
    env: Env,
    topology: Topology,
    target: Option<DatabaseTarget>,
    allow_initial: bool,
    topology_path: PathBuf,
    setup: Option<crate::lifecycle::SetupContext>,
) -> laravel::Result<ApplicationBuilder> {
    let lease_directory = crate::lifecycle::SiteLeaseDirectory::for_topology(&topology_path)?;
    let guided = setup.is_some();
    let database = topology.database(target)?;
    let boot_topology = topology.clone();
    let migration_target = target
        .map(|target| -> laravel::Result<_> {
            Ok(MigrationTarget {
                target,
                identity: topology.target_identity(target)?,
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
            config.set(lease_directory);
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
            if let Some(target) = target {
                verify_migration_artifact(&boot_topology, target, &config.app.base_path)?;
                let connection = boot_topology.target_connection(target)?;
                if let Some(expected) = expected_database
                    && ownership::physical_identity(&connection).await? != expected
                {
                    return Err(laravel::Error::msg("Physical PostgreSQL identity changed since the host plan; review the actual target before migration"));
                }
                if let DatabaseTarget::SitePool(pool) = target {
                    // Inspect the selected physical pool and the Control
                    // claims that actually own it; no logical site alias or
                    // unrelated site database is a native migration target.
                    let control = boot_topology.migration_control_connection()?;
                    let progress = ownership::inspect(&control, &boot_topology, Scope::Control, false).await?;
                    if progress.initialized() && !progress.ready() {
                        return Err(laravel::Error::msg("Complete Control migration before updating site pools"));
                    }
                    ownership::inspect_pool_migration(&connection, &control, &boot_topology, pool, progress.initialized(), allow_initial).await?;
                    crate::sites::runtime::preflight(&boot_topology, pool, &connection).await
                } else {
                    ownership::verify(&connection, &boot_topology, Scope::Control, allow_initial).await.map(|_| ())
                }
            } else if guided {
                // Only the explicitly selected host setup command may inspect
                // an uninitialized Control database. No HTTP entry uses this mode.
                Ok(())
            } else {
                ownership::verify_ready(&boot_topology, Scope::Control).await?;
                crate::sites::catalog::verify_inventory(&boot_topology).await
            }
        });
    if let Some(target) = migration_target {
        let migrations = migrations::composition(target.target.schema());
        builder = builder
            .with_config(move |config, _| {
                config.set(target);
            })
            .with_migrations(migrations);
    }
    Ok(builder)
}
