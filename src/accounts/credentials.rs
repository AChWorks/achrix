// SPDX-License-Identifier: MPL-2.0
use super::{conflict, connection};
use crate::config::topology::Scope;
use laravel::{
    Result, db,
    hash::{self, MAX_PASSWORD_BYTES, Password, PasswordHash},
};
use uuid::Uuid;

/// This is an internal selection, not a login form or public identifier
/// syntax. A later ingress/interaction chooses the appropriate namespace.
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
    db::query!(conn, "SELECT id::text AS id, login, password_hash, enabled, epoch FROM credentials WHERE id={id}::uuid").select_one_as().await
}

pub(super) async fn by_login(scope: Scope, login: &str) -> Result<Option<Credential>> {
    let conn = connection(scope).await?;
    db::query!(conn, "SELECT id::text AS id, login, password_hash, enabled, epoch FROM credentials WHERE login={login} AND enabled").select_one_as().await
}

// Used by native Auth for rehash and password updates. Compare against the
// credential actually authenticated, not only its ID. A concurrent password
// change or revocation must not be overwritten by an earlier login.
pub(super) async fn replace_hash(
    scope: Scope,
    credential: &Credential,
    next: &PasswordHash,
) -> Result<()> {
    let conn = connection(scope).await?;
    let id = &credential.id;
    let epoch = credential.epoch;
    let old = &credential.password_hash;
    let updated = db::query!(conn, "UPDATE credentials SET password_hash={next} WHERE id={id}::uuid AND enabled AND epoch={epoch} AND password_hash={old}").update().await?;
    if updated != 1 {
        return Err(conflict());
    }
    Ok(())
}
