// SPDX-License-Identifier: MPL-2.0
//! Real Control sessions against both dedicated and mixed disposable installations.
use super::*;
use uuid::Uuid;

async fn write(
    app: &Application,
    base: &str,
    session: &TestResponse,
    change: Value,
) -> TestResponse {
    app.post(format!("{base}?action=site-group-save"))
        .header("accept", "application/json")
        .header("x-csrf-token", props(session)["csrf"].as_str().unwrap())
        .with_cookies_from(session)
        .json(json!({"draft_json":change.to_string()}))
        .await
}

pub(super) async fn row(
    app: &Application,
    control: &TestResponse,
    id: &str,
    details: bool,
) -> Value {
    let query = format!(
        "{CONTROL}?action=site-observation&site={id}&details={}",
        u8::from(details)
    );
    let response = app.get(query).with_cookies_from(control).await;
    response.assert_ok();
    assert!(
        response
            .header("cache-control")
            .unwrap()
            .contains("no-store")
    );
    let value = response.json();
    assert_eq!(value["site_id"], id);
    assert!(value["observed_at"].is_string());
    value
}

async fn local_boundaries(owner: &Application) -> Result<()> {
    // Historical transitions keep these cases independent of future time zone policy.
    let local_day = include_str!("../../src/admin/local_day.sql");
    owner.scope(async || {
        let checked = db::connection("control")?.query(db::AssertSqlSafe(format!(
            r#"WITH sample(publication_zone,observed,expected) AS (VALUES
               ('America/Havana','2024-11-03T03:59:00Z'::timestamptz,'2024-11-03T04:00:00Z'::timestamptz),
               ('America/Havana','2024-03-10T04:59:00Z','2024-03-10T05:00:00Z'),
               ('Asia/Tehran','2027-01-01T20:29:59.5Z','2027-01-01T20:30:00Z'),
               ('America/New_York','2024-11-03T04:00:00Z','2024-11-04T05:00:00Z'))
               SELECT bool_and(day.next_day_at=expected
                 AND (day.next_day_at AT TIME ZONE s.publication_zone)::date<>day.local_date
                 AND ((day.next_day_at-interval '1 second') AT TIME ZONE s.publication_zone)::date=day.local_date)
                 AND count(*)=4 FROM sample s CROSS JOIN LATERAL ({local_day}) day"#
        ))).scalar::<bool>().await?;
        assert_eq!(checked,Some(true));
        Ok::<_,laravel::Error>(())
    }).await?;
    Ok(())
}

async fn daily(app: &Application, control: &TestResponse, filter: &str) -> Value {
    let result = app
        .get(format!("{CONTROL}?action=site-daily&{filter}"))
        .with_cookies_from(control)
        .await;
    result.assert_ok();
    assert!(result.header("cache-control").unwrap().contains("no-store"));
    result.json()
}

// Unprovisioned tenant data must not truncate a real cross-page group check.
async fn daily_pages(owner: &Application, app: &Application, control: &TestResponse) -> Result<()> {
    let group = Uuid::new_v4().to_string();
    owner.scope(async || {
        let conn = db::connection("control")?;
        db::query!(conn, "INSERT INTO site_groups(id,name) VALUES({group}::uuid,'daily pages')").statement().await?;
        db::query!(conn, "WITH added AS (
            INSERT INTO sites(id,public_origin,management_origin,data_pool_id,data_epoch)
            SELECT gen_random_uuid(), 'https://blog-' || n || '.test', 'https://admin-' || n || '.test', data_pool_id, 1
            FROM sites CROSS JOIN generate_series(1,21) n WHERE id={SITE_B}::uuid RETURNING id)
            INSERT INTO site_group_members(group_id,site_id) SELECT {group}::uuid,id FROM added").statement().await?;
        Ok::<_,laravel::Error>(())
    }).await?;
    let first = daily(app, control, &format!("group_id={group}")).await;
    let items = first["items"].as_array().unwrap();
    assert_eq!(items.len(), 20);
    assert_eq!(first["next"], items.last().unwrap()["site_id"]);
    let cursor = first["next"].as_str().unwrap();
    let last = daily(app, control, &format!("group_id={group}&after={cursor}")).await;
    assert_eq!(last["items"].as_array().unwrap().len(), 1);
    assert!(last["next"].is_null());
    assert!(last["items"][0]["site_id"].as_str().unwrap() > cursor);
    for item in items.iter().chain(last["items"].as_array().unwrap()) {
        assert_eq!(item["statuses"], json!(["unknown"]));
    }
    owner.scope(async || {
        let conn = db::connection("control")?;
        db::query!(conn, "DELETE FROM sites WHERE id IN (SELECT site_id FROM site_group_members WHERE group_id={group}::uuid)").statement().await?;
        db::query!(conn, "DELETE FROM site_groups WHERE id={group}::uuid").statement().await?;
        Ok::<_,laravel::Error>(())
    }).await?;
    Ok(())
}

pub(super) async fn check(
    owner: &Application,
    app: &Application,
    control: &TestResponse,
    site: &TestResponse,
) -> Result<()> {
    let a = std::env::var("SITE_A").unwrap();
    let id = Uuid::new_v4().to_string();
    let group = json!({"id":id,"name":"خبرها","site_ids":[a,SITE_B]});
    let change = json!({"id":id,"expected":null,"group":group});
    for action in ["site-groups", "site-observation", "site-daily"] {
        app.get(format!("{CONTROL}?action={action}&site={SITE_B}"))
            .header("x-achrix-workspace-actor", "different")
            .with_cookies_from(control)
            .await
            .assert_forbidden();
        app.get(format!("{A}?action={action}&site={SITE_B}"))
            .with_cookies_from(site)
            .await
            .assert_forbidden();
    }
    write(app, A, site, change.clone()).await.assert_forbidden();
    let saved = write(app, CONTROL, control, change.clone()).await;
    saved.assert_ok();
    assert_eq!(saved.json()["groups"], json!([group]));
    let again = write(app, CONTROL, control, change).await;
    again.assert_ok();
    assert_eq!(again.json(), saved.json());
    let other = Uuid::new_v4().to_string();
    write(
        app,
        CONTROL,
        control,
        json!({"id":other,"expected":null,"group":{"id":other,"name":" خبرها ","site_ids":[]}}),
    )
    .await
    .assert_status(422);
    write(app, CONTROL, control, json!({"id":id,"expected":group}))
        .await
        .assert_status(422);
    write(app,CONTROL,control,json!({"id":id,"expected":group,"group":{"id":id,"name":"invalid","site_ids":[Uuid::new_v4()]}})).await.assert_status(404);
    let groups = app
        .get(format!("{CONTROL}?action=site-groups"))
        .with_cookies_from(control)
        .await;
    groups.assert_ok();
    assert_eq!(groups.json(), saved.json());
    let filter = format!("group_id={id}");
    let sample = daily(app, control, &filter).await;
    assert_eq!(sample["items"].as_array().unwrap().len(), 2);
    for item in sample["items"].as_array().unwrap() {
        assert_eq!(item["observation"]["local_day"].as_str().unwrap().len(), 10);
        assert!(
            item["observation"]["next_day_at"].as_str().unwrap()
                > item["observation"]["observed_at"].as_str().unwrap()
        );
    }
    for (key, status) in [
        (format!("group_id={other}"), 404),
        ("after=invalid".into(), 422),
    ] {
        app.get(format!("{CONTROL}?action=site-daily&{key}"))
            .with_cookies_from(control)
            .await
            .assert_status(status);
    }
    local_boundaries(owner).await?;
    daily_pages(owner, app, control).await?;
    let summary = row(app, control, SITE_B, false).await;
    assert_eq!(summary["available"], true);
    assert!(summary["details"].is_null());
    assert!(summary["last_publication"].is_string());
    let detailed = row(app, control, SITE_B, true).await;
    assert!(detailed["details"]["media_bytes"].is_string());
    assert_eq!(detailed["publication_state"], "confirmed");
    assert!(detailed["details"]["theme"].is_string());
    assert!(detailed["details"]["backup"].is_null() && detailed["details"]["tls"].is_null());
    for enabled in [false, true] {
        owner
            .scope(async || {
                db::query!(
                    db::connection("control")?,
                    "UPDATE sites SET enabled={enabled} WHERE id={SITE_B}::uuid"
                )
                .statement()
                .await?;
                Ok::<_, laravel::Error>(())
            })
            .await?;
        let catalog = page(app, CONTROL, Some(control)).await;
        catalog.assert_ok();
        let list = props(&catalog);
        let b = list["sites"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == SITE_B)
            .unwrap();
        assert_eq!(b["enabled"], enabled);
        if !enabled {
            let active = daily(app, control, &filter).await;
            assert_eq!(active["items"].as_array().unwrap().len(), 1);
            assert_eq!(active["items"][0]["site_id"], a);
            app.get(format!("{CONTROL}?action=site-observation&site={SITE_B}"))
                .with_cookies_from(control)
                .await
                .assert_status(404);
            assert_eq!(row(app, control, &a, false).await["available"], true);
        }
    }
    // Simulate a tenant whose physical placement no longer matches Control.
    owner
        .scope(async || {
            db::query!(
                db::connection("control")?,
                "UPDATE sites SET data_epoch=data_epoch+1 WHERE id={SITE_B}::uuid"
            )
            .statement()
            .await?;
            Ok::<_, laravel::Error>(())
        })
        .await?;
    let partial = daily(app, control, &filter).await;
    let rows = partial["items"].as_array().unwrap();
    assert_eq!(
        rows.iter().find(|v| v["site_id"] == SITE_B).unwrap()["statuses"],
        json!(["unknown"])
    );
    assert_eq!(
        rows.iter().find(|v| v["site_id"] == a).unwrap()["observation"]["available"],
        true
    );
    let unavailable = row(app, control, SITE_B, true).await;
    assert_eq!(unavailable["available"], false);
    assert!(unavailable["pending"].is_null());
    assert!(unavailable["last_post_at"].is_null());
    assert!(unavailable["last_post_on"].is_null());
    assert!(unavailable["posted_today"].is_null());
    assert!(unavailable["next_schedule"].is_null());
    assert!(unavailable["attention"].is_number());
    assert_eq!(row(app, control, &a, false).await["available"], true);
    owner
        .scope(async || {
            db::query!(
                db::connection("control")?,
                "UPDATE sites SET data_epoch=data_epoch-1 WHERE id={SITE_B}::uuid"
            )
            .statement()
            .await?;
            Ok::<_, laravel::Error>(())
        })
        .await?;
    assert_eq!(row(app, control, SITE_B, false).await["available"], true);
    let delete = json!({"id":id,"expected":group,"group":null});
    let removed = write(app, CONTROL, control, delete.clone()).await;
    removed.assert_ok();
    assert_eq!(removed.json()["groups"], json!([]));
    write(app, CONTROL, control, delete).await.assert_ok();
    println!(
        "PASS: Control inventory membership, isolated site failure and recovery, stale-safe group writes and local denial"
    );
    Ok(())
}
