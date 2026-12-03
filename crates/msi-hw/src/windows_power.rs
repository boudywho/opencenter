//! Windows 11 user-configured power modes, independent of MSI firmware and WMI.

use crate::{Error, Mode, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    Efficiency,
    Balanced,
    Performance,
}

impl PowerMode {
    pub const ALL: [Self; 3] = [Self::Efficiency, Self::Balanced, Self::Performance];

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "efficiency" => Some(Self::Efficiency),
            "balanced" => Some(Self::Balanced),
            "performance" => Some(Self::Performance),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Efficiency => "Best power efficiency",
            Self::Balanced => "Balanced",
            Self::Performance => "Best performance",
        }
    }

    #[cfg(windows)]
    fn guid(self) -> windows::core::GUID {
        windows::core::GUID::from_u128(match self {
            Self::Efficiency => 0x961cc777_2547_4f9d_8174_7d86181b8a7a,
            Self::Balanced => 0,
            Self::Performance => 0xded574b5_45a0_4f42_8737_46345c09c238,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Supply {
    Ac,
    Battery,
}

impl Supply {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ac => "Plugged in",
            Self::Battery => "On battery",
        }
    }
}

/// Read the configured preference, which can differ from the effective mode.
pub fn current(supply: Supply) -> Result<PowerMode> {
    #[cfg(windows)]
    {
        win::current(supply)
    }
    #[cfg(not(windows))]
    {
        let _ = supply;
        Err(Error::NotWindows)
    }
}

/// Verify that the configured mode can be read and that the setter exists.
pub(crate) fn preflight(supply: Supply) -> Result<PowerMode> {
    #[cfg(windows)]
    win::check_setter(supply)?;
    current(supply)
}

/// Change one power source at a time and verify the configured value on read-back.
pub fn set(supply: Supply, requested: PowerMode, mode: Mode) -> Result<()> {
    set_with(supply, requested, mode, current, |supply, requested| {
        #[cfg(windows)]
        {
            win::set(supply, requested)
        }
        #[cfg(not(windows))]
        {
            let _ = (supply, requested);
            Err(Error::NotWindows)
        }
    })
}

fn set_with(
    supply: Supply,
    requested: PowerMode,
    mode: Mode,
    mut read: impl FnMut(Supply) -> Result<PowerMode>,
    write: impl FnOnce(Supply, PowerMode) -> Result<()>,
) -> Result<()> {
    let before = read(supply)?;
    if !mode.is_apply() || before == requested {
        return Ok(());
    }
    write(supply, requested)?;
    let actual = read(supply).map_err(|error| {
        Error::Other(format!(
            "Windows accepted the change, but read-back failed: {error}"
        ))
    })?;
    if actual != requested {
        return Err(Error::Other(format!(
            "Requested Windows mode {}, but read back {}",
            requested.label(),
            actual.label()
        )));
    }
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use super::*;
    use windows::core::{s, w, GUID, PCSTR};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    const UNAVAILABLE: Error = Error::Unsupported("Windows 11 power-mode API is unavailable");

    struct PowrProf(HMODULE);

    impl PowrProf {
        fn open() -> Result<Self> {
            // SAFETY: resolve the Windows-owned DLL from the system directory only.
            unsafe { LoadLibraryExW(w!("powrprof.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .map(Self)
                .map_err(|error| {
                    Error::Other(format!("Could not load Windows PowrProf.dll: {error}"))
                })
        }

        fn address(&self, name: PCSTR) -> Result<unsafe extern "system" fn() -> isize> {
            // SAFETY: the module is alive and all names are static NUL-terminated exports.
            unsafe { GetProcAddress(self.0, name) }.ok_or(UNAVAILABLE)
        }
    }

    impl Drop for PowrProf {
        fn drop(&mut self) {
            // SAFETY: this is the reference acquired by LoadLibraryExW.
            let _ = unsafe { FreeLibrary(self.0) };
        }
    }

    fn check(code: u32, operation: &str) -> Result<()> {
        if code == 0 {
            return Ok(());
        }
        let reason = std::io::Error::from_raw_os_error(code as i32);
        Err(Error::Other(format!(
            "{operation} Windows power mode: {reason}"
        )))
    }

    pub(super) fn current(supply: Supply) -> Result<PowerMode> {
        let library = PowrProf::open()?;
        let address = library.address(match supply {
            Supply::Ac => s!("PowerGetUserConfiguredACPowerMode"),
            Supply::Battery => s!("PowerGetUserConfiguredDCPowerMode"),
        })?;
        let mut guid = GUID::zeroed();
        // SAFETY: both selected PowrProf exports take an output GUID pointer and return DWORD.
        let read: unsafe extern "system" fn(*mut GUID) -> u32 =
            unsafe { std::mem::transmute(address) };
        check(unsafe { read(&mut guid) }, "Read")?;
        PowerMode::ALL
            .into_iter()
            .find(|mode| mode.guid() == guid)
            .ok_or_else(|| Error::Other(format!("Unknown Windows power mode: {guid:?}")))
    }

    pub(super) fn set(supply: Supply, requested: PowerMode) -> Result<()> {
        let library = PowrProf::open()?;
        let address = library.address(setter(supply))?;
        // SAFETY: these two exports take a const GUID pointer and return DWORD.
        let write: unsafe extern "system" fn(*const GUID) -> u32 =
            unsafe { std::mem::transmute(address) };
        check(unsafe { write(&requested.guid()) }, "Set")
    }

    pub(super) fn check_setter(supply: Supply) -> Result<()> {
        PowrProf::open()?.address(setter(supply)).map(|_| ())
    }

    fn setter(supply: Supply) -> PCSTR {
        match supply {
            Supply::Ac => s!("PowerSetUserConfiguredACPowerMode"),
            Supply::Battery => s!("PowerSetUserConfiguredDCPowerMode"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn dry_run_does_not_change_the_windows_preference() {
        set_with(
            Supply::Battery,
            PowerMode::Efficiency,
            Mode::DryRun,
            |_| Ok(PowerMode::Balanced),
            |_, _| panic!("dry run issued a write"),
        )
        .unwrap();
    }

    #[test]
    fn apply_verifies_only_the_requested_power_source() {
        let mode = Cell::new(PowerMode::Balanced);
        let read = |supply| {
            assert_eq!(supply, Supply::Ac);
            Ok(mode.get())
        };
        assert!(set_with(
            Supply::Ac,
            PowerMode::Performance,
            Mode::Apply,
            read,
            |_, _| Ok(())
        )
        .is_err());
        set_with(
            Supply::Ac,
            PowerMode::Performance,
            Mode::Apply,
            read,
            |supply, requested| {
                assert_eq!(supply, Supply::Ac);
                mode.set(requested);
                Ok(())
            },
        )
        .unwrap();
    }
}
