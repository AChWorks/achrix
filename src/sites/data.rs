// SPDX-License-Identifier: MPL-2.0
//! Native domain operation boundary. A physical connection is not a site
//! authority. Only an enrolled transaction lends it to domain queries.
use crate::config::topology::{Scope, Topology, database_connection};
use laravel::{
    Result,
    db::{Connection, Transaction},
};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Data {
    scope: Scope,
    connection: Connection,
    // Prepared/retained lifecycle callers have independently checked their
    // target, and may inspect a disabled or not-yet-registered destination.
    lifecycle: bool,
}

impl Data {
    pub(crate) async fn registered(scope: Scope) -> Result<Self> {
        let config = laravel::config();
        let topology = config.section::<Topology>();
        let connection = match scope {
            Scope::Control => {
                super::ownership::verify_ready(topology, scope).await?;
                database_connection(scope)?
            }
            Scope::Site(site) => super::ownership::registered_connection(topology, site).await?,
        };
        Ok(Self {
            scope,
            connection,
            lifecycle: false,
        })
    }

    /// For the protected lifecycle only, after ownership/history admission.
    pub(crate) fn lifecycle(site: Uuid) -> Result<Self> {
        let scope = Scope::Site(site);
        Ok(Self {
            scope,
            connection: database_connection(scope)?,
            lifecycle: true,
        })
    }

    pub(crate) async fn read<T>(
        &self,
        callback: impl AsyncFnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        match self.scope {
            Scope::Control => callback(&self.connection).await,
            Scope::Site(site) => {
                Box::pin(self.connection.transaction(async |tx| {
                    super::ownership::admit_site_read(tx, site, self.lifecycle).await?;
                    Box::pin(callback(&self.connection)).await
                }))
                .await
            }
        }
    }

    // Existing domain write gates remain responsible for current actor
    // admission and the short exclusive owning mutation lock.
    pub(crate) async fn transaction<T>(
        &self,
        callback: impl AsyncFnOnce(&Connection, &mut Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        Box::pin(self.connection.transaction(async |tx| {
            match self.scope {
                Scope::Site(site) => super::ownership::lock_site_mutation(tx, site).await?,
                Scope::Control => crate::accounts::lock_control_mutation(tx).await?,
            }
            Box::pin(callback(&self.connection, tx)).await
        }))
        .await
    }
}
