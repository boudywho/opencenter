//! `opencenter` — offline replacement for the MSI Center hardware controls.
//!
//! **GUI first**: started without arguments the Windows build opens the window; the
//! CLI is the same binary with a subcommand. Reads are always live, writes require an
//! explicit opt-in (`--apply` on the CLI, the "Allow writes" switch in the window) and
//! are verified by read-back.

mod cli;
mod json;
mod settings;

// `history` and `plotgeom` back the window; they are still compiled (and tested) in a
// CLI-only build, where nothing consumes them yet.
#[cfg_attr(not(all(windows, feature = "gui")), allow(dead_code))]
mod history;
#[cfg_attr(not(all(windows, feature = "gui")), allow(dead_code))]
mod plotgeom;

#[cfg(all(windows, feature = "gui"))]
mod gui;
#[cfg(all(windows, feature = "gui"))]
mod instance;
#[cfg(all(windows, feature = "gui"))]
mod plot;

use msi_hw::gate::Mode;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("opencenter {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    // Which front end? The window unless the first token is a known CLI command.
    let first = args.first().map(|s| s.as_str());
    let cli_verb = matches!(
        first,
        Some(
            "status"
                | "st"
                | "probe"
                | "model"
                | "profile"
                | "fan"
                | "power"
                | "battery"
                | "keyboard"
                | "gpu"
                | "autostart"
                | "help"
                | "-h"
                | "--help"
        )
    );
    let want_gui = !cli_verb || first == Some("--gui") || first == Some("--minimized");

    if want_gui {
        #[cfg(all(windows, feature = "gui"))]
        {
            if let instance::Guard::AlreadyRunning = instance::acquire() {
                // The running copy was just brought to the front.
                return ExitCode::SUCCESS;
            }
            return match gui::run() {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("opencenter: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        #[cfg(not(all(windows, feature = "gui")))]
        {
            if !cli_verb {
                cli::run(&args, Mode::DryRun).ok();
                eprintln!();
                eprintln!(
                    "note: this build has no window (build with --features gui on Windows); \
                     showing the command summary instead."
                );
                return ExitCode::SUCCESS;
            }
        }
    }

    let mode = if args.iter().any(|a| a == "--apply") {
        Mode::Apply
    } else {
        Mode::DryRun
    };

    match cli::run(&args, mode) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("opencenter: {e}");
            ExitCode::FAILURE
        }
    }
}
