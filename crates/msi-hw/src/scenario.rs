//! Read MSI Center 2.0.76 User Scenario policy from an existing installation.
//! `API_Base_Module.UserScenario.getScenarioDetail`, `setScenario` and `Set_TDP`
//! distinguish registry values from the effective values for some scenarios.

use crate::{profile::Profile, windows_power::PowerMode, Result};

#[cfg(any(test, windows))]
const NAMES: [&str; 6] = [
    "Legacy index 0",
    "Extreme Performance",
    "Balanced",
    "Silent",
    "Super Battery",
    "User / Customize",
];

#[derive(Debug, PartialEq, Eq)]
pub struct SavedScenario {
    pub index: usize,
    pub name: &'static str,
    pub selected: bool,
    pub saved_shift: Option<Profile>,
    pub saved_fan: Option<u32>,
    pub saved_keyboard: Option<u32>,
    pub saved_panel_brightness: Option<u32>,
    pub effective_fan: Option<u32>,
    pub fixed_shift: Option<Profile>,
    pub windows_modes: Option<(PowerMode, PowerMode)>,
}

/// MSI's saved `Default_Fan` snapshot, tied to the EC revision recorded with it.
#[derive(Debug)]
pub struct SavedFanBaseline {
    pub(crate) ec_version: String,
    pub(crate) curves: [[u8; 6]; 2],
}

impl SavedFanBaseline {
    /// Parse the twelve semicolon-delimited CPU and GPU duties written by `Check_Fan`.
    pub fn parse(ec_version: &str, values: &str) -> Result<Self> {
        use crate::{regs::limits::FAN_DUTY_MAX, Error};

        let version = ec_version.trim();
        if version.is_empty() {
            return Err(Error::Unsupported("MSI fan baseline has no EC revision"));
        }
        let mut points = values.trim().trim_end_matches(';').split(';');
        let mut curves = [[0; 6]; 2];
        for point in curves.iter_mut().flatten() {
            *point = points
                .next()
                .and_then(|value| value.trim().parse::<u8>().ok())
                .filter(|value| *value <= FAN_DUTY_MAX)
                .ok_or(Error::Unsupported(
                    "MSI fan baseline must contain twelve duties in 0–100%",
                ))?;
        }
        if points.next().is_some() {
            return Err(Error::Unsupported(
                "MSI fan baseline contains more than twelve duties",
            ));
        }
        Ok(Self {
            ec_version: version.to_owned(),
            curves,
        })
    }
}

pub fn installed_fan_baseline() -> Result<SavedFanBaseline> {
    #[cfg(windows)]
    {
        let version = win::read_fan_string("ECversion")?;
        let values = win::read_fan_string("Default_Fan")?;
        // Check_Fan can record a new ECversion even after a failed capture.
        if win::read_fan_string_optional("error")?.as_deref() == Some("FAN") {
            return Err(crate::Error::Unsupported(
                "MSI recorded a failed fan baseline capture; its saved curves cannot be verified",
            ));
        }
        if version != win::read_fan_string("ECversion")? {
            return Err(crate::Error::Other(
                "MSI changed the saved EC revision during the read".into(),
            ));
        }
        SavedFanBaseline::parse(&version, &values)
    }
    #[cfg(not(windows))]
    Err(crate::Error::NotWindows)
}

/// A read-only view of the stock 2.0 registry branch. Defined scenario indices
/// can be present without being shown by MSI on this model.
pub fn installed() -> Result<Vec<SavedScenario>> {
    #[cfg(windows)]
    {
        Ok(read_saved(win::read_dword))
    }
    #[cfg(not(windows))]
    Err(crate::Error::NotWindows)
}

#[cfg(any(test, windows))]
fn read_saved(mut read: impl FnMut(&str, &str) -> Option<u32>) -> Vec<SavedScenario> {
    let active = read("User Scenario", "Mode");
    let intelligent = read("User Scenario", "Intelligent");
    NAMES
        .into_iter()
        .enumerate()
        .filter_map(|(index, name)| {
            let key = format!("{index}_Scenario");
            let saved_shift = read(&key, "Performance");
            let saved_fan = read(&key, "Fan");
            let saved_keyboard = read(&key, "KB");
            let saved_panel_brightness = read(&key, "PB");
            if [
                saved_shift,
                saved_fan,
                saved_keyboard,
                saved_panel_brightness,
            ]
            .iter()
            .all(Option::is_none)
            {
                return None;
            }
            // Silent can override this with Manual, but only when the live Base
            // Module enables Support_TDP. A saved PL1 alone is not that flag.
            let fixed_shift = (index == 4).then_some(Profile::Eco);
            let effective_fan = if index == 4 || intelligent == Some(2) {
                Some(0)
            } else {
                saved_fan
            };
            let windows_modes = windows_modes(if intelligent == Some(1) { 5 } else { index });
            Some(SavedScenario {
                index,
                name,
                selected: active == Some(index as u32),
                saved_shift: saved_shift.and_then(Profile::from_msi_shift_type),
                saved_fan,
                saved_keyboard,
                saved_panel_brightness,
                effective_fan,
                fixed_shift,
                windows_modes,
            })
        })
        .collect()
}

#[cfg(any(test, windows))]
fn windows_modes(index: usize) -> Option<(PowerMode, PowerMode)> {
    use PowerMode::{Balanced, Efficiency, Performance};
    match index {
        1 => Some((Performance, Performance)),
        2 => Some((Balanced, Balanced)),
        4 => Some((Efficiency, Efficiency)),
        5 => Some((Balanced, Efficiency)),
        _ => None,
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
    };

    fn key(suffix: &str) -> Vec<u16> {
        format!(r"SOFTWARE\Wow6432Node\MSI\MSI Center\Component\Base Module\{suffix}")
            .encode_utf16()
            .chain([0])
            .collect()
    }

    pub(super) fn read_fan_string(name: &str) -> crate::Result<String> {
        read_fan_string_optional(name)?
            .ok_or_else(|| crate::Error::Other(format!("MSI Scenario\\{name} was not found")))
    }

    pub(super) fn read_fan_string_optional(name: &str) -> crate::Result<Option<String>> {
        let path = key("Scenario");
        let wide_name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut value = [0u16; 128];
        let mut len = core::mem::size_of_val(&value) as u32;
        // SAFETY: path and name are terminated and value is a bounded UTF-16 buffer.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(path.as_ptr()),
                PCWSTR(wide_name.as_ptr()),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                None,
                Some(value.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        if let Err(error) = result {
            if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() {
                return Ok(None);
            }
            return Err(crate::Error::Other(format!(
                "MSI Scenario\\{name}: {error}"
            )));
        }
        let end = value
            .iter()
            .position(|&word| word == 0)
            .unwrap_or(value.len());
        String::from_utf16(&value[..end]).map(Some).map_err(|_| {
            crate::Error::Other(format!("MSI Scenario\\{name} contains invalid UTF-16"))
        })
    }

    pub(super) fn read_dword(suffix: &str, name: &str) -> Option<u32> {
        let path = key(suffix);
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut value = 0u32;
        let mut len = 4u32;
        // SAFETY: path and name are terminated and value is a writable DWORD.
        unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(path.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut len),
            )
            .ok()?;
        }
        (len == 4 && value != u32::MAX).then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_scenarios_distinguish_raw_values_from_the_vendors_overrides() {
        let read = |key: &str, name: &str| match (key, name) {
            ("User Scenario", "Mode") => Some(4),
            ("2_Scenario", "Performance") => Some(2),
            ("2_Scenario", "Fan") => Some(2),
            ("4_Scenario", "Performance") => Some(6),
            ("4_Scenario", "Fan") => Some(3),
            _ => None,
        };
        let rows = read_saved(read);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].saved_shift, Some(Profile::Green));
        assert_eq!(rows[0].effective_fan, Some(2));
        assert_eq!(rows[1].saved_shift, Some(Profile::Manual));
        assert_eq!(rows[1].fixed_shift, Some(Profile::Eco));
        assert_eq!(rows[1].effective_fan, Some(0));
        assert!(rows[1].selected);

        let forced_power = read_saved(|key, name| {
            if name == "Intelligent" {
                Some(1)
            } else {
                read(key, name)
            }
        });
        assert_eq!(
            forced_power[0].windows_modes,
            Some((PowerMode::Balanced, PowerMode::Efficiency))
        );
        let forced_fan = read_saved(|key, name| {
            if name == "Intelligent" {
                Some(2)
            } else {
                read(key, name)
            }
        });
        assert_eq!(forced_fan[0].effective_fan, Some(0));
        assert_eq!(
            forced_fan[0].windows_modes,
            Some((PowerMode::Balanced, PowerMode::Balanced))
        );
        assert!(read_saved(|_, _| None).is_empty());
    }
}
