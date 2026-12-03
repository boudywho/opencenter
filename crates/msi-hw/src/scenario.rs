//! Read and apply MSI Center 2.0.76 User Scenario policy from an existing installation.
//! `API_Base_Module.UserScenario.getScenarioDetail`, `setScenario` and `Set_TDP`
//! distinguish registry values from the effective values for some scenarios.

use crate::{
    profile::{self, Profile},
    regs::Method,
    windows_power::{self, PowerMode, Supply},
    Abi, EcBus, Error, Hardware, Result, WriteReport,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    ExtremePerformance,
    Balanced,
}

impl Preset {
    pub fn supported_model(product_name: &str) -> bool {
        product_name.eq_ignore_ascii_case("GF63 Thin 11UCX")
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "extreme-performance" => Some(Self::ExtremePerformance),
            "balanced" => Some(Self::Balanced),
            _ => None,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::ExtremePerformance => 1,
            Self::Balanced => 2,
        }
    }

    pub fn label(self) -> &'static str {
        NAMES[self.index()]
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
enum ScenarioFan {
    Auto(SavedFanBaseline),
    CoolerBoost,
}

/// A checked MSI Center preset from the installed notebook Base Module.
pub struct ScenarioPlan {
    preset: Preset,
    shift: Profile,
    fan: ScenarioFan,
    power: (PowerMode, PowerMode),
}

impl ScenarioPlan {
    pub fn installed(preset: Preset) -> Result<Self> {
        #[cfg(windows)]
        {
            if !crate::capability::is_msi_system() {
                return Err(Error::Unsupported("MSI system identity was not confirmed"));
            }
            let model = crate::capability::read_product_name();
            Self::resolve(
                preset,
                &model,
                win::read_dword_checked,
                installed_fan_baseline,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = preset;
            Err(Error::NotWindows)
        }
    }

    #[cfg(any(test, windows))]
    fn resolve(
        preset: Preset,
        model: &str,
        mut read: impl FnMut(&str, &str) -> Result<Option<u32>>,
        baseline: impl FnOnce() -> Result<SavedFanBaseline>,
    ) -> Result<Self> {
        if !Preset::supported_model(model) {
            return Err(Error::Unsupported(
                "saved scenario apply is currently implemented for GF63 Thin 11UCX",
            ));
        }
        if !matches!(read("User Scenario", "Mode")?, Some(1 | 2)) {
            return Err(Error::Unsupported("MSI Center must have Extreme Performance or Balanced saved as its current scenario"));
        }
        let intelligent = match read("User Scenario", "Intelligent")? {
            Some(value @ (0 | 1)) => value,
            _ => {
                return Err(Error::Unsupported(
                    "MSI Intelligent policy must be known and not use Ambient Silent",
                ))
            }
        };
        // The shipping Base Module writes 3 with Support_TDP off and 6 with it on,
        // including both runtime Manual ON/OFF commands (PluginClass.cs:364–378,1968–1976).
        if read("4_Scenario", "Performance")? != Some(3) || read("Manual", "PL1")?.is_some() {
            return Err(Error::Unsupported(
                "MSI's saved policy does not confirm the non-manual-TDP scenario path",
            ));
        }
        let key = format!("{}_Scenario", preset.index());
        let shift = read(&key, "Performance")?
            .and_then(Profile::from_msi_shift_type)
            .filter(|shift| !matches!(shift, Profile::Eco | Profile::Manual))
            .ok_or(Error::Unsupported(
                "the MSI scenario has a missing or unsupported Shift setting",
            ))?;
        let fan = match read(&key, "Fan")? {
            Some(0) => ScenarioFan::Auto(baseline()?),
            Some(2) => ScenarioFan::CoolerBoost,
            _ => {
                return Err(Error::Unsupported(
                    "the MSI scenario must have Auto or Cooler Boost saved",
                ))
            }
        };
        let power = windows_modes(if intelligent == 1 { 5 } else { preset.index() }).ok_or(
            Error::Unsupported("no Windows power modes for this scenario"),
        )?;
        Ok(Self {
            preset,
            shift,
            fan,
            power,
        })
    }

    pub fn execute<B: EcBus + 'static>(&self, hardware: &mut Hardware<B>) -> Result<WriteReport> {
        self.execute_with(hardware, windows_power::preflight, |supply, power| {
            windows_power::set(supply, power, crate::Mode::Apply)
        })
    }

    fn execute_with<B: EcBus + 'static>(
        &self,
        hardware: &mut Hardware<B>,
        mut read_power: impl FnMut(Supply) -> Result<PowerMode>,
        mut write_power: impl FnMut(Supply, PowerMode) -> Result<()>,
    ) -> Result<WriteReport> {
        if hardware.abi() < Abi::V2 {
            return Err(Error::Unsupported(
                "MSI scenario apply needs the modern ACPI WMI interface",
            ));
        }
        let bus = hardware.bus_mut();
        let shift = profile::ShiftState::parse(bus.read_block(Method::GetAp, 0, 6)?[2]);
        let cooling_flags = bus.read_block(Method::GetAp, 1, 3)?[0];
        if !shift.capable || shift.profile.is_none() {
            return Err(Error::Unsupported(
                "firmware does not report a recognized Shift state",
            ));
        }
        if cooling_flags & 0x10 != 0
            || matches!(shift.profile, Some(Profile::Eco | Profile::Manual))
        {
            return Err(Error::Unsupported(
                "live firmware may still be in Silent, Super Battery or Manual",
            ));
        }
        let boost = bus.read_block(Method::GetThermal, 3, 7)?[0];
        let baseline = match &self.fan {
            ScenarioFan::Auto(baseline) => {
                Some((baseline, hardware.prepare_msi_fan_baseline(baseline, 1)?))
            }
            ScenarioFan::CoolerBoost => None,
        };
        let supplies = [(Supply::Ac, self.power.0), (Supply::Battery, self.power.1)];
        for (supply, _) in supplies {
            read_power(supply).map_err(|error| {
                Error::Other(format!(
                    "{} Windows power preflight: {error}",
                    supply.label()
                ))
            })?;
        }

        let applying = hardware.mode().is_apply();
        let check = |stage: &str, result: Result<WriteReport>| match result {
            Ok(report) if !applying || report.verified == Some(true) => Ok(report),
            Ok(report) => Err(Error::Other(format!(
                "{stage}: read-back did not match ({})",
                report.detail
            ))),
            Err(error) => Err(Error::Other(format!("{stage}: {error}"))),
        };
        let mut actions = check(
            "Shift stage; Windows power and fan stages have not run",
            hardware.write_profile(self.shift),
        )?
        .actions;
        let cooling = match baseline {
            Some((baseline, blocks)) => {
                hardware.write_msi_fan_baseline(baseline, blocks, boost & !0x80)
            }
            None => hardware.write_cooler_boost(boost, true),
        };
        actions.extend(
            check(
                "Shift stage completed; cooling stage failed; Windows power stage has not run",
                cooling,
            )?
            .actions,
        );
        if applying {
            for (supply, power) in supplies {
                let earlier_power = match supply {
                    Supply::Ac => "; on-battery stage has not run",
                    Supply::Battery => "; plugged-in preference verified",
                };
                write_power(supply, power).map_err(|error| Error::Other(format!(
                    "Shift and cooling verified; {} Windows power stage failed{earlier_power}; earlier changes may remain: {error}", supply.label(),
                )))?;
            }
        }
        Ok(WriteReport {
            applied: applying,
            actions,
            verified: applying.then_some(true),
            detail: format!(
                "{} preset settings: Shift {}, {}; Windows plugged in: {}, on battery: {}",
                self.preset.label(),
                self.shift.name(),
                match &self.fan {
                    ScenarioFan::Auto(_) => "Auto (MSI saved baseline)",
                    ScenarioFan::CoolerBoost => "Cooler Boost",
                },
                self.power.0.label(),
                self.power.1.label()
            ),
        })
    }
}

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
        read_dword_checked(suffix, name).ok().flatten()
    }

    pub(super) fn read_dword_checked(suffix: &str, name: &str) -> crate::Result<Option<u32>> {
        let path = key(suffix);
        let wide_name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut value = 0u32;
        let mut len = 4u32;
        // SAFETY: path and name are terminated and value is a writable DWORD.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(path.as_ptr()),
                PCWSTR(wide_name.as_ptr()),
                RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut len),
            )
        };
        match result {
            Ok(()) => Ok((len == 4 && value != u32::MAX).then_some(value)),
            Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
            Err(error) => Err(crate::Error::Other(format!(
                "MSI {suffix}\\{name}: {error}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_balanced_applies_shift_then_one_fan_then_windows_preferences() {
        use crate::windows_power::Supply;
        use crate::{
            regs::{ec, Method},
            transport::MockBus,
            Abi, Hardware, Mode,
        };

        let mut bus = MockBus::new(Abi::V3);
        let mut firmware = vec![0; 29];
        firmware[1..7].copy_from_slice(b"TESTEC");
        bus.blocks.insert((Method::GetEc as u8, 0), firmware);
        let mut hardware = Hardware::new(bus, Mode::Apply);
        let baseline = SavedFanBaseline::parse("TESTEC", "11;25;40;60;70;100;0;0;0;0;0;0").unwrap();
        let plan = ScenarioPlan::resolve(
            Preset::Balanced,
            "GF63 Thin 11UCX",
            |key, name| {
                Ok(match (key, name) {
                    ("User Scenario", "Mode" | "Intelligent") => Some(1),
                    ("2_Scenario", "Performance") => Some(2),
                    ("2_Scenario", "Fan") => Some(0),
                    ("4_Scenario", "Performance") => Some(3),
                    _ => None,
                })
            },
            || Ok(baseline),
        )
        .unwrap();
        hardware.set_mode(Mode::DryRun);
        let preview = plan
            .execute_with(
                &mut hardware,
                |_| Ok(PowerMode::Performance),
                |_, _| panic!("dry run wrote Windows power"),
            )
            .unwrap();
        assert!(preview.verified.is_none());
        assert!(hardware.bus_mut().ec_writes().is_empty());
        assert!(hardware.bus_mut().fan_writes().is_empty());
        hardware.bus_mut().log.clear();
        hardware.set_mode(Mode::Apply);
        let mut requested = Vec::new();
        let result = plan
            .execute_with(
                &mut hardware,
                |_| Ok(PowerMode::Performance),
                |supply, mode| {
                    requested.push((supply, mode));
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(
            requested,
            [
                (Supply::Ac, PowerMode::Balanced),
                (Supply::Battery, PowerMode::Efficiency)
            ]
        );
        assert_eq!(
            hardware.bus_mut().ec_writes(),
            [
                (ec::SHIFT_MODE, 0xC1),
                (ec::COOLER_BOOST, 0),
                (ec::FAN_CURVE_ENABLE, 0)
            ]
        );
        assert_eq!(
            hardware
                .bus_mut()
                .fan_writes()
                .iter()
                .map(|(index, _)| *index)
                .collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(result.verified, Some(true));
        let log = &hardware.bus_mut().log;
        let shift_write = log
            .iter()
            .position(|(method, param, _)| {
                *method == Method::SetData as u8 && *param == ec::SHIFT_MODE
            })
            .unwrap();
        let fan_write = log
            .iter()
            .position(|(method, _, _)| *method == Method::SetFan as u8)
            .unwrap();
        assert!(log[..shift_write]
            .iter()
            .any(|(method, param, _)| *method == Method::GetFan as u8 && *param == 1));
        assert!(!log[shift_write..fan_write]
            .iter()
            .any(|(method, _, _)| *method == Method::GetFan as u8));
    }

    #[test]
    fn scenario_preflight_blocks_incomplete_reads_and_reports_partial_windows_failure() {
        use crate::{
            regs::{ec, Method},
            transport::MockBus,
            Abi, Hardware, Mode,
        };

        let plan = ScenarioPlan::resolve(
            Preset::ExtremePerformance,
            "GF63 Thin 11UCX",
            |key, name| {
                Ok(match (key, name) {
                    ("User Scenario", "Mode") => Some(2),
                    ("User Scenario", "Intelligent") | ("1_Scenario", "Performance") => Some(0),
                    ("1_Scenario", "Fan") => Some(2),
                    ("4_Scenario", "Performance") => Some(3),
                    _ => None,
                })
            },
            || panic!("Cooler Boost needs no baseline"),
        )
        .unwrap();
        let mut bus = MockBus::new(Abi::V2);
        bus.blocks.insert((Method::GetAp as u8, 1), vec![0]);
        let mut hardware = Hardware::new(bus, Mode::Apply);
        assert!(plan
            .execute_with(
                &mut hardware,
                |_| panic!("short reply must stop preflight"),
                |_, _| unreachable!()
            )
            .is_err());
        assert!(hardware.bus_mut().ec_writes().is_empty());

        hardware
            .bus_mut()
            .blocks
            .insert((Method::GetAp as u8, 1), vec![0, 0, 0]);
        let err = plan
            .execute_with(
                &mut hardware,
                |supply| {
                    if supply == Supply::Battery {
                        return Err(Error::Unsupported("test setter missing"));
                    }
                    Ok(PowerMode::Balanced)
                },
                |_, _| unreachable!(),
            )
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("On battery Windows power preflight"));
        assert!(hardware.bus_mut().ec_writes().is_empty());

        let err = plan
            .execute_with(
                &mut hardware,
                |_| Ok(PowerMode::Balanced),
                |supply, _| {
                    if supply == Supply::Battery {
                        return Err(Error::Other("test mismatch".into()));
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("Shift and cooling verified; On battery Windows power stage failed"));
        assert_eq!(
            hardware.bus_mut().ec_writes(),
            [(ec::SHIFT_MODE, 0xC4), (ec::COOLER_BOOST, 0x80)]
        );
    }

    #[test]
    fn saved_scenario_requires_positive_non_tdp_policy() {
        for marker in [None, Some(6)] {
            let result =
                ScenarioPlan::resolve(
                    Preset::Balanced,
                    "GF63 Thin 11UCX",
                    |key, name| {
                        Ok(match (key, name) {
                ("User Scenario", "Mode" | "Intelligent") => Some(1),
                ("4_Scenario", "Performance") => marker,
                _ => panic!("a missing or manual TDP marker must stop before reading the preset"),
            })
                    },
                    || unreachable!(),
                );
            assert!(result.err().unwrap().to_string().contains("non-manual-TDP"));
        }
    }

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
