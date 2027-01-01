// SPDX-License-Identifier: MPL-2.0
//! Installation-owned OAuth authorization code grants for registered public clients.
//! Site and Control accounts consent only on their own binding. Transport code never receives a Principal.
use super::{Principal, SiteCapability, connection, control_connection, provider};
use crate::{
    config::topology::{Scope, Topology},
    digest,
    editorial::store,
    sites::catalog,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use laravel::{Error, Result, db};
use oxide_auth::code_grant::extensions::Pkce;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

fn denied() -> Error {
    laravel::abort(403)
}
fn unauthorized() -> Error {
    laravel::abort(401)
}
fn invalid() -> Error {
    laravel::abort(400)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Api,
    Mcp,
}

impl Channel {
    fn resource(self, address: &str) -> String {
        let path = match self {
            Self::Api => "api",
            Self::Mcp => "mcp",
        };
        format!("{}/{path}", address.trim_end_matches('/'))
    }
}

async fn address(owner: Scope) -> Result<String> {
    let binding = match owner {
        Scope::Control => laravel::config()
            .section::<Topology>()
            .control_management()
            .cloned()
            .ok_or_else(denied)?,
        Scope::Site(site) => catalog::find(&site.to_string())
            .await?
            .filter(|s| s.enabled)
            .ok_or_else(denied)?
            .management_binding()?,
    };
    if !binding.origin().starts_with("https://") {
        return Err(denied());
    }
    Ok(binding.address())
}

#[derive(Serialize, Deserialize, db::FromRow, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Client {
    /// Unique public client ID on this binding. Use nonempty visible ASCII without spaces.
    pub client_id: String,
    /// One or more exact HTTPS callbacks, or HTTP on a loopback IP. Omit credentials, fragments and
    /// the code, state, iss and error query fields.
    #[db(json)]
    pub redirect_uris: Vec<String>,
}

fn callback(uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    let loopback = matches!(url.host(),Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        || matches!(url.host(),Some(url::Host::Ipv6(ip)) if ip.is_loopback());
    (url.scheme() == "https" || (url.scheme() == "http" && loopback))
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && !uri.contains(['\\', '\r', '\n', '\t', ' '])
        && !url
            .query_pairs()
            .any(|(name, _)| matches!(name.as_ref(), "code" | "state" | "iss" | "error"))
}

pub async fn enable(actor: &Principal, owner: Scope, enabled: bool) -> Result<()> {
    connection(Scope::Control)
        .await?
        .transaction(async |_, tx| {
            super::management::admit(actor, owner, owner).await?;
            super::management::delegated(actor, owner, SiteCapability::ManageConnections).await?;
            let key = owner.key();
            let site = match owner {
                Scope::Control => None,
                Scope::Site(id) => Some(id.to_string()),
            };
            db::query!(
                tx,
                "INSERT INTO oauth_owners(site_id,enabled) VALUES({site}::uuid,{enabled})
            ON CONFLICT(owner_key) DO UPDATE SET enabled=EXCLUDED.enabled"
            )
            .statement()
            .await?;
            if !enabled {
                db::query!(tx, "DELETE FROM oauth_connections WHERE owner_key={key}")
                    .statement()
                    .await?;
            }
            Ok(())
        })
        .await
}

pub async fn register(actor: &Principal, owner: Scope, client: &Client) -> Result<()> {
    let id = &client.client_id;
    if id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_graphic())
        || client.redirect_uris.is_empty()
        || !client.redirect_uris.iter().all(|u| callback(u))
    {
        return Err(invalid());
    }
    let uris = serde_json::to_value(&client.redirect_uris)?;
    connection(Scope::Control).await?.transaction(async |_, tx| {

        super::management::admit(actor, owner, owner).await?;
            super::management::delegated(actor,owner,SiteCapability::ManageConnections).await?;
        let key = owner.key();
        let inserted=db::query!(tx,"INSERT INTO oauth_clients(owner_key,client_id,source,redirect_uris)
                SELECT owner_key,{id},'manual',{uris}::jsonb FROM oauth_owners WHERE owner_key={key} AND enabled
                ON CONFLICT DO NOTHING RETURNING true").scalar::<bool>().await?;
        inserted.ok_or_else(super::conflict)?;
        // A local registration supersedes even a pending CIMD decision.
        clear_reviews(tx, &key, id).await?;
        Ok(())
    }).await
}

async fn clear_reviews(tx: &mut db::Transaction<'_>, key: &str, id: &str) -> Result<()> {
    db::query!(tx,"DELETE FROM oauth_connections WHERE owner_key={key} AND client_id={id} AND code_digest IS NULL")
       .statement().await?;
    Ok(())
}

pub async fn unregister(actor: &Principal, owner: Scope, id: &str) -> Result<()> {
    connection(Scope::Control)
        .await?
        .transaction(async |_, tx| {
            super::management::admit(actor, owner, owner).await?;
            super::management::delegated(actor, owner, SiteCapability::ManageConnections).await?;
            let key = owner.key();
            clear_reviews(tx, &key, id).await?;
            db::query!(
                tx,
                "DELETE FROM oauth_clients WHERE owner_key={key} AND client_id={id}"
            )
            .statement()
            .await?;
            Ok(())
        })
        .await
}

pub(super) fn identity(actor: &Principal) -> String {
    use laravel::auth::Authenticatable;
    let (auth, revision) = (actor.auth_id(), actor.hash_revision());
    digest::bytes(format!("{auth}|{revision}|{}", actor.creation_id()).as_bytes())
}

fn secret() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::msg("OAuth randomness unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[derive(Serialize, Deserialize)]
pub struct Authorization {
    pub client_id: String,
    pub redirect_uri: String,
    pub resource: String,
    pub scope: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
}

mod metadata;
pub(crate) mod operations;
pub(crate) use metadata::supports_public;

// One vocabulary for OAuth discovery, consent, token exchange and admission.
// Owner operations and site operations both require their explicit grants.
pub(crate) const SCOPES: &[(&str, SiteCapability, &str)] = &[
    (
        "content:read",
        SiteCapability::ReadContent,
        "Read private content",
    ),
    (
        "draft:write",
        SiteCapability::EditDraft,
        "Save, duplicate, trash and restore drafts and inspect own receipts",
    ),
    (
        "media:manage",
        SiteCapability::ManageMedia,
        "Manage site Media",
    ),
    (
        "content:publish",
        SiteCapability::PublishContent,
        "Publish a saved revision, schedule posts and manage the site publication time zone",
    ),
    (
        "theme:author",
        SiteCapability::AuthorTheme,
        "Read, author and preview Themes",
    ),
    (
        "theme:publish",
        SiteCapability::PublishTheme,
        "Activate one exact Theme revision",
    ),
    (
        "taxonomy:manage",
        SiteCapability::TaxonomyManage,
        "Manage site categories and tags",
    ),
    (
        "taxonomy:publish",
        SiteCapability::TaxonomyPublish,
        "Publish reviewed category and tag changes",
    ),
    (
        "publication:manage",
        SiteCapability::Publish,
        "Review and publish entire batches, including Themes, public settings and withdrawals",
    ),
    (
        "locks:manage",
        SiteCapability::ManageEditLock,
        "Acquire and release editing locks",
    ),
    (
        "locks:recover",
        SiteCapability::RecoverEditLock,
        "Recover other editors’ locks",
    ),
    (
        "media:read",
        SiteCapability::SelectMedia,
        "Select prepared images. Administrators can also read private originals.",
    ),
    (
        "theme:archive",
        SiteCapability::ThemeArchive,
        "Import and export Theme code and assets, including executable scripts",
    ),
    (
        "accounts:manage",
        SiteCapability::ManageAccounts,
        "Manage accounts and permissions, including administrators and recovery",
    ),
    (
        "settings:manage",
        SiteCapability::ManageSettings,
        "Manage session lifetimes and image optimization settings",
    ),
    (
        "profile:manage",
        SiteCapability::ManageProfile,
        "Read my profile and change my picture",
    ),
    (
        "profile:associate",
        SiteCapability::AssociateIdentity,
        "Link my local account using proof of both logins",
    ),
    (
        "connections:own",
        SiteCapability::OwnConnections,
        "Inspect and disconnect my connections",
    ),
    (
        "connections:manage",
        SiteCapability::ManageConnections,
        "Enable or disable connections and manage OAuth clients",
    ),
    (
        "operations:read",
        SiteCapability::ReadOperations,
        "Inspect site health and available host tasks",
    ),
    (
        "operations:run",
        SiteCapability::RunOperations,
        "Review and execute enrolled host tasks, including installation-wide changes",
    ),
    (
        "inventory:read",
        SiteCapability::ReadInventory,
        "Read shared Control groups and operational summaries of active sites",
    ),
    (
        "inventory:manage",
        SiteCapability::ManageInventory,
        "Create, edit and delete shared Control groups and organize active sites",
    ),
    (
        "sites:create",
        SiteCapability::CreateSite,
        "Review host-prepared storage and register new sites in Control",
    ),
    (
        "sites:availability",
        SiteCapability::ManageAvailability,
        "List, disable and reactivate sites, including public delivery",
    ),
];

pub(crate) fn scopes(
    owner: Scope,
) -> impl Iterator<Item = &'static (&'static str, SiteCapability, &'static str)> {
    SCOPES.iter().filter(move |(_, c, _)| match c {
        SiteCapability::AssociateIdentity => owner != Scope::Control,
        SiteCapability::ReadInventory
        | SiteCapability::ManageInventory
        | SiteCapability::CreateSite
        | SiteCapability::ManageAvailability => owner == Scope::Control,
        _ => true,
    })
}
pub(crate) fn available(actor: &Principal) -> Vec<&'static str> {
    scopes(actor.scope())
        .filter(|(s, _, _)| can_consent(actor, s))
        .map(|(s, _, _)| *s)
        .collect()
}
pub(crate) async fn owner_permission(actor: &Principal, capability: SiteCapability) -> Result<()> {
    if let Some(grant) = &actor.delegation {
        grant.admit_owner(actor, capability).await?;
    }
    Ok(())
}

fn parse_scope(scope: &str) -> Result<String> {
    let mut names = Vec::new();
    for name in scope.split(' ') {
        if !SCOPES.iter().any(|(known, _, _)| *known == name) {
            return Err(invalid());
        }
        if !names.contains(&name) {
            names.push(name)
        }
    }
    Ok(names.join(" "))
}

// Browser clients can start with the complete advertised scope list before
// sign-in. Only show permissions that this account could actually grant.
// Keep the exact-consent helper and the decision path strict.
pub(crate) fn offered_scope(owner: Scope, requested: &str, available: &[&str]) -> Result<String> {
    let offered = if requested == "full" {
        available.join(" ")
    } else {
        let requested = parse_scope(requested)?;
        let mut offered = Vec::new();
        for name in requested.split(' ') {
            if !scopes(owner).any(|(known, _, _)| *known == name) {
                return Err(invalid());
            }
            if available.contains(&name) {
                offered.push(name);
            }
        }
        offered.join(" ")
    };
    if offered.is_empty() {
        return Err(denied());
    }
    Ok(offered)
}

fn permits(scope: &str, capability: SiteCapability) -> bool {
    // The same read consent covers the account's own Media access.
    // Private originals still require the live administrator check.
    let requested = match capability {
        SiteCapability::ReadMedia => SiteCapability::SelectMedia,
        other => other,
    };
    SCOPES
        .iter()
        .any(|(name, cap, _)| *cap == requested && scope.split(' ').any(|s| s == *name))
}

fn challenge(method: &str, value: &str) -> Result<String> {
    if !URL_SAFE_NO_PAD.decode(value).is_ok_and(|v| v.len() == 32) {
        return Err(invalid());
    }
    Pkce::required()
        .challenge(Some(method.into()), Some(value.into()))
        .ok()
        .flatten()
        .and_then(|v| v.into_private_value().ok().flatten())
        .ok_or_else(invalid)
}

fn verify(method: String, verifier: &str) -> Result<()> {
    if !(43..=128).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    {
        return Err(invalid());
    }
    Pkce::required()
        .verify(
            Some(oxide_auth::primitives::grant::Value::private(Some(method))),
            Some(verifier.into()),
        )
        .map_err(|_| invalid())
}

/// Called only after interactive consent to this exact request.
pub async fn consent(actor: &Principal, request: &Authorization) -> Result<String> {
    let review = review(actor, request).await?;
    decide(actor, request, &review.id, true, None)
        .await?
        .ok_or_else(denied)
}

pub(crate) async fn enabled(owner: Scope) -> Result<bool> {
    let key = owner.key();
    Ok(db::query!(
        control_connection().await?,
        "SELECT enabled FROM oauth_owners WHERE owner_key={key}"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false))
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Settings {
    pub(crate) enabled: bool,
    clients: Vec<Client>,
    /// Installation policy for HTTPS client metadata, independent of manual registration.
    cimd_https: crate::outbound::Mode,
    /// Installation policy for temporary attachment URLs, independent of inline uploads.
    file_https: crate::outbound::Mode,
}
pub(crate) async fn settings(actor: &Principal, owner: Scope) -> Result<Settings> {
    super::authorize_management(actor, owner).await?;
    super::management::delegated(actor, owner, SiteCapability::ManageConnections).await?;
    let active = enabled(owner).await?;
    let key = owner.key();
    let clients=db::query!(control_connection().await?, "SELECT client_id, redirect_uris FROM oauth_clients WHERE owner_key={key} ORDER BY client_id").select_as::<Client>().await?;
    Ok(Settings {
        enabled: active,
        clients,
        cimd_https: crate::outbound::Purpose::Metadata.mode(),
        file_https: crate::outbound::Purpose::File.mode(),
    })
}

fn can_consent(actor: &Principal, scope: &str) -> bool {
    let grants = actor.grants();
    (actor.scope() != Scope::Control || grants.administrator)
        && scope.split(' ').all(|name| {
            scopes(actor.scope()).any(|(known, cap, _)| {
                *known == name
                    && (*cap != SiteCapability::AssociateIdentity || actor.is_local_site())
                    && super::require_capability(grants, *cap).is_ok()
            })
        })
}

pub(crate) struct Review {
    pub(crate) id: String,
    pub(crate) renewable: bool,
}

struct Registration {
    automatic: bool,
    renewable: bool,
}

// Check enrollment before any network access. Never fall back to CIMD for a
// locally registered ID, even if the requested redirect is different.
// Repeat discovery at the decision so a withdrawn callback cannot receive a
// response. Do not hold a transaction or the Control mutation gate over TLS.
async fn registration(
    owner: Scope,
    request: &Authorization,
    review: Option<&str>,
) -> Result<Registration> {
    let key = owner.key();
    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let automatic = db::query!(
        control_connection().await?,
        "SELECT COALESCE(c.source,'cimd')='cimd'
         FROM oauth_owners o LEFT JOIN oauth_clients c ON c.owner_key=o.owner_key AND c.client_id={client}
         WHERE o.owner_key={key} AND o.enabled
           AND (c.source IS NULL OR c.source='cimd' OR (c.source='manual' AND jsonb_exists(c.redirect_uris,{redirect})))
           AND ({review}::uuid IS NULL OR EXISTS (SELECT 1 FROM oauth_connections g
                 WHERE g.id={review}::uuid AND g.owner_key=o.owner_key AND g.client_id={client}
                   AND g.code_digest IS NULL AND g.expires_at>clock_timestamp()))"
    )
    .scalar::<bool>()
    .await?
    .ok_or_else(|| if review.is_some() { super::conflict() } else { denied() })?;
    let renewable = !automatic || metadata::verify(request).await?;
    Ok(Registration {
        automatic,
        renewable,
    })
}

pub(crate) async fn review(actor: &Principal, request: &Authorization) -> Result<Review> {
    let owner = actor.scope();
    let scope = parse_scope(&request.scope)?;
    let challenge = challenge(&request.code_challenge_method, &request.code_challenge)?;

    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let resource = &request.resource;
    let binding = address(owner).await?;
    if ![Channel::Api, Channel::Mcp]
        .iter()
        .any(|c| c.resource(&binding) == *resource)
    {
        return Err(invalid());
    }
    // Grants may have changed since sign-in. Check live rights before
    // remote I/O and again in the transaction that records this review.
    let current = actor.current().await?.ok_or_else(denied)?;
    if !can_consent(&current, &scope) {
        return Err(denied());
    }
    let Registration {
        automatic,
        renewable,
    } = registration(owner, request, None).await?;
    connection(Scope::Control).await?.transaction(async |_, tx| {
        if address(owner).await? != binding {
            return Err(invalid());
        }
        let current = actor.current().await?.ok_or_else(denied)?;
        if !can_consent(&current,&scope) {
            return Err(denied());
        }
        let account = current.account_id();
        let identity = identity(&current);
        let id = Uuid::new_v4().to_string();
        let key = owner.key();
        // Serialize pending reviews with owner disable and revocation.
        db::query!(tx,"SELECT enabled FROM oauth_owners WHERE owner_key={key} AND enabled FOR SHARE")
            .scalar::<bool>().await?.ok_or_else(denied)?;
        db::query!(
            tx,
            "DELETE FROM oauth_connections WHERE owner_key={key} AND COALESCE(grant_expires_at,expires_at)<=clock_timestamp()"
        )
        .statement()
        .await?;
        db::query!(tx,"INSERT INTO oauth_connections(id,owner_key,client_id,resource,account_id,identity_digest,
                    scope,redirect_uri,code_digest,challenge,expires_at,renewable)
                SELECT {id}::uuid,s.owner_key,{client},{resource},{account},{identity},{scope},{redirect},NULL,{challenge},clock_timestamp()+interval '5 minutes',{renewable}
                FROM oauth_owners s LEFT JOIN oauth_clients c ON c.owner_key=s.owner_key AND c.client_id={client}
                WHERE s.owner_key={key} AND s.enabled
                AND CASE WHEN {automatic} THEN COALESCE(c.source,'cimd')='cimd'
                    ELSE c.source='manual' AND jsonb_exists(c.redirect_uris,{redirect}) END
                RETURNING true").scalar::<bool>().await?.ok_or_else(denied)?;
        Ok(Review{id,renewable})
    }).await
}

// A session identifies the reviewed request, but is not a single-use store.
// The row changes state once, even when two tabs submit the same decision.
pub(crate) async fn decide(
    actor: &Principal,
    request: &Authorization,
    id: &str,
    allow: bool,
    selection: Option<&str>,
) -> Result<Option<String>> {
    let owner = actor.scope();
    let scope = parse_scope(&request.scope)?;
    let selected = if allow {
        parse_scope(selection.unwrap_or(&scope))?
    } else {
        scope.clone()
    };
    if !selected
        .split(' ')
        .all(|s| scope.split(' ').any(|v| v == s))
    {
        return Err(denied());
    }
    let challenge = challenge(&request.code_challenge_method, &request.code_challenge)?;
    let resource = &request.resource;
    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let Registration {
        automatic,
        renewable,
    } = registration(owner, request, Some(id)).await?;
    connection(Scope::Control).await?.transaction(async |_,tx|{
        let address=address(owner).await?;
        if ![Channel::Api,Channel::Mcp].iter().any(|c|c.resource(&address)==*resource){return Err(denied())}
        let current=actor.current().await?.ok_or_else(denied)?;
        if allow && !can_consent(&current,&selected){return Err(denied())}
        let identity=identity(&current);
        let key = owner.key();
        db::query!(tx,"SELECT enabled FROM oauth_owners WHERE owner_key={key} AND enabled FOR SHARE").scalar::<bool>().await?.ok_or_else(denied)?;
        db::query!(tx,"SELECT true FROM oauth_connections WHERE id={id}::uuid AND owner_key={key}
            AND identity_digest={identity} AND client_id={client} AND redirect_uri={redirect}
            AND resource={resource} AND scope={scope} AND challenge={challenge}
            AND code_digest IS NULL AND expires_at>clock_timestamp()
            AND (NOT {allow} OR renewable={renewable}) FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(super::conflict)?;
        if !allow{
            db::query!(tx,"DELETE FROM oauth_connections WHERE id={id}::uuid").statement().await?;
            return Ok(None)
        }
        if automatic {
            // Keep the client identity stable across consent and rotation.
            // The callback here is for administration only; a new review
            // always requires fresh metadata for the exact pair.
            let uris=serde_json::json!([redirect]);
            db::query!(tx,"INSERT INTO oauth_clients(owner_key,client_id,source,redirect_uris)
                VALUES({key},{client},'cimd',{uris}::jsonb)
                ON CONFLICT(owner_key,client_id) DO UPDATE SET redirect_uris=EXCLUDED.redirect_uris
                WHERE oauth_clients.source='cimd' RETURNING true")
                .scalar::<bool>().await?.ok_or_else(super::conflict)?;
        }
        let code=secret()?;
        let hash=digest::bytes(code.as_bytes());
        db::query!(tx,"UPDATE oauth_connections SET scope={selected},code_digest={hash}, expires_at=clock_timestamp()+interval '5 minutes' WHERE id={id}::uuid").statement().await?;
        Ok(Some(code))
    }).await
}

#[derive(Deserialize)]
pub struct Exchange {
    pub code: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub resource: String,
    pub code_verifier: String,
}

#[derive(Deserialize)]
pub struct Refresh {
    pub refresh_token: String,
    pub client_id: String,
    pub resource: Option<String>,
    pub scope: Option<String>,
}

#[derive(Serialize)]
pub struct Token {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i32,
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token_expires_in: Option<i64>,
}

#[derive(db::FromRow)]
struct AuthorizationGrant {
    id: String,
    challenge: String,
    used: bool,
    account_id: i64,
    identity_digest: String,
    resource: String,
    scope: String,
    renewable: bool,
}

const ACCESS_MINUTES: i32 = 60;

pub(crate) async fn refresh_minutes(owner: Scope) -> Result<i32> {
    Ok(crate::sessions::effective_idle_minutes(owner)
        .await?
        .max(ACCESS_MINUTES))
}

pub async fn exchange(owner: Scope, request: &Exchange) -> Result<Token> {
    let hash = digest::bytes(request.code.as_bytes());
    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let resource = &request.resource;
    control_connection()
        .await?
        .transaction(async |tx| {
            let key = owner.key();
            let grant: AuthorizationGrant = db::query!(
                tx,
                "SELECT id::text AS id,challenge,token_digest IS NOT NULL AS used,
                    account_id,identity_digest,resource,scope,renewable
                FROM oauth_connections WHERE owner_key={key} AND code_digest={hash}
                AND client_id={client} AND redirect_uri={redirect} AND resource={resource}
                AND COALESCE(grant_expires_at,expires_at)>clock_timestamp() FOR UPDATE"
            )
            .select_one_as()
            .await?
            .ok_or_else(invalid)?;
            verify(grant.challenge.clone(), &request.code_verifier)?;
            issue(tx, owner, grant, None).await
        })
        .await?
        .ok_or_else(invalid)
}

pub async fn refresh(owner: Scope, request: &Refresh) -> Result<Token> {
    let hash = digest::bytes(request.refresh_token.as_bytes());
    let client = &request.client_id;
    let key = owner.key();
    control_connection()
        .await?
        .transaction(async |tx| {
            // The digest-to-connection association is immutable. Lock the
            // connection, then compare against its current digest, so two
            // simultaneous uses also detect reuse after the winner commits.
            let grant: AuthorizationGrant = db::query!(
                tx,
                "SELECT g.id::text AS id,g.challenge,g.refresh_digest<>{hash} AS used,
                    g.account_id,g.identity_digest,g.resource,g.scope,g.renewable
                FROM oauth_refresh_tokens r JOIN oauth_connections g ON g.id=r.connection_id
                WHERE r.digest={hash} AND g.owner_key={key} AND g.client_id={client}
                AND g.grant_expires_at>clock_timestamp() FOR UPDATE OF g"
            )
            .select_one_as()
            .await?
            .ok_or_else(invalid)?;
            if request
                .resource
                .as_ref()
                .is_some_and(|r| r != &grant.resource)
            {
                return Err(invalid());
            }
            issue(tx, owner, grant, request.scope.as_deref()).await
        })
        .await?
        .ok_or_else(invalid)
}

// Called under the connection row lock. Report replay outside the transaction
// so revocation, including preview and refresh cleanup, commits on rejection.
async fn issue(
    tx: &mut db::Transaction<'_>,
    owner: Scope,
    grant: AuthorizationGrant,
    requested_scope: Option<&str>,
) -> Result<Option<Token>> {
    let id = &grant.id;
    if grant.used {
        db::query!(tx, "DELETE FROM oauth_connections WHERE id={id}::uuid")
            .statement()
            .await?;
        return Ok(None);
    }
    let binding = address(owner).await?;
    if ![Channel::Api, Channel::Mcp]
        .iter()
        .any(|c| c.resource(&binding) == grant.resource)
    {
        return Err(invalid());
    }
    let invalid_scope = || laravel::abort_with(400, "invalid_scope");
    let scope =
        parse_scope(requested_scope.unwrap_or(&grant.scope)).map_err(|_| invalid_scope())?;
    if !scope
        .split(' ')
        .all(|s| grant.scope.split(' ').any(|allowed| s == allowed))
    {
        return Err(invalid_scope());
    }
    provider::resolve(owner, grant.account_id)
        .await?
        .filter(|p| valid_account(p, &grant.identity_digest) && can_consent(p, &scope))
        .ok_or_else(invalid)?;
    let (refresh_token, minutes) = if grant.renewable {
        (Some(secret()?), Some(refresh_minutes(owner).await?))
    } else {
        (None, None)
    };
    let refresh_hash = refresh_token.as_ref().map(|s| digest::bytes(s.as_bytes()));
    let access_token = secret()?;
    let token = digest::bytes(access_token.as_bytes());
    let expires_in = ACCESS_MINUTES * 60;
    db::query!(
        tx,
        "UPDATE oauth_connections SET token_digest={token},access_scope={scope},
            expires_at=statement_timestamp()+make_interval(secs=>{expires_in}::int),
            refresh_digest={refresh_hash},
            grant_expires_at=statement_timestamp()+make_interval(mins=>{minutes}::int)
        WHERE id={id}::uuid AND COALESCE(grant_expires_at,expires_at)>clock_timestamp()
        RETURNING true"
    )
    .scalar::<bool>()
    .await?
    .ok_or_else(invalid)?;
    if let Some(hash) = refresh_hash {
        db::query!(
            tx,
            "INSERT INTO oauth_refresh_tokens(digest,connection_id) VALUES({hash},{id}::uuid)"
        )
        .statement()
        .await?;
    }
    Ok(Some(Token {
        access_token,
        token_type: "Bearer",
        expires_in,
        scope,
        refresh_token,
        refresh_token_expires_in: minutes.map(|m| i64::from(m) * 60),
    }))
}

// Revoke only this client's matching connection on this binding. Unknown
// tokens and already completed revocations have the same response (RFC 7009).
pub(crate) async fn revoke(owner: Scope, client: &str, token: &str) -> Result<()> {
    let key = owner.key();
    let hash = digest::bytes(token.as_bytes());
    db::query!(
        control_connection().await?,
        "DELETE FROM oauth_connections WHERE owner_key={key} AND client_id={client}
        AND ((token_digest={hash} AND expires_at>clock_timestamp()) OR id IN
            (SELECT connection_id FROM oauth_refresh_tokens WHERE digest={hash}))"
    )
    .statement()
    .await?;
    Ok(())
}

#[derive(Serialize, db::FromRow, schemars::JsonSchema)]
pub struct Connection {
    pub id: String,
    pub client_id: String,
    pub resource: String,
    pub scope: String,
    pub expires_at: String,
    pub pending: bool,
}

pub async fn connections(actor: &Principal) -> Result<Vec<Connection>> {
    let owner = actor.scope();
    address(owner).await?;
    let current = actor.current().await?.ok_or_else(denied)?;
    let key = owner.key();
    let account = current.account_id();
    let identity = identity(&current);
    db::query!(
        control_connection().await?,
        r#"SELECT id::text AS id,client_id,resource,scope,token_digest IS NULL AS pending,
        to_char(COALESCE(grant_expires_at,expires_at) AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS expires_at
        FROM oauth_connections WHERE owner_key={key} AND account_id={account}
        AND identity_digest={identity} AND code_digest IS NOT NULL AND COALESCE(grant_expires_at,expires_at)>clock_timestamp()
        ORDER BY client_id,resource,id"#
    )
    .select_as()
    .await
}

pub async fn disconnect(actor: &Principal, id: Uuid) -> Result<()> {
    let owner = actor.scope();
    let id = id.to_string();
    let key = owner.key();
    connection(Scope::Control).await?.transaction(async |_, tx|{
        // A queued disconnect must lose authority if its own bearer was
        // rotated or revoked before entering the Control mutation gate.
        owner_permission(actor, SiteCapability::OwnConnections).await?;
        let current = actor.current().await?.ok_or_else(denied)?;
        let account = current.account_id();
        let identity = identity(&current);
        db::query!(tx,"DELETE FROM oauth_connections WHERE owner_key={key} AND account_id={account} AND identity_digest={identity} AND id={id}::uuid
                RETURNING true").scalar::<bool>().await?.ok_or_else(denied)?;
        Ok(())
    }).await
}

#[derive(Clone)]
enum Proof {
    Bearer { resource: String, digest: String },
    Scheduled { connection: String, target: Uuid },
}

#[derive(Clone)]
pub(super) struct Delegation {
    connection_id: String,
    proof: Proof,
    pub(super) key: String,
}

#[derive(db::FromRow)]
struct Grant {
    connection_id: String,
    renewable: bool,
    account_id: i64,
    identity_digest: String,
    registration: String,
    resource: String,
    scope: String,
}

fn valid_account(actor: &Principal, expected: &str) -> bool {
    (actor.scope() != Scope::Control || actor.grants().administrator) && identity(actor) == expected
}

async fn lookup(owner: Scope, proof: &Proof) -> Result<Grant> {
    let key = owner.key();
    let (token, id) = match proof {
        Proof::Bearer { digest, .. } => (Some(digest.as_str()), None),
        Proof::Scheduled { connection, .. } => (None, Some(connection.as_str())),
    };
    let grant: Grant = db::query!(
        control_connection().await?,
        "SELECT g.id::text AS connection_id,g.renewable,g.account_id,g.identity_digest,c.registration::text AS registration,g.resource,
         CASE WHEN {id}::uuid IS NULL THEN g.access_scope ELSE g.scope END AS scope
        FROM oauth_connections g JOIN oauth_clients c USING(owner_key,client_id) JOIN oauth_owners o USING(owner_key) LEFT JOIN sites s ON s.id=o.site_id
        WHERE o.owner_key={key} AND o.enabled AND g.token_digest IS NOT NULL
        AND (g.id={id}::uuid OR (g.token_digest={token} AND g.expires_at>clock_timestamp()))
        AND COALESCE(g.grant_expires_at,g.expires_at)>clock_timestamp()
        AND (o.site_id IS NULL OR (s.enabled AND g.resource IN (s.management_origin || rtrim(s.management_base_path,'/') || '/mcp',
                          s.management_origin || rtrim(s.management_base_path,'/') || '/api')))"
    )
    .select_one_as()
    .await?
    .ok_or_else(unauthorized)?;
    let bound = match proof {
        Proof::Bearer { resource, .. } => *resource == grant.resource,
        Proof::Scheduled { .. } => {
            let binding = address(owner).await?;
            [Channel::Api, Channel::Mcp]
                .iter()
                .any(|c| c.resource(&binding) == grant.resource)
        }
    };
    if !bound {
        return Err(unauthorized());
    }
    Ok(grant)
}

impl Delegation {
    pub(super) async fn admit_owner(
        &self,
        actor: &Principal,
        capability: SiteCapability,
    ) -> Result<()> {
        let current = actor.current().await?.ok_or_else(unauthorized)?;
        if !matches!(self.proof, Proof::Bearer { .. })
            || !permits(&self.current(&current).await?.scope, capability)
        {
            return Err(denied());
        }
        super::require_capability(current.grants(), capability)
    }

    async fn current(&self, actor: &Principal) -> Result<Grant> {
        let grant = lookup(actor.scope(), &self.proof).await?;
        if grant.account_id != actor.account_id() || !valid_account(actor, &grant.identity_digest) {
            return Err(unauthorized());
        }
        Ok(grant)
    }

    pub(super) async fn admit(
        &self,
        actor: &Principal,
        site: Uuid,
        capability: SiteCapability,
    ) -> Result<()> {
        if let Proof::Scheduled { target, .. } = &self.proof
            && *target != site
        {
            return Err(denied());
        }
        if actor.scope() == Scope::Control
            && !catalog::find(&site.to_string())
                .await?
                .is_some_and(|s| s.enabled)
        {
            return Err(laravel::abort(404));
        }
        let grant = self.current(actor).await?;
        if permits(&grant.scope, capability) {
            Ok(())
        } else {
            Err(denied())
        }
    }
}

/// The only external operation surface. A bearer cannot become a login session.
pub struct Access {
    actor: Principal,
    // Only for discovery. Authorization continues to resolve the live grant.
    bearer_scope: String,
    pub(crate) renewable: bool,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Destination {
    pub site_id: String,
    pub public_url: String,
}

pub struct SiteAccess<'a> {
    actor: &'a Principal,
    site: Uuid,
}

impl Access {
    pub(crate) fn owner(&self) -> &Principal {
        &self.actor
    }

    pub async fn authenticate(owner: Scope, channel: Channel, bearer: &str) -> Result<Self> {
        let resource = channel.resource(&address(owner).await?);
        let token = digest::bytes(bearer.as_bytes());
        Self::resolve(
            owner,
            Proof::Bearer {
                resource,
                digest: token,
            },
        )
        .await
    }

    async fn resolve(owner: Scope, proof: Proof) -> Result<Self> {
        let grant = lookup(owner, &proof).await?;
        let mut actor = provider::resolve(owner, grant.account_id)
            .await?
            .filter(|p| valid_account(p, &grant.identity_digest))
            .ok_or_else(unauthorized)?;
        // Same account/client/resource can reconcile an ambiguous save after
        // reauthorization, without opening browser or other clients' receipts.
        // Credential revisions and account epochs invalidate grants, not effects.
        let key = digest::bytes(&serde_json::to_vec(&(
            &grant.registration,
            &grant.resource,
            actor.creation_id(),
        ))?);
        actor.delegation = Some(Delegation {
            connection_id: grant.connection_id,
            proof,
            key,
        });
        Ok(Self {
            actor,
            bearer_scope: grant.scope,
            renewable: grant.renewable,
        })
    }

    pub(crate) fn effective_scopes(&self) -> Vec<&'static str> {
        available(&self.actor)
            .into_iter()
            .filter(|name| {
                self.bearer_scope
                    .split_ascii_whitespace()
                    .any(|s| s == *name)
            })
            .collect()
    }

    pub async fn sites(&self) -> Result<Vec<Destination>> {
        let actor = &self.actor;
        if actor.scope() != Scope::Control {
            return Err(denied());
        }
        actor
            .delegation
            .as_ref()
            .ok_or_else(denied)?
            .current(actor)
            .await?;
        catalog::inventory(actor)
            .await?
            .into_iter()
            .filter(|s| s.enabled)
            .map(|s| {
                Ok(Destination {
                    public_url: s.public_binding()?.address(),
                    site_id: s.id,
                })
            })
            .collect()
    }

    pub fn target(&self, requested: Option<Uuid>) -> Result<SiteAccess<'_>> {
        let site = match (self.actor.scope(), requested) {
            (Scope::Site(site), None) | (Scope::Control, Some(site)) => site,
            _ => return Err(invalid()),
        };
        Ok(SiteAccess {
            actor: &self.actor,
            site,
        })
    }
}

impl SiteAccess<'_> {
    pub(crate) fn target_actor(&self) -> (&Principal, Uuid) {
        (self.actor, self.site)
    }
    pub(crate) async fn taxonomy(
        &self,
        op: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value> {
        crate::integrations::taxonomy_operation(self.actor, self.site, op, input).await
    }
    pub(crate) async fn filtered(
        &self,
        kind: store::Kind,
        after: Option<&str>,
        size: i64,
        filter: store::Filter<'_>,
    ) -> Result<store::Page<store::Summary>> {
        store::filtered_list(self.actor, self.site, kind, after, size, filter).await
    }
    pub async fn list(
        &self,
        kind: store::Kind,
        after: Option<&str>,
        size: i64,
        search: &str,
        status: &str,
    ) -> Result<store::Page<store::Summary>> {
        self.filtered(
            kind,
            after,
            size,
            store::Filter {
                search,
                status,
                term_id: None,
                block_id: None,
            },
        )
        .await
    }

    pub async fn open(&self, id: &str, revision: Option<&str>) -> Result<store::Revision> {
        super::read_site(
            self.actor,
            self.site,
            SiteCapability::ReadContent,
            async |conn| store::exact_revision(conn, id, revision).await,
        )
        .await
    }

    pub async fn save(&self, draft: store::Draft) -> Result<store::SaveOutcome> {
        store::save(self.actor, self.site, draft).await
    }

    pub async fn receipt(&self, operation: &str) -> Result<Option<store::Receipt>> {
        store::receipt(self.actor, self.site, operation).await
    }
}

pub(crate) fn connection_id(actor: &Principal) -> Option<&str> {
    actor.delegation.as_ref().map(|g| g.connection_id.as_str())
}

// Resolve only a retained preview's grant. Never elevate it to a login.
pub(crate) async fn preview_principal(owner: Scope, site: Uuid, id: &str) -> Result<Principal> {
    if owner != Scope::Control && owner != Scope::Site(site) {
        return Err(denied());
    }
    let key = owner.key();
    #[derive(db::FromRow)]
    struct Source {
        resource: String,
        token: String,
    }
    let row:Source=db::query!(control_connection().await?,"SELECT resource,token_digest AS token FROM oauth_connections WHERE id={id}::uuid AND owner_key={key} AND token_digest IS NOT NULL AND expires_at>clock_timestamp()").select_one_as().await?.ok_or_else(||laravel::abort(410))?;
    let binding = address(owner).await?;
    if ![Channel::Api, Channel::Mcp]
        .iter()
        .any(|c| c.resource(&binding) == row.resource)
    {
        return Err(denied());
    }
    Ok(Access::resolve(
        owner,
        Proof::Bearer {
            resource: row.resource,
            digest: row.token,
        },
    )
    .await?
    .actor)
}

// Retain only the connection identity on scheduled work. Bearer rotation
// must not change the actor, the site, or the original grant's authority.
pub(crate) async fn scheduled_principal(owner: Scope, site: Uuid, id: &str) -> Result<Principal> {
    if owner != Scope::Control && owner != Scope::Site(site) {
        return Err(denied());
    }
    let proof = Proof::Scheduled {
        connection: Uuid::parse_str(id).map_err(|_| denied())?.to_string(),
        target: site,
    };
    let actor = Access::resolve(owner, proof).await?.actor;
    super::authorize_site(&actor, site, SiteCapability::PublishContent).await?;
    Ok(actor)
}

#[test]
fn interactive_scopes_are_the_unambiguous_requested_subset() {
    let site = Scope::Site(Uuid::nil());
    let allowed = ["content:read", "draft:write"];
    let advertised = scopes(site).map(|s| s.0).collect::<Vec<_>>().join(" ");
    for request in ["full", advertised.as_str()] {
        assert_eq!(
            offered_scope(site, request, &allowed).unwrap(),
            "content:read draft:write"
        );
    }
    assert_eq!(
        offered_scope(site, "draft:write accounts:manage draft:write", &allowed).unwrap(),
        "draft:write"
    );
    for request in [
        "",
        "content:read typo",
        "accounts:manage",
        "full content:read",
        "content:read  draft:write",
    ] {
        assert!(offered_scope(site, request, &allowed).is_err());
    }
    assert!(offered_scope(Scope::Control, "content:read profile:associate", &allowed).is_err());
    assert!(offered_scope(site, "full", &[]).is_err());
    for permission in [
        "inventory:read",
        "inventory:manage",
        "sites:create",
        "sites:availability",
    ] {
        assert!(!scopes(site).any(|s| s.0 == permission));
        assert!(offered_scope(site, permission, &[permission]).is_err());
        assert!(scopes(Scope::Control).any(|s| s.0 == permission));
        assert_eq!(
            offered_scope(Scope::Control, permission, &[permission]).unwrap(),
            permission
        );
    }
}
