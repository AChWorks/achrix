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

#[derive(Serialize, Deserialize, db::FromRow)]
pub struct Client {
    pub client_id: String,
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
        let key = owner.key();
        let inserted=db::query!(tx,"INSERT INTO oauth_clients(owner_key,client_id,redirect_uris)
                SELECT owner_key,{id},{uris}::jsonb FROM oauth_owners WHERE owner_key={key} AND enabled
                ON CONFLICT DO NOTHING RETURNING true").scalar::<bool>().await?;
        inserted.ok_or_else(super::conflict)?;
        Ok(())
    }).await
}

pub async fn unregister(actor: &Principal, owner: Scope, id: &str) -> Result<()> {
    connection(Scope::Control)
        .await?
        .transaction(async |_, tx| {
            super::management::admit(actor, owner, owner).await?;
            let key = owner.key();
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

fn identity(actor: &Principal) -> String {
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

fn parse_scope(scope: &str) -> Result<(bool, bool)> {
    let (mut read, mut edit) = (false, false);
    for name in scope.split(' ') {
        match name {
            "content:read" => read = true,
            "draft:write" => edit = true,
            _ => return Err(invalid()),
        }
    }
    Ok((read, edit))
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
    decide(actor, request, &review, true)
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

pub(crate) async fn settings(actor: &Principal, owner: Scope) -> Result<serde_json::Value> {
    super::authorize_management(actor, owner).await?;
    let active = enabled(owner).await?;
    let key = owner.key();
    let clients=db::query!(control_connection().await?, "SELECT client_id, redirect_uris FROM oauth_clients WHERE owner_key={key} ORDER BY client_id").select_as::<Client>().await?;
    Ok(serde_json::json!({"enabled":active,"clients":clients}))
}

fn can_consent(actor: &Principal, read: bool, edit: bool) -> bool {
    let grants = actor.grants();
    (actor.scope() != Scope::Control || grants.administrator)
        && (!read || grants.can_read())
        && (!edit || grants.can_edit_draft())
}

pub(crate) async fn review(actor: &Principal, request: &Authorization) -> Result<String> {
    let owner = actor.scope();
    let (read, edit) = parse_scope(&request.scope)?;
    let challenge = challenge(&request.code_challenge_method, &request.code_challenge)?;

    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let resource = &request.resource;
    connection(Scope::Control).await?.transaction(async |_, tx| {
        let address = address(owner).await?;
        if ![Channel::Api, Channel::Mcp]
            .iter()
            .any(|c| c.resource(&address) == *resource)
        {
            return Err(invalid());
        }
        let current = actor.current().await?.ok_or_else(denied)?;
        if !can_consent(&current,read,edit) {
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
            "DELETE FROM oauth_connections WHERE owner_key={key} AND expires_at<=clock_timestamp()"
        )
        .statement()
        .await?;
        db::query!(tx,"INSERT INTO oauth_connections(id,owner_key,client_id,resource,account_id,identity_digest,
                    content_read,draft_edit,redirect_uri,code_digest,challenge,expires_at)
                SELECT {id}::uuid,s.owner_key,c.client_id,{resource},{account},{identity},{read},{edit},{redirect},NULL,{challenge},clock_timestamp()+interval '5 minutes'
                FROM oauth_owners s JOIN oauth_clients c USING(owner_key)
                WHERE s.owner_key={key} AND s.enabled AND c.client_id={client}
                AND jsonb_exists(c.redirect_uris,{redirect}) RETURNING true").scalar::<bool>().await?.ok_or_else(denied)?;
        Ok(id)
    }).await
}

// A session identifies the reviewed request, but is not a single-use store.
// The row changes state once, even when two tabs submit the same decision.
pub(crate) async fn decide(
    actor: &Principal,
    request: &Authorization,
    id: &str,
    allow: bool,
) -> Result<Option<String>> {
    let owner = actor.scope();
    let (read, edit) = parse_scope(&request.scope)?;
    let challenge = challenge(&request.code_challenge_method, &request.code_challenge)?;
    let resource = &request.resource;
    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    connection(Scope::Control).await?.transaction(async |_,tx|{
        let address=address(owner).await?;
        if ![Channel::Api,Channel::Mcp].iter().any(|c|c.resource(&address)==*resource){return Err(denied())}
        let current=actor.current().await?.ok_or_else(denied)?;
        if allow && !can_consent(&current,read,edit){return Err(denied())}
        let identity=identity(&current);
        let key = owner.key();
        db::query!(tx,"SELECT enabled FROM oauth_owners WHERE owner_key={key} AND enabled FOR SHARE").scalar::<bool>().await?.ok_or_else(denied)?;
        db::query!(tx,"SELECT true FROM oauth_connections WHERE id={id}::uuid AND owner_key={key}
            AND identity_digest={identity} AND client_id={client} AND redirect_uri={redirect}
            AND resource={resource} AND content_read={read} AND draft_edit={edit} AND challenge={challenge}
            AND code_digest IS NULL AND expires_at>clock_timestamp() FOR UPDATE")
            .scalar::<bool>().await?.ok_or_else(super::conflict)?;
        if !allow{
            db::query!(tx,"DELETE FROM oauth_connections WHERE id={id}::uuid").statement().await?;
            return Ok(None)
        }
        let code=secret()?;
        let hash=digest::bytes(code.as_bytes());
        db::query!(tx,"UPDATE oauth_connections SET code_digest={hash}, expires_at=clock_timestamp()+interval '5 minutes' WHERE id={id}::uuid").statement().await?;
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

#[derive(Serialize)]
pub struct Token {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i32,
    pub scope: String,
}

#[derive(db::FromRow)]
struct Code {
    challenge: String,
    used: bool,
    account_id: i64,
    identity_digest: String,
    content_read: bool,
    draft_edit: bool,
}

pub async fn exchange(owner: Scope, request: &Exchange) -> Result<Token> {
    let hash = digest::bytes(request.code.as_bytes());
    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let resource = &request.resource;
    control_connection().await?.transaction(async |tx| {
        let key = owner.key();
        let grant:Code=db::query!(tx,"SELECT challenge,token_digest IS NOT NULL AS used,account_id,identity_digest,content_read,draft_edit
                FROM oauth_connections WHERE owner_key={key} AND code_digest={hash}
                AND client_id={client} AND redirect_uri={redirect} AND resource={resource}
                AND expires_at>clock_timestamp() FOR UPDATE").select_one_as().await?.ok_or_else(invalid)?;
        verify(grant.challenge, &request.code_verifier)?;
        if grant.used {
            db::query!(tx, "DELETE FROM oauth_connections WHERE code_digest={hash}")
                .statement()
                .await?;
            return Ok(None);
        }
        let address = address(owner).await?;
        if ![Channel::Api, Channel::Mcp]
            .iter()
            .any(|c| c.resource(&address) == *resource)
        {
            return Err(invalid());
        }
        provider::resolve(owner, grant.account_id)
            .await?
            .filter(|p| valid_account(p, &grant.identity_digest))
            .ok_or_else(invalid)?;
        let access_token = secret()?;
        let token = digest::bytes(access_token.as_bytes());
        let expires_in = 3600;
        db::query!(
            tx,
            "UPDATE oauth_connections SET token_digest={token},
                    expires_at=clock_timestamp()+make_interval(secs=>{expires_in}::int)
                WHERE code_digest={hash} AND expires_at>clock_timestamp()
                RETURNING true"
        )
        .scalar::<bool>()
        .await?
        .ok_or_else(invalid)?;
        let scope = match (grant.content_read, grant.draft_edit) {
            (true, true) => "content:read draft:write",
            (true, false) => "content:read",
            (false, true) => "draft:write",
            _ => return Err(invalid()),
        }
        .to_owned();
        Ok(Some(Token {
            access_token,
            token_type: "Bearer",
            expires_in,
            scope,
        }))
    }).await?.ok_or_else(invalid)
}

#[derive(Serialize, db::FromRow)]
pub struct Connection {
    pub id: String,
    pub client_id: String,
    pub resource: String,
    pub content_read: bool,
    pub draft_edit: bool,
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
        r#"SELECT id::text AS id,client_id,resource,content_read,draft_edit,token_digest IS NULL AS pending,
        to_char(expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS expires_at
        FROM oauth_connections WHERE owner_key={key} AND account_id={account}
        AND identity_digest={identity} AND code_digest IS NOT NULL AND expires_at>clock_timestamp()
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
        let current = actor.current().await?.ok_or_else(denied)?;
        let account = current.account_id();
        let identity = identity(&current);
        db::query!(tx,"DELETE FROM oauth_connections WHERE owner_key={key} AND account_id={account} AND identity_digest={identity} AND id={id}::uuid
                RETURNING true").scalar::<bool>().await?.ok_or_else(denied)?;
        Ok(())
    }).await
}

#[derive(Clone)]
pub(super) struct Delegation {
    token: String,
    resource: String,
    pub(super) key: String,
}

#[derive(db::FromRow)]
struct Grant {
    account_id: i64,
    identity_digest: String,
    registration: String,
    content_read: bool,
    draft_edit: bool,
}

fn valid_account(actor: &Principal, expected: &str) -> bool {
    (actor.scope() != Scope::Control || actor.grants().administrator) && identity(actor) == expected
}

async fn lookup(owner: Scope, resource: &str, token: &str) -> Result<Grant> {
    let key = owner.key();
    db::query!(
        control_connection().await?,
        "SELECT g.account_id,g.identity_digest,c.registration::text AS registration,g.content_read,g.draft_edit
        FROM oauth_connections g JOIN oauth_clients c USING(owner_key,client_id) JOIN oauth_owners o USING(owner_key) LEFT JOIN sites s ON s.id=o.site_id
        WHERE o.owner_key={key} AND o.enabled AND g.token_digest={token}
        AND g.resource={resource} AND g.expires_at>clock_timestamp()
        AND (o.site_id IS NULL OR (s.enabled AND g.resource IN (s.management_origin || rtrim(s.management_base_path,'/') || '/mcp',
                          s.management_origin || rtrim(s.management_base_path,'/') || '/api')))"
    )
    .select_one_as()
    .await?
    .ok_or_else(unauthorized)
}

impl Delegation {
    async fn current(&self, actor: &Principal) -> Result<Grant> {
        let grant = lookup(actor.scope(), &self.resource, &self.token).await?;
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
        if actor.scope() == Scope::Control
            && !catalog::find(&site.to_string())
                .await?
                .is_some_and(|s| s.enabled)
        {
            return Err(laravel::abort(404));
        }
        let grant = self.current(actor).await?;
        match capability {
            SiteCapability::ReadContent if grant.content_read => Ok(()),
            SiteCapability::EditDraft if grant.draft_edit => Ok(()),
            _ => Err(denied()),
        }
    }
}

/// The only external operation surface. A bearer cannot become a login session.
pub struct Access {
    actor: Principal,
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
    pub async fn authenticate(owner: Scope, channel: Channel, bearer: &str) -> Result<Self> {
        let resource = channel.resource(&address(owner).await?);
        let token = digest::bytes(bearer.as_bytes());
        let grant = lookup(owner, &resource, &token).await?;
        let mut actor = provider::resolve(owner, grant.account_id)
            .await?
            .filter(|p| valid_account(p, &grant.identity_digest))
            .ok_or_else(unauthorized)?;
        // Same account/client/resource can reconcile an ambiguous save after
        // reauthorization, without opening browser or other clients' receipts.
        // Credential revisions and account epochs invalidate grants, not effects.
        let key = digest::bytes(&serde_json::to_vec(&(
            &grant.registration,
            &resource,
            actor.creation_id(),
        ))?);
        actor.delegation = Some(Delegation {
            token,
            resource,
            key,
        });
        Ok(Self { actor })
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
    pub async fn list(
        &self,
        kind: store::Kind,
        after: Option<&str>,
        size: i64,
        search: &str,
        status: &str,
    ) -> Result<store::Page<store::Summary>> {
        store::filtered_list(self.actor, self.site, kind, after, size, search, status).await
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
