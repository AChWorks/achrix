// SPDX-License-Identifier: MPL-2.0
//! Owning account and credential operations. No management HTTP contract is
//! registered here: verified ingress and the approved interaction own that boundary.
mod credentials;
mod login_window;
mod management;
pub mod oauth;
mod provider;
mod reassociation;
mod shared_sites;
pub(crate) mod switching;
pub(crate) mod transfer;

pub use credentials::{LoginNamespace, validate_new_password, validate_password_input};
pub use management::{
    AccountSummary, CreateAccount, CreationOutcome, create_linked, create_local,
    create_shared_identity, list_accounts, list_shared_identities, set_account_enabled,
    set_credential_enabled, set_grants, unlink_shared,
};
pub(crate) use management::{
    InitialAccountState, SharedIdentitySummary, authorize as authorize_management,
    authorize_settings, bootstrap_initial, control_administrator_present, inspect_initial_accounts,
    recover_transferred_administrator,
};
pub use provider::{Accounts, Principal, login_options, with_login_namespace, with_request_scope};
pub(crate) use reassociation::associate_delegated;
pub use reassociation::{
    ReassociationOutcome, association_available, recover_shared, replace_local_with_shared,
};
pub use shared_sites::destinations as switch_destinations;
pub(crate) use shared_sites::reconcile_registered_site;

use crate::{
    config::topology::{Scope, Topology, parse_id},
    sites::catalog,
};
use laravel::{Error, Result, db};
use uuid::Uuid;

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Grants {
    /// Grants all permissions in scope. Required to manage sites from Control.
    pub administrator: bool,
    /// Read saved site content and preview private revisions.
    pub content_read: bool,
    /// Edit drafts and manage edit locks without granting publication.
    pub draft_edit: bool,
    /// Author, preview and transfer site Themes. Ignored for non-admin Control accounts.
    pub theme_author: bool,
    /// Select prepared images without original access. Defaults to false for site members.
    #[serde(default)]
    pub media_select: bool,
}

impl Grants {
    pub const ADMINISTRATOR: Self = Self {
        administrator: true,
        content_read: true,
        draft_edit: true,
        theme_author: true,
        media_select: true,
    };
    pub fn can_read(self) -> bool {
        self.administrator || self.content_read
    }
    pub fn can_select_media(self) -> bool {
        self.administrator || self.media_select
    }
    pub fn can_author_theme(self) -> bool {
        self.administrator || self.theme_author
    }
    pub(super) fn for_scope(self, scope: Scope) -> Self {
        if self.administrator {
            Self::ADMINISTRATOR
        } else if scope == Scope::Control {
            Self {
                theme_author: false,
                media_select: false,
                ..self
            }
        } else {
            self
        }
    }
    pub fn can_edit_draft(self) -> bool {
        self.administrator || self.draft_edit
    }
}

#[derive(Clone, db::FromRow)]
struct Account {
    id: i64,
    creation_id: String,
    local_credential_id: Option<String>,
    shared_installation_id: Option<String>,
    shared_credential_id: Option<String>,
    enabled: bool,
    epoch: i64,
    administrator: bool,
    content_read: bool,
    draft_edit: bool,
    theme_author: bool,
    media_select: bool,
}

impl Account {
    fn grants(&self) -> Grants {
        Grants {
            administrator: self.administrator,
            content_read: self.content_read,
            draft_edit: self.draft_edit,
            theme_author: self.theme_author,
            media_select: self.media_select,
        }
    }

    fn credential(&self, scope: Scope, installation: Uuid) -> Result<Option<(Scope, Uuid)>> {
        if let Some(id) = &self.local_credential_id {
            return Ok(Some((scope, parse_id(id)?)));
        }
        if let (Some(source), Some(id)) = (&self.shared_installation_id, &self.shared_credential_id)
            && scope != Scope::Control
            && parse_id(source)? == installation
        {
            return Ok(Some((Scope::Control, parse_id(id)?)));
        }
        // Unlinked or transferred from a different installation. Never match
        // on names or silently adopt the source installation's credential.
        Ok(None)
    }
}

// Only the requested site's database is acquired; catalog resolution does
// not open other sites. Reuse the installed ownership/readiness check so a
// stale or incorrect physical connection never becomes an account authority.
async fn connection(scope: Scope) -> Result<crate::sites::data::Data> {
    crate::sites::data::Data::registered(scope).await
}

// Control remains independently owned. Preserve its readiness check for
// direct catalog/credential observations as well as transactional callers.
async fn control_connection() -> Result<db::Connection> {
    let config = laravel::config();
    crate::sites::ownership::verify_ready(config.section::<Topology>(), Scope::Control).await?;
    db::connection("control")
}

fn installation() -> Uuid {
    laravel::config()
        .section::<Topology>()
        .identity(Scope::Control)
}

fn conflict() -> Error {
    laravel::abort(409)
}

async fn account_by_id(scope: Scope, id: i64) -> Result<Option<Account>> {
    connection(scope)
        .await?
        .read(async |conn| account_by_id_on(conn, id).await)
        .await
}

async fn account_by_id_on(conn: &db::Connection, id: i64) -> Result<Option<Account>> {
    db::query!(conn, "SELECT id, creation_id::text AS creation_id, local_credential_id::text AS local_credential_id, shared_installation_id::text AS shared_installation_id, shared_credential_id::text AS shared_credential_id, enabled, epoch, administrator, content_read, draft_edit, theme_author, media_select FROM accounts WHERE id={id}").select_one_as().await
}

// Short domain mutation gates retain current authority. Site gates now
// lock the owning enrollment row; Control keeps its installation gate.
pub(crate) async fn lock_control_mutation(tx: &mut db::Transaction<'_>) -> Result<()> {
    tx.query("SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE")
        .scalar::<bool>()
        .await?
        .ok_or_else(|| Error::msg("Missing database ownership"))?;
    Ok(())
}

/// Site-owned capabilities use the current account and credential, not the
/// grants captured when an HTTP request was first authenticated. A Control
/// administrator acts as Control, not as a fabricated site-local account.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SiteCapability {
    ReadContent,
    EditDraft,
    ManageEditLock,
    AuthorTheme,
    RecoverEditLock,
    ManageMedia,
    Publish,
    PublishContent,
    PublishTheme,
    TaxonomyManage,
    TaxonomyPublish,
    ReadMedia,
    SelectMedia,
    ThemeArchive,
    ManageAccounts,
    ManageSettings,
    ManageProfile,
    AssociateIdentity,
    OwnConnections,
    ManageConnections,
    ReadOperations,
    RunOperations,
    ReadInventory,
    ManageInventory,
    CreateSite,
    ManageAvailability,
}

pub(crate) async fn site_connection(id: Uuid) -> Result<crate::sites::data::Data> {
    connection(Scope::Site(id)).await
}

pub(crate) async fn authorize_site(
    actor: &Principal,
    id: Uuid,
    capability: SiteCapability,
) -> Result<()> {
    let target = Scope::Site(id);
    if actor.scope() == Scope::Control {
        authorize_management(actor, target).await?;
        if let Some(grant) = &actor.delegation {
            grant.admit(actor, id, capability).await?;
        }
        return Ok(());
    }
    if actor.scope() != target {
        return Err(laravel::abort(403));
    }
    let current = actor.current().await?.ok_or_else(|| laravel::abort(403))?;
    if let Some(grant) = &actor.delegation {
        grant.admit(&current, id, capability).await?;
    }
    require_capability(current.grants(), capability)
}

fn require_capability(grants: Grants, capability: SiteCapability) -> Result<()> {
    let allowed = match capability {
        SiteCapability::SelectMedia => grants.can_select_media(),
        SiteCapability::ReadContent => grants.can_read(),
        SiteCapability::EditDraft | SiteCapability::ManageEditLock => grants.can_edit_draft(),
        SiteCapability::AuthorTheme | SiteCapability::ThemeArchive => grants.can_author_theme(),
        SiteCapability::ManageProfile
        | SiteCapability::AssociateIdentity
        | SiteCapability::OwnConnections => true,
        SiteCapability::ReadMedia
        | SiteCapability::ManageAccounts
        | SiteCapability::ManageSettings
        | SiteCapability::ManageConnections
        | SiteCapability::ReadOperations
        | SiteCapability::RunOperations
        | SiteCapability::ReadInventory
        | SiteCapability::ManageInventory
        | SiteCapability::CreateSite
        | SiteCapability::ManageAvailability => grants.administrator,
        SiteCapability::ManageMedia
        | SiteCapability::Publish
        | SiteCapability::PublishContent
        | SiteCapability::TaxonomyManage
        | SiteCapability::TaxonomyPublish
        | SiteCapability::PublishTheme
        | SiteCapability::RecoverEditLock => grants.administrator,
    };
    if allowed {
        Ok(())
    } else {
        Err(laravel::abort(403))
    }
}

/// Read-only owning domain operation. The selected site is freshly admitted
/// by Data (current placement, physical fence, runtime role and RLS, history).
/// A site principal's current account and credential are observed on that
/// same connection before the dependent data read. Control still authorizes
/// independently; shared credentials still resolve in Control. No authority
/// is cached between reads. Never use this to replace mutation admission.
pub(crate) async fn read_site<T>(
    actor: &Principal,
    site: Uuid,
    capability: SiteCapability,
    callback: impl AsyncFnOnce(&db::Connection) -> Result<T>,
) -> Result<T> {
    let target = Scope::Site(site);
    if actor.scope() == Scope::Control {
        authorize_site(actor, site, capability).await?;
    } else if actor.scope() != target || !actor.current_installation() {
        return Err(laravel::abort(403));
    }
    site_connection(site)
        .await?
        .read(async |conn| {
            if actor.scope() == target {
                let current = actor
                    .current_on(conn)
                    .await?
                    .ok_or_else(|| laravel::abort(403))?;
                if let Some(grant) = &actor.delegation {
                    grant.admit(&current, site, capability).await?;
                }
                require_capability(current.grants(), capability)?;
            }
            callback(conn).await
        })
        .await
}

pub(crate) async fn admit_site_mutation(
    actor: &Principal,
    id: Uuid,
    capability: SiteCapability,
) -> Result<()> {
    if !catalog::find(&id.to_string())
        .await?
        .is_some_and(|site| site.enabled)
    {
        return Err(laravel::abort(404));
    }
    authorize_site(actor, id, capability).await
}

pub(crate) async fn host_operator_identity(
    scope: Scope,
    account: i64,
) -> Result<serde_json::Value> {
    let actor = provider::resolve(scope, account)
        .await?
        .ok_or_else(|| Error::msg("No enabled principal for the selected account"))?;
    if !actor.administrator_current().await? {
        return Err(Error::msg(
            "Selected principal is not a current administrator",
        ));
    }
    Ok(serde_json::json!({
        "scope": scope.key(),
        "account": actor.account_id(),
        "credential": actor.credential_id()?
    }))
}

pub(crate) fn site_actor_key(actor: &Principal) -> String {
    let scope = actor.scope();
    let owner = match scope {
        Scope::Control => format!("control:{}", installation()),
        Scope::Site(id) => format!("site:{id}"),
    };
    let key = format!("{owner}:{}", actor.account_id());
    match &actor.delegation {
        Some(grant) => format!("{key}:oauth:{}", grant.key),
        None => key,
    }
}

/// A temporary preview uses the existing authenticated incarnation and current
/// owning grants, never an independent identity or persisted password.
pub(crate) fn preview_identity(actor: &Principal) -> (String, i64) {
    use laravel::auth::Authenticatable;
    (actor.auth_id(), actor.hash_revision())
}
pub(crate) async fn preview_actor(
    scope: Scope,
    account: i64,
    auth: &str,
    revision: i64,
) -> Result<Principal> {
    let actor = provider::resolve(scope, account)
        .await?
        .ok_or_else(|| laravel::abort(410))?;
    if preview_identity(&actor) != (auth.to_owned(), revision) {
        return Err(laravel::abort(410));
    }
    Ok(actor)
}

/// Retain the consenting identity, never a bearer, login cookie or password.
/// Reconstruct the live principal again when admitting a delayed effect.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ScheduledAuthority {
    pub(crate) actor_key: String,
    scope: String,
    account: i64,
    identity: String,
    connection: Option<String>,
}
impl ScheduledAuthority {
    pub(crate) fn of(actor: &Principal) -> Self {
        Self {
            scope: actor.scope().key(),
            account: actor.account_id(),
            actor_key: site_actor_key(actor),
            identity: oauth::identity(actor),
            connection: oauth::connection_id(actor).map(str::to_owned),
        }
    }
    pub(crate) async fn resolve(&self, site: Uuid) -> Result<Principal> {
        let owner = Scope::parse(&self.scope)?;
        let actor = match &self.connection {
            Some(id) => oauth::scheduled_principal(owner, site, id).await?,
            None => provider::resolve(owner, self.account)
                .await?
                .ok_or_else(|| laravel::abort(403))?,
        };
        if actor.account_id() != self.account || oauth::identity(&actor) != self.identity {
            return Err(laravel::abort(403));
        }
        admit_site_mutation(&actor, site, SiteCapability::PublishContent).await?;
        Ok(actor)
    }
}
