// SPDX-License-Identifier: MPL-2.0
use std::{env, fs, path::Path};

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
    println!("cargo::rerun-if-changed=database/initial");
    // A packaging build supplies the exact checked-out commit. Ordinary
    // development builds make no source-provenance claim.
    println!("cargo::rerun-if-env-changed=ACHRIX_BUILD_SOURCE");
    let source = env::var("ACHRIX_BUILD_SOURCE").unwrap_or_default();
    assert!(
        source.is_empty()
            || (source.len() == 40
                && source
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        "ACHRIX_BUILD_SOURCE must be the exact lowercase Git commit"
    );
    println!("cargo::rustc-env=ACHRIX_COMPILED_SOURCE={source}");
    println!(
        "cargo::rustc-env=ACHRIX_COMPILED_TARGET={}",
        env::var("TARGET").unwrap()
    );
    println!(
        "cargo::rustc-env=ACHRIX_COMPILED_PROFILE={}",
        env::var("PROFILE").unwrap()
    );
    // Laravel 0.3.0 exposes native migration registration but not a public
    // read-only iterator over its names. Generate the expected names from the
    // very same inputs as the native macro, never from a second hand-kept list.
    let mut generated = String::new();
    for (set, directory) in [
        ("control", "database/migrations/control"),
        ("site", "database/migrations/site"),
    ] {
        let mut names = Vec::new();
        for entry in fs::read_dir(directory).expect("read migration directory") {
            let path = entry.expect("read migration entry").path();
            if path.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                let name = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .expect("UTF-8 migration name");
                if !name.starts_with('.') {
                    names.push(name.to_owned());
                }
            }
        }
        assert_eq!(
            names.len(),
            1,
            "one atomic native initial schema per database kind before Stable"
        );
        generated.push_str(&format!(
            "laravel::db::migrations!(fn {set} = {directory:?});\n"
        ));
        generated.push_str(&format!(
            "const {}: &[&str] = &{names:?};\n",
            set.to_uppercase()
        ));
    }
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("migration_sets.rs"),
        generated,
    )
    .expect("write generated migration metadata");
}
