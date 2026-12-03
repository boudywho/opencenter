//! One logon task shared by the GUI and CLI. Registration is opt-in.

use std::path::Path;

const TASK_NAME: &str = "OpenCenter";
const BOOT_ARG: &str = "--minimized";

pub fn task_command(exe: &Path) -> String {
    format!("\"{}\" {BOOT_ARG}", exe.display())
}

fn xml_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn definition(exe: &Path, account: &str) -> String {
    let exe = xml_text(&exe.to_string_lossy());
    let account = xml_text(account);
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{account}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="User"><UserId>{account}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="User"><Exec><Command>{exe}</Command><Arguments>{BOOT_ARG}</Arguments></Exec></Actions>
</Task>"#
    )
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows::core::{BSTR, HRESULT};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::TaskScheduler::{
        ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE,
        TASK_LOGON_INTERACTIVE_TOKEN,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    fn missing(error: &windows::core::Error) -> bool {
        let code = error.code();
        code == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
            || code == HRESULT::from_win32(ERROR_PATH_NOT_FOUND.0)
    }

    fn with_scheduler<T>(
        operation: impl FnOnce(&ITaskService, &ITaskFolder) -> windows::core::Result<T>,
    ) -> Result<T, String> {
        let _com = msi_hw::com::ComGuard::new()
            .map_err(|hr| format!("COM initialization failed: 0x{hr:08X}"))?;
        // SAFETY: COM is initialized on this thread. Empty credentials connect locally
        // with the calling token. The interfaces are released before the COM guard.
        unsafe {
            let scheduler: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| e.to_string())?;
            scheduler
                .Connect(
                    VARIANT::default(),
                    VARIANT::default(),
                    VARIANT::default(),
                    VARIANT::default(),
                )
                .map_err(|e| e.to_string())?;
            let root = scheduler
                .GetFolder(&BSTR::from("\\"))
                .map_err(|e| e.to_string())?;
            operation(&scheduler, &root).map_err(|e| e.to_string())
        }
    }

    fn installed_exe(exe: &Path) -> Result<PathBuf, String> {
        // SAFETY: the OS returns a NUL-terminated string owned by the caller.
        let raw = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None) }
            .map_err(|e| format!("cannot resolve Program Files: {e}"))?;
        let root = unsafe {
            let path = OsString::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0.cast()));
            PathBuf::from(path)
        };
        let canonical_root = root
            .canonicalize()
            .map_err(|e| format!("cannot resolve Program Files: {e}"))?;
        let expected = canonical_root.join("OpenCenter").join("opencenter.exe");
        if exe.canonicalize().ok().as_ref() != Some(&expected)
            || expected.canonicalize().ok().as_ref() != Some(&expected)
        {
            return Err(
                "Autostart requires OpenCenter installed in the default Program Files directory."
                    .into(),
            );
        }
        Ok(root.join("OpenCenter").join("opencenter.exe"))
    }

    pub fn is_enabled() -> Result<bool, String> {
        with_scheduler(|_, root| unsafe {
            match root.GetTask(&BSTR::from(TASK_NAME)) {
                Ok(task) => task.Enabled().map(|enabled| enabled.as_bool()),
                Err(e) if missing(&e) => Ok(false),
                Err(e) => Err(e),
            }
        })
    }

    pub fn enable(exe: &Path) -> Result<(), String> {
        if !crate::elevation::is_elevated() {
            return Err(
                "Open an administrator terminal or use OpenCenter Settings to enable autostart."
                    .into(),
            );
        }
        let mut session = 0;
        // SAFETY: the output is a valid DWORD for the current process's session ID.
        unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }
            .map_err(|e| e.to_string())?;
        if session == 0 {
            return Err(
                "Autostart must be configured from an interactive administrator session.".into(),
            );
        }
        let exe = installed_exe(exe)?;
        with_scheduler(|scheduler, root| unsafe {
            let user = scheduler.ConnectedUser()?.to_string();
            let domain = scheduler.ConnectedDomain()?.to_string();
            let account = if domain.is_empty() {
                user
            } else {
                format!("{domain}\\{user}")
            };
            let xml = BSTR::from(definition(&exe, &account));
            root.RegisterTask(
                &BSTR::from(TASK_NAME),
                &xml,
                TASK_CREATE_OR_UPDATE.0,
                VARIANT::default(),
                VARIANT::default(),
                TASK_LOGON_INTERACTIVE_TOKEN,
                VARIANT::default(),
            )?;
            Ok(())
        })
    }

    pub fn disable() -> Result<(), String> {
        with_scheduler(|_, root| unsafe {
            match root.DeleteTask(&BSTR::from(TASK_NAME), 0) {
                Err(e) if missing(&e) => Ok(()),
                result => result,
            }
        })
    }
}

#[cfg(windows)]
pub use platform::{disable, enable, is_enabled};

#[cfg(not(windows))]
pub fn is_enabled() -> Result<bool, String> {
    Err("Task Scheduler requires Windows".into())
}
#[cfg(not(windows))]
pub fn enable(_exe: &Path) -> Result<(), String> {
    Err("Task Scheduler requires Windows".into())
}
#[cfg(not(windows))]
pub fn disable() -> Result<(), String> {
    Err("Task Scheduler requires Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logon_task_is_interactive_and_keeps_running_on_battery() {
        let xml = definition(
            Path::new(r"C:\Program Files\OpenCenter\opencenter.exe"),
            r"PC\Admin",
        );
        assert_eq!(xml.matches(r"<UserId>PC\Admin</UserId>").count(), 2);
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    }

    #[test]
    fn task_xml_escapes_paths_and_keeps_arguments_separate() {
        let exe = Path::new(r"C:\Tools & Utilities\opencenter.exe");
        let xml = definition(exe, r"PC\Admin");
        assert!(xml.contains(r"<Command>C:\Tools &amp; Utilities\opencenter.exe</Command><Arguments>--minimized</Arguments>"));
    }
}
