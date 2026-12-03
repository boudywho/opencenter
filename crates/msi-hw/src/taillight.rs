//! Chassis taillight (`C_GeneralSettings.Taillight`).
//!
//! Traced from `API_Base_Module/C_GeneralSettings.cs:685–747` and the UI gate in
//! `UC_Base_Module/UC_General_Setting.cs:2374,3315`:
//!
//! ```text
//! gate  : BaseBoardProduct.Contains("14K1" | "15F2" | "15F4" | "15F3" | "14K2")
//!         MKT_Name does not contain "Creator" (case-sensitive, as in the vendor)
//! read  : Get_Device(1, 6)[2] bit 4
//! write : Set_Data(0x2C, (old & ~0x10) | (on << 4))
//! ```
//!
//! The ABI table sizes `Get_Device` differently on V3, but the vendor call site
//! still requests six bytes, so this module does the same. No legacy fallback is
//! attempted: on `Abi::Legacy` the feature is unavailable (read) or rejected
//! (write), exactly like the other modern-only helpers.

use crate::error::{Abi, Error, Result};
use crate::regs::{ec, Method};
use crate::transport::EcBus;

/// Baseboard substrings that expose the taillight, in vendor order.
const BOARDS: &[&str] = &["14K1", "15F2", "15F4", "15F3", "14K2"];
/// Creator SKUs carry no taillight even when the baseboard matches.
const CREATOR: &str = "Creator";
/// `Get_Device(1)[2]` bit 4.
const TAILLIGHT_BIT: u8 = 1 << 4;

/// The vendor's model gate, without registry side effects.
fn supported(board: &str, product: &str) -> bool {
    BOARDS.iter().any(|model| board.contains(model))
        && !product.is_empty()
        && !product.contains(CREATOR)
}

/// Fetch the byte that carries the taillight bit.
///
/// `read_block` already rejects a reply shorter than six bytes.
fn device_byte(bus: &mut impl EcBus) -> Result<u8> {
    Ok(bus.read_block(Method::GetDevice, 1, 6)?[2])
}

/// Read the taillight state.
///
/// `None` when the baseboard/product gate does not match, or when only the legacy
/// ABI is available; those cases perform no bus access.
pub fn read(bus: &mut impl EcBus, board: &str, product: &str) -> Result<Option<bool>> {
    if bus.abi() < Abi::V2 || !supported(board, product) {
        return Ok(None);
    }
    Ok(Some(device_byte(bus)? & TAILLIGHT_BIT != 0))
}

/// Set the taillight, preserving every other bit of `Get_Device(1)[2]`.
///
/// Returns the byte written to `EC 0x2C`. Refuses before touching the EC when
/// the model gate does not match or the ABI is legacy.
pub(crate) fn write(bus: &mut impl EcBus, board: &str, product: &str, enabled: bool) -> Result<u8> {
    if bus.abi() < Abi::V2 {
        return Err(Error::LegacyAbiRequired);
    }
    if !supported(board, product) {
        return Err(Error::Unsupported(
            "taillight is not supported on this baseboard/product",
        ));
    }
    let current = device_byte(bus)?;
    let value = (current & !TAILLIGHT_BIT) | (u8::from(enabled) << 4);
    bus.write_ec(ec::DEVICE_BACKLIGHT, value)?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MockBus;

    // Synthetic test identity: it carries a real board substring without claiming
    // to be a shipping SKU.
    const BOARD: &str = "SYNTHETIC-BOARD-15F3";
    const PRODUCT: &str = "SYNTHETIC-PRODUCT";

    fn bus(abi: Abi) -> MockBus {
        MockBus::new(abi)
    }

    fn with_device_byte(abi: Abi, byte: u8) -> MockBus {
        let mut bus = bus(abi);
        bus.blocks.insert(
            (Method::GetDevice as u8, 1),
            vec![0xAA, 0xBB, byte, 0xCC, 0xDD, 0xEE],
        );
        bus
    }

    #[test]
    fn read_uses_get_device_1_byte_2_bit_4_and_never_writes() {
        for (byte, expected) in [
            (0x00, false),
            (0x10, true),
            (0xEF, false),
            (0xFF, true),
            (0x08, false),
        ] {
            let mut bus = with_device_byte(Abi::V2, byte);
            assert_eq!(read(&mut bus, BOARD, PRODUCT).unwrap(), Some(expected));
            assert_eq!(
                bus.log,
                vec![(Method::GetDevice as u8, 1, vec![0; 6])],
                "byte 0x{byte:02X}"
            );
            assert!(bus.ec_writes().is_empty());
        }
    }

    #[test]
    fn write_sets_only_bit_4_and_returns_the_byte_sent() {
        let mut bus = with_device_byte(Abi::V2, 0b1110_1111);
        assert_eq!(write(&mut bus, BOARD, PRODUCT, true).unwrap(), 0b1111_1111);
        assert_eq!(
            bus.log,
            vec![
                (Method::GetDevice as u8, 1, vec![0; 6]),
                (
                    Method::SetData as u8,
                    ec::DEVICE_BACKLIGHT,
                    vec![0b1111_1111]
                ),
            ]
        );
        assert_eq!(
            bus.ec.get(&ec::DEVICE_BACKLIGHT).copied(),
            Some(0b1111_1111)
        );

        let mut bus = with_device_byte(Abi::V3, 0b1111_1111);
        assert_eq!(write(&mut bus, BOARD, PRODUCT, false).unwrap(), 0b1110_1111);
        assert_eq!(
            bus.log,
            vec![
                (Method::GetDevice as u8, 1, vec![0; 6]),
                (
                    Method::SetData as u8,
                    ec::DEVICE_BACKLIGHT,
                    vec![0b1110_1111]
                ),
            ]
        );
    }

    #[test]
    fn unknown_or_case_mismatched_board_is_unavailable_without_bus_access() {
        for board in ["MS-15F1", "MS-14K", "15f2", "ms-15f3", "", "15"] {
            let mut bus = with_device_byte(Abi::V2, 0x10);
            assert_eq!(read(&mut bus, board, PRODUCT).unwrap(), None, "{board:?}");
            assert!(bus.log.is_empty(), "{board:?}");

            let mut bus = with_device_byte(Abi::V2, 0x10);
            assert!(matches!(
                write(&mut bus, board, PRODUCT, true),
                Err(Error::Unsupported(_))
            ));
            assert!(bus.log.is_empty(), "{board:?}");
        }
    }

    #[test]
    fn board_match_is_a_substring_just_like_the_vendor() {
        let mut bus = with_device_byte(Abi::V2, 0x10);
        assert_eq!(
            read(&mut bus, "prefix-15F3-suffix", PRODUCT).unwrap(),
            Some(true)
        );
    }

    #[test]
    fn creator_and_empty_products_are_gated_out() {
        for product in ["CreatorPro X", "MSI Creator 15", ""] {
            let mut bus = with_device_byte(Abi::V2, 0x10);
            assert_eq!(read(&mut bus, BOARD, product).unwrap(), None, "{product:?}");
            assert!(bus.log.is_empty(), "{product:?}");

            let mut bus = with_device_byte(Abi::V2, 0x10);
            assert!(matches!(
                write(&mut bus, BOARD, product, true),
                Err(Error::Unsupported(_))
            ));
            assert!(bus.log.is_empty(), "{product:?}");
        }

        // The vendor comparison is case-sensitive: lower-case "creator" passes.
        let mut bus = with_device_byte(Abi::V2, 0x10);
        assert_eq!(
            read(&mut bus, BOARD, "raider creator edition").unwrap(),
            Some(true)
        );
    }

    #[test]
    fn legacy_abi_reads_unavailable_and_rejects_writes_before_any_call() {
        for abi in [Abi::Legacy, Abi::V2, Abi::V3] {
            let mut bus = with_device_byte(abi, 0x10);
            if abi == Abi::Legacy {
                assert_eq!(read(&mut bus, BOARD, PRODUCT).unwrap(), None);
                assert!(bus.log.is_empty());
                assert!(matches!(
                    write(&mut bus, BOARD, PRODUCT, true),
                    Err(Error::LegacyAbiRequired)
                ));
                assert!(bus.log.is_empty());
                assert!(bus.ec_writes().is_empty());
            } else {
                assert_eq!(read(&mut bus, BOARD, PRODUCT).unwrap(), Some(true));
            }
        }
    }

    #[test]
    fn short_device_replies_are_reported_and_write_does_not_reach_the_ec() {
        let mut read_bus = bus(Abi::V2);
        read_bus
            .blocks
            .insert((Method::GetDevice as u8, 1), vec![0, 0, 0x10, 0, 0]);
        assert!(matches!(
            read(&mut read_bus, BOARD, PRODUCT),
            Err(Error::ShortBlock {
                method: "Get_Device",
                expected: 6,
                got: 5
            })
        ));

        let mut bus = bus(Abi::V2);
        bus.blocks
            .insert((Method::GetDevice as u8, 1), vec![0, 0, 0x10, 0, 0]);
        assert!(matches!(
            write(&mut bus, BOARD, PRODUCT, true),
            Err(Error::ShortBlock {
                method: "Get_Device",
                expected: 6,
                got: 5
            })
        ));
        assert_eq!(bus.log.len(), 1);
        assert!(bus.ec_writes().is_empty());
    }
}
