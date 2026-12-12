// SPDX-License-Identifier: MPL-2.0
//! Selected-site observation. Installation-wide host effects are never
//! inferred from ordinary site or Control administration.
use crate::{
    accounts::{self, Principal},
    config::topology::Scope,
    lifecycle,
    publication::store,
    sites::catalog,
};
use laravel::Result;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
pub(super) struct OperationsView {
    site: String,
    public_address: String,
    management_address: String,
    build: lifecycle::BuildInfo,
    database_ready: bool,
    publication_state: &'static str,
    active_generation: Option<String>,
    prepared_operation: Option<String>,
    diagnostic: Option<String>,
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
    };
    // Use the same retained generation/root/operation observation as the
    // protected transfer status. Never return paths, raw receipts or other
    // sites' state to this account.
    let observed = async {
        accounts::site_connection(site).await?;
        result.database_ready = true;
        store::transfer_status(site).await
    }
    .await;
    match observed {
        Ok(value) => {
            result.active_generation = value["active_generation"].as_str().map(str::to_owned);
            result.prepared_operation = value["prepared"]["operation_id"]
                .as_str()
                .map(str::to_owned);
            result.publication_state = if result.prepared_operation.is_some() {
                "recovery"
            } else if result.active_generation.is_none()
                && value["confirmed_root"].is_null()
                && value["selected_root"].is_null()
            {
                "unpublished"
            } else if result.active_generation.is_some()
                && !value["confirmed_root"].is_null()
                && value["confirmed_root"] == value["selected_root"]
                && value["confirmed_public_address"].as_str()
                    == Some(result.public_address.as_str())
            {
                "confirmed"
            } else {
                "unknown"
            };
        }
        Err(error) => {
            let diagnostic = Uuid::new_v4();
            eprintln!(
                "Operations observation failed: site={site} diagnostic={diagnostic} error={error}"
            );
            result.diagnostic = Some(diagnostic.to_string());
        }
    }
    Ok(result)
}
