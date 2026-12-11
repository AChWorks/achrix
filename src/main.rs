// SPDX-License-Identifier: MPL-2.0
use app::config::topology::{Scope, Topology};
use laravel::{Error, Result, config::Env};
use std::{
    fs::{File, OpenOptions},
    path::PathBuf,
    process::ExitCode,
};

fn run() -> Result<ExitCode> {
    let env = Env::from_process();
    let path: String = env.require("ACHRIX_TOPOLOGY_FILE");
    env.validate()?;
    let path = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| Error::msg(format!("Cannot resolve topology file: {e}")))?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    let migration = args
        .iter()
        .any(|arg| matches!(arg.as_str(), "migrate" | "migrate:status"));
    if args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "migrate:fresh" | "schema:dump" | "db:seed" | "--schema-only" | "--schema-path"
        ) || arg.starts_with("--schema-path=")
    }) {
        return Err(Error::msg(
            "This install profile supports forward native migrations, not fresh, schema import/dump or seed operations",
        ));
    }
    let target = match (migration, env.get::<String>("ACHRIX_MIGRATION_TARGET")) {
        (true, Some(value)) => Some(Scope::parse(&value)?),
        (true, None) => {
            return Err(Error::msg(
                "Set ACHRIX_MIGRATION_TARGET to control or site:<UUID>",
            ));
        }
        (false, Some(_)) => {
            return Err(Error::msg(
                "ACHRIX_MIGRATION_TARGET is only for migrate and migrate:status",
            ));
        }
        (false, None) => None,
    };
    // This initial single-host lifecycle profile serializes operations by
    // protected topology directory. The lock is held until the command exits.
    let lifecycle = migration
        || args.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "achrix:register-site" | "achrix:bootstrap-admin"
            )
        });
    let _lock: Option<File> = if lifecycle {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_file_name(".achrix-lifecycle.lock"))
            .map_err(|e| Error::msg(format!("Cannot open lifecycle lock: {e}")))?;
        lock.lock()
            .map_err(|e| Error::msg(format!("Cannot acquire lifecycle lock: {e}")))?;
        Some(lock)
    } else {
        None
    };
    let topology = Topology::load(&path)?;
    Ok(app::app::configure(env, topology, target, migration, path)?.run())
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
