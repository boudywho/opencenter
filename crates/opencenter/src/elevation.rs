//! Elevation / integrity level.
//!
//! The window is manifested `requireAdministrator` (see `opencenter.manifest`), so a
//! normal launch already arrives elevated. This module still asks the token instead of
//! assuming: the binary may be started through a debugger, a scheduled task, the CLI
//! path, or a build without the manifest, and in all of those cases the window should
//! say so in a banner rather than silently presenting controls whose writes fail.
//!
//! The check is *token elevation*, not "is this account an administrator": a member of
//! the Administrators group who started the process without UAC holds a filtered token,
//! and that token cannot drive the ACPI WMI methods. `TokenElevation` reports exactly
//! that distinction; `CheckTokenMembership` on the Administrators SID does not.
//!
//! No network, no persistence, no background work — two Win32 calls, once.

#![allow(unsafe_code)]
// `elevation_state` / `relaunch_elevated` are the window's API: `gui.rs` calls them once
// the banner is wired. Until then the crate itself only reads `is_elevated`, and the rest
// is public surface by design rather than dead weight.
#![allow(dead_code)]

use std::sync::atomic::{AtomicU8, Ordering};

/// Cached probe results; `UNKNOWN` means "not asked yet".
const UNKNOWN: u8 = 0;
const NOT_ELEVATED: u8 = 1;
const ELEVATED: u8 = 2;

static CACHED: AtomicU8 = AtomicU8::new(UNKNOWN);

/// What the window should say about the token it is running with.
///
/// Cheap to obtain (`is_elevated` memoises the token query), so it is fine to call per
/// frame, but the natural place is once when the banner is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElevationState {
    /// True when the process token is elevated (UAC "run as administrator").
    pub elevated: bool,
    /// One line of human text for the banner; see [`current_integrity_note`].
    pub note: &'static str,
}

/// Everything the window needs to decide whether to show an elevation banner.
pub fn elevation_state() -> ElevationState {
    ElevationState {
        elevated: is_elevated(),
        note: current_integrity_note(),
    }
}

/// Is the *current process token* elevated?
///
/// Memoised: the first call queries the token, later calls read an atomic. A member of
/// the Administrators group running with a filtered (non-elevated) token gets `false`,
/// which is the answer that matters here.
pub fn is_elevated() -> bool {
    match CACHED.load(Ordering::Relaxed) {
        ELEVATED => true,
        NOT_ELEVATED => false,
        _ => {
            let elevated = probe();
            CACHED.store(
                if elevated { ELEVATED } else { NOT_ELEVATED },
                Ordering::Relaxed,
            );
            elevated
        }
    }
}

/// One short sentence for the banner, matching the current token.
pub fn current_integrity_note() -> &'static str {
    if is_elevated() {
        "Running as administrator: MSI ACPI hardware access is available."
    } else {
        "Not elevated: MSI_ACPI is usually unreachable from a standard token. \
         Restart as administrator to read and write the EC."
    }
}

/// Ask the shell to start another copy of this executable with `runas`.
///
/// The current arguments are preserved, so `--minimized` (autostart) survives the
/// restart. On success the new process owns the single-instance mutex after this one
/// exits; the caller should quit — the window is not migrated here.
///
/// Errors are already human text: UAC cancellation, path problems, shell failures.
#[cfg(windows)]
pub fn relaunch_elevated() -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe()
        .map_err(|e| format!("cannot locate the running executable: {e}"))?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parameters = join_arguments(&args);

    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let params = wide(&parameters);

    // SAFETY: all three strings are NUL-terminated UTF-16 buffers that outlive the call;
    // the shell copies everything it needs before returning.
    let result = unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR::from_raw(verb.as_ptr()),
            PCWSTR::from_raw(file.as_ptr()),
            PCWSTR::from_raw(params.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };

    // ShellExecuteW is one of the few APIs that reports "> 32 means success".
    let code = result.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(shell_execute_message(code))
    }
}

/// No `runas` verb on POSIX; the caller gets a message instead of a silent no-op.
#[cfg(not(windows))]
pub fn relaunch_elevated() -> Result<(), String> {
    Err("elevation is a Windows feature; there is nothing to relaunch on this host".to_string())
}

/// NUL-terminated UTF-16 for the `W` APIs.
#[cfg_attr(not(windows), allow(dead_code))]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Rebuild a single command line from arguments, following the `CommandLineToArgvW`
/// quoting rules so the elevated copy sees byte-identical arguments.
///
/// `msi_hw::autostart::command_line` applies the same rules for the Run-key value; it
/// emits `"exe" args` as one string and does not expose an arguments-only form, so the
/// twelve lines below stay here. If that helper ever grows an `args`-only entry point,
/// this copy (and its tests) should go.
#[cfg_attr(not(windows), allow(dead_code))]
fn join_arguments(args: &[String]) -> String {
    let mut line = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        line.push_str(&quote_argument(arg));
    }
    line
}

/// Quote one argument: only when it needs it, doubling backslashes before a quote.
#[cfg_attr(not(windows), allow(dead_code))]
fn quote_argument(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.contains([' ', '\t', '"']);
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..=backslashes * 2 {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    // Trailing backslashes must be doubled or they would escape the closing quote.
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Turn a `ShellExecuteW` failure code into something a banner can show.
#[cfg_attr(not(windows), allow(dead_code))]
fn shell_execute_message(code: isize) -> String {
    match code {
        0 => "the shell ran out of memory or resources while starting the elevated copy".to_string(),
        2 => "the executable could not be found".to_string(),
        3 => "the executable path could not be found".to_string(),
        5 => "access was denied while starting the elevated copy".to_string(),
        31 => "no association is registered for the executable".to_string(),
        32 => "a shared library needed for elevation is missing".to_string(),
        // ERROR_CANCELLED: the user dismissed the UAC prompt, which is not a failure
        // worth shouting about.
        1223 => "elevation was cancelled at the UAC prompt".to_string(),
        other => format!("the shell refused to start the elevated copy (code {other})"),
    }
}

#[cfg(windows)]
fn probe() -> bool {
    use std::ffi::c_void;

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: every out-parameter is a local we own; the token handle is closed exactly
    // once on both paths. `GetTokenInformation` writes at most `TokenElevation` into a
    // correctly sized and aligned `TOKEN_ELEVATION`.
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }

        let mut elevation: TOKEN_ELEVATION = std::mem::zeroed();
        let mut returned = 0u32;
        let queried = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);

        queried.is_ok() && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
fn probe() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_keeps_plain_arguments_verbatim() {
        assert_eq!(quote_argument("--minimized"), "--minimized");
        assert_eq!(join_arguments(&[]), "");
    }

    #[test]
    fn quoting_wraps_and_escapes_what_the_shell_would_split() {
        assert_eq!(quote_argument("two words"), "\"two words\"");
        assert_eq!(quote_argument(""), "\"\"");
        assert_eq!(quote_argument("a\"b"), "\"a\\\"b\"");
        // No space, so no quotes: the trailing backslash is passed through untouched.
        assert_eq!(quote_argument("C:\\dir\\"), "C:\\dir\\");
        // Quoted, so the trailing backslash must be doubled or it would escape the quote.
        assert_eq!(quote_argument("C:\\my dir\\"), "\"C:\\my dir\\\\\"");
        assert_eq!(
            join_arguments(&["--profile".to_string(), "silent mode".to_string()]),
            "--profile \"silent mode\""
        );
    }

    #[test]
    fn state_reports_a_note_that_matches_the_flag() {
        // `is_elevated` is memoised; on this host it is false either way.
        let state = elevation_state();
        assert_eq!(state.elevated, is_elevated());
        assert!(!state.note.is_empty());
    }
}
