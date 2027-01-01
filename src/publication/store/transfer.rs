// SPDX-License-Identifier: MPL-2.0
//! Offline reprojection of an already active generation, before independent
//! destination registration. It deliberately never reads publication intent.
use super::*;
use crate::{lifecycle::OfflineMaintenance, sites::ownership};

fn moved_path(previous: &Binding, target: &Binding, route: &str) -> Result<String> {
    let local = if previous.base_path() == "/" {
        route
    } else if route == previous.base_path() {
        return Ok(target.base_path().to_owned());
    } else {
        route
            .strip_prefix(previous.base_path())
            .filter(|tail| tail.starts_with('/'))
            .ok_or_else(|| Error::msg("Retained route lies outside the previous public binding"))?
    };
    Ok(path_at(target, local))
}

/// Recreate the exact current active route ownership. Historical redirects
/// follow their content owner into the new binding; old-origin redirects
/// are not installed. Retained non-serving paths stay in the operation
/// history even if they belong to another destination claim.
pub(super) fn retain_route_history(
    plan: &mut Plan<'_>,
    previous: &Binding,
    changes: &[Change],
    retained: &[Route],
) -> Result<()> {
    let active: BTreeMap<_, _> = changes
        .iter()
        .filter_map(|change| {
            change
                .route
                .as_ref()
                .map(|route| (format!("content:{}", change.content_id), route.as_str()))
        })
        .collect();
    for route in retained {
        if route.owner_key == "generated:robots" && route.route == "/robots.txt" {
            // Robots is an origin-level resource, not a path-bound asset.
            // The proposed inventory independently decides its new owner.
            continue;
        }
        let path = moved_path(previous, &plan.binding, &route.route)?;
        if let Some(generated) = plan.routes.get(&path) {
            if generated.owner_key != route.owner_key {
                return Err(conflict("publication_route_already_owned"));
            }
            if route.status == "active" && generated.status != "active" {
                return Err(Error::msg(format!(
                    "Active publication route lost its representation: {}",
                    route.route
                )));
            }
            continue;
        }
        // Full reprojection may replace a Media source's previous widths.
        // Unreferenced historical URLs become Gone on the new binding.
        if route.status == "active" && !route.owner_key.starts_with("media:") {
            return Err(Error::msg(format!(
                "Active publication route was not regenerated: {}",
                route.route
            )));
        }
        if verify_route(plan.site, &plan.claims, &path).is_err() {
            continue;
        }
        // Active manual rules are regenerated from the confirmed settings
        // once automatic redirects have their final destination. Removed
        // rules still retain ownership through their Gone records.
        if route.owner_key == routing::OWNER && route.status == "redirect" {
            continue;
        }
        let artifact = if route.status == "redirect" && route.owner_key.starts_with("taxonomy:") {
            let previous_path = route
                .target
                .as_deref()
                .and_then(|v| v.strip_prefix(previous.origin()))
                .filter(|v| v.starts_with('/'))
                .ok_or_else(|| Error::msg("Missing local taxonomy redirect"))?;
            let next = moved_path(previous, &plan.binding, previous_path)?;
            if !plan
                .routes
                .get(&next)
                .is_some_and(|r| r.status == "active" && r.owner_key.starts_with("taxonomy:"))
            {
                return Err(Error::msg("Missing transferred taxonomy archive"));
            }
            Artifact::Redirect(absolute(&plan.binding, &next))
        } else if route.status == "redirect" {
            let canonical = active
                .get(&route.owner_key)
                .ok_or_else(|| Error::msg("Retained redirect has no active content owner"))?;
            Artifact::Redirect(absolute(&plan.binding, canonical))
        } else {
            Artifact::Gone
        };
        plan.add(path, route.owner_key.clone(), artifact)?;
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct TransferBindings {
    public: String,
    management: String,
    preview: Option<String>,
}

impl TransferBindings {
    fn new(public: &Binding, management: &Binding, preview: Option<&Binding>) -> Self {
        Self {
            public: public.address(),
            management: management.address(),
            preview: preview.map(Binding::address),
        }
    }
}

struct Target {
    bindings: TransferBindings,
    site: Uuid,
    public: Binding,
    claims: OriginClaims,
    inventory: Vec<catalog::Site>,
    identity: String,
}

fn target(
    topology: &Topology,
    site: Uuid,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
    inventory: &[catalog::Site],
) -> Result<Target> {
    let inventory = catalog::proposed_registration(
        topology,
        &site.to_string(),
        public,
        management,
        preview,
        inventory,
    )?;
    let claims = OriginClaims::from_inventory(topology, public.origin(), &inventory)?;
    let identity = crate::digest::bytes(&serde_json::to_vec(&(
        topology.identity(Scope::Control),
        site,
        public.address(),
        management.address(),
        preview.map(Binding::address),
        claims.identity()?,
    ))?);
    Ok(Target {
        bindings: TransferBindings::new(public, management, preview),
        site,
        public: public.clone(),
        claims,
        inventory,
        identity,
    })
}

/// Observe exact generation and prepared operation before registration.
pub(crate) async fn transfer_status(site: Uuid) -> Result<Value> {
    crate::sites::data::Data::lifecycle(site)?
        .read(async |conn| status_on(conn, site).await)
        .await
}

pub(crate) async fn status_on(conn: &db::Connection, site: Uuid) -> Result<Value> {
    let current = state(conn).await?;
    let actual = root(site)?
        .map(Tree::open)
        .transpose()?
        .map(|tree| tree.active())
        .transpose()?
        .flatten();
    let prepared = conn
        .query("SELECT id::text FROM publication_operations WHERE state='prepared'")
        .scalar::<String>()
        .await?;
    let binding = match &current.active_generation {
        Some(generation) => Some(active_binding(conn, generation).await?.address()),
        None => None,
    };
    let pending = match prepared {
        Some(id) => operation(conn, &id).await?.map(|op| serde_json::json!({
            "operation_id":op.id, "expected_generation":op.expected_generation,
            "generation":op.generation, "root_id":op.root_id,
            "transfer_target":op.delta.get("transfer_target"),
            "selected":optional_id(op.root_id.clone()).ok().flatten() == actual && actual.is_some()
        })),
        None => None,
    };
    Ok(
        serde_json::json!({"active_generation":current.active_generation,
        "confirmed_public_address":binding,"confirmed_root":current.root_id,
        "selected_root":actual,"prepared":pending}),
    )
}

/// Initial registration of a restored destination cannot expose a
/// projection whose canonical address or origin inventory has changed.
/// The empty/unpublished case remains unpublished.
pub(crate) async fn verify_transferred_projection(
    topology: &Topology,
    site: Uuid,
    public: &Binding,
    management: &Binding,
    preview: Option<&Binding>,
    inventory: &[catalog::Site],
) -> Result<()> {
    let target = target(topology, site, public, management, preview, inventory)?;
    crate::sites::data::Data::lifecycle(site)?.read(async |conn| {
    let state = state(conn).await?;
    let pending_host = conn.query(
        "SELECT EXISTS(SELECT 1 FROM publication_operations WHERE state='prepared' AND delta ? 'replaced_routes')"
    ).scalar::<bool>().await?;
    if pending_host == Some(true) {
        return Err(Error::msg(
            "Complete the exact prepared destination publication operation before registration",
        ));
    }
    let actual = root(site)?
        .map(Tree::open)
        .transpose()?
        .map(|tree| tree.active())
        .transpose()?
        .flatten();
    if actual != optional_id(state.root_id.clone())? {
        return Err(Error::msg(
            "Restored publication pointer is not the confirmed active generation; reconcile before registration",
        ));
    }
    if let Some(generation) = &state.active_generation {
        if actual.is_none()
            || active_binding(conn, generation).await? != target.public
            || state.claim_identity.as_deref() != Some(target.claims.identity()?.as_str())
        {
            return Err(Error::msg(
                "Restored publication requires active-only regeneration for the proposed binding before registration",
            ));
        }
        let theme = themes::value(conn, state.theme_revision.as_deref()).await?;
        let profile = theme_profile::identity_for(topology, site, &theme, &target.inventory)?;
        let confirmed: Value = db::query!(conn,
            "SELECT delta FROM publication_operations WHERE generation={generation}::uuid AND state='confirmed'"
        ).scalar().await?.ok_or_else(|| Error::msg("Active publication has no confirmed receipt"))?;
        let delta: Delta = serde_json::from_value(confirmed)?;
        if delta.theme_profile != profile {
            return Err(Error::msg(
                "Restored publication requires active-only regeneration for the proposed Theme profile before registration",
            ));
        }
        // A destination receipt can be reviewed again, but registration
        // must not silently substitute a different management/preview target.
        if let Some(bindings) = delta.transfer_target
            && bindings != target.bindings
        {
            return Err(Error::msg(
                "Restored publication requires active-only regeneration for the proposed transfer addresses before registration",
            ));
        }
    }
    Ok(())
    }).await
}

/// Resume an exact durable host operation. Never select an unrelated
/// prepared root; a selected root is confirmed rather than rolled back.
struct TransferIntent<'a> {
    key: &'a str,
    expected: &'a str,
    bindings: &'a TransferBindings,
}

async fn resume(
    _site: Uuid,
    conn: &crate::sites::data::Data,
    tree: &Tree,
    op: &Operation,
    intent: TransferIntent<'_>,
    target: Result<Target>,
) -> Result<Applied> {
    let TransferIntent {
        key,
        expected,
        bindings,
    } = intent;
    if op.actor_key != key
        || op.expected_generation.as_deref() != Some(expected)
        || op.delta.get("replaced_routes").is_none()
    {
        return Err(conflict("publication_operation_conflict"));
    }
    let delta: Delta = serde_json::from_value(op.delta.clone())?;
    // Exact retained destination bindings identify the original operation,
    // including after selection when the current catalog has drifted.
    let exact = delta.transfer_target.as_ref() == Some(bindings);
    if !exact {
        return Err(conflict("publication_operation_conflict"));
    }
    if op.state == "stale" {
        return Ok(outcome(op));
    }
    let candidate =
        parse_id(op.root_id.as_deref().ok_or_else(|| {
            Error::msg("Destination publication has no retained candidate root")
        })?)?;
    if op.state == "confirmed" {
        let s = conn.read(async |conn| state(conn).await).await?;
        if s.active_generation != op.generation || tree.active()? != Some(candidate) {
            return Err(conflict("publication_generation_unknown"));
        }
        tree.confirm_active(candidate)?;
        return Ok(outcome(op));
    }
    if op.state != "prepared" {
        return Err(Error::msg(
            "Destination publication operation is no longer prepared; review a new operation",
        ));
    }
    conn.transaction(async |conn, tx| {
        let s = state(conn).await?;
        if s.active_generation != op.expected_generation {
            return Err(conflict("publication_generation_unknown"));
        }
        let previous = optional_id(s.root_id)?;
        let actual = tree.active()?;
        if actual == Some(candidate) {
            // The filesystem selection already happened. Acknowledge that
            // exact effect, even when the current catalog is no longer
            // compatible. Registration independently reviews the result.
            tree.confirm_active(candidate)?;
        } else if actual == previous {
            let compatible = match &target {
                Ok(target) => {
                    let config = laravel::config();
                    let topology = config.section::<Topology>();
                    let theme = themes::value(conn, delta.theme_revision.as_deref()).await?;
                    let profile = theme_profile::identity_for(
                        topology,
                        target.site,
                        &theme,
                        &target.inventory,
                    )?;
                    op.expected_dependencies.as_deref() == Some(target.identity.as_str())
                        && delta.claim_identity == target.claims.identity()?
                        && delta.renderer_digest == render::identity()
                        && delta.theme_digest == theme.identity()?
                        && delta.theme_profile == profile
                }
                // The inventory was read successfully. Pure proposed
                // catalog validation failed; no unselected effect is safe.
                Err(_) => false,
            };
            if s.intent_version != op.expected_intent || !compatible {
                let id = &op.id;
                db::query!(
                    tx,
                    "UPDATE publication_operations SET state='stale' WHERE id={id}::uuid"
                )
                .statement()
                .await?;
                return Ok(());
            }
            tree.activate(previous, candidate)?;
        } else {
            return Err(conflict("publication_generation_unknown"));
        }
        finish(tx, op).await
    })
    .await?;
    let retained = conn
        .read(async |conn| operation(conn, &op.id).await)
        .await?
        .ok_or_else(|| Error::msg("Missing destination publication receipt"))?;
    Ok(outcome(&retained))
}

pub(crate) async fn prepare_transferred_publication(
    site: Uuid,
    public: Binding,
    management: Binding,
    preview: Option<Binding>,
    operation_id: String,
    expected_generation: String,
) -> Result<Applied> {
    let config = laravel::config();
    if config.get::<OfflineMaintenance>().is_none() {
        return Err(Error::msg(
            "Run destination publication through the protected offline host command",
        ));
    }
    let topology = config.section::<Topology>();
    ownership::verify_ready(topology, Scope::Site(site)).await?;
    if ownership::verify_restore_registration(topology, site)
        .await?
        .is_none()
    {
        return Err(Error::msg(
            "Destination must have a verified independent restore",
        ));
    }
    private_root::verify(topology, site)?;
    let bindings = TransferBindings::new(&public, &management, preview.as_ref());
    let op = identity(&operation_id)?;
    let expected = identity(&expected_generation)?;
    let key = format!("host-transfer:{}", topology.identity(Scope::Control));
    let path = root(site)?.ok_or_else(|| Error::msg("Destination has no publication root"))?;
    let _lock = file_lock(site, path.clone()).await?;
    // No public destination serving is authorized by this operation.
    // Verify that enrolled readers are stopped before changing the root.
    let readers = File::open(&path)?;
    readers.try_lock().map_err(|e| {
        Error::msg(format!(
            "Drain the destination publication readers before regeneration: {e}"
        ))
    })?;
    let tree = Tree::open(path.clone())?;
    let conn = crate::sites::data::Data::lifecycle(site)?;
    super::super::maintenance::verify_capture(site).await?;
    // Distinguish failure to observe the inventory from a known invalid
    // proposal. A selected exact receipt can still be acknowledged after
    // the latter, without authorizing a new effect or registration.
    let inventory = catalog::all().await?;
    let proposal = target(
        topology,
        site,
        &public,
        &management,
        preview.as_ref(),
        &inventory,
    );
    if let Some(retained) = conn.read(async |conn| operation(conn, &op).await).await? {
        return resume(
            site,
            &conn,
            &tree,
            &retained,
            TransferIntent {
                key: &key,
                expected: &expected,
                bindings: &bindings,
            },
            proposal,
        )
        .await;
    }
    // A prepared destination operation is not a source preparation. Its
    // selection/acknowledgement boundary must be reconciled by the same
    // reviewed request, never silently superseded by a new operation.
    let pending_destination = conn.read(async |conn| conn.query(
        "SELECT EXISTS(SELECT 1 FROM publication_operations WHERE state='prepared' AND delta ? 'replaced_routes')"
    ).scalar::<bool>().await).await?;
    if pending_destination == Some(true) {
        return Err(Error::msg(
            "A destination publication operation is prepared; retry its exact reviewed operation before starting another",
        ));
    }
    let admitted = proposal?;
    // An already selected source preparation is actual public state, not
    // an unselected draft. Confirm only that existing effect before the
    // operator's expected-generation comparison.
    conn.transaction(async |conn, tx| {
        let s = state(conn).await?;
        let actual = tree.active()?;
        if actual != optional_id(s.root_id)? {
            let id = tx
                .query("SELECT id::text FROM publication_operations WHERE state='prepared'")
                .scalar::<String>()
                .await?
                .ok_or_else(|| conflict("publication_generation_unknown"))?;
            let pending = operation(conn, &id)
                .await?
                .ok_or_else(|| conflict("publication_generation_unknown"))?;
            if s.active_generation != pending.expected_generation
                || actual.is_none()
                || actual != optional_id(pending.root_id.clone())?
            {
                return Err(conflict("publication_generation_unknown"));
            }
            tree.confirm_active(actual.expect("observed prepared root"))?;
            finish(tx, &pending).await?;
        }
        Ok(())
    })
    .await?;
    let work = crate::execution::acquire(site, "transfer").await;
    let (s,mut delta,artifacts) = conn.read(async |conn| {
    let s = state(conn).await?;
    if s.active_generation.as_deref() != Some(expected.as_str()) {
        return Err(Error::msg(
            "Active generation differs from the reviewed generation; inspect current state before regeneration",
        ));
    }
    let previous = active_binding(conn, &expected).await?;
    let prior = settings::value(conn, s.settings_revision.as_deref()).await?;
    let (theme_id, source) =
        themes::value_with_identity(conn, s.theme_revision.as_deref()).await?;
    let theme = ThemeChoice {
        theme_id,
        revision: s.theme_revision.clone(),
        digest: source.identity()?,
        profile: theme_profile::identity_for(topology, site, &source, &admitted.inventory)?,
        source: source.clone(),
    };
    let changes: Vec<Change> = conn.query(
        "SELECT p.content_id::text AS content_id,p.kind,p.active_revision::text AS revision_id,NULL::text AS route,to_char(p.first_published_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS published_at,to_char(p.first_published_on,'YYYY-MM-DD') AS published_on,p.archive_page AS previous_page,true AS dirty FROM publication_content p WHERE active_revision IS NOT NULL ORDER BY content_id"
    ).select_as().await?;
    let selection = PresentationSelection {
        publish_terms:false,
        revision: s.settings_revision.clone(),
        prior,
        refresh_renderer: true,
        refresh_assets: true,
        theme,
        previous_theme: source,
        expected_dependencies: admitted.identity.clone(),
    };
    // Fresh tree: no stale old-binding leaves can remain reachable.
    let (delta, artifacts, _) = plan(
        conn,
        site,
        &tree,
        None,
        changes,
        selection,
        Some(Reprojection {
            previous,
            binding: admitted.public.clone(),
            claims: admitted.claims,
        }),
    )
    .await?;
    Ok((s,delta,artifacts))
    }).await?;
    delta.transfer_target = Some(admitted.bindings);
    let (_lock, _readers, stage) = work
        .run(move || -> Result<_> { Ok((_lock, readers, tree.stage(None, artifacts)?)) })
        .await??;
    let generation = Uuid::new_v4().to_string();
    conn.transaction(async |conn, tx| {
        let current = state(conn).await?;
        if current.active_generation != s.active_generation
            || current.intent_version != s.intent_version
        {
            return Err(conflict("publication_review_changed"));
        }
        // Unselected source preparations cannot be applied by transfer.
        // Preserve their receipts, immutable roots and all pending intent.
        tx.query("UPDATE publication_operations SET state='stale' WHERE state='prepared'")
            .statement()
            .await?;
        persist(tx, &stage, &op, &key, &s, &generation, &delta).await
    })
    .await?;
    let retained = conn
        .read(async |conn| operation(conn, &op).await)
        .await?
        .ok_or_else(|| Error::msg("Missing prepared destination publication receipt"))?;
    let inventory = catalog::all().await?;
    let proposal = target(
        topology,
        site,
        &public,
        &management,
        preview.as_ref(),
        &inventory,
    );
    let tree = Tree::open(path)?;
    resume(
        site,
        &conn,
        &tree,
        &retained,
        TransferIntent {
            key: &key,
            expected: &expected,
            bindings: &bindings,
        },
        proposal,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_uses_segment_boundary_and_preserves_root_slash() {
        let from = Binding::parse("https://old.test/news").unwrap();
        let to = Binding::parse("https://new.test/archive").unwrap();
        assert_eq!(moved_path(&from, &to, "/news/").unwrap(), "/archive/");
        assert_eq!(
            moved_path(&from, &to, "/news/story").unwrap(),
            "/archive/story"
        );
        assert!(moved_path(&from, &to, "/newsletter/story").is_err());
        let root = Binding::parse("https://new.test").unwrap();
        assert_eq!(moved_path(&from, &root, "/news/").unwrap(), "/");
        assert_eq!(moved_path(&root, &to, "/story").unwrap(), "/archive/story");
    }
}
