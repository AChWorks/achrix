// SPDX-License-Identifier: MPL-2.0
use crate::{
    config::topology::{Scope, Topology},
    sites::ownership,
};
use laravel::{Application, config::Env, db, foundation::ApplicationBuilder};
use uuid::Uuid;

laravel::db::migrations!(fn common = "database/migrations/common");
laravel::db::migrations!(fn control = "database/migrations/control");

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
) -> laravel::Result<ApplicationBuilder> {
    let database = topology.database(target)?;
    let boot_topology = topology.clone();
    let migration_target = target.map(|scope| MigrationTarget {
        scope,
        identity: topology.identity(scope),
    });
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
        .with_config(move |config, _| {
            config.set(database);
            config.set(topology);
            // Session/auth routes are not registered until account decisions
            // are resolved. Future sessions use the Control connection.
        })
        .with_routing(|routing, _| {
            routing.health("/up");
        })
        .booted(move |_| async move {
            let scope = target.unwrap_or(Scope::Control);
            if target.is_some() {
                ownership::verify(
                    &db::connection(&scope.connection_name())?,
                    &boot_topology,
                    scope,
                    allow_initial,
                )
                .await
            } else {
                ownership::verify_ready(&boot_topology, scope).await
            }
        });
    if let Some(target) = migration_target {
        let scope = target.scope;
        let mut migrations = common();
        if scope == Scope::Control {
            migrations.add(control());
        }
        builder = builder
            .with_config(move |config, _| {
                config.set(target);
            })
            .with_migrations(migrations);
    }
    Ok(builder)
}
