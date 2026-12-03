//! COM apartment handling for the WMI transports.
//!
//! # Why this exists
//!
//! The WMI transports used to call `CoInitializeEx(COINIT_MULTITHREADED)` and treat any
//! failure as fatal. That is wrong inside a GUI process: the windowing layer (winit, via
//! eframe) initialises COM as a **single-threaded apartment** before the application's
//! `new()` runs — `OleInitialize`, for drag-and-drop — so our `MT` request is rejected
//! with `RPC_E_CHANGED_MODE` (`0x80010106`, "cannot change thread mode after it is set").
//!
//! The observation was reported from a real machine:
//!
//! ```text
//! COM initialisation failed (0x80010106 COM apartment conflict) — this thread already
//! joined a different COM apartment        [CoInitializeEx(COINIT_MULTITHREADED)]
//! ```
//!
//! …and because every transport initialised COM the same way, *both* interfaces and the
//! inventory failed, so the app reported "no ACPI interface" on a machine that probably
//! had one.
//!
//! # The rule
//!
//! COM's contract is "a thread may join one apartment, once". Code that *needs* COM must
//! therefore accept whatever apartment the thread is already in — as long as it only
//! makes **synchronous** calls from that same thread, which is exactly what these
//! transports do (no callbacks, no `IWbemObjectSink`, no cross-thread marshalling). An
//! STA is perfectly usable for `IWbemLocator`/`IWbemServices` synchronous calls.
//!
//! So: try MTA, fall back to STA, and treat "already initialised" as success — but only
//! call `CoUninitialize` when *we* were the one who initialised, never for a thread that
//! another component owns.
//!
//! # Ordering assumption
//!
//! MTA is requested first because the console binary has no UI framework and benefits
//! from a free-threaded apartment. In the window this call happens *after* winit has
//! already claimed the thread (eframe builds the event loop, then constructs `App`), so
//! the request is refused and the inherited STA is used. If a future eframe ever called
//! `App::new` first, this would claim the thread as MTA and winit's later `OleInitialize`
//! would report the same conflict — harmless for this app (no OLE drag-and-drop of its
//! own), but the comment is here so the assumption is visible.

#![allow(unsafe_code)]

use core::ffi::c_void;

/// Result of preparing COM for this thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apartment {
    /// We initialised the thread as multithreaded; we must uninitialise.
    Multithreaded,
    /// We initialised the thread as single-threaded; we must uninitialise.
    Singlethreaded,
    /// COM was already initialised by someone else (MTA, STA or neutral); we must not
    /// touch the reference count.
    AlreadyInitialised,
}

impl Apartment {
    /// `true` when dropping the guard should call `CoUninitialize`.
    pub fn we_own_it(self) -> bool {
        !matches!(self, Apartment::AlreadyInitialised)
    }

    pub fn label(self) -> &'static str {
        match self {
            Apartment::Multithreaded => "multithreaded (MTA)",
            Apartment::Singlethreaded => "single-threaded (STA, inherited)",
            Apartment::AlreadyInitialised => "already initialised by the host (inherited)",
        }
    }
}

/// `RPC_E_CHANGED_MODE` — "cannot change thread mode after it is set".
pub const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
/// `S_FALSE` — COM was already initialised on this thread.
pub const S_FALSE: i32 = 1;
/// `S_OK`.
pub const S_OK: i32 = 0;

/// Interpret a `CoInitializeEx` return code.
///
/// Split out as a pure function so the decision table is unit-tested on any host: this is
/// the exact logic that was wrong before.
pub fn classify(hr: i32) -> Result<Apartment, i32> {
    match hr {
        S_OK => Ok(Apartment::Multithreaded),
        S_FALSE => Ok(Apartment::AlreadyInitialised),
        // Another component already chose an apartment for this thread.
        RPC_E_CHANGED_MODE => Ok(Apartment::AlreadyInitialised),
        other => Err(other),
    }
}

/// Classify the result of the *second* attempt (single-threaded).
///
/// `S_OK` means we now own an STA; `S_FALSE`/`RPC_E_CHANGED_MODE` mean somebody else got
/// there first, which is still usable.
pub fn classify_sta(hr: i32) -> Result<Apartment, i32> {
    match hr {
        S_OK => Ok(Apartment::Singlethreaded),
        S_FALSE | RPC_E_CHANGED_MODE => Ok(Apartment::AlreadyInitialised),
        other => Err(other),
    }
}

/// Prepare COM on the current thread and return the apartment actually in force.
///
/// Never fails because of an apartment *conflict*; only a genuinely broken COM runtime
/// (e.g. `CO_E_NOTINITIALIZED` semantics from a damaged install) is an error.
#[cfg(windows)]
pub fn ensure() -> Result<Apartment, i32> {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};

    fn code(r: windows::core::Result<()>) -> i32 {
        match r {
            Ok(()) => S_OK,
            Err(e) => e.code().0,
        }
    }

    // SAFETY: `CoInitializeEx` with a null reserved pointer is the documented call; the
    // matching `CoUninitialize` (when we own it) is issued by the caller's guard.
    let mta = code(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) });
    match classify(mta) {
        // An apartment conflict is an acceptable outcome: the host already chose one.
        Ok(Apartment::AlreadyInitialised) | Ok(Apartment::Singlethreaded) => {
            return Ok(Apartment::AlreadyInitialised)
        }
        Ok(Apartment::Multithreaded) => return Ok(Apartment::Multithreaded),
        Err(_) => {}
    }

    // MTA was refused for a reason other than apartment conflict — try STA before
    // giving up, since a host-owned STA is the common case in a GUI process.
    // SAFETY: as above, same argument.
    let sta = code(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) });
    classify_sta(sta)
}

/// Non-Windows hosts have no COM; report success so callers stay portable.
#[cfg(not(windows))]
pub fn ensure() -> Result<Apartment, i32> {
    Ok(Apartment::AlreadyInitialised)
}

/// Release COM if — and only if — this thread's initialisation was ours.
#[cfg(windows)]
pub fn release(apartment: Apartment) {
    if apartment.we_own_it() {
        // SAFETY: balanced with the successful `CoInitializeEx` recorded in `apartment`.
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
}

/// Release COM; no-op off Windows.
#[cfg(not(windows))]
pub fn release(_apartment: Apartment) {}

/// Owning guard: prepares COM on construction, releases it on drop when appropriate.
#[derive(Debug)]
pub struct ComGuard {
    apartment: Apartment,
}

impl ComGuard {
    pub fn new() -> Result<ComGuard, i32> {
        ensure().map(|apartment| ComGuard { apartment })
    }

    /// Which apartment the thread ended up in — surfaced in diagnostics so a future
    /// report can say "inherited STA" instead of failing.
    pub fn apartment(&self) -> Apartment {
        self.apartment
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        release(self.apartment);
    }
}

// `Apartment` is `Send`; nothing here holds a COM pointer, so no `unsafe impl` is needed.
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<Apartment>();
    // Silence the unused-import warning for `c_void` on non-Windows builds.
    let _ = core::mem::size_of::<*mut c_void>();
};

#[cfg(test)]
mod tests {
    use super::{classify, classify_sta, Apartment, RPC_E_CHANGED_MODE, S_FALSE, S_OK};

    #[test]
    fn mta_success_means_we_own_it() {
        assert_eq!(classify(S_OK), Ok(Apartment::Multithreaded));
        assert!(Apartment::Multithreaded.we_own_it());
    }

    #[test]
    fn already_initialised_is_success_not_failure() {
        // This is the regression: S_FALSE must not be an error.
        assert_eq!(classify(S_FALSE), Ok(Apartment::AlreadyInitialised));
        assert!(!Apartment::AlreadyInitialised.we_own_it());
    }

    #[test]
    fn apartment_conflict_is_success_not_failure() {
        // The exact code from the user's report.
        assert_eq!(
            classify(RPC_E_CHANGED_MODE),
            Ok(Apartment::AlreadyInitialised)
        );
        assert_eq!(
            classify_sta(RPC_E_CHANGED_MODE),
            Ok(Apartment::AlreadyInitialised)
        );
    }

    #[test]
    fn sta_success_is_owned() {
        assert_eq!(classify_sta(S_OK), Ok(Apartment::Singlethreaded));
        assert!(Apartment::Singlethreaded.we_own_it());
    }

    #[test]
    fn genuine_failures_still_propagate() {
        // 0x800401F0 CO_E_NOTINITIALIZED is nonsense for CoInitializeEx but a good
        // stand-in for "something else is broken".
        assert_eq!(classify(0x8004_01F0u32 as i32), Err(0x8004_01F0u32 as i32));
        assert_eq!(classify_sta(0x8004_01F0u32 as i32), Err(0x8004_01F0u32 as i32));
    }

    #[test]
    fn labels_are_human_readable() {
        assert!(Apartment::Multithreaded.label().contains("MTA"));
        assert!(Apartment::Singlethreaded.label().contains("STA"));
        assert!(Apartment::AlreadyInitialised.label().contains("inherited"));
    }
}
