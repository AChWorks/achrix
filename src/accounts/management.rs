// SPDX-License-Identifier: MPL-2.0
use super::{
    Account, Grants, Principal, SiteCapability, conflict, connection, credentials, installation,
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
pub(super) async fn admit(actor: &Principal, target: Scope, authority: Scope) -> Result<()> {
    if let Scope::Site(id) = target
        && !crate::sites::catalog::find(&id.to_string())
            .await?
            .is_some_and(|s| s.enabled)
    {
        return Err(laravel::abort(404));
    }
    authorize(actor, authority).await
}

// Management authority is shared with unrelated operations. Check the
// capability of this particular action separately, including after waits.
pub(super) async fn delegated(
    actor: &Principal,
    target: Scope,
    capability: SiteCapability,
) -> Result<()> {
    if let Some(grant) = &actor.delegation {
        match target {
            Scope::Site(site) => grant.admit(actor, site, capability).await?,
            Scope::Control => grant.admit_owner(actor, capability).await?,
        }
    }
    Ok(())
}

pub(crate) async fn authorize_settings(actor: &Principal, target: Scope) -> Result<()> {
    authorize(actor, target).await?;
    delegated(actor, target, SiteCapability::ManageSettings).await
}

pub(super) async fn authorize_accounts(actor: &Principal, target: Scope) -> Result<()> {
    authorize(actor, target).await?;
    delegated(actor, target, SiteCapability::ManageAccounts).await
}

pub(super) async fn admit_accounts(
    actor: &Principal,
    target: Scope,
    authority: Scope,
) -> Result<()> {
    admit(actor, target, authority).await?;
    delegated(actor, target, SiteCapability::ManageAccounts).await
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
    db::query!(tx, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit, theme_author, media_select FROM accounts WHERE creation_id={key}::uuid").select_one_as().await
}

/// Protected host setup observation, not a login or authorization decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InitialAccountState {
    Empty,
    NoEnabledAdministrator,
    NoEnabledCredential,
    SharedUnverified,
    AdministratorObserved,
}

impl InitialAccountState {
    pub(crate) fn bootstrap_eligible(self) -> bool {
        self == Self::Empty
    }
}

#[derive(db::FromRow)]
struct InitialAccountObservation {
    accounts_present: bool,
    enabled_administrator: bool,
    enabled_local_administrator: bool,
}

const INITIAL_ACCOUNTS: &str = "SELECT EXISTS(SELECT 1 FROM accounts) AS accounts_present,
                EXISTS(SELECT 1 FROM accounts WHERE enabled AND administrator) AS enabled_administrator,
                EXISTS(SELECT 1 FROM accounts a JOIN credentials c ON c.id=a.local_credential_id
                    WHERE a.enabled AND a.administrator AND c.enabled) AS enabled_local_administrator";

/// Control accounts use local credentials only. A nonempty but unusable
/// account scope requires recovery, never a second bootstrap attempt.
pub(crate) async fn control_administrator_present() -> Result<bool> {
    connection(Scope::Control).await?.read(async |conn| {
        let observed: InitialAccountObservation = conn.query(INITIAL_ACCOUNTS).select_one_as().await?
            .ok_or_else(|| laravel::Error::msg("Cannot determine retained Control account state"))?;
        if observed.accounts_present && !observed.enabled_local_administrator {
            return Err(laravel::Error::msg("Control accounts retained without an enabled administrator. Use authorized recovery."));
        }
        Ok(observed.enabled_local_administrator)
    }).await
}

/// The host caller has already verified the site's ownership and account
/// migration. Inspect metadata only, including retained scopes before their
/// registration. An uninitialized Control database cannot establish
/// shared availability; never infer a missing account from that condition.
/// No password material, session or new authentication path is involved.
pub(crate) async fn inspect_initial_accounts(
    site: Uuid,
    shared_ready: bool,
) -> Result<InitialAccountState> {
    use InitialAccountState::*;
    let conn = crate::sites::data::Data::lifecycle(site)?;
    conn.read(async |conn| {
    let observed: InitialAccountObservation = conn.query(INITIAL_ACCOUNTS).select_one_as().await?
        .ok_or_else(|| laravel::Error::msg("Cannot determine retained account state"))?;
    if !observed.accounts_present {
        return Ok(Empty);
    }
    if !observed.enabled_administrator {
        return Ok(NoEnabledAdministrator);
    }
    if observed.enabled_local_administrator {
        return Ok(AdministratorObserved);
    }
    let installation = installation().to_string();
    let ids: Vec<String> = db::query!(conn, "SELECT shared_credential_id::text FROM accounts WHERE enabled AND administrator AND shared_installation_id={installation}::uuid AND shared_credential_id IS NOT NULL").select_as().await?;
    if ids.is_empty() {
        return Ok(NoEnabledCredential);
    }
    if !shared_ready {
        return Ok(SharedUnverified);
    }
    let available = db::query!(db::connection("control")?, "SELECT EXISTS(SELECT 1 FROM shared_credentials WHERE enabled AND id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb)))").scalar::<bool>().await?
        .ok_or_else(|| laravel::Error::msg("Cannot determine shared administrator credential state"))?;
    Ok(if available {
        AdministratorObserved
    } else {
        NoEnabledCredential
    })
    }).await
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
        LocalAdmission::Initial,
    )
    .await
}

pub(crate) async fn recover_transferred_administrator(
    site: Uuid,
    creation_id: Uuid,
    login: &str,
    password: &Password,
) -> Result<CreationOutcome<i64>> {
    create_local_inner(
        Scope::Site(site),
        CreateAccount {
            creation_id,
            login,
            password,
            grants: Grants::ADMINISTRATOR,
        },
        LocalAdmission::Transferred(site),
    )
    .await
}

pub async fn create_local(
    actor: &Principal,
    target: Scope,
    creation: CreateAccount<'_>,
) -> Result<CreationOutcome<i64>> {
    authorize_accounts(actor, target).await?;
    create_local_inner(target, creation, LocalAdmission::Current(actor)).await
}

#[derive(Clone, Copy)]
enum LocalAdmission<'a> {
    Initial,
    Current(&'a Principal),
    Transferred(Uuid),
}

async fn create_local_inner(
    target: Scope,
    creation: CreateAccount<'_>,
    admission: LocalAdmission<'_>,
) -> Result<CreationOutcome<i64>> {
    validate_new_password(creation.password)?;
    let key = valid_id(creation.creation_id)?;
    let login = creation.login;
    if login.is_empty() {
        return Err(laravel::abort(422));
    }
    let grants = creation.grants.for_scope(target);
    let administrator = grants.administrator;
    let content_read = grants.content_read;
    let draft_edit = grants.draft_edit;
    let theme_author = grants.theme_author;
    let media_select = grants.media_select;
    let password_hash = hash::make(creation.password).await?;
    let conn = match admission {
        LocalAdmission::Transferred(site) => super::transfer::destination(site).await?,
        _ => connection(target).await?,
    };
    let (identity, retained) = conn.transaction(async |_, tx| {
        if let LocalAdmission::Current(actor) = admission {
            admit_accounts(actor, target, target).await?;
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
        if matches!(admission, LocalAdmission::Initial) && tx.query("SELECT EXISTS(SELECT 1 FROM accounts)").scalar::<bool>().await? == Some(true) {
            return Err(conflict());
        }
        // Neither a matching username nor an existing credential UUID
        // establishes the requested creation's identity.
        let inserted = db::query!(tx, "INSERT INTO credentials(id, login, password_hash) VALUES({key}::uuid, {login}, {password_hash}) ON CONFLICT DO NOTHING RETURNING id::text AS id").select_one().await?;
        if inserted.is_none() { return Err(conflict()); }
        let account: Option<i64> = db::query!(tx, "INSERT INTO accounts(creation_id, local_credential_id, administrator, content_read, draft_edit, theme_author, media_select) VALUES({key}::uuid, {key}::uuid, {administrator}, {content_read}, {draft_edit}, {theme_author}, {media_select}) RETURNING id").scalar().await?;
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
    authorize_accounts(actor, Scope::Control).await?;
    validate_new_password(password)?;
    if login.is_empty() {
        return Err(laravel::abort(422));
    }
    let key = valid_id(id)?;
    let password_hash = hash::make(password).await?;
    let retained = connection(Scope::Control).await?.transaction(async |_, tx| {
        admit_accounts(actor, Scope::Control, Scope::Control).await?;
        let id = &key;
        let inserted = db::query!(tx, "INSERT INTO credentials(id, login, password_hash) VALUES({id}::uuid, {login}, {password_hash}) ON CONFLICT DO NOTHING RETURNING id::text AS id").select_one().await?;
        if inserted.is_some() { return Ok(None); }
        let existing: Option<credentials::Credential> = db::query!(tx, "SELECT id::text AS id, login, password_hash, hash_revision, enabled, epoch FROM shared_credentials WHERE id={id}::uuid").select_one_as().await?;
        if let Some(existing) = existing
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
    authorize_accounts(actor, Scope::Control).await?;
    let target = Scope::Site(site);
    let credential_id = shared_id;
    let installation = installation().to_string();
    let key = valid_id(creation_id)?;
    let grants = grants.for_scope(target);
    let administrator = grants.administrator;
    let content_read = grants.content_read;
    let draft_edit = grants.draft_edit;
    let theme_author = grants.theme_author;
    let media_select = grants.media_select;
    connection(target).await?.transaction(async |_, tx| {
        admit_accounts(actor, target, Scope::Control).await?;
        // Read the required credential after all target admission waits.
        // A later disablement prevents use of the linked account; it
        // cannot retroactively undo an already admitted creation.
        let shared = credentials::shared_by_id(credential_id)
            .await?.filter(|c| c.enabled).ok_or_else(|| laravel::abort(404))?;
        super::shared_sites::remember(site, credential_id).await?;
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
        db::query!(tx, "INSERT INTO accounts(creation_id, shared_installation_id, shared_credential_id, administrator, content_read, draft_edit, theme_author, media_select) VALUES({key}::uuid, {installation}::uuid, {shared_id}::uuid, {administrator}, {content_read}, {draft_edit}, {theme_author}, {media_select}) ON CONFLICT DO NOTHING RETURNING id").scalar::<i64>().await?.map(CreationOutcome::Created).ok_or_else(conflict)
    }).await
}

pub async fn set_grants(
    actor: &Principal,
    target: Scope,
    account: i64,
    grants: Grants,
) -> Result<()> {
    authorize_accounts(actor, target).await?;
    let conn = connection(target).await?;
    let grants = grants.for_scope(target);
    let administrator = grants.administrator;
    let content_read = grants.content_read;
    let draft_edit = grants.draft_edit;
    let theme_author = grants.theme_author;
    let media_select = grants.media_select;
    conn.transaction(async |_, tx| {
        admit_accounts(actor, target, target).await?;
        let updated = db::query!(tx, "UPDATE accounts SET administrator={administrator}, content_read={content_read}, draft_edit={draft_edit}, theme_author={theme_author}, media_select={media_select} WHERE id={account}").update().await?;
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
    authorize_accounts(actor, target).await?;
    let conn = connection(target).await?;
    conn.transaction(async |_, tx| {
        admit_accounts(actor, target, target).await?;
        let updated = db::query!(tx, "UPDATE accounts SET epoch=epoch+CASE WHEN enabled<>{enabled} THEN 1 ELSE 0 END, enabled={enabled} WHERE id={account}").update().await?;
        if updated != 1 {
            return Err(laravel::abort(404));
        }
        Ok(())
    }).await
}

pub async fn unlink_shared(actor: &Principal, site: Uuid, account: i64) -> Result<()> {
    let target = Scope::Site(site);
    authorize_accounts(actor, target).await?;
    let conn = connection(target).await?;
    // Preserve stable site account, attribution and grants. Do not touch
    // the shared credential or memberships in any other database.
    conn.transaction(async |_, tx| {
        admit_accounts(actor, target, target).await?;
        super::transfer::retain_link(tx, account, "explicit_unlink").await?;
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
    authorize_accounts(actor, source).await?;
    let conn = connection(source).await?;
    let id = valid_id(credential)?;
    conn.transaction(async |_, tx| {
        admit_accounts(actor, source, source).await?;
        let updated = db::query!(tx, "UPDATE credentials SET epoch=epoch+CASE WHEN enabled<>{enabled} THEN 1 ELSE 0 END, enabled={enabled} WHERE id={id}::uuid").update().await?;
        if updated != 1 {
            return Err(laravel::abort(404));
        }
        Ok(())
    }).await
}

/// Account presentation without credential hashes or session identifiers.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct AccountSummary {
    pub id: String,
    pub creation_id: String,
    pub epoch: String,
    pub credential_id: Option<String>,
    pub login: Option<String>,
    pub kind: &'static str,
    pub enabled: bool,
    pub credential_enabled: bool,
    pub grants: Grants,
}

#[derive(db::FromRow)]
struct ListedAccount {
    id: String,
    creation_id: String,
    epoch: String,
    local_credential_id: Option<String>,
    shared_installation_id: Option<String>,
    shared_credential_id: Option<String>,
    login: Option<String>,
    credential_enabled: Option<bool>,
    enabled: bool,
    administrator: bool,
    content_read: bool,
    draft_edit: bool,
    theme_author: bool,
    media_select: bool,
}

#[derive(db::FromRow, serde::Serialize, schemars::JsonSchema)]
pub struct SharedIdentitySummary {
    pub id: String,
    pub login: String,
    pub enabled: bool,
}

/// Administrative account reads owned by the same scope share its native
/// admission, not an authority cache. A Control actor selecting a site
/// must still establish independent Control authority first.
async fn read_accounts<T>(
    actor: &Principal,
    target: Scope,
    callback: impl AsyncFnOnce(&db::Connection) -> Result<T>,
) -> Result<T> {
    if actor.scope() != target {
        authorize(actor, target).await?;
    } else if !actor.current_installation() {
        return Err(laravel::abort(403));
    }
    connection(target)
        .await?
        .read(async |conn| {
            if actor.scope() == target && !actor.administrator_current_on(conn).await? {
                return Err(laravel::abort(403));
            }
            delegated(actor, target, SiteCapability::ManageAccounts).await?;
            callback(conn).await
        })
        .await
}

pub async fn list_accounts(actor: &Principal, target: Scope) -> Result<Vec<AccountSummary>> {
    read_accounts(actor, target, async |conn| {
    let rows: Vec<ListedAccount> = conn.query("SELECT a.id::text AS id, a.creation_id::text AS creation_id, a.epoch::text AS epoch, a.local_credential_id::text AS local_credential_id, a.shared_installation_id::text AS shared_installation_id, a.shared_credential_id::text AS shared_credential_id, c.login, c.enabled AS credential_enabled, a.enabled, a.administrator, a.content_read, a.draft_edit, a.theme_author, a.media_select FROM accounts a LEFT JOIN credentials c ON c.id=a.local_credential_id ORDER BY a.id").select_as().await?;
    let installation = installation().to_string();
    let ids: Vec<String> = rows
        .iter()
        .filter(|r| r.shared_installation_id.as_deref() == Some(&installation))
        .filter_map(|r| r.shared_credential_id.clone())
        .collect();
    let shared: std::collections::BTreeMap<String, SharedIdentitySummary> = if ids.is_empty() {
        Default::default()
    } else {
        let entries: Vec<SharedIdentitySummary> = db::query!(super::control_connection().await?, "SELECT id::text AS id, login, enabled FROM shared_credentials WHERE id IN (SELECT value::uuid FROM jsonb_array_elements_text({ids}::jsonb))").select_as().await?;
        entries
            .into_iter()
            .map(|entry| (entry.id.clone(), entry))
            .collect()
    };
    Ok(rows
        .into_iter()
        .map(|row| {
            let linked = row.shared_installation_id.as_deref() == Some(&installation);
            let credential = if linked {
                row.shared_credential_id
                    .as_ref()
                    .and_then(|id| shared.get(id))
            } else {
                None
            };
            let kind = if row.local_credential_id.is_some() {
                "local"
            } else if credential.is_some() {
                "shared"
            } else {
                "unlinked"
            };
            AccountSummary {
                id: row.id,
                creation_id: row.creation_id,
                epoch: row.epoch,
                credential_id: row.local_credential_id.or({
                    if linked {
                        row.shared_credential_id
                    } else {
                        None
                    }
                }),
                login: row.login.or_else(|| credential.map(|c| c.login.clone())),
                kind,
                enabled: row.enabled,
                credential_enabled: row
                    .credential_enabled
                    .unwrap_or_else(|| credential.is_some_and(|c| c.enabled)),
                grants: Grants {
                    administrator: row.administrator,
                    content_read: row.content_read,
                    draft_edit: row.draft_edit,
                    theme_author: row.theme_author,
                    media_select: row.media_select,
                },
            }
        })
        .collect())
    }).await
}

pub async fn list_shared_identities(actor: &Principal) -> Result<Vec<SharedIdentitySummary>> {
    read_accounts(actor, Scope::Control, async |conn| {
        conn.query(
            "SELECT id::text AS id, login, enabled FROM shared_credentials ORDER BY login, id",
        )
        .select_as()
        .await
    })
    .await
}
