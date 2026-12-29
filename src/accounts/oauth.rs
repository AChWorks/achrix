// SPDX-License-Identifier: MPL-2.0
//! Installation-owned OAuth authorization code grants for registered public clients.
//! Only a site account can consent. Transport code never receives a Principal.
use super::{Principal, SiteCapability, connection, control_connection, provider};
use crate::{config::topology::Scope, digest, editorial::store, sites::catalog};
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

async fn address(site: Uuid) -> Result<String> {
    let binding = catalog::find(&site.to_string())
        .await?
        .filter(|s| s.enabled)
        .ok_or_else(denied)?
        .management_binding()?;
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

pub async fn enable(actor: &Principal, site: Uuid, enabled: bool) -> Result<()> {
    connection(Scope::Control)
        .await?
        .transaction(async |_, tx| {
            let target = Scope::Site(site);
            super::management::admit(actor, target, target).await?;
            let site = site.to_string();
            db::query!(
                tx,
                "INSERT INTO oauth_sites(site_id,enabled) VALUES({site}::uuid,{enabled})
            ON CONFLICT(site_id) DO UPDATE SET enabled=EXCLUDED.enabled"
            )
            .statement()
            .await?;
            if !enabled {
                db::query!(
                    tx,
                    "DELETE FROM oauth_connections WHERE site_id={site}::uuid"
                )
                .statement()
                .await?;
            }
            Ok(())
        })
        .await
}

pub async fn register(actor: &Principal, site: Uuid, client: &Client) -> Result<()> {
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
        let target = Scope::Site(site);
        super::management::admit(actor, target, target).await?;
        let site = site.to_string();
        let inserted=db::query!(tx,"INSERT INTO oauth_clients(site_id,client_id,redirect_uris)
                SELECT site_id,{id},{uris}::jsonb FROM oauth_sites WHERE site_id={site}::uuid AND enabled
                ON CONFLICT DO NOTHING RETURNING true").scalar::<bool>().await?;
        inserted.ok_or_else(super::conflict)?;
        Ok(())
    }).await
}

pub async fn unregister(actor: &Principal, site: Uuid, id: &str) -> Result<()> {
    connection(Scope::Control)
        .await?
        .transaction(async |_, tx| {
            let target = Scope::Site(site);
            super::management::admit(actor, target, target).await?;
            let site = site.to_string();
            db::query!(
                tx,
                "DELETE FROM oauth_clients WHERE site_id={site}::uuid AND client_id={id}"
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

pub(crate) async fn enabled(site: Uuid) -> Result<bool> {
    let site = site.to_string();
    Ok(db::query!(
        control_connection().await?,
        "SELECT enabled FROM oauth_sites WHERE site_id={site}::uuid"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false))
}

pub(crate) async fn settings(actor: &Principal, site: Uuid) -> Result<serde_json::Value> {
    super::authorize_management(actor, Scope::Site(site)).await?;
    let active = enabled(site).await?;
    let site = site.to_string();
    let clients=db::query!(control_connection().await?, "SELECT client_id, redirect_uris FROM oauth_clients WHERE site_id={site}::uuid ORDER BY client_id").select_as::<Client>().await?;
    Ok(serde_json::json!({"enabled":active,"clients":clients}))
}

pub(crate) async fn review(actor: &Principal, request: &Authorization) -> Result<String> {
    let Scope::Site(site) = actor.scope() else {
        return Err(denied());
    };
    let (read, edit) = parse_scope(&request.scope)?;
    let challenge = challenge(&request.code_challenge_method, &request.code_challenge)?;

    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let resource = &request.resource;
    connection(Scope::Control).await?.transaction(async |_, tx| {
        let address = address(site).await?;
        if ![Channel::Api, Channel::Mcp]
            .iter()
            .any(|c| c.resource(&address) == *resource)
        {
            return Err(invalid());
        }
        let current = actor.current().await?.ok_or_else(denied)?;
        if (read && !current.grants().can_read()) || (edit && !current.grants().can_edit_draft()) {
            return Err(denied());
        }
        let account = current.account_id();
        let identity = identity(&current);
        let id = Uuid::new_v4().to_string();
        let site = site.to_string();
        // Serialize pending reviews with site-wide disable and revocation.
        db::query!(tx,"SELECT enabled FROM oauth_sites WHERE site_id={site}::uuid AND enabled FOR SHARE")
            .scalar::<bool>().await?.ok_or_else(denied)?;
        db::query!(
            tx,
            "DELETE FROM oauth_connections WHERE site_id={site}::uuid AND expires_at<=clock_timestamp()"
        )
        .statement()
        .await?;
        db::query!(tx,"INSERT INTO oauth_connections(id,site_id,client_id,resource,account_id,identity_digest,
                    content_read,draft_edit,redirect_uri,code_digest,challenge,expires_at)
                SELECT {id}::uuid,s.site_id,c.client_id,{resource},{account},{identity},{read},{edit},{redirect},NULL,{challenge},clock_timestamp()+interval '5 minutes'
                FROM oauth_sites s JOIN oauth_clients c USING(site_id)
                WHERE s.site_id={site}::uuid AND s.enabled AND c.client_id={client}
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
    let Scope::Site(site) = actor.scope() else {
        return Err(denied());
    };
    let (read, edit) = parse_scope(&request.scope)?;
    let challenge = challenge(&request.code_challenge_method, &request.code_challenge)?;
    let resource = &request.resource;
    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    connection(Scope::Control).await?.transaction(async |_,tx|{
        let address=address(site).await?;
        if ![Channel::Api,Channel::Mcp].iter().any(|c|c.resource(&address)==*resource){return Err(denied())}
        let current=actor.current().await?.ok_or_else(denied)?;
        if allow&&((read&&!current.grants().can_read())||(edit&&!current.grants().can_edit_draft())){return Err(denied())}
        let identity=identity(&current);
        let site=site.to_string();
        db::query!(tx,"SELECT enabled FROM oauth_sites WHERE site_id={site}::uuid AND enabled FOR SHARE").scalar::<bool>().await?.ok_or_else(denied)?;
        db::query!(tx,"SELECT true FROM oauth_connections WHERE id={id}::uuid AND site_id={site}::uuid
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

pub async fn exchange(site: Uuid, request: &Exchange) -> Result<Token> {
    let hash = digest::bytes(request.code.as_bytes());
    let client = &request.client_id;
    let redirect = &request.redirect_uri;
    let resource = &request.resource;
    control_connection().await?.transaction(async |tx| {
        let sid = site.to_string();
        let grant:Code=db::query!(tx,"SELECT challenge,token_digest IS NOT NULL AS used,account_id,identity_digest,content_read,draft_edit
                FROM oauth_connections WHERE site_id={sid}::uuid AND code_digest={hash}
                AND client_id={client} AND redirect_uri={redirect} AND resource={resource}
                AND expires_at>clock_timestamp() FOR UPDATE").select_one_as().await?.ok_or_else(invalid)?;
        verify(grant.challenge, &request.code_verifier)?;
        if grant.used {
            db::query!(tx, "DELETE FROM oauth_connections WHERE code_digest={hash}")
                .statement()
                .await?;
            return Ok(None);
        }
        let address = address(site).await?;
        if ![Channel::Api, Channel::Mcp]
            .iter()
            .any(|c| c.resource(&address) == *resource)
        {
            return Err(invalid());
        }
        provider::resolve(Scope::Site(site), grant.account_id)
            .await?
            .filter(|p| identity(p) == grant.identity_digest)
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
    let Scope::Site(site) = actor.scope() else {
        return Err(denied());
    };
    address(site).await?;
    let current = actor.current().await?.ok_or_else(denied)?;
    let site = site.to_string();
    let account = current.account_id();
    let identity = identity(&current);
    db::query!(
        control_connection().await?,
        r#"SELECT id::text AS id,client_id,resource,content_read,draft_edit,token_digest IS NULL AS pending,
        to_char(expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS expires_at
        FROM oauth_connections WHERE site_id={site}::uuid AND account_id={account}
        AND identity_digest={identity} AND code_digest IS NOT NULL AND expires_at>clock_timestamp()
        ORDER BY client_id,resource,id"#
    )
    .select_as()
    .await
}

pub async fn disconnect(actor: &Principal, id: Uuid) -> Result<()> {
    let Scope::Site(site) = actor.scope() else {
        return Err(denied());
    };
    let id = id.to_string();
    let site = site.to_string();
    connection(Scope::Control).await?.transaction(async |_, tx|{
        let current = actor.current().await?.ok_or_else(denied)?;
        let account = current.account_id();
        let identity = identity(&current);
        db::query!(tx,"DELETE FROM oauth_connections WHERE site_id={site}::uuid AND account_id={account} AND identity_digest={identity} AND id={id}::uuid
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

async fn lookup(site: Uuid, resource: &str, token: &str) -> Result<Grant> {
    let site = site.to_string();
    db::query!(
        control_connection().await?,
        "SELECT g.account_id,g.identity_digest,c.registration::text AS registration,g.content_read,g.draft_edit
        FROM oauth_connections g JOIN oauth_clients c USING(site_id,client_id) JOIN oauth_sites o USING(site_id) JOIN sites s ON s.id=o.site_id
        WHERE o.site_id={site}::uuid AND o.enabled AND s.enabled AND g.token_digest={token}
        AND g.resource={resource} AND g.expires_at>clock_timestamp()
        AND g.resource IN (s.management_origin || rtrim(s.management_base_path,'/') || '/mcp',
                          s.management_origin || rtrim(s.management_base_path,'/') || '/api')"
    )
    .select_one_as()
    .await?
    .ok_or_else(unauthorized)
}

impl Delegation {
    pub(super) async fn admit(
        &self,
        actor: &Principal,
        site: Uuid,
        capability: SiteCapability,
    ) -> Result<()> {
        let grant = lookup(site, &self.resource, &self.token).await?;
        if grant.account_id != actor.account_id() || identity(actor) != grant.identity_digest {
            return Err(unauthorized());
        }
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
    site: Uuid,
}

impl Access {
    pub async fn authenticate(site: Uuid, channel: Channel, bearer: &str) -> Result<Self> {
        let resource = channel.resource(&address(site).await?);
        let token = digest::bytes(bearer.as_bytes());
        let grant = lookup(site, &resource, &token).await?;
        let mut actor = provider::resolve(Scope::Site(site), grant.account_id)
            .await?
            .filter(|p| identity(p) == grant.identity_digest)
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
        Ok(Self { actor, site })
    }

    pub async fn list(
        &self,
        kind: store::Kind,
        after: Option<&str>,
        size: i64,
        search: &str,
        status: &str,
    ) -> Result<store::Page<store::Summary>> {
        store::filtered_list(&self.actor, self.site, kind, after, size, search, status).await
    }

    pub async fn open(&self, id: &str, revision: Option<&str>) -> Result<store::Revision> {
        super::read_site(
            &self.actor,
            self.site,
            SiteCapability::ReadContent,
            async |conn| store::exact_revision(conn, id, revision).await,
        )
        .await
    }

    pub async fn save(&self, draft: store::Draft) -> Result<store::SaveOutcome> {
        store::save(&self.actor, self.site, draft).await
    }

    pub async fn receipt(&self, operation: &str) -> Result<Option<store::Receipt>> {
        store::receipt(&self.actor, self.site, operation).await
    }
}
