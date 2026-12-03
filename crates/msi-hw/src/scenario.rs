//! Read and apply MSI Center 2.0.76 User Scenario policy from an existing installation.
//! `API_Base_Module.UserScenario.getScenarioDetail`, `setScenario` and `Set_TDP`
//! distinguish registry values from the effective values for some scenarios.

use crate::{
    profile::{self, Profile},
    regs::{ec, Method},
    windows_power::{self, PowerMode, Supply},
    Abi, EcBus, Error, Hardware, Result, WriteReport,
};

const SILENT_FAN_FLAG: u8 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    ExtremePerformance,
    Balanced,
    Silent,
    Customize,
}

impl Preset {
    pub const ALL: [Self; 4] = [
        Self::ExtremePerformance,
        Self::Balanced,
        Self::Silent,
        Self::Customize,
    ];

    pub fn supported_model(product_name: &str) -> bool {
        product_name.eq_ignore_ascii_case("GF63 Thin 11UCX")
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "extreme-performance" => Some(Self::ExtremePerformance),
            "balanced" => Some(Self::Balanced),
            "silent" => Some(Self::Silent),
            "customize" | "user" => Some(Self::Customize),
            _ => None,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::ExtremePerformance => 1,
            Self::Balanced => 2,
            Self::Silent => 3,
            Self::Customize => 5,
        }
    }

    pub fn label(self) -> &'static str {
        NAMES[self.index()]
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
enum ScenarioFan {
    Auto(SavedFanBaseline),
    Advanced(SavedFanBaseline),
    CoolerBoost,
}

/// A checked MSI Center preset from the installed notebook Base Module.
pub struct ScenarioPlan {
    preset: Preset,
    shift: Profile,
    fan: ScenarioFan,
    power: Option<(PowerMode, PowerMode)>,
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
                installed_fan_curves,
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
        curves: impl FnOnce(&str) -> Result<SavedFanBaseline>,
    ) -> Result<Self> {
        if !Preset::supported_model(model) {
            return Err(Error::Unsupported(
                "saved scenario apply is currently implemented for GF63 Thin 11UCX",
            ));
        }
        if !matches!(read("User Scenario", "Mode")?, Some(1 | 2 | 3 | 5)) {
            return Err(Error::Unsupported("MSI Center must have Extreme Performance, Balanced, Silent or User / Customize saved as its current scenario"));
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
            Some(0) => ScenarioFan::Auto(curves("Default_Fan")?),
            Some(1) => ScenarioFan::Advanced(curves("User_Fan")?),
            Some(2) => ScenarioFan::CoolerBoost,
            _ => {
                return Err(Error::Unsupported(
                    "the MSI scenario must have Auto, Advanced or Cooler Boost saved",
                ))
            }
        };
        let power = windows_modes(if intelligent == 1 { 5 } else { preset.index() });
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
        let live = live_state(bus)?;
        let shift = live.shift;
        let cooling_flags = live.fan_mode_raw;
        if !shift.capable || shift.profile.is_none() {
            return Err(Error::Unsupported(
                "firmware does not report a recognized Shift state",
            ));
        }
        if matches!(shift.profile, Some(Profile::Eco | Profile::Manual)) {
            return Err(Error::Unsupported(
                "live firmware may still be in Super Battery or Manual",
            ));
        }
        let boost = bus.read_block(Method::GetThermal, 3, 7)?[0];
        let baseline = match &self.fan {
            ScenarioFan::Auto(baseline) | ScenarioFan::Advanced(baseline) => {
                Some((baseline, hardware.prepare_msi_fan_baseline(baseline, 1)?))
            }
            ScenarioFan::CoolerBoost => None,
        };
        let supplies = self
            .power
            .map(|(ac, dc)| [(Supply::Ac, ac), (Supply::Battery, dc)]);
        for (supply, _) in supplies.into_iter().flatten() {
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
        let silent = self.preset == Preset::Silent;
        let mut actions = Vec::new();
        if (cooling_flags & SILENT_FAN_FLAG != 0) != silent {
            let (_, flag_actions, _) = hardware
                .gated(|bus| {
                    let current = bus.read_block(Method::GetAp, 1, 3)?[0];
                    let desired = with_silent_flag(current, silent);
                    if desired != current {
                        bus.write_ec(ec::FAN_CURVE_ENABLE, desired)?;
                    }
                    Ok(())
                })
                .map_err(|error| {
                    Error::Other(format!("Silent transition before Shift: {error}"))
                })?;
            actions.extend(flag_actions);
            if applying {
                verify_silent(hardware.bus_mut(), silent).map_err(|error| Error::Other(format!(
                    "Silent transition was sent; Shift, cooling and Windows power stages have not run: {error}"
                )))?;
            }
        }
        actions.extend(
            check(
                if applying && !actions.is_empty() {
                    "Silent flag change verified; Shift stage failed; Windows power and fan stages have not run"
                } else {
                    "Shift stage; Windows power and fan stages have not run"
                },
                hardware.write_profile(self.shift),
            )?
            .actions,
        );
        let cooling = match baseline {
            Some((baseline, blocks)) => hardware.write_msi_fan_curves(
                baseline,
                blocks,
                boost & !0x80,
                matches!(&self.fan, ScenarioFan::Advanced(_)),
                (!applying).then_some(silent),
            ),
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
            verify_silent(hardware.bus_mut(), silent).map_err(|error| {
                Error::Other(format!(
                    "Shift and cooling stages ran; Windows power stage has not run: {error}"
                ))
            })?;
            for (supply, power) in supplies.into_iter().flatten() {
                let earlier_power = match supply {
                    Supply::Ac => "; on-battery stage has not run",
                    Supply::Battery => "; plugged-in preference verified",
                };
                write_power(supply, power).map_err(|error| Error::Other(format!(
                    "Shift and cooling verified; {} Windows power stage failed{earlier_power}; earlier changes may remain: {error}", supply.label(),
                )))?;
            }
        }
        let power_detail = self.power.map_or_else(
            || "Windows power preferences unchanged".to_owned(),
            |(ac, dc)| {
                format!(
                    "Windows plugged in: {}, on battery: {}",
                    ac.label(),
                    dc.label()
                )
            },
        );
        Ok(WriteReport {
            applied: applying,
            actions,
            verified: applying.then_some(true),
            detail: format!(
                "{} preset settings: Shift {}, {}; {power_detail}",
                self.preset.label(),
                self.shift.name(),
                match &self.fan {
                    ScenarioFan::Auto(_) => "Auto (MSI saved baseline)",
                    ScenarioFan::Advanced(_) => "Advanced (MSI saved user curve)",
                    ScenarioFan::CoolerBoost => "Cooler Boost",
                }
            ),
        })
    }
}

fn verify_silent(bus: &mut impl EcBus, silent: bool) -> Result<()> {
    let active = bus.read_block(Method::GetAp, 1, 3)?[0] & SILENT_FAN_FLAG != 0;
    if active != silent {
        return Err(Error::Other(
            "Silent firmware flag did not match on read-back".into(),
        ));
    }
    Ok(())
}

pub(crate) fn with_silent_flag(value: u8, silent: bool) -> u8 {
    if silent {
        value | SILENT_FAN_FLAG
    } else {
        value & !SILENT_FAN_FLAG
    }
}

/// Firmware values used to compare scenario transitions without changing them.
/// These fields do not by themselves identify the vendor's selected scenario.
#[derive(Debug, PartialEq, Eq)]
pub struct LiveState {
    pub shift: profile::ShiftState,
    pub keyboard_raw: u8,
    pub fan_mode_raw: u8,
}

pub fn live_state(bus: &mut impl EcBus) -> Result<LiveState> {
    if bus.abi() < Abi::V2 {
        return Err(Error::Unsupported(
            "live MSI scenario diagnostics require modern ACPI WMI",
        ));
    }
    let settings = bus.read_block(Method::GetAp, 0, 6)?;
    let fan_mode_raw = bus.read_block(Method::GetAp, 1, 3)?[0];
    Ok(LiveState {
        shift: profile::ShiftState::parse(settings[2]),
        keyboard_raw: settings[3],
        fan_mode_raw,
    })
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
    installed_fan_curves("Default_Fan")
}

fn installed_fan_curves(registry_value: &str) -> Result<SavedFanBaseline> {
    #[cfg(windows)]
    {
        let version = win::read_fan_string("ECversion")?;
        let values = win::read_fan_string(registry_value)?;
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
    {
        let _ = registry_value;
        Err(crate::Error::NotWindows)
    }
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
    fn live_scenario_reads_vendor_mirrors_without_writing() {
        use crate::transport::MockBus;
        let mut bus = MockBus::new(Abi::V3);
        bus.blocks
            .insert((Method::GetAp as u8, 0), vec![0, 0, 0xC1, 0x82, 0, 0]);
        bus.blocks
            .insert((Method::GetAp as u8, 1), vec![0x90, 0, 0]);
        let live = live_state(&mut bus).unwrap();
        assert_eq!(live.shift.profile, Some(Profile::Green));
        assert_eq!(live.keyboard_raw, 0x82);
        assert_eq!(live.fan_mode_raw, 0x90);
        assert_eq!(
            bus.log
                .iter()
                .map(|(method, param, _)| (*method, *param))
                .collect::<Vec<_>>(),
            [(Method::GetAp as u8, 0), (Method::GetAp as u8, 1)]
        );
    }

    #[test]
    fn silent_sets_only_its_flag_before_shift_and_leaves_windows_power_alone() {
        use crate::{regs::ec, transport::MockBus, Mode};
        let baseline =
            |_: &str| SavedFanBaseline::parse("TESTEC", "11;25;40;60;70;100;0;0;0;0;0;0");
        let saved = |preset| {
            ScenarioPlan::resolve(
                preset,
                "GF63 Thin 11UCX",
                |key, name| {
                    Ok(match (key, name) {
                        ("User Scenario", "Mode")
                        | ("2_Scenario" | "3_Scenario", "Performance") => Some(2),
                        ("User Scenario", "Intelligent") | ("2_Scenario" | "3_Scenario", "Fan") => {
                            Some(0)
                        }
                        ("4_Scenario", "Performance") => Some(3),
                        _ => None,
                    })
                },
                baseline,
            )
            .unwrap()
        };
        let mut bus = MockBus::new(Abi::V3);
        let mut firmware = vec![0; 29];
        firmware[1..7].copy_from_slice(b"TESTEC");
        bus.blocks.insert((Method::GetEc as u8, 0), firmware);
        bus.write_ec(ec::FAN_CURVE_ENABLE, 0x86).unwrap();
        bus.log.clear();
        let mut hardware = Hardware::new(bus, Mode::DryRun);
        let silent = saved(Preset::Silent);
        let run_silent = |hw: &mut Hardware<MockBus>| {
            silent.execute_with(
                hw,
                |_| panic!("Silent preflight queried Windows preferences"),
                |_, _| panic!("Silent changed Windows preferences"),
            )
        };
        let preview = run_silent(&mut hardware).unwrap();
        assert!(preview.verified.is_none());
        assert!(matches!(
            preview.actions.last(),
            Some(crate::gate::Action::WriteEc {
                offset: ec::FAN_CURVE_ENABLE,
                value: 0x16,
                ..
            })
        ));
        assert!(hardware.bus_mut().ec_writes().is_empty());
        hardware.set_mode(Mode::Apply);
        assert_eq!(run_silent(&mut hardware).unwrap().verified, Some(true));
        let writes = hardware.bus_mut().ec_writes();
        assert_eq!(writes[0], (ec::FAN_CURVE_ENABLE, 0x96));
        assert_eq!(writes[1], (ec::SHIFT_MODE, 0xC1));
        assert_eq!(writes.last(), Some(&(ec::FAN_CURVE_ENABLE, 0x16)));

        hardware.bus_mut().log.clear();
        assert_eq!(
            saved(Preset::Balanced)
                .execute_with(&mut hardware, |_| Ok(PowerMode::Balanced), |_, _| Ok(()))
                .unwrap()
                .verified,
            Some(true)
        );
        assert_eq!(
            hardware.bus_mut().ec_writes()[..2],
            [(ec::FAN_CURVE_ENABLE, 0x06), (ec::SHIFT_MODE, 0xC1)]
        );
    }

    #[test]
    fn customize_uses_the_msi_user_curve_and_silent_honors_smart_auto_power() {
        use crate::{transport::MockBus, Mode};
        let resolve = |preset| {
            ScenarioPlan::resolve(
                preset,
                "GF63 Thin 11UCX",
                |key, name| {
                    Ok(match (key, name) {
                        ("User Scenario", "Mode" | "Intelligent") => Some(1),
                        ("4_Scenario", "Performance") => Some(3),
                        ("5_Scenario", "Performance" | "Fan") => Some(1),
                        ("3_Scenario", "Performance" | "Fan") => Some(2),
                        _ => None,
                    })
                },
                |source| {
                    assert_eq!(source, "User_Fan");
                    SavedFanBaseline::parse("TESTEC", "11;25;40;60;70;100;0;0;0;0;0;0")
                },
            )
            .unwrap()
        };
        let mut bus = MockBus::new(Abi::V3);
        let mut firmware = vec![0; 29];
        firmware[1..7].copy_from_slice(b"TESTEC");
        bus.blocks.insert((Method::GetEc as u8, 0), firmware);
        bus.write_ec(ec::COOLER_BOOST, 0x85).unwrap();
        bus.log.clear();
        let mut hardware = Hardware::new(bus, Mode::Apply);
        for preset in [Preset::Customize, Preset::Silent] {
            let mut power = Vec::new();
            resolve(preset)
                .execute_with(
                    &mut hardware,
                    |_| Ok(PowerMode::Performance),
                    |supply, mode| {
                        power.push((supply, mode));
                        Ok(())
                    },
                )
                .unwrap();
            assert_eq!(
                power,
                [
                    (Supply::Ac, PowerMode::Balanced),
                    (Supply::Battery, PowerMode::Efficiency)
                ]
            );
            if preset == Preset::Customize {
                assert_eq!(
                    hardware.bus_mut().ec_writes(),
                    [
                        (ec::SHIFT_MODE, 0xC0),
                        (ec::FAN_CURVE_ENABLE, 0x80),
                        (ec::COOLER_BOOST, 0x05)
                    ]
                );
                assert_eq!(
                    &hardware.bus_mut().fan_writes()[0].1[1..7],
                    &[11, 25, 40, 60, 70, 100]
                );
            }
        }
    }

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
            |_| Ok(baseline),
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
            |_| panic!("Cooler Boost needs no baseline"),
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
                    |_| unreachable!(),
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
