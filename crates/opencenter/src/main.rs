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
#[cfg(any(test, all(windows, feature = "gui")))]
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
    use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
    // SAFETY: this process only loads inbox runtime DLLs. Limit dynamic loads to System32.
    if let Err(e) = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } {
        return startup_failed(&format!("Cannot configure Windows system DLL loading: {e}"));
    }
    let _instance = match instance::acquire() {
        Ok(instance::Guard::AlreadyRunning) => return ExitCode::SUCCESS,
        Ok(first) => first,
        Err(e) => return startup_failed(&format!("Cannot acquire the single-instance lock: {e}")),
    };
    diaglog::log(format!("starting OpenCenter {}", env!("CARGO_PKG_VERSION")));
    match gui::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => startup_failed(&e),
    }
}

#[cfg(all(windows, feature = "gui"))]
fn startup_failed(error: &str) -> ExitCode {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    diaglog::log(format!("startup failed: {error}"));
    let message: Vec<u16> = format!("OpenCenter could not open its window.\n\n{error}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the title and message are NUL-terminated and alive for the modal call.
    unsafe {
        MessageBoxW(None, PCWSTR(message.as_ptr()), w!("OpenCenter"), MB_OK | MB_ICONERROR);
    }
    ExitCode::FAILURE
}
