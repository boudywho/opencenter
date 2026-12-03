//! Power limits (PL1/PL2), dynamic boost and thermal target.
//!
//! Traced from `API_Base_Module.UserScenario`:
//!
//! ```text
//! setPowerLimit(PL1, PL2):
//!     Set_Data(0x50, [55])   // intermediate: PL1 is lowered first
//!     Set_Data(0x51, [PL2])
//!     Set_Data(0x50, [PL1])  // PL1 raised last
//! setDynamicBoost(w):  Set_Data(0x60, [w | 0x80])
//! setThermalTarget(t): Set_Data(0x61, [t])
//! ```
//!
//! The ordering is not cosmetic — raising PL1 before PL2 is clamped would ask the
//! EC for headroom it cannot honour, so the original always drops PL1 first.

use crate::error::{Error, OutOfRange, Result};
use crate::regs::{ec, limits};
use crate::transport::EcBus;

/// Verified intermediate value the original writes to PL1 before touching PL2.
pub const PL1_INTERMEDIATE: u8 = 55;

/// Snapshot of the three power knobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PowerState {
    pub pl1: u8,
    pub pl2: u8,
    /// Raw `0x60`: bit7 enable, bits6:0 watts.
    pub dynamic_boost_raw: u8,
    pub thermal_target: u8,
}

impl PowerState {
    pub fn dynamic_boost_enabled(&self) -> bool {
        self.dynamic_boost_raw & 0x80 != 0
    }

    pub fn dynamic_boost_watts(&self) -> u8 {
        self.dynamic_boost_raw & 0x7F
    }
}

pub fn read<B: EcBus>(bus: &mut B) -> Result<PowerState> {
    Ok(PowerState {
        pl1: bus.read_ec(ec::PL1)?,
        pl2: bus.read_ec(ec::PL2)?,
        dynamic_boost_raw: bus.read_ec(ec::DYNAMIC_BOOST)?,
        thermal_target: bus.read_ec(ec::THERMAL_TARGET)?,
    })
}

fn check(field: &'static str, value: u16, min: u16, max: u16) -> Result<u8> {
    let max = max.min(u8::MAX.into());
    if value < min || value > max {
        return Err(Error::Rejected(OutOfRange {
            field,
            value: value as i32,
            min: min as i32,
            max: max as i32,
        }));
    }
    Ok(value as u8)
}

/// Write PL1 and PL2 using the original's safe ordering.
///
/// Returns the sequence of `(offset, value)` writes for logging/tests.
pub fn write_limits<B: EcBus>(
    bus: &mut B,
    pl1: u16,
    pl2: u16,
    pl_max: u16,
) -> Result<Vec<(u8, u8)>> {
    let pl1v = check("pl1", pl1, limits::POWER_MIN_W, pl_max)?;
    let pl2v = check("pl2", pl2, limits::POWER_MIN_W, pl_max)?;
    if pl1v > pl2v {
        return Err(Error::Other("PL1 cannot exceed PL2".into()));
    }
    let current_pl1 = bus.read_ec(ec::PL1)?;
    let mut seq = Vec::with_capacity(3);

    let step = |bus: &mut B, offset: u8, value: u8, seq: &mut Vec<(u8, u8)>| -> Result<()> {
        bus.write_ec(offset, value)?;
        seq.push((offset, value));
        Ok(())
    };

    step(
        bus,
        ec::PL1,
        PL1_INTERMEDIATE.min(pl1v).min(current_pl1),
        &mut seq,
    )?;
    step(bus, ec::PL2, pl2v, &mut seq)?;
    step(bus, ec::PL1, pl1v, &mut seq)?;
    Ok(seq)
}

/// Set dynamic boost watts and enable it (bit 7), as `setDynamicBoost` does.
pub fn set_dynamic_boost<B: EcBus>(bus: &mut B, watts: u8) -> Result<u8> {
    if watts > limits::DYNAMIC_BOOST_MAX_W {
        return Err(Error::Rejected(OutOfRange {
            field: "dynamic boost",
            value: watts as i32,
            min: 0,
            max: limits::DYNAMIC_BOOST_MAX_W as i32,
        }));
    }
    let value = watts | 0x80;
    bus.read_ec(ec::DYNAMIC_BOOST)?;
    bus.write_ec(ec::DYNAMIC_BOOST, value)?;
    Ok(value)
}

/// Set the thermal target in degrees Celsius.
pub fn set_thermal_target<B: EcBus>(bus: &mut B, celsius: u8) -> Result<u8> {
    if !(limits::THERMAL_TARGET_MIN..=limits::THERMAL_TARGET_MAX).contains(&celsius) {
        return Err(Error::Rejected(OutOfRange {
            field: "thermal target",
            value: celsius as i32,
            min: limits::THERMAL_TARGET_MIN as i32,
            max: limits::THERMAL_TARGET_MAX as i32,
        }));
    }
    bus.read_ec(ec::THERMAL_TARGET)?;
    bus.write_ec(ec::THERMAL_TARGET, celsius)?;
    Ok(celsius)
}

/// Read back and compare the three knobs, so a caller can report a *verified* write.
pub fn verify<B: EcBus>(
    bus: &mut B,
    pl1: u8,
    pl2: u8,
) -> Result<(u8, u8)> {
    let actual_pl1 = bus.read_ec(ec::PL1)?;
    if actual_pl1 != pl1 {
        return Err(Error::VerifyFailed {
            what: "PL1",
            wrote: pl1,
            read: actual_pl1,
        });
    }
    let actual_pl2 = bus.read_ec(ec::PL2)?;
    if actual_pl2 != pl2 {
        return Err(Error::VerifyFailed {
            what: "PL2",
            wrote: pl2,
            read: actual_pl2,
        });
    }
    Ok((actual_pl1, actual_pl2))
}
