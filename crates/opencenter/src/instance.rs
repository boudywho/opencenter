//! Single-instance guard for the window.
//!
//! Starting OpenCenter from the Start menu while it is already sitting in the tray
//! should bring the existing window back, not start a second copy that fights over the
//! same EC bytes. A named mutex plus a window lookup does exactly that.

#![allow(unsafe_code)]

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_SHOW,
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

/// Opaque owner of the mutex handle (released when the process exits).
pub struct HandleKeep(#[allow(dead_code)] windows::Win32::Foundation::HANDLE);

/// Acquire the single-instance mutex.
///
/// Returns [`Guard::AlreadyRunning`] when another process holds it; in that case the
/// existing window is un-hidden and focused before the caller exits.
pub fn acquire() -> Guard {
    let name = wide("Local\\OpenCenter.SingleInstance.v1");
    // SAFETY: `name` is a live NUL-terminated UTF-16 buffer; the mutex is created in the
    // default security descriptor and no handle is transferred.
    let handle = unsafe { CreateMutexW(None, false, PCWSTR::from_raw(name.as_ptr())) };

    match handle {
        Ok(h) => Guard::First(HandleKeep(h)),
        Err(e) => {
            if e.code() == windows::core::HRESULT::from_win32(ERROR_ALREADY_EXISTS.0) {
                focus_existing();
                Guard::AlreadyRunning
            } else {
                // Unknown failure: behave as if we are the first instance rather than
                // refusing to start.
                Guard::First(HandleKeep(windows::Win32::Foundation::HANDLE::default()))
            }
        }
    }
}

/// Un-hide and focus the window of the running instance.
fn focus_existing() {
    let title = wide("OpenCenter");
    // SAFETY: `title` is a live NUL-terminated UTF-16 buffer.
    unsafe {
        let hwnd: HWND = FindWindowW(PCWSTR::null(), PCWSTR::from_raw(title.as_ptr()));
        if hwnd.0 != 0 {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
