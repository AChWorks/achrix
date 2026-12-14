// SPDX-License-Identifier: MPL-2.0
//! A Control-owned candidate locator, never an authorization directory.
use super::{Principal, connection, installation, lock_mutation, provider};
use crate::{
    config::topology::{Scope, Topology, database_connection, parse_id},
    sites::{
        binding::Binding,
        catalog,
        ingress::{self, Channel},
        ownership,
    },
};
use laravel::{Result, db};
use uuid::Uuid;

#[derive(serde::Serialize)]
pub struct Destination {
    pub id: String,
    pub address: String,
}

// Publish the candidate before the owning site write while holding its
// mutation gate. A failed site commit can leave only a harmless positive
// hint, never an undiscoverable committed membership from this operation.
pub(super) async fn remember(site: Uuid, credential: Uuid) -> Result<()> {
    let site = site.to_string();
    let credential = credential.to_string();
    db::query!(connection(Scope::Control).await?, "INSERT INTO shared_site_candidates(credential_id,site_id) SELECT id,{site}::uuid FROM shared_credentials WHERE id={credential}::uuid ON CONFLICT DO NOTHING").insert().await?;
    Ok(())
}

// Protected registration/reentry for retained site state, including
// inactive accounts. No normal catalog/startup read opens unrelated DBs.
pub(crate) async fn reconcile_registered_site(site: Uuid) -> Result<()> {
    let scope = Scope::Site(site);
    let config = laravel::config();
    ownership::verify_ready(config.section::<Topology>(), scope).await?;
    let conn = database_connection(scope)?;
    let install = installation().to_string();
    let site = site.to_string();
    conn.transaction(async |tx| {
        lock_mutation(tx, scope).await?;
        let ids: Vec<String> = db::query!(tx, "SELECT shared_credential_id::text FROM accounts WHERE shared_installation_id={install}::uuid").select_as().await?;
        let control = connection(Scope::Control).await?;
        // The current installation's existing credentials alone may become
        // hints. A transferred foreign reference is not a local identity.
        control.transaction(async |ct| {
            db::query!(ct, "INSERT INTO shared_site_candidates(credential_id,site_id) SELECT id,{site}::uuid FROM shared_credentials WHERE id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb)) ON CONFLICT DO NOTHING").insert().await?;
            db::query!(ct, "DELETE FROM shared_site_candidates WHERE site_id={site}::uuid AND credential_id NOT IN (SELECT id FROM shared_credentials WHERE id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb)))").delete().await?;
            Ok(())
        }).await
    }).await
}

pub(super) async fn address(site: Uuid) -> Result<Binding> {
    let scope = Scope::Site(site);
    let catalog = catalog::find(&site.to_string())
        .await?
        .filter(|s| s.enabled)
        .ok_or_else(|| laravel::abort(404))?;
    let binding = catalog.management_binding()?;
    let config = laravel::config();
    let resolved = ingress::resolve(
        config.section::<Topology>(),
        binding.origin(),
        binding.base_path(),
        Channel::Management,
    )
    .await?;
    if !resolved.is_some_and(|r| r.scope == scope && r.binding == binding) {
        return Err(laravel::abort(404));
    }
    Ok(binding)
}

pub async fn destinations(actor: &Principal) -> Result<Vec<Destination>> {
    let Scope::Site(source) = actor.scope() else {
        return Ok(Vec::new());
    };
    if !actor.is_shared_site() || actor.current().await?.is_none() {
        return Ok(Vec::new());
    }
    let credential = actor.credential_id()?.to_string();
    let source = source.to_string();
    let ids: Vec<String> = db::query!(connection(Scope::Control).await?, "SELECT h.site_id::text FROM shared_site_candidates h JOIN sites s ON s.id=h.site_id WHERE h.credential_id={credential}::uuid AND h.site_id<>{source}::uuid AND s.enabled ORDER BY s.management_origin,s.management_base_path,s.id").select_as().await?;
    let mut result = Vec::new();
    for id in ids {
        let site = parse_id(&id)?;
        // Only previously located candidate owners are opened. A disabled,
        // unavailable, stale or inaccessible site never becomes an address
        // or an authorization. Other available destinations still work.
        if let Ok(Some(target)) = provider::shared_principal(site, actor.credential_id()?).await
            && actor.same_shared_credential(&target)
            && let Ok(binding) = address(site).await
        {
            result.push(Destination {
                id,
                address: binding.address(),
            });
        }
    }
    Ok(result)
}
