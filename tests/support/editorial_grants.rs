// SPDX-License-Identifier: MPL-2.0
//! Exercise the current distinct draft/read/media/publication capabilities
//! through the existing real management routes, with a disposable member.
use super::{
    Application, B, CONTROL, MakesHttpRequests, Result, SITE_B, TestResponse, editorial_action,
    page, props,
};
use serde_json::json;
use uuid::Uuid;

pub(super) async fn run(
    app: &Application,
    member: &TestResponse,
    control: &TestResponse,
) -> Result<()> {
    let target = format!("{CONTROL}?site={SITE_B}");
    let list = page(app, &format!("{B}?view=posts"), Some(member)).await;
    list.assert_ok();
    let p = props(&list);
    assert_eq!(p["editorial_context"]["can_edit"], true);
    assert_eq!(p["editorial_context"]["can_read"], false);
    assert_eq!(p["editorial_context"]["can_media"], false);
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
    let uploaded = app
        .post(format!("{target}&action=media-upload"))
        .header("accept", "application/json")
        .header("x-csrf-token", props(control)["csrf"].as_str().unwrap())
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
    let with_media = editorial_action(app, &target, control, "content-save", edited.clone()).await;
    with_media.assert_ok();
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
    println!(
        "PASS: draft-only saves and exact own receipt, no broad discovery/preview/media/publish, Control selected-site read, retained exact reference without new Media grant"
    );
    Ok(())
}
