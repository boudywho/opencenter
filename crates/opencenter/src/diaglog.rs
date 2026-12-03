//! Local, offline diagnostics log.
//!
//! This is the *only* telemetry in the product, and it is the opposite of what the
//! original did:
//!
//! * it never leaves the machine — no sockets, no HTTP, no DNS, no identifiers;
//! * it records what the app did to the hardware and why a probe failed, which is what
//!   actually helps when an install does not work on someone else's laptop;
//! * the user decides whether to share it, with a button that writes one plain-text file
//!   they can read first.
//!
//! Deliberately **not** recorded: user name, computer name, serial numbers, MAC
//! addresses, installed software, browsing, or anything outside OpenCenter's own state.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Maximum lines kept in memory (and therefore in the export).
const RING: usize = 400;
/// Rotate the file at ~1 MiB, keeping one previous generation.
const MAX_FILE_BYTES: u64 = 1_048_576;

struct State {
    lines: Vec<String>,
    file: Option<PathBuf>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(State {
            lines: Vec::with_capacity(RING),
            file: log_path(),
        })
    })
}

/// `%LOCALAPPDATA%\OpenCenter\logs\opencenter.log`, or `None` when unavailable.
pub fn log_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_STATE_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        ?;
    Some(base.join("OpenCenter").join("logs").join("opencenter.log"))
}

/// Seconds since the Unix epoch, formatted as an ISO-8601 UTC timestamp.
///
/// Hand-rolled: a date-formatting crate would be the only dependency in the binary, and
/// the log does not need time zones or leap-second care.
pub fn timestamp(now_secs: u64) -> String {
    let (days, rem) = (now_secs / 86_400, now_secs % 86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil-from-days (Howard Hinnant), valid for the whole range we care about.
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if mth <= 2 { y + 1 } else { y };
    format!("{year:04}-{mth:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Append one line to memory and to the file. Never panics, never blocks on I/O errors.
pub fn log(event: impl AsRef<str>) {
    let line = format!("{} {}", timestamp(now()), event.as_ref());
    let mut st = match state().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if st.lines.len() == RING {
        st.lines.remove(0);
    }
    st.lines.push(line.clone());

    if let Some(path) = st.file.clone() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_FILE_BYTES {
            let _ = std::fs::rename(&path, path.with_extension("log.1"));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// The in-memory tail, newest last.
pub fn tail(limit: usize) -> Vec<String> {
    let st = match state().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let skip = st.lines.len().saturating_sub(limit);
    st.lines[skip..].to_vec()
}

/// Where an exported bundle is written: beside the log, so it is easy to find.
pub fn export_dir() -> Option<PathBuf> {
    log_path().and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// Write `body` to a timestamped file and return its path.
///
/// The caller supplies the body (version, transport attempts, WMI inventory, …) so this
/// module stays free of any dependency on the hardware layer.
pub fn export(body: &str) -> std::io::Result<PathBuf> {
    let dir = export_dir().unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&dir)?;
    let name = format!("opencenter-diagnostics-{}.txt", now());
    let path = dir.join(name);
    let mut f = std::fs::File::create(&path)?;
    f.write_all(body.as_bytes())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::timestamp;

    #[test]
    fn epoch_formats_as_iso8601() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn known_instants_match() {
        // Cross-checked against Python's datetime.fromtimestamp(..., timezone.utc).
        assert_eq!(timestamp(1_786_003_200), "2026-08-06T08:00:00Z");
        // Leap day.
        assert_eq!(timestamp(1_709_164_800), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn midnight_and_end_of_day_roll_over() {
        assert_eq!(timestamp(86_399), "1970-01-01T23:59:59Z");
        assert_eq!(timestamp(86_400), "1970-01-02T00:00:00Z");
    }
}
