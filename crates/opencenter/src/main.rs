//! `opencenter` — the window.
//!
//! Double-clicking this binary opens the GUI and nothing else: it takes no commands and
//! prints nothing. The command line lives in the sibling `opencenter-cli` binary, which
//! calls the very same `cli::run`; the only reason this file still mentions `cli` at all
//! is the window's "Copy JSON" button, which formats through `cli::json_status`.
//!
//! Release builds link as a Windows GUI subsystem program, so launching from Explorer
//! never flashes a console window. Debug builds stay console-subsystem on purpose: a
//! panicking window is much easier to diagnose when its backtrace has somewhere to go.
//!
//! `opencenter.manifest` (embedded by `build.rs`) asks for `requireAdministrator`,
//! because the MSI ACPI WMI methods are not reachable from a standard user token. If
//! the process somehow starts without that token anyway — debugger, scheduled task, a
//! build without the manifest — the window still opens, and tells the user through
//! [`elevation::elevation_state`] instead of failing every hardware call in silence.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod settings;

// The window is the only consumer; a build without it still compiles (and tests) these.
#[cfg_attr(not(all(windows, feature = "gui")), allow(dead_code))]
mod history;
#[cfg_attr(not(all(windows, feature = "gui")), allow(dead_code))]
mod plotgeom;

// Cross-platform: the Windows specifics are behind `cfg(windows)` inside the file, and
// the quoting helpers are unit-tested on every host.
mod elevation;

// `json`, `backend` and `cli` are window-only: `gui::App` formats through
// `cli::json_status` and reaches the hardware through `backend`. Without the window
// there is no caller, so they are not compiled here — the console binary compiles
// `cli.rs` and `json.rs` itself (see `src/bin/opencenter-cli.rs`), which is also where
// their unit tests run.
#[cfg(all(windows, feature = "gui"))]
#[allow(dead_code)] // the window reads `json_status`, not the command verbs
mod json;
#[cfg(all(windows, feature = "gui"))]
mod backend;
#[cfg(all(windows, feature = "gui"))]
#[allow(dead_code)] // ditto: the whole command surface lives in `opencenter-cli`
mod cli;

// Cross-platform: only the process spawn is Windows-specific, the command lines are
// pure and tested everywhere.
#[cfg_attr(not(all(windows, feature = "gui")), allow(dead_code))]
mod task;
#[cfg_attr(not(all(windows, feature = "gui")), allow(dead_code))]
mod diaglog;

#[cfg(all(windows, feature = "gui"))]
mod gui;
#[cfg(all(windows, feature = "gui"))]
mod instance;
#[cfg(all(windows, feature = "gui"))]
mod plot;

use std::process::ExitCode;

/// Builds without a window (Linux, or Windows without `--features gui`) have nothing to
/// show; point at the console binary rather than pretending to be one.
#[cfg(not(all(windows, feature = "gui")))]
fn main() -> ExitCode {
    eprintln!(
        "opencenter: this build has no window.\n\
         Use `opencenter-cli` for the command line, or build the window with \
         --features gui on Windows."
    );
    ExitCode::SUCCESS
}

#[cfg(all(windows, feature = "gui"))]
fn main() -> ExitCode {
    // Arguments are deliberately not interpreted here: `--version`/`--help`/verbs belong
    // to `opencenter-cli`. `gui::run` still looks for `--minimized` itself (autostart).
    let instance = instance::acquire();
    if let instance::Guard::AlreadyRunning = instance {
        // The running copy was raised to the foreground; this process is done.
        return ExitCode::SUCCESS;
    }

    // Read the store before the window reads it again: a hand-edited `settings.ini` is
    // clamped on the way in, so a bad value can never widen a limit at runtime.
    let _settings = settings::Settings::load();

    // One token query here, cached: the banner can then ask per frame for free.
    let _elevated = elevation::is_elevated();

    let result = gui::run();
    drop(instance);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // No console in a release build; the message still reaches a debugger or a
            // terminal when one is attached.
            eprintln!("opencenter: {e}");
            ExitCode::FAILURE
        }
    }
}
