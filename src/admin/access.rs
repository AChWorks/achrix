// SPDX-License-Identifier: MPL-2.0
//! Administrative inputs for bearer clients. Resolve the acting account
//! and target at the transport boundary, then enter the panel's operations.
use super::avatars;
use crate::{
    accounts::{self, CreationOutcome, Grants, Principal, ReassociationOutcome, oauth::SiteAccess},
    config::topology::{Scope, parse_id},
    sessions::{self, IdlePolicy},
};
use laravel::{Result, hash::Password};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

fn invalid() -> laravel::Error {
    laravel::abort(422)
}
fn uuid(value: &str) -> Result<Uuid> {
    parse_id(value).map_err(|_| invalid())
}
fn number(value: &str) -> Result<i64> {
    value.parse().map_err(|_| invalid())
}

// Keep the two destinations explicit even when the operation body is
// identical. A missing target in Control never defaults to Control itself.
macro_rules! administrative {
    ($site:ident, $control:ident, $output:ty) => {
        impl $site {
            pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<$output> {
                let (actor, site) = a.target_actor();
                self.apply(actor, Scope::Site(site)).await
            }
        }
        #[derive(Deserialize, JsonSchema)]
        #[serde(transparent)]
        pub(crate) struct $control($site);
        impl $control {
            pub(crate) async fn run_owner(self, actor: &Principal) -> Result<$output> {
                self.0.apply(actor, Scope::Control).await
            }
        }
    };
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Accounts {
    accounts: Vec<accounts::AccountSummary>,
    /// Account ID to avatar preset or JPEG data URL.
    pictures: BTreeMap<String, String>,
}

administrative!(List, ControlList, Accounts);
impl List {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<Accounts> {
        let accounts = accounts::list_accounts(actor, target).await?;
        let storage = avatars::Pictures::open(target)?;
        let mut pictures = BTreeMap::new();
        for row in &accounts {
            pictures.insert(row.id.clone(), storage.read(&row.id)?);
        }
        Ok(Accounts { accounts, pictures })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedList {}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Identities {
    identities: Vec<accounts::SharedIdentitySummary>,
}

impl SharedList {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Identities> {
        Ok(Identities {
            identities: accounts::list_shared_identities(actor).await?,
        })
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum CreationStatus {
    Created,
    /// Only a current match, not evidence of the original acknowledgement.
    CurrentStateMatches,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Created {
    /// Account number for local and linked accounts, UUID for a shared identity.
    id: String,
    creation_id: String,
    status: CreationStatus,
}

impl Created {
    fn from_outcome(key: Uuid, result: CreationOutcome<impl ToString>) -> Self {
        let (id, status) = match result {
            CreationOutcome::Created(id) => (id, CreationStatus::Created),
            CreationOutcome::CurrentStateMatches(id) => (id, CreationStatus::CurrentStateMatches),
        };
        Self {
            id: id.to_string(),
            creation_id: key.to_string(),
            status,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NewCredential {
    /// New UUID per intended creation. Keep it for reconciliation.
    creation_id: String,
    /// Nonempty sign-in name unique in the target credential store.
    login: String,
    /// At least 12 characters, within the configured hash input capacity.
    #[schemars(extend("writeOnly" = true))]
    password: String,
    /// Repeat the new password exactly.
    #[schemars(extend("writeOnly" = true))]
    password_confirmation: String,
}

impl NewCredential {
    fn validate(self) -> Result<(Uuid, String, Password)> {
        if self.password != self.password_confirmation {
            return Err(invalid());
        }
        Ok((
            uuid(&self.creation_id)?,
            self.login,
            Password::from(self.password),
        ))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateLocal {
    /// New login details. Retry with the same creation ID and credentials.
    credential: NewCredential,
    /// Initial account permissions for this site or Control.
    grants: Grants,
}

administrative!(CreateLocal, ControlCreate, Created);
impl CreateLocal {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<Created> {
        let (creation_id, login, password) = self.credential.validate()?;
        let outcome = accounts::create_local(
            actor,
            target,
            accounts::CreateAccount {
                creation_id,
                login: &login,
                password: &password,
                grants: self.grants,
            },
        )
        .await?;
        Ok(Created::from_outcome(creation_id, outcome))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(transparent)]
pub(crate) struct CreateShared(NewCredential);

impl CreateShared {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Created> {
        let (creation_id, login, password) = self.0.validate()?;
        let outcome =
            accounts::create_shared_identity(actor, creation_id, &login, &password).await?;
        Ok(Created::from_outcome(creation_id, outcome))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateLinked {
    /// Fresh UUID for membership creation. Retry with the same UUID, identity and grants.
    creation_id: String,
    /// Enabled identity UUID from shared_identities_list.
    shared_id: String,
    /// Initial permissions on the selected site only.
    grants: Grants,
}

impl CreateLinked {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Created> {
        let (actor, site) = a.target_actor();
        let key = uuid(&self.creation_id)?;
        let outcome =
            accounts::create_linked(actor, site, key, uuid(&self.shared_id)?, self.grants).await?;
        Ok(Created::from_outcome(key, outcome))
    }
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Updated {
    saved: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetGrants {
    /// Account number as a string from the target's account list.
    account_id: String,
    /// Complete replacement. Include all permissions to retain.
    grants: Grants,
}

administrative!(SetGrants, ControlGrants, Updated);
impl SetGrants {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<Updated> {
        accounts::set_grants(actor, target, number(&self.account_id)?, self.grants).await?;
        Ok(Updated { saved: true })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recover {
    /// Unlinked site account number as a string from accounts_list.
    account_id: String,
    /// Observed epoch from accounts_list. Keep unchanged on retry.
    epoch: String,
    /// Enabled identity UUID from shared_identities_list.
    shared_id: String,
    /// Set true to give the selected identity access through this account.
    confirmed: bool,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Recovered {
    account_id: String,
    shared_id: String,
    status: ReassociationOutcome,
}

impl Recover {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<Recovered> {
        if !self.confirmed {
            return Err(invalid());
        }
        let (actor, site) = a.target_actor();
        let account_id = number(&self.account_id)?;
        let shared_id = uuid(&self.shared_id)?;
        let status =
            accounts::recover_shared(actor, site, account_id, number(&self.epoch)?, shared_id)
                .await?;
        Ok(Recovered {
            account_id: account_id.to_string(),
            shared_id: shared_id.to_string(),
            status,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Associate {
    /// Password for your current local site login.
    #[schemars(extend("writeOnly" = true))]
    current_password: String,
    /// Sign-in name of the shared identity to use instead.
    shared_login: String,
    /// Password for that shared identity.
    #[schemars(extend("writeOnly" = true))]
    shared_password: String,
    /// Explicitly confirm retirement of the local credential.
    confirmed: bool,
}

impl Associate {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Updated> {
        if !self.confirmed {
            return Err(invalid());
        }
        accounts::associate_delegated(
            actor,
            &Password::from(self.current_password),
            &self.shared_login,
            &Password::from(self.shared_password),
        )
        .await?;
        Ok(Updated { saved: true })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {}

administrative!(Policy, ControlPolicy, IdlePolicy);
impl Policy {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<IdlePolicy> {
        sessions::idle_policy(actor, target).await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetPolicy {
    /// True removes a site override or restores the built-in network default.
    reset: bool,
    /// Positive idle time. Omit or send null when resetting.
    minutes: Option<i32>,
}

administrative!(SetPolicy, ControlSetPolicy, Updated);
impl SetPolicy {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<Updated> {
        if self.reset == self.minutes.is_some() {
            return Err(invalid());
        }
        sessions::set_idle_minutes(actor, target, self.minutes).await?;
        Ok(Updated { saved: true })
    }
}
