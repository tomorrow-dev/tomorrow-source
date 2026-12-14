//! `tsrc`: workspaces for coding agents.

mod args;
mod budget;
mod ws;

use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};

use anyhow::{Context, Result};
use clap::Parser;

use crate::args::{Cli, Top};

/// The exit code when tsrc itself fails, as `env` and `docker run` do: distinct from what the commands it runs return.
const TOOL_ERROR: u8 = 125;

fn main() -> ExitCode {
    // A re-execution of this binary as the namespace helper (`Workspace::command`): before anything else, single
    // threaded.
    if let Some(code) = tsrc_ws::run_helper() {
        return ExitCode::from(u8::try_from(code).unwrap_or(TOOL_ERROR));
    }
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tsrc: {e:#}");
            // As a shell does: 127 when the command to run does not exist.
            if matches!(e.downcast_ref(), Some(tsrc_ws::Error::CommandNotFound { .. })) {
                ExitCode::from(127)
            } else {
                ExitCode::from(TOOL_ERROR)
            }
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    if let Some(file) = &cli.config {
        return with_config(file);
    }
    match cli.command {
        Top::Ws(command) => ws::command(command),
        Top::Integrate { dir } => {
            let outcome = tsrc_integrate::integrate(&dir, explicit_config().as_deref())?;
            println!("{outcome}");
            Ok(if outcome.is_integrated() { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Top::Log { dir, n } => {
            for line in tsrc_integrate::read_log(&dir, n)? {
                println!("{line}");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The configuration file that replaces the repository's: `TSRC_CONFIG`, which `--config` sets.
fn explicit_config() -> Option<PathBuf> {
    std::env::var_os("TSRC_CONFIG").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Run this `tsrc` again without `--config`, with `TSRC_CONFIG` naming the file: every `tsrc` it starts sees it too.
fn with_config(file: &Path) -> Result<ExitCode> {
    let file = std::fs::canonicalize(file).with_context(|| format!("--config {}", file.display()))?;
    let mut args = std::env::args_os().skip(1);
    // `--config` comes before the command: as `--config FILE` or `--config=FILE`.
    if args.next().unwrap_or_default() == "--config" {
        args.next();
    }
    let err = Command::new(std::env::current_exe()?).args(args).env("TSRC_CONFIG", file).exec();
    Err(err).context("run tsrc again with TSRC_CONFIG")
}

/// The exit code of a command, as a shell reports it: its own, or 128 + the signal that killed it.
fn exit_code(status: ExitStatus) -> ExitCode {
    let code = status.code().or_else(|| status.signal().map(|s| 128 + s));
    ExitCode::from(code.and_then(|c| u8::try_from(c).ok()).unwrap_or(TOOL_ERROR))
}
