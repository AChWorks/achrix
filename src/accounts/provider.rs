// SPDX-License-Identifier: MPL-2.0
use super::{
    Account, Grants, account_by_id_on, connection,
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
const LOGIN_ATTEMPT: &str = "achrix.auth.login_attempt";
const NATIVE_REFRESH: &str = "achrix.auth.native_refresh";

// Only revision metadata, never the password or hash, enters request
// context. Native validate/update_password refresh the same auth ID after
// their provider write. Bind that one refresh to the exact committed write.
type Refresh = (String, i64);

fn take_refresh(id: &str) -> Option<i64> {
    let (expected_id, revision) = context::get_hidden::<Refresh>(NATIVE_REFRESH)?;
    if expected_id != id {
        return None;
    }
    context::forget_hidden(NATIVE_REFRESH);
    Some(revision)
}

// Call only after ingress is resolved by the owning application. These
// context keys are private request values, never headers/client actor fields.
pub fn with_request_scope(scope: Scope) {
    context::add_hidden(REQUEST_SCOPE, scope.key());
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
    pub(super) delegation: Option<super::oauth::Delegation>,
    credential_scope: Scope,
    credential: Credential,
}

impl Principal {
    // The picker grant applies only to interactive sessions. Delegated calls
    // still require their existing media:read / media:manage scopes and the
    // current administrator grant, even after a demotion.
    pub(crate) fn ready_media_access(&self) -> super::SiteCapability {
        if self.delegation.is_some() {
            super::SiteCapability::ReadMedia
        } else {
            super::SiteCapability::SelectMedia
        }
    }

    pub(crate) fn draft_media_access(&self) -> super::SiteCapability {
        if self.delegation.is_some() {
            super::SiteCapability::ManageMedia
        } else {
            super::SiteCapability::SelectMedia
        }
    }

    pub(super) fn creation_id(&self) -> &str {
        &self.account.creation_id
    }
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

    pub(super) fn hash_revision(&self) -> i64 {
        self.credential.hash_revision
    }

    pub fn is_shared_site(&self) -> bool {
        matches!(self.scope, Scope::Site(_)) && self.credential_scope == Scope::Control
    }

    pub(super) fn same_shared_credential(&self, other: &Self) -> bool {
        self.is_shared_site()
            && other.is_shared_site()
            && self.installation == other.installation
            && self.credential.id == other.credential.id
            && self.credential.epoch == other.credential.epoch
            && self.credential.hash_revision == other.credential.hash_revision
            && self.credential.password_hash == other.credential.password_hash
    }

    pub fn is_local_site(&self) -> bool {
        matches!(self.scope, Scope::Site(_)) && self.credential_scope == self.scope
    }

    pub(super) fn matches_reassociation(
        &self,
        shared_id: Uuid,
        previous_epoch: i64,
        shared: &Credential,
    ) -> Result<bool> {
        Ok(self.credential_scope == Scope::Control
            && previous_epoch.checked_add(1) == Some(self.account.epoch)
            && self.credential_id()? == shared_id
            && self.credential.epoch == shared.epoch
            && self.credential.hash_revision == shared.hash_revision
            && self.credential.password_hash == shared.password_hash)
    }

    pub(super) fn current_installation(&self) -> bool {
        self.installation == installation()
    }

    pub(super) async fn current(&self) -> Result<Option<Self>> {
        if !self.current_installation() {
            return Ok(None);
        }
        connection(self.scope)
            .await?
            .read(async |conn| self.current_on(conn).await)
            .await
    }

    /// Only on an already admitted connection for this principal's scope.
    /// Reobserve the actual account and credential; never reuse cached grants.
    pub(super) async fn current_on(&self, conn: &db::Connection) -> Result<Option<Self>> {
        if !self.current_installation() {
            return Ok(None);
        }
        let Some(current) = resolve_on(conn, self.scope, self.account.id).await? else {
            return Ok(None);
        };
        Ok((current.auth_id() == self.auth_id()
            && current.credential.hash_revision == self.credential.hash_revision
            && current.credential.password_hash == self.credential.password_hash)
            .then_some(current))
    }

    pub(super) async fn administrator_current(&self) -> Result<bool> {
        if !self.current_installation() {
            return Ok(false);
        }
        connection(self.scope)
            .await?
            .read(async |conn| self.administrator_current_on(conn).await)
            .await
    }

    /// The caller must have admitted the principal's exact owning scope.
    /// Local authority is checked in one current statement; a shared
    /// credential still resolves independently in Control.
    pub(super) async fn administrator_current_on(&self, conn: &db::Connection) -> Result<bool> {
        if !self.current_installation() {
            return Ok(false);
        }
        if self.scope == self.credential_scope {
            let account = self.account.id;
            let membership_epoch = self.account.epoch;
            let credential = &self.credential.id;
            let credential_epoch = self.credential.epoch;
            let revision = self.credential.hash_revision;
            let password_hash = &self.credential.password_hash;
            return Ok(db::query!(conn, "SELECT EXISTS(SELECT 1 FROM accounts a JOIN credentials c ON c.id=a.local_credential_id WHERE a.id={account} AND a.enabled AND a.administrator AND a.epoch={membership_epoch} AND c.id={credential}::uuid AND c.enabled AND c.epoch={credential_epoch} AND c.hash_revision={revision} AND c.password_hash={password_hash})").scalar::<bool>().await?.unwrap_or(false));
        }
        Ok(self
            .current_on(conn)
            .await?
            .is_some_and(|p| p.grants().administrator))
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
            self.scope.key(),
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

pub(super) async fn resolve(scope: Scope, id: i64) -> Result<Option<Principal>> {
    connection(scope)
        .await?
        .read(async |conn| resolve_on(conn, scope, id).await)
        .await
}

async fn resolve_on(conn: &db::Connection, scope: Scope, id: i64) -> Result<Option<Principal>> {
    let Some(account) = account_by_id_on(conn, id).await?.filter(|a| a.enabled) else {
        return Ok(None);
    };
    principal(conn, scope, account).await
}

async fn principal(
    conn: &db::Connection,
    scope: Scope,
    account: Account,
) -> Result<Option<Principal>> {
    let installation = installation();
    let Some((credential_scope, id)) = account.credential(scope, installation)? else {
        return Ok(None);
    };
    let credential = if credential_scope == scope {
        credentials::by_id_on(conn, id).await?
    } else {
        credentials::shared_by_id(id).await?
    };
    let Some(credential) = credential.filter(|c| c.enabled) else {
        return Ok(None);
    };
    Ok(Some(Principal {
        delegation: None,
        scope,
        installation,
        account,
        credential_scope,
        credential,
    }))
}

// Resolve only the exact installation-owned shared membership at the
// verified owning site, using the same native principal as ordinary login.
pub(super) async fn shared_principal(site: Uuid, credential: Uuid) -> Result<Option<Principal>> {
    let scope = Scope::Site(site);
    connection(scope).await?.read(async |conn| {
    let install = installation().to_string();
    let credential = credential.to_string();
    let account: Option<Account> = db::query!(conn, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit, theme_author, media_select FROM accounts WHERE shared_installation_id={install}::uuid AND shared_credential_id={credential}::uuid AND enabled").select_one_as().await?;
    match account {
        Some(account) => principal(conn, scope, account).await,
        None => Ok(None),
    }
    }).await
}

/// Coarse account types for the current site's login form, not a username lookup.
pub async fn login_options(scope: Scope) -> Result<Vec<&'static str>> {
    if scope == Scope::Control {
        return Ok(vec!["local"]);
    }
    connection(scope).await?.read(async |conn| {
    let installation = installation().to_string();
    let local = conn.query("SELECT EXISTS(SELECT 1 FROM accounts WHERE enabled AND local_credential_id IS NOT NULL)").scalar::<bool>().await?.unwrap_or(false);
    let ids: Vec<String> = db::query!(conn, "SELECT shared_credential_id::text FROM accounts WHERE enabled AND shared_installation_id={installation}::uuid").select_as().await?;
    let shared = !ids.is_empty() && db::query!(super::control_connection().await?, "SELECT EXISTS(SELECT 1 FROM shared_credentials WHERE id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb)))").scalar::<bool>().await?.unwrap_or(false);
    let mut options = Vec::new();
    if local || !shared {
        options.push("local");
    }
    if shared {
        options.push("shared");
    }
    Ok(options)
    }).await
}

pub struct Accounts;

impl Accounts {
    /// Only this product-owned entry invokes the native login guard with an
    /// arbitrary Password. Never call Auth::attempt with unvalidated input.
    pub async fn login(
        auth: &Auth<Principal>,
        network: &str,
        login: &str,
        password: &Password,
    ) -> Result<Principal> {
        validate_password_input(password)?;
        context::forget_hidden(NATIVE_REFRESH);
        // Laravel folds login case and accents before adding the client network.
        // Give it a stable ASCII digest, while the provider needs exact input.
        use sha2::{Digest, Sha256};
        let scope = request_scope()?;
        let namespace = login_namespace()?;
        let mut digest = Sha256::new();
        digest.update(installation().as_bytes());
        digest.update(scope.key());
        digest.update([match namespace {
            LoginNamespace::Local => 0,
            LoginNamespace::Shared => 1,
        }]);
        digest.update(network.as_bytes());
        digest.update([0]);
        digest.update(login.as_bytes());
        let key = crate::digest::hex(&digest.finalize());
        use super::login_window::{Attempt, Outcome};
        let attempt = Attempt::reserve(key).await?;
        // One guard identity per admitted attempt. Its own burst counter
        // cannot carry provider errors into a later credential check.
        context::add_hidden(LOGIN_ATTEMPT, (attempt.id.clone(), login.to_owned()));
        let result = auth.attempt(&attempt.id, password).await;
        context::forget_hidden(LOGIN_ATTEMPT);
        context::forget_hidden(NATIVE_REFRESH);
        let result = match result {
            Ok(principal) => Self::confirm_current(auth, principal).await,
            Err(error) => Err(error),
        };
        attempt
            .finish(match &result {
                Ok(_) => Outcome::Success,
                Err(e) if e.status().as_u16() == 422 => Outcome::Invalid,
                Err(_) => Outcome::Error,
            })
            .await?;
        result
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
        context::forget_hidden(NATIVE_REFRESH);
        let result = auth.update_password(next).await;
        context::forget_hidden(NATIVE_REFRESH);
        result?;
        // Native update_password can log out and return Ok when its refresh
        // no longer resolves. That is not a successful current login.
        let principal = auth.user().await?.ok_or_else(super::conflict)?;
        Self::confirm_current(auth, principal).await?;
        Ok(())
    }

    pub(super) async fn confirm_current(
        auth: &Auth<Principal>,
        principal: Principal,
    ) -> Result<Principal> {
        match principal.current().await {
            Ok(Some(current)) => Ok(current),
            Ok(None) => {
                auth.logout().await?;
                Err(super::conflict())
            }
            Err(error) => {
                auth.logout().await?;
                Err(error)
            }
        }
    }
}

impl UserProvider for Accounts {
    type User = Principal;

    async fn find(&self, id: &String) -> Result<Option<Principal>> {
        let scope = request_scope()?;
        let mut parts = id.split('|');
        if parts.next() != Some(installation().to_string().as_str())
            || parts.next() != Some(scope.key().as_str())
        {
            return Ok(None);
        }
        let Some(account) = parts.next().and_then(|value| value.parse::<i64>().ok()) else {
            return Ok(None);
        };
        let expected = take_refresh(id);
        Ok(resolve(scope, account).await?.filter(|principal| {
            principal.auth_id() == *id
                && expected.is_none_or(|revision| principal.credential.hash_revision == revision)
        }))
    }

    async fn find_for_login(&self, login: &str) -> Result<Option<Principal>> {
        let scope = request_scope()?;
        let namespace = login_namespace()?;
        let attempt = context::get_hidden::<(String, String)>(LOGIN_ATTEMPT);
        let login = match &attempt {
            Some((key, exact)) if key == login => exact.as_str(),
            Some(_) => return Ok(None),
            None => login,
        };
        let source = match namespace {
            LoginNamespace::Local => scope,
            LoginNamespace::Shared if scope != Scope::Control => Scope::Control,
            LoginNamespace::Shared => return Ok(None),
        };
        connection(scope).await?.read(async |conn| {
        let credential = if source == scope {
            credentials::by_login_on(conn, login).await?
        } else {
            credentials::shared_by_login(login).await?
        };
        let Some(credential) = credential else {
            return Ok(None);
        };
        let id = &credential.id;
        let account: Option<Account> = if source == scope {
            db::query!(conn, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit, theme_author, media_select FROM accounts WHERE local_credential_id={id}::uuid AND enabled").select_one_as().await?
        } else {
            let source_installation = installation().to_string();
            db::query!(conn, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit, theme_author, media_select FROM accounts WHERE shared_installation_id={source_installation}::uuid AND shared_credential_id={id}::uuid AND enabled").select_one_as().await?
        };
        let Some(account) = account else {
            return Ok(None);
        };
        // Use the credential snapshot whose login matched, so a concurrent
        // credential change never checks an unrelated password.
        Ok(Some(Principal {
            delegation: None,
            scope,
            installation: installation(),
            account,
            credential_scope: source,
            credential,
        }))
        }).await
    }

    async fn update_password(&self, user: &Principal, password: &PasswordHash) -> Result<()> {
        if request_scope()? != user.scope {
            return Err(laravel::abort(403));
        }
        let conn = connection(user.credential_scope).await?;
        let revision = conn
            .transaction(async |_, tx| {
                // Reconcile membership and credential only after the owner gate.
                // Native named connections join their own active transaction.
                if user.current().await?.is_none() {
                    return Err(super::conflict());
                }
                credentials::replace_hash(tx, &user.credential, password).await
            })
            .await?;
        context::add_hidden(NATIVE_REFRESH, (user.auth_id(), revision));
        Ok(())
    }

    async fn update_remember_token(&self, _user: &Principal, _token: &str) -> Result<()> {
        // Native logout invokes this even for an ordinary session. There
        // is no stored remember token to rotate; remember_token() is None.
        Ok(())
    }
}
