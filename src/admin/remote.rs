// SPDX-License-Identifier: MPL-2.0
//! Connection-owner operations keep their original binding. A selected site
//! changes the administration target, never the logged-in human's profile.
use super::{avatars, operations, overview};
use crate::{
    accounts::{
        self, Grants, Principal, SiteCapability as Cap,
        oauth::{self, SiteAccess},
    },
    config::topology::{Scope, parse_id},
};
use laravel::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, JsonSchema)]
pub(crate) struct Updated {
    updated: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileView {}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Profile {
    owner: String,
    account_id: String,
    login: String,
    account_grants: Grants,
    avatar: String,
}
impl ProfileView {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Profile> {
        oauth::owner_permission(actor, Cap::ManageProfile).await?;
        let account_id = actor.account_id().to_string();
        Ok(Profile {
            owner: avatars::owner(actor.scope(), &account_id),
            login: actor.login().into(),
            account_grants: actor.grants(),
            avatar: avatars::Pictures::open(actor.scope())?.read(&account_id)?,
            account_id,
        })
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Avatar {
    /// Copy owner from profile_view for the connected account.
    owner: String,
    /// Preset number as a string (0–23) or standard base64 of raw 128×128 RGB bytes.
    value: String,
}
impl Avatar {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Updated> {
        oauth::owner_permission(actor, Cap::ManageProfile).await?;
        avatars::update(actor, self.owner, self.value).await?;
        Ok(Updated { updated: true })
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConnectionsList {}
#[derive(Serialize, JsonSchema)]
pub(crate) struct Connections {
    connections: Vec<oauth::Connection>,
    current: Option<String>,
}
impl ConnectionsList {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Connections> {
        oauth::owner_permission(actor, Cap::OwnConnections).await?;
        Ok(Connections {
            connections: oauth::connections(actor).await?,
            current: oauth::connection_id(actor).map(str::to_owned),
        })
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Disconnect {
    /// Grant UUID from connections_list. Check current before disconnecting yourself.
    connection_id: String,
    /// Set true to revoke access and renewal for this grant.
    confirm: bool,
}
impl Disconnect {
    pub(crate) async fn run_owner(self, actor: &Principal) -> Result<Updated> {
        oauth::owner_permission(actor, Cap::OwnConnections).await?;
        if !self.confirm {
            return Err(laravel::abort(422));
        }
        oauth::disconnect(
            actor,
            parse_id(&self.connection_id).map_err(|_| laravel::abort(422))?,
        )
        .await?;
        Ok(Updated { updated: true })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Enable {
    /// Enable connections on this binding, or disable them and revoke its grants.
    enabled: bool,
    /// Required and true when disabling. Omit when enabling.
    confirm: Option<bool>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Register {
    /// Public client to register on this enabled binding.
    client: oauth::Client,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Unregister {
    /// Exact registered ID from the target's connection settings.
    client_id: String,
    /// Set true to remove this client and revoke its grants.
    confirm: bool,
}

impl Settings {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<oauth::Settings> {
        oauth::settings(actor, target).await
    }
}
impl Enable {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<Updated> {
        if !self.enabled && self.confirm != Some(true) {
            return Err(laravel::abort(422));
        }
        oauth::enable(actor, target, self.enabled).await?;
        Ok(Updated { updated: true })
    }
}
impl Register {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<Updated> {
        oauth::register(actor, target, &self.client).await?;
        Ok(Updated { updated: true })
    }
}
impl Unregister {
    async fn apply(self, actor: &Principal, target: Scope) -> Result<Updated> {
        if !self.confirm {
            return Err(laravel::abort(422));
        }
        oauth::unregister(actor, target, &self.client_id).await?;
        Ok(Updated { updated: true })
    }
}
macro_rules! connection_admin {
    ($input:ident,$control:ident,$out:ty) => {
        impl $input {
            pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<$out> {
                let (actor, site) = a.target_actor();
                accounts::admit_site_mutation(actor, site, Cap::ManageConnections).await?;
                self.apply(actor, Scope::Site(site)).await
            }
        }
        #[derive(Deserialize, JsonSchema)]
        #[serde(transparent)]
        pub(crate) struct $control($input);
        impl $control {
            pub(crate) async fn run_owner(self, actor: &Principal) -> Result<$out> {
                oauth::owner_permission(actor, Cap::ManageConnections).await?;
                self.0.apply(actor, Scope::Control).await
            }
        }
    };
}
connection_admin!(Settings, ControlSettings, oauth::Settings);
connection_admin!(Enable, ControlEnable, Updated);
connection_admin!(Register, ControlRegister, Updated);
connection_admin!(Unregister, ControlUnregister, Updated);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Summary {}
impl Summary {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<overview::Overview> {
        let (actor, site) = a.target_actor();
        accounts::admit_site_mutation(actor, site, Cap::ReadContent).await?;
        let allowed =
            async |capability| match accounts::admit_site_mutation(actor, site, capability).await {
                Ok(()) => Ok(true),
                Err(e) if e.status().as_u16() == 403 => Ok(false),
                Err(e) => Err(e),
            };
        overview::projection(
            actor,
            site,
            allowed(Cap::Publish).await?,
            allowed(Cap::PublishContent).await?,
        )
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Status {}
impl Status {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<operations::OperationsView> {
        let (actor, site) = a.target_actor();
        accounts::admit_site_mutation(actor, site, Cap::ReadOperations).await?;
        operations::view(actor, site).await
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    /// Enrolled task UUID from host.tasks in operations_status.
    task: String,
    /// Fresh UUID to identify this review and its subsequent dispatch.
    operation_id: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Apply {
    /// Task UUID returned by host_operation_review.
    task: String,
    /// Reviewed operation UUID. Check operations_status if dispatch is uncertain.
    operation_id: String,
    /// Exact digest from the same review after checking the host impact.
    review_digest: String,
}
async fn host(
    a: SiteAccess<'_>,
    task: String,
    operation: String,
    digest: Option<String>,
) -> Result<operations::HostReview> {
    let (actor, site) = a.target_actor();
    accounts::admit_site_mutation(actor, site, Cap::RunOperations).await?;
    let dispatch = digest.is_some();
    operations::host_action(
        actor,
        site,
        operations::HostRequest {
            task: parse_id(&task).map_err(|_| laravel::abort(422))?,
            operation_id: parse_id(&operation).map_err(|_| laravel::abort(422))?,
            review_digest: digest,
        },
        dispatch,
    )
    .await
}
impl Review {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<operations::HostReview> {
        host(a, self.task, self.operation_id, None).await
    }
}
impl Apply {
    pub(crate) async fn run(self, a: SiteAccess<'_>) -> Result<operations::HostReview> {
        host(a, self.task, self.operation_id, Some(self.review_digest)).await
    }
}
