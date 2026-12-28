// SPDX-License-Identifier: MPL-2.0
use app::config::topology::{DatabaseTarget, Scope, Topology};
use serde_json::json;
use uuid::Uuid;

const CONTROL: &str = "10000000-0000-4000-8000-000000000001";
const A: &str = "10000000-0000-4000-8000-000000000002";
const B: &str = "10000000-0000-4000-8000-000000000003";
const POOL_A: &str = "20000000-0000-4000-8000-000000000002";
const POOL_B: &str = "20000000-0000-4000-8000-000000000003";

fn topology(sites: serde_json::Value) -> laravel::Result<Topology> {
    Topology::from_json(
        &serde_json::to_vec(&json!({
            "installation_id": CONTROL,
            "control_database_url": "postgres://control@localhost/control",
            "site_data_pools": [
                {"id": POOL_A, "placement":"dedicated", "database_url": "postgres://site_a@localhost/site_a", "runtime_database_url": "postgres://runtime_a@localhost/site_a"},
                {"id": POOL_B, "placement":"dedicated", "database_url": "postgres://site_b@localhost/site_b", "runtime_database_url": "postgres://runtime_b@localhost/site_b"}
            ],
            "sites": sites
        }))
        .unwrap(),
    )
}

fn binding(id: &str, root: &str) -> serde_json::Value {
    json!({"id": id, "data_pool_id": if id == A {POOL_A} else {POOL_B}, "private_root": root})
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
    assert_eq!(runtime.connections.len(), 5);
    let migration = topology
        .database(Some(topology.database_target(scope).unwrap()))
        .unwrap();
    assert_eq!(scope.key(), format!("site:{A}"));
    assert_eq!(migration.default, topology.connection_name(scope).unwrap());
    assert_eq!(migration.default, format!("site-pool:{POOL_A}"));
    assert_ne!(scope.key(), migration.default);
    let target = DatabaseTarget::parse(&format!("site-pool:{POOL_A}")).unwrap();
    assert_eq!(target, topology.database_target(scope).unwrap());
    assert!(DatabaseTarget::parse(&scope.key()).is_err());
    // A configured physical pool is independently migratable without
    // any logical site binding; its native registry has exactly one owner.
    let unbound = self::topology(json!([])).unwrap();
    let prepared = unbound.database(Some(target)).unwrap();
    assert_eq!(prepared.default, target.key());
    assert_eq!(prepared.connections.len(), 1);

    assert_eq!(migration.connections.len(), 1);
    assert!(!migration.connections.contains_key("control"));
    assert!(
        topology
            .database(Some(DatabaseTarget::SitePool(Uuid::nil())))
            .is_err()
    );
}

#[test]
fn native_pool_registry_is_independent_of_logical_sites() {
    let mut b = binding(B, "/private/site-b");
    b["data_pool_id"] = json!(POOL_A);
    let topology = topology(json!([binding(A, "/private/site-a"), b])).unwrap();
    let a = Scope::Site(A.parse().unwrap());
    let b = Scope::Site(B.parse().unwrap());
    let a_pool = topology.connection_name(a).unwrap();
    assert_eq!(a_pool, topology.connection_name(b).unwrap());
    assert_ne!(a.key(), b.key());
    let runtime = topology.database(None).unwrap();
    // Control plus each configured owner/runtime pair; B does not add a pool.
    assert_eq!(runtime.connections.len(), 5);
    assert_eq!(
        topology
            .database(Some(topology.database_target(a).unwrap()))
            .unwrap()
            .default,
        topology
            .database(Some(topology.database_target(b).unwrap()))
            .unwrap()
            .default
    );
    assert_eq!(
        topology.site_data_pool(A.parse().unwrap()).unwrap(),
        POOL_A.parse::<Uuid>().unwrap()
    );
    // This verifies registry composition, not tenant isolation in the
    // currently dedicated site schema.
}

#[test]
fn serving_composition_excludes_configured_site_owner_connections() {
    let topology=Topology::from_json(&serde_json::to_vec(&json!({
        "installation_id":CONTROL,
        "control_database_url":"postgres://control@localhost/control",
        "site_data_pools":[
            {"id":POOL_A,"placement":"dedicated", "database_url":"postgres://owner@localhost/site","runtime_database_url":"postgres://runtime@localhost/site"}
        ],
        "sites":[binding(A,"/private/site-a")]
    })).unwrap()).unwrap();
    let scope = Scope::Site(A.parse().unwrap());
    let owner = topology.connection_name(scope).unwrap();
    let runtime = format!("site-runtime:{POOL_A}");
    assert!(
        topology
            .database(None)
            .unwrap()
            .connections
            .contains_key(&owner)
    );
    let serving = topology.serving();
    let database = serving.database(None).unwrap();
    assert!(!database.connections.contains_key(&owner));
    assert!(database.connections.contains_key(&runtime));
    assert!(database.connections.contains_key("control"));
    assert!(
        serving
            .database(Some(serving.database_target(scope).unwrap()))
            .is_err()
    );
}

#[test]
fn invalid_pool_references_fail_without_credentials_in_diagnostics() {
    let mut missing = binding(A, "/private/site-a");
    missing["data_pool_id"] = json!("30000000-0000-4000-8000-000000000001");
    assert!(topology(json!([missing])).is_err());
    let duplicated = json!({
        "installation_id": CONTROL,
        "control_database_url": "postgres://control@localhost/control",
        "site_data_pools": [
            {"id": POOL_A, "placement":"dedicated", "database_url": "postgres://secret@localhost/a", "runtime_database_url": "postgres://runtime@localhost/a"},
            {"id": POOL_A, "placement":"dedicated", "database_url": "postgres://secret@localhost/b", "runtime_database_url": "postgres://runtime@localhost/b"}
        ]
    });
    let result = Topology::from_json(&serde_json::to_vec(&duplicated).unwrap());
    let error = result.err().expect("duplicate pool identity").to_string();
    assert!(error.contains("Duplicate site-data pool identity"));
    assert!(!error.contains("secret"));
}

#[test]
fn missing_or_identical_runtime_credential_is_rejected_without_secrets() {
    let mut raw = json!({
        "installation_id": CONTROL,
        "control_database_url": "postgres://control:control-secret@localhost/control",
        "site_data_pools":[{"id":POOL_A,"placement":"dedicated", "database_url":"postgres://owner:site-secret@localhost/site"}],
        "sites":[binding(A,"/private/site-a")]
    });
    let error = Topology::from_json(&serde_json::to_vec(&raw).unwrap())
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("runtime_database_url is required"));
    for url in [
        raw["site_data_pools"][0]["database_url"].clone(),
        raw["control_database_url"].clone(),
    ] {
        raw["site_data_pools"][0]["runtime_database_url"] = url;
        let error = Topology::from_json(&serde_json::to_vec(&raw).unwrap())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("runtime connection must differ"));
        assert!(!error.contains("secret"));
    }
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
    let protected = d.path().join("topology.json");
    std::fs::write(&protected, "synthetic topology fixture").unwrap();
    let mut config = laravel::config::Config::default();
    config.app.base_path = d.path().to_path_buf();
    assert!(t.validate_serving_layout(&protected, &config).is_err());
    let t = topology(json!([binding(A, public.to_str().unwrap())])).unwrap();
    assert!(t.validate_serving_layout(&protected, &config).is_err());
}

#[test]
fn unavailable_unrelated_root_does_not_prevent_control_config() {
    let d = tempfile::tempdir().unwrap();
    let missing = d.path().join("unmounted");
    let t = topology(json!([binding(A, missing.to_str().unwrap())])).unwrap();
    assert!(t.database(None).is_ok());
    let protected = d.path().join("topology.json");
    std::fs::write(&protected, "synthetic topology fixture").unwrap();
    let mut config = laravel::config::Config::default();
    config.app.base_path = d.path().to_path_buf();
    t.validate_serving_layout(&protected, &config).unwrap();
    let public = d.path().join("public");
    assert!(t.private_root(A.parse().unwrap(), &public).is_err());
    std::fs::create_dir(&missing).unwrap();
    assert_eq!(
        t.private_root(A.parse().unwrap(), &public).unwrap(),
        missing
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
fn admitted_layout_is_shared_but_selected_path_is_rechecked() {
    use laravel::config::Config;
    use std::{fs, os::unix::fs::symlink};
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let alias = dir.path().join("alias");
    let publication = dir.path().join("publication");
    let public = dir.path().join("public");
    let protected = dir.path().join("topology.json");
    for root in [&a, &b, &publication, &public] {
        fs::create_dir(root).unwrap();
    }
    fs::write(&protected, "synthetic topology fixture").unwrap();
    symlink(&a, &alias).unwrap();
    let mut first = binding(A, alias.to_str().unwrap());
    first["publication_root"] = json!(publication);
    let t = topology(json!([first, binding(B, b.to_str().unwrap())])).unwrap();
    let serving = t.clone().serving();
    assert!(serving.private_root(A.parse().unwrap(), &public).is_err());
    let mut config = Config::default();
    config.app.base_path = dir.path().to_path_buf();
    t.validate_serving_layout(&protected, &config).unwrap();
    assert_eq!(
        serving.private_root(A.parse().unwrap(), &public).unwrap(),
        a
    );
    // Unrelated hard filesystem error after admission, not mere ENOENT.
    let retained = dir.path().join("retained-b");
    fs::rename(&b, &retained).unwrap();
    symlink(&b, &b).unwrap();
    assert!(serving.private_root(B.parse().unwrap(), &public).is_err());
    assert_eq!(
        serving.private_root(A.parse().unwrap(), &public).unwrap(),
        a
    );
    assert_eq!(
        serving
            .publication_root(A.parse().unwrap(), &public)
            .unwrap(),
        Some(publication)
    );
    fs::remove_file(&b).unwrap();
    fs::rename(&retained, &b).unwrap();
    // Even a non-overlapping replacement is not silently adopted.
    fs::remove_file(&alias).unwrap();
    let replacement = dir.path().join("replacement");
    fs::create_dir(&replacement).unwrap();
    symlink(&replacement, &alias).unwrap();
    assert!(
        serving
            .private_root(A.parse().unwrap(), &public)
            .unwrap_err()
            .to_string()
            .contains("changed since topology admission")
    );
    assert!(t.validate_serving_layout(&protected, &config).is_err());
    fs::remove_file(&alias).unwrap();
    symlink(&b, &alias).unwrap();
    assert!(serving.private_root(A.parse().unwrap(), &public).is_err());
    assert!(t.validate_serving_layout(&protected, &config).is_err());
    assert_eq!(
        serving.private_root(B.parse().unwrap(), &public).unwrap(),
        b
    );
    // Restore exact original binding; no need to refresh unrelated state.
    fs::remove_file(&alias).unwrap();
    symlink(&a, &alias).unwrap();
    assert_eq!(
        serving.private_root(A.parse().unwrap(), &public).unwrap(),
        a
    );
    // Keep checking the actual native public root, even after admission.
    fs::remove_dir(&public).unwrap();
    symlink(&a, &public).unwrap();
    assert!(serving.private_root(A.parse().unwrap(), &public).is_err());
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

#[test]
#[ignore = "focused topology cost probe, no live database"]
fn sparse_topology_cost() -> laravel::Result<()> {
    use std::{hint::black_box, time::Instant};
    for count in [32, 128] {
        let d = tempfile::tempdir()?;
        let protected = d.path().join("topology.json");
        std::fs::write(&protected, "fixture")?;
        let mut config = laravel::config::Config::default();
        config.app.base_path = d.path().to_owned();
        let sites: Vec<_> = (0..count)
            .map(|i| {
                json!({
                    "id":Uuid::from_u128(0x10000000000040008000000000001000+i).to_string(),
                    "data_pool_id":POOL_A,
                    "private_root":d.path().join(format!("private-{i}")),
                    "publication_root":d.path().join(format!("published-{i}"))
                })
            })
            .collect();
        let t = topology(json!(sites))?.serving();
        let start = Instant::now();
        for _ in 0..10 {
            t.validate_serving_layout(&protected, &config)?;
        }
        let layout = start.elapsed();
        let start = Instant::now();
        for _ in 0..1000 {
            black_box(t.clone());
        }
        println!(
            "sites={count} layouts_us={} clones_us={}",
            layout.as_micros(),
            start.elapsed().as_micros()
        );
    }
    Ok(())
}
