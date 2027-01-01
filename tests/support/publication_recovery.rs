// SPDX-License-Identifier: MPL-2.0
//! Retained-state qualification in the owned disposable PostgreSQL fixture.
//! No product test endpoints or production mutations.
use super::{
    A, Application, CONTROL, MakesHttpRequests, Result, SITE_B, TestResponse, control_inventory,
    db, editorial_action,
};
use app::{
    config::topology::Scope,
    publication::{
        maintenance,
        tree::{Artifact, Tree},
    },
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(super) async fn prepared_noop(
    app: &Application,
    site: Uuid,
    root: Uuid,
    previous: &str,
    intent: i64,
    actor_operation: &str,
) -> Result<(String, String)> {
    let generation = Uuid::new_v4().to_string();
    let operation = Uuid::new_v4().to_string();
    let root = root.to_string();
    app.scope(async || {
        let conn=super::fixture_connection(Scope::Site(site))?;
        db::query!(conn,"INSERT INTO publication_generations(site_id,id,root_id,intent_version,settings_revision,renderer_digest,claim_identity,theme_revision) SELECT site_id,{generation}::uuid,{root}::uuid,{intent},settings_revision,renderer_digest,claim_identity,theme_revision FROM publication_generations WHERE id={previous}::uuid").statement().await?;
        let delta=json!({"contents":[],"routes":[],"collections":[],"archive_memberships":[]});
        db::query!(conn,"INSERT INTO publication_operations(site_id,id,actor_key,expected_intent,expected_generation,generation,state,delta) SELECT site_id,{operation}::uuid,actor_key,{intent},{previous}::uuid,{generation}::uuid,'prepared',{delta}::jsonb||jsonb_build_object('origin',delta->'origin','claim_identity',delta->'claim_identity','settings_revision',delta->'settings_revision','renderer_digest',delta->'renderer_digest','theme_revision',delta->'theme_revision','theme_digest',delta->'theme_digest','theme_profile',delta->'theme_profile','expected_dependencies',delta->'expected_dependencies') FROM publication_operations WHERE id={actor_operation}::uuid").statement().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    Ok((generation, operation))
}

async fn review(app: &Application, session: &TestResponse) -> Value {
    let response = app
        .get(format!("{A}?action=publication-review"))
        .with_cookies_from(session)
        .await;
    response.assert_ok();
    response.json()
}

pub(super) async fn run(
    app: &Application,
    session: &TestResponse,
    control: &TestResponse,
    site: Uuid,
    tree: &Tree,
    content_revision: (&str, &str),
    actor_operation: &str,
) -> Result<()> {
    let (content, revision) = content_revision;
    let active = tree.active()?.unwrap();
    let before = review(app, session).await;
    let generation = before["active_generation"].as_str().unwrap();
    let intent = before["intent_version"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    let (candidate, op) =
        prepared_noop(app, site, active, generation, intent, actor_operation).await?;
    let status = control_inventory::row(app, control, &site.to_string(), true).await;
    assert_eq!(status["publication_state"], "recovery");
    assert!(status["last_publication"].is_string() && status["details"]["theme"].is_null());
    assert!(status["last_post_at"].is_null() && status["posted_today"].is_null());
    let exact = json!({"operation_id":op,"expected_intent":intent.to_string(),"expected_generation":generation,"expected_dependencies":before["dependency_digest"]});
    let unrelated = json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":intent.to_string(),"expected_generation":generation,"expected_dependencies":before["dependency_digest"]});
    editorial_action(
        app,
        &format!("{CONTROL}?site={site}"),
        control,
        "publication-apply",
        unrelated,
    )
    .await
    .assert_status(409);
    assert_eq!(review(app, session).await["resume_operation"], exact);
    // A newer real intent invalidates unselected prepared output. The
    // retained exact outcome must not replace or discard that newer intent.
    let selected=editorial_action(app,A,session,"publication-select",json!({
        "content_id":content,"revision_id":revision,"expected_intent":intent.to_string(),"expected_generation":generation
    })).await;
    selected.assert_ok();
    let stale = editorial_action(app, A, session, "publication-apply", exact.clone()).await;
    stale.assert_ok();
    assert_eq!(stale.json()["state"], "stale");
    assert_eq!(stale.json()["generation"], candidate);
    assert_eq!(tree.active()?, Some(active));
    let after = review(app, session).await;
    assert_eq!(after["pending_count"], 1);
    assert_eq!(after["active_generation"], generation);
    assert_eq!(after["intent_version"], selected.json()["intent_version"]);
    assert_eq!(
        editorial_action(app, A, session, "publication-apply", exact)
            .await
            .json(),
        stale.json()
    );
    let cleared=editorial_action(app,A,session,"publication-select",json!({
        "content_id":content,"revision_id":null,"expected_intent":after["intent_version"],"expected_generation":generation
    })).await;
    cleared.assert_ok();
    let intent = cleared.json()["intent_version"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    let (candidate, op) =
        prepared_noop(app, site, active, generation, intent, actor_operation).await?;
    let exact = json!({"operation_id":op,"expected_intent":intent.to_string(),"expected_generation":generation,"expected_dependencies":before["dependency_digest"]});
    // A paused sibling retains its reservation. Model a separate, actual
    // binding change between durable preparation and selection under the
    // same Control lock and verify the reviewed dependency goes stale.
    let change = async |enabled: bool, path: &str| -> Result<()> {
        app.scope(async || {
            let conn = db::connection("control")?;
            conn.transaction(async |tx| {
                tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE")
                    .scalar::<bool>()
                    .await?;
                db::query!(
                    tx,
                    "UPDATE sites SET enabled={enabled},public_base_path={path} WHERE id={SITE_B}::uuid"
                )
                .statement()
                .await?;
                Ok::<(), laravel::Error>(())
            })
            .await
        })
        .await
    };
    change(false, "/news").await?;
    assert_eq!(
        review(app, session).await["dependency_digest"],
        before["dependency_digest"]
    );
    change(false, "/news-rebound").await?;
    let result = editorial_action(app, A, session, "publication-apply", exact.clone()).await;
    change(true, "/news").await?;
    result.assert_ok();
    assert_eq!(result.json()["state"], "stale");
    assert_eq!(result.json()["generation"], candidate);
    assert_eq!(tree.active()?, Some(active));
    assert_eq!(
        editorial_action(app, A, session, "publication-apply", exact)
            .await
            .json(),
        result.json()
    );
    assert_eq!(review(app, session).await["active_generation"], generation);
    println!(
        "PASS: unrelated prepared request refusal, newer intended revision retained, stale catalog preparation and exact terminal replay"
    );
    // Ordinary new Apply with unchanged settings: stale origin review must
    // be rejected at admission, not merely during prepared reconciliation.
    let reviewed = review(app, session).await;
    let stale = json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":reviewed["intent_version"],"expected_generation":reviewed["active_generation"],"expected_dependencies":reviewed["dependency_digest"]});
    change(true, "/news-rebound").await?;
    let changed = review(app, session).await;
    assert_ne!(changed["dependency_digest"], reviewed["dependency_digest"]);
    assert_eq!(changed["settings_pending"], false);
    let rejected = editorial_action(app, A, session, "publication-apply", stale.clone()).await;
    change(true, "/news").await?;
    rejected.assert_ok();
    assert_eq!(rejected.json()["state"], "not_started");
    assert_eq!(tree.active()?, Some(active));
    assert_eq!(
        editorial_action(app, A, session, "publication-apply", stale)
            .await
            .json(),
        rejected.json()
    );
    println!("PASS: stale origin review without settings change has no new publication effect");

    // A separate, unrecorded tree is not a known logical generation. The
    // fixture selects it only to model inconsistent retained storage.
    let unknown = tree.stage(
        Some(active),
        BTreeMap::from([(
            "/unknown-fixture-root".into(),
            Artifact::Html(b"disposable fixture".to_vec()),
        )]),
    )?;
    tree.activate(Some(active), unknown.root)?;
    let observed = review(app, session).await;
    assert_eq!(observed["pointer_matches"], false);
    assert_eq!(observed["generation_status"], "unknown");
    let status = control_inventory::row(app, control, &site.to_string(), true).await;
    assert_eq!(status["publication_state"], "unknown");
    assert!(status["last_publication"].is_string() && status["details"]["theme"].is_null());
    assert!(status["last_post_at"].is_null() && status["posted_today"].is_null());
    editorial_action(app,A,session,"publication-apply",json!({"operation_id":Uuid::new_v4().to_string(),"expected_intent":intent.to_string(),"expected_generation":generation,"expected_dependencies":observed["dependency_digest"]})).await.assert_status(409);
    assert_eq!(tree.active()?, Some(unknown.root));
    let refused = app.scope(async || maintenance::reclaim(site).await).await;
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("not a known active or prepared root")
    );
    assert_eq!(tree.active()?, Some(unknown.root));
    tree.activate(Some(unknown.root), active)?;
    // Remove one logical edge from the synthetic retained graph, then
    // restore its exact identity after observing refusal before deletion.
    #[derive(db::FromRow)]
    struct Edge {
        segment: String,
        child: String,
    }
    let active_id = active.to_string();
    let edge=app.scope(async || {
        let conn=super::fixture_connection(Scope::Site(site))?;
        let edge:Edge=db::query!(conn,"SELECT segment,child::text AS child FROM publication_edges WHERE parent={active_id}::uuid ORDER BY segment LIMIT 1").select_one_as().await?.unwrap();
        let segment=&edge.segment;
        db::query!(conn,"DELETE FROM publication_edges WHERE parent={active_id}::uuid AND segment={segment}").statement().await?;
        Ok::<_,laravel::Error>(edge)
    }).await?;
    let refused = app.scope(async || maintenance::reclaim(site).await).await;
    app.scope(async || {
        let conn=super::fixture_connection(Scope::Site(site))?;
        let segment=&edge.segment;let child=&edge.child;let tenant=site.to_string();
        db::query!(conn,"INSERT INTO publication_edges(site_id,parent,segment,child) VALUES({tenant}::uuid,{active_id}::uuid,{segment},{child}::uuid)").statement().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("differs from filesystem")
    );
    assert_eq!(tree.active()?, Some(active));
    assert_eq!(review(app, session).await["active_generation"], generation);
    // Swapping two edges preserves the reachable node set but is not the
    // same graph. Reclamation must compare the actual segment ownership.
    let edges=app.scope(async || {
        let conn=super::fixture_connection(Scope::Site(site))?;
        let edges:Vec<Edge>=db::query!(conn,"SELECT segment,child::text AS child FROM publication_edges WHERE parent={active_id}::uuid ORDER BY segment LIMIT 2").select_as().await?;
        assert_eq!(edges.len(),2);
        let a=&edges[0];let b=&edges[1];
        assert_ne!(a.child,b.child);
        let sa=&a.segment;let sb=&b.segment;let ca=&a.child;let cb=&b.child;
        db::query!(conn,"UPDATE publication_edges SET child=CASE WHEN segment={sa} THEN {cb}::uuid ELSE {ca}::uuid END WHERE parent={active_id}::uuid AND segment IN ({sa},{sb})").statement().await?;
        Ok::<_,laravel::Error>(edges)
    }).await?;
    let refused = app.scope(async || maintenance::reclaim(site).await).await;
    app.scope(async || {
        let conn=super::fixture_connection(Scope::Site(site))?;
        let a=&edges[0];let b=&edges[1];
        let sa=&a.segment;let sb=&b.segment;let ca=&a.child;let cb=&b.child;
        db::query!(conn,"UPDATE publication_edges SET child=CASE WHEN segment={sa} THEN {ca}::uuid ELSE {cb}::uuid END WHERE parent={active_id}::uuid AND segment IN ({sa},{sb})").statement().await?;
        Ok::<(),laravel::Error>(())
    }).await?;
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("differs from filesystem")
    );
    assert_eq!(tree.active()?, Some(active));
    let reclaimed = app.scope(async || maintenance::reclaim(site).await).await?;
    assert!(reclaimed.removed_nodes > 0);
    println!(
        "PASS: unknown selected root and graph mismatch refuse activation/maintenance without guessing; restored owned fixture reclaims safely"
    );
    Ok(())
}
