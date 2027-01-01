// SPDX-License-Identifier: MPL-2.0
//! Bearer-only transports. Neither protocol can construct a browser identity.
mod files;
mod guidance;
use crate::editorial::{recovery, suggestions};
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
use crate::{
    admin::{
        access as admin, availability, insights, inventory, onboarding, operations, overview,
        remote,
    },
    editorial::access as content_ops,
    media::access as assets,
    publication::settings as public_settings,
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
    /// Choose post or page. Use the same kind and filters across pages.
    kind: store::Kind,
    /// Pass next from the previous page. Omit for the first page and stop on null.
    after: Option<String>,
    /// Positive page size. Defaults to 25.
    size: Option<i64>,
    /// Text to match in title, route or body. Omit to browse.
    search: Option<String>,
    /// Use draft, published, pending or trash. Omitting status excludes trash.
    status: Option<String>,
    /// Filter draft heads by term UUID, including descendants and merged sources.
    term_id: Option<String>,
    /// Draft heads using this linked library block.
    block_id: Option<String>,
}
#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    /// Content UUID from content_list or a saved draft receipt.
    content_id: String,
    /// Exact revision UUID from content_history. Omit for the current head.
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
    /// Original draft operation UUID on this connection and site.
    operation_id: String,
}
#[derive(JsonSchema, Serialize)]
struct LookupResult {
    receipt: Option<store::Receipt>,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicationDiagnostics {}

impl PublicationDiagnostics {
    async fn run(self, a: SiteAccess<'_>) -> Result<publication::routing::Report> {
        let (actor, site) = a.target_actor();
        publication::routing::diagnostics(actor, site).await
    }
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
                block_id: self.block_id.as_deref(),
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
    /// The selected site's arguments. Pass {} for a no-argument operation.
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

impl inventory::Query {
    async fn run_owner(self, actor: &crate::accounts::Principal) -> Result<inventory::Listing> {
        inventory::list(actor, self).await
    }
}
impl inventory::DailyQuery {
    async fn run_owner(self, actor: &crate::accounts::Principal) -> Result<inventory::DailyPage> {
        inventory::daily(actor, self).await
    }
}
impl inventory::Inspect {
    async fn run_owner(self, actor: &crate::accounts::Principal) -> Result<insights::Observation> {
        inventory::observe(actor, self).await
    }
}
impl inventory::Change {
    async fn run_owner(self, actor: &crate::accounts::Principal) -> Result<inventory::Groups> {
        inventory::save(actor, self).await
    }
}

impl onboarding::Options {
    async fn run_owner(self, actor: &crate::accounts::Principal) -> Result<onboarding::Targets> {
        onboarding::options(actor, self).await
    }
}
impl onboarding::Input {
    async fn run_owner(self, actor: &crate::accounts::Principal) -> Result<onboarding::Review> {
        onboarding::review(actor, self).await
    }
}
impl onboarding::Apply {
    async fn run_owner(self, actor: &crate::accounts::Principal) -> Result<onboarding::Created> {
        onboarding::create(actor, self).await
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
            "media_profile_conflict"
                | "schedule_conflict"
                | "host_operation_review_required"
                | "taxonomy_head_conflict"
                | "taxonomy_slug_conflict"
                | "taxonomy_operation_conflict"
                | "taxonomy_not_published"
                | "publication_operation_conflict"
                | "publication_route_already_owned"
                | "publication_route_binding_conflict"
                | "publication_origin_robots_owner"
                | "publication_redirect_target_missing"
                | "publication_review_changed"
                | "publication_prepared_exists"
                | "publication_generation_unknown"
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
                    | "invalid_shared_block"
                    | "invalid_block_range"
                    | "invalid_content_cursor"
                    | "invalid_history_cursor"
                    | "invalid_navigation_link"
                    | "invalid_public_settings"
                    | "publication_serving_not_configured"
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
    if status == 503
        && matches!(
            error.to_string().as_str(),
            "media_preparation_unconfirmed" | "host_operation_unconfirmed"
        )
    {
        return error.to_string();
    }
    if status >= 500 {
        laravel::report(error);
    }
    problem_code(status).to_owned()
}

// Advice is allowlisted and never includes submitted content or internal errors.
fn hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "invalid_token" => {
            "Use a valid bearer for this exact API or MCP resource. Refresh if renewable or reconnect."
        }
        "insufficient_scope" => {
            "Check connection_capabilities, the selected site and any additional permissions for this input. Do not repeat unchanged."
        }
        "invalid_input" => {
            "Compare the arguments with the input schema and check IDs on this site."
        }
        "not_found" => "Check the operation name, target and exact IDs on this connection.",
        "conflict" => "Read current state and check the operation receipt before retrying.",
        "invalid_page_size" => "Use a positive integer page size or omit size to use the default.",
        "invalid_content_cursor" | "invalid_history_cursor" | "invalid_media_cursor" => {
            "Use next from the previous page of the same query or omit after to restart."
        }
        "invalid_theme_asset_identity" => {
            "Copy the exact digest and byte_count returned by theme_asset or theme_asset_file."
        }
        "invalid_media_identity" | "invalid_theme_identity" => {
            "Check non-nil resource and revision UUIDs against the selected site."
        }
        "invalid_content_status" => "Use draft, published, pending or trash, or omit status.",
        "schedule_conflict" => {
            "Read schedule_list and the current post head again before changing a schedule."
        }
        "taxonomy_head_conflict" => "Read taxonomy_open again and reconcile with the current head.",
        "duplicate_publication_selection" => {
            "Use each content_id only once across the first selection and additional items."
        }
        "publication_review_changed" => {
            "Repeat the matching publication review and check the updated plan before applying."
        }
        "publication_prepared_exists" | "publication_generation_unknown" => {
            "Inspect publication_review and the original receipt before further publication."
        }
        "media_preparation_unconfirmed" => {
            "Inspect media_history for this source before retrying preparation."
        }
        "host_operation_unconfirmed" => {
            "With operations:read check operations_status for the latest host result. A missing or different operation ID does not rule out execution. Reconcile before dispatching again."
        }
        "invalid_shared_block" => {
            "Use a saved block with its exact snapshot or detach the content to edit independently."
        }
        "invalid_block_range" => {
            "Use an index and removal count within the expected head's top-level document content."
        }
        "invalid_media_profile" => {
            "Supply positive pixel widths and qualities from 1 to 100 or null to disable a format."
        }
        "media_profile_conflict" => "Read media_profile again before applying changes.",
        "invalid_file_reference" => "Supply the attachment file_id and a fresh HTTPS download_url.",
        "outbound_invalid_url" => "Use an absolute HTTPS URL without credentials or a fragment.",
        "outbound_disabled" => {
            "Remote transfer is off. Use the existing local upload or base64 operation."
        }
        "outbound_destination_denied" => {
            "Use a permitted HTTPS origin or upload the file directly."
        }
        "outbound_too_large" => "Check the operator's transfer budget or use direct upload.",
        "outbound_redirect_denied" => "Supply the final HTTPS URL without a redirect.",
        "outbound_dns_failed"
        | "outbound_fetch_failed"
        | "outbound_invalid_response"
        | "outbound_timeout" => {
            "Check the remote service and TLS. For an expired link, obtain a fresh URL for the same bytes."
        }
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
            "Use a relative or permitted absolute URL in link.attrs.href or button.attrs.href, with no control characters. doc.attrs.seo.canonical accepts relative or HTTP(S) addresses without credentials."
        }
        "invalid_media_reference" => {
            "Use non-nil UUIDs for mediaId and sourceRevision on the selected site."
        }
        "media_representation_unavailable" => {
            "Check the exact mediaId and sourceRevision. Prepare that source with media_prepare before saving."
        }
        "invalid_public_redirect" => {
            "Use distinct site paths as sources. Target a published site path or absolute HTTP(S) URL without credentials. Avoid loops and chains."
        }
        "publication_redirect_target_missing" => {
            "Check that each local redirect target will be public in this generation."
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

fn field_advice(
    error: &laravel::Error,
    network: bool,
    operation: &str,
) -> Option<(String, String)> {
    let detail = error.downcast_ref::<crate::editorial::document::Diagnostic>()?;
    let prefix = match operation {
        "draft_save" => "draft.document",
        "draft_recovery_save" => "snapshot.draft.document",
        // Patches are validated against the resulting full document.
        _ => "document",
    };
    let wrapper = if network && operation.starts_with("draft_") {
        "input."
    } else {
        ""
    };
    let mut field = format!("{wrapper}{prefix}");
    if !detail.field.is_empty() {
        field.push('.');
        field.push_str(&detail.field);
    }
    let example = if field.ends_with(".alt") {
        r#" Set "alt":"Window light on a coffee cup" or use "" for a decorative image."#
    } else {
        " See the draft_save schema and example."
    };
    let message = format!("{field}: {}{example}", detail.advice);
    Some((field, message))
}

fn tool_problem(error: laravel::Error, network: bool, operation: &str) -> String {
    if let Some((_, message)) = field_advice(&error, network, operation) {
        return format!("{}: {message}", problem(error));
    }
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

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilitiesRequest {}

#[derive(JsonSchema, Serialize)]
struct Capabilities {
    /// True for Control connections. Use sites_list for target IDs.
    network: bool,
    /// Whether this grant supports renewal.
    renewable: bool,
    /// Effective permissions for this connection after account checks.
    scopes: Vec<&'static str>,
    /// Satisfies the baseline scopes. Specific inputs and targets can require more.
    operations: Vec<&'static str>,
}

impl CapabilitiesRequest {
    async fn execute(self, access: &Access) -> Result<Capabilities> {
        let network = access.owner().scope() == Scope::Control;
        let scopes = access.effective_scopes();
        let mut operations = if network {
            Network::eligible(&scopes)
        } else {
            Bridge::eligible(&scopes)
        };
        if !access.owner().grants().administrator {
            operations.retain(|&op| op != "media_original");
        }
        Ok(Capabilities {
            network,
            renewable: access.renewable,
            scopes,
            operations,
        })
    }
}

#[derive(Clone, Copy)]
enum Effect {
    Read,
    Create,
    Change,
    Publish,
    File,
    FileCreate,
}
impl Effect {
    fn file(self) -> bool {
        matches!(self, Self::File | Self::FileCreate)
    }
    fn available(self) -> bool {
        !self.file() || crate::outbound::Purpose::File.enabled()
    }
}

// Inline non-recursive inputs on both transports. Some hosts discard the
// reference target when converting a tool signature to model arguments.
// The catalog is built once. Keep recursive types in each tool's own $defs.
fn input_settings() -> SchemaSettings {
    SchemaSettings::draft2020_12().with(|s| s.inline_subschemas = true)
}

fn tool_input<I: JsonSchema>() -> rmcp::model::JsonObject {
    let mut schema = input_settings()
        .into_generator()
        .into_root_schema_for::<I>();
    let fields = schema.ensure_object();
    fields.remove("title");
    fields.remove("description");
    std::mem::take(fields)
}

fn describe(tool: &mut rmcp::model::Tool, effect: Effect, required: &str) {
    let targeted = tool
        .input_schema
        .get("properties")
        .is_some_and(|p| p.get("site_id").is_some() && p.get("input").is_some());
    if let Some(input) = guidance::example(&tool.name, targeted) {
        Arc::make_mut(&mut tool.input_schema).insert("examples".into(), json!([input]));
    }
    tool.annotations = Some(
        rmcp::model::ToolAnnotations::default()
            .read_only(matches!(effect, Effect::Read))
            .destructive(matches!(
                effect,
                Effect::Change | Effect::Publish | Effect::File
            ))
            .open_world(effect.file() || matches!(effect, Effect::Publish)),
    );
    if effect.file() {
        tool.meta
            .get_or_insert_with(Default::default)
            .insert("openai/fileParams".into(), json!(["file"]));
    }
    let scopes: Vec<_> = required.split_ascii_whitespace().collect();
    tool.meta.get_or_insert_with(Default::default).insert(
        "securitySchemes".into(),
        json!([{"type":"oauth2","scopes":scopes}]),
    );
}

type HttpOperation =
    for<'a> fn(
        &'a [u8],
        &'a Access,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<Response>> + Send + 'a>>;

fn operation_schema<I: JsonSchema, O: JsonSchema>(
    inputs: &mut schemars::SchemaGenerator,
    outputs: &mut schemars::SchemaGenerator,
    tool: &rmcp::model::Tool,
    required: &str,
) -> Value {
    let mut request = json!({"schema":inputs.subschema_for::<I>()});
    if let Some(examples) = tool.input_schema.get("examples") {
        request["example"] = examples[0].clone();
    }
    json!({"post":{
        "operationId":tool.name,"summary":tool.description,"security":[{"oauth":required.split_ascii_whitespace().collect::<Vec<_>>()}],
        "requestBody":{"required":true,"content":{"application/json":request}},
        "responses":{"200":{"description":"Operation result","content":{"application/json":{"schema":outputs.subschema_for::<O>()}}},
        "default":{"description":"Request rejected or unavailable","content":{"application/json":{"schema":{"type":"object","required":["error"],"properties":{"error":{"type":"string"},"hint":{"type":"string"},"field":{"type":"string","description":"Path to a malformed field when it can be identified safely."}}}}}}}
    }})
}

// Keep tool signatures, HTTP dispatch and OpenAPI on one set of operation types.
macro_rules! surface {
    ($bridge:ident,$call:ident,$paths:ident; $($name:ident($input:ty) -> $output:ty, $required:literal, $effect:ident, $description:literal;)+)=>{
        #[rmcp::tool_handler(router = Self::catalog())]
        impl rmcp::ServerHandler for $bridge {
            fn get_info(&self) -> rmcp::model::ServerConfig {
                rmcp::model::ServerConfig::new(rmcp::model::ServerCapabilities::builder().enable_tools().build())
                    .with_server_info(rmcp::model::Implementation::new("AChrix",env!("CARGO_PKG_VERSION")))
                    .with_instructions(guidance::instructions(Self::NETWORK))
            }
        }

        impl $bridge {
            fn catalog() -> &'static rmcp::handler::server::router::tool::ToolRouter<Self> {
                static CATALOG: std::sync::LazyLock<rmcp::handler::server::router::tool::ToolRouter<$bridge>> =
                    std::sync::LazyLock::new(|| {
                        let mut router = $bridge::tool_router();
                        $(if Effect::$effect.available() {
                            describe(&mut router.map.get_mut(stringify!($name)).expect("registered tool").attr, Effect::$effect, $required);
                        } else {
                            router.remove_route(stringify!($name));
                        })+
                        router
                    });
                &CATALOG
            }
            fn eligible(scopes:&[&str])->Vec<&'static str>{
                let mut names=Vec::new();
                $(if Self::catalog().has_route(stringify!($name)) && $required.split_ascii_whitespace().all(|s|scopes.contains(&s)){
                    names.push(stringify!($name));
                })+
                names
            }
        }
        #[tool_router]
        impl $bridge {
            $(
            #[tool(description=$description, input_schema=tool_input::<$input>())]
            async fn $name(&self,Parameters(input):Parameters<$input>)->std::result::Result<rmcp::Json<$output>,String>{
                let bridge=self.bridge();
                bridge.context.clone().scope(async {input.execute(&bridge.access).await.map(rmcp::Json).map_err(|error|tool_problem(error,Self::NETWORK,stringify!($name)))}).await
            }
            )+
        }
        async fn $call(name:&str,body:&[u8],access:&Access)->Result<Response>{
            // Allocate only the selected future, independent of catalog size.
            let handler: HttpOperation = match name{
                $(stringify!($name)=>|body,access|Box::pin(async move {
                    let input=match serde_json::from_slice::<$input>(body){
                        Ok(value)=>value,
                        Err(err)=>return Ok(invalid_request(Some(err))),
                    };
                    Ok(Response::new(Json(input.execute(access).await?)))
                }),)+
                _=>return Err(laravel::abort(404))
            };
            handler(body,access).await
        }
        fn $paths()->(Value,Value){
            // OpenAPI references resolve against the entire document. MCP
            // independently generates a self-contained schema for each tool.
            let mut inputs=input_settings().with(|s|{
                s.definitions_path="/components/schemas".into();
            }).into_generator();
            // A recursive type can have different required fields in each direction.
            let mut outputs=SchemaSettings::draft2020_12().for_serialize().with(|s|{
                s.inline_subschemas=true;
                s.definitions_path="/components/schemas/Results/$defs".into();
            }).into_generator();
            let mut paths=json!({});
            $(if let Some(route)=$bridge::catalog().map.get(stringify!($name)) {
                paths[concat!("/",stringify!($name))]=operation_schema::<$input,$output>(&mut inputs,&mut outputs,&route.attr,$required);
            })+
            let mut schemas=Value::Object(inputs.take_definitions(true));
            let defs=outputs.take_definitions(true);
            if !defs.is_empty(){ schemas["Results"]=json!({"$defs":defs}); }
            (paths,schemas)
        }
    }
}

impl Bridge {
    const NETWORK: bool = false;
    fn bridge(&self) -> &Bridge {
        self
    }
}
impl Network {
    const NETWORK: bool = true;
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
    (taxonomy { $($op:ident($request:ty)->$response:ty,$permission:literal,$permissioneffect:ident,$desc:literal;)+ } $($rest:tt)*)=>{
        taxonomy_calls!{$($op($request)->$response;)+}
        operations!{$($rest)* $($op($request)->$response,$permission,$permissioneffect,$desc;)+}
    };
    (files { $($file:ident($filein:ty)->$fileout:ty,$filescope:literal,$fileeffect:ident,$filedesc:literal;)+ }
        owner { $($owner:ident($ownerin:ty)->$ownerout:ty,$ownerscope:literal,$ownerscopeeffect:ident,$ownerdesc:literal;)+ }
        direct { $($direct:ident($directin:ty)->$directout:ty,$directscope:literal,$directscopeeffect:ident,$directdesc:literal;)+ }
        control { $($control:ident($controlin:ty)->$controlout:ty,$controlscope:literal,$controlscopeeffect:ident,$controldesc:literal;)+ }
        network { $($network:ident($networkin:ty)->$networkout:ty,$networkscope:literal,$networkscopeeffect:ident,$networkdesc:literal;)+ }
        $($name:ident($input:ty) -> $output:ty, $scope:literal,$scopeeffect:ident, $description:literal;)+)=>{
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
        $(
        impl files::Direct<$filein> {
            async fn execute(self,a:&Access)->Result<$fileout>{
                self.input.run(a.target(None)?,self.file).await
            }
        }
        impl files::Selected<$filein> {
            async fn execute(self,a:&Access)->Result<$fileout>{
                let id=parse_id(&self.site_id).map_err(|_|laravel::abort(400))?;
                self.input.run(a.target(Some(id))?,self.file).await
            }
        }
        )+
        $(impl $ownerin{
            async fn execute(self,a:&Access)->Result<$ownerout>{
                self.run_owner(a.owner()).await
            }
        })+
        $(impl $directin{
            async fn execute(self,a:&Access)->Result<$directout>{
                self.run_owner(a.owner()).await
            }
        })+
        $(impl $controlin{
            async fn execute(self,a:&Access)->Result<$controlout>{
                self.run_owner(a.owner()).await
            }
        })+
        $(impl Targeted<$networkin>{
            async fn execute(self,a:&Access)->Result<$networkout>{
                let id=parse_id(&self.site_id).map_err(|_|laravel::abort(400))?;
                self.input.run(a.target(Some(id))?).await
            }
        })+
        surface!{Bridge,call,paths;
            $($file(files::Direct<$filein>)->$fileout,$filescope,$fileeffect,$filedesc;)+
            connection_capabilities(CapabilitiesRequest)->Capabilities,"",Read,"Check current bearer scopes and baseline operations before planning work. Live target and input checks still apply.";
            $($owner($ownerin)->$ownerout,$ownerscope,$ownerscopeeffect,$ownerdesc;)+
            $($direct($directin)->$directout,$directscope,$directscopeeffect,$directdesc;)+
            $($name($input)->$output,$scope,$scopeeffect,$description;)+
        }
        surface!{Network,network_call,network_paths;
            $($file(files::Selected<$filein>)->$fileout,$filescope,$fileeffect,$filedesc;)+
            connection_capabilities(CapabilitiesRequest)->Capabilities,"",Read,"Check current bearer scopes and baseline operations before planning work. Live target and input checks still apply.";
            $($owner($ownerin)->$ownerout,$ownerscope,$ownerscopeeffect,$ownerdesc;)+
            $($control($controlin)->$controlout,$controlscope,$controlscopeeffect,$controldesc;)+
            $($network(Targeted<$networkin>)->$networkout,$networkscope,$networkscopeeffect,$networkdesc;)+
            sites_list(Sites)->Inventory,"",Read,"List active sites and their target IDs.";
            $($name(Targeted<$input>)->$output,$scope,$scopeeffect,$description;)+
        }
    }
}

operations! {
    taxonomy {
    taxonomy_list(tax::List)->tax::Terms,"content:read",Read,"List categories and tags with counts. Filter by kind, parent or search text.";
    taxonomy_tree(tax::Tree)->tax::Terms,"content:read",Read,"Browse roots or one parent at a time. Continue with the next cursor.";
    taxonomy_resolve(tax::Resolve)->tax::Terms,"content:read",Read,"Supply searchable text to find candidate names, slugs and aliases. Never creates or merges.";
    taxonomy_open(tax::Open)->tax::Term,"content:read",Read,"Read one site term including its current head and public revision.";
    taxonomy_usages(tax::Usages)->tax::UsagePage,"content:read",Read,"Inspect assignments on current drafts and published posts.";
    taxonomy_save(tax::Save)->tax::Saved,"taxonomy:manage",Change,"Create or edit a category or tag with a fresh operation UUID. New image selections need media:manage.";
    taxonomy_move(tax::Move)->tax::Saved,"taxonomy:manage",Change,"Reparent a category using its expected head. Null makes a root.";
    taxonomy_merge(tax::Merge)->tax::Saved,"taxonomy:manage",Change,"Merge into an existing term without deleting post history.";
    taxonomy_delete(tax::Delete)->tax::Saved,"taxonomy:manage",Change,"Retire a term, optionally replacing it and reparenting children.";
    taxonomy_receipt(tax::Receipt)->Receipt<tax::Saved>,"taxonomy:manage",Read,"Inspect this connection’s term mutation receipt.";
    taxonomy_publish_review(activation::Empty)->TaxonomyReview,"taxonomy:publish",Read,"Review all pending taxonomy changes for this site and obtain exact activation preconditions.";
    taxonomy_publish(activation::Publish)->publication::Applied,"taxonomy:publish",Publish,"Activate reviewed taxonomy changes only. Retry with identical operation ID and preconditions.";
    taxonomy_publish_receipt(activation::Lookup)->Receipt<publication::Applied>,"taxonomy:publish",Read,"Recover the result of a taxonomy activation by this connection.";
    }
    files {
        media_upload_file(files::Original)->media::MediaItem,"media:manage",File,"Import a chat image into private Media. Send file and input at the top level. Use a fresh source UUID, query media_receipt before retry with a renewed URL.";
        theme_asset_file(files::Asset)->model::AssetRef,"theme:author",FileCreate,"Store a chat attachment as a private Theme asset at input.path. Use the returned reference when saving. Does not publish.";
        theme_import_file(files::Bundle)->themes::Saved,"theme:archive",File,"Import a trusted Theme ZIP attachment as an inactive revision. Keep the same revision and bytes on retry.";
    }
    owner {
        profile_view(remote::ProfileView)->remote::Profile,"profile:manage",Read,"Read the connected human account profile. Account grants do not override connection permissions.";
        profile_avatar(remote::Avatar)->remote::Updated,"profile:manage",Change,"Update your own picture. Supply owner from profile_view and preset 0–23 or base64 of a 128x128 RGB raster.";
        connections_list(remote::ConnectionsList)->remote::Connections,"connections:own",Read,"Inspect your own grants on this binding, including the current connection ID.";
        connection_disconnect(remote::Disconnect)->remote::Updated,"connections:own",Change,"Confirm disconnecting one of your grants, including the current connection. This also ends renewal.";
    }
    direct {
        profile_associate(admin::Associate)->admin::Updated,"profile:associate",Change,"Replace your local site login with an existing shared identity. Requires both passwords and confirmation. Invalidates old access. Sign in again to reconcile uncertain results.";
    }
    control {
        site_inventory(inventory::Query)->inventory::Listing,"inventory:read",Read,"Search and sort active sites and their shared Control groups. Use group_id to filter. Pass site_id to site_observation for a single site, or use site_daily for daily checks.";
        site_daily(inventory::DailyQuery)->inventory::DailyPage,"inventory:read",Read,"Check daily publishing across active sites. Optionally filter by group_id. Follow next with after until null. Statuses may overlap. Use content:read and content:publish for warnings and exact links. Unknown or stale data must be rechecked before acting.";
        site_observation(inventory::Inspect)->insights::Observation,"inventory:read",Read,"Read site updates, latest live post, today's activity in the site zone, next schedule and error count. For next_schedule warnings and IDs include content:read and content:publish. Use schedule_list with attention_only for errors. Set details=true for more.";
        site_group_save(inventory::Change)->inventory::Groups,"inventory:manage",Change,"Organize active sites in shared Control groups without changing access. For creation use a new id and null expected. Otherwise pass the exact observed group as expected. A null group deletes it.";
        site_availability_list(availability::List)->availability::Listing,"sites:availability",Read,"List active, disabled and interrupted sites for explicit availability changes. An unfinished change must be resumed in its original direction.";
        site_availability_review(availability::Review)->availability::Plan,"sites:availability",Read,"Review the site_id, desired enabled state, addresses, public delivery and schedule impact before confirmation.";
        site_availability_apply(availability::Apply)->availability::Receipt,"sites:availability",Publish,"Confirm a reviewed disable or reactivation. Supply site_id, enabled, review_digest and confirm=true. Repeat exactly on uncertain delivery. Overdue posts need review.";
        site_create_options(onboarding::Options)->onboarding::Targets,"sites:create",Read,"List host-prepared site IDs with data and Media placement and publication configuration.";
        site_create_review(onboarding::Input)->onboarding::Review,"sites:create",Read,"Check the chosen site_id, public and management URLs and optional preview origin. Review the returned input and placement before registration.";
        site_create(onboarding::Apply)->onboarding::Created,"sites:create",Create,"Register a site in Control with the exact input and review_digest from site_create_review. Retry unchanged after an uncertain response. Registration does not configure ingress or certificates or imply public availability.";
        control_accounts_list(admin::ControlList)->admin::Accounts,"accounts:manage",Read,"List Control accounts and their grants.";
        control_accounts_create_local(admin::ControlCreate)->admin::Created,"accounts:manage",Create,"Create a Control account, distinct from a shared credential. Retry with identical creation UUID and input.";
        control_accounts_set_grants(admin::ControlGrants)->admin::Updated,"accounts:manage",Change,"Replace grants for a Control account. Read control_accounts_list before reconciling an uncertain update. Removing your own administrator rights also ends network access.";
        shared_identities_list(admin::SharedList)->admin::Identities,"accounts:manage",Read,"List installation-owned shared identities and status.";
        shared_identity_create(admin::CreateShared)->admin::Created,"accounts:manage",Create,"Create a shared identity without site membership or Control access. Retry with identical creation UUID and input.";
        control_session_policy(admin::ControlPolicy)->crate::sessions::IdlePolicy,"settings:manage",Read,"Read the installation default interactive session lifetime in minutes.";
        control_session_policy_set(admin::ControlSetPolicy)->admin::Updated,"settings:manage",Change,"Change or reset the network default lifetime, including current sessions on inheriting sites.";
        control_connection_settings(remote::ControlSettings)->oauth::Settings,"connections:manage",Read,"Read Control connection status, registered clients and host policies for CIMD and file intake.";
        control_connections_enable(remote::ControlEnable)->remote::Updated,"connections:manage",Change,"Control connections. Enable or disable connections. Disabling requires confirm=true and revokes existing grants.";
        control_client_register(remote::ControlRegister)->remote::Updated,"connections:manage",Change,"Control connections. Register a public client with exact callback URLs.";
        control_client_unregister(remote::ControlUnregister)->remote::Updated,"connections:manage",Change,"Control connections. Confirm removal of a registered client and its grants. If uncertain, inspect registrations before any further change.";
    }
    network {
        theme_copy(themes::ThemeCopy)->themes::Saved,"theme:archive",Create,"Copy source_site_id and exact source_revision_id with its assets to the selected site. Use fresh destination theme_id and revision_id. Retry unchanged. Does not publish.";
        public_settings_reuse_review(public_settings::Reuse)->public_settings::Proposal,"publication:manage",Read,"Compare exact source settings with the selected destination. Choose fields from proposed, preserve other current values and use public_settings_save with expected_head. Check links and choose replacement images only on the destination.";
        accounts_create_linked(admin::CreateLinked)->admin::Created,"accounts:manage",Create,"Create one membership for an enabled shared identity. Retry with the same creation UUID and grants.";
        accounts_recover_shared(admin::Recover)->admin::Recovered,"accounts:manage",Change,"Confirm re-association of an unlinked site account with the selected shared identity using the observed account epoch.";
    }
    accounts_list(admin::List)->admin::Accounts,"accounts:manage",Read,"List accounts, credential status, current grants and account pictures.";
    accounts_create_local(admin::CreateLocal)->admin::Created,"accounts:manage",Create,"Create a local site account. Reuse the same creation UUID and input to check retained state on retry.";
    accounts_set_grants(admin::SetGrants)->admin::Updated,"accounts:manage",Change,"Replace grants on one account. Read accounts_list before reconciling an uncertain update. Removing your own administrator rights takes effect immediately.";
    session_policy(admin::Policy)->crate::sessions::IdlePolicy,"settings:manage",Read,"Read the default, override and effective interactive session lifetime in minutes.";
    session_policy_set(admin::SetPolicy)->admin::Updated,"settings:manage",Change,"Change the site's interactive session lifetime, including current sessions. Reset to inherit the Control default.";
    content_suggest(suggestions::Suggest)->Page<suggestions::Suggestion>,"content:read",Read,"Find similar articles by title and body, excluding an optional content UUID. Use active_title and the confirmed public_url when linking to live pages.";
    block_list(store::blocks::List)->Page<store::blocks::Block>,"content:read",Read,"Read reusable block heads. Copy snapshot into document.content or wrap it as sharedBlock with attrs.blockId and attrs.revisionId. Linked copies remain pinned until explicitly refreshed and published.";
    block_save(store::blocks::Keep)->store::blocks::Block,"content:read draft:write",Change,"Keep a block from a saved revision by zero-based index. Choose fresh block and revision UUIDs or supply the existing block and expected_revision with a fresh revision UUID. Changes no articles.";
    content_compare(store::blocks::Compare)->store::blocks::Comparison,"content:read",Read,"Compare top-level blocks of two revisions by zero-based index. Null denotes absence.";
    content_patch(store::blocks::Patch)->store::SaveOutcome,"content:read draft:write",Change,"Replace a block range in the exact expected head. Save as a draft only. Use a fresh operation UUID and retry unchanged. Check draft_receipt.";
    draft_recoveries(recovery::List)->Page<recovery::Entry>,"draft:write",Read,"List this grant's private working copies by kind and content. Omit content_id to include all private copies of the kind. Set new_only to list only new drafts.";
    draft_recovery_open(recovery::Exact)->recovery::Snapshot,"draft:write",Read,"Read one private working copy by its observed snapshot UUID.";
    draft_recovery_save(recovery::Write)->recovery::Changed,"draft:write",Change,"Back up without advancing draft history. Send snapshot with draft in draft_save format and route_edited (boolean). Choose a new UUID. Pass previous_id to replace an observed snapshot. Retry an uncertain request unchanged.";
    draft_recovery_discard(recovery::Discard)->recovery::Changed,"draft:write",Change,"Dismiss only the specified private working copy. Never removes a saved revision.";
    content_history(content_ops::History)->Page<store::RevisionInfo>,"content:read",Read,"List saved revisions newest first. Continue with the next cursor.";
    content_observation(content_ops::Observe)->store::ContentObservation,"content:read",Read,"Read the current head, lock, pending selection and active revision without the document body.";
    content_preview(content_ops::Preview)->content_ops::PreviewResult,"content:read",Read,"Inspect content-only HTML and structural checks. Resolve image placeholders with revision_image. For visual QA use theme_preview with this saved revision. Keep previews private.";
    draft_defaults(content_ops::Defaults)->content_ops::DraftDefaults,"draft:write",Read,"Start a post or page with the published language and direction, current schema version and empty document. Preserve deliberate overrides.";
    page_templates(content_ops::Templates)->content_ops::TemplateList,"draft:write",Read,"List active Theme layout keys and labels for page drafts.";
    content_restore(store::Restore)->store::SaveOutcome,"content:read draft:write",Change,"Copy a saved revision to a fresh draft at expected_head. Reuse the same operation UUID on retry. Does not publish.";
    bulk_content(store::bulk::Bulk)->store::bulk::Results,"content:read draft:write",Change,"Trash or restore drafts without changing history, or duplicate saved heads as private drafts. Withdraw or cancel publication before trashing. Each item commits separately. Inspect draft_receipt or retry the same item and UUID on uncertainty.";
    content_lock(store::LockChange)->store::LockOutcome,"content:read draft:write locks:manage",Change,"Acquire with a fresh lock UUID or release the exact observed lock. Releasing another actor’s lock also requires locks:recover.";
    public_settings_view(content_ops::SettingsView)->public_settings::View,"publication:manage",Read,"Read public settings, history and robots plans. Omit revision_id for the current draft.";
    public_settings_save(public_settings::Save)->public_settings::Saved,"publication:manage",Change,"Save complete public settings privately. Adding a new logo or favicon source requires media:read. Use a new revision UUID and the observed head. Replay exactly after uncertain delivery.";
    public_settings_select(content_ops::SettingsSelect)->content_ops::Intent,"publication:manage",Change,"Queue a public settings revision for batch publication. Null selects defaults.";
    theme_select(content_ops::ThemeSelect)->content_ops::Intent,"publication:manage",Change,"Queue a retained Theme revision for batch publication. Null selects the built-in Theme.";
    publication_select(content_ops::Selection)->content_ops::Intent,"publication:manage",Change,"Copy intent_version and active_generation from publication_review. Queue a post or page and optional additional items atomically. Use a saved revision_id or explicit null for withdrawal or cancellation. Review again before applying.";
    publication_diagnostics(PublicationDiagnostics)->publication::routing::Report,"publication:manage",Read,"Check confirmed public HTML for broken internal links, orphan pages and duplicate metadata. Include anonymous missing path counts if enabled and available.";
    publication_review(content_ops::Review)->publication::Review,"publication:manage",Read,"Review the whole pending batch, dependencies and recovery state. Inspect every pending page before applying.";
    publication_apply(content_ops::Batch)->publication::Applied,"publication:manage",Publish,"Activate all reviewed content, withdrawals, settings and Theme changes. Confirmed batch_items include per-item URLs. To recover, retry the identical batch with its original operation UUID.";
    publication_receipt(content_ops::BatchStatus)->Receipt<publication::Applied>,"publication:manage",Read,"Inspect this connection’s batch operation by UUID. On confirmation, read batch_items for each activated revision and public URL. Withdrawals have null URLs.";
    connection_settings(remote::Settings)->oauth::Settings,"connections:manage",Read,"Read site connection status, registered clients and host policies for CIMD and file intake.";
    connections_enable(remote::Enable)->remote::Updated,"connections:manage",Change,"Site connections. Enable or disable connections. Disabling requires confirm=true and revokes existing grants.";
    client_register(remote::Register)->remote::Updated,"connections:manage",Change,"Site connections. Register a public client with exact callback URLs.";
    client_unregister(remote::Unregister)->remote::Updated,"connections:manage",Change,"Site connections. Confirm removal of a registered client and its grants. If uncertain, inspect registrations before any further change.";
    site_overview(remote::Summary)->overview::Overview,"content:read",Read,"Read the selected site inventory. Includes recent post schedules with content:publish and pending publication with publication:manage.";
    operations_status(remote::Status)->operations::OperationsView,"operations:read",Read,"Inspect site health and enrolled host operations with their current status.";
    host_operation_review(remote::Review)->operations::HostReview,"operations:run",Create,"Review an enrolled host task for this site with a fresh operation UUID before dispatch.";
    host_operation_apply(remote::Apply)->operations::HostReview,"operations:run",Publish,"Dispatch the reviewed host task using its exact digest, task and operation UUID. Check status after uncertain responses.";
    media_ready_list(assets::ReadyList)->Page<media::MediaItem>,"media:read",Read,"List the latest selectable prepared version per Media item.";
    media_original(assets::Original)->assets::Download,"media:read",Read,"Download the exact private Media original as base64. Requires a current administrator.";
    media_image(assets::Image)->assets::Download,"media:read",Read,"Download the clean prepared image for one exact Media source as base64.";
    revision_image(assets::RevisionImage)->assets::Download,"content:read",Read,"Download a prepared image referenced by this exact saved content revision as base64.";
    theme_export(assets::ThemeExport)->assets::Download,"theme:archive",Read,"Download an exact Theme revision and assets as a base64 ZIP. Omit revision_id for the built-in Theme.";
    theme_import(assets::ThemeImport)->themes::Saved,"theme:archive",Change,"Import a base64 Theme ZIP as an inactive revision. Use a fresh revision UUID and observed head. Repeat unchanged on retry.";
    theme_asset_download(assets::ThemeAssetDownload)->assets::Download,"theme:archive",Read,"Download one declared Theme asset by exact revision_id and path as base64.";
    schedule_list(sched::List)->sched::Page,"content:read content:publish",Read,"List scheduled posts and current warnings. Filter by month in the site zone or attention_only for failures. Query a schedule_id for terminal results.";
    schedule_zones(sched::ZoneList)->sched::Zones,"content:publish",Read,"List supported time zones.";
    schedule_timezone(sched::SetZone)->sched::Zone,"content:publish",Change,"Set the site zone for future scheduling. Existing instants stay fixed.";
    schedule_save(sched::Save)->sched::Schedule,"content:publish",Publish,"Schedule the current post head if it differs from the live revision and matches any pending selection. Check revision_warning and connection_warning. Warnings do not block scheduling. Use expected_schedule to replace. Retry with the same operation UUID.";
    schedule_cancel(sched::Cancel)->sched::Schedule,"content:publish",Change,"Cancel a pending schedule by its current ID.";
    schedule_publish_now(sched::PublishNow)->sched::Schedule,"content:publish",Publish,"Publish the scheduled revision immediately. Query schedule_list by schedule_id if processing.";
    content_list(List)->store::Page<store::Summary>,"content:read",Read,"List content by kind, filtering current titles, routes and body text in Persian or English, optionally by status.";
    content_open(Open)->store::Revision,"content:read",Read,"Read a revision or the current head. For edits send the complete draft with its observed expected_head.";
    draft_save(Save)->store::SaveOutcome,"draft:write",Change,"Save privately. Start with draft_defaults. Optional document.attrs.featuredImage and document.attrs.seo.socialImage each require mediaId, sourceRevision and alt. Use the same fields for mediaReference.attrs. Inspect status: saved or replayed returns a receipt. On head_conflict reopen and reconcile. Adding image references requires media:read or media:manage. Use a new UUID per operation. Replay the same operation on uncertain delivery.";
    media_list(MediaList)->Page<media::MediaItem>,"media:manage",Read,"List current Media originals and preparation status.";
    media_history(MediaHistory)->media::MediaHistory,"media:manage",Read,"List immutable source versions and the current Media head.";
    media_upload(MediaUpload)->media::MediaItem,"media:manage",Change,"Upload JPEG, PNG, WebP, AVIF or SVG as base64. Inspect outputs and processing status. Replace only an observed head. Reuse the exact source UUID and bytes on retry.";
    media_profile(media::ProfileRead)->media::ProfileView,"settings:manage",Read,"Read automatic image widths and quality for the selected site.";
    media_profile_save(media::ProfileWrite)->media::ProfileView,"settings:manage",Change,"Set image widths and WebP/AVIF quality for new processing. Pass current expected_revision or null for defaults. Omit a format by setting its quality to null.";
    media_regenerate(MediaRegenerate)->media::MediaItem,"media:manage",Change,"Retry an exact source or queue fresh variants using current site settings. Check media_history. Does not publish.";
    media_prepare(MediaPrepare)->media::MediaItem,"media:manage",Create,"Prepare or reuse a representation from the exact retained original.";
    media_receipt(MediaReceipt)->Receipt<media::MediaItem>,"media:manage",Read,"Check this client's committed original and current preparation status.";
    media_usages(MediaUsages)->Page<media::Usage>,"media:manage content:read",Read,"List drafts referencing one source. Requires content read access.";
    media_update_usages(media::UpdateUsages)->Updated,"media:manage content:read draft:write",Change,"Update exact selected draft heads only. Reuse each operation UUID on retry.";
    theme_view(ThemeView)->themes::View,"theme:author",Read,"List Themes and read a head, history or exact revision. Omit theme_id for the built-in source.";
    theme_save(themes::Save)->themes::Saved,"theme:author",Change,"Save Theme source without activating it. Use a fresh revision UUID and the observed head.";
    theme_asset(ThemeAsset)->model::AssetRef,"theme:author",Create,"Upload base64 Theme asset bytes using a path such as assets/logo.png. Repeating the same bytes returns the same reference.";
    theme_receipt(ThemeReceipt)->Receipt<themes::Saved>,"theme:author",Read,"Check this client's exact committed Theme draft.";
    theme_preview(preview::Issue)->preview::Issued,"theme:author",Create,"Preview a Theme privately. Choose sample (synthetic), content_id + content_revision (saved), or collection_path such as / (selected batch). Real data requires content:read. Set inspect=true for structural checks. Open the returned URL privately in a browser if available. Navigation can leave preview for public pages. Unpublished identity images require media:read.";
    content_publish_review(ContentReview)->publication::Preconditions,"content:publish",Read,"Get conditions bound to the supplied content and revision IDs with active settings and Theme. Check the current head separately.";
    content_publish(PublishContent)->publication::Applied,"content:publish",Publish,"Publish only the reviewed content head. Retry with the identical operation UUID and conditions.";
    content_publish_receipt(ContentStatus)->Receipt<publication::Applied>,"content:publish",Read,"Inspect this client's single-content publication operation.";
    theme_publish_review(ThemeReview)->publication::ThemeReview,"theme:publish",Read,"Review a retained Theme revision UUID or builtin for activation on live content.";
    theme_publish(PublishTheme)->publication::Applied,"theme:publish",Publish,"Activate only the reviewed Theme revision or builtin. Keep pending content and settings unchanged.";
    theme_publish_receipt(ThemeStatus)->Receipt<publication::Applied>,"theme:publish",Read,"Inspect this client's exact Theme activation operation.";
    draft_receipt(Lookup)->LookupResult,"draft:write",Read,"Look up a committed draft operation for this connection.";
}

#[test]
fn contracts_describe_inputs_and_results() {
    for (paths, _) in [paths(), network_paths()] {
        for (path, item) in paths.as_object().unwrap() {
            let op = &item["post"];
            let request = &op["requestBody"]["content"]["application/json"];
            let schema = &request["schema"];
            for fields in [
                &schema["properties"],
                &schema["properties"]["input"]["properties"],
            ] {
                if let Some(properties) = fields.as_object() {
                    for (key, field) in properties {
                        assert!(
                            field["description"].as_str().is_some_and(|d| !d.is_empty()),
                            "{path}.{key}"
                        );
                    }
                }
            }
            if path == "/draft_save" {
                assert!(request["example"].is_object());
                let result = &op["responses"]["200"]["content"]["application/json"]["schema"];
                assert_eq!(result["type"], "object");
                assert!(result["oneOf"].is_array());
            }
        }
    }
}

// The TypeScript MCP client validates every top-level property before it
// accepts the catalog. A boolean schema here makes even unrelated tools unusable.
#[test]
fn mcp_tool_properties_are_object_schemas() {
    let direct = Bridge::catalog();
    let network = Network::catalog();
    for tool in direct
        .map
        .values()
        .map(|r| &r.attr)
        .chain(network.map.values().map(|r| &r.attr))
    {
        assert_eq!(
            tool.output_schema.as_deref().and_then(|s| s.get("type")),
            Some(&json!("object")),
            "{}",
            tool.name
        );
        for schema in std::iter::once(&tool.input_schema).chain(tool.output_schema.iter()) {
            if let Some(props) = schema.get("properties").and_then(Value::as_object) {
                for (field, definition) in props {
                    assert!(definition.is_object(), "{}.{field}", tool.name);
                }
            }
        }
    }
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

fn invalid_request(cause: Option<serde_json::Error>) -> Response {
    // Only the expected field identifier may be shown. Serde diagnostics can contain secrets.
    let reason = cause.map(|e| e.to_string()).unwrap_or_default();
    let missing = reason
        .strip_prefix("missing field `")
        .and_then(|s| s.split_once('`'))
        .map(|(field, _)| field)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let advice = match missing {
        Some(field) => format!("Missing required field {field}. Check the operation input schema."),
        None => "Send an application/json object matching the input schema, including required fields and the correct site wrapper.".into(),
    };
    Response::new(Json(json!({"error":"invalid_request","hint":advice}))).with_status(400)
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
    // This endpoint only supports public clients using PKCE. Do not
    // silently treat credentials offered for a different method as "none".
    if ["client_secret", "client_assertion", "client_assertion_type"]
        .iter()
        .any(|field| form.get(*field).is_some())
    {
        return Ok(error(400, "invalid_client"));
    }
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
            if let Some(operation) = path.strip_prefix("/api/")
                && let Some((field, advice)) = field_advice(&e, owner == Scope::Control, operation)
            {
                Response::new(Json(
                    json!({"error":problem(e),"hint":advice,"field":field}),
                ))
                .with_status(status)
            } else if status == 400 && path.starts_with("/api/") {
                invalid_request(None)
            } else {
                error(status, &problem(e))
            }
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
    let scopes = oauth::scopes(owner).map(|(s, _, _)| *s).collect::<Vec<_>>();
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        let document = match path {
            "issuer" => {
                json!({"issuer":issuer,"authorization_endpoint":authorize,"token_endpoint":token_url,
            "client_id_metadata_document_supported":crate::outbound::Purpose::Metadata.enabled(),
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
                json!({"openapi":"3.1.0","info":{"title":"AChrix","version":"1","description":guidance::instructions(owner==Scope::Control)},
            "servers":[{"url":format!("{base}/api")}],"paths":paths,
            "components":{"schemas":schemas,"securitySchemes":{"oauth":{"type":"oauth2","flows":{"authorizationCode":{
            "authorizationUrl":authorize,"tokenUrl":token_url,"refreshUrl":token_url,"scopes":(oauth::scopes(owner).map(|(s,_,desc)|(*s,*desc)).collect::<std::collections::BTreeMap<_,_>>())}}}}}})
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
        return Ok(invalid_request(None).with_status(415));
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

#[test]
fn safe_host_recovery_codes_survive_transport_mapping() {
    for (status, code) in [
        (409, "host_operation_review_required"),
        (503, "host_operation_unconfirmed"),
    ] {
        assert_eq!(problem(laravel::abort_with(status, code)), code);
    }
}
