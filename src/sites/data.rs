// SPDX-License-Identifier: MPL-2.0
//! Native domain operation boundary. Resolve committed placement for each
//! owning operation; never retain a placement or permission grant in Data.
use crate::config::topology::{Scope, Topology, database_connection};
use laravel::{
    Result,
    db::{Connection, Transaction},
};
use uuid::Uuid;

pub(crate) struct Data {
    scope: Scope,
    lifecycle: bool,
}

impl Data {
    pub(crate) async fn registered(scope: Scope) -> Result<Self> {
        if scope == Scope::Control {
            let config = laravel::config();
            super::ownership::verify_ready(config.section::<Topology>(), scope).await?;
        }
        Ok(Self {
            scope,
            lifecycle: false,
        })
    }

    /// For the protected lifecycle only, after ownership/history admission.
    pub(crate) fn lifecycle(site: Uuid) -> Result<Self> {
        let scope = Scope::Site(site);
        database_connection(scope)?;
        Ok(Self {
            scope,
            lifecycle: true,
        })
    }

    async fn target(&self) -> Result<(Connection, Option<i64>)> {
        if let Scope::Site(site) = self.scope
            && !self.lifecycle
        {
            let config = laravel::config();
            let (connection, epoch) =
                super::ownership::registered_target(config.section::<Topology>(), site).await?;
            return Ok((connection, Some(epoch)));
        }
        Ok((database_connection(self.scope)?, None))
    }

    pub(crate) async fn read<T>(
        &self,
        callback: impl AsyncFnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let (connection, epoch) = self.target().await?;
        match self.scope {
            Scope::Control => callback(&connection).await,
            Scope::Site(site) => {
                Box::pin(connection.transaction(async |tx| {
                    super::ownership::admit_site(
                        tx,
                        &connection,
                        site,
                        false,
                        self.lifecycle,
                        epoch,
                    )
                    .await?;
                    Box::pin(callback(&connection)).await
                }))
                .await
            }
        }
    }

    pub(crate) async fn transaction<T>(
        &self,
        callback: impl AsyncFnOnce(&Connection, &mut Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let (connection, epoch) = self.target().await?;
        Box::pin(connection.transaction(async |tx| {
            match self.scope {
                Scope::Site(site) => {
                    super::ownership::admit_site(tx, &connection, site, true, self.lifecycle, epoch)
                        .await?
                }
                Scope::Control => crate::accounts::lock_control_mutation(tx).await?,
            }
            Box::pin(callback(&connection, tx)).await
        }))
        .await
    }
}
