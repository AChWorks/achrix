// SPDX-License-Identifier: MPL-2.0
//! Private management handoff. A locator is not a login credential: both
//! native browser sessions and current owning identities must participate.
use super::{Accounts, Principal, connection, provider, shared_sites};
use crate::{
    config::topology::{Scope, parse_id},
    sites::{binding::Binding, ingress::current_management},
};
use laravel::{
    Result,
    auth::{Auth, Authenticatable},
    db,
    session::Session,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) enum SwitchStep {
    Prepare,
    Authorize,
    Complete,
}
impl SwitchStep {
    pub(crate) fn action(self) -> &'static str {
        match self {
            Self::Prepare => "switch-prepare",
            Self::Authorize => "switch-authorize",
            Self::Complete => "switch-complete",
        }
    }
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "switch-prepare" => Some(Self::Prepare),
            "switch-authorize" => Some(Self::Authorize),
            "switch-complete" => Some(Self::Complete),
            _ => None,
        }
    }
}

pub(crate) struct Transition {
    binding: Binding,
    step: SwitchStep,
    locator: Uuid,
}
impl Transition {
    pub(crate) fn url(&self) -> String {
        let mut url = url::Url::parse(&self.binding.address()).expect("verified binding");
        url.query_pairs_mut()
            .append_pair("action", self.step.action());
        // The one-time, session-bound correlation travels in the fragment,
        // not a server URL/query, request log, or native previous_url.
        // The continuation removes it immediately and posts it with native CSRF.
        url.set_fragment(Some(&self.locator.to_string()));
        url.to_string()
    }
}

#[derive(db::FromRow)]
struct Flow {
    id: String,
    source_site: String,
    source_session: String,
    source_account: i64,
    source_auth: String,
    source_revision: i64,
    target_site: String,
    target_session: Option<String>,
    challenge: Option<String>,
    authorized: bool,
}

fn unavailable() -> laravel::Error {
    laravel::abort(410)
}

fn current_site() -> Result<Uuid> {
    match current_management()?.scope {
        Scope::Site(id) => Ok(id),
        Scope::Control => Err(laravel::abort(403)),
    }
}

async fn live_session(site: Uuid, session: &str) -> Result<bool> {
    let scope = Scope::Site(site).connection_name();
    Ok(db::query!(connection(Scope::Control).await?, "SELECT EXISTS(SELECT 1 FROM interactive_sessions WHERE id={session} AND scope={scope} AND expires_at > statement_timestamp())").scalar::<bool>().await?.unwrap_or(false))
}

impl Flow {
    async fn source(&self) -> Result<Principal> {
        let source = parse_id(&self.source_site)?;
        if !live_session(source, &self.source_session).await? {
            return Err(unavailable());
        }
        let actor = provider::resolve(Scope::Site(source), self.source_account)
            .await?
            .filter(Principal::is_shared_site)
            .ok_or_else(unavailable)?;
        if actor.auth_id() != self.source_auth || actor.hash_revision() != self.source_revision {
            return Err(unavailable());
        }
        Ok(actor)
    }

    async fn target(&self, source: &Principal) -> Result<Principal> {
        provider::shared_principal(parse_id(&self.target_site)?, source.credential_id()?)
            .await?
            .filter(|target| source.same_shared_credential(target))
            .ok_or_else(unavailable)
    }

    fn target_bound(&self, target: Uuid, session: &Session) -> bool {
        self.target_site == target.to_string()
            && self.target_session.as_deref() == Some(session.id().as_str())
    }
}

// Each step has a distinct locator; lookup never accepts arbitrary
// redirect addresses or a client-selected source principal.
async fn find(locator: Uuid, initial: bool) -> Result<Flow> {
    let id = locator.to_string();
    let conn = connection(Scope::Control).await?;
    let result = if initial {
        db::query!(conn, "SELECT id::text AS id, source_site::text AS source_site, source_session, source_account, source_auth, source_revision, target_site::text AS target_site, target_session, challenge::text AS challenge, authorized FROM shared_site_switches WHERE id={id}::uuid AND expires_at>statement_timestamp()").select_one_as().await?
    } else {
        db::query!(conn, "SELECT id::text AS id, source_site::text AS source_site, source_session, source_account, source_auth, source_revision, target_site::text AS target_site, target_session, challenge::text AS challenge, authorized FROM shared_site_switches WHERE challenge={id}::uuid AND expires_at>statement_timestamp()").select_one_as().await?
    };
    result.ok_or_else(unavailable)
}

/// Begin only on an explicitly submitted native-authenticated source page.
pub(crate) async fn begin(
    auth: &Auth<Principal>,
    session: &Session,
    target: Uuid,
) -> Result<Transition> {
    let source = current_site()?;
    if source == target {
        return Err(unavailable());
    }
    let actor = auth
        .user()
        .await?
        .filter(Principal::is_shared_site)
        .ok_or_else(|| laravel::abort(403))?;
    if actor.scope() != Scope::Site(source)
        || actor.current().await?.is_none()
        || provider::shared_principal(target, actor.credential_id()?)
            .await?
            .is_none_or(|target| !actor.same_shared_credential(&target))
    {
        return Err(laravel::abort(403));
    }
    let binding = shared_sites::address(target).await?;
    let locator = Uuid::new_v4();
    let id = locator.to_string();
    let source_id = source.to_string();
    let source_scope = actor.scope().connection_name();
    let source_session = session.id();
    let source_account = actor.account_id();
    let source_auth = actor.auth_id();
    let source_revision = actor.hash_revision();
    let target = target.to_string();
    let retained: Option<String> = db::query!(connection(Scope::Control).await?, "INSERT INTO shared_site_switches(id,source_site,source_session,source_account,source_auth,source_revision,target_site,expires_at) SELECT {id}::uuid,{source_id}::uuid,s.id,{source_account},{source_auth},{source_revision},{target}::uuid,s.expires_at FROM interactive_sessions s WHERE s.id={source_session} AND s.scope={source_scope} AND s.expires_at>statement_timestamp() RETURNING id::text").scalar().await?;
    if retained.as_deref() != Some(id.as_str()) {
        return Err(unavailable());
    }
    Ok(Transition {
        binding,
        step: SwitchStep::Prepare,
        locator,
    })
}

/// The target's native CSRF-protected request binds an independent browser
/// session. A fresh target-generated challenge must travel back to the
/// original source session before the handoff can be authorized.
pub(crate) async fn prepare(
    auth: &Auth<Principal>,
    session: &Session,
    locator: Uuid,
) -> Result<Transition> {
    let target = current_site()?;
    let flow = find(locator, true).await?;
    if flow.target_site != target.to_string() || flow.target_session.is_some() {
        return Err(unavailable());
    }
    let source = flow.source().await?;
    let principal = flow.target(&source).await?;
    if let Some(current) = auth.user().await?
        && current.auth_id() != principal.auth_id()
    {
        return Err(laravel::abort_with(409, "Different destination identity"));
    }
    let binding = shared_sites::address(parse_id(&flow.source_site)?).await?;
    let challenge = Uuid::new_v4();
    let challenge_id = challenge.to_string();
    let id = &flow.id;
    let session_id = session.id();
    let scope = Scope::Site(target).connection_name();
    let changed = db::query!(connection(Scope::Control).await?, "UPDATE shared_site_switches f SET target_session=s.id, challenge={challenge_id}::uuid, expires_at=LEAST(f.expires_at,s.expires_at) FROM interactive_sessions s WHERE f.id={id}::uuid AND f.target_session IS NULL AND f.expires_at>statement_timestamp() AND s.id={session_id} AND s.scope={scope} AND s.expires_at>statement_timestamp()").update().await?;
    if changed != 1 {
        return Err(unavailable());
    }
    Ok(Transition {
        binding,
        step: SwitchStep::Authorize,
        locator: challenge,
    })
}

pub(crate) async fn authorize(
    auth: &Auth<Principal>,
    session: &Session,
    locator: Uuid,
) -> Result<Transition> {
    let site = current_site()?;
    let flow = find(locator, false).await?;
    if flow.source_site != site.to_string() || flow.source_session != session.id() {
        return Err(unavailable());
    }
    let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
    let source = flow.source().await?;
    if actor.auth_id() != source.auth_id()
        || actor.hash_revision() != source.hash_revision()
        || actor.current().await?.is_none()
    {
        return Err(unavailable());
    }
    flow.target(&source).await?;
    let target = parse_id(&flow.target_site)?;
    let binding = shared_sites::address(target).await?;
    let id = &flow.id;
    let target_session = flow.target_session.as_deref().ok_or_else(unavailable)?;
    let target_scope = Scope::Site(target).connection_name();
    let challenge = flow.challenge.as_deref().ok_or_else(unavailable)?;
    let changed = db::query!(connection(Scope::Control).await?, "UPDATE shared_site_switches f SET authorized=true WHERE id={id}::uuid AND challenge={challenge}::uuid AND expires_at>statement_timestamp() AND EXISTS(SELECT 1 FROM interactive_sessions WHERE id={target_session} AND scope={target_scope} AND expires_at>statement_timestamp())").update().await?;
    if changed != 1 {
        return Err(unavailable());
    }
    Ok(Transition {
        binding,
        step: SwitchStep::Complete,
        locator,
    })
}

pub(crate) async fn complete(
    auth: &Auth<Principal>,
    session: &Session,
    locator: Uuid,
) -> Result<bool> {
    let target = current_site()?;
    let flow = find(locator, false).await?;
    if !flow.authorized || !flow.target_bound(target, session) {
        return Err(unavailable());
    }
    let source = flow.source().await?;
    let principal = flow.target(&source).await?;
    let current = auth.user().await?;
    if let Some(current) = &current
        && (current.auth_id() != principal.auth_id() || current.current().await?.is_none())
    {
        return Err(laravel::abort_with(409, "Different destination identity"));
    }
    let id = &flow.id;
    let challenge = locator.to_string();
    let target_session = session.id();
    let source_session = &flow.source_session;
    let source_scope = Scope::Site(parse_id(&flow.source_site)?).connection_name();
    let target_scope = Scope::Site(target).connection_name();
    // Single consumption, exact browser-session binding and server expiry.
    // The native guard still performs the only actual session login.
    let consumed = db::query!(connection(Scope::Control).await?, "DELETE FROM shared_site_switches f WHERE f.id={id}::uuid AND f.challenge={challenge}::uuid AND f.authorized AND f.target_session={target_session} AND f.expires_at>statement_timestamp() AND EXISTS(SELECT 1 FROM interactive_sessions WHERE id={source_session} AND scope={source_scope} AND expires_at>statement_timestamp()) AND EXISTS(SELECT 1 FROM interactive_sessions WHERE id={target_session} AND scope={target_scope} AND expires_at>statement_timestamp())").delete().await?;
    if consumed != 1 {
        return Err(unavailable());
    }
    if current.is_none() {
        // The original target row must still be live when the native guard
        // rotates it. A concurrent completed login/logout must win over a
        // stale handoff response rather than receiving a replacement cookie.
        crate::sessions::require_current_rotation(&target_session);
        auth.login(&principal).await?;
        Accounts::confirm_current(auth, principal).await?;
    }
    Ok(current.is_none())
}
