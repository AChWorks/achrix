// SPDX-License-Identifier: MPL-2.0
//! Explicitly invoked disposable HTTP fixture, not an installed CMS binary.
mod management;
use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::var("ACHRIX_TEST_POSTGRES").as_deref() != Ok("1") {
        eprintln!("Requires the disposable PostgreSQL fixture");
        return ExitCode::FAILURE;
    }
    match management::builder("4", false) {
        Ok(builder) => builder.with_env("SERVER_HOST", "127.0.0.1").run(),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
