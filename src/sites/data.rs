// SPDX-License-Identifier: MPL-2.0
//! Native domain operation boundary. Resolve committed placement for each
//! owning operation; never retain a placement or permission grant in Data.
use crate::config::topology::{DatabaseTarget, Scope, Topology, database_connection};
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
        laravel::config().section::<Topology>().site(site)?;
        Ok(Self {
            scope,
            lifecycle: true,
        })
    }

    async fn target(&self) -> Result<(Connection, Option<super::ownership::Admission>)> {
        if let Scope::Site(site) = self.scope {
            let config = laravel::config();
            let topology = config.section::<Topology>();
            if !self.lifecycle {
                let (connection, admission) =
                    super::ownership::registered_target(topology, site).await?;
                return Ok((connection, Some(admission)));
            }
            let pool = super::catalog::effective_pool(topology, site).await?;
            let connection = topology.target_connection(DatabaseTarget::SitePool(pool))?;
            let admission =
                super::ownership::protected_admission(topology, &connection, site, pool).await?;
            return Ok((connection, Some(admission)));
        }
        Ok((database_connection(self.scope)?, None))
    }

    pub(crate) async fn read<T>(
        &self,
        callback: impl AsyncFnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let (connection, epoch) = self.target().await?;
        // The local site gate precedes actual checkout of a site backend:
        // a draining site must not consume sibling pool connections.
        let _lease = match self.scope {
            Scope::Site(site) if !self.lifecycle => {
                Some(crate::lifecycle::site_lease(site, false)?)
            }
            _ => None,
        };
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
        // The local site gate precedes actual checkout of a site backend:
        // a draining site must not consume sibling pool connections.
        let _lease = match self.scope {
            Scope::Site(site) if !self.lifecycle => {
                Some(crate::lifecycle::site_lease(site, false)?)
            }
            _ => None,
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use laravel::{config::Env, db, task, time::ToSpan};
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicI32, Ordering},
        },
    };

    #[laravel::test]
    #[ignore = "requires actual mixed product capture paused in native pg_dump"]
    async fn postgres_scoped_capture_admission() -> Result<()> {
        assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
        assert_eq!(std::env::var("ACHRIX_TEST_MIXED").as_deref(), Ok("1"));
        let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
        let app = crate::app::configure_serving(Env::from_process(), Topology::load(&path)?, path)?
            .create();
        let a = Scope::parse("site:10000000-0000-4000-8000-000000000002")?;
        let b = Scope::parse("site:10000000-0000-4000-8000-000000000003")?;
        let c = Scope::parse("site:10000000-0000-4000-8000-000000000004")?;
        app.scope(async || {
            // The selected site must fail promptly before checking out the
            // common PostgreSQL backend. Exercise actual admitted domain
            // mutations for both unaffected sites.
            for _ in 0..8 {
                let observed = task::timeout(
                    2.seconds(),
                    Data::registered(a).await?.read(async |_| Ok(())),
                )
                .await?
                .err();
                assert_eq!(
                    observed
                        .expect("selected capture must exclude ordinary admission")
                        .status()
                        .as_u16(),
                    503
                );
            }
            for sibling in [b, c] {
                task::timeout(
                    8.seconds(),
                    Data::registered(sibling).await?.transaction(async |_, tx| {
                        let config = laravel::config();
                        let site = config.section::<Topology>().identity(sibling).to_string();
                        assert_eq!(
                            tx.query("SELECT public.achrix_current_site()::text")
                                .scalar::<String>()
                                .await?,
                            Some(site)
                        );
                        // A real tenant-owned row update, not merely /up.
                        tx.query("UPDATE account_identity SET last_id=last_id")
                            .statement()
                            .await?;
                        Ok(())
                    }),
                )
                .await??;
            }
            Ok::<(), laravel::Error>(())
        })
        .await?;
        println!(
            "PASS: actual scoped capture rejects selected-site admission without pool wait; both shared and dedicated siblings commit native mutations"
        );
        Ok(())
    }

    #[laravel::test]
    #[ignore = "requires actual pending or committed placement move in the mixed fixture"]
    async fn postgres_move_runtime() -> Result<()> {
        assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
        assert_eq!(std::env::var("ACHRIX_TEST_MIXED").as_deref(), Ok("1"));
        let expected: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&std::env::var("ACHRIX_MOVE_EXPECTED").unwrap())?;
        let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
        let app = crate::app::configure_serving(Env::from_process(), Topology::load(&path)?, path)?
            .create();
        app.scope(async || {
            for (site, database) in expected {
                let scope = Scope::parse(&format!("site:{site}"))?;
                let data = Data::registered(scope).await?;
                if database == "pending" {
                    for _ in 0..3 {
                        let outcome =
                            task::timeout(2.seconds(), data.read(async |_| Ok(()))).await?;
                        assert_eq!(
                            outcome
                                .expect_err("durable pending admission must fail")
                                .status()
                                .as_u16(),
                            503
                        );
                    }
                } else {
                    assert!(database.starts_with("achrixt_"));
                    task::timeout(
                        8.seconds(),
                        data.transaction(async |_, tx| {
                            assert_eq!(
                                tx.query("SELECT current_database()::text")
                                    .scalar::<String>()
                                    .await?,
                                Some(database)
                            );
                            assert_eq!(
                                tx.query("SELECT public.achrix_current_site()::text")
                                    .scalar::<String>()
                                    .await?,
                                Some(site)
                            );
                            assert_eq!(
                                tx.query("SELECT count(*) FROM account_identity")
                                    .scalar::<i64>()
                                    .await?,
                                Some(1)
                            );
                            tx.query("UPDATE account_identity SET last_id=last_id")
                                .statement()
                                .await?;
                            Ok(())
                        }),
                    )
                    .await??;
                }
            }
            Ok::<(), laravel::Error>(())
        })
        .await?;
        println!(
            "PASS: actual serving-only Data observes pending or committed placement and sibling native writes"
        );
        Ok(())
    }

    #[laravel::test]
    #[ignore = "requires registered site A in the disposable PostgreSQL fixture"]
    async fn postgres_read_fence() -> Result<()> {
        use crate::accounts::{self, Accounts, LoginNamespace, SiteCapability};
        use laravel::auth::UserProvider;
        assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
        let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
        let app = crate::app::configure(
            Env::from_process(),
            Topology::load(&path)?,
            None,
            false,
            path,
        )?
        .create();
        let key = "10000000-0000-4000-8000-000000000002";
        let site = Uuid::parse_str(key).unwrap();
        let scope = Scope::Site(site);
        app.scope(async || {
            accounts::with_request_scope(scope);
            accounts::with_login_namespace(LoginNamespace::Local);
            let actor = Accounts.find_for_login("owner").await?.expect("initial site administrator");
            let owner = database_connection(scope)?;
            let entered = Arc::new(AtomicI32::new(0));
            let released = Arc::new(AtomicBool::new(false));
            let read = task::spawn({
                let entered = entered.clone();
                let released = released.clone();
                let actor = actor.clone();
                async move {
                    accounts::read_site(&actor, site, SiteCapability::ReadContent, async |connection| {
                        // Pause after actual admission and a scoped domain query,
                        // not before privilege verification or on a table lock.
                        assert!(connection.query("SELECT count(*) FROM accounts").scalar::<i64>().await?.is_some());
                        let pid = connection.query("SELECT pg_backend_pid()").scalar::<i32>().await?.unwrap();
                        entered.store(pid, Ordering::Release);
                        task::timeout(15.seconds(), async {
                            while !released.load(Ordering::Acquire) {
                                task::sleep(10.milliseconds()).await;
                            }
                        }).await?;
                        Ok(())
                    }).await
                }
            });
            let pid = task::timeout(8.seconds(), async {
                loop {
                    let pid = entered.load(Ordering::Acquire);
                    if pid > 0 { return pid; }
                    task::sleep(10.milliseconds()).await;
                }
            }).await.map_err(|e| e.context("waiting for admitted domain read"))?;
            // Ordinary writers serialize with writers, not with admitted reads.
            task::timeout(8.seconds(), Data::registered(scope).await?.transaction(async |_, tx| {
                assert!(tx.query("SELECT count(*) FROM accounts").scalar::<i64>().await?.is_some());
                Ok(())
            })).await.map_err(|e| e.context("waiting for ordinary mutation"))??;
            let fence = task::spawn({
                let owner = owner.clone();
                async move {
                    owner.transaction(async |tx| {
                        assert_eq!(db::query!(tx, "SELECT placement_epoch FROM public.site_enrollments WHERE site_id={key}::uuid FOR UPDATE").scalar::<i64>().await?, Some(1));
                        db::query!(tx, "UPDATE public.site_enrollments SET placement_epoch=2 WHERE site_id={key}::uuid").statement().await?;
                        Ok::<(), laravel::Error>(())
                    }).await
                }
            });
            task::timeout(8.seconds(), async {
                loop {
                    if db::query!(owner, "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted AND {pid}=ANY(pg_blocking_pids(pid)))").scalar::<bool>().await?.unwrap_or(false) {
                        return Ok::<(), laravel::Error>(());
                    }
                    task::sleep(10.milliseconds()).await;
                }
            }).await.map_err(|e| e.context("waiting for exclusive placement fence"))??;
            if std::env::var("ACHRIX_TEST_MIXED").as_deref() == Ok("1") {
                let b = Scope::parse("site:10000000-0000-4000-8000-000000000003")?;
                let c = Scope::parse("site:10000000-0000-4000-8000-000000000004")?;
                let config = laravel::config();
                let topology = config.section::<Topology>();
                assert_eq!(topology.connection_name(scope)?, topology.connection_name(b)?);
                assert_ne!(topology.connection_name(scope)?, topology.connection_name(c)?);
                // A pending exclusive fence must not prevent a sibling's
                // actual native transaction, even within the same pool.
                for sibling in [b, c] {
                    task::timeout(8.seconds(), Data::registered(sibling).await?.transaction(async |_, tx| {
                        assert_eq!(tx.query("SELECT public.achrix_current_site()::text").scalar::<String>().await?, Some(topology.identity(sibling).to_string()));
                        assert_eq!(tx.query("SELECT count(*) FROM account_identity").scalar::<i64>().await?, Some(1));
                        assert_eq!(tx.query("SELECT count(*) FROM accounts").scalar::<i64>().await?, Some(0));
                        Ok(())
                    })).await.map_err(|e| e.context("waiting for unaffected sibling"))??;
                }
                println!("PASS: same-pool and dedicated siblings admit native transactions while selected-site exclusive fence waits");
            }
            released.store(true, Ordering::Release);
            task::timeout(8.seconds(), read).await???;
            task::timeout(8.seconds(), fence).await???;
            let result = Data::registered(scope).await?.read(async |_| Ok(())).await;
            assert!(result.expect_err("old physical epoch must fail").to_string().contains("Physical site enrollment"));
            owner.transaction(async |tx| {
                db::query!(tx, "SELECT placement_epoch FROM public.site_enrollments WHERE site_id={key}::uuid FOR UPDATE").scalar::<i64>().await?;
                db::query!(tx, "UPDATE public.site_enrollments SET placement_epoch=1 WHERE site_id={key}::uuid").statement().await?;
                Ok::<(), laravel::Error>(())
            }).await?;
            // Recheck the Control epoch after waiting for the physical row.
            let mut gate = owner.begin().await?;
            db::query!(gate, "SELECT placement_epoch FROM public.site_enrollments WHERE site_id={key}::uuid FOR UPDATE").scalar::<i64>().await?;
            let pending = task::spawn({
                let actor = actor.clone();
                async move {
                    accounts::read_site(&actor, site, SiteCapability::ReadContent, async |_| Ok(())).await
                }
            });
            task::timeout(8.seconds(), async {
                loop {
                    if gate.query("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))").scalar::<bool>().await?.unwrap_or(false) {
                        return Ok::<(), laravel::Error>(());
                    }
                    task::sleep(10.milliseconds()).await;
                }
            }).await.map_err(|e| e.context("waiting for ordinary read at placement fence"))??;
            let control = db::connection("control")?;
            db::query!(control, "UPDATE public.sites SET data_epoch=2 WHERE id={key}::uuid").statement().await?;
            gate.rollback().await?;
            let observed = task::timeout(8.seconds(), pending).await??;
            db::query!(control, "UPDATE public.sites SET data_epoch=1 WHERE id={key}::uuid").statement().await?;
            assert!(observed.expect_err("stale Control observation must fail").to_string().contains("Effective site placement changed during admission"));
            accounts::read_site(&actor, site, SiteCapability::ReadContent, async |connection| {
                assert!(connection.query("SELECT count(*) FROM accounts").scalar::<i64>().await?.is_some());
                Ok(())
            }).await?;

            // Cancel while the actual authorized read owns a native tenant
            // transaction. A subsequent operation must not inherit it.
            entered.store(0, Ordering::Release);
            let cancelled = task::spawn({
                let actor = actor.clone();
                let entered = entered.clone();
                async move {
                    accounts::read_site(&actor, site, SiteCapability::ReadContent, async |connection| {
                        let pid = connection.query("SELECT pg_backend_pid()").scalar::<i32>().await?.unwrap();
                        entered.store(pid, Ordering::Release);
                        std::future::pending::<Result<()>>().await
                    }).await
                }
            });
            let observed = task::timeout(8.seconds(), async {
                loop {
                    let pid = entered.load(Ordering::Acquire);
                    if pid > 0 { return pid; }
                    task::sleep(10.milliseconds()).await;
                }
            }).await;
            cancelled.abort();
            assert!(cancelled.await.expect_err("cancelled owning read").is_cancelled());
            let pid = observed?;
            task::timeout(8.seconds(), async {
                loop {
                    if !db::query!(owner, "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE pid={pid} AND relation='public.site_enrollments'::regclass)").scalar::<bool>().await?.unwrap_or(false) {
                        break;
                    }
                    task::sleep(10.milliseconds()).await;
                }
                let config = laravel::config();
                let topology = config.section::<Topology>();
                let runtime = topology.pool_runtime_connection(topology.site_data_pool(site)?)?;
                assert_eq!(runtime.query("SELECT public.achrix_current_site() IS NULL").scalar::<bool>().await?, Some(true));
                assert_eq!(runtime.query("SELECT count(*) FROM accounts").scalar::<i64>().await?, Some(0));
                accounts::read_site(&actor, site, SiteCapability::ReadContent, async |connection| {
                    assert_eq!(connection.query("SELECT public.achrix_current_site()::text").scalar::<String>().await?, Some(site.to_string()));
                    Ok(())
                }).await
            }).await??;
            Ok::<(), laravel::Error>(())
        }).await?;
        println!(
            "PASS: actual authorized native read and writer coexist; exclusive placement drains reads; stale epochs refused; cancellation releases fence and tenant context"
        );
        Ok(())
    }
}
