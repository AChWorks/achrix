// SPDX-License-Identifier: MPL-2.0
//! Same-installation placement relocation. One durable Control intent and
//! selected-site lease cover both independent components; the native DB
//! fence and site capture projection/staging remain their owning mechanisms.
use super::{IDENTITY_SQL, Postgres, projection, restore};
use crate::{
    config::topology::{DatabaseTarget, PoolPlacement, Scope, Topology, parse_id},
    digest,
    lifecycle::{ScopedMaintenance, site_lease},
    media::placement as media,
    sites::{catalog, ownership, private_root, runtime},
};
use laravel::{Error, Result, db, task};
use serde::Serialize;
use std::sync::Arc;
use uuid::Uuid;

const INTENT_COLUMNS: &str = "operation_id::text AS operation, site_id::text AS site, source_pool_id::text AS source_pool, source_instance_id::text AS source_instance, source_epoch, target_pool_id::text AS target_pool, target_instance_id::text AS target_instance, target_epoch, source_media_pool_id::text AS source_media_pool, source_media_instance_id::text AS source_media_instance, source_media_epoch, target_media_pool_id::text AS target_media_pool, target_media_instance_id::text AS target_media_instance, target_media_epoch, review_digest, committed";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, db::FromRow)]
struct Intent {
    operation: String,
    site: String,
    source_pool: String,
    source_instance: String,
    source_epoch: i64,
    target_pool: String,
    target_instance: String,
    target_epoch: i64,
    source_media_pool: Option<String>,
    source_media_instance: Option<String>,
    source_media_epoch: Option<i64>,
    target_media_pool: Option<String>,
    target_media_instance: Option<String>,
    target_media_epoch: Option<i64>,
    review_digest: String,
    committed: bool,
}

impl Intent {
    fn data_changes(&self) -> bool {
        self.source_pool != self.target_pool
    }

    fn request(
        &self,
        site: Uuid,
        target: Option<Uuid>,
        target_media: Option<Option<Uuid>>,
        operation: Uuid,
    ) -> Result<()> {
        if self.site != site.to_string()
            || self.data_changes().then_some(self.target_pool.clone())
                != target.map(|p| p.to_string())
            || self
                .source_media_epoch
                .is_some()
                .then_some(self.target_media_pool.clone())
                != target_media.map(|p| p.map(|p| p.to_string()))
            || self.operation != operation.to_string()
        {
            return Err(Error::msg(
                "Data move differs from retained exact operation",
            ));
        }
        Ok(())
    }

    fn source(&self, placement: &catalog::DataPlacement) -> Result<()> {
        if placement.pool_id()?.to_string() != self.source_pool
            || placement.epoch != self.source_epoch
            || placement.instance != self.source_instance
        {
            return Err(Error::msg(
                "Effective source placement changed; retain existing move state",
            ));
        }
        Ok(())
    }

    fn view(&self, retained: bool, imported: bool) -> serde_json::Value {
        serde_json::json!({
            "move": self,
            "review_digest": self.review_digest,
            "phase": if self.committed { "committed" } else if imported { "target_imported" } else if retained { "pending" } else { "planned" },
            "effects": "Move only selected placement components; preserve other roots, Control identity and retained sources. No source retirement."
        })
    }
}

async fn intent_on(control: &db::Connection, operation: Uuid) -> Result<Option<Intent>> {
    control
        .query(db::AssertSqlSafe(format!(
            "SELECT {INTENT_COLUMNS} FROM public.site_placement_moves WHERE operation_id=$1::uuid"
        )))
        .bind(operation.to_string())
        .select_one_as()
        .await
}

async fn pending_on(control: &db::Connection, site: Uuid) -> Result<Option<Intent>> {
    control.query(db::AssertSqlSafe(format!(
        "SELECT {INTENT_COLUMNS} FROM public.site_placement_moves WHERE site_id=$1::uuid AND NOT committed"
    ))).bind(site.to_string()).select_one_as().await
}

#[derive(Clone, Debug, Eq, PartialEq, db::FromRow)]
struct Enrollment {
    epoch: i64,
    fenced: Option<String>,
    imported: Option<String>,
}

async fn enrollment(connection: &db::Connection, site: Uuid) -> Result<Option<Enrollment>> {
    let site = site.to_string();
    db::query!(connection,
        "SELECT placement_epoch AS epoch, fenced_by_move::text AS fenced, imported_by_move::text AS imported FROM public.site_enrollments WHERE site_id={site}::uuid")
        .select_one_as().await
}

async fn pool_claim(
    control: &db::Connection,
    topology: &Topology,
    owner: &db::Connection,
    pool: Uuid,
) -> Result<catalog::PoolClaim> {
    ownership::require_owned_role(owner).await?;
    if !ownership::inspect_physical(owner, topology, DatabaseTarget::SitePool(pool), false)
        .await?
        .ready()
    {
        return Err(Error::msg(
            "Data move requires the selected physical pool's native migration to complete first",
        ));
    }
    let physical = ownership::physical_pool_claim(owner, topology, pool).await?;
    if let Some(retained) = catalog::pool_claim_on(control, pool).await?
        && retained != physical
    {
        return Err(Error::msg(
            "Physical pool ownership instance differs from retained Control claim",
        ));
    }
    runtime::verify_pool_profile(topology, pool, owner).await?;
    Ok(physical)
}

async fn target_imported(
    topology: &Topology,
    connection: &db::Connection,
    site: Uuid,
    target: Uuid,
    intent: &Intent,
    source_receipt: Option<&ownership::RestoreReceipt>,
    retained: bool,
) -> Result<bool> {
    let key = site.to_string();
    if topology.pool_placement(target)? == PoolPlacement::Dedicated
        && db::query!(
            connection,
            "SELECT EXISTS(SELECT 1 FROM public.site_enrollments WHERE site_id<>{key}::uuid)"
        )
        .scalar::<bool>()
        .await?
            == Some(true)
    {
        return Err(Error::msg(
            "Dedicated move target retains another site enrollment",
        ));
    }
    match enrollment(connection, site).await? {
        None => Ok(false),
        Some(row)
            if retained
                && row.epoch == intent.target_epoch
                && row.fenced.is_none()
                && row.imported.as_deref() == Some(&intent.operation)
                && ownership::restore_receipt(connection, site).await?.as_ref()
                    == source_receipt =>
        {
            Ok(true)
        }
        Some(_) => Err(Error::msg(
            "Move target retains an unrelated or previously fenced site enrollment; no data will be overwritten",
        )),
    }
}

struct Active {
    source: db::Connection,
    target: db::Connection,
    target_claim: catalog::PoolClaim,
    source_receipt: Option<ownership::RestoreReceipt>,
    relations: Vec<projection::Relation>,
    media: Option<media::MovePlan>,
    imported: bool,
}

struct Plan {
    intent: Intent,
    retained: bool,
    active: Option<Active>,
}

impl Plan {
    fn view(&self) -> serde_json::Value {
        self.intent.view(
            self.retained,
            self.active.as_ref().is_some_and(|a| a.imported),
        )
    }
}

/// Read-only review of the actual selected source and ready destination.
/// A committed exact operation is historical acknowledgement, not a
/// promise that later ordinary writes leave its former snapshot unchanged.
async fn review(
    site: Uuid,
    target: Option<Uuid>,
    target_media: Option<Option<Uuid>>,
    operation: Uuid,
) -> Result<Plan> {
    if target.is_none() && target_media.is_none() {
        return Err(Error::msg(
            "Select at least one placement component to move",
        ));
    }
    let config = laravel::config();
    let topology = config.section::<Topology>();
    let control = db::connection("control")?;
    let retained = intent_on(&control, operation).await?;
    if let Some(intent) = &retained {
        intent.request(site, target, target_media, operation)?;
        if intent.committed {
            return Ok(Plan {
                intent: intent.clone(),
                retained: true,
                active: None,
            });
        }
    }
    if let Some(pending) = pending_on(&control, site).await?
        && retained.as_ref() != Some(&pending)
    {
        return Err(Error::msg(
            "Another site data move is pending; resume its exact operation",
        ));
    }
    let placement = catalog::move_placement_on(&control, topology, site).await?;
    let source = placement.pool_id()?;
    if target == Some(source) {
        return Err(Error::msg(
            "Data move target is already the effective placement; omit an unchanged component",
        ));
    }
    let data_changes = target.is_some();
    let target = target.unwrap_or(source);
    let media = match target_media {
        Some(pool) => {
            Some(media::review_move(topology, site, pool, operation, retained.is_some()).await?)
        }
        None => None,
    };
    catalog::verify_pool_available(&control, topology, target, site).await?;
    let source_connection = topology.target_connection(DatabaseTarget::SitePool(source))?;
    let target_connection = topology.target_connection(DatabaseTarget::SitePool(target))?;
    let source_claim = pool_claim(&control, topology, &source_connection, source).await?;
    let target_claim = pool_claim(&control, topology, &target_connection, target).await?;
    if source_claim.instance != placement.instance
        || (data_changes && source_claim.instance == target_claim.instance)
    {
        return Err(Error::msg(
            "Selected source or target physical ownership differs",
        ));
    }
    let source_row = enrollment(&source_connection, site)
        .await?
        .ok_or_else(|| Error::msg("Missing source site enrollment"))?;
    if source_row.epoch != placement.epoch
        || source_row
            .fenced
            .as_deref()
            .is_some_and(|op| !data_changes || retained.as_ref().is_none_or(|m| m.operation != op))
    {
        return Err(Error::msg(
            "Source enrollment epoch or fence differs from selected move",
        ));
    }
    let source_receipt = ownership::restore_receipt(&source_connection, site).await?;
    if source_receipt
        .as_ref()
        .is_some_and(|receipt| !receipt.verified)
    {
        return Err(Error::msg("Source has an unverified independent restore"));
    }
    let relations = projection::inspect(&source_connection).await?;
    if data_changes && projection::inspect(&target_connection).await? != relations {
        return Err(Error::msg(
            "Destination portable schema differs from selected source",
        ));
    }
    private_root::verify(topology, site)?;
    let private = topology.private_root(site, &config.app.public_path(""))?;
    let publication = private_root::verify_publication(topology, site)?;
    let target_epoch = placement
        .epoch
        .checked_add(i64::from(data_changes))
        .ok_or_else(|| Error::msg("Placement epoch exceeds addressable history"))?;
    let mut intent = Intent {
        operation: operation.to_string(),
        site: site.to_string(),
        source_pool: source.to_string(),
        source_instance: source_claim.instance.clone(),
        source_epoch: placement.epoch,
        target_pool: target.to_string(),
        target_instance: target_claim.instance.clone(),
        target_epoch,
        source_media_pool: media
            .as_ref()
            .and_then(|m| m.source.pool.map(|p| p.to_string())),
        source_media_instance: media.as_ref().and_then(|m| m.source_instance.clone()),
        source_media_epoch: media.as_ref().map(|m| m.source_epoch),
        target_media_pool: media
            .as_ref()
            .and_then(|m| m.target.pool.map(|p| p.to_string())),
        target_media_instance: media.as_ref().and_then(|m| m.target_instance.clone()),
        target_media_epoch: media.as_ref().map(|m| m.target_epoch),
        review_digest: String::new(),
        committed: false,
    };
    // Bind actual physical identities, exact operation, native schema and
    // retained owned root locations, not arbitrary unrelated config edits.
    intent.review_digest = digest::bytes(&serde_json::to_vec(&(
        topology.identity(Scope::Control),
        &intent,
        &source_claim.placement,
        &target_claim.placement,
        ownership::physical_identity(&source_connection).await?,
        ownership::physical_identity(&target_connection).await?,
        &relations,
        private,
        publication,
        &media,
    ))?);
    if let Some(retained) = &retained
        && retained != &intent
    {
        return Err(Error::msg(
            "Retained data move source, target or review changed; inspect the exact retained operation",
        ));
    }
    let imported = data_changes
        && target_imported(
            topology,
            &target_connection,
            site,
            target,
            &intent,
            source_receipt.as_ref(),
            retained.is_some(),
        )
        .await?;
    if imported && source_row.fenced.as_deref() != Some(&intent.operation) {
        return Err(Error::msg(
            "Imported move target has no exact durable source fence",
        ));
    }
    Ok(Plan {
        intent,
        retained: retained.is_some(),
        active: Some(Active {
            source: source_connection,
            target: target_connection,
            target_claim,
            source_receipt,
            relations,
            media,
            imported,
        }),
    })
}

pub(crate) async fn review_move(
    site: Uuid,
    target: Option<Uuid>,
    target_media: Option<Option<Uuid>>,
    operation: Uuid,
) -> Result<serde_json::Value> {
    Ok(review(site, target, target_media, operation).await?.view())
}

/// Record exact intent under the existing Control owner gate. Do not hold
/// that gate while waiting for a physical enrollment or copying data.
async fn begin(
    topology: &Topology,
    intent: &Intent,
    target_claim: &catalog::PoolClaim,
    media_plan: Option<&media::MovePlan>,
) -> Result<()> {
    let control = db::connection("control")?;
    let site = parse_id(&intent.site)?;
    let target = parse_id(&intent.target_pool)?;
    let operation = parse_id(&intent.operation)?;
    control.transaction(async |tx| {
        tx.query("SELECT singleton FROM public.achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        if let Some(current) = intent_on(&control, operation).await? {
            if &current == intent { return Ok(()); }
            return Err(Error::msg("Retained exact move intent changed"));
        }
        if pending_on(&control, site).await?.is_some() {
            return Err(Error::msg("Another site data move is pending"));
        }
        intent.source(&catalog::move_placement_on(&control, topology, site).await?)?;
        catalog::verify_pool_available(&control, topology, target, site).await?;
        catalog::claim_pool_on(&control, target, target_claim).await?;
        if let Some(plan) = media_plan { media::reserve_move(tx, &control, topology, site, plan).await?; }
        let Intent { operation, site, source_pool, source_instance, source_epoch, target_pool,
            target_instance, target_epoch, source_media_pool, source_media_instance, source_media_epoch, target_media_pool, target_media_instance, target_media_epoch, review_digest, .. } = intent;
        db::query!(tx, "INSERT INTO public.site_placement_moves(operation_id,site_id,source_pool_id,source_instance_id,source_epoch,target_pool_id,target_instance_id,target_epoch,source_media_pool_id,source_media_instance_id,source_media_epoch,target_media_pool_id,target_media_instance_id,target_media_epoch,review_digest) VALUES ({operation}::uuid,{site}::uuid,{source_pool}::uuid,{source_instance}::uuid,{source_epoch},{target_pool}::uuid,{target_instance}::uuid,{target_epoch},{source_media_pool}::uuid,{source_media_instance}::uuid,{source_media_epoch},{target_media_pool}::uuid,{target_media_instance}::uuid,{target_media_epoch},{review_digest})").statement().await?;
        Ok(())
    }).await
}

/// A physical fence remains after process death. The retained source is
/// never made writable again as compensation for an uncertain target.
async fn fence(topology: &Topology, intent: &Intent, source: &db::Connection) -> Result<()> {
    let site = &intent.site;
    let operation = &intent.operation;
    let epoch = intent.source_epoch;
    source.transaction(async |tx| {
        let claim = ownership::physical_pool_claim(source, topology, parse_id(&intent.source_pool)?).await?;
        if claim.instance != intent.source_instance {
            return Err(Error::msg("Source physical pool changed before fence"));
        }
        let row: Enrollment = db::query!(tx,
            "SELECT placement_epoch AS epoch, fenced_by_move::text AS fenced, imported_by_move::text AS imported FROM public.site_enrollments WHERE site_id={site}::uuid FOR UPDATE")
            .select_one_as().await?.ok_or_else(|| Error::msg("Source enrollment disappeared before fence"))?;
        if row.epoch != epoch || row.fenced.as_deref().is_some_and(|op| op != operation) {
            return Err(Error::msg("Source enrollment changed before fence"));
        }
        if row.fenced.is_none() {
            let marked = db::query!(tx, "UPDATE public.site_enrollments SET fenced_by_move={operation}::uuid WHERE site_id={site}::uuid AND placement_epoch={epoch} AND fenced_by_move IS NULL RETURNING fenced_by_move::text")
                .scalar::<String>().await?;
            if marked.as_deref() != Some(operation) {
                return Err(Error::msg("Source data move fence was not confirmed"));
            }
        }
        Ok(())
    }).await
}

async fn complete(
    topology: &Topology,
    intent: &Intent,
    target_claim: &catalog::PoolClaim,
    media_plan: Option<&media::MovePlan>,
) -> Result<Intent> {
    let control = db::connection("control")?;
    let site = parse_id(&intent.site)?;
    let target = parse_id(&intent.target_pool)?;
    let operation = parse_id(&intent.operation)?;
    control.transaction(async |tx| {
        tx.query("SELECT singleton FROM public.achrix_ownership WHERE singleton FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(|| Error::msg("Missing Control ownership"))?;
        let retained = intent_on(&control, operation).await?
            .ok_or_else(|| Error::msg("Retained move intent missing"))?;
        if retained.committed {
            let mut committed = intent.clone(); committed.committed = true;
            if retained == committed { return Ok(retained); }
        }
        if &retained != intent { return Err(Error::msg("Retained move intent changed before cutover")); }
        intent.source(&catalog::move_placement_on(&control, topology, site).await?)?;
        catalog::verify_pool_available(&control, topology, target, site).await?;
        catalog::verify_retained_pool_on(&control, target, target_claim).await?;
        if let Some(plan) = media_plan { media::commit_move(tx, site, plan).await?; }
        let Intent { site, source_pool, source_epoch, target_pool, target_epoch, operation, .. } = intent;
        if intent.data_changes() && db::query!(tx, "UPDATE public.sites SET data_pool_id={target_pool}::uuid,data_epoch={target_epoch} WHERE id={site}::uuid AND data_pool_id={source_pool}::uuid AND data_epoch={source_epoch} RETURNING data_epoch").scalar::<i64>().await? != Some(*target_epoch) {
            return Err(Error::msg("Effective source assignment changed before cutover"));
        }
        if db::query!(tx, "UPDATE public.site_placement_moves SET committed=true WHERE operation_id={operation}::uuid AND NOT committed RETURNING committed").scalar::<bool>().await? != Some(true) {
            return Err(Error::msg("Data move commit acknowledgement missing"));
        }
        let mut committed = intent.clone();
        committed.committed = true;
        Ok(committed)
    }).await
}

async fn execute(
    site: Uuid,
    target: Option<Uuid>,
    target_media: Option<Option<Uuid>>,
    operation: Uuid,
    expected: &str,
    lease: Arc<std::fs::File>,
) -> Result<serde_json::Value> {
    let plan = review(site, target, target_media, operation).await?;
    if plan.intent.review_digest != expected {
        return Err(Error::msg(
            "Data move review changed; review the exact source and target",
        ));
    }
    if plan.intent.committed {
        return Ok(plan.view());
    }
    let intent = plan.intent;
    let active = plan.active.expect("uncommitted move has actual targets");
    let config = laravel::config();
    let topology = config.section::<Topology>();
    // Verify the exact data/file relationship before recording a new
    // intent. A retry already owns a persistent admission fence.
    if !plan.retained {
        crate::media::maintenance::verify_capture(site).await?;
        crate::themes::store::verify_capture(site).await?;
        crate::publication::maintenance::verify_capture(site).await?;
    }
    begin(
        topology,
        &intent,
        &active.target_claim,
        active.media.as_ref(),
    )
    .await?;
    let requested_data = target;
    let target = parse_id(&intent.target_pool)?;
    if intent.data_changes() {
        fence(topology, &intent, &active.source).await?;

        let source_pool = parse_id(&intent.source_pool)?;
        let source_pg = Postgres::for_capture(topology.data_pool_url(source_pool)?, site)?;
        let target_pg = Postgres::for_capture(topology.data_pool_url(target)?, site)?;
        let identity_sql = format!("{IDENTITY_SQL} AND site_id='{site}'::uuid");
        let source_identity = active
            .source
            .query(db::AssertSqlSafe(identity_sql.clone()))
            .scalar::<String>()
            .await?
            .ok_or_else(|| Error::msg("Cannot observe fenced source identity"))?;
        let target_identity = active
            .target
            .query(restore::TARGET_SQL)
            .scalar::<String>()
            .await?
            .ok_or_else(|| Error::msg("Cannot observe staged target identity"))?;
        let physical = restore::RestoreTarget {
            installation: topology.identity(Scope::Control),
            pool: target,
            site,
            instance: parse_id(&intent.target_instance)?,
            placement: topology.pool_placement(target)?,
        };
        let relations = active.relations.clone();
        let receipt = active.source_receipt.clone();
        let imported = active.imported;
        let epoch = intent.target_epoch;
        let archive_lease = lease.clone();
        task::spawn_blocking(move || -> Result<()> {
            let _lease = archive_lease;
            source_pg.verify_query(&identity_sql, &source_identity)?;
            target_pg.verify_query(restore::TARGET_SQL, &target_identity)?;
            let source_digest = projection::fingerprint(&source_pg, &relations)?;
            if !imported {
                let archive = tempfile::NamedTempFile::new()?;
                let mut command = source_pg.command("pg_dump");
                projection::dump_arguments(&mut command, &relations);
                command.arg("--file").arg(archive.path());
                restore::checked(&source_pg, command, "site data move projection")?;
                let sql = projection::restore_sql(archive.path(), &relations)?;
                restore::apply_database(
                    &target_pg,
                    sql.path(),
                    &target_identity,
                    restore::ImportEnrollment {
                        epoch,
                        operation: Some(operation),
                        restore: receipt.as_ref(),
                    },
                    physical,
                )?;
            }
            let target_digest = projection::fingerprint(&target_pg, &relations)?;
            if target_digest != source_digest {
                return Err(Error::msg(
                    "Move target portable data differs from fenced source; no assignment changed",
                ));
            }
            Ok(())
        })
        .await??;
        // The durable pending gate keeps the staged target and old source
        // unwritable even when the copying invocation was interrupted.
        let row = enrollment(&active.source, site)
            .await?
            .ok_or_else(|| Error::msg("Missing retained source fence"))?;
        if row.epoch != intent.source_epoch || row.fenced.as_deref() != Some(&intent.operation) {
            return Err(Error::msg("Retained source fence changed before cutover"));
        }
        if pool_claim(
            &db::connection("control")?,
            topology,
            &active.source,
            source_pool,
        )
        .await?
        .instance
            != intent.source_instance
            || pool_claim(
                &db::connection("control")?,
                topology,
                &active.target,
                target,
            )
            .await?
                != active.target_claim
            || !target_imported(
                topology,
                &active.target,
                site,
                target,
                &intent,
                active.source_receipt.as_ref(),
                true,
            )
            .await?
        {
            return Err(Error::msg(
                "Exact verified destination changed before cutover",
            ));
        }
    }
    if let Some(media_plan) = &active.media {
        // Verify authoritative Media rows again on every retry, including
        // after a durable pending/fenced source and before copying bytes.
        crate::media::maintenance::verify_relocation(
            &active.source,
            site,
            vec![media_plan.source.root.clone()],
            lease.clone(),
        )
        .await?;
        media::prepare_move_namespace(topology, site, media_plan)?;
        let staged_plan = media_plan.clone();
        let media_lease = lease.clone();
        task::spawn_blocking(move || {
            let _lease = media_lease;
            restore::relocate_media(site, &staged_plan)
        })
        .await??;
        crate::media::maintenance::verify_relocation(
            &active.source,
            site,
            vec![
                media_plan.source.root.clone(),
                media_plan.target.root.clone(),
            ],
            lease.clone(),
        )
        .await?;
    }
    // Reobserve exact pending authority and reviewed physical roots after
    // both selected components are durable. No partial assignment commit.
    let verified = review(site, requested_data, target_media, operation).await?;
    if verified.intent != intent
        || verified
            .active
            .as_ref()
            .is_none_or(|v| v.media != active.media || (intent.data_changes() && !v.imported))
    {
        return Err(Error::msg("Exact placement changed before cutover"));
    }
    let result = complete(
        topology,
        &intent,
        &active.target_claim,
        active.media.as_ref(),
    )
    .await?;
    drop(lease);
    Ok(result.view(true, true))
}

/// Protected CLI only. The site lease drains real local operations, while
/// Control and the native enrollment retain interruption-safe authority.
pub(crate) async fn move_site_placement(
    site: Uuid,
    target: Option<Uuid>,
    target_media: Option<Option<Uuid>>,
    operation: Uuid,
    expected: &str,
) -> Result<serde_json::Value> {
    if laravel::config().get::<ScopedMaintenance>().is_none() {
        return Err(Error::msg(
            "Run data move directly through the protected host command",
        ));
    }
    let lease = site_lease(site, true)?;
    let expected = expected.to_owned();
    task::spawn(
        async move { execute(site, target, target_media, operation, &expected, lease).await },
    )
    .await?
}
