// SPDX-License-Identifier: MPL-2.0
//! Selected-site observation. Installation-wide host effects are never
//! inferred from ordinary site or Control administration.
use crate::{
    accounts::{self, Principal},
    config::topology::{Scope, Topology},
    lifecycle,
    publication::store,
    sites::catalog,
};
use laravel::{Result, process::Process};
use serde::{Deserialize, Serialize};
use std::{ffi::OsString, path::PathBuf};
use uuid::Uuid;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct OperationsView {
    site: String,
    public_address: String,
    management_address: String,
    build: lifecycle::BuildInfo,
    database_ready: bool,
    publication_state: &'static str,
    active_generation: Option<String>,
    prepared_operation: Option<String>,
    diagnostic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<HostView>,
    host_unavailable: bool,
}

pub(super) async fn view(actor: &Principal, site: Uuid) -> Result<OperationsView> {
    accounts::authorize_management(actor, Scope::Site(site)).await?;
    let selected = catalog::find(&site.to_string())
        .await?
        .filter(|s| s.enabled)
        .ok_or_else(|| laravel::abort(404))?;
    let mut result = OperationsView {
        site: site.to_string(),
        public_address: selected.public_binding()?.address(),
        management_address: selected.management_binding()?.address(),
        build: lifecycle::build_info(),
        database_ready: false,
        publication_state: "unknown",
        active_generation: None,
        prepared_operation: None,
        diagnostic: None,
        host: None,
        host_unavailable: false,
    };
    // Use the same retained generation/root/operation observation as the
    // protected transfer status. Never return paths, raw receipts or other
    // sites' state to this account.
    let observed = async {
        accounts::site_connection(site)
            .await?
            .read(async |conn| {
                result.database_ready = true;
                store::status_on(conn, site).await
            })
            .await
    }
    .await;
    match observed {
        Ok(value) => {
            result.active_generation = value["active_generation"].as_str().map(str::to_owned);
            result.prepared_operation = value["prepared"]["operation_id"]
                .as_str()
                .map(str::to_owned);
            result.publication_state = store::generation_status(
                result.active_generation.as_deref(),
                value["confirmed_root"].as_str(),
                value["selected_root"].as_str(),
                value["confirmed_public_address"].as_str(),
                &result.public_address,
                result.prepared_operation.is_some(),
            );
        }
        Err(error) => {
            let diagnostic = Uuid::new_v4();
            eprintln!(
                "Operations observation failed: site={site} diagnostic={diagnostic} error={error}"
            );
            result.diagnostic = Some(diagnostic.to_string());
        }
    }
    if let Some(host) = HostContext::discover() {
        match host.call(actor, site, "web-status", None).await {
            Ok(value) => match serde_json::from_value(value) {
                Ok(value) => result.host = value,
                Err(_) => result.host_unavailable = true,
            },
            Err(_) => result.host_unavailable = true,
        }
    }
    Ok(result)
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
struct HostTask {
    #[schemars(with = "String")]
    id: Uuid,
    kind: String,
    #[schemars(with = "Option<String>")]
    target_site: Option<Uuid>,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
struct HostReceipt {
    kind: String,
    artifact: Option<String>,
    phase: String,
    #[schemars(with = "Option<String>")]
    site: Option<Uuid>,
    outcome: Option<String>,
    #[schemars(with = "String")]
    operation_id: Uuid,
    #[schemars(with = "String")]
    task: Uuid,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
struct HostView {
    #[schemars(with = "String")]
    installation: Uuid,
    service_state: String,
    artifact: Option<String>,
    running_exact_artifact: Option<bool>,
    owned_loopback_listener: Option<bool>,
    local_health_verified: Option<bool>,
    busy: bool,
    recovery_required: bool,
    tasks: Vec<HostTask>,
    latest: Option<HostReceipt>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostRequest {
    pub(super) task: Uuid,
    pub(super) operation_id: Uuid,
    pub(super) review_digest: Option<String>,
}

// Use the JSON Schema non-negative integer constraints for counts.
// The Rust pointer-size format "uint" is unknown to MCP validators.
fn count_schema(schema: &mut schemars::Schema) {
    schema.remove("format");
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
pub(crate) struct HostReview {
    kind: String,
    phase: String,
    #[schemars(with = "String")]
    task: Uuid,
    #[schemars(with = "String")]
    operation_id: Uuid,
    #[schemars(with = "Option<String>")]
    site: Option<Uuid>,
    artifact: Option<String>,
    #[schemars(with = "Option<String>")]
    installation: Option<Uuid>,
    drains_installation: Option<bool>,
    previous_artifact: Option<String>,
    candidate_version: Option<String>,
    candidate_source: Option<String>,
    #[schemars(transform = count_schema)]
    registered_sites: Option<usize>,
    #[schemars(transform = count_schema)]
    pending_migrations: Option<usize>,
    #[schemars(with = "Option<String>")]
    source_installation: Option<Uuid>,
    bundle_sha256: Option<String>,
    public_address: Option<String>,
    management_address: Option<String>,
    review_digest: Option<String>,
    outcome: Option<String>,
}

struct HostContext {
    root: PathBuf,
    helper: PathBuf,
}

// A retained host restore or a configured restore task already identifies
// its destination. Do not require a second reservation in the topology.
pub(crate) fn restore_targets() -> Result<std::collections::HashSet<Uuid>> {
    let Some(root) = HostContext::managed_root() else {
        return Ok(Default::default());
    };
    read_restore_targets(&root)
}

fn read_restore_targets(root: &std::path::Path) -> Result<std::collections::HashSet<Uuid>> {
    let mut sites = std::collections::HashSet::new();
    for (file, key) in [
        ("web-operations.json", "target_site"),
        ("transition.json", "site"),
    ] {
        let path = root.join(file);
        if !path.try_exists()? {
            continue;
        }
        let document: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
        let tasks = if key == "site" {
            std::slice::from_ref(&document)
        } else {
            document["tasks"]
                .as_array()
                .ok_or_else(|| laravel::abort(503))?
                .as_slice()
        };
        for task in tasks {
            if task["kind"] == "restore" {
                sites.insert(serde_json::from_value(task[key].clone())?);
            }
        }
    }
    Ok(sites)
}

impl HostContext {
    /// Discover only the actual managed artifact tree. No request can
    /// nominate a host root, executable, local resource path or command.
    fn managed_root() -> Option<PathBuf> {
        let base = laravel::config().app.base_path.canonicalize().ok()?;
        if base.file_name()?.to_str()? != "tree" {
            return None;
        }
        let slot = base.parent()?;
        let digest = slot.file_name()?.to_str()?;
        if !valid_digest(digest) {
            return None;
        }
        let releases = slot.parent()?;
        if releases.file_name()?.to_str()? != "releases" {
            return None;
        }
        let root = releases.parent()?.to_path_buf();
        if root.join("current").canonicalize().ok()? != base {
            return None;
        }
        let metadata: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("host.json")).ok()?).ok()?;
        let config = laravel::config();
        let topology = config.section::<Topology>();
        if metadata["installation"].as_str()? != topology.identity(Scope::Control).to_string()
            || PathBuf::from(metadata["topology"].as_str()?)
                .canonicalize()
                .ok()?
                != PathBuf::from(std::env::var_os("ACHRIX_TOPOLOGY_FILE")?)
                    .canonicalize()
                    .ok()?
        {
            return None;
        }
        Some(root)
    }

    fn discover() -> Option<Self> {
        let root = Self::managed_root()?;
        if !root.join("web-operations.json").is_file() {
            return None;
        }
        let base = laravel::config().app.base_path.canonicalize().ok()?;
        let helper = base.join("scripts/host-lifecycle.py");
        if helper.canonicalize().ok()? != helper {
            return None;
        }
        Some(Self { root, helper })
    }

    async fn call(
        &self,
        actor: &Principal,
        site: Uuid,
        action: &'static str,
        intent: Option<&HostRequest>,
    ) -> Result<serde_json::Value> {
        // Native current grant, exact credential and verified ingress
        // remain authoritative. A protected local enrollment is additional
        // explicit host authority, never a new account or OS privilege.
        accounts::authorize_management(actor, Scope::Site(site)).await?;
        accounts::admit_site_mutation(
            actor,
            site,
            if intent.is_some() {
                accounts::SiteCapability::RunOperations
            } else {
                accounts::SiteCapability::ReadOperations
            },
        )
        .await?;
        let mut args = vec![
            OsString::from("python3"),
            self.helper.as_os_str().to_owned(),
            "--root".into(),
            self.root.as_os_str().to_owned(),
            action.into(),
            "--scope".into(),
            actor.scope().key().into(),
            "--account".into(),
            actor.account_id().to_string().into(),
            "--credential".into(),
            actor.credential_id()?.to_string().into(),
            "--site".into(),
            site.to_string().into(),
        ];
        if let Some(intent) = intent {
            args.extend([
                "--task".into(),
                intent.task.to_string().into(),
                "--operation-id".into(),
                intent.operation_id.to_string().into(),
            ]);
            if action == "web-dispatch" {
                let digest = intent
                    .review_digest
                    .as_deref()
                    .filter(|value| valid_digest(value))
                    .ok_or_else(|| laravel::abort(422))?;
                args.extend(["--expected-review".into(), digest.into()]);
            }
        }
        let diagnostic = Uuid::new_v4();
        let output = Process::new(args).forever().run().await.map_err(|_| {
            eprintln!("Host operation observation unavailable: site={site} action={action} diagnostic={diagnostic}");
            laravel::abort_with(503, "host_operation_unconfirmed")
        })?;
        if output.failed() {
            // Detailed native error stays in the protected service journal.
            // Never expose private path/configuration details to the browser.
            eprintln!(
                "Host operation not confirmed: site={site} action={action} diagnostic={diagnostic} exit={:?} error={}",
                output.exit_code(),
                output.error_output()
            );
            if output.exit_code() == Some(3) {
                return Err(laravel::abort(403));
            }
            return Err(laravel::abort_with(409, "host_operation_review_required"));
        }
        serde_json::from_slice(output.output_bytes()).map_err(|_| {
            eprintln!("Invalid host operation response: site={site} action={action} diagnostic={diagnostic}");
            laravel::abort_with(503, "host_operation_unconfirmed")
        })
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) async fn host_action(
    actor: &Principal,
    site: Uuid,
    intent: HostRequest,
    dispatch: bool,
) -> Result<HostReview> {
    accounts::authorize_management(actor, Scope::Site(site)).await?;
    if intent.task.is_nil() || intent.operation_id.is_nil() {
        return Err(laravel::abort(422));
    }
    let host = HostContext::discover().ok_or_else(|| laravel::abort(403))?;
    let action = if dispatch {
        "web-dispatch"
    } else {
        "web-review"
    };
    let result = host.call(actor, site, action, Some(&intent)).await?;
    serde_json::from_value(result)
        .map_err(|_| laravel::abort_with(503, "host_operation_unconfirmed"))
}

#[cfg(test)]
mod reservation_tests {
    use super::*;

    #[test]
    fn only_current_restore_destinations_are_reserved() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let root = folder.path();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        assert!(read_restore_targets(root)?.is_empty());
        std::fs::write(
            root.join("transition.json"),
            serde_json::json!({"kind":"restore","site":a}).to_string(),
        )?;
        assert_eq!(read_restore_targets(root)?, [a].into());
        std::fs::write(
            root.join("web-operations.json"),
            serde_json::json!({"tasks":[
                {"kind":"capture","context_site":a},{"kind":"restore","target_site":b}
            ]})
            .to_string(),
        )?;
        assert_eq!(read_restore_targets(root)?, [a, b].into());
        std::fs::remove_file(root.join("transition.json"))?;
        assert_eq!(read_restore_targets(root)?, [b].into());
        Ok(())
    }
}
