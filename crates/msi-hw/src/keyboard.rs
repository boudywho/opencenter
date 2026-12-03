//! Keyboard / chassis backlight at the EC level.
//!
//! Traced from `UserScenario.setScenario` and `C_GeneralSettings`:
//!
//! ```text
//! EC 0xD3  bit 7   = backlight on/off
//!          bits 6:0 = level
//! read : Get_AP(0, 6)[3]      (falls back to Get_Data(0xD3))
//! write: Set_Data(0xD3, [(on << 7) | level])
//! ```
//!
//! Per-key / Mystic Light effects are **not** implemented: those go through
//! `MSILedDll_MyDevice.dll` and `MsiGKbApi_x64.dll` HID reports whose protocol was
//! not resolved statically (spec §9).

use crate::error::{Error, OutOfRange, Result};
use crate::regs::{ec, limits, Method};
use crate::transport::EcBus;

/// Decoded `EC 0xD3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Backlight {
    pub raw: u8,
    pub level: u8,
    pub enabled: bool,
}

impl Backlight {
    pub fn parse(raw: u8) -> Backlight {
        Backlight {
            raw,
            level: raw & 0x7F,
            enabled: raw & 0x80 != 0,
        }
    }
}

pub fn read<B: EcBus>(bus: &mut B) -> Result<Backlight> {
    if let Ok(block) = bus.read_block(Method::GetAp, 0, 6) {
        if let Some(&raw) = block.get(3) {
            return Ok(Backlight::parse(raw));
        }
    }
    Ok(Backlight::parse(bus.read_ec(ec::KEYBOARD_BACKLIGHT)?))
}

pub fn encode(level: u8, enabled: bool) -> u8 {
    (if enabled { 0x80 } else { 0 }) | (level & 0x7F)
}

pub fn write<B: EcBus>(bus: &mut B, level: u8, enabled: bool) -> Result<u8> {
    if level > limits::BACKLIGHT_LEVEL_MAX {
        return Err(Error::Rejected(OutOfRange {
            field: "backlight level",
            value: level as i32,
            min: 0,
            max: limits::BACKLIGHT_LEVEL_MAX as i32,
        }));
    }
    let value = encode(level, enabled);
    read(bus)?;
    bus.write_ec(ec::KEYBOARD_BACKLIGHT, value)?;
    Ok(value)
}

pub fn verify<B: EcBus>(bus: &mut B, level: u8, enabled: bool) -> Result<u8> {
    let state = read(bus)?;
    let expected = encode(level, enabled);
    if state.raw != expected {
        return Err(Error::VerifyFailed {
            what: "keyboard backlight",
            wrote: expected,
            read: state.raw,
        });
    }
    Ok(state.raw)
}
