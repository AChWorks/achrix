// SPDX-License-Identifier: MPL-2.0
use super::{conflict, connection};
use crate::config::topology::Scope;
use laravel::{
    Result, db,
    hash::{self, MAX_PASSWORD_BYTES, Password, PasswordHash},
};
use uuid::Uuid;

/// Explicit namespace selected by verified management login or an owning
/// operation, not a prefix embedded in the login identifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoginNamespace {
    Local,
    Shared,
}

#[derive(Clone, db::FromRow)]
pub(super) struct Credential {
    pub id: String,
    pub login: String,
    pub password_hash: PasswordHash,
    pub hash_revision: i64,
    pub enabled: bool,
    pub epoch: i64,
}

pub fn validate_password_input(password: &Password) -> Result<()> {
    // Native hash::check and Auth::validate accept a truncated bcrypt input
    // outside the validated HTTP form path. Reject before either is called.
    if password.as_str().len() > MAX_PASSWORD_BYTES {
        return Err(laravel::Error::new(422, hash::PasswordTooLong));
    }
    Ok(())
}

pub fn validate_new_password(password: &Password) -> Result<()> {
    validate_password_input(password)?;
    if password.as_str().chars().count() < 12 {
        return Err(laravel::abort_with(
            422,
            "A new password requires at least 12 characters",
        ));
    }
    Ok(())
}

pub(super) async fn by_id(scope: Scope, id: Uuid) -> Result<Option<Credential>> {
    let conn = connection(scope).await?;
    let id = id.to_string();
    db::query!(conn, "SELECT id::text AS id, login, password_hash, hash_revision, enabled, epoch FROM credentials WHERE id={id}::uuid").select_one_as().await
}

pub(super) async fn by_login(scope: Scope, login: &str) -> Result<Option<Credential>> {
    let conn = connection(scope).await?;
    db::query!(conn, "SELECT id::text AS id, login, password_hash, hash_revision, enabled, epoch FROM credentials WHERE login={login} AND enabled").select_one_as().await
}

// Called within the credential owner's mutation transaction, after admission.
// The revision identifies the exact native password write, separately from
// enablement epoch and the stable native user/session identity.
pub(super) async fn replace_hash(
    tx: &mut db::Transaction<'_>,
    credential: &Credential,
    next: &PasswordHash,
) -> Result<i64> {
    let id = &credential.id;
    let epoch = credential.epoch;
    let revision = credential.hash_revision;
    let old = &credential.password_hash;
    db::query!(tx, "UPDATE credentials SET password_hash={next}, hash_revision=hash_revision+1 WHERE id={id}::uuid AND enabled AND epoch={epoch} AND hash_revision={revision} AND password_hash={old} RETURNING hash_revision")
        .scalar::<i64>().await?.ok_or_else(conflict)
}

// The installation's shared-identity inventory excludes credentials owned
// by a distinct Control account. These lookups use the same distinction.
pub(super) async fn shared_by_login(login: &str) -> Result<Option<Credential>> {
    db::query!(connection(Scope::Control).await?, "SELECT c.id::text AS id, c.login, c.password_hash, c.hash_revision, c.enabled, c.epoch FROM credentials c WHERE c.login={login} AND c.enabled AND NOT EXISTS (SELECT 1 FROM accounts a WHERE a.local_credential_id=c.id)").select_one_as().await
}

pub(super) async fn shared_by_id(id: Uuid) -> Result<Option<Credential>> {
    let id = id.to_string();
    db::query!(connection(Scope::Control).await?, "SELECT c.id::text AS id, c.login, c.password_hash, c.hash_revision, c.enabled, c.epoch FROM credentials c WHERE c.id={id}::uuid AND c.enabled AND NOT EXISTS (SELECT 1 FROM accounts a WHERE a.local_credential_id=c.id)").select_one_as().await
}
