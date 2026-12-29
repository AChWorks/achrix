// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::accounts::oauth::{self, Authorization, Client};
use serde::Deserialize;
use serde_json::json;

const PENDING: &str = "admin.oauth.pending";

#[derive(Serialize, Deserialize)]
struct Pending {
    id: String,
    site: String,
    request: Authorization,
    state: Option<String>,
    reviewed: bool,
}

fn stale() -> laravel::Error {
    laravel::abort(409)
}

fn pending(session: &Session, op: Option<&str>, binding: &Binding) -> Result<Pending> {
    session
        .get::<Pending>(PENDING)
        .filter(|p| Some(p.id.as_str()) == op && p.site == binding.address())
        .ok_or_else(stale)
}

pub(super) async fn show(
    page: Page,
    actor: Option<&Principal>,
    session: &Session,
    request: &Request,
    q: &Selection,
) -> Result<Page> {
    let resolved = current_management()?;
    if !resolved.binding.origin().starts_with("https://") {
        return Err(laravel::abort(404));
    }
    let binding = &resolved.binding;
    let fields = crate::integrations::fields(request.uri().query().unwrap_or_default().as_bytes())?;
    let mut p = if q.op.is_some() {
        pending(session, q.op.as_deref(), binding)?
    } else {
        if fields["response_type"] != "code" {
            return Err(laravel::abort(400));
        }
        Pending {
            id: Uuid::new_v4().to_string(),
            site: binding.address(),
            state: fields["state"].as_str().map(str::to_owned),
            request: serde_json::from_value(fields).map_err(|_| laravel::abort(400))?,
            reviewed: false,
        }
    };
    let page = page
        .with_header("x-frame-options", "DENY")
        .with_header("content-security-policy", "frame-ancestors 'none'");
    let Some(actor) = actor else {
        let mut nav = navigation(binding, None);
        nav.sign_in.push_str(&format!("&op={}", p.id));
        p.reviewed = false;
        session.put(PENDING, &p);
        return Ok(page.with("screen", "login").with("navigation", nav).with(
            "login_options",
            accounts::login_options(resolved.scope).await?,
        ));
    };
    let available = oauth::available(actor);
    if p.request.scope == "full" {
        p.request.scope = available.join(" ");
    }
    let full = available
        .iter()
        .all(|s| p.request.scope.split(' ').any(|x| x == *s));
    p.id = oauth::review(actor, &p.request).await?;
    p.reviewed = true;
    session.put(PENDING, &p);
    Ok(page.with("screen","authorize").with("consent",json!({
        "refresh_minutes":oauth::refresh_minutes(actor.scope()).await?,
        "network":actor.scope()==Scope::Control,"client":p.request.client_id,"callback":p.request.redirect_uri,"resource":p.request.resource,
        "full":full,"scope":p.request.scope,"login":actor.login(),"action":format!("{}?action=consent&op={}",binding.address(),p.id)
    })))
}

pub(super) fn after_login(
    binding: &Binding,
    locale: &str,
    op: Option<&str>,
    session: &Session,
) -> Redirect {
    if let Ok(p) = pending(session, op, binding) {
        Redirect::to(format!(
            "{}&op={}",
            link(binding, Some("authorize"), None, None, Some(locale)),
            p.id
        ))
        .status(303)
    } else {
        back(binding, None, None, locale)
    }
}

#[laravel::input]
#[validate(anyone)]
struct Decision {
    decision: String,
    selected: Option<String>,
}

pub(super) async fn decide(
    actor: &Principal,
    binding: &Binding,
    q: &Selection,
    request: &Request,
    session: &Session,
) -> Result<Response> {
    let form: Decision = request.validate().await?;
    let p = pending(session, q.op.as_deref(), binding)?;
    if !p.reviewed {
        return Err(stale());
    }
    let allow = match form.decision.as_str() {
        "allow" => true,
        "deny" => false,
        _ => return Err(invalid_input()),
    };
    if allow && form.selected.as_deref().is_none_or(str::is_empty) {
        return Err(invalid_input());
    }
    let code = oauth::decide(actor, &p.request, &p.id, allow, form.selected.as_deref()).await?;
    session.forget(PENDING);
    let mut url = url::Url::parse(&p.request.redirect_uri).map_err(|_| invalid_input())?;
    if let Some(code) = code {
        url.query_pairs_mut().append_pair("code", &code);
    } else {
        url.query_pairs_mut().append_pair("error", "access_denied");
    }
    if let Some(state) = p.state {
        url.query_pairs_mut().append_pair("state", &state);
    }
    url.query_pairs_mut()
        .append_pair("iss", &format!("{}/oauth", p.site.trim_end_matches('/')));
    Ok(Response::new("")
        .with_status(303)
        .with_header("location", url.to_string())
        .with_header("cache-control", "no-store")
        .with_header("referrer-policy", "no-referrer"))
}

#[laravel::input]
#[validate(anyone)]
struct Change {
    command: String,
    client_id: Option<String>,
    callbacks: Option<String>,
    metadata: Option<String>,
    connection: Option<String>,
}

// A public registration requires a shared method. When a client lists
// its capabilities, the singular field is only its legacy preference.
fn public_client(data: &str) -> Result<Client> {
    let object: serde_json::Value = serde_json::from_str(data).map_err(|_| invalid_input())?;
    let public = match object.get("token_endpoint_auth_methods_supported") {
        Some(serde_json::Value::Array(methods)) => {
            methods
                .iter()
                .all(|m| m.as_str().is_some_and(|s| !s.is_empty()))
                && methods.iter().any(|m| m == "none")
        }
        Some(_) => false,
        None => object
            .get("token_endpoint_auth_method")
            .is_none_or(|m| m == "none"),
    };
    if !public || object.get("client_secret").is_some() {
        return Err(invalid_input());
    }
    // Metadata may contain standard discovery fields beyond the saved pair.
    serde_json::from_value(
        json!({"client_id":object["client_id"],"redirect_uris":object["redirect_uris"]}),
    )
    .map_err(|_| invalid_input())
}

impl Change {
    fn client(&self) -> Result<Client> {
        if let Some(data) = self.metadata.as_ref().filter(|v| !v.is_empty()) {
            public_client(data)
        } else {
            Ok(Client {
                client_id: self.client_id.clone().ok_or_else(invalid_input)?,
                redirect_uris: self
                    .callbacks
                    .as_deref()
                    .unwrap_or_default()
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
            })
        }
    }
    async fn apply(&self, actor: &Principal, owner: Scope) -> Result<()> {
        match self.command.as_str() {
            "enable" | "disable" => oauth::enable(actor, owner, self.command == "enable").await,
            "register" => oauth::register(actor, owner, &self.client()?).await,
            "remove" => {
                oauth::unregister(
                    actor,
                    owner,
                    self.client_id.as_deref().ok_or_else(invalid_input)?,
                )
                .await
            }
            "disconnect" if actor.scope() == owner => {
                oauth::disconnect(
                    actor,
                    parse_id(self.connection.as_deref().ok_or_else(invalid_input)?)
                        .map_err(|_| invalid_input())?,
                )
                .await
            }
            _ => Err(invalid_input()),
        }
    }
}

pub(super) async fn change(
    actor: &Principal,
    binding: &Binding,
    q: &Selection,
    request: &Request,
    locale: &str,
) -> Result<Redirect> {
    let (owner, _) = selected_target(actor, q.site.as_deref()).await?;
    let form: Change = request.validate().await?;
    let view = if form.command == "disconnect" && owner != Scope::Control {
        "overview"
    } else {
        "settings"
    };
    let redirect = back(binding, Some(view), q.site.as_deref(), locale);
    match form.apply(actor, owner).await {
        Ok(()) => Ok(redirect.with("admin.notice", "oauth_saved")),
        Err(e) if e.status().as_u16() == 409 => Ok(redirect.with("admin.error", "oauth_duplicate")),
        Err(e) if matches!(e.status().as_u16(), 400 | 422) => {
            Ok(redirect.with("admin.error", "oauth_invalid"))
        }
        Err(e) => Err(e),
    }
}

#[test]
fn registration_selects_only_an_advertised_public_method() {
    let accepts = |methods: serde_json::Value| {
        let mut document =
            json!({"client_id":"example","redirect_uris":["https://client.example/callback"]});
        document
            .as_object_mut()
            .unwrap()
            .extend(methods.as_object().unwrap().clone());
        public_client(&document.to_string()).is_ok()
    };
    assert!(accepts(json!({})));
    assert!(accepts(json!({"token_endpoint_auth_method":"none"})));
    assert!(accepts(
        json!({"token_endpoint_auth_methods_supported":["none"]})
    ));
    assert!(accepts(json!({
        "token_endpoint_auth_method":"private_key_jwt",
        "token_endpoint_auth_methods_supported":["private_key_jwt","none"]
    })));
    assert!(!accepts(
        json!({"token_endpoint_auth_method":"private_key_jwt"})
    ));
    assert!(!accepts(
        json!({"token_endpoint_auth_methods_supported":["none"],"client_secret":"fixture"})
    ));
    for incompatible in [
        json!(null),
        json!("none"),
        json!([]),
        json!(["private_key_jwt"]),
        json!(["none", 42]),
    ] {
        assert!(!accepts(json!({
            "token_endpoint_auth_method":"none",
            "token_endpoint_auth_methods_supported":incompatible
        })));
    }
}
