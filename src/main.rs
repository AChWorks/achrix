// SPDX-License-Identifier: MPL-2.0
use app::config::topology::{DatabaseTarget, Topology};
use laravel::{Error, Result, config::Env};
use std::{io::Read, path::PathBuf, process::ExitCode};

fn run() -> Result<ExitCode> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    // An immutable artifact can be identified before any topology, database,
    // service or application key is configured.
    if args.as_slice() == ["--build-info"] {
        println!("{}", serde_json::to_string(&app::lifecycle::build_info())?);
        return Ok(ExitCode::SUCCESS);
    }
    if args.as_slice() == ["--version"] {
        println!("AChrix {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    if let [flag, public, management] = args.as_slice()
        && flag == "--validate-install-bindings"
    {
        let preview = app::sites::binding::installation_preview(public, management)?;
        println!("{}", serde_json::to_string(&preview)?);
        return Ok(ExitCode::SUCCESS);
    }
    if args.as_slice() == ["--probe-install-database"]
        || args.as_slice() == ["--probe-install-runtime"]
    {
        let mut dsn = String::new();
        std::io::stdin().read_to_string(&mut dsn)?;
        let identity = if args[0] == "--probe-install-runtime" {
            app::lifecycle::installation_runtime_probe(&dsn)?
        } else {
            app::lifecycle::installation_database_probe(&dsn)?
        };
        println!("{}", serde_json::to_string(&identity)?);
        return Ok(ExitCode::SUCCESS);
    }
    let env = Env::from_process();
    let path: String = env.require("ACHRIX_TOPOLOGY_FILE");
    env.validate()?;
    let path = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| Error::msg(format!("Cannot resolve topology file: {e}")))?;
    let command = args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map(String::as_str);
    let site_plan = matches!(
        command,
        Some("achrix:capture-site" | "achrix:restore-site" | "achrix:move-site-placement")
    ) && args.iter().any(|arg| arg == "--plan");
    let offline_site = !site_plan
        && matches!(
            command,
            Some(
                "achrix:capture-site"
                    | "achrix:restore-site"
                    | "achrix:prepare-transferred-publication"
                    | "achrix:reconcile-transferred-links"
                    | "achrix:recover-transferred-admin"
            )
        );
    // Host-managed migration must exclude enrolled runtime writers. The
    // existing native migration admission/ownership checks still apply.
    let offline_migration = command == Some("migrate")
        && env.get::<String>("ACHRIX_OFFLINE_MIGRATION").as_deref() == Some("1");
    // Keep this guard until the entire application invocation exits. The
    // shorter host lifecycle lock still serializes migration/setup phases.
    let restore = offline_site && command == Some("achrix:restore-site");
    let scoped_maintenance = !site_plan
        && matches!(
            command,
            Some("achrix:capture-site" | "achrix:move-site-placement")
        );
    let _runtime = if restore {
        None
    } else {
        Some(app::lifecycle::runtime_lease(
            &path,
            (offline_site && !scoped_maintenance) || offline_migration,
        )?)
    };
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
        (true, Some(value)) => Some(DatabaseTarget::parse(&value)?),
        (true, None) => {
            return Err(Error::msg(
                "Set ACHRIX_MIGRATION_TARGET to control or site-pool:<UUID>",
            ));
        }
        (false, Some(_)) => {
            return Err(Error::msg(
                "ACHRIX_MIGRATION_TARGET is only for migrate and migrate:status",
            ));
        }
        (false, None) => None,
    };
    // The native setup command has its own staged lifecycle. It invokes
    // native migration commands; each phase uses the same host lock.
    let setup = args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .is_some_and(|arg| {
            matches!(
                arg.as_str(),
                "achrix:setup" | "achrix:status" | "achrix:host-plan"
            )
        });
    let lifecycle = offline_site
        || scoped_maintenance
        || site_plan
        || migration
        || args.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "achrix:register-site" | "achrix:bootstrap-admin"
            )
        });
    let _lock = if lifecycle && !restore {
        Some(app::lifecycle::lock(&path)?)
    } else {
        None
    };
    let topology = Topology::load(&path)?;
    // Guided setup passes the reviewed configuration revision to the native
    // migration phase. The comparison occurs while the existing lock is held.
    // Ordinary explicit native migration commands do not require this input.
    if migration
        && let Some(expected) = env.get::<String>("ACHRIX_EXPECT_TOPOLOGY_REVISION")
        && topology.revision() != expected
    {
        return Err(Error::msg(
            "Protected topology changed; run setup again to review the current targets",
        ));
    }
    if restore {
        let executable = std::env::current_exe()
            .map_err(|e| Error::msg(format!("Cannot locate current AChrix executable: {e}")))?;
        return Ok(app::app::configure_restore(env, topology, path, executable)?.run());
    }
    if scoped_maintenance {
        return Ok(app::app::configure_scoped_maintenance(env, topology, path)?.run());
    }
    if offline_site {
        return Ok(app::app::configure_offline(env, topology, path)?.run());
    }
    if setup {
        let executable = std::env::current_exe()
            .map_err(|e| Error::msg(format!("Cannot locate current AChrix executable: {e}")))?;
        return Ok(app::app::configure_setup(env, topology, path, executable)?.run());
    }
    if command.is_none() || command == Some("serve") {
        return Ok(app::app::configure_serving(env, topology, path)?.run());
    }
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
