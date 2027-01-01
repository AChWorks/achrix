// SPDX-License-Identifier: MPL-2.0
//! Exercise the current distinct draft/read/media/publication capabilities
//! through the existing real management routes, with a disposable member.
use super::{
    Application, B, CONTROL, MakesHttpRequests, Result, SITE_B, TestResponse, action,
    editorial_action, page, props, workspace_identity,
};
use serde_json::json;
use uuid::Uuid;

pub(super) async fn run(
    app: &Application,
    member: &TestResponse,
    control: &TestResponse,
) -> Result<String> {
    let target = format!("{CONTROL}?site={SITE_B}");
    let list = page(app, &format!("{B}?view=posts"), Some(member)).await;
    list.assert_ok();
    let p = props(&list);
    assert_eq!(p["editorial_context"]["can_edit"], true);
    assert_eq!(p["editorial_context"]["can_read"], false);
    assert_eq!(p["editorial_context"]["can_media"], false);
    assert_eq!(p["editorial_context"]["can_select_media"], false);
    assert_eq!(p["editorial_context"]["can_publish"], false);
    assert!(p.get("content_rows").is_none());
    let new = page(app, &format!("{B}?view=posts&new=1"), Some(member)).await;
    let p = props(&new);
    let id = p["new_content_id"].as_str().unwrap();
    let draft = json!({"operation_id":Uuid::new_v4().to_string(),"content_id":id,"expected_head":null,
        "kind":"post","schema_version":1,"title":"Draft-only fixture","description":"","route":"/draft-only-fixture",
        "language":"en","direction":"ltr","document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Authorized draft"}]}]}});
    let saved = editorial_action(app, B, member, "content-save", draft.clone()).await;
    saved.assert_ok();
    assert_eq!(saved.json()["status"], "saved");
    let receipt = saved.json()["receipt"].clone();
    assert_eq!(
        editorial_action(app, B, member, "content-save", draft.clone())
            .await
            .json()["receipt"],
        receipt
    );
    let op = draft["operation_id"].as_str().unwrap();
    let revision = receipt["revision_id"].as_str().unwrap();
    assert_eq!(
        app.get(format!("{B}?action=content-receipt&op={op}"))
            .with_cookies_from(member)
            .await
            .json(),
        receipt
    );
    page(app, &format!("{B}?view=posts&content={id}"), Some(member))
        .await
        .assert_status(403);
    app.get(format!(
        "{B}?action=content-preview&content={id}&revision={revision}"
    ))
    .with_cookies_from(member)
    .await
    .assert_status(403);
    app.get(format!("{B}?action=media-list"))
        .with_cookies_from(member)
        .await
        .assert_status(403);
    app.get(format!("{B}?action=publication-diagnostics"))
        .with_cookies_from(member)
        .await
        .assert_status(403);
    app.get(format!("{B}?action=publication-review"))
        .with_cookies_from(member)
        .await
        .assert_status(403);
    editorial_action(app,B,member,"publication-select",json!({"content_id":id,"revision_id":revision,"expected_intent":"0","expected_generation":null})).await.assert_status(403);
    let current = page(
        app,
        &format!("{target}&view=posts&content={id}"),
        Some(control),
    )
    .await;
    current.assert_ok();
    assert_eq!(
        props(&current)["open_revision"]["document"],
        draft["document"]
    );
    assert!(
        app.get(format!("{target}&action=content-receipt&op={op}"))
            .with_cookies_from(control)
            .await
            .json()
            .is_null()
    );

    // A known ready exact reference does not itself grant library access
    // or permission to introduce a new reference.
    let media = Uuid::new_v4().to_string();
    let source = Uuid::new_v4().to_string();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[10, 20, 30, 255]).unwrap();
    }
    let (workspace_actor, workspace_site) = workspace_identity(control, &target);
    let uploaded = app
        .post(format!("{target}&action=media-upload"))
        .header("accept", "application/json")
        .header("x-csrf-token", props(control)["csrf"].as_str().unwrap())
        .header("x-achrix-workspace-actor", workspace_actor)
        .header("x-achrix-workspace-site", workspace_site)
        .with_cookies_from(control)
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(png, "grant-fixture.png"),
        )
        .form([("media_id", media.as_str()), ("source_id", source.as_str())])
        .await;
    uploaded.assert_ok();
    assert_eq!(uploaded.json()["width"], 1);
    let mut edited = draft;
    edited["operation_id"] = json!(Uuid::new_v4().to_string());
    edited["expected_head"] = json!(revision);
    edited["document"]["content"].as_array_mut().unwrap().push(json!({"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"Exact image"}}));
    editorial_action(app, B, member, "content-save", edited.clone())
        .await
        .assert_status(403);
    edited["operation_id"] = json!(Uuid::new_v4().to_string());
    // Change the same live member's site grant through selected-site Control.
    // A known source or previous interactive session never supplies permission.
    let grant_url = format!("{target}&action=set-grants");
    let grants = |allow| {
        json!({
            "account_id":props(member)["actor"]["id"],"administrator":false,
            "content_read":false,"draft_edit":true,"theme_author":false,"media_select":allow
        })
    };
    let ready_url = format!("{B}?action=media-ready-list");
    app.get(ready_url.as_str())
        .with_cookies_from(member)
        .await
        .assert_status(403);
    let allowed = action(app, &grant_url, control, grants(true)).await;
    assert_eq!(props(&allowed)["notice"], "grants_saved");
    let writer = page(app, &format!("{B}?view=posts"), Some(member)).await;
    let ctx = &props(&writer)["editorial_context"];
    assert_eq!(ctx["can_select_media"], true);
    for key in ["can_media", "can_publish", "can_read", "can_theme"] {
        assert_eq!(ctx[key], false);
    }
    let ready = app.get(ready_url.as_str()).with_cookies_from(member).await;
    ready.assert_ok();
    assert!(
        ready.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["media_id"] == media && item["source_id"] == source)
    );
    app.get(format!(
        "{B}?action=media-image&media={media}&source={source}"
    ))
    .with_cookies_from(member)
    .await
    .assert_ok();
    for endpoint in [
        "media-list",
        "media-original",
        "media-history",
        "media-status",
    ] {
        app.get(format!(
            "{B}?action={endpoint}&media={media}&source={source}"
        ))
        .with_cookies_from(member)
        .await
        .assert_status(403);
    }
    editorial_action(app, B, member, "media-upload", json!({}))
        .await
        .assert_status(403);
    editorial_action(app,B,member,"publication-select",json!({"content_id":id,"revision_id":revision,"expected_intent":"0","expected_generation":null})).await.assert_status(403);
    let with_media = editorial_action(app, B, member, "content-save", edited.clone()).await;
    with_media.assert_ok();
    assert_eq!(with_media.json()["status"], "saved");
    let revoked = action(app, &grant_url, control, grants(false)).await;
    assert_eq!(props(&revoked)["notice"], "grants_saved");
    app.get(ready_url.as_str())
        .with_cookies_from(member)
        .await
        .assert_status(403);
    edited["operation_id"] = json!(Uuid::new_v4().to_string());
    edited["expected_head"] = with_media.json()["receipt"]["revision_id"].clone();
    edited["title"] = json!("Draft-only retained reference");
    let retained = editorial_action(app, B, member, "content-save", edited.clone()).await;
    retained.assert_ok();
    assert_eq!(retained.json()["status"], "saved");
    app.get(format!(
        "{B}?action=media-image&media={media}&source={source}"
    ))
    .with_cookies_from(member)
    .await
    .assert_status(403);
    let current = page(
        app,
        &format!("{target}&view=posts&content={id}"),
        Some(control),
    )
    .await;
    assert_eq!(
        props(&current)["open_revision"]["document"],
        edited["document"]
    );
    let head = retained.json()["receipt"]["revision_id"].clone();
    let lock = Uuid::new_v4().to_string();
    let change = json!({"content_id":id,"lock_id":lock,"acquire":true});
    editorial_action(app, B, member, "content-lock", change.clone())
        .await
        .assert_status(403);
    app.get(format!("{B}?action=content-revision&content={id}"))
        .with_cookies_from(member)
        .await
        .assert_status(403);
    app.get(format!("{B}?action=content-history&content={id}"))
        .with_cookies_from(member)
        .await
        .assert_status(403);
    let acquired = editorial_action(app, &target, control, "content-lock", change.clone()).await;
    acquired.assert_ok();
    assert_eq!(acquired.json()["status"], "acquired");
    assert_eq!(acquired.json()["edit_lock"]["id"], lock);
    assert_eq!(
        editorial_action(app, &target, control, "content-lock", change.clone())
            .await
            .json()["status"],
        "unchanged"
    );
    // A committed receipt still replays even after a different actor locks.
    assert_eq!(
        editorial_action(app, B, member, "content-save", edited.clone())
            .await
            .json()["status"],
        "replayed"
    );
    edited["operation_id"] = json!(Uuid::new_v4().to_string());
    edited["expected_head"] = head.clone();
    edited["title"] = json!("Retained input while locked");
    let denied = editorial_action(app, B, member, "content-save", edited.clone()).await;
    denied.assert_ok();
    assert_eq!(denied.json(), json!({"status":"locked"}));
    let wrong = json!({"content_id":id,"lock_id":Uuid::new_v4().to_string(),"acquire":false});
    assert_eq!(
        editorial_action(app, &target, control, "content-lock", wrong)
            .await
            .json()["status"],
        "conflict"
    );
    let release = json!({"content_id":id,"lock_id":lock,"acquire":false});
    assert_eq!(
        editorial_action(app, &target, control, "content-lock", release.clone())
            .await
            .json()["status"],
        "released"
    );
    let second = Uuid::new_v4().to_string();
    assert_eq!(
        editorial_action(
            app,
            &target,
            control,
            "content-lock",
            json!({"content_id":id,"lock_id":second,"acquire":true})
        )
        .await
        .json()["status"],
        "acquired"
    );
    let stale = editorial_action(app, &target, control, "content-lock", release).await;
    assert_eq!(stale.json()["status"], "conflict");
    assert_eq!(stale.json()["edit_lock"]["id"], second);
    assert_eq!(
        editorial_action(app, &target, control, "content-lock", change)
            .await
            .json()["status"],
        "conflict"
    );
    assert_eq!(
        editorial_action(
            app,
            &target,
            control,
            "content-lock",
            json!({"content_id":id,"lock_id":second,"acquire":false})
        )
        .await
        .json()["status"],
        "released"
    );
    let committed = editorial_action(app, B, member, "content-save", edited.clone()).await;
    assert_eq!(committed.json()["status"], "saved");
    let head = committed.json()["receipt"]["revision_id"].clone();
    let restore = json!({"operation_id":Uuid::new_v4().to_string(),"content_id":id,"revision_id":revision,"expected_head":head});
    editorial_action(app, B, member, "content-restore", restore.clone())
        .await
        .assert_status(403);
    let mut stale = restore.clone();
    stale["expected_head"] = json!(revision);
    assert_eq!(
        editorial_action(app, &target, control, "content-restore", stale)
            .await
            .json()["status"],
        "head_conflict"
    );
    let restored =
        editorial_action(app, &target, control, "content-restore", restore.clone()).await;
    restored.assert_ok();
    assert_eq!(restored.json()["status"], "saved");
    let new_revision = restored.json()["receipt"]["revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(new_revision, revision);
    assert_eq!(
        editorial_action(app, &target, control, "content-restore", restore.clone())
            .await
            .json()["receipt"],
        restored.json()["receipt"]
    );
    let mut changed = restore;
    changed["revision_id"] = head.clone();
    assert_eq!(
        editorial_action(app, &target, control, "content-restore", changed)
            .await
            .json()["status"],
        "operation_conflict"
    );
    let current = app
        .get(format!("{target}&action=content-revision&content={id}"))
        .with_cookies_from(control)
        .await;
    current.assert_ok();
    assert_eq!(current.json()["revision_id"], new_revision);
    assert_eq!(current.json()["parent_revision"], head);
    assert_eq!(current.json()["title"], "Draft-only fixture");
    assert!(current.json()["edit_lock"].is_null());
    let old = app
        .get(format!(
            "{target}&action=content-revision&content={id}&revision={revision}"
        ))
        .with_cookies_from(control)
        .await;
    assert_eq!(old.json()["document"], current.json()["document"]);
    let history = app
        .get(format!("{target}&action=content-history&content={id}"))
        .with_cookies_from(control)
        .await;
    assert!(
        history.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == head)
    );
    println!(
        "PASS: draft-only grants, exact own receipt, ready-image selection and revocation, retained Media, explicit lock/stale token/replay, restored historical draft through owning save, exact history and no implicit publication"
    );
    Ok(id.to_owned())
}
