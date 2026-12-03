//! "Start with Windows", done the way an elevated app has to do it.
//!
//! A `Run` key entry launches the process **unelevated**, so a `requireAdministrator`
//! binary would either raise a UAC prompt at every logon or start without the rights it
//! needs. A logon scheduled task with `RunLevel=Highest` starts it elevated with no
//! prompt, which is exactly what MSI's own stack achieves with a SYSTEM service — the
//! difference is that a task has no background process, no pipe and nothing listening.
//!
//! Everything here shells out to `schtasks.exe`, so the implementation is the documented
//! command line rather than a binary blob we cannot test. The commands are pure
//! functions and unit-tested.

use std::path::Path;
use std::process::Command;

/// Task name. Deliberately not under a vendor folder: it is ours, and easy to find.
#[allow(dead_code)] // used by create_args/delete_args; kept public for callers
pub const TASK_NAME: &str = "OpenCenter";

/// Argument passed when Windows starts the app: straight to the tray.
pub const BOOT_ARG: &str = "--minimized";

/// Build the `/TR` payload for a given executable.
///
/// `schtasks` takes one string, so the path is quoted and the argument appended —
/// the same shape `Run` values use, and the one `CreateProcess` parses back into
/// `[exe, "--minimized"]`.
pub fn task_command(exe: &Path) -> String {
    format!("\"{}\" {BOOT_ARG}", exe.display())
}

/// Full `schtasks /Create` argument list.
pub fn create_args(exe: &Path) -> Vec<String> {
    vec![
        "/Create".to_string(),
        "/TN".to_string(),
        TASK_NAME.to_string(),
        "/TR".to_string(),
        task_command(exe),
        "/SC".to_string(),
        "ONLOGON".to_string(),
        "/RL".to_string(),
        "HIGHEST".to_string(),
        "/F".to_string(),
    ]
}

/// `schtasks /Delete` argument list.
pub fn delete_args() -> Vec<String> {
    vec![
        "/Delete".to_string(),
        "/TN".to_string(),
        TASK_NAME.to_string(),
        "/F".to_string(),
    ]
}

/// `schtasks /Query` argument list.
pub fn query_args() -> Vec<String> {
    vec![
        "/Query".to_string(),
        "/TN".to_string(),
        TASK_NAME.to_string(),
    ]
}

fn run(args: &[String]) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new("schtasks.exe");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console flash from the helper while the GUI is on screen.
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.output()
}

/// Is the logon task registered?
pub fn is_enabled() -> bool {
    run(&query_args())
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Register (or replace) the logon task.
pub fn enable(exe: &Path) -> Result<(), String> {
    let out = run(&create_args(exe)).map_err(|e| format!("schtasks: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

/// Remove the logon task. Idempotent: a missing task is success.
pub fn disable() -> Result<(), String> {
    let out = run(&delete_args()).map_err(|e| format!("schtasks: {e}"))?;
    if out.status.success() || !is_enabled() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn command_quotes_the_path_and_appends_the_tray_flag() {
        let exe = PathBuf::from(r"C:\Program Files\OpenCenter\opencenter.exe");
        assert_eq!(
            task_command(&exe),
            r#""C:\Program Files\OpenCenter\opencenter.exe" --minimized"#
        );
    }

    #[test]
    fn create_runs_at_logon_with_highest_privileges() {
        let args = create_args(&PathBuf::from(r"C:\oc\opencenter.exe"));
        let joined = args.join(" ");
        assert!(joined.contains("/SC ONLOGON"), "must run at logon");
        assert!(joined.contains("/RL HIGHEST"), "must run elevated: {joined}");
        assert!(joined.contains("/F"), "must replace an existing task");
        assert!(joined.contains(r#""C:\oc\opencenter.exe" --minimized"#));
    }

    #[test]
    fn delete_is_targeted_at_our_task_only() {
        let args = delete_args();
        assert_eq!(args, vec!["/Delete", "/TN", "OpenCenter", "/F"]);
    }

    #[test]
    fn query_checks_exactly_one_task() {
        assert_eq!(query_args(), vec!["/Query", "/TN", "OpenCenter"]);
    }
}
