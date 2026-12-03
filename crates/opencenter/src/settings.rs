//! Persisted window settings.
//!
//! A hand-written INI over a fixed key set, parsed defensively: values clamp in
//! and out, so a hand-edited file can never widen a limit or break the window.
//! `%APPDATA%\OpenCenter\settings.ini` on Windows, `$XDG_CONFIG_HOME/opencenter/`
//! (or `~/.config/opencenter/`) elsewhere. No dependencies, no unsafe.

#![deny(unsafe_code)]
// Only the window consumes this; a CLI-only build has no user for it yet.
#![cfg_attr(not(all(windows, feature = "gui")), allow(dead_code))]

use std::path::PathBuf;

const FILE_NAME: &str = "settings.ini";
const POLL: (u64, u64) = (1, 10);
const DEFAULT_SIZE: (f32, f32) = (880.0, 700.0);
const SIZE: (f32, f32) = (480.0, 4000.0);
const FANS: (u8, u8) = (1, 4);
const INDEX: (u8, u8) = (1, 3);

/// Everything the window remembers between launches. [`Settings::default`] is
/// the "never saved anything" state, and the safe one.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Seconds between hardware samples (clamped to `1..=10`).
    pub poll_secs: u64,
    /// Open the window minimised instead of on top.
    pub start_minimized: bool,
    /// Last window size in logical points; each axis clamps to `480..=4000`.
    pub window_size: (f32, f32),
    /// Fan count to use instead of `Fan.txt` detection (`1..=4`); `None` = detect.
    pub fan_count_override: Option<u8>,
    /// What the write switch was last left at, for display only.
    ///
    /// The window starts read-only on every launch regardless and each write needs
    /// an explicit action, so remembering `true` never grants permission by itself.
    pub allow_writes_remembered: bool,
    /// Fan channel selected last time (clamped to `1..=3`).
    pub last_fan_index: u8,
    /// Show the per-sensor detail pane.
    pub show_details: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { poll_secs: 1, start_minimized: false, window_size: DEFAULT_SIZE,
            fan_count_override: None, allow_writes_remembered: false, last_fan_index: 1, show_details: false }
    }
}

impl Settings {
    /// Read the settings file. Never fails: missing, unreadable or corrupt yields
    /// [`Settings::default`].
    pub fn load() -> Settings {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|text| parse(&text))
            .unwrap_or_default()
    }

    /// Write the settings file, creating its directory when missing. Errors (never
    /// panics) when there is no config directory or the file cannot be written.
    pub fn save(&self) -> std::io::Result<()> {
        let (msg, path) = ("no per-user configuration directory", Self::path());
        let path = path.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, msg))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.render())
    }

    /// Render the settings as the INI text [`parse`] reads back. Out-of-range
    /// fields clamp here too, so the file always describes a usable window.
    pub fn render(&self) -> String {
        let fans = self.fan_count_override.map_or_else(|| "auto".to_string(),
            |n| n.clamp(FANS.0, FANS.1).to_string());
        let (w, h) = (dim(self.window_size.0).unwrap_or(DEFAULT_SIZE.0),
            dim(self.window_size.1).unwrap_or(DEFAULT_SIZE.1));
        format!(
            "; OpenCenter window settings. Rewritten on change; safe to delete.\n[ui]\n\
             poll_secs={}\nstart_minimized={}\nwindow_width={}\nwindow_height={}\n\
             fan_count_override={}\nallow_writes_remembered={}\nlast_fan_index={}\nshow_details={}\n",
            self.poll_secs.clamp(POLL.0, POLL.1), u8::from(self.start_minimized), w, h, fans,
            u8::from(self.allow_writes_remembered), self.last_fan_index.clamp(INDEX.0, INDEX.1),
            u8::from(self.show_details)
        )
    }

    /// Location of the settings file, or `None` when this user has no config
    /// directory (`%APPDATA%` / `$HOME` unset, as in a stripped service account).
    pub fn path() -> Option<PathBuf> {
        #[cfg(windows)]
        let candidate = path_for(std::env::var("APPDATA").ok().as_deref(), None);
        // `$XDG_CONFIG_HOME` already *is* the config root: no `.config` added.
        #[cfg(not(windows))]
        let candidate = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty())
            .map(|xdg| PathBuf::from(xdg).join("opencenter").join(FILE_NAME))
            .or_else(|| path_for(None, std::env::var("HOME").ok().as_deref()));
        candidate
    }
}

/// Resolve the path from explicit env values (`%APPDATA%`, `$HOME`) so the "no
/// environment at all" case is testable without touching the real environment.
fn path_for(appdata: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    #[cfg(windows)]
    let dir = ("OpenCenter", appdata.filter(|s| !s.is_empty())?);
    #[cfg(not(windows))]
    let dir = (".config/opencenter", home.filter(|s| !s.is_empty())?);
    let _ = (appdata, home); // One of the two is unused on this platform.
    Some(PathBuf::from(dir.1).join(dir.0).join(FILE_NAME))
}

/// Parse settings text: unknown keys are dropped, unparsable values keep the
/// default, out-of-range ones clamp; comments and `[section]` headers are ignored.
pub fn parse(text: &str) -> Settings {
    let mut s = Settings::default();
    for line in text.lines() {
        // Comments and `[section]` headers never name a known key, so they fall
        // through to the `_` arm; no value contains `;`, so a trailing comment is
        // safe to cut.
        let line = line.trim();
        let Some((key, rest)) = line.split_once('=') else { continue };
        let value = rest.split(';').next().unwrap_or("").trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "poll_secs" => set(&mut s.poll_secs, num(value, POLL)),
            "start_minimized" => set(&mut s.start_minimized, parse_bool(value)),
            "window_width" => set(&mut s.window_size.0, parse_dim(value)),
            "window_height" => set(&mut s.window_size.1, parse_dim(value)),
            "fan_count_override" => s.fan_count_override = parse_fan_count(value),
            "allow_writes_remembered" => set(&mut s.allow_writes_remembered, parse_bool(value)),
            "last_fan_index" => set(&mut s.last_fan_index, num(value, INDEX)),
            "show_details" => set(&mut s.show_details, parse_bool(value)),
            _ => {} // Unknown keys are dropped: save() rewrites the whole file.
        }
    }
    s
}

fn set<T>(slot: &mut T, parsed: Option<T>) {
    if let Some(v) = parsed {
        *slot = v;
    }
}
fn dim(value: f32) -> Option<f32> {
    value.is_finite().then(|| value.clamp(SIZE.0, SIZE.1))
}
fn num<T: std::str::FromStr + Ord + Copy>(value: &str, range: (T, T)) -> Option<T> {
    value.parse::<T>().ok().map(|v| v.clamp(range.0, range.1))
}
fn parse_dim(value: &str) -> Option<f32> {
    value.parse().ok().and_then(dim)
}
fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}
fn parse_fan_count(value: &str) -> Option<u8> {
    match value.to_ascii_lowercase().as_str() {
        "" | "auto" | "none" | "detect" => None,
        _ => num(value, FANS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuned() -> Settings {
        Settings {
            poll_secs: 3,
            start_minimized: true,
            window_size: (1024.0, 768.5),
            fan_count_override: Some(2),
            allow_writes_remembered: true,
            last_fan_index: 3,
            show_details: true,
        }
    }

    #[test]
    fn round_trips_and_defaults_to_read_only() {
        assert_eq!(parse(&tuned().render()), tuned());
        assert_eq!(parse(&Settings::default().render()), Settings::default());
        let d = Settings::default();
        assert!(!d.allow_writes_remembered, "sessions always start read-only");
        assert!(!d.start_minimized && !d.show_details && d.fan_count_override.is_none());
        assert_eq!((d.poll_secs, d.window_size, d.last_fan_index), (1, DEFAULT_SIZE, 1));
        // Empty or garbage input is the default, never a half-applied parse.
        assert_eq!(parse(""), d);
        assert_eq!(parse("not an ini\n[[[\n===\n\u{0}\n=oops\nnope"), d);
        assert_eq!(parse("poll_secs=soon\nshow_details=maybe"), d);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let s = parse("poll_secs=999\nwindow_width=10\nwindow_height=99999\nlast_fan_index=9");
        let want = (10, (480.0, 4000.0), 3);
        assert_eq!((s.poll_secs, s.window_size, s.last_fan_index), want);
        let s = parse("poll_secs=0\nlast_fan_index=0\nwindow_width=NaN\nwindow_height=inf");
        let want = (1, 1, DEFAULT_SIZE);
        assert_eq!((s.poll_secs, s.last_fan_index, s.window_size), want, "NaN/inf rejected");
        // A hand-built struct renders clamped too, so the file stays usable.
        let mut wild = tuned();
        wild.poll_secs = 0;
        wild.window_size = (1.0, 9000.0);
        let want = Settings { poll_secs: 1, window_size: (480.0, 4000.0), ..tuned() };
        assert_eq!(parse(&wild.render()), want);
    }

    #[test]
    fn unknown_keys_are_dropped_and_booleans_are_tolerant() {
        let s = parse("mystery=42\npoll_secs=4\n[other]\ncolor=red");
        assert_eq!(s, Settings { poll_secs: 4, ..Settings::default() });
        assert!(!s.render().contains("mystery"), "unknown keys are not preserved");
        for yes in ["1", "true", "TRUE", "yes", "on"] {
            assert!(parse(&format!("show_details={yes}")).show_details, "{yes}");
        }
        for no in ["0", "false", "False", "no", "off"] {
            let s = parse(&format!("start_minimized={no}\nshow_details={no}"));
            assert!(!s.start_minimized && !s.show_details, "{no}");
        }
        // An empty or garbled value never flips a boolean on.
        assert!(!parse("allow_writes_remembered=").allow_writes_remembered);
        assert!(!parse("allow_writes_remembered=maybe").allow_writes_remembered);
        // `fan_count_override` reads `auto`/blank/garbage as "detect", numbers clamp.
        let fans = |v: &str| parse(&format!("fan_count_override={v}")).fan_count_override;
        assert_eq!((fans("auto"), fans(""), fans("nope")), (None, None, None));
        assert_eq!((fans("3"), fans("0"), fans("99")), (Some(3), Some(1), Some(4)));
    }

    #[test]
    fn path_resolution_never_panics_and_uses_the_platform_base() {
        // No `%APPDATA%`, no `$HOME`: no persistence, and no panic.
        assert_eq!(path_for(None, None), None);
        assert_eq!(path_for(Some(""), None), None);
        assert_eq!(path_for(None, Some("")), None);
        #[cfg(windows)]
        let got = path_for(Some(r"C:\Users\tester\AppData\Roaming"), None).unwrap();
        #[cfg(not(windows))]
        let got = path_for(None, Some("/home/tester")).unwrap();
        let shown = got.to_string_lossy().to_ascii_lowercase();
        assert!(got.ends_with(FILE_NAME) && shown.contains("opencenter"), "{shown}");
        #[cfg(windows)]
        assert!(shown.contains("appdata\\roaming\\opencenter"), "{shown}");
        #[cfg(not(windows))]
        assert!(shown.contains(".config/opencenter"), "{shown}");
    }
}
