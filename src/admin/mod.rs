// SPDX-License-Identifier: MPL-2.0
//! Native Inertia management surface at the verified binding address.
//! Site context is never selected by a client-provided actor.
mod assets;
pub(crate) mod availability;
mod avatars;
mod connections;
mod editorial;
pub(crate) mod insights;
pub(crate) mod inventory;
mod language;
pub(crate) mod onboarding;
pub(crate) mod operations;
pub(crate) mod overview;
pub(crate) mod remote;
pub use assets::serve_asset;

pub(crate) fn verify_setup_resources() -> Result<()> {
    assets::verify_setup_resources()?;
    language::Translation::load("en")?;
    let path = laravel::config().app.resource_path("views/app.html");
    if !path.is_file() {
        return Err(laravel::Error::msg("Management view unavailable"));
    }
    std::fs::File::open(path)
        .map_err(|e| laravel::Error::msg(format!("Management view unavailable: {e}")))?;
    Ok(())
}

use crate::{
    accounts::switching::{self, SwitchStep},
    accounts::{self, Accounts, CreateAccount, CreationOutcome, Grants, LoginNamespace, Principal},
    config::topology::{Scope, parse_id},
    sessions,
    sites::{binding::Binding, catalog, ingress::current_management},
};
use laravel::{
    Result,
    auth::Auth,
    hash::Password,
    http::{IntoResponse, Redirect, Request, Response},
    inertia::{self, Page, props},
    routing::Router,
    session::Session,
};
use serde::Serialize;
use uuid::Uuid;

pub struct AdminInertia;
impl inertia::Middleware for AdminInertia {}

/// One native route for the verified exact management resource.
pub(crate) fn routes(route: &mut Router) {
    let path = crate::sites::ingress::MANAGEMENT_ROUTE;
    route
        .get(path, get_dispatch)
        .middleware(laravel::inertia::middleware(AdminInertia));
    route
        .post(path, post_dispatch)
        .middleware(laravel::inertia::middleware(AdminInertia));
}

#[laravel::query]
struct Selection {
    view: Option<String>,
    site: Option<String>,
    lang: Option<String>,
    action: Option<String>,
    content: Option<String>,
    theme: Option<String>,
    revision: Option<String>,
    group_id: Option<String>,
    history_after: Option<String>,
    after: Option<String>,
    search: Option<String>,
    status: Option<String>,
    term_id: Option<String>,
    /// Draft heads using this linked library block.
    block_id: Option<String>,
    details: Option<String>,
    new: Option<String>,
    media: Option<String>,
    source: Option<String>,
    op: Option<String>,
}

fn link(
    binding: &Binding,
    view: Option<&str>,
    site: Option<&str>,
    action: Option<&str>,
    lang: Option<&str>,
) -> String {
    let mut url = url::Url::parse(&binding.address()).expect("validated binding");
    for (key, value) in [
        ("view", view),
        ("site", site),
        ("action", action),
        ("lang", lang),
    ] {
        if let Some(value) = value {
            url.query_pairs_mut().append_pair(key, value);
        }
    }
    url.to_string()
}

#[derive(Serialize)]
struct SiteView {
    id: String,
    public_address: String,
    management_address: String,
    enabled: bool,
    availability_pending: Option<bool>,
    manage_url: String,
}
fn site_view(site: catalog::Site, control: &Binding) -> Result<SiteView> {
    Ok(SiteView {
        manage_url: link(control, Some("accounts"), Some(&site.id), None, None),
        public_address: site.public_binding()?.address(),
        management_address: site.management_binding()?.address(),
        id: site.id,
        enabled: site.enabled,
        availability_pending: site.availability_pending,
    })
}

async fn selected_target(
    actor: &Principal,
    selected: Option<&str>,
) -> Result<(Scope, Option<catalog::Site>)> {
    if let Some(id) = selected {
        let id = parse_id(id).map_err(|_| laravel::abort(404))?;
        let target = Scope::Site(id);
        accounts::authorize_management(actor, target).await?;
        let site = catalog::find(&id.to_string())
            .await?
            .filter(|site| site.enabled)
            .ok_or_else(|| laravel::abort(404))?;
        Ok((target, Some(site)))
    } else {
        Ok((actor.scope(), None))
    }
}

#[derive(Serialize)]
struct Navigation {
    home: String,
    accounts: String,
    settings: String,
    sign_out: String,
    sign_in: String,
    save_settings: String,
    create_local: String,
    create_shared: String,
    create_linked: String,
    set_grants: String,
    associate: String,
    recover_shared: String,
    switch_begin: String,
}
fn navigation(binding: &Binding, selected: Option<&str>) -> Navigation {
    let page = |view, site| link(binding, Some(view), site, None, None);
    let action = |action, site| link(binding, None, site, Some(action), None);
    Navigation {
        home: link(binding, None, None, None, None),
        accounts: page("accounts", selected),
        settings: page("settings", selected),
        sign_out: action("logout", None),
        sign_in: action("login", None),
        save_settings: action("settings", selected),
        create_local: action("create-local", selected),
        create_shared: action("create-shared", selected),
        create_linked: action("create-linked", selected),
        set_grants: action("set-grants", selected),
        associate: action("associate", None),
        recover_shared: action("recover-shared", selected),
        switch_begin: action("switch-begin", None),
    }
}

// Only query published titles on demand, for server-authorized destinations.
// A missing title or temporarily unavailable publication falls back to the binding.
async fn switch_titles(actor: &Principal) -> Result<Response> {
    let ids: Vec<String> = match actor.scope() {
        Scope::Control => catalog::inventory(actor)
            .await?
            .into_iter()
            .filter(|s| s.enabled)
            .map(|s| s.id)
            .collect(),
        Scope::Site(site) if actor.is_shared_site() => {
            let mut ids: Vec<_> = accounts::switch_destinations(actor)
                .await?
                .into_iter()
                .map(|s| s.id)
                .collect();
            ids.push(site.to_string());
            ids
        }
        _ => return Err(laravel::abort(403)),
    };
    let mut titles = std::collections::BTreeMap::new();
    for id in ids {
        if let Ok(title) = crate::publication::settings::published_title(parse_id(&id)?).await
            && !title.trim().is_empty()
        {
            titles.insert(id, title);
        }
    }
    Ok(laravel::http::Json(titles)
        .into_response()
        .with_header("cache-control", "private, no-store"))
}

async fn get_dispatch(
    auth: Auth<Principal>,
    session: Session,
    request: Request,
) -> Result<Response> {
    let resolved = current_management()?;
    if !resolved.binding.is_address_path(request.path())? {
        return Err(laravel::abort(404));
    }
    let q: Selection = request.query().await?;
    if let Some(action @ ("site-groups" | "site-observation" | "site-daily")) = q.action.as_deref()
    {
        let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
        sessions::renew_activity_only();
        if request
            .header(editorial::WORKSPACE_ACTOR)
            .is_some_and(|key| key != accounts::site_actor_key(&actor))
        {
            return Err(laravel::abort(403));
        }
        return inventory::get(&actor, action, &q).await;
    }
    if q.action.as_deref() == Some("switch-titles") {
        let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
        sessions::renew_activity_only();
        return switch_titles(&actor).await;
    }
    if q.action.as_deref().is_some_and(editorial::is_action) {
        let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
        sessions::renew_activity_only();
        return editorial::get(&actor, &resolved.binding, &q, &request, &session).await;
    }
    Ok(show(auth, session, request).await?.into_response())
}
async fn post_dispatch(
    auth: Auth<Principal>,
    session: Session,
    request: Request,
) -> Result<Response> {
    let q: Selection = request.query().await?;
    if q.action.as_deref() == Some("consent") {
        let binding = current_management()?.binding;
        if !binding.is_address_path(request.path())? {
            return Err(laravel::abort(404));
        }
        let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
        return connections::decide(&actor, &binding, &q, &request, &session).await;
    }
    if let Some(
        action @ ("site-group-save"
        | "site-availability-review"
        | "site-availability-apply"
        | "site-create-options"
        | "site-create-review"
        | "site-create"),
    ) = q.action.as_deref()
    {
        if !current_management()?
            .binding
            .is_address_path(request.path())?
        {
            return Err(laravel::abort(404));
        }
        let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
        sessions::renew_activity_only();
        return if action == "site-group-save" {
            inventory::post(&actor, &request).await
        } else if action.starts_with("site-availability-") {
            Box::pin(availability::post(&actor, action, &request)).await
        } else {
            Box::pin(onboarding::post(&actor, action, &request)).await
        };
    }
    if q.action.as_deref() == Some("avatar") {
        if !current_management()?
            .binding
            .is_address_path(request.path())?
        {
            return Err(laravel::abort(404));
        }
        let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
        sessions::renew_activity_only();
        return avatars::save(&actor, request).await;
    }
    if q.action.as_deref().is_some_and(editorial::is_action) {
        if !current_management()?
            .binding
            .is_address_path(request.path())?
        {
            return Err(laravel::abort(404));
        }
        let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
        sessions::renew_activity_only();
        return editorial::post(&actor, &q, request, &session).await;
    }
    Ok(submit(auth, session, request).await?.into_response())
}

async fn show(auth: Auth<Principal>, session: Session, request: Request) -> Result<Page> {
    let resolved = current_management()?;
    let q: Selection = request.query().await?;
    let actor = auth.user().await?;
    let locale = q
        .lang
        .as_deref()
        .map(str::to_owned)
        .or_else(|| session.get::<String>("admin.locale"))
        .unwrap_or_else(|| "en".into());
    let lang = language::Translation::load(&locale)?;
    if q.lang.is_some() {
        session.put("admin.locale", &lang.locale);
    }
    let assets = assets::Assets::load()?;
    let mut page = inertia::render(
        "Management",
        props! {
            "locale" => &lang.locale,
            "direction" => &lang.direction,
            "languages" => &lang.options,
            "language_sources" => lang.sources(),
            "address" => resolved.binding.address(),
            "scope" => resolved.scope.kind(),
            "csrf" => session.token(),
            "notice" => session.get::<String>("admin.notice"),
            "error" => session.get::<String>("admin.error"),
            "reassociation_result" => session.get::<serde_json::Value>("admin.reassociation_result"),
        },
    )
    .with_view_data("font_css", crate::themes::typography::management_css())
    .with_view_data("import_map",assets.import_map(&resolved.binding)?)
    .with_view_data(
        "script",
        assets::Assets::url(&resolved.binding, &assets.script),
    )
    .with_view_data(
        "stylesheets",
        assets
            .css
            .iter()
            .map(|file| assets::Assets::url(&resolved.binding, file))
            .collect::<Vec<_>>(),
    )
    .with_header("cache-control", "private, no-store")
    .with_header("referrer-policy", "no-referrer")
    .encrypt_history(true);
    if q.view.as_deref() == Some("authorize") {
        return connections::show(page, actor.as_ref(), &session, &request, &q).await;
    }
    if let Some(step) = q.action.as_deref().and_then(SwitchStep::parse) {
        if resolved.scope == Scope::Control {
            return Err(laravel::abort(404));
        }
        return Ok(page
            .with("screen", "switching")
            .with("navigation", navigation(&resolved.binding, None))
            .with(
                "switch_action",
                link(&resolved.binding, None, None, Some(step.action()), None),
            ));
    }
    let Some(actor) = actor else {
        return Ok(page
            .with("screen", "login")
            .with("navigation", navigation(&resolved.binding, None))
            .with(
                "login_options",
                accounts::login_options(resolved.scope).await?,
            ));
    };
    let administrator = actor.grants().administrator;
    let (target, selected) = selected_target(&actor, q.site.as_deref()).await?;
    let selected_id = selected.as_ref().map(|s| s.id.as_str());
    let selected_address = selected
        .as_ref()
        .map(|s| s.management_binding().map(|b| b.address()))
        .transpose()?;
    let control = actor.scope() == Scope::Control;
    let screen = q.view.as_deref().unwrap_or(if control && administrator {
        "sites"
    } else {
        "overview"
    });
    page = page.with("screen", screen)
        .with("navigation", navigation(&resolved.binding, selected_id))
        .with("selected_address", &selected_address)
        .with("target_kind", target.kind())
        .with("avatar_owner",avatars::owner(actor.scope(),&actor.account_id().to_string()))
        .with("avatar",avatars::Pictures::open(actor.scope())?.read(&actor.account_id().to_string())?)
        .with("actor", serde_json::json!({"id":actor.account_id().to_string(),"login":actor.login(),"grants":actor.grants(),"kind":if actor.is_shared_site() {"shared"} else {"local"}}));
    if control && administrator {
        let rows = catalog::inventory(&actor)
            .await?
            .into_iter()
            .map(|site| site_view(site, &resolved.binding))
            .collect::<Result<Vec<_>>>()?;
        page = page
            .with("sites", rows)
            .with("control_actor_key", accounts::site_actor_key(&actor));
    } else if !control {
        page = page.with(
            "switch_destinations",
            accounts::switch_destinations(&actor).await?,
        );
    }
    if let Scope::Site(site) = target {
        page = editorial::workspace(&actor, site, &resolved.binding, &q, page).await?;
        if editorial::is_screen(screen) {
            return editorial::show(&actor, &q, page, screen, site).await;
        }
    }
    match screen {
        "overview" => {
            if let Scope::Site(site) = target {
                page = overview::view(&actor, site, page).await?;
                if !control
                    && resolved.binding.origin().starts_with("https://")
                    && accounts::oauth::enabled(target).await?
                {
                    page = page.with("connections", accounts::oauth::connections(&actor).await?);
                }
            }
            page = page.with(
                "can_associate",
                accounts::association_available(&actor).await?,
            );
        }
        "sites" if control && administrator => {}
        "sites" => return Err(laravel::abort(403)),
        "accounts" => {
            let rows = accounts::list_accounts(&actor, target).await?;
            let pictures = avatars::Pictures::open(target)?;
            let mut icons = std::collections::BTreeMap::new();
            for row in &rows {
                icons.insert(avatars::owner(target, &row.id), pictures.read(&row.id)?);
            }
            page = page.with("account_avatars",icons)
                .with("accounts", rows)
                .with("creation_result", session.get::<serde_json::Value>("admin.creation_result"))
                .with("creation_context", serde_json::json!({
                    "installation": laravel::config().section::<crate::config::topology::Topology>().identity(Scope::Control),
                    "actor_scope": actor.scope().key(),
                    "target_scope": target.key(),
                }))
                .with("creation_id", Uuid::new_v4().to_string());
            if control {
                page = page
                    .with(
                        "shared_identities",
                        accounts::list_shared_identities(&actor).await?,
                    )
                    .with("shared_creation_id", Uuid::new_v4().to_string())
                    .with("link_creation_id", Uuid::new_v4().to_string());
            }
        }
        "operations" => {
            let Scope::Site(site) = target else {
                return Err(laravel::abort(404));
            };
            page = page.with("operations", operations::view(&actor, site).await?);
        }
        "settings" => {
            page = page.with("policy", sessions::idle_policy(&actor, target).await?);
            if selected_address
                .as_deref()
                .unwrap_or(&resolved.binding.address())
                .starts_with("https://")
            {
                let settings = accounts::oauth::settings(&actor, target).await?;
                if target == Scope::Control && settings.enabled {
                    page = page.with("connections", accounts::oauth::connections(&actor).await?);
                }
                page = page.with("integration_settings", settings);
            }
            if let Scope::Site(site) = target {
                page = page.with(
                    "public_settings",
                    crate::publication::settings::view(
                        &actor,
                        site,
                        q.after.as_deref(),
                        q.revision.as_deref(),
                    )
                    .await?,
                );
            }
        }
        _ => return Err(laravel::abort(404)),
    }
    Ok(page)
}

#[laravel::input]
#[validate(anyone)]
struct SwitchTarget {
    site: String,
}
#[laravel::input]
#[validate(anyone)]
struct SwitchForm {
    flow: String,
}
#[laravel::input]
#[validate(anyone)]
struct LoginForm {
    login: String,
    password: Password,
    namespace: Option<String>,
}
#[laravel::input]
#[validate(anyone)]
struct AssociateForm {
    login: String,
    current_password: Password,
    password: Password,
    confirmed: bool,
}
#[laravel::input]
#[validate(anyone)]
struct RecoveryForm {
    account_id: String,
    epoch: String,
    shared_id: String,
    confirmed: bool,
}
#[laravel::input]
#[validate(anyone)]
struct IdleForm {
    minutes: Option<i32>,
    inherit: bool,
}
#[laravel::input]
#[validate(anyone)]
struct LocalForm {
    creation_id: String,
    login: String,
    password: Password,
    password_confirmation: Password,
    administrator: bool,
    content_read: bool,
    draft_edit: bool,
    theme_author: bool,
    media_select: Option<bool>,
}
#[laravel::input]
#[validate(anyone)]
struct LinkForm {
    creation_id: String,
    shared_id: String,
    administrator: bool,
    content_read: bool,
    draft_edit: bool,
    theme_author: bool,
    media_select: Option<bool>,
}

#[laravel::input]
#[validate(anyone)]
struct GrantForm {
    account_id: String,
    administrator: bool,
    content_read: bool,
    draft_edit: bool,
    theme_author: bool,
    media_select: Option<bool>,
}

fn grants(
    administrator: bool,
    content_read: bool,
    draft_edit: bool,
    theme_author: bool,
    media_select: Option<bool>,
) -> Grants {
    if administrator {
        Grants::ADMINISTRATOR
    } else {
        Grants {
            administrator,
            content_read,
            draft_edit,
            theme_author,
            media_select: media_select.unwrap_or(false),
        }
    }
}
fn back(binding: &Binding, view: Option<&str>, site: Option<&str>, lang: &str) -> Redirect {
    Redirect::to(link(binding, view, site, None, Some(lang)))
        .status(303)
        .with_header("cache-control", "private, no-store")
}
// Correlate the ordinary session acknowledgement with the submitted
// operation. This is transient feedback, not a durable receipt or proof
// of current retained state.
fn creation_feedback(
    redirect: Redirect,
    action: &str,
    id: Uuid,
    message: &str,
    success: bool,
) -> Redirect {
    redirect
        .with(
            "admin.creation_result",
            serde_json::json!({
                "action": action, "id": id, "message": message, "success": success,
            }),
        )
        .with(
            if success {
                "admin.notice"
            } else {
                "admin.error"
            },
            message,
        )
}

fn invalid_input() -> laravel::Error {
    laravel::abort(422)
}

// A persistence conflict cannot flash to the retired session or redirect
// through it. Report the actual outcome without sending replacement cookies.
const RESPONSE_LOCALE: &str = "achrix.admin.response_locale";
pub(crate) fn session_transition_failure(status: u16) -> Result<Response> {
    let locale =
        laravel::context::get_hidden::<String>(RESPONSE_LOCALE).unwrap_or_else(|| "en".into());
    let language = language::Translation::load(&locale)?;
    let key = if sessions::association_committed() {
        "association_session_unconfirmed"
    } else {
        "session_transition_conflict"
    };
    let message = language
        .format(key, None)
        .ok_or_else(|| laravel::Error::msg("Missing session transition message"))?;
    Ok(Response::new(message)
        .with_status(status)
        .with_header("x-achrix-session-transition", "unconfirmed")
        .with_header("cache-control", "private, no-store")
        .with_header("referrer-policy", "no-referrer"))
}

async fn submit_switch(
    auth: Auth<Principal>,
    session: Session,
    request: Request,
    binding: &Binding,
    action: Option<&str>,
    locale: &str,
) -> Result<Redirect> {
    let result: Result<Option<switching::Transition>> = async {
        if action == Some("switch-begin") {
            let form: SwitchTarget = request.validate().await.map_err(|_| invalid_input())?;
            return Ok(Some(
                switching::begin(
                    &auth,
                    &session,
                    parse_id(&form.site).map_err(|_| invalid_input())?,
                )
                .await?,
            ));
        }
        let form: SwitchForm = request.validate().await.map_err(|_| invalid_input())?;
        let locator = parse_id(&form.flow).map_err(|_| invalid_input())?;
        match action.and_then(SwitchStep::parse).expect("checked step") {
            SwitchStep::Prepare => Ok(Some(switching::prepare(&auth, &session, locator).await?)),
            SwitchStep::Authorize => {
                Ok(Some(switching::authorize(&auth, &session, locator).await?))
            }
            SwitchStep::Complete => {
                if switching::complete(&auth, &session, locator).await? {
                    inertia::clear_history()?;
                }
                Ok(None)
            }
        }
    }
    .await;
    match result {
        Ok(Some(next)) => Ok(Redirect::to(next.url())
            .status(303)
            .with_header("cache-control", "private, no-store")
            .with_header("referrer-policy", "no-referrer")),
        Ok(None) => {
            Ok(back(binding, None, None, locale).with_header("referrer-policy", "no-referrer"))
        }
        Err(e) if e.status().as_u16() == 409 => {
            Ok(back(binding, None, None, locale).with("admin.error", "switch_other_identity"))
        }
        Err(e) if e.status().is_client_error() => {
            Ok(back(binding, None, None, locale).with("admin.error", "switch_unavailable"))
        }
        Err(e) => Err(e),
    }
}

async fn submit(auth: Auth<Principal>, session: Session, request: Request) -> Result<Redirect> {
    let resolved = current_management()?;
    let q: Selection = request.query().await?;
    let locale = session
        .get::<String>("admin.locale")
        .unwrap_or_else(|| "en".into());
    laravel::context::add_hidden(RESPONSE_LOCALE, locale.clone());
    let binding = &resolved.binding;
    let action = q.action.as_deref();
    if action == Some("switch-begin") || action.and_then(SwitchStep::parse).is_some() {
        return submit_switch(auth, session, request, binding, action, &locale).await;
    }
    match action {
        Some("connections") => {
            let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
            connections::change(&actor, binding, &q, &request, &locale).await
        }
        Some("login") => {
            if auth.user().await?.is_some() {
                return Ok(connections::after_login(
                    binding,
                    &locale,
                    q.op.as_deref(),
                    &session,
                ));
            }
            let network = request.ip_network();
            let form: LoginForm = match request.validate().await {
                Ok(value) => value,
                Err(laravel::validation::ValidationError::Invalid(_)) => {
                    return Ok(connections::after_login(
                        binding,
                        &locale,
                        q.op.as_deref(),
                        &session,
                    )
                    .with("admin.error", "login_failed"));
                }
                Err(error) => return Err(error.into()),
            };
            let namespace = match form.namespace.as_deref() {
                Some("local") => LoginNamespace::Local,
                Some("shared") if resolved.scope != Scope::Control => LoginNamespace::Shared,
                None => match accounts::login_options(resolved.scope).await?.as_slice() {
                    ["local"] => LoginNamespace::Local,
                    ["shared"] => LoginNamespace::Shared,
                    _ => {
                        return Ok(connections::after_login(
                            binding,
                            &locale,
                            q.op.as_deref(),
                            &session,
                        )
                        .with("admin.error", "select_account_type"));
                    }
                },
                _ => {
                    return Ok(connections::after_login(
                        binding,
                        &locale,
                        q.op.as_deref(),
                        &session,
                    )
                    .with("admin.error", "login_failed"));
                }
            };
            accounts::with_login_namespace(namespace);
            match Accounts::login(&auth, &network, &form.login, &form.password).await {
                Ok(_) => {
                    inertia::clear_history()?;
                    Ok(connections::after_login(
                        binding,
                        &locale,
                        q.op.as_deref(),
                        &session,
                    ))
                }
                Err(error) if error.status().as_u16() == 429 => {
                    Ok(
                        connections::after_login(binding, &locale, q.op.as_deref(), &session)
                            .with("admin.error", "login_throttled"),
                    )
                }
                Err(error) if error.status().as_u16() == 422 => {
                    Ok(
                        connections::after_login(binding, &locale, q.op.as_deref(), &session)
                            .with("admin.error", "login_failed"),
                    )
                }
                Err(error) => Err(error),
            }
        }
        Some("associate") => {
            let redirect = back(binding, Some("overview"), None, &locale);
            let form: AssociateForm = match request.validate().await {
                Ok(value) => value,
                Err(laravel::validation::ValidationError::Invalid(_)) => {
                    return Ok(redirect.with("admin.error", "invalid_form"));
                }
                Err(error) => return Err(error.into()),
            };
            if !form.confirmed {
                return Ok(redirect.with("admin.error", "confirm_association"));
            }
            match accounts::replace_local_with_shared(
                &auth,
                &form.current_password,
                &form.login,
                &form.password,
            )
            .await
            {
                Ok(()) => {
                    inertia::clear_history()?;
                    Ok(redirect.with("admin.notice", "associated"))
                }
                Err(error) if matches!(error.status().as_u16(), 401 | 403 | 409 | 422) => {
                    Ok(redirect.with(
                        "admin.error",
                        if sessions::association_committed() {
                            "association_session_unconfirmed"
                        } else {
                            "association_failed"
                        },
                    ))
                }
                Err(error) => Err(error),
            }
        }
        Some("logout") => {
            auth.logout().await?;
            inertia::clear_history()?;
            Ok(back(binding, None, None, &locale))
        }
        Some(
            action @ ("settings" | "create-local" | "create-shared" | "create-linked"
            | "set-grants" | "recover-shared"),
        ) => {
            let actor = auth.user().await?.ok_or_else(|| laravel::abort(401))?;
            let (target, selected) = selected_target(&actor, q.site.as_deref()).await?;
            accounts::authorize_management(&actor, target).await?;
            let selected_id = selected.as_ref().map(|s| s.id.as_str());
            if action == "settings" {
                let form: IdleForm = match request.validate().await {
                    Ok(value) => value,
                    Err(laravel::validation::ValidationError::Invalid(_)) => {
                        return Ok(back(binding, Some("settings"), selected_id, &locale)
                            .with("admin.error", "invalid_settings"));
                    }
                    Err(error) => return Err(error.into()),
                };
                let minutes = if form.inherit {
                    None
                } else {
                    match form.minutes.filter(|m| *m > 0) {
                        Some(minutes) => Some(minutes),
                        None => {
                            return Ok(back(binding, Some("settings"), selected_id, &locale)
                                .with("admin.error", "invalid_settings"));
                        }
                    }
                };
                sessions::set_idle_minutes(&actor, target, minutes).await?;
                return Ok(back(binding, Some("settings"), selected_id, &locale)
                    .with("admin.notice", "saved"));
            }
            if action == "recover-shared" {
                let Scope::Site(site) = target else {
                    return Err(invalid_input());
                };
                let form: RecoveryForm = request.validate().await?;
                let redirect = back(binding, Some("accounts"), selected_id, &locale);
                if !form.confirmed {
                    return Ok(redirect.with("admin.error", "confirm_association"));
                }
                let account_id = form.account_id.parse().map_err(|_| invalid_input())?;
                let epoch = form.epoch.parse().map_err(|_| invalid_input())?;
                let shared_id = parse_id(&form.shared_id).map_err(|_| invalid_input())?;
                let result =
                    accounts::recover_shared(&actor, site, account_id, epoch, shared_id).await;
                let (message, success) = match result {
                    Ok(accounts::ReassociationOutcome::Associated) => ("associated", true),
                    Ok(accounts::ReassociationOutcome::CurrentStateMatches) => {
                        ("association_retained", true)
                    }
                    Err(error) if matches!(error.status().as_u16(), 404 | 409 | 422) => {
                        ("association_conflict", false)
                    }
                    Err(error) => return Err(error),
                };
                return Ok(redirect.with("admin.reassociation_result", serde_json::json!({
                    "site": site, "account_id": account_id.to_string(), "epoch": epoch.to_string(),
                    "shared_id": shared_id, "success": success,
                })).with(if success {"admin.notice"} else {"admin.error"},message));
            }
            if action == "set-grants" {
                let form: GrantForm = request.validate().await?;
                let id = form
                    .account_id
                    .parse::<i64>()
                    .map_err(|_| invalid_input())?;
                let next_grants = grants(
                    form.administrator,
                    form.content_read,
                    form.draft_edit,
                    form.theme_author,
                    form.media_select,
                );
                accounts::set_grants(&actor, target, id, next_grants).await?;
                // A deliberate change to one's own grants can remove the
                // Accounts capability. Report success in the remaining scope.
                let lost_admin = target == actor.scope()
                    && id == actor.account_id()
                    && !next_grants.administrator;
                let redirect = if lost_admin {
                    back(binding, Some("overview"), None, &locale)
                } else {
                    back(binding, Some("accounts"), selected_id, &locale)
                };
                return Ok(redirect.with("admin.notice", "grants_saved"));
            }
            let (creation_id, result) = match action {
                "create-local" | "create-shared" => {
                    let form: LocalForm = request.validate().await?;
                    let creation_id = parse_id(&form.creation_id).map_err(|_| invalid_input())?;
                    if form.password.as_str() != form.password_confirmation.as_str() {
                        return Ok(creation_feedback(
                            back(binding, Some("accounts"), selected_id, &locale),
                            action,
                            creation_id,
                            "password_mismatch",
                            false,
                        ));
                    }
                    let result = if action == "create-shared" {
                        accounts::create_shared_identity(
                            &actor,
                            creation_id,
                            &form.login,
                            &form.password,
                        )
                        .await
                        .map(|outcome| match outcome {
                            CreationOutcome::Created(_) => "created",
                            CreationOutcome::CurrentStateMatches(_) => "retained",
                        })
                    } else {
                        accounts::create_local(
                            &actor,
                            target,
                            CreateAccount {
                                creation_id,
                                login: &form.login,
                                password: &form.password,
                                grants: grants(
                                    form.administrator,
                                    form.content_read,
                                    form.draft_edit,
                                    form.theme_author,
                                    form.media_select,
                                ),
                            },
                        )
                        .await
                        .map(|outcome| match outcome {
                            CreationOutcome::Created(_) => "created",
                            CreationOutcome::CurrentStateMatches(_) => "retained",
                        })
                    };
                    (creation_id, result)
                }
                "create-linked" => {
                    let Scope::Site(site) = target else {
                        return Err(invalid_input());
                    };
                    let form: LinkForm = request.validate().await?;
                    let creation_id = parse_id(&form.creation_id).map_err(|_| invalid_input())?;
                    let result = accounts::create_linked(
                        &actor,
                        site,
                        creation_id,
                        parse_id(&form.shared_id).map_err(|_| invalid_input())?,
                        grants(
                            form.administrator,
                            form.content_read,
                            form.draft_edit,
                            form.theme_author,
                            form.media_select,
                        ),
                    )
                    .await
                    .map(|outcome| match outcome {
                        CreationOutcome::Created(_) => "created",
                        CreationOutcome::CurrentStateMatches(_) => "retained",
                    });
                    (creation_id, result)
                }
                _ => unreachable!(),
            };
            let redirect = back(binding, Some("accounts"), selected_id, &locale);
            match result {
                Ok(message) => Ok(creation_feedback(
                    redirect,
                    action,
                    creation_id,
                    message,
                    true,
                )),
                Err(error) if matches!(error.status().as_u16(), 409 | 422) => {
                    Ok(creation_feedback(
                        redirect,
                        action,
                        creation_id,
                        if error.status().as_u16() == 409 {
                            "creation_conflict"
                        } else {
                            "invalid_account"
                        },
                        false,
                    ))
                }
                Err(error) => Err(error),
            }
        }
        _ => Err(laravel::abort(404)),
    }
}

pub(crate) mod access;
