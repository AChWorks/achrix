// SPDX-License-Identifier: MPL-2.0
use app::config::topology::{Scope, Topology};
use serde_json::json;
use uuid::Uuid;

const CONTROL: &str = "10000000-0000-4000-8000-000000000001";
const A: &str = "10000000-0000-4000-8000-000000000002";
const B: &str = "10000000-0000-4000-8000-000000000003";

fn topology(sites: serde_json::Value) -> laravel::Result<Topology> {
    Topology::from_json(
        &serde_json::to_vec(&json!({
            "installation_id": CONTROL,
            "control_database_url": "postgres://control@localhost/control",
            "sites": sites
        }))
        .unwrap(),
    )
}

fn binding(id: &str, root: &str) -> serde_json::Value {
    json!({"id": id, "database_url": "postgres://site@localhost/site", "private_root": root})
}

#[test]
fn explicit_scope_and_migration_compositions() {
    let topology = topology(json!([
        binding(A, "/private/site-a"),
        binding(B, "/private/site-b")
    ]))
    .unwrap();
    let scope = Scope::parse(&format!("site:{A}")).unwrap();
    assert_eq!(topology.identity(scope), Uuid::parse_str(A).unwrap());
    assert_eq!(
        topology.identity(Scope::Control),
        Uuid::parse_str(CONTROL).unwrap()
    );
    let runtime = topology.database(None).unwrap();
    assert_eq!(runtime.default, "control");
    assert_eq!(runtime.connections.len(), 3);
    let migration = topology.database(Some(scope)).unwrap();
    assert_eq!(migration.default, scope.connection_name());
    assert_eq!(migration.connections.len(), 1);
    assert!(!migration.connections.contains_key("control"));
    assert!(topology.database(Some(Scope::Site(Uuid::nil()))).is_err());
}

#[test]
fn duplicate_or_overlapping_bindings_are_not_ambiguous() {
    assert!(topology(json!([binding(A, "/private/a"), binding(A, "/private/b")])).is_err());
    assert!(
        topology(json!([
            binding(A, "/private/a"),
            binding(B, "/private/a/child")
        ]))
        .is_err()
    );
    assert!(topology(json!([binding(A, "relative")])).is_err());
    assert!(Scope::parse("site:unknown").is_err());
}

#[test]
fn actual_private_root_cannot_alias_public_or_other_site() {
    let d = tempfile::tempdir().unwrap();
    let public = d.path().join("public");
    let a = d.path().join("a");
    std::fs::create_dir(&public).unwrap();
    std::fs::create_dir(&a).unwrap();
    let alias = d.path().join("alias");
    std::os::unix::fs::symlink(&a, &alias).unwrap();
    let t = topology(json!([
        binding(A, a.to_str().unwrap()),
        binding(B, alias.to_str().unwrap())
    ]))
    .unwrap();
    assert!(
        t.private_root(Uuid::parse_str(A).unwrap(), &public)
            .is_err()
    );
    let t = topology(json!([binding(A, public.to_str().unwrap())])).unwrap();
    assert!(
        t.private_root(Uuid::parse_str(A).unwrap(), &public)
            .is_err()
    );
}

#[test]
fn unavailable_unrelated_root_does_not_prevent_control_config() {
    let d = tempfile::tempdir().unwrap();
    let missing = d.path().join("unmounted");
    let t = topology(json!([binding(A, missing.to_str().unwrap())])).unwrap();
    assert!(t.database(None).is_ok());
    assert!(
        t.private_root(Uuid::parse_str(A).unwrap(), &d.path().join("public"))
            .is_err()
    );
}

#[test]
fn serving_layout_reconciles_paths_without_opening_site_databases() {
    use laravel::config::Config;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("app");
    let public = base.join("public");
    let protected = dir.path().join("topology.json");
    let missing = dir.path().join("offline-root");
    fs::create_dir_all(&public).unwrap();
    fs::write(&protected, "synthetic topology fixture").unwrap();
    let topology = topology(json!([binding(A, missing.to_str().unwrap())])).unwrap();
    let mut config = Config::default();
    config.app.base_path = base;
    topology
        .validate_serving_layout(&protected, &config)
        .unwrap();

    let alias = public.join("alias");
    std::os::unix::fs::symlink(&missing, &alias).unwrap();
    assert!(
        topology
            .validate_serving_layout(&protected, &config)
            .unwrap_err()
            .to_string()
            .contains("overlaps")
    );
    fs::remove_file(&alias).unwrap();

    fs::hard_link(&protected, &alias).unwrap();
    assert!(
        topology
            .validate_serving_layout(&protected, &config)
            .unwrap_err()
            .to_string()
            .contains("alias overlaps")
    );
}

#[test]
fn native_ingress_configuration_accepts_operator_networks() {
    let configured = json!({
        "installation_id": CONTROL,
        "control_database_url": "postgres://control@localhost/control",
        "control_management_url": "https://control.example.test/management",
        "trusted_proxies": ["127.0.0.1", "192.0.2.0/24"],
        "trusted_hosts": ["control.example.test"]
    });
    let t = Topology::from_json(&serde_json::to_vec(&configured).unwrap()).unwrap();
    assert_eq!(
        t.control_management().unwrap().address(),
        "https://control.example.test/management"
    );
    t.configure_ingress(&mut laravel::http::MiddlewareConfig::default());
    let mut invalid = configured;
    invalid["trusted_proxies"] = json!(["not-a-network"]);
    assert!(Topology::from_json(&serde_json::to_vec(&invalid).unwrap()).is_err());
}
