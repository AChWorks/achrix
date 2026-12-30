// SPDX-License-Identifier: MPL-2.0
//! Exercise the normal site actions and inspect the activated immutable output.
use super::*;
use crate::publication::tree::{RetainedArtifact, Tree};

pub(super) async fn exercise(
    tree: &Tree,
    action: impl AsyncFn(&str, Value) -> Value,
    review: impl AsyncFn() -> Value,
) -> Result<()> {
    let parent = Uuid::new_v4();
    let child = Uuid::new_v4();
    let tag = Uuid::new_v4();
    let save = async |term_id: Uuid,
                      kind: &str,
                      name: &str,
                      slug: &str,
                      parent_id: Option<Uuid>,
                      head: Value| {
        let term = json!({"operation_id":Uuid::new_v4(),"term_id":term_id,"kind":kind,
            "name":name,"slug":slug,"parent_id":parent_id,"expected_head":head});
        action("taxonomy/taxonomy_save", term).await["revision_id"].clone()
    };
    let parent_head = save(
        parent,
        "category",
        "Research",
        "research",
        None,
        Value::Null,
    )
    .await;
    let child_head = save(
        child,
        "category",
        "Models",
        "science/models",
        Some(parent),
        Value::Null,
    )
    .await;
    save(tag, "tag", "زبان", "language", None, Value::Null).await;
    let activate = async || {
        let r = action("taxonomy/taxonomy_publish_review", json!({})).await;
        assert!(!r["changes"].as_array().unwrap().is_empty());
        let op = json!({"operation_id":Uuid::new_v4(),"conditions":r["conditions"],"taxonomy_digest":r["taxonomy_digest"]});
        let published = action("taxonomy/taxonomy_publish", op.clone()).await;
        assert_eq!(published["state"], "confirmed");
        assert_eq!(action("taxonomy/taxonomy_publish", op).await, published);
        tree.active().unwrap().unwrap()
    };
    let before = activate().await;
    let read = |root, path: &str, suffix: &str| -> Result<String> {
        Ok(std::fs::read_to_string(
            tree.artifact_path(root, path, suffix)?,
        )?)
    };
    let sitemap = "/_achrix/sitemaps/taxonomy/1.xml";
    let xml = read(before, sitemap, "xml")?;
    assert!(xml.contains("/category/science/models") && !xml.contains("/tag/language"));
    assert!(read(before, "/tag/language", "html")?.contains("noindex"));
    for (route, name, depth) in [
        ("/category/research", "Research", 2),
        ("/category/science/models", "Models", 3),
        ("/tag/language", "زبان", 2),
    ] {
        let html = read(before, route, "html")?;
        let doc = scraper::Html::parse_document(&html);
        let selector = scraper::Selector::parse("script[data-achrix-structured]").unwrap();
        let data: Value =
            serde_json::from_str(&doc.select(&selector).next().unwrap().inner_html())?;
        assert_eq!(data["@type"], "BreadcrumbList");
        let trail = data["itemListElement"].as_array().unwrap();
        assert_eq!(trail.len(), depth);
        assert_eq!(trail[depth - 1]["name"], name);
        assert!(trail[depth - 1]["item"].as_str().unwrap().ends_with(route));
        if depth == 3 {
            assert_eq!(trail[1]["name"], "Research");
        }
    }
    let mut r = review().await;
    let mut sample = Value::Null;
    for n in 0..21 {
        let id = Uuid::new_v4();
        let draft = json!({"kind":"post","operation_id":Uuid::new_v4(),"content_id":id,"schema_version":1,
            "language":"en","direction":"ltr","title":format!("Article {n}"),"description":"",
            "route":format!("/item-{n}"),"document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Body"}]}]},
            "terms":[{"term_id":parent},{"term_id":child,"is_primary":true},{"term_id":tag}]});
        let receipt = action("content-save", draft.clone()).await;
        if n == 0 {
            sample = draft;
            sample["expected_head"] = receipt["receipt"]["revision_id"].clone();
        }
        let selected = action(
            "publication-select",
            json!({"content_id":id,"revision_id":receipt["receipt"]["revision_id"],
            "expected_intent":r["intent_version"],"expected_generation":r["active_generation"]}),
        )
        .await;
        r["intent_version"] = selected["intent_version"].clone();
    }
    let r = review().await;
    let result=action("publication-apply",json!({"operation_id":Uuid::new_v4(),"expected_intent":r["intent_version"],
        "expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]})).await;
    assert_eq!(result["state"], "confirmed");
    let active = tree.active()?.unwrap();
    let html = read(active, "/item-0", "html")?;
    assert!(
        html.contains("/category/science/models")
            && html.contains("/category/research")
            && html.contains("/tag/language")
    );
    for path in [
        "/category/science/models",
        "/category/research",
        "/tag/language",
    ] {
        let second_path = format!("{path}/page/2");
        let second = read(active, &second_path, "html")?;
        let doc = scraper::Html::parse_document(&second);
        let selector = scraper::Selector::parse("script[data-achrix-structured]").unwrap();
        let data: Value =
            serde_json::from_str(&doc.select(&selector).next().unwrap().inner_html())?;
        assert!(
            data["itemListElement"].as_array().unwrap().last().unwrap()["item"]
                .as_str()
                .unwrap()
                .ends_with(&second_path)
        );
        let all = read(active, path, "html")? + &second;
        for n in 0..21 {
            assert_eq!(
                all.matches(&format!("/item-{n}\"")).count(),
                1,
                "{path} item {n}"
            );
        }
    }
    let count = action("taxonomy/taxonomy_open", json!({"term_id":parent})).await;
    assert_eq!(count["count"], 21);
    save(
        child,
        "category",
        "New models",
        "new-models",
        Some(parent),
        child_head,
    )
    .await;
    assert_eq!(tree.active()?, Some(active));
    let moved = activate().await;
    assert!(read(moved, "/item-0", "html")?.contains("/category/new-models"));
    assert!(
        matches!(tree.retained_artifact(moved,"/category/science/models")?,RetainedArtifact::Redirect(to) if to.ends_with("/category/new-models"))
    );
    assert!(
        matches!(tree.retained_artifact(moved,"/category/science/models/page/2")?,RetainedArtifact::Redirect(to) if to.ends_with("/category/new-models/page/2"))
    );
    action(
        "taxonomy/taxonomy_delete",
        json!({"term_id":parent,"expected_head":parent_head,"operation_id":Uuid::new_v4()}),
    )
    .await;
    let removed = activate().await;
    assert!(matches!(
        tree.retained_artifact(removed, "/category/research")?,
        RetainedArtifact::Gone
    ));
    let other = Uuid::new_v4();
    let head = save(
        other,
        "category",
        "Other",
        "science/models",
        None,
        Value::Null,
    )
    .await;
    let r = action("taxonomy/taxonomy_publish_review", json!({})).await;
    assert_eq!(
        r["conflicts"],
        json!([{"term_id":other,"path":"/category/science/models"}])
    );
    let op = json!({"operation_id":Uuid::new_v4(),"conditions":r["conditions"],"taxonomy_digest":r["taxonomy_digest"]});
    let blocked = action("taxonomy/taxonomy_publish", op.clone()).await;
    assert_eq!(blocked["state"], "not_started");
    assert_eq!(action("taxonomy/taxonomy_publish", op).await, blocked);
    assert_eq!(tree.active()?, Some(removed));
    save(other, "category", "Other", "available", None, head).await;
    let corrected = activate().await;
    assert!(
        matches!(tree.retained_artifact(corrected,"/category/science/models")?,RetainedArtifact::Redirect(to) if to.ends_with("/category/new-models"))
    );
    save(
        Uuid::new_v4(),
        "category",
        "Nested",
        "taken/page/2",
        None,
        Value::Null,
    )
    .await;
    let before = activate().await;
    let head =
        action("taxonomy/taxonomy_open", json!({"term_id":child})).await["head_revision"].clone();
    let next = save(child, "category", "New models", "taken", None, head).await;
    let r = action("taxonomy/taxonomy_publish_review", json!({})).await;
    assert_eq!(
        r["conflicts"],
        json!([{"term_id":child,"path":"/category/taken/page/2"}])
    );
    let op = json!({"operation_id":Uuid::new_v4(),"conditions":r["conditions"],"taxonomy_digest":r["taxonomy_digest"]});
    let blocked = action("taxonomy/taxonomy_publish", op.clone()).await;
    assert_eq!(blocked["state"], "not_started");
    assert_eq!(action("taxonomy/taxonomy_publish", op).await, blocked);
    assert_eq!(tree.active()?, Some(before));
    save(child, "category", "New models", "new-models", None, next).await;
    let after = activate().await;
    assert!(read(after, "/category/taken/page/2", "html")?.contains("Nested"));
    let body = read(removed, "/item-0", "html")?;
    assert!(body.contains("/category/new-models") && !body.contains("/category/research"));
    for (op, term, slug, add_tag) in [
        ("taxonomy/taxonomy_merge", child, "new-models", false),
        ("taxonomy/taxonomy_delete", other, "available", true),
    ] {
        let revision =
            action("taxonomy/taxonomy_open", json!({"term_id":term})).await["head_revision"]
                .clone();
        let mut change =
            json!({"term_id":term,"expected_head":revision,"operation_id":Uuid::new_v4()});
        if !add_tag {
            change["replacement_id"] = json!(other);
        }
        action(op, change).await;
        sample["operation_id"] = json!(Uuid::new_v4());
        let assignments = sample["terms"].as_array_mut().unwrap();
        if add_tag {
            assignments.push(json!({"term_id":tag}));
        } else {
            assignments.retain(|v| v["term_id"] != json!(tag));
        }
        let revision =
            action("content-save", sample.clone()).await["receipt"]["revision_id"].clone();
        sample["expected_head"] = revision.clone();
        let r = review().await;
        action(
            "publication-select",
            json!({"content_id":sample["content_id"],"revision_id":revision,
            "expected_intent":r["intent_version"],"expected_generation":r["active_generation"]}),
        )
        .await;
        let r = review().await;
        let applied=action("publication-apply",json!({"operation_id":Uuid::new_v4(),"expected_intent":r["intent_version"],
            "expected_generation":r["active_generation"],"expected_dependencies":r["dependency_digest"]})).await;
        assert_eq!(applied["state"], "confirmed");
        let before = tree.active()?.unwrap();
        let archive = format!("/category/{slug}");
        assert!(read(before, "/item-0", "html")?.contains(&archive));
        let links =
            read(before, &archive, "html")? + &read(before, &format!("{archive}/page/2"), "html")?;
        assert!(links.contains("/item-0\""));
        let after = activate().await;
        let html = read(after, "/item-0", "html")?;
        assert!(!html.contains(&archive));
        assert_eq!(html.contains("/category/available"), !add_tag);
    }
    println!(
        "PASS: taxonomy hierarchy, deduplicated pagination, sitemap, noindex, staged edits, redirects and retirement"
    );
    Ok(())
}
