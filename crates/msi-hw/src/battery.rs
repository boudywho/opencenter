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
//! Battery percentage, AC state and charge rate themselves are standard Windows
//! values (`GetSystemPowerStatus`), not EC data.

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

pub fn read<B: EcBus>(bus: &mut B) -> Result<ChargeLimit> {
    Ok(ChargeLimit::parse(bus.read_ec(ec::CHARGE_LIMIT)?))
}

/// Encode the register value for a ceiling.
pub fn encode(percent: u8, enabled: bool) -> u8 {
    (if enabled { 0x80 } else { 0 }) | (percent & 0x7F)
}

/// Set the charge ceiling. `100` with `enabled = false` restores full charging.
pub fn write<B: EcBus>(bus: &mut B, percent: u8, enabled: bool) -> Result<u8> {
    if !(limits::CHARGE_LIMIT_MIN..=limits::CHARGE_LIMIT_MAX).contains(&percent) {
        return Err(Error::Rejected(OutOfRange {
            field: "charge ceiling",
            value: percent as i32,
            min: limits::CHARGE_LIMIT_MIN as i32,
            max: limits::CHARGE_LIMIT_MAX as i32,
        }));
    }
    let value = encode(percent, enabled);
    read(bus)?;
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
}

/// Read the OS battery state. On non-Windows hosts this returns `None`.
#[allow(unsafe_code)]
pub fn os_status() -> Option<BatteryStatus> {
    #[cfg(windows)]
    {
        use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut st = SYSTEM_POWER_STATUS::default();
        // SAFETY: `st` is a valid, correctly sized output structure.
        if unsafe { GetSystemPowerStatus(&mut st) }.is_ok() {
            return Some(BatteryStatus {
                percent: st.BatteryLifePercent,
                ac_online: st.ACLineStatus == 1,
                charging: st.BatteryFlag & 0x08 != 0,
            });
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}
