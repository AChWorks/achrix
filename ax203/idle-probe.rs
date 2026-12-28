// SPDX-License-Identifier: MPL-2.0
//! Bounded real-PostgreSQL qualification of the native tenant-admission seam.
//! The fixture schema is not the product's current dedicated schema. It proves
//! selected mechanisms before moving all owning domain operations to them.
use app::config::topology::{Scope, Topology};
use laravel::{
    Application, Error, Result,
    config::Env,
    db::{self, Connection, Transaction},
    task,
    time::ToSpan,
};
use serde_json::json;
use uuid::Uuid;

const A: &str = "10000000-0000-4000-8000-000000000002";
const B: &str = "10000000-0000-4000-8000-000000000003";
const POOL: &str = "20000000-0000-4000-8000-000000000001";

// A normal owning operation must enter an outer transaction. The native
// framework may join an ambient transaction via a savepoint on the same
// physical connection; re-admission in that savepoint must not switch sites.
async fn admit(tx: &mut Transaction<'_>, site: &str, pool: &str, epoch: i64) -> Result<()> {
    if tx.level() != 1 {
        return Err(Error::msg(
            "Nested tenant admission is not allowed; reuse the owning transaction",
        ));
    }
    let admitted: bool = db::query!(
        tx,
        "SELECT public.fixture_admit({site}::uuid,{pool}::uuid,{epoch})"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if !admitted {
        return Err(Error::msg(
            "Physical placement is not enrolled at the expected epoch",
        ));
    }
    let actual: String = db::query!(tx, "SELECT set_config('achrix.site_id',{site},true)")
        .scalar()
        .await?
        .ok_or_else(|| Error::msg("Tenant context missing"))?;
    if actual != site {
        return Err(Error::msg("Tenant context differs"));
    }
    Ok(())
}

async fn tenant_items(
    connection: &Connection,
    site: &str,
    epoch: i64,
) -> Result<(i32, Vec<String>)> {
    connection
        .transaction(async |tx| {
            admit(tx, site, POOL, epoch).await?;
            let pid = tx
                .query("SELECT pg_backend_pid()")
                .scalar::<i32>()
                .await?
                .unwrap();
            let items = tx
                .query("SELECT slug FROM fixture_items ORDER BY id")
                .select_as()
                .await?;
            Ok((pid, items))
        })
        .await
}

#[laravel::test]
#[ignore = "requires the isolated role and schema fixture in scripts/check-postgres.sh"]
async fn native_tenant_admission() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let runtime_url = std::env::var("ACHRIX_TEST_TENANT_URL").expect("disposable runtime");
    let owner_url = std::env::var("ACHRIX_TEST_TENANT_OWNER_URL").expect("disposable owner");
    let topology = Topology::from_json(
        &serde_json::to_vec(&json!({
            "installation_id":"10000000-0000-4000-8000-000000000001",
            "control_database_url":owner_url,
            "site_data_pools":[{"id":POOL,"placement":"shared", "database_url":owner_url,"runtime_database_url":runtime_url}],
            "sites":[
                {"id":A,"data_pool_id":POOL,"private_root":"/fixture/a"},
                {"id":B,"data_pool_id":POOL,"private_root":"/fixture/b"}
            ]
        }))
        .unwrap(),
    )?;
    let a = Scope::Site(A.parse::<Uuid>().unwrap());
    let b = Scope::Site(B.parse::<Uuid>().unwrap());
    assert_eq!(
        topology.site_data_pool(A.parse().unwrap())?,
        topology.site_data_pool(B.parse().unwrap())?
    );
    assert_eq!(topology.connection_name(a)?, topology.connection_name(b)?);
    let name = format!("site-runtime:{POOL}");
    let topology = topology.serving();
    let mut database = topology.database(None)?;
    assert_eq!(database.connections.len(), 2);
    // One backend makes physical reuse and cleanup deterministic. This is
    // test instrumentation, not a product pool size or resource restriction.
    let runtime = database.connections.get_mut(&name).unwrap();
    assert_eq!(runtime.idle_timeout.as_deref().unwrap().as_secs(), 60);
    runtime.max_connections = 1;
    let app = Application::configure()
        .replace_env(Env::from_process())
        .with_config(move |config, _| {
            config.set(topology);
            config.set(database);
        })
        .create();
    app.scope(async || {
        let conn=db::connection(&name)?;
        let sibling=db::connection(&name)?;
        let owner=db::connection("control")?;
        assert_eq!(conn.name(),sibling.name());
        // Filter by visible role identity. PostgreSQL can hide backend_type across roles.
        let backends = "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND usename<>current_user";
        assert_eq!(owner.query(backends).scalar::<i64>().await?, Some(0));
        assert_eq!(conn.query("SELECT NOT rolsuper AND NOT rolbypassrls FROM pg_roles WHERE rolname=current_user").scalar::<bool>().await?,Some(true));
        assert_eq!(conn.query("SELECT pg_get_userbyid(datdba)<>current_user FROM pg_database WHERE datname=current_database()").scalar::<bool>().await?,Some(true));
        assert_eq!(conn.query("SELECT count(*) FROM fixture_items").scalar::<i64>().await?,Some(0));
        assert!(conn.query("INSERT INTO fixture_items(id,slug) VALUES(8,'unscoped')").statement().await.is_err());
        assert!(conn.query("UPDATE fixture_enrollment SET epoch=9").statement().await.is_err());
        assert!(conn.query("TRUNCATE fixture_items").statement().await.is_err());
        let (pid,a_items)=tenant_items(&conn,A,1).await?;
        let (other,b_items)=tenant_items(&sibling,B,1).await?;
        assert_eq!(pid,other);
        assert_eq!(a_items,["a"]);
        assert_eq!(b_items,["b"]);
        assert_eq!(owner.query(backends).scalar::<i64>().await?, Some(1));
        let idle_since=std::time::Instant::now(); task::timeout(120.seconds(), async {
            while owner.query(backends).scalar::<i64>().await? != Some(0) {
                task::sleep(500.milliseconds()).await;
            }
            Ok::<(), Error>(())
        }).await??;
        println!("real idle release_ms={}",idle_since.elapsed().as_millis()); assert!(idle_since.elapsed().as_secs()>=59);
        let (fresh, rows)=tenant_items(&sibling,B,1).await?;
        assert_ne!(fresh,pid);
        assert_eq!(rows,["b"]);
        assert_eq!(tenant_items(&conn,A,1).await?.1,["a"]);
        println!("PASS: cold runtime 0, shared 1, idle 0, fresh backend with isolated sibling reads");
        // Both explicit context and native ambient transaction joining use
        // the same backend. A nested re-admission must not change its tenant.
        conn.transaction(async |tx| {
            admit(tx,A,POOL,1).await?;
            assert_eq!(conn.query("SELECT slug FROM fixture_items").scalar::<String>().await?.as_deref(),Some("a"));
            sibling.transaction(async |nested| {
                assert!(admit(nested,B,POOL,1).await.is_err());
                Ok(())
            }).await?;
            assert_eq!(tx.query("SELECT slug FROM fixture_items").scalar::<String>().await?.as_deref(),Some("a"));
            tx.query("INSERT INTO fixture_items(id,slug) VALUES(2,'committed')").statement().await?;
            Ok(())
        }).await?;
        assert_eq!(conn.query("SELECT count(*) FROM fixture_items").scalar::<i64>().await?,Some(0));
        // Failed constraint, denied cross-tenant write, explicit rollback and
        // dropped transaction must leave no context or uncommitted state.
        let error=conn.transaction(async |tx| {
            admit(tx,A,POOL,1).await?;
            db::query!(tx,"INSERT INTO fixture_items(site_id,id,slug) VALUES({B}::uuid,4,'wrong')").statement().await?;
            Ok(())
        }).await;
        assert!(error.is_err());
        let error=conn.transaction(async |tx| {
            admit(tx,B,POOL,1).await?;
            tx.query("INSERT INTO fixture_refs(id,item_id) VALUES(1,2)").statement().await?;
            Ok(())
        }).await;
        assert!(error.is_err(),"a sibling's item cannot satisfy a tenant-aware FK");
        let mut tx=conn.begin().await?;
        admit(&mut tx,A,POOL,1).await?;
        tx.query("INSERT INTO fixture_items(id,slug) VALUES(3,'rolled-back')").statement().await?;
        tx.rollback().await?;
        let mut tx=conn.begin().await?;
        admit(&mut tx,A,POOL,1).await?;
        tx.query("INSERT INTO fixture_items(id,slug) VALUES(4,'dropped')").statement().await?;
        drop(tx);
        assert_eq!(tenant_items(&conn,A,1).await?.1,["a","committed"]);
        assert_eq!(tenant_items(&sibling,B,1).await?.1,["b"]);
        assert_eq!(conn.query("SELECT count(*) FROM fixture_items").scalar::<i64>().await?,Some(0));
        println!("PASS: one physical backend, overlapping site-local keys, RLS/FK/role isolation, native joining, rejected nested admission, rollback/drop cleanup");

        // A real source fence must wait for an admitted transaction rather
        // than merely changing a Control record or an in-memory flag.
        let mut admitted=conn.begin().await?;
        admit(&mut admitted,A,POOL,1).await?;
        let fence=task::spawn(async move {
            db::query!(owner,"UPDATE fixture_enrollment SET epoch=2 WHERE site_id={A}::uuid")
                .statement().await
        });
        task::timeout(8.seconds(),async {
            loop {
                let blocked=admitted.query("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted AND pid IS NOT NULL AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))").scalar::<bool>().await?.unwrap_or(false);
                if blocked {return Ok::<(),Error>(());}
                task::sleep(10.milliseconds()).await;
            }
        }).await??;
        admitted.query("INSERT INTO fixture_items(id,slug) VALUES(5,'before-fence')").statement().await?;
        admitted.commit().await?;
        task::timeout(8.seconds(),fence).await???;
        assert!(tenant_items(&conn,A,1).await.is_err(),"old epoch admitted after physical fence");
        assert_eq!(tenant_items(&conn,A,2).await?.1,["a","committed","before-fence"]);
        assert_eq!(tenant_items(&sibling,B,1).await?.1,["b"]);
        println!("PASS: physical transaction lock drained the admitted writer; stale epoch rejected, sibling unchanged");
        Ok::<(),Error>(())
    }).await
}
