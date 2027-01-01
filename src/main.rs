// SPDX-License-Identifier: MPL-2.0
use app::config::topology::{DatabaseTarget, Topology};
use laravel::{Error, Result, config::Env};
use std::{io::Read, path::PathBuf, process::ExitCode};

#[derive(Debug, PartialEq, Eq)]
enum CommandMode {
    Serving,
    Setup,
    Migration,
    MigrationStatus,
    Locked,
    Restore,
    Scoped,
    Offline,
    Ordinary,
}

impl CommandMode {
    // Laravel's global -n/-q/-v flags take no values. Only the command
    // position determines the application and lease profile. The native
    // parser remains responsible for validating command-specific arguments.
    fn parse(args: &[String]) -> Result<Self> {
        let mut words = args
            .iter()
            .map(String::as_str)
            .skip_while(|word| word.starts_with('-') && *word != "--");
        let command = words.next();
        let mut options = words.take_while(|word| *word != "--");
        Ok(match command {
            None | Some("serve") => Self::Serving,
            Some("migrate:fresh" | "schema:dump" | "db:seed") => return Err(Self::unsupported()),
            Some("migrate" | "migrate:status") => {
                if options.any(|word| {
                    matches!(
                        word.split('=').next(),
                        Some("--schema-only" | "--schema-path")
                    )
                }) {
                    return Err(Self::unsupported());
                }
                if command == Some("migrate") {
                    Self::Migration
                } else {
                    Self::MigrationStatus
                }
            }
            Some("achrix:setup" | "achrix:status" | "achrix:host-plan") => Self::Setup,
            Some("achrix:register-site") if options.any(|word| word == "--activate-control") => {
                Self::Offline
            }
            Some("achrix:register-site" | "achrix:bootstrap-admin" | "achrix:control-site") => {
                Self::Locked
            }
            Some("achrix:restore-site" | "achrix:capture-site" | "achrix:move-site-placement")
                if options.any(|word| word == "--plan") =>
            {
                Self::Locked
            }
            Some("achrix:restore-site") => Self::Restore,
            Some("achrix:capture-site" | "achrix:move-site-placement") => Self::Scoped,
            Some(
                "achrix:prepare-transferred-publication"
                | "achrix:reconcile-transferred-links"
                | "achrix:recover-transferred-admin",
            ) => Self::Offline,
            _ => Self::Ordinary,
        })
    }

    fn locks_lifecycle(&self) -> bool {
        matches!(
            self,
            Self::Migration | Self::MigrationStatus | Self::Locked | Self::Scoped | Self::Offline
        )
    }

    fn unsupported() -> Error {
        Error::msg(
            "This install profile supports forward native migrations, not fresh, schema import/dump or seed operations",
        )
    }
}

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
    if let [flag, public, management, extra @ ..] = args.as_slice()
        && flag == "--validate-install-bindings"
    {
        if extra.len() > 1 {
            return Err(Error::msg(
                "Expected website, management and optional preview origin",
            ));
        }
        let preview = app::sites::binding::installation_preview(
            public,
            management,
            extra.first().map(String::as_str),
        )?;
        println!("{}", serde_json::to_string(&preview)?);
        return Ok(ExitCode::SUCCESS);
    }
    if args.as_slice() == ["achrix:check-connections"] {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        println!("{}", app::lifecycle::check_connections(&input)?);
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
    let mode = CommandMode::parse(&args)?;
    let migration = matches!(mode, CommandMode::Migration | CommandMode::MigrationStatus);
    let restore = mode == CommandMode::Restore;
    let offline_migration = mode == CommandMode::Migration
        && env.get::<String>("ACHRIX_OFFLINE_MIGRATION").as_deref() == Some("1");
    // Restore and setup own their staged lock handoffs. The ordinary
    // runtime lease precedes the short lifecycle lock for other commands.
    let _runtime = if restore {
        None
    } else {
        Some(app::lifecycle::runtime_lease(
            &path,
            mode == CommandMode::Offline || offline_migration,
        )?)
    };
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
    let _lock = if mode.locks_lifecycle() {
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
    if mode == CommandMode::Scoped {
        return Ok(app::app::configure_scoped_maintenance(env, topology, path)?.run());
    }
    if mode == CommandMode::Offline {
        return Ok(app::app::configure_offline(env, topology, path)?.run());
    }
    if mode == CommandMode::Setup {
        let executable = std::env::current_exe()
            .map_err(|e| Error::msg(format!("Cannot locate current AChrix executable: {e}")))?;
        return Ok(app::app::configure_setup(env, topology, path, executable)?.run());
    }
    if mode == CommandMode::Serving {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_positions_own_lifecycle_and_lease_selection() {
        let parse = |input: &str| {
            CommandMode::parse(
                &input
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
        };
        for (arguments, mode) in [
            ("", CommandMode::Serving),
            ("-vv -n achrix:setup", CommandMode::Setup),
            ("achrix:control-site", CommandMode::Locked),
            ("achrix:register-site --managed-domain", CommandMode::Locked),
            (
                "achrix:register-site --managed-domain --activate-control",
                CommandMode::Offline,
            ),
            ("achrix:restore-site --bundle migrate", CommandMode::Restore),
            ("achrix:restore-site --plan", CommandMode::Locked),
            ("achrix:restore-site -- --plan", CommandMode::Restore),
            ("achrix:capture-site --output db:seed", CommandMode::Scoped),
            ("achrix:move-site-placement --plan", CommandMode::Locked),
            ("achrix:recover-transferred-admin", CommandMode::Offline),
            ("achrix:site achrix:register-site", CommandMode::Ordinary),
            ("migrate", CommandMode::Migration),
            ("migrate:status", CommandMode::MigrationStatus),
        ] {
            assert_eq!(parse(arguments).unwrap(), mode, "{arguments}");
        }
        for arguments in [
            "migrate:fresh",
            "schema:dump",
            "db:seed",
            "migrate --schema-path=fixture",
            "migrate --schema-only",
        ] {
            assert!(parse(arguments).is_err(), "{arguments}");
        }
    }
}
