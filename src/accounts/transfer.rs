// SPDX-License-Identifier: MPL-2.0
//! Protected independent-restore access preparation. No ordinary account
//! admission, existing local password reset or implicit Shared association.
use crate::{
    config::topology::{Scope, Topology, database_connection},
    lifecycle::OfflineMaintenance,
    sites::{catalog, ownership, private_root},
};
use laravel::{Error, Result, db};
use uuid::Uuid;

pub(super) async fn destination(site: Uuid) -> Result<db::Connection> {
    let config = laravel::config();
    if config.get::<OfflineMaintenance>().is_none() {
        return Err(Error::msg(
            "Use the protected offline destination access command",
        ));
    }
    let topology = config.section::<Topology>();
    if catalog::find(&site.to_string()).await?.is_some() {
        return Err(Error::msg(
            "Destination is already registered; use ordinary authorized account management",
        ));
    }
    ownership::verify_ready(topology, Scope::Site(site)).await?;
    if ownership::verified_restore(topology, site).await?.is_none() {
        return Err(Error::msg(
            "Access preparation requires a verified independent restore",
        ));
    }
    private_root::verify(topology, site)?;
    database_connection(Scope::Site(site))
}

/// Preserve the exact previous shared identity when a deliberate owning
/// operation changes custody. No password, new credential or grant is
/// copied, and the retained reference never participates in admission.
pub(super) async fn retain_link(
    tx: &mut db::Transaction<'_>,
    account: i64,
    reason: &str,
) -> Result<()> {
    db::query!(tx, "INSERT INTO account_shared_link_history(account_id,account_epoch,installation_id,credential_id,reason) SELECT id,epoch,shared_installation_id,shared_credential_id,{reason} FROM accounts WHERE id={account} AND shared_credential_id IS NOT NULL").statement().await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, db::FromRow)]
pub(crate) struct ReturningLink {
    pub account_id: i64,
    pub account_epoch: i64,
    pub installation_id: String,
    pub credential_id: String,
}

#[derive(serde::Serialize)]
pub(crate) struct ReturningReview {
    pub digest: String,
    pub links: Vec<ReturningLink>,
}

fn review(site: Uuid, links: Vec<ReturningLink>) -> Result<ReturningReview> {
    let installation = super::installation();
    let digest = crate::digest::bytes(&serde_json::to_vec(&(site, installation, &links))?);
    Ok(ReturningReview { digest, links })
}

pub(crate) async fn review_returning(site: Uuid) -> Result<ReturningReview> {
    let conn = destination(site).await?;
    let installation = super::installation().to_string();
    let links: Vec<ReturningLink> = db::query!(conn, "SELECT id AS account_id,epoch AS account_epoch,shared_installation_id::text AS installation_id,shared_credential_id::text AS credential_id FROM accounts WHERE shared_installation_id={installation}::uuid ORDER BY id").select_as().await?;
    review(site, links)
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct Reconciled {
    pub detached: usize,
    pub retained_match: bool,
}

pub(crate) async fn reconcile_returning(site: Uuid, expected: &str) -> Result<Reconciled> {
    let conn = destination(site).await?;
    let installation = super::installation().to_string();
    conn.transaction(async |tx| {
        super::lock_mutation(tx, Scope::Site(site)).await?;
        let links: Vec<ReturningLink> = db::query!(tx, "SELECT id AS account_id,epoch AS account_epoch,shared_installation_id::text AS installation_id,shared_credential_id::text AS credential_id FROM accounts WHERE shared_installation_id={installation}::uuid ORDER BY id").select_as().await?;
        let current = review(site, links)?;
        if current.links.is_empty() {
            let retained: Vec<ReturningLink> = db::query!(tx, "SELECT account_id,account_epoch,installation_id::text AS installation_id,credential_id::text AS credential_id FROM account_shared_link_history WHERE transfer_review={expected} AND reason='transfer_returning' ORDER BY account_id").select_as().await?;
            if !retained.is_empty() && review(site, retained.clone())?.digest == expected {
                return Ok(Reconciled { detached: retained.len(), retained_match: true });
            }
        }
        if current.digest != expected {
            return Err(Error::msg("Returning-link review changed; inspect the exact current destination before reconciliation"));
        }
        if current.links.is_empty() {
            return Ok(Reconciled { detached: 0, retained_match: false });
        }
        db::query!(tx, "INSERT INTO account_shared_link_history(account_id,account_epoch,installation_id,credential_id,reason,transfer_review) SELECT id,epoch,shared_installation_id,shared_credential_id,'transfer_returning',{expected} FROM accounts WHERE shared_installation_id={installation}::uuid").statement().await?;
        let changed = db::query!(tx, "UPDATE accounts SET shared_installation_id=NULL,shared_credential_id=NULL,epoch=epoch+1 WHERE shared_installation_id={installation}::uuid").update().await?;
        if changed != current.links.len() as u64 {
            return Err(Error::msg("Returning-link reconciliation changed unexpectedly"));
        }
        Ok(Reconciled { detached: current.links.len(), retained_match: false })
    }).await
}
