// SPDX-License-Identifier: MPL-2.0
//! Exact native address preview requires no database, key, or installation.
use serde_json::Value;
use std::process::Command;

fn preview(public: &str, management: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_achrix"))
        .env_clear()
        .args(["--validate-install-bindings", public, management])
        .output()
        .unwrap()
}

#[test]
fn native_preview_uses_canonical_addresses_and_hostnames() {
    let output = preview("https://EXAMPLE.test:443/", "https://example.test/admin/");
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["public_url"], "https://example.test/");
    assert_eq!(result["management_url"], "https://example.test/admin");
    assert_eq!(result["hosts"], serde_json::json!(["example.test"]));
    let output = preview(
        "https://b\u{00fc}cher.example/",
        "https://manage.example/console",
    );
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["hosts"],
        serde_json::json!(["manage.example", "xn--bcher-kva.example"])
    );
}

#[test]
fn native_preview_rejects_invalid_address_without_provisioning() {
    for invalid in [
        "ftp://example.test/",
        "https://example.test/a%2Fb",
        "https://example.test/a//b",
        "https://example.test/?query=x",
    ] {
        let output = preview("https://site.test/", invalid);
        assert!(!output.status.success(), "{invalid}");
        assert!(output.stdout.is_empty());
    }
}
