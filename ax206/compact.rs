use super::*;
use laravel::db::FromRow;
use laravel::{config::Env, db, task};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

#[derive(db::FromRow)]
struct Route {
    route: String,
    owner_key: String,
    status: String,
    target: Option<String>,
}
#[derive(db::FromRow)]
struct Media {
    source_id: Uuid,
    format: String,
    digest: String,
    profile: Option<String>,
    byte_count: i64,
}
#[derive(db::FromRow)]
struct Theme {
    digest: String,
    kind: String,
    byte_count: i64,
}

async fn load(conn: &Connection, slot: usize, n: i64, stream: bool, site: Uuid) -> Result<usize> {
    let check = site.to_string();
    let observed = conn
        .query("SELECT public.achrix_current_site()::text")
        .scalar::<String>()
        .await?;
    assert_eq!(observed, Some(check.clone()));
    match slot {
        0 => {
            if stream {
                let rows = db::query!(
                    conn,
                    "SELECT route,owner_key FROM publication_routes ORDER BY route LIMIT {n}"
                )
                .select()
                .await?;
                let mut owners = BTreeMap::<String, Vec<String>>::new();
                for row in rows {
                    let route: String = row.try_get("route")?;
                    let owner: String = row.try_get("owner_key")?;
                    assert!(route.starts_with('/') && owner.starts_with(&check));
                    owners.entry(owner).or_default().push(route);
                }
                return Ok(owners.len());
            }
            let query = db::query!(
                conn,
                "SELECT route,owner_key,status,target FROM publication_routes ORDER BY route LIMIT {n}"
            );
            let mut by_owner = BTreeMap::<String, Vec<Route>>::new();
            let mut add = |row: Route| {
                assert_eq!(row.status, "gone");
                assert!(row.target.is_none() && row.route.starts_with('/'));
                assert!(row.owner_key.starts_with(&check));
                by_owner.entry(row.owner_key.clone()).or_default().push(row);
            };
            for row in query.select_as::<Route>().await? {
                add(row);
            }
            Ok(by_owner.len())
        }
        1 => {
            if !stream {
                let query = db::query!(
                    conn,
                    "SELECT id::text AS source_id,format,digest,NULL::text AS profile,byte_count FROM media_sources UNION ALL SELECT r.source_id::text AS source_id,s.format,r.digest,r.profile,r.byte_count FROM media_representations r JOIN media_sources s ON s.id=r.source_id LIMIT {n}"
                );
                let rows: Vec<OldMedia> = query.select_as().await?;
                for row in &rows {
                    assert!(
                        row.digest.starts_with(&check)
                            && row.format == "png"
                            && row.source_id.len() == 36
                            && row.profile.is_none()
                            && row.byte_count == 1
                    );
                }
                return Ok(rows.len());
            }
            let query = db::query!(
                conn,
                "SELECT id AS source_id,format,digest,NULL::text AS profile,byte_count FROM media_sources UNION ALL SELECT r.source_id AS source_id,s.format,r.digest,r.profile,r.byte_count FROM media_representations r JOIN media_sources s ON s.id=r.source_id LIMIT {n}"
            );
            let rows: Vec<Media> = query
                .select()
                .await?
                .into_iter()
                .map(|row| Media::from_row(&row))
                .collect::<Result<_>>()?;
            for row in &rows {
                assert!(
                    row.digest.starts_with(&check)
                        && row.format == "png"
                        && !row.source_id.is_nil()
                        && row.profile.is_none()
                        && row.byte_count == 1
                );
            }
            Ok(rows.len())
        }
        _ => {
            let query = db::query!(
                conn,
                "SELECT digest,kind,byte_count FROM theme_assets LIMIT {n}"
            );
            let rows: Vec<Theme> = if stream {
                query
                    .select()
                    .await?
                    .into_iter()
                    .map(|row| Theme::from_row(&row))
                    .collect::<Result<_>>()?
            } else {
                query.select_as().await?
            };
            for row in &rows {
                assert!(row.digest.starts_with(&check) && row.kind == "css" && row.byte_count == 1);
            }
            Ok(rows.len())
        }
    }
}

#[laravel::test]
#[ignore]
async fn sql_overlap() -> Result<()> {
    assert_eq!(std::env::var("ACHRIX_TEST_POSTGRES").as_deref(), Ok("1"));
    let path = PathBuf::from(std::env::var("ACHRIX_TOPOLOGY_FILE").unwrap());
    let app =
        crate::app::configure_serving(Env::from_process(), Topology::load(&path)?, path)?.create();
    let count = std::env::var("COUNT").unwrap().parse::<i64>().unwrap();
    let stream = std::env::var("MODE").unwrap() == "stream";
    let slots = std::env::var("SLOTS").unwrap();
    app.scope(async || {
        let gate = Arc::new(tokio::sync::Barrier::new(slots.len()));
        let mut jobs = vec![];
        for s in slots.bytes() {
            let slot = (s - b'0') as usize;
            let site = Uuid::parse_str(&format!("10000000-0000-4000-8000-00000000000{}", slot + 2))
                .unwrap();
            let gate = gate.clone();
            jobs.push(task::spawn(async move {
                let data = Data::registered(Scope::Site(site)).await?;
                data.read(async |conn| {
                    gate.wait().await;
                    let start = std::time::Instant::now();
                    assert_eq!(load(conn, slot, count, stream, site).await?, count as usize);
                    eprintln!("slot={slot} us={}", start.elapsed().as_micros());
                    assert_eq!(
                        conn.query("SELECT public.achrix_current_site()::text")
                            .scalar::<String>()
                            .await?,
                        Some(site.to_string())
                    );
                    Ok(())
                })
                .await
            }));
        }
        for job in jobs {
            job.await??;
        }
        Ok::<(), laravel::Error>(())
    })
    .await
}
#[derive(db::FromRow)]
struct OldMedia {
    source_id: String,
    format: String,
    digest: String,
    profile: Option<String>,
    byte_count: i64,
}
