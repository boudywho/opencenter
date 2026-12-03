//! `opencenter-cli` — the console front end.
//!
//! The window binary and this one share the *same source files*: `cli.rs` and `json.rs`
//! are pulled in here with `#[path]`, so there is exactly one implementation of the
//! command surface and no chance of the two drifting apart. This binary owns what the
//! window deliberately dropped:
//!
//! * `--version` / `-V` and `--help` / `-h` (a GUI has nothing sensible to print),
//! * selecting [`Mode::Apply`] from `--apply`,
//! * the exit code, which a shell script can actually read.
//!
//! It is a normal console-subsystem executable (no `windows_subsystem` attribute), so
//! `opencenter-cli status` prints to the terminal that invoked it.

// A binary that pulls in a whole module also compiles parts of it no console verb
// reaches (`json_status` exists for the window's clipboard button).
#![allow(dead_code)]

#[path = "../cli.rs"]
mod cli;
#[path = "../json.rs"]
mod json;
#[cfg(windows)]
#[path = "../backend.rs"]
mod backend;
#[cfg(windows)]
#[path = "../diaglog.rs"]
mod diaglog;
#[path = "../task.rs"]
mod task;
#[cfg(windows)]
#[path = "../elevation.rs"]
mod elevation;

use msi_hw::gate::Mode;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Same string as the GUI-era binary printed, so scripts that parse it keep working.
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("opencenter {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    if args.first().is_some_and(|a| a == "--help" || a == "-h") {
        // `cli::run` prints the full command summary for the `help` verb.
        return report(cli::run(&["help".to_string()], Mode::DryRun));
    }

    // Writes are opt-in and gated here, never inferred from the verb alone.
    let mode = if args.iter().any(|a| a == "--apply") {
        Mode::Apply
    } else {
        Mode::DryRun
    };

    report(cli::run(&args, mode))
}

/// One place for the error-to-exit-code rule the two entry points share.
fn report(result: Result<ExitCode, String>) -> ExitCode {
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("opencenter: {e}");
            ExitCode::FAILURE
        }
    }
}
