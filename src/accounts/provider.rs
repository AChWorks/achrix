// SPDX-License-Identifier: MPL-2.0
use super::{
    Account, Grants, account_by_id, connection,
    credentials::{self, Credential, LoginNamespace},
    installation, validate_new_password, validate_password_input,
};
use crate::config::topology::{Scope, parse_id};
use laravel::{
    Result,
    auth::{Auth, Authenticatable, UserProvider},
    context, db,
    hash::{Password, PasswordHash},
};
use uuid::Uuid;

const REQUEST_SCOPE: &str = "achrix.request.scope";
const LOGIN_NAMESPACE: &str = "achrix.login.namespace";

// Call only after ingress is resolved by the owning application. These
// context keys are private request values, never headers/client actor fields.
pub fn with_request_scope(scope: Scope) {
    context::add_hidden(REQUEST_SCOPE, scope.connection_name());
}

pub fn with_login_namespace(namespace: LoginNamespace) {
    context::add_hidden(
        LOGIN_NAMESPACE,
        match namespace {
            LoginNamespace::Local => "local",
            LoginNamespace::Shared => "shared",
        },
    );
}

fn request_scope() -> Result<Scope> {
    context::get_hidden::<String>(REQUEST_SCOPE)
        .ok_or_else(|| laravel::abort(404))
        .and_then(|s| Scope::parse(&s))
}

fn login_namespace() -> Result<LoginNamespace> {
    match context::get_hidden::<String>(LOGIN_NAMESPACE).as_deref() {
        Some("local") => Ok(LoginNamespace::Local),
        Some("shared") => Ok(LoginNamespace::Shared),
        _ => Err(laravel::abort(400)),
    }
}

#[derive(Clone)]
pub struct Principal {
    scope: Scope,
    installation: Uuid,
    account: Account,
    credential_scope: Scope,
    credential: Credential,
}

impl Principal {
    pub fn scope(&self) -> Scope {
        self.scope
    }
    pub fn account_id(&self) -> i64 {
        self.account.id
    }
    pub fn grants(&self) -> Grants {
        self.account.grants()
    }
    pub fn credential_id(&self) -> Result<Uuid> {
        parse_id(&self.credential.id)
    }
    pub fn login(&self) -> &str {
        &self.credential.login
    }

    pub(super) async fn current(&self) -> Result<Option<Self>> {
        if self.installation != installation() {
            return Ok(None);
        }
        let Some(current) = resolve(self.scope, self.account.id).await? else {
            return Ok(None);
        };
        Ok((current.auth_id() == self.auth_id()
            && current.credential.password_hash == self.credential.password_hash)
            .then_some(current))
    }
}

impl Authenticatable for Principal {
    type Id = String;
    const LOGIN_FIELD: &'static str = "login";
    fn auth_id(&self) -> String {
        // Text metadata works with native session storage. Stable account
        // identity is separate from the revocable authentication incarnation.
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.installation,
            self.scope.connection_name(),
            self.account.id,
            self.account.epoch,
            self.credential.id,
            self.credential.epoch
        )
    }
    fn auth_password(&self) -> Option<&PasswordHash> {
        Some(&self.credential.password_hash)
    }
    fn remember_token(&self) -> Option<&str> {
        None
    }
}

async fn resolve(scope: Scope, id: i64) -> Result<Option<Principal>> {
    let Some(account) = account_by_id(scope, id).await?.filter(|a| a.enabled) else {
        return Ok(None);
    };
    principal(scope, account).await
}

async fn principal(scope: Scope, account: Account) -> Result<Option<Principal>> {
    let installation = installation();
    let Some((credential_scope, id)) = account.credential(scope, installation)? else {
        return Ok(None);
    };
    let Some(credential) = credentials::by_id(credential_scope, id)
        .await?
        .filter(|c| c.enabled)
    else {
        return Ok(None);
    };
    Ok(Some(Principal {
        scope,
        installation,
        account,
        credential_scope,
        credential,
    }))
}

pub struct Accounts;

impl Accounts {
    /// Only this product-owned entry invokes the native login guard with an
    /// arbitrary Password. Never call Auth::attempt with unvalidated input.
    pub async fn login(
        auth: &Auth<Principal>,
        login: &str,
        password: &Password,
    ) -> Result<Principal> {
        validate_password_input(password)?;
        auth.attempt(login, password).await
    }

    pub async fn change_password(
        auth: &Auth<Principal>,
        current: &Password,
        next: &Password,
    ) -> Result<()> {
        validate_password_input(current)?;
        validate_new_password(next)?;
        if !auth.check_password(current).await? {
            return Err(laravel::abort(403));
        }
        auth.update_password(next).await
    }
}

impl UserProvider for Accounts {
    type User = Principal;

    async fn find(&self, id: &String) -> Result<Option<Principal>> {
        let scope = request_scope()?;
        let mut parts = id.split('|');
        if parts.next() != Some(installation().to_string().as_str())
            || parts.next() != Some(scope.connection_name().as_str())
        {
            return Ok(None);
        }
        let Some(account) = parts.next().and_then(|value| value.parse::<i64>().ok()) else {
            return Ok(None);
        };
        Ok(resolve(scope, account)
            .await?
            .filter(|principal| principal.auth_id() == *id))
    }

    async fn find_for_login(&self, login: &str) -> Result<Option<Principal>> {
        let scope = request_scope()?;
        let namespace = login_namespace()?;
        let source = match namespace {
            LoginNamespace::Local => scope,
            LoginNamespace::Shared if scope != Scope::Control => Scope::Control,
            LoginNamespace::Shared => Scope::Control,
        };
        let Some(credential) = credentials::by_login(source, login).await? else {
            return Ok(None);
        };
        let conn = connection(scope).await?;
        let id = &credential.id;
        let account: Option<Account> = if source == scope {
            db::query!(conn, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit FROM accounts WHERE local_credential_id={id}::uuid AND enabled").select_one_as().await?
        } else {
            let source_installation = installation().to_string();
            db::query!(conn, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit FROM accounts WHERE shared_installation_id={source_installation}::uuid AND shared_credential_id={id}::uuid AND enabled").select_one_as().await?
        };
        let Some(account) = account else {
            return Ok(None);
        };
        // Use the credential snapshot whose login matched, so a concurrent
        // credential change never checks an unrelated password.
        Ok(Some(Principal {
            scope,
            installation: installation(),
            account,
            credential_scope: source,
            credential,
        }))
    }

    async fn update_password(&self, user: &Principal, password: &PasswordHash) -> Result<()> {
        if request_scope()? != user.scope || user.current().await?.is_none() {
            return Err(laravel::abort(403));
        }
        credentials::replace_hash(user.credential_scope, &user.credential, password).await
    }

    async fn update_remember_token(&self, _user: &Principal, _token: &str) -> Result<()> {
        // No remember-login capability is part of the accepted ordinary
        // lifetime. Native Auth never calls this on our ordinary login.
        Err(laravel::abort(400))
    }
}
