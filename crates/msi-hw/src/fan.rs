//! Fan control: Cooler Boost, fan curves, fan blocks.
//!
//! Traced from `API_Base_Module.UserScenario`:
//!
//! ```text
//! Cooler Boost  read : Get_Thermal(param 3, 7 bytes)[0]   (EC 0x98 mirror)
//!               write: Set_Data(0x98, [byte with bit7])
//! Curve         read : Get_Fan(idx, 8)  ; idx 1 = CPU, 2 = GPU, 3 = third fan
//!               write: Get_Fan(idx) -> Data[1..=6] = points -> Set_Fan(idx, Data)
//!                      then Set_Data(0xD4, EC0xD4 | 0x80)   (enable custom curve)
//! Auto curve         : Set_Data(0xD4, EC0xD4 & 0x7F)          (Auto_Fan)
//! ```

use crate::error::{Error, Result};
use crate::regs::{ec, limits, Method};
use crate::transport::EcBus;

/// One fan's 8-byte block as returned by `Get_Fan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FanBlock {
    pub raw: [u8; 8],
    pub index: u8,
}

impl FanBlock {
    pub fn from_bytes(index: u8, raw: [u8; 8]) -> FanBlock {
        FanBlock { raw, index }
    }

    /// The six curve points at bytes 1..=6 (verified write path).
    pub fn points(&self) -> [u8; limits::FAN_CURVE_POINTS] {
        let mut p = [0u8; limits::FAN_CURVE_POINTS];
        p.copy_from_slice(&self.raw[1..7]);
        p
    }

    /// Bytes the original preserves untouched (0 and 7) — reported but not interpreted.
    pub fn opaque(&self) -> (u8, u8) {
        (self.raw[0], self.raw[7])
    }

    pub fn with_points(&self, points: &[u8; limits::FAN_CURVE_POINTS]) -> [u8; 8] {
        let mut raw = self.raw;
        raw[1..7].copy_from_slice(points);
        raw
    }
}

/// Cooler Boost state read from `EC 0x98` bit 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CoolerBoost {
    pub enabled: bool,
    pub raw: u8,
}

/// Read `EC 0x98` through the same block the original uses (`Get_Thermal(3)[0]`),
/// falling back to a direct byte read.
pub fn read_cooler_boost<B: EcBus>(bus: &mut B) -> Result<CoolerBoost> {
    let raw = match bus.read_block(Method::GetThermal, 3, 7) {
        Ok(block) if !block.is_empty() => block[0],
        _ => bus.read_ec(ec::COOLER_BOOST)?,
    };
    Ok(CoolerBoost {
        enabled: raw & 0x80 != 0,
        raw,
    })
}

/// Read-modify-write `EC 0x98` bit 7, preserving bits 6:0 exactly.
pub fn set_cooler_boost<B: EcBus>(bus: &mut B, on: bool) -> Result<u8> {
    let current = read_cooler_boost(bus)?.raw;
    let value = cooler_boost_byte(current, on);
    bus.write_ec(ec::COOLER_BOOST, value)?;
    Ok(value)
}

pub(crate) fn cooler_boost_byte(current: u8, on: bool) -> u8 {
    (current & 0x7F) | (u8::from(on) << 7)
}

/// Read one fan block.
pub fn read_fan<B: EcBus>(bus: &mut B, index: u8) -> Result<FanBlock> {
    if index > 3 {
        return Err(Error::Rejected(crate::error::OutOfRange {
            field: "fan index",
            value: index as i32,
            min: 0,
            max: 3,
        }));
    }
    let block = bus.read_block(Method::GetFan, index, 8)?;
    let mut raw = [0u8; 8];
    let n = block.len().min(8);
    raw[..n].copy_from_slice(&block[..n]);
    Ok(FanBlock::from_bytes(index, raw))
}

/// `true` when the EC currently runs the user curve (`Get_AP(1)[0]` bit 7).
pub fn custom_curve_active<B: EcBus>(bus: &mut B) -> Result<bool> {
    if bus.abi() == crate::Abi::Legacy {
        return Ok(bus.read_ec(ec::FAN_CURVE_ENABLE)? & 0x80 != 0);
    }
    let block = bus.read_block(Method::GetAp, 1, 3)?;
    Ok(block.first().map(|b| b & 0x80 != 0).unwrap_or(false))
}

/// Write a full fan curve for one fan and activate the custom curve.
///
/// Points are duty percentages in `0..=100`; the sequence matches `Adv_Fan`:
/// read the block, replace bytes 1..=6, `Set_Fan`, then set `0xD4` bit 7.
pub fn write_curve<B: EcBus>(
    bus: &mut B,
    index: u8,
    points: &[u8; limits::FAN_CURVE_POINTS],
) -> Result<Vec<u8>> {
    if !(1..=2).contains(&index) {
        return Err(Error::Rejected(crate::error::OutOfRange {
            field: "writable fan curve index",
            value: index.into(),
            min: 1,
            max: 2,
        }));
    }
    for p in points {
        if *p > limits::FAN_DUTY_MAX {
            return Err(Error::Rejected(crate::error::OutOfRange {
                field: "fan curve point",
                value: *p as i32,
                min: 0,
                max: limits::FAN_DUTY_MAX as i32,
            }));
        }
    }
    let current = read_fan(bus, index)?;
    let ec_own = bus.read_ec(ec::FAN_CURVE_ENABLE)?;
    let block = current.with_points(points);
    bus.call(Method::SetFan, index, &block)?;
    let enable = ec_own | 0x80;
    bus.write_ec(ec::FAN_CURVE_ENABLE, enable)?;
    Ok(vec![index, block[0], block[1], block[2], block[3], block[4], block[5], block[6], block[7], enable])
}

/// Return the EC to its own fan curve (`Auto_Fan`).
pub fn restore_auto_curve<B: EcBus>(bus: &mut B) -> Result<u8> {
    let current = bus.read_ec(ec::FAN_CURVE_ENABLE)?;
    let value = current & 0x7F;
    bus.write_ec(ec::FAN_CURVE_ENABLE, value)?;
    Ok(value)
}

/// Fan counts per model, parsed from the shipped `Fan.txt`.
#[derive(Debug, Clone, Default)]
pub struct FanTable {
    entries: Vec<(String, u8)>,
}

impl FanTable {
    /// Parse the `"<model>:<count>"` lines shipped next to `MSIAPService.exe`.
    pub fn parse(text: &str) -> FanTable {
        let mut entries = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((name, count)) = line.rsplit_once(':') {
                if let Ok(n) = count.trim().parse::<u8>() {
                    if (1..=4).contains(&n) {
                        entries.push((name.trim().to_string(), n));
                    }
                }
            }
        }
        FanTable { entries }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Exact marketing-name match first, then a case-insensitive match.
    pub fn fan_count(&self, model: &str) -> Option<u8> {
        if let Some((_, n)) = self.entries.iter().find(|(m, _)| m == model) {
            return Some(*n);
        }
        let lower = model.to_ascii_lowercase();
        self.entries
            .iter()
            .find(|(m, _)| m.to_ascii_lowercase() == lower)
            .map(|(_, n)| *n)
    }
}
