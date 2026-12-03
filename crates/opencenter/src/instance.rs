//! Single-instance guard for the window.
//!
//! Starting OpenCenter from the Start menu while it is already sitting in the tray
//! should bring the existing window back, not start a second copy that fights over the
//! same EC bytes. A named mutex plus a window lookup does exactly that.

#![allow(unsafe_code)]

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Outcome of the guard.
///
/// `First` owns the mutex; dropping it (process exit) releases the guard.
#[allow(dead_code)]
pub enum Guard {
    /// We are the only instance; keep this alive for the process lifetime.
    First(HandleKeep),
    /// Another instance owns the mutex and we asked its window to show itself.
    AlreadyRunning,
}

/// Keeps the named mutex alive for the lifetime of the window.
pub struct HandleKeep(HANDLE);

impl Drop for HandleKeep {
    fn drop(&mut self) {
        // SAFETY: this is the owned handle returned by CreateMutexW.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Acquire the single-instance mutex.
///
/// Returns [`Guard::AlreadyRunning`] when another process holds it; in that case the
/// existing window is un-hidden and focused before the caller exits.
pub fn acquire() -> windows::core::Result<Guard> {
    let name = wide("Local\\OpenCenter.SingleInstance.v1");
    // SAFETY: `name` is a live NUL-terminated UTF-16 buffer; the mutex is created in the
    // default security descriptor and no handle is transferred.
    let handle = unsafe { CreateMutexW(None, false, PCWSTR::from_raw(name.as_ptr())) }?;
    // Windows returns a valid handle even when the named object already exists.
    let last_error = unsafe { GetLastError() };
    let handle = HandleKeep(handle);
    if last_error
        .is_err_and(|e| e.code() == windows::core::HRESULT::from_win32(ERROR_ALREADY_EXISTS.0))
    {
        focus_existing();
        return Ok(Guard::AlreadyRunning);
    }
    Ok(Guard::First(handle))
}

/// Un-hide and focus the window of the running instance.
fn focus_existing() {
    let title = wide("OpenCenter");
    // SAFETY: `title` is a live NUL-terminated UTF-16 buffer.
    unsafe {
        let hwnd: HWND = FindWindowW(PCWSTR::null(), PCWSTR::from_raw(title.as_ptr()));
        if hwnd.0 != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
