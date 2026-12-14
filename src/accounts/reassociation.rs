// SPDX-License-Identifier: MPL-2.0
//! Explicit changes of credential custody preserve the owning site account.
//! A local sign-in is retired only after current proof of both identities.
use super::{
    Accounts, Principal, account_by_id, conflict, connection, credentials, installation,
    lock_mutation, management, provider, validate_password_input,
};
use crate::config::topology::{Scope, parse_id};
use laravel::{
    Result,
    auth::Auth,
    db,
    hash::{self, Password},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReassociationOutcome {
    Associated,
    CurrentStateMatches,
}

/// Only advertise the optional association action when the installation
/// actually offers an enabled shared identity.
pub async fn association_available(actor: &Principal) -> Result<bool> {
    if !actor.is_local_site() {
        return Ok(false);
    }
    connection(Scope::Control)
        .await?
        .query("SELECT EXISTS (SELECT 1 FROM shared_credentials WHERE enabled)")
        .scalar::<bool>()
        .await
        .map(|v| v.unwrap_or(false))
}

/// Current authenticated site-local account, with explicit proof of both
/// credential owners. Does not create an account or copy either password.
pub async fn replace_local_with_shared(
    auth: &Auth<Principal>,
    local_password: &Password,
    shared_login: &str,
    shared_password: &Password,
) -> Result<()> {
    validate_password_input(local_password)?;
    validate_password_input(shared_password)?;
    let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    let Scope::Site(site) = actor.scope() else {
        return Err(laravel::abort(403));
    };
    let account_id = actor.account_id();
    let scope = actor.scope();
    let local_id = actor.credential_id()?.to_string();
    let initial = account_by_id(scope, account_id)
        .await?
        .ok_or_else(conflict)?;
    if initial.local_credential_id.as_deref() != Some(local_id.as_str())
        || actor.current().await?.is_none()
    {
        return Err(conflict());
    }
    if !auth.check_password(local_password).await? {
        return Err(laravel::abort(403));
    }
    let shared = credentials::shared_by_login(shared_login).await?;
    // Only the public native hashing API is available at this boundary.
    // Keep missing-identity proof failures generic and do native hash work
    // at the configured cost even when the credential cannot be resolved.
    let shared = match shared {
        Some(shared) => {
            if !hash::check(shared_password, &shared.password_hash).await {
                return Err(laravel::abort(403));
            }
            shared
        }
        None => {
            let _ = hash::make(shared_password).await?;
            return Err(laravel::abort(403));
        }
    };
    let shared_id = parse_id(&shared.id)?;
    let installation = installation().to_string();
    connection(scope).await?.transaction(async |tx| {
        lock_mutation(tx, scope).await?;
        // Recheck current authenticated account and both exact credential
        // snapshots after waiting for the site owner gate. Cross-owner
        // observations use the established admission semantics.
        if actor.current().await?.is_none() {
            return Err(conflict());
        }
        let retained = credentials::shared_by_id(shared_id).await?.filter(|c| c.enabled).ok_or_else(conflict)?;
        if retained.epoch != shared.epoch || retained.hash_revision != shared.hash_revision
            || retained.password_hash != shared.password_hash || retained.login != shared.login {
            return Err(conflict());
        }
        super::shared_sites::remember(site, shared_id).await?;
        let epoch = initial.epoch;
        let id = &shared.id;
        let changed = db::query!(tx, "UPDATE accounts SET local_credential_id=NULL, shared_installation_id={installation}::uuid, shared_credential_id={id}::uuid, epoch=epoch+1 WHERE id={account_id} AND enabled AND epoch={epoch} AND local_credential_id={local_id}::uuid AND NOT EXISTS (SELECT 1 FROM accounts WHERE shared_installation_id={installation}::uuid AND shared_credential_id={id}::uuid)").update().await?;
        if changed != 1 { return Err(conflict()); }
        // The confirmation replaces local sign-in. Remove the now-unowned
        // local password hash in the same transaction, never as a second
        // mutation. The site account ID, creation ID and grants are intact.
        if db::query!(tx, "DELETE FROM credentials WHERE id={local_id}::uuid").delete().await? != 1 {
            return Err(conflict());
        }
        Ok(())
    }).await?;
    crate::sessions::mark_association_committed();
    // After commit, only the newly resolved exact shared principal may
    // receive a regenerated native session. If acknowledgement is lost or
    // authority changed, ordinary shared sign-in reconciles the same account.
    let principal = provider::resolve(scope, account_id)
        .await?
        .ok_or_else(conflict)?;
    if !principal.matches_reassociation(shared_id, initial.epoch, &shared)? {
        return Err(conflict());
    }
    auth.login(&principal).await?;
    Accounts::confirm_current(auth, principal).await?;
    Ok(())
}

/// Administrative recovery of exactly the selected unlinked/transferred
/// site account. A local or currently associated credential is never
/// replaced by this operation, even when its owner is disabled.
pub async fn recover_shared(
    actor: &Principal,
    site: Uuid,
    account_id: i64,
    expected_epoch: i64,
    shared_id: Uuid,
) -> Result<ReassociationOutcome> {
    management::authorize(actor, Scope::Control).await?;
    let scope = Scope::Site(site);
    let own_installation = installation().to_string();
    let next_epoch = expected_epoch.checked_add(1).ok_or_else(conflict)?;
    connection(scope).await?.transaction(async |tx| {
        lock_mutation(tx, scope).await?;
        management::admit(actor, scope, Scope::Control).await?;
        let shared = credentials::shared_by_id(shared_id).await?.filter(|c| c.enabled).ok_or_else(|| laravel::abort(404))?;
        let account = account_by_id(scope, account_id).await?.ok_or_else(|| laravel::abort(404))?;
        if account.local_credential_id.is_some() { return Err(conflict()); }
        let own = account.shared_installation_id.as_deref() == Some(own_installation.as_str());
        if own && account.shared_credential_id.as_deref() == Some(shared.id.as_str())
            && account.epoch == next_epoch {
            return Ok(ReassociationOutcome::CurrentStateMatches);
        }
        if account.epoch != expected_epoch { return Err(conflict()); }
        if own && let Some(id) = account.shared_credential_id.as_deref()
            && credentials::shared_by_id(parse_id(id)?).await?.is_some() {
            return Err(conflict());
        }
        super::transfer::retain_link(tx, account_id, "explicit_recovery").await?;
        super::shared_sites::remember(site, shared_id).await?;
        let id = &shared.id;
        let changed = db::query!(tx, "UPDATE accounts SET shared_installation_id={own_installation}::uuid, shared_credential_id={id}::uuid, epoch=epoch+1 WHERE id={account_id} AND epoch={expected_epoch} AND local_credential_id IS NULL AND NOT EXISTS (SELECT 1 FROM accounts WHERE shared_installation_id={own_installation}::uuid AND shared_credential_id={id}::uuid)").update().await?;
        if changed != 1 { return Err(conflict()); }
        Ok(ReassociationOutcome::Associated)
    }).await
}
