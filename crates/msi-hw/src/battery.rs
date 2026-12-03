//! Battery charge ceiling and status.
//!
//! Traced from `MSI Battery Calibration` (`MainWindow.ReadEC_BatteryModeRegister`):
//!
//! ```text
//! EC 0xD7  bits 6:0 = charge ceiling in percent (0x64 = 100, 0x50 = 80, 0x3C = 60)
//!          bit  7   = limit enabled
//! read : Get_Data(0xD7, 1)
//! write: Set_Data(0xD7, [(enable << 7) | pct])
//! ```
//!
//! Battery percentage and runtime come from `GetSystemPowerStatus`; the vendor
//! calibration tool reads rates and capacities from Windows battery WMI classes.

use crate::error::{Error, OutOfRange, Result};
use crate::regs::{ec, limits};
use crate::transport::EcBus;

/// Decoded `EC 0xD7`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChargeLimit {
    pub raw: u8,
    /// Ceiling in percent (0..=100).
    pub percent: u8,
    pub enabled: bool,
}

impl ChargeLimit {
    pub fn parse(raw: u8) -> ChargeLimit {
        ChargeLimit {
            raw,
            percent: raw & 0x7F,
            enabled: raw & 0x80 != 0,
        }
    }
}

/// Battery modes in MSI Battery Calibration's `WriteECBatteryMode_WMIACPI_2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargePreset {
    Mobility,
    Balanced,
    Battery,
}

impl ChargePreset {
    pub const ALL: [Self; 3] = [Self::Mobility, Self::Balanced, Self::Battery];

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "mobility" => Some(Self::Mobility),
            "balanced" => Some(Self::Balanced),
            "battery" => Some(Self::Battery),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mobility => "Best for Mobility",
            Self::Balanced => "Balanced",
            Self::Battery => "Best for Battery",
        }
    }

    pub fn percent(self) -> u8 {
        match self {
            Self::Mobility => 100,
            Self::Balanced => 80,
            Self::Battery => 60,
        }
    }
}

pub fn read<B: EcBus>(bus: &mut B) -> Result<ChargeLimit> {
    Ok(ChargeLimit::parse(bus.read_ec(ec::CHARGE_LIMIT)?))
}

/// Encode the register value for a ceiling.
pub fn encode(percent: u8, enabled: bool) -> u8 {
    (if enabled { 0x80 } else { 0 }) | (percent & 0x7F)
}

/// Set the charge ceiling. `100` with `enabled = false` restores full charging.
pub fn write<B: EcBus>(bus: &mut B, percent: u8, enabled: bool) -> Result<u8> {
    write_ceiling(bus, percent, Some(enabled))
}

pub(crate) fn write_ceiling<B: EcBus>(bus: &mut B, percent: u8, enabled: Option<bool>) -> Result<u8> {
    if !(limits::CHARGE_LIMIT_MIN..=limits::CHARGE_LIMIT_MAX).contains(&percent) {
        return Err(Error::Rejected(OutOfRange {
            field: "charge ceiling",
            value: percent as i32,
            min: limits::CHARGE_LIMIT_MIN as i32,
            max: limits::CHARGE_LIMIT_MAX as i32,
        }));
    }
    let current = read(bus)?;
    let value = encode(percent, enabled.unwrap_or(current.enabled));
    bus.write_ec(ec::CHARGE_LIMIT, value)?;
    Ok(value)
}

/// Read back and compare.
pub fn verify<B: EcBus>(bus: &mut B, percent: u8, enabled: bool) -> Result<u8> {
    let state = read(bus)?;
    let expected = encode(percent, enabled);
    if state.raw != expected {
        return Err(Error::VerifyFailed {
            what: "charge limit",
            wrote: expected,
            read: state.raw,
        });
    }
    Ok(state.raw)
}

/// Standard-API battery summary (no EC access).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus {
    pub percent: u8,
    pub ac_online: bool,
    pub charging: bool,
    pub remaining_seconds: Option<u32>,
}

/// Read the OS battery state. On non-Windows hosts this returns `None`.
#[allow(unsafe_code)]
pub fn os_status() -> Option<BatteryStatus> {
    #[cfg(windows)]
    {
        use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut st = SYSTEM_POWER_STATUS::default();
        // SAFETY: `st` is a valid, correctly sized output structure.
        unsafe { GetSystemPowerStatus(&mut st) }.ok()?;
        decode_os_status(st.BatteryLifePercent, st.ACLineStatus, st.BatteryFlag, st.BatteryLifeTime)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

// https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-system_power_status
#[cfg(any(windows, test))]
fn decode_os_status(percent: u8, ac: u8, flags: u8, lifetime: u32) -> Option<BatteryStatus> {
    if percent > 100 || ac > 1 || flags & 0x80 != 0 {
        return None;
    }
    Some(BatteryStatus {
        percent,
        ac_online: ac == 1,
        charging: flags & 0x08 != 0,
        remaining_seconds: (ac == 0 && lifetime != u32::MAX).then_some(lifetime),
    })
}

/// One active battery's readings, as supplied by the Windows battery provider.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PackReadings {
    pub remaining_capacity: Option<u32>,
    pub full_charged_capacity: Option<u32>,
    pub charge_rate: Option<u32>,
    pub discharge_rate: Option<u32>,
    pub relative_units: Option<bool>,
}

impl PackReadings {
    pub fn fields(&self) -> [(&'static str, Option<u32>, &'static str); 4] {
        let (capacity, rate) = match self.relative_units {
            Some(false) => ("mWh", "mW"),
            Some(true) => ("relative units", "relative units/h"),
            None => ("(unit unknown)", "(unit unknown)"),
        };
        [
            ("Remaining capacity", self.remaining_capacity, capacity),
            ("Full charge capacity", self.full_charged_capacity, capacity),
            ("Charge rate", self.charge_rate, rate),
            ("Discharge rate", self.discharge_rate, rate),
        ]
    }
}

/// Read the same Windows WMI classes as `MSIBatteryCalibration.PowerInfo`.
/// This query is independent of the MSI firmware transport and accepts no inputs.
pub fn pack_readings() -> Result<Vec<PackReadings>> {
    #[cfg(windows)]
    {
        use crate::diag::WmiStep::InstanceQuery;
        use crate::wmi::{string_property, uint32_property, Session};
        use std::collections::BTreeMap;
        use windows::Win32::System::Power::BATTERY_CAPACITY_RELATIVE;
        use windows::Win32::System::Wmi::IWbemClassObject;

        fn pack_id(row: &IWbemClassObject) -> Option<(String, u32)> {
            Some((string_property(row, "InstanceName")?, uint32_property(row, "Tag")?))
        }

        let session = Session::open(crate::regs::WMI_NAMESPACE)?;
        let mut packs = BTreeMap::new();
        let rows = session.for_each_complete(
            "SELECT InstanceName, Tag, RemainingCapacity, ChargeRate, DischargeRate FROM BatteryStatus WHERE Active = TRUE",
            InstanceQuery, 1000, 32, &mut |row| {
                let Some(id) = pack_id(row) else { return true };
                packs.insert(id, PackReadings {
                    remaining_capacity: uint32_property(row, "RemainingCapacity").filter(|v| valid_capacity(*v)),
                    charge_rate: uint32_property(row, "ChargeRate").filter(|v| valid_rate(*v)),
                    discharge_rate: uint32_property(row, "DischargeRate").filter(|v| valid_rate(*v)),
                    ..PackReadings::default()
                });
                true
            },
        )?;
        if rows > packs.len() {
            return Err(Error::Wmi("Windows returned battery rows without distinct instance names and tags".into()));
        }
        if !packs.is_empty() {
            // Some providers supply live status but do not expose this optional class.
            let _ = session.for_each_complete(
                "SELECT InstanceName, Tag, FullChargedCapacity FROM BatteryFullChargedCapacity WHERE Active = TRUE",
                InstanceQuery, 1000, 32, &mut |row| {
                    if let Some(pack) = pack_id(row).and_then(|id| packs.get_mut(&id)) {
                        pack.full_charged_capacity = uint32_property(row, "FullChargedCapacity")
                            .filter(|v| *v != 0 && valid_capacity(*v));
                    }
                    true
                },
            );
            let _ = session.for_each_complete(
                "SELECT InstanceName, Tag, Capabilities FROM BatteryStaticData WHERE Active = TRUE",
                InstanceQuery, 1000, 32, &mut |row| {
                    if let Some(pack) = pack_id(row).and_then(|id| packs.get_mut(&id)) {
                        pack.relative_units = uint32_property(row, "Capabilities")
                            .map(|bits| bits & BATTERY_CAPACITY_RELATIVE != 0);
                    }
                    true
                },
            );
        }
        Ok(packs.into_values().collect())
    }
    #[cfg(not(windows))]
    Err(Error::Unsupported("battery readings require Windows"))
}

#[cfg(any(windows, test))]
fn valid_capacity(value: u32) -> bool {
    value != u32::MAX
}

#[cfg(any(windows, test))]
fn valid_rate(value: u32) -> bool {
    // The WMI properties split charging and discharging into non-negative rates.
    // BATTERY_UNKNOWN_RATE is 0x80000000; some firmware reports 0xFFFFFFFF.
    value <= i32::MAX as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_windows_power_status_is_not_false_or_255_percent() {
        assert!(decode_os_status(255, 0, 0, 0).is_none());
        assert!(decode_os_status(50, 255, 0, 0).is_none());
        assert!(decode_os_status(50, 0, 255, 0).is_none());
        assert!(decode_os_status(0, 0, 128, 0).is_none());
        assert_eq!(decode_os_status(50, 0, 0, 900).unwrap().remaining_seconds, Some(900));
        assert_eq!(decode_os_status(50, 0, 0, u32::MAX).unwrap().remaining_seconds, None);
        let charging = decode_os_status(50, 1, 8, 900).unwrap();
        assert!(charging.charging);
        assert_eq!(charging.remaining_seconds, None);
    }

    #[test]
    fn windows_battery_readings_keep_zero_and_values_above_i16() {
        assert!(valid_capacity(0));
        assert!(valid_capacity(53_000));
        assert!(!valid_capacity(u32::MAX));
        assert!(valid_rate(0));
        assert!(valid_rate(40_000));
        assert!(!valid_rate(0x8000_0000));
        assert!(!valid_rate(u32::MAX));
    }

    #[test]
    fn battery_readings_only_claim_physical_units_when_confirmed() {
        let mut pack = PackReadings::default();
        assert_eq!(pack.fields()[0].2, "(unit unknown)");
        pack.relative_units = Some(true);
        assert_eq!(pack.fields()[2].2, "relative units/h");
        pack.relative_units = Some(false);
        assert_eq!(pack.fields()[0].2, "mWh");
        assert_eq!(pack.fields()[2].2, "mW");
    }
}
