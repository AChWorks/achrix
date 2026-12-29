// SPDX-License-Identifier: MPL-2.0
//! Bearer-only transports. Neither protocol can construct a browser identity.
use crate::schedule as sched;
use crate::{
    accounts::oauth::operations::*,
    accounts::oauth::{self, Access, Channel, Destination, SiteAccess},
    config::topology::{Scope, parse_id},
    editorial::store::{self, Page},
    media::store as media,
    publication::store as publication,
    publication::store::terms as activation,
    sites::binding::Binding,
    taxonomy as tax,
    themes::{model, preview, store as themes},
};
use laravel::{
    Result,
    axum::{Json, body::Body},
    context::Context,
    http::{Method, Request, Response},
};
use rmcp::{
    handler::server::wrapper::Parameters,
    tool, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    kind: store::Kind,
    after: Option<String>,
    size: Option<i64>,
    search: Option<String>,
    status: Option<String>,
    /// Filter draft heads by term UUID, including descendants and merged sources.
    term_id: Option<String>,
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    content_id: String,
    revision: Option<String>,
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    /// Use schema_version 1 and a document such as {"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Hello"}]}]}. For new content use a new UUID and null expected_head. For edits pass the observed head revision.
    draft: store::Draft,
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    operation_id: String,
}
#[derive(JsonSchema, Serialize)]
struct LookupResult {
    receipt: Option<store::Receipt>,
}

impl List {
    async fn run(self, a: SiteAccess<'_>) -> Result<store::Page<store::Summary>> {
        a.filtered(
            self.kind,
            self.after.as_deref(),
            self.size.unwrap_or(25),
            store::Filter {
                search: self.search.as_deref().unwrap_or_default(),
                status: self.status.as_deref().unwrap_or_default(),
                term_id: self.term_id.as_deref(),
            },
        )
        .await
    }
}
impl Open {
    async fn run(self, a: SiteAccess<'_>) -> Result<store::Revision> {
        a.open(&self.content_id, self.revision.as_deref()).await
    }
}
impl Save {
    async fn run(self, a: SiteAccess<'_>) -> Result<store::SaveOutcome> {
        a.save(self.draft).await
    }
}
impl Lookup {
    async fn run(self, a: SiteAccess<'_>) -> Result<LookupResult> {
        Ok(LookupResult {
            receipt: a.receipt(&self.operation_id).await?,
        })
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Targeted<T> {
    /// Exact UUID from sites_list. Keep the same target when retrying.
    site_id: String,
    input: T,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sites {}

#[derive(JsonSchema, Serialize)]
struct Inventory {
    sites: Vec<Destination>,
}

impl Sites {
    async fn execute(self, a: &Access) -> Result<Inventory> {
        Ok(Inventory {
            sites: a.sites().await?,
        })
    }
}

#[derive(Clone)]
struct Bridge {
    access: Arc<Access>,
    context: Context,
}

#[derive(Clone)]
struct Network(Bridge);

fn problem(error: laravel::Error) -> String {
    let status = error.status().as_u16();
    if status == 409
        && matches!(
            error.to_string().as_str(),
            "schedule_conflict"
                | "taxonomy_head_conflict"
                | "taxonomy_slug_conflict"
                | "taxonomy_operation_conflict"
                | "taxonomy_not_published"
                | "publication_operation_conflict"
                | "taxonomy_cycle"
        )
    {
        return error.to_string();
    }
    if status == 422 {
        let reason = error.to_string();
        if hint(&reason).is_some()
            || matches!(
                reason.as_str(),
                "taxonomy_cycle"
                    | "taxonomy_invalid_parent"
                    | "taxonomy_invalid_replacement"
                    | "taxonomy_invalid_name"
                    | "taxonomy_invalid_slug"
                    | "taxonomy_invalid_image"
                    | "taxonomy_invalid_identity"
                    | "taxonomy_invalid_request"
                    | "invalid_taxonomy_publication"
                    | "invalid_content_cursor"
                    | "invalid_content_direction"
                    | "invalid_content_kind"
                    | "invalid_content_status"
                    | "invalid_page_size"
                    | "invalid_media_identity"
                    | "invalid_media_cursor"
                    | "invalid_media_filename"
                    | "unsupported_media_format"
                    | "same_media_version"
                    | "invalid_theme_identity"
                    | "invalid_theme_asset_identity"
                    | "theme_asset_not_admitted"
                    | "unsupported_theme_asset_type"
                    | "theme_identity_required"
            )
        {
            return reason;
        }
    }
    if status == 503 && error.to_string() == "media_preparation_unconfirmed" {
        return "media_preparation_unconfirmed".to_owned();
    }
    if status >= 500 {
        laravel::report(error);
    }
    problem_code(status).to_owned()
}

// Advice is allowlisted and never includes submitted content or internal errors.
fn hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "invalid_schedule_time" => {
            "Use a future site-local minute YYYY-MM-DDTHH:mm in a listed time zone. Skip daylight-saving gaps."
        }
        "invalid_schedule" => {
            "Check the operation UUID, post and revision IDs and current schedule."
        }
        "unsupported_document_version" => "Use the schema_version advertised by draft_save.",
        "unsupported_document_structure" => {
            "Check draft.document against the draft_save schema. Start with a doc containing at least one block and use only the listed fields."
        }
        "invalid_document_heading" => "Use an integer from 1 to 6 for heading.attrs.level.",
        "invalid_document_list" => {
            "Use one or more listItem nodes, each starting with a paragraph. Set orderedList.attrs.type to 1, a, A, i or I as a string, or omit type."
        }
        "invalid_document_inline" => {
            "Use only nonempty text nodes and hardBreak inside paragraphs and headings."
        }
        "duplicate_document_mark" => "Use each mark type at most once per text or hardBreak node.",
        "invalid_document_template" => {
            "Remove doc.attrs.pageTemplate from posts. This attribute is for pages only."
        }
        "invalid_document_link" => {
            "Use a relative or permitted absolute URL in link.attrs.href, with no control characters."
        }
        "invalid_media_reference" => {
            "Use non-nil UUIDs for mediaId and sourceRevision on the selected site."
        }
        "media_representation_unavailable" => {
            "Check the exact mediaId and sourceRevision. Prepare that source with media_prepare before saving."
        }
        "invalid_content_route" => {
            "Use a site-relative path such as /news/item without a query, fragment, empty or dot segment."
        }
        "invalid_content_title_or_description" => {
            "Provide a nonblank title and remove null characters from title and description."
        }
        "invalid_content_language" => {
            "Use a language tag such as en or fa-IR with hyphen-separated letters and digits."
        }
        "invalid_term_assignment" => {
            "Use distinct site terms on posts only. Only one assigned category can be primary."
        }
        "invalid_identity" | "invalid_publication_identity" => {
            "Use non-nil UUIDs for operation, resource and revision IDs."
        }
        "invalid_publication_intent_version" => {
            "Use the exact expected_intent from the publication review."
        }
        "publication_operation_conflict" => {
            "Retry the original request unchanged or use a new operation_id for a new publication."
        }
        _ => return None,
    })
}

fn tool_problem(error: laravel::Error) -> String {
    let code = problem(error);
    match hint(&code) {
        Some(message) => format!("{code}: {message}"),
        None => code,
    }
}

fn problem_code(status: u16) -> &'static str {
    match status {
        400 => "invalid_request",
        401 => "invalid_token",
        403 => "insufficient_scope",
        404 => "not_found",
        409 => "conflict",
        422 => "invalid_input",
        _ => "server_error",
    }
}

// Keep tool signatures, HTTP dispatch and OpenAPI on one set of operation types.
macro_rules! surface {
    ($bridge:ident,$call:ident,$paths:ident; $($name:ident($input:ty) -> $output:ty, $security:expr, $description:literal;)+)=>{
        #[tool_router(server_handler)]
        impl $bridge {
            $(
            #[tool(description=$description)]
            async fn $name(&self,Parameters(input):Parameters<$input>)->std::result::Result<rmcp::Json<$output>,String>{
                let bridge=self.bridge();
                bridge.context.clone().scope(async {input.execute(&bridge.access).await.map(rmcp::Json).map_err(tool_problem)}).await
            }
            )+
        }
        async fn $call(name:&str,body:&[u8],access:&Access)->Result<Response>{
            match name{
                $(stringify!($name)=>{
                    let input=serde_json::from_slice::<$input>(body).map_err(|_|laravel::abort(400))?;
                    Ok(Response::new(Json(input.execute(access).await?)))
                })+
                _=>Err(laravel::abort(404))
            }
        }
        fn $paths()->(Value,Value){
            // OpenAPI references resolve against the entire document. MCP
            // independently generates a self-contained schema for each tool.
            let mut generator=SchemaSettings::draft2020_12().with(|s|{
                s.inline_subschemas=true;
                s.definitions_path="/components/schemas".into();
            }).into_generator();
            let mut paths=json!({});
            $(paths[concat!("/",stringify!($name))]=json!({"post":{
                "operationId":stringify!($name),"summary":$description,"security":$security,
                "requestBody":{"required":true,"content":{"application/json":{"schema":generator.subschema_for::<$input>()}}},
                "responses":{"200":{"description":"Operation result","content":{"application/json":{"schema":generator.subschema_for::<$output>()}}},
                "default":{"description":"Request rejected or unavailable","content":{"application/json":{"schema":{"type":"object","required":["error"],"properties":{"error":{"type":"string"},"hint":{"type":"string"}}}}}}}
            }});)+
            (paths,Value::Object(generator.take_definitions(true)))
        }
    }
}

impl Bridge {
    fn bridge(&self) -> &Bridge {
        self
    }
}
impl Network {
    fn bridge(&self) -> &Bridge {
        &self.0
    }
}

#[derive(JsonSchema, Serialize, Deserialize)]
struct TaxonomyReview {
    conditions: publication::Preconditions,
    taxonomy_digest: String,
    changes: Vec<activation::PendingTerm>,
    conflicts: Vec<activation::RouteConflict>,
}

// Browser calls and delegated calls converge before authorization in the
// owning operation. Never take the actor or site from the operation body.
pub(crate) async fn taxonomy_operation(
    actor: &crate::accounts::Principal,
    site: uuid::Uuid,
    op: &str,
    input: Value,
) -> Result<Value> {
    match op {
        "taxonomy_publish_review" | "taxonomy_publish" | "taxonomy_publish_receipt" => {
            publication::taxonomy(actor, site, op, input).await
        }
        "taxonomy_receipt" => Ok(json!({"receipt":tax::run(actor,site,op,input).await?})),
        _ => tax::run(actor, site, op, input).await,
    }
}

macro_rules! taxonomy_calls {
    ($($op:ident($request:ty)->$response:ty;)+)=>{
        $(impl $request {
            async fn run(self,a:SiteAccess<'_>)->Result<$response>{
                let result=a.taxonomy(stringify!($op),serde_json::to_value(self)?).await?;
                Ok(serde_json::from_value(result)?)
            }
        })+
    };
}

macro_rules! operations {
    (taxonomy { $($op:ident($request:ty)->$response:ty,$permission:literal,$desc:literal;)+ } $($rest:tt)*)=>{
        taxonomy_calls!{$($op($request)->$response;)+}
        operations!{$($op($request)->$response,$permission,$desc;)+ $($rest)*}
    };
    ($($name:ident($input:ty) -> $output:ty, $scope:literal, $description:literal;)+)=>{
        $(
        impl $input {
            async fn execute(self,a:&Access)->Result<$output>{
                self.run(a.target(None)?).await
            }
        }
        impl Targeted<$input> {
            async fn execute(self,a:&Access)->Result<$output>{
                let id=parse_id(&self.site_id).map_err(|_|laravel::abort(400))?;
                self.input.run(a.target(Some(id))?).await
            }
        }
        )+
        surface!{Bridge,call,paths;
            $($name($input)->$output,json!([{"oauth":$scope.split_ascii_whitespace().collect::<Vec<_>>()}]),$description;)+
        }
        surface!{Network,network_call,network_paths;
            sites_list(Sites)->Inventory,oauth::SCOPES.iter().map(|(name,_,_)|json!({"oauth":[name]})).collect::<Vec<_>>(),"List active sites and their target IDs.";
            $($name(Targeted<$input>)->$output,json!([{"oauth":$scope.split_ascii_whitespace().collect::<Vec<_>>()}]),$description;)+
        }
    }
}

operations! {
    taxonomy {
    taxonomy_list(tax::List)->tax::Terms,"content:read","List categories and tags with counts. Filter by kind, parent or search text.";
    taxonomy_tree(tax::Tree)->tax::Terms,"content:read","Browse roots or one parent at a time. Continue with the next cursor.";
    taxonomy_resolve(tax::Resolve)->tax::Terms,"content:read","Find candidate names, slugs and aliases by normalized search. Never creates or merges.";
    taxonomy_open(tax::Open)->tax::Term,"content:read","Read one site term including its current head and public revision.";
    taxonomy_usages(tax::Usages)->tax::UsagePage,"content:read","Inspect assignments on current drafts and published posts.";
    taxonomy_save(tax::Save)->tax::Saved,"taxonomy:manage","Create or edit a category or tag with a fresh operation UUID. New image selections need media:manage.";
    taxonomy_move(tax::Move)->tax::Saved,"taxonomy:manage","Reparent a category using its expected head. Null makes a root.";
    taxonomy_merge(tax::Merge)->tax::Saved,"taxonomy:manage","Merge into an existing term without deleting post history.";
    taxonomy_delete(tax::Delete)->tax::Saved,"taxonomy:manage","Retire a term, optionally replacing it and reparenting children.";
    taxonomy_receipt(tax::Receipt)->Receipt<tax::Saved>,"taxonomy:manage","Inspect this connection’s term mutation receipt.";
    taxonomy_publish_review(activation::Empty)->TaxonomyReview,"taxonomy:publish","Review all pending taxonomy changes for this site and obtain exact activation preconditions.";
    taxonomy_publish(activation::Publish)->publication::Applied,"taxonomy:publish","Activate reviewed taxonomy changes only. Retry with identical operation ID and preconditions.";
    taxonomy_publish_receipt(activation::Lookup)->Receipt<publication::Applied>,"taxonomy:publish","Recover the result of a taxonomy activation by this connection.";
    }
    schedule_list(sched::List)->sched::Page,"content:read content:publish","List upcoming and unresolved posts or query a schedule_id including terminal states. Returns the site zone.";
    schedule_zones(sched::ZoneList)->sched::Zones,"content:publish","List supported time zones.";
    schedule_timezone(sched::SetZone)->sched::Zone,"content:publish","Set the site zone for future scheduling. Existing instants stay fixed.";
    schedule_save(sched::Save)->sched::Schedule,"content:publish","Schedule the saved head of a post once. Pass expected_schedule to replace an existing schedule. Retry with the same operation UUID.";
    schedule_cancel(sched::Cancel)->sched::Schedule,"content:publish","Cancel a pending schedule by its current ID.";
    schedule_publish_now(sched::PublishNow)->sched::Schedule,"content:publish","Publish the scheduled revision immediately. Query schedule_list by schedule_id if processing.";
    content_list(List)->store::Page<store::Summary>, "content:read","List content by kind, optionally filtering by search text or status.";
    content_open(Open)->store::Revision,"content:read","Read one revision or the current head.";
    draft_save(Save)->store::SaveOutcome,"draft:write","Save a draft without publishing. Use a new UUID per operation. Replay the same operation on uncertain delivery.";
    media_list(MediaList)->Page<media::MediaItem>,"media:manage","List current Media originals and preparation status.";
    media_history(MediaHistory)->media::MediaHistory,"media:manage","List immutable source versions and the current Media head.";
    media_upload(MediaUpload)->media::MediaItem,"media:manage","Upload a base64 original or replace an observed head. Reuse the exact source UUID and bytes on retry.";
    media_prepare(MediaPrepare)->media::MediaItem,"media:manage","Prepare or reuse a representation from the exact retained original.";
    media_receipt(MediaReceipt)->Receipt<media::MediaItem>,"media:manage","Check this client's committed original and current preparation status.";
    media_usages(MediaUsages)->Page<media::Usage>,"media:manage content:read","List drafts referencing one source. Requires content read access.";
    media_update_usages(media::UpdateUsages)->Updated,"media:manage content:read draft:write","Update exact selected draft heads only. Reuse each operation UUID on retry.";
    theme_view(ThemeView)->themes::View,"theme:author","List Themes and read a head, history or exact revision. Omit theme_id for the built-in source.";
    theme_save(themes::Save)->themes::Saved,"theme:author","Save Theme source without activating it. Use a fresh revision UUID and the observed head.";
    theme_asset(ThemeAsset)->model::AssetRef,"theme:author","Upload base64 Theme asset bytes using a path such as assets/logo.png. Repeating the same bytes returns the same reference.";
    theme_receipt(ThemeReceipt)->Receipt<themes::Saved>,"theme:author","Check this client's exact committed Theme draft.";
    theme_preview(preview::Issue)->preview::Issued,"theme:author","Create a private preview tied to this grant. A content snapshot also requires content:read. Keep the URL private.";
    content_publish_review(ContentReview)->publication::Preconditions,"content:publish","Review dependencies for one exact content head using active settings and Theme.";
    content_publish(PublishContent)->publication::Applied,"content:publish","Publish only the reviewed content head. Retry with the identical operation UUID and conditions.";
    content_publish_receipt(ContentStatus)->Receipt<publication::Applied>,"content:publish","Inspect this client's single-content publication operation.";
    theme_publish_review(ThemeReview)->publication::ThemeReview,"theme:publish","Review a retained Theme revision UUID or builtin for activation on live content.";
    theme_publish(PublishTheme)->publication::Applied,"theme:publish","Activate only the reviewed Theme revision or builtin. Keep pending content and settings unchanged.";
    theme_publish_receipt(ThemeStatus)->Receipt<publication::Applied>,"theme:publish","Inspect this client's exact Theme activation operation.";
    draft_receipt(Lookup)->LookupResult,"draft:write","Look up a committed draft operation for this connection.";
}

async fn mcp(
    network: bool,
    request: Request,
    binding: &Binding,
    access: Access,
) -> Result<Response> {
    let bridge = Bridge {
        access: Arc::new(access),
        context: Context::current().ok_or_else(|| laravel::abort(500))?,
    };
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        // The same native LimitBody middleware owns the request budget
        // for both transports. Do not add the SDK's separate 4 MiB cap.
        .with_max_request_body_bytes(usize::MAX)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_allowed_hosts([binding.origin().trim_start_matches("https://")])
        .with_allowed_origins([binding.origin()]);
    if network {
        serve_mcp(Network(bridge), request, config).await
    } else {
        serve_mcp(bridge, request, config).await
    }
}

async fn serve_mcp<S: rmcp::ServerHandler + Clone + 'static>(
    bridge: S,
    request: Request,
    config: StreamableHttpServerConfig,
) -> Result<Response> {
    let service = StreamableHttpService::new(
        move || Ok(bridge.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let response = service
        .oneshot(request.into_http())
        .await
        .map_err(|_| laravel::abort(500))?;
    Ok(Response::new(response.map(Body::new)))
}

pub(crate) fn fields(bytes: &[u8]) -> Result<Value> {
    let mut fields = serde_json::Map::new();
    for (key, value) in url::form_urlencoded::parse(bytes) {
        if fields
            .insert(key.into_owned(), Value::String(value.into_owned()))
            .is_some()
        {
            return Err(laravel::abort(400));
        }
    }
    Ok(Value::Object(fields))
}

fn error(status: u16, key: &str) -> Response {
    let mut body = json!({"error":key});
    if let Some(message) = hint(key) {
        body["hint"] = json!(message);
    }
    Response::new(Json(body)).with_status(status)
}

async fn credentials(owner: Scope, path: &str, mut request: Request) -> Result<Response> {
    request.load_input().await?;
    let form = fields(request.content().ok_or_else(|| laravel::abort(400))?)?;
    let required = |key: &str| {
        form[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| laravel::abort(400))
    };
    if path == "/oauth/revoke" {
        oauth::revoke(owner, required("client_id")?, required("token")?).await?;
        return Ok(Response::new(""));
    }
    let result = match required("grant_type")? {
        "authorization_code" => {
            let exchange = serde_json::from_value(form).map_err(|_| laravel::abort(400))?;
            oauth::exchange(owner, &exchange).await
        }
        "refresh_token" => {
            let refresh = serde_json::from_value(form).map_err(|_| laravel::abort(400))?;
            oauth::refresh(owner, &refresh).await
        }
        _ => return Ok(error(400, "unsupported_grant_type")),
    };
    match result {
        Ok(token) => Ok(Response::new(Json(token)).with_header("pragma", "no-cache")),
        Err(e) if e.status().as_u16() == 400 && e.to_string() == "invalid_scope" => {
            Ok(error(400, "invalid_scope"))
        }
        Err(e) if e.status().is_client_error() => Ok(error(400, "invalid_grant")),
        Err(e) => Err(e),
    }
}

pub(crate) const AUTH_SERVER: &str = "/.well-known/oauth-authorization-server";
pub(crate) const RESOURCE: &str = "/.well-known/oauth-protected-resource";

pub(crate) fn endpoint<'a>(path: &'a str, binding: &Binding) -> Option<&'a str> {
    let base = binding.base_path().trim_end_matches('/');
    if let Some(resource) = path
        .strip_prefix(RESOURCE)
        .and_then(|s| s.strip_prefix(base))
    {
        return match resource {
            "/api" => Some("api"),
            "/mcp" => Some("mcp"),
            _ => None,
        };
    }
    if path
        .strip_prefix(AUTH_SERVER)
        .and_then(|s| s.strip_prefix(base))
        == Some("/oauth")
    {
        return Some("issuer");
    }
    let relative = path.strip_prefix(base)?;
    (matches!(relative, "/mcp" | "/oauth/token" | "/oauth/revoke") || relative.starts_with("/api/"))
        .then_some(relative)
}
pub(crate) async fn serve(
    owner: Scope,
    binding: &Binding,
    path: &str,
    request: Request,
) -> Response {
    dispatch(owner, binding, path, request)
        .await
        .unwrap_or_else(|e| {
            let status = e.status().as_u16();
            error(status, &problem(e))
        })
        .with_header("cache-control", "private, no-store")
        .with_header("x-content-type-options", "nosniff")
}

async fn dispatch(
    owner: Scope,
    binding: &Binding,
    path: &str,
    mut request: Request,
) -> Result<Response> {
    if !binding.origin().starts_with("https://") || !oauth::enabled(owner).await? {
        return Err(laravel::abort(404));
    }
    let address = binding.address();
    let base = address.trim_end_matches('/');
    let issuer = format!("{base}/oauth");
    let authorize = format!("{address}?view=authorize");
    let token_url = format!("{issuer}/token");
    let scopes = oauth::SCOPES.iter().map(|(s, _, _)| *s).collect::<Vec<_>>();
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        let document = match path {
            "issuer" => {
                json!({"issuer":issuer,"authorization_endpoint":authorize,"token_endpoint":token_url,
            "revocation_endpoint":format!("{issuer}/revoke"),"revocation_endpoint_auth_methods_supported":["none"],
            "response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],"token_endpoint_auth_methods_supported":["none"],
            "scopes_supported":scopes,"code_challenge_methods_supported":["S256"],"authorization_response_iss_parameter_supported":true})
            }
            "api" | "mcp" => {
                json!({"resource":format!("{base}/{path}"),"authorization_servers":[issuer],"scopes_supported":scopes,"bearer_methods_supported":["header"]})
            }
            "/api/openapi.json" => {
                let (paths, schemas) = if owner == Scope::Control {
                    network_paths()
                } else {
                    paths()
                };
                json!({"openapi":"3.1.0","info":{"title":"AChrix","version":"1"},
            "servers":[{"url":format!("{base}/api")}],"paths":paths,
            "components":{"schemas":schemas,"securitySchemes":{"oauth":{"type":"oauth2","flows":{"authorizationCode":{
            "authorizationUrl":authorize,"tokenUrl":token_url,"refreshUrl":token_url,"scopes":(oauth::SCOPES.iter().map(|(s,_,desc)|(*s,*desc)).collect::<std::collections::BTreeMap<_,_>>())}}}}}})
            }
            _ => return Ok(error(405, "method_not_allowed").with_header("allow", "POST")),
        };
        return Ok(Response::new(Json(document)));
    }
    if request.method() != Method::POST {
        return Ok(error(405, "method_not_allowed"));
    }
    let content_type = request
        .header("content-type")
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    if matches!(path, "/oauth/token" | "/oauth/revoke") {
        if !content_type.eq_ignore_ascii_case("application/x-www-form-urlencoded")
            || request.header("authorization").is_some()
        {
            return Err(laravel::abort(400));
        }
        return credentials(owner, path, request).await;
    }
    let (channel, resource) = if path == "/mcp" {
        (Channel::Mcp, "mcp")
    } else if path.starts_with("/api/") {
        (Channel::Api, "api")
    } else {
        return Ok(error(405, "method_not_allowed"));
    };
    let challenge = || {
        let base = binding.base_path().trim_end_matches('/');
        let metadata = format!("{}{RESOURCE}{base}/{resource}", binding.origin());
        error(401, "invalid_token").with_header(
            "www-authenticate",
            format!("Bearer resource_metadata=\"{metadata}\""),
        )
    };
    let Some(bearer) = request.bearer_token() else {
        return Ok(challenge());
    };
    if request.headers().get_all("authorization").iter().count() != 1 {
        return Ok(challenge());
    }
    let access = match Access::authenticate(owner, channel, bearer).await {
        Ok(a) => a,
        Err(e) if e.status().is_client_error() => return Ok(challenge()),
        Err(e) => return Err(e),
    };
    if channel == Channel::Mcp {
        return mcp(owner == Scope::Control, request, binding, access).await;
    }
    if !content_type.eq_ignore_ascii_case("application/json") {
        return Ok(error(415, "invalid_request"));
    }
    request.load_input().await?;
    let name = &path[5..];
    let body = request.content().ok_or_else(|| laravel::abort(400))?;
    if owner == Scope::Control {
        network_call(name, body, &access).await
    } else {
        call(name, body, &access).await
    }
}
