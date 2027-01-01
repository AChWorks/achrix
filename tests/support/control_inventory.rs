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
    for action in ["site-groups", "site-observation"] {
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
