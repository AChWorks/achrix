// SPDX-License-Identifier: MPL-2.0
use super::{
    Account, Grants, Principal, conflict, connection, credentials, installation, lock_mutation,
    validate_new_password,
};
use crate::config::topology::{Scope, parse_id};
use laravel::{
    Result, db,
    hash::{self, Password, PasswordHash},
};
use uuid::Uuid;

pub struct CreateAccount<'a> {
    // Stable caller-generated creation identity. Retained state is never
    // overwritten to make a retry appear successful.
    pub creation_id: Uuid,
    pub login: &'a str,
    pub password: &'a Password,
    pub grants: Grants,
}

fn valid_id(id: Uuid) -> Result<String> {
    Ok(parse_id(&id.to_string())?.to_string())
}

/// A retained match is an observation of current state, not proof of the
/// original request's intent or of its original acknowledgement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreationOutcome<T> {
    Created(T),
    CurrentStateMatches(T),
}

pub(crate) async fn authorize(actor: &Principal, target: Scope) -> Result<()> {
    if (actor.scope() != Scope::Control && actor.scope() != target)
        || !actor.administrator_current().await?
    {
        return Err(laravel::abort(403));
    }
    Ok(())
}

// Called only after acquiring the target database's mutation gate and
// preparing expensive input. Same-owner queries join the transaction.
// Cross-owner authority is observed from committed state; an operation
// already admitted may finish, but subsequent admissions check again.
async fn admit(actor: &Principal, target: Scope, authority: Scope) -> Result<()> {
    if let Scope::Site(id) = target
        && !crate::sites::catalog::find(&id.to_string())
            .await?
            .is_some_and(|s| s.enabled)
    {
        return Err(laravel::abort(404));
    }
    authorize(actor, authority).await
}

// The snapshot is taken under the owner gate. Expensive verification runs
// after releasing it. Never claim the retained match is original intent.
async fn reconcile_password<T>(
    identity: T,
    retained: Option<PasswordHash>,
    supplied: &Password,
) -> Result<CreationOutcome<T>> {
    match retained {
        None => Ok(CreationOutcome::Created(identity)),
        Some(hash) if hash::check(supplied, &hash).await => {
            Ok(CreationOutcome::CurrentStateMatches(identity))
        }
        Some(_) => Err(conflict()),
    }
}

async fn created_account(tx: &mut db::Transaction<'_>, key: &str) -> Result<Option<Account>> {
    db::query!(tx, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit FROM accounts WHERE creation_id={key}::uuid").select_one_as().await
}

/// Initial setup primitive for the protected host lifecycle caller only.
/// Not a public signup, password reset, or alternative privileged login.
/// A scope's durable identity is the stable creation key of its initial
/// administrator. Retrying never replaces existing account/credential state.
pub(crate) async fn bootstrap_initial(
    target: Scope,
    login: &str,
    password: &Password,
) -> Result<CreationOutcome<i64>> {
    let config = laravel::config();
    let topology = config.section::<crate::config::topology::Topology>();
    if let Scope::Site(id) = target {
        crate::sites::private_root::verify(topology, id)?;
    }
    create_local_inner(
        target,
        CreateAccount {
            creation_id: topology.identity(target),
            login,
            password,
            grants: Grants::ADMINISTRATOR,
        },
        None,
    )
    .await
}

pub async fn create_local(
    actor: &Principal,
    target: Scope,
    creation: CreateAccount<'_>,
) -> Result<CreationOutcome<i64>> {
    authorize(actor, target).await?;
    create_local_inner(target, creation, Some(actor)).await
}

async fn create_local_inner(
    target: Scope,
    creation: CreateAccount<'_>,
    actor: Option<&Principal>,
) -> Result<CreationOutcome<i64>> {
    validate_new_password(creation.password)?;
    let key = valid_id(creation.creation_id)?;
    let login = creation.login;
    if login.is_empty() {
        return Err(laravel::abort(422));
    }
    let grants = creation.grants;
    let administrator = grants.administrator;
    let content_read = grants.content_read;
    let draft_edit = grants.draft_edit;
    let password_hash = hash::make(creation.password).await?;
    let (identity, retained) = connection(target).await?.transaction(async |tx| {
        lock_mutation(tx).await?;
        if let Some(actor) = actor {
            admit(actor, target, target).await?;
        }
        if let Some(account) = created_account(tx, &key).await? {
            let existing: Option<credentials::Credential> = db::query!(tx, "SELECT id::text AS id, login, password_hash, hash_revision, enabled, epoch FROM credentials WHERE id={key}::uuid").select_one_as().await?;
            if account.creation_id == key
                && account.local_credential_id.as_deref() == Some(key.as_str())
                && account.enabled && account.grants() == grants
                && let Some(credential) = existing
                && credential.enabled && credential.login == login {
                return Ok((account.id, Some(credential.password_hash)));
            }
            // A retained but different account is never overwritten or
            // mistaken for a new setup. The caller must reconcile its state.
            return Err(conflict());
        }
        if actor.is_none() && tx.query("SELECT EXISTS(SELECT 1 FROM accounts)").scalar::<bool>().await? == Some(true) {
            return Err(conflict());
        }
        // Neither a matching username nor an existing credential UUID
        // establishes the requested creation's identity.
        let inserted = db::query!(tx, "INSERT INTO credentials(id, login, password_hash) VALUES({key}::uuid, {login}, {password_hash}) ON CONFLICT DO NOTHING RETURNING id::text AS id").select_one().await?;
        if inserted.is_none() { return Err(conflict()); }
        let account: Option<i64> = db::query!(tx, "INSERT INTO accounts(creation_id, local_credential_id, administrator, content_read, draft_edit) VALUES({key}::uuid, {key}::uuid, {administrator}, {content_read}, {draft_edit}) RETURNING id").scalar().await?;
        let identity = account.ok_or_else(|| laravel::Error::msg("Account creation did not return an identity"))?;
        Ok((identity, None))
    }).await?;
    reconcile_password(identity, retained, creation.password).await
}

/// Installation-owned credential; does not create a Control account or
/// imply membership in any site.
pub async fn create_shared_identity(
    actor: &Principal,
    id: Uuid,
    login: &str,
    password: &Password,
) -> Result<CreationOutcome<Uuid>> {
    authorize(actor, Scope::Control).await?;
    validate_new_password(password)?;
    if login.is_empty() {
        return Err(laravel::abort(422));
    }
    let key = valid_id(id)?;
    let password_hash = hash::make(password).await?;
    let retained = connection(Scope::Control).await?.transaction(async |tx| {
        lock_mutation(tx).await?;
        admit(actor, Scope::Control, Scope::Control).await?;
        let id = &key;
        let inserted = db::query!(tx, "INSERT INTO credentials(id, login, password_hash) VALUES({id}::uuid, {login}, {password_hash}) ON CONFLICT DO NOTHING RETURNING id::text AS id").select_one().await?;
        if inserted.is_some() { return Ok(None); }
        let existing: Option<credentials::Credential> = db::query!(tx, "SELECT id::text AS id, login, password_hash, hash_revision, enabled, epoch FROM credentials WHERE id={id}::uuid").select_one_as().await?;
        // Do not adopt an existing Control account as a newly created
        // shared identity even if the caller knows its current password.
        let attached = db::query!(tx, "SELECT EXISTS(SELECT 1 FROM accounts WHERE local_credential_id={id}::uuid)").scalar::<bool>().await? == Some(true);
        if !attached && let Some(existing) = existing
            && existing.enabled && existing.login == login {
            return Ok(Some(existing.password_hash));
        }
        Err(conflict())
    }).await?;
    reconcile_password(id, retained, password).await
}

/// The accepted Control-selected-site creation path. Existing local or
/// transferred accounts are not converted or reassociated by this operation.
pub async fn create_linked(
    actor: &Principal,
    site: Uuid,
    creation_id: Uuid,
    shared_id: Uuid,
    grants: Grants,
) -> Result<CreationOutcome<i64>> {
    authorize(actor, Scope::Control).await?;
    let target = Scope::Site(site);
    let credential_id = shared_id;
    let installation = installation().to_string();
    let key = valid_id(creation_id)?;
    let administrator = grants.administrator;
    let content_read = grants.content_read;
    let draft_edit = grants.draft_edit;
    connection(target).await?.transaction(async |tx| {
        lock_mutation(tx).await?;
        admit(actor, target, Scope::Control).await?;
        // Read the required credential after all target admission waits.
        // A later disablement prevents use of the linked account; it
        // cannot retroactively undo an already admitted creation.
        let shared = credentials::by_id(Scope::Control, credential_id)
            .await?.filter(|c| c.enabled).ok_or_else(|| laravel::abort(404))?;
        let shared_id = shared.id;
        if let Some(account) = created_account(tx, &key).await? {
            if account.enabled && account.grants() == grants
                && account.local_credential_id.is_none()
                && account.shared_installation_id.as_deref() == Some(installation.as_str())
                && account.shared_credential_id.as_deref() == Some(shared_id.as_str()) {
                return Ok(CreationOutcome::CurrentStateMatches(account.id));
            }
            return Err(conflict());
        }
        db::query!(tx, "INSERT INTO accounts(creation_id, shared_installation_id, shared_credential_id, administrator, content_read, draft_edit) VALUES({key}::uuid, {installation}::uuid, {shared_id}::uuid, {administrator}, {content_read}, {draft_edit}) ON CONFLICT DO NOTHING RETURNING id").scalar::<i64>().await?.map(CreationOutcome::Created).ok_or_else(conflict)
    }).await
}

pub async fn set_grants(
    actor: &Principal,
    target: Scope,
    account: i64,
    grants: Grants,
) -> Result<()> {
    authorize(actor, target).await?;
    let conn = connection(target).await?;
    let administrator = grants.administrator;
    let content_read = grants.content_read;
    let draft_edit = grants.draft_edit;
    conn.transaction(async |tx| {
        lock_mutation(tx).await?;
        admit(actor, target, target).await?;
        let updated = db::query!(tx, "UPDATE accounts SET administrator={administrator}, content_read={content_read}, draft_edit={draft_edit} WHERE id={account}").update().await?;
        if updated != 1 {
            return Err(laravel::abort(404));
        }
        Ok(())
    }).await
}

pub async fn set_account_enabled(
    actor: &Principal,
    target: Scope,
    account: i64,
    enabled: bool,
) -> Result<()> {
    authorize(actor, target).await?;
    let conn = connection(target).await?;
    conn.transaction(async |tx| {
        lock_mutation(tx).await?;
        admit(actor, target, target).await?;
        let updated = db::query!(tx, "UPDATE accounts SET epoch=epoch+CASE WHEN enabled<>{enabled} THEN 1 ELSE 0 END, enabled={enabled} WHERE id={account}").update().await?;
        if updated != 1 {
            return Err(laravel::abort(404));
        }
        Ok(())
    }).await
}

pub async fn unlink_shared(actor: &Principal, site: Uuid, account: i64) -> Result<()> {
    let target = Scope::Site(site);
    authorize(actor, target).await?;
    let conn = connection(target).await?;
    // Preserve stable site account, attribution and grants. Do not touch
    // the shared credential or memberships in any other database.
    conn.transaction(async |tx| {
        lock_mutation(tx).await?;
        admit(actor, target, target).await?;
        let updated = db::query!(tx, "UPDATE accounts SET epoch=epoch+1, shared_installation_id=NULL, shared_credential_id=NULL WHERE id={account} AND shared_credential_id IS NOT NULL").update().await?;
        if updated != 1 {
            return Err(conflict());
        }
        Ok(())
    }).await
}

pub async fn set_credential_enabled(
    actor: &Principal,
    source: Scope,
    credential: Uuid,
    enabled: bool,
) -> Result<()> {
    authorize(actor, source).await?;
    let conn = connection(source).await?;
    let id = valid_id(credential)?;
    conn.transaction(async |tx| {
        lock_mutation(tx).await?;
        admit(actor, source, source).await?;
        let updated = db::query!(tx, "UPDATE credentials SET epoch=epoch+CASE WHEN enabled<>{enabled} THEN 1 ELSE 0 END, enabled={enabled} WHERE id={id}::uuid").update().await?;
        if updated != 1 {
            return Err(laravel::abort(404));
        }
        Ok(())
    }).await
}
