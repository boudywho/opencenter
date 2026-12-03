//! Fan self-test state (EC `0x5B`), read-only.
//!
//! Evidence:
//!
//! * `C_GeneralSettings.cs:257-272` — `FanSupport` reads `Get_Data(91)` on modern
//!   WMI only; bit7 = supported, bit6 = single fan.
//! * `C_GeneralSettings.cs:1008-1017` — `StartFanCheck` *writes* bit5 back with
//!   `Set_Data(91, …)`; that bit is a start request, not "busy".
//! * `C_GeneralSettings.cs:1019-1079` — `FanResoult`: bit4 = check in progress;
//!   when clear, bit0..1 = CPU result and bit2..3 = GPU result.
//! * `FanTest/FanSmartTest.cs:14-110` — same bit layout and result table.
//!
//! Starting a check is deliberately not implemented here: this module performs
//! exactly one `Get_Data(0x5B)` and no writes.

use crate::error::Result;
use crate::regs::ec;
use crate::transport::EcBus;
use crate::Abi;

/// One fan's dust/clog check result, decoded from its two-bit field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanStatus {
    /// Both bits clear — vendor text "不做事" (nothing to do).
    NoAction,
    /// Low bit only — "OK".
    Ok,
    /// High bit only — "請撥空至維修站清灰" (clean when convenient).
    CleanSoon,
    /// Both bits — "請盡速至維修站清灰" (clean urgently).
    CleanUrgent,
}

impl FanStatus {
    fn from_bits(bits: u8) -> FanStatus {
        match bits & 0b11 {
            0b01 => FanStatus::Ok,
            0b10 => FanStatus::CleanSoon,
            0b11 => FanStatus::CleanUrgent,
            _ => FanStatus::NoAction,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FanStatus::NoAction => "no action",
            FanStatus::Ok => "OK",
            FanStatus::CleanSoon => "clean soon",
            FanStatus::CleanUrgent => "clean urgently",
        }
    }
}

/// A completed or in-progress fan check, as reported by `EC 0x5B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FanCheck {
    /// Raw `EC 0x5B` byte.
    pub raw: u8,
    /// bit6: one-fan chassis, so the GPU result is not meaningful.
    pub single_fan: bool,
    /// bit4: the EC is still running the check; the result fields are `None`.
    pub running: bool,
    /// bit5: a start was requested by `StartFanCheck`. Independent of `running`.
    pub start_requested: bool,
    /// bit0..1 CPU result, once the check is complete.
    pub cpu: Option<FanStatus>,
    /// bit2..3 GPU result, once complete; always `None` on a single-fan model.
    pub gpu: Option<FanStatus>,
}

/// Read the current fan-check state. `None` when unsupported (legacy ABI or
/// bit7 clear); a check in progress is `Some` with [`FanCheck::running`] set.
pub fn read(bus: &mut impl EcBus) -> Result<Option<FanCheck>> {
    if bus.abi() < Abi::V2 {
        return Ok(None);
    }
    let raw = bus.read_ec(ec::FAN_CHECK)?;
    if raw & 0x80 == 0 {
        return Ok(None);
    }
    let single_fan = raw & 0x40 != 0;
    let running = raw & 0x10 != 0;
    let (cpu, gpu) = if running {
        (None, None)
    } else {
        (
            Some(FanStatus::from_bits(raw)),
            (!single_fan).then(|| FanStatus::from_bits(raw >> 2)),
        )
    };
    Ok(Some(FanCheck {
        raw,
        single_fan,
        running,
        start_requested: raw & 0x20 != 0,
        cpu,
        gpu,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regs::Method;
    use crate::transport::MockBus;

    fn bus(raw: u8) -> MockBus {
        let mut bus = MockBus::new(Abi::V2);
        bus.ec.insert(ec::FAN_CHECK, raw);
        bus
    }

    #[test]
    fn unsupported_on_legacy_or_without_bit7() {
        let mut legacy = bus(0xFF);
        legacy.abi = Abi::Legacy;
        assert_eq!(read(&mut legacy).unwrap(), None);
        assert!(legacy.log.is_empty());

        assert_eq!(read(&mut bus(0x7F)).unwrap(), None);
    }

    #[test]
    fn busy_reports_no_stale_results() {
        // Start requested, running, and every result bit set.
        let check = read(&mut bus(0x80 | 0x20 | 0x10 | 0x0F)).unwrap().unwrap();
        assert!(check.running);
        assert!(check.start_requested);
        assert_eq!(check.cpu, None);
        assert_eq!(check.gpu, None);
    }

    #[test]
    fn single_fan_suppresses_the_gpu_result() {
        let check = read(&mut bus(0x80 | 0x40 | 0b11)).unwrap().unwrap();
        assert!(check.single_fan);
        assert_eq!(check.cpu, Some(FanStatus::CleanUrgent));
        assert_eq!(check.gpu, None);
    }

    #[test]
    fn decodes_all_four_result_codes_for_both_fans() {
        let cases = [
            (0b00, FanStatus::NoAction),
            (0b01, FanStatus::Ok),
            (0b10, FanStatus::CleanSoon),
            (0b11, FanStatus::CleanUrgent),
        ];
        for (bits, want) in cases {
            let check = read(&mut bus(0x80 | bits | (bits << 2))).unwrap().unwrap();
            assert_eq!(check.cpu, Some(want));
            assert_eq!(check.gpu, Some(want));
        }
    }

    #[test]
    fn start_request_is_independent_of_running() {
        let check = read(&mut bus(0x80 | 0x20)).unwrap().unwrap();
        assert!(check.start_requested);
        assert!(!check.running);
    }

    #[test]
    fn read_performs_one_get_data_and_no_writes() {
        let mut bus = bus(0x80);
        let _ = read(&mut bus).unwrap();
        assert!(bus.ec_writes().is_empty());
        assert!(bus.fan_writes().is_empty());
        assert_eq!(
            bus.log,
            vec![(Method::GetData as u8, ec::FAN_CHECK, vec![0])]
        );
    }
}
