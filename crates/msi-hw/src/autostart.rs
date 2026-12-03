//! Per-user "start with Windows" registration.
//!
//! # Why `HKCU` and not `HKLM`
//!
//! The GUI must be able to turn its own autostart on and off from a checkbox
//! without an elevation prompt, so the value lives in
//!
//! ```text
//! HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run
//! ```
//!
//! which the current user may always write. A machine-wide entry under
//! `HKLM\...\Run` needs administrator rights, applies to every account on the
//! box and is the *installer's* decision — this module never touches it.
//!
//! # What is written
//!
//! One `REG_SZ` value whose data is exactly [`command_line`]:
//! `"<exe>" --minimized` with Windows quoting rules applied. Nothing else is
//! created: no service, no scheduled task, no shortcut, no second copy of the
//! exe. Deleting the value is a complete uninstall of the feature.
//!
//! # "Enabled" vs "stale"
//!
//! [`is_enabled`] compares the stored string with the command line this build
//! would write *right now*, so the answer is only `true` when Windows would
//! launch exactly `cfg`. If the exe was moved, renamed, reinstalled elsewhere or
//! the argument list changed, the stored value is still there but no longer
//! points at this program: [`is_enabled`] reports `false` (never a false
//! positive) and [`is_stale`] reports `true`, so a GUI can say "enabled, but
//! pointing at a different copy" and offer to fix it. We deliberately do not
//! guess that a stale entry is "on": the entry may belong to an older install
//! the user still wants.
//!
//! # Quoting
//!
//! Autostart values are handed to `CreateProcess` as a raw command line, which
//! is parsed by `CommandLineToArgvW` (via the CRT's `argv` splitter) — see
//! [`command_line`] for the exact rules implemented and the tests at the bottom
//! of this file for a byte-for-byte re-parse check.

use std::path::PathBuf;

use crate::error::{Error, Result};

/// Subkey, relative to `HKEY_CURRENT_USER`, that Windows enumerates at sign-in.
pub const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Default registry value name (one per program; not a key).
pub const DEFAULT_VALUE_NAME: &str = "OpenCenter";

/// Argument the GUI receives when Windows started it, so it can start hidden in
/// the tray instead of throwing a window in the user's face during sign-in.
pub const BOOT_ARG: &str = "--minimized";

/// Everything needed to produce and compare the autostart command line.
///
/// Cheap to build; the caller constructs it with [`AutostartConfig::for_current_exe`]
/// and may override [`args`](AutostartConfig::args) or
/// [`value_name`](AutostartConfig::value_name) afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartConfig {
    /// Absolute path of the executable Windows should launch.
    pub exe: PathBuf,
    /// Arguments appended after the exe (default: `["--minimized"]`).
    pub args: Vec<String>,
    /// Name of the `REG_SZ` value inside [`RUN_KEY_PATH`].
    pub value_name: String,
}

impl AutostartConfig {
    /// Config for the running binary, starting minimised.
    ///
    /// Never panics: `current_exe()` is allowed to fail (deleted exe, exotic
    /// sandbox), in which case [`exe`](AutostartConfig::exe) is an empty path
    /// and every registry operation will simply compare/store a command line
    /// that cannot launch — callers that care should pre-check
    /// `cfg.exe.as_os_str().is_empty()`.
    #[must_use]
    pub fn for_current_exe() -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        AutostartConfig {
            exe,
            args: vec![BOOT_ARG.to_string()],
            value_name: DEFAULT_VALUE_NAME.to_string(),
        }
    }

    /// Replace the argument list (builder style).
    #[must_use]
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// The exact `REG_SZ` data this config corresponds to. Pure.
    #[must_use]
    pub fn expected_value(&self) -> String {
        command_line(self)
    }
}

/// Build the command line stored under the Run key. **Pure** — usable and
/// testable on any host.
///
/// Rules (CommandLineToArgvW / CRT `argv` semantics):
///
/// 1. The exe path is *always* wrapped in `"` — it may contain spaces, and
///    quoting a path that does not need it is harmless.
/// 2. An argument is wrapped in `"` only when it is empty or contains a space,
///    a tab or a `"`. Everything else (e.g. `--minimized`, `--port=1234`) is
///    emitted verbatim.
/// 3. Inside a quoted part every `"` is emitted as `\"`, prefixed by the
///    backslash-doubling required by the 2n/2n+1 rule: a run of *n*
///    backslashes immediately before a quote becomes *2n* backslashes followed
///    by `\"`, so the parser reconstructs exactly *n* backslashes and one
///    literal quote.
/// 4. Trailing backslashes immediately before the closing quote are doubled
///    (2n), so they are read back as *n* backslashes instead of escaping the
///    quote and swallowing the next argument.
///
/// The result satisfies `split(command_line(cfg)) == [exe] ++ args` for every
/// legal Windows path and every argument; see the round-trip tests.
#[must_use]
pub fn command_line(cfg: &AutostartConfig) -> String {
    let mut out = quote(&cfg.exe.to_string_lossy(), true);
    for arg in &cfg.args {
        out.push(' ');
        out.push_str(&quote(arg, false));
    }
    out
}

/// Apply rules 2–4 above to one token. `force` quotes unconditionally (used for
/// `argv[0]`).
///
/// `CommandLineToArgvW` treats a *quoted* `argv[0]` literally (no backslash
/// escaping) because it must cope with unquoted program names. Windows file
/// names cannot contain `"` and an executable path cannot end in `\`, so the
/// two rule sets only differ for inputs that cannot exist on disk; we keep one
/// tested code path and document the equivalence instead of writing a second
/// escaper nobody can exercise.
fn quote(part: &str, force: bool) -> String {
    let needs_quotes =
        force || part.is_empty() || part.chars().any(|c| c == ' ' || c == '\t' || c == '"');
    if !needs_quotes {
        return part.to_string();
    }

    let mut out = String::with_capacity(part.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in part.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                push_char(&mut out, '\\', backslashes * 2 + 1);
                out.push('"');
                backslashes = 0;
            }
            _ => {
                push_char(&mut out, '\\', backslashes);
                out.push(c);
                backslashes = 0;
            }
        }
    }
    // Doubling keeps the closing quote a delimiter rather than an escaped one.
    push_char(&mut out, '\\', backslashes * 2);
    out.push('"');
    out
}

fn push_char(out: &mut String, c: char, count: usize) {
    for _ in 0..count {
        out.push(c);
    }
}

// ---------------------------------------------------------------------------
// Registry backend (Windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use super::{command_line, AutostartConfig, Error, Result, RUN_KEY_PATH};
    use windows::core::{Error as WinError, PCWSTR};
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SAM_FLAGS, REG_SZ,
        REG_VALUE_TYPE,
    };

    /// UTF-16, NUL-terminated, for the `W` entry points.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }

    /// `windows` reports Win32 failures as `HRESULT_FROM_WIN32(code)`, i.e.
    /// `0x8007_0000 | code`. Recover the plain code so we can single out
    /// "value not found" (2) from a real failure like "access denied" (5).
    fn win32_code(e: &WinError) -> u32 {
        let hr = e.code().0 as u32;
        if hr & 0xFFFF_0000 == 0x8007_0000 {
            hr & 0x0000_FFFF
        } else {
            hr
        }
    }

    fn is_missing(e: &WinError) -> bool {
        win32_code(e) == ERROR_FILE_NOT_FOUND.0
    }

    fn fail(what: &str, e: &WinError) -> Error {
        Error::Other(format!("{what}: Win32 error {} ({e})", win32_code(e)))
    }

    /// Reject names that cannot be stored as a registry value at all.
    fn validate(cfg: &AutostartConfig) -> Result<()> {
        if cfg.value_name.is_empty() {
            return Err(Error::Other(
                "autostart value name must not be empty".to_string(),
            ));
        }
        if cfg.value_name.contains('\0') {
            return Err(Error::Other(
                "autostart value name contains a NUL".to_string(),
            ));
        }
        Ok(())
    }

    /// Owning wrapper so an early `?` cannot leak the opened key.
    struct KeyHandle(HKEY);

    impl Drop for KeyHandle {
        // SAFETY: `self.0` is only ever produced by a successful
        // `RegOpenKeyExW` below, is used by nothing else, and is closed exactly
        // once here. `RegCloseKey` releases a kernel handle; it does not touch
        // memory we own, so a failure code is advisory and cannot dangle.
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    /// Open the per-user Run key with exactly the rights the caller needs.
    ///
    /// The raw [`WinError`] is returned (not our [`Error`]) so callers can tell
    /// "the key is not there" from "access denied": a fresh or policy-stripped
    /// profile has no `...\Run` subkey, and for a *read* that simply means
    /// "nothing is registered". The key is never created here — on every stock
    /// Windows install it already exists, and creating registry keys is the
    /// installer's job, exactly like the `HKLM` entry.
    #[allow(unsafe_code)]
    fn open_run_key(access: REG_SAM_FLAGS) -> core::result::Result<KeyHandle, WinError> {
        let sub = wide(RUN_KEY_PATH);
        let mut key = HKEY::default();
        // SAFETY: `sub` is a NUL-terminated UTF-16 buffer that outlives the
        // call; `key` is a valid, properly aligned out-parameter for exactly one
        // `HKEY`. We request no open options (0) and only `access`, so the
        // returned handle carries no rights the caller did not ask for, and it
        // is closed once by `KeyHandle::drop`. On failure the API leaves `key`
        // unwritten and we drop the wrapper's value without closing it.
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, access, &mut key) }?;
        Ok(KeyHandle(key))
    }

    fn is_text_type(ty: REG_VALUE_TYPE) -> bool {
        ty == REG_SZ || ty == REG_EXPAND_SZ
    }

    /// Read the stored command line, if the value exists.
    #[allow(unsafe_code)]
    pub(super) fn current_value(cfg: &AutostartConfig) -> Result<Option<String>> {
        validate(cfg)?;
        let key = match open_run_key(KEY_QUERY_VALUE) {
            Ok(key) => key,
            // No Run subkey at all: nothing can be registered under it.
            Err(e) if is_missing(&e) => return Ok(None),
            Err(e) => return Err(fail("RegOpenKeyExW(HKCU\\...\\Run)", &e)),
        };
        let name = wide(&cfg.value_name);

        // First pass: ask only for the type and the byte size.
        let mut ty = REG_SZ;
        let mut size: u32 = 0;
        // SAFETY: `key.0` is an open handle carrying KEY_QUERY_VALUE; `name` is a
        // NUL-terminated UTF-16 buffer alive across the call; `ty` and `size`
        // are valid out-parameters for one `REG_VALUE_TYPE` and one `u32`, and
        // `lpData = None` is the documented way to request the size, so the API
        // writes only those two scalars.
        let sized = unsafe {
            RegQueryValueExW(
                key.0,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut size),
            )
        };
        match sized {
            Ok(()) => {}
            Err(e) if is_missing(&e) => return Ok(None),
            Err(e) => return Err(fail("RegQueryValueExW(size)", &e)),
        }
        if !is_text_type(ty) {
            return Err(Error::Other(format!(
                "autostart value {:?} has registry type {}, expected REG_SZ",
                cfg.value_name, ty.0
            )));
        }
        if size == 0 {
            return Ok(Some(String::new()));
        }

        // Second pass: read the bytes. `size` was reported by the registry (a
        // value another program may have written), so we allocate exactly what
        // it claims and tell the API that same capacity.
        let mut buf = vec![0u8; size as usize];
        let mut got = size;
        // SAFETY: `buf` has `got == size` bytes of valid, writable capacity,
        // which is what `lpcbData` advertises; the API writes at most that many
        // bytes and lowers `got` to the true length. `name`, `ty` and `key.0`
        // are as above. The buffer is read only after the call returns.
        let read = unsafe {
            RegQueryValueExW(
                key.0,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr()),
                Some(&mut got),
            )
        };
        read.map_err(|e| fail("RegQueryValueExW(data)", &e))?;

        let used = (got as usize).min(buf.len());
        let mut units: Vec<u16> = buf[..used & !1]
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        Ok(Some(String::from_utf16_lossy(&units)))
    }

    /// Write the command line as `REG_SZ`.
    #[allow(unsafe_code)]
    pub(super) fn enable(cfg: &AutostartConfig) -> Result<()> {
        validate(cfg)?;
        let expected = command_line(cfg);
        if expected.contains('\0') {
            return Err(Error::Other(
                "autostart command line contains a NUL".to_string(),
            ));
        }

        // KEY_QUERY_VALUE is requested as well so the write can be read back.
        let key = open_run_key(KEY_SET_VALUE | KEY_QUERY_VALUE)
            .map_err(|e| fail("RegOpenKeyExW(HKCU\\...\\Run, write)", &e))?;
        let name = wide(&cfg.value_name);
        let data: Vec<u8> = wide(&expected)
            .iter()
            .flat_map(|u| u.to_le_bytes())
            .collect();

        // SAFETY: `key.0` carries KEY_SET_VALUE; `name` is a NUL-terminated
        // UTF-16 buffer and `data` a fully initialised byte slice, both alive
        // for the call. `REG_SZ` says the payload is the NUL-terminated UTF-16
        // text we just built, and windows-rs passes `data.len()` as `cbData`,
        // so the API reads only initialised bytes and copies them into the hive.
        let written = unsafe {
            RegSetValueExW(key.0, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(&data))
        };
        written.map_err(|e| fail("RegSetValueExW(HKCU\\...\\Run)", &e))?;

        // House rule: a write is not done until it reads back.
        drop(key);
        match current_value(cfg)? {
            Some(v) if v == expected => Ok(()),
            Some(v) => Err(Error::Other(format!(
                "autostart wrote {expected:?} but the Run key reads back {v:?}"
            ))),
            None => Err(Error::Other(
                "autostart wrote the Run value but it is not readable".to_string(),
            )),
        }
    }

    /// Remove the value. Idempotent: an absent value is success.
    #[allow(unsafe_code)]
    pub(super) fn disable(cfg: &AutostartConfig) -> Result<()> {
        validate(cfg)?;
        let key = match open_run_key(KEY_SET_VALUE) {
            Ok(key) => key,
            // Nothing to delete if the key itself is gone.
            Err(e) if is_missing(&e) => return Ok(()),
            Err(e) => return Err(fail("RegOpenKeyExW(HKCU\\...\\Run)", &e)),
        };
        let name = wide(&cfg.value_name);
        // SAFETY: `key.0` carries KEY_SET_VALUE and `name` is a NUL-terminated
        // UTF-16 buffer alive for the call. Deleting a named value touches no
        // caller memory; success is silent and absence is reported as
        // ERROR_FILE_NOT_FOUND, which we treat as already-disabled.
        let removed = unsafe { RegDeleteValueW(key.0, PCWSTR(name.as_ptr())) };
        match removed {
            Ok(()) => Ok(()),
            Err(e) if is_missing(&e) => Ok(()),
            Err(e) => Err(fail("RegDeleteValueW(HKCU\\...\\Run)", &e)),
        }
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Is this program registered to start at sign-in, pointing at *this* config?
///
/// `true` only when the stored `REG_SZ` equals [`command_line`] of this config. A value
/// that exists but differs (exe moved, args changed) is reported as `false` and
/// flagged by [`is_stale`].
///
/// Non-Windows hosts get [`Error::NotWindows`].
#[cfg(windows)]
pub fn is_enabled(cfg: &AutostartConfig) -> Result<bool> {
    Ok(current_value(cfg)?.is_some_and(|v| v == command_line(cfg)))
}

/// Is this program registered to start at sign-in? Non-Windows: [`Error::NotWindows`].
#[cfg(not(windows))]
pub fn is_enabled(_cfg: &AutostartConfig) -> Result<bool> {
    Err(Error::NotWindows)
}

/// Is there a value, but one that points somewhere other than this config?
///
/// `true` for a moved/reinstalled exe or a changed argument list. Non-Windows:
/// [`Error::NotWindows`].
#[cfg(windows)]
pub fn is_stale(cfg: &AutostartConfig) -> Result<bool> {
    Ok(current_value(cfg)?.is_some_and(|v| v != command_line(cfg)))
}

/// An autostart value exists for a different command line. Non-Windows: [`Error::NotWindows`].
#[cfg(not(windows))]
pub fn is_stale(_cfg: &AutostartConfig) -> Result<bool> {
    Err(Error::NotWindows)
}

/// Register the command line in the per-user Run key (no elevation needed).
///
/// Writes exactly one `REG_SZ` value and reads it back before reporting
/// success. Non-Windows hosts get [`Error::NotWindows`].
#[cfg(windows)]
pub fn enable(cfg: &AutostartConfig) -> Result<()> {
    win::enable(cfg)
}

/// Register the command line in the per-user Run key. Non-Windows: [`Error::NotWindows`].
#[cfg(not(windows))]
pub fn enable(_cfg: &AutostartConfig) -> Result<()> {
    Err(Error::NotWindows)
}

/// Remove the Run value. Idempotent — removing an absent value succeeds.
///
/// Non-Windows hosts get [`Error::NotWindows`].
#[cfg(windows)]
pub fn disable(cfg: &AutostartConfig) -> Result<()> {
    win::disable(cfg)
}

/// Remove the Run value. Non-Windows: [`Error::NotWindows`].
#[cfg(not(windows))]
pub fn disable(_cfg: &AutostartConfig) -> Result<()> {
    Err(Error::NotWindows)
}

/// The raw stored string, `None` when the value does not exist.
///
/// Non-Windows hosts get [`Error::NotWindows`] (not `Ok(None)`: "no value" and
/// "cannot ask" must not be confused by a GUI checkbox).
#[cfg(windows)]
pub fn current_value(cfg: &AutostartConfig) -> Result<Option<String>> {
    win::current_value(cfg)
}

/// The raw stored string. Non-Windows: [`Error::NotWindows`].
#[cfg(not(windows))]
pub fn current_value(_cfg: &AutostartConfig) -> Result<Option<String>> {
    Err(Error::NotWindows)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(exe: &str, args: &[&str]) -> AutostartConfig {
        AutostartConfig {
            exe: PathBuf::from(exe),
            args: args.iter().map(|s| (*s).to_string()).collect(),
            value_name: DEFAULT_VALUE_NAME.to_string(),
        }
    }

    /// Reference `CommandLineToArgvW` splitter, written independently of the
    /// quoting code so the two can disagree. `argv[0]` uses the literal rule
    /// (characters up to the closing quote, no escapes); `argv[1..]` use the
    /// 2n/2n+1 backslash rule plus the `""`-inside-quotes escape.
    fn split(cmd: &str) -> Vec<String> {
        let c: Vec<char> = cmd.chars().collect();
        let mut i = 0;
        let mut argv = Vec::new();

        while i < c.len() && c[i].is_whitespace() {
            i += 1;
        }
        let mut first = String::new();
        if i < c.len() && c[i] == '"' {
            i += 1;
            while i < c.len() && c[i] != '"' {
                first.push(c[i]);
                i += 1;
            }
            if i < c.len() {
                i += 1;
            }
            while i < c.len() && !c[i].is_whitespace() {
                first.push(c[i]);
                i += 1;
            }
        } else {
            while i < c.len() && !c[i].is_whitespace() {
                first.push(c[i]);
                i += 1;
            }
        }
        argv.push(first);

        loop {
            while i < c.len() && c[i].is_whitespace() {
                i += 1;
            }
            if i >= c.len() {
                break;
            }
            let mut arg = String::new();
            let mut quoted = false;
            while i < c.len() {
                match c[i] {
                    '\\' => {
                        let mut n = 0;
                        while i < c.len() && c[i] == '\\' {
                            n += 1;
                            i += 1;
                        }
                        if i < c.len() && c[i] == '"' {
                            for _ in 0..n / 2 {
                                arg.push('\\');
                            }
                            if n % 2 == 1 {
                                arg.push('"');
                            } else {
                                quoted = !quoted;
                            }
                            i += 1;
                        } else {
                            for _ in 0..n {
                                arg.push('\\');
                            }
                        }
                    }
                    '"' => {
                        if quoted && i + 1 < c.len() && c[i + 1] == '"' {
                            arg.push('"');
                            i += 2;
                        } else {
                            quoted = !quoted;
                            i += 1;
                        }
                    }
                    ch if !quoted && ch.is_whitespace() => break,
                    ch => {
                        arg.push(ch);
                        i += 1;
                    }
                }
            }
            argv.push(arg);
        }
        argv
    }

    fn roundtrip(c: &AutostartConfig) {
        let line = command_line(c);
        let mut want = vec![c.exe.to_string_lossy().to_string()];
        want.extend(c.args.iter().cloned());
        assert_eq!(split(&line), want, "command line was {line:?}");
    }

    #[test]
    fn plain_path() {
        let c = cfg(r"C:\Windows\notepad.exe", &[]);
        assert_eq!(command_line(&c), r#""C:\Windows\notepad.exe""#);
        roundtrip(&c);
    }

    #[test]
    fn path_with_spaces() {
        let c = cfg(r"C:\Program Files\OpenCenter\opencenter.exe", &["--minimized"]);
        assert_eq!(
            command_line(&c),
            r#""C:\Program Files\OpenCenter\opencenter.exe" --minimized"#
        );
        roundtrip(&c);
    }

    #[test]
    fn arg_with_spaces_is_quoted() {
        let c = cfg(r"C:\oc\oc.exe", &["--profile", "Balanced Mode"]);
        assert_eq!(
            command_line(&c),
            r#""C:\oc\oc.exe" --profile "Balanced Mode""#
        );
        roundtrip(&c);
    }

    #[test]
    fn embedded_quote_is_escaped() {
        let c = cfg(r"C:\oc\oc.exe", &[r#"a"b"#]);
        assert_eq!(command_line(&c), "\"C:\\oc\\oc.exe\" \"a\\\"b\"");
        roundtrip(&c);
    }

    #[test]
    fn backslashes_before_quote_are_doubled() {
        // 1 backslash + quote -> 2 backslashes + \" ... 2*1+1 = 3 backslashes.
        let c = cfg(r"C:\oc\oc.exe", &[r#"x\"y"#]);
        assert_eq!(command_line(&c), "\"C:\\oc\\oc.exe\" \"x\\\\\\\"y\"");
        roundtrip(&c);
    }

    #[test]
    fn trailing_backslash_is_doubled() {
        let c = cfg(r"C:\oc\oc.exe", &[r"dir with space\"]);
        assert_eq!(command_line(&c), "\"C:\\oc\\oc.exe\" \"dir with space\\\\\"");
        roundtrip(&c);
    }

    #[test]
    fn minimized_shape() {
        let c = AutostartConfig::for_current_exe();
        let line = command_line(&c);
        assert!(line.starts_with('"'), "exe must be quoted: {line}");
        assert!(
            line.ends_with(&format!(" {BOOT_ARG}")),
            "expected {BOOT_ARG} last: {line}"
        );
        assert_eq!(split(&line).len(), 2);
        roundtrip(&c);
    }

    #[test]
    fn empty_arg_stays_an_argument() {
        let c = cfg(r"C:\oc\oc.exe", &["", "x"]);
        assert_eq!(command_line(&c), r#""C:\oc\oc.exe" "" x"#);
        roundtrip(&c);
    }

    #[test]
    fn plain_args_are_not_quoted() {
        let c = cfg(r"C:\oc\oc.exe", &["--minimized", "--no-tray", "a=b"]);
        assert_eq!(
            command_line(&c),
            r#""C:\oc\oc.exe" --minimized --no-tray a=b"#
        );
        roundtrip(&c);
    }

    #[test]
    fn unix_path_roundtrips_too() {
        // The tests run on Linux where current_exe() is a POSIX path; the
        // quoting is host-independent and must still round-trip.
        let c = cfg("/tmp/x y/oc", &["--minimized"]);
        assert_eq!(command_line(&c), r#""/tmp/x y/oc" --minimized"#);
        roundtrip(&c);
    }

    #[test]
    fn for_current_exe_never_panics() {
        let c = AutostartConfig::for_current_exe();
        assert_eq!(c.value_name, DEFAULT_VALUE_NAME);
        assert_eq!(c.args, vec![BOOT_ARG.to_string()]);
        // Never asserts on content: current_exe() may legitimately fail.
        let _ = command_line(&c);
        let _ = c.expected_value();
    }

    #[test]
    fn every_short_nasty_token_roundtrips() {
        // All 1 + 4 + 16 + 64 = 85 tokens over {'a', ' ', '\\', '"'} up to length
        // 3, quoted and then re-parsed by the reference splitter. This is the
        // case that a hand-written escaper usually gets wrong.
        let alphabet = ['a', ' ', '\\', '"'];
        let mut cases: Vec<String> = vec![String::new()];
        let mut level: Vec<String> = vec![String::new()];
        for _ in 0..3 {
            let mut next = Vec::new();
            for prefix in &level {
                for ch in alphabet {
                    let mut token = prefix.clone();
                    token.push(ch);
                    next.push(token);
                }
            }
            cases.extend(next.iter().cloned());
            level = next;
        }

        for token in cases {
            let c = cfg(r"C:\oc\oc.exe", &[token.as_str()]);
            let line = command_line(&c);
            let argv = split(&line);
            assert_eq!(argv.len(), 2, "token {token:?} produced {line:?}");
            assert_eq!(argv[0], r"C:\oc\oc.exe", "token {token:?}");
            assert_eq!(argv[1], token, "token {token:?} produced {line:?}");
        }
    }

    #[test]
    fn non_windows_reports_not_windows() {
        let c = AutostartConfig::for_current_exe();
        if !cfg!(windows) {
            assert!(matches!(is_enabled(&c), Err(Error::NotWindows)));
            assert!(matches!(enable(&c), Err(Error::NotWindows)));
            assert!(matches!(disable(&c), Err(Error::NotWindows)));
            assert!(matches!(current_value(&c), Err(Error::NotWindows)));
            assert!(matches!(is_stale(&c), Err(Error::NotWindows)));
        }
    }
}
