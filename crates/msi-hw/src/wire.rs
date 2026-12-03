//! Wire encoding for the `MSI_ACPI` method calls.
//!
//! Kept separate from the COM plumbing so the byte layout is testable without
//! Windows. The layout is fixed by the vendor code:
//!
//! ```text
//! WmiAcpiLib2.InvokeWmiGet / InvokeWmiSet
//!   byte[] array = new byte[Package_32 /* 32 */];   // or Package_64 /* 80 */
//!   array[0] = parameter_in_byte;                   // method index or EC address
//!   Array.Copy(inData_bytes, 0, array, 1, len);     // payload
//! reply:
//!   result.Flag = out_data[0];                      // 1 = success
//!   result.Data = out_data[1..];                    // payload
//! ```

use crate::error::{Error, Result};
use crate::regs::Method;

/// `Package_32.Bytes` length.
pub const PACKAGE32: usize = 32;
/// `Package_64.Bytes` length.
pub const PACKAGE64: usize = 80;

/// `true` when the request must travel in a `Package_64`.
///
/// The vendor rule is `methodName.Contains("64") || dataLength > 32` (`InvokeWmiSet`),
/// where `dataLength` is **the caller's buffer length**, not the ABI table entry — e.g.
/// `Get_Thermal(3)` declares 58 bytes on V3 but the call site passes `new byte[7]`, so it
/// still travels in a `Package_32`. A payload of 32+ bytes cannot fit next to the
/// parameter byte, hence the `> 31` form here.
pub fn needs_package64(method: Method, payload_len: usize) -> bool {
    method.name().contains("64") || payload_len > 31
}

/// Build the `Bytes` array for one method call.
///
/// Returns the buffer and whether it is a `Package_64`.
pub fn build(method: Method, param: u8, payload: &[u8], declared_len: usize) -> (Vec<u8>, bool) {
    // `GetPackage` / `SetPackage` are the one special case in the vendor code: the
    // 16-byte block is copied at offset 0, with no parameter byte
    // (`InvokeWmiSet`: `array = new byte[16]; Array.Copy(inData_bytes, array, 16)`).
    if method.name().contains("Package") {
        let mut buf = vec![0u8; 16];
        let n = payload.len().min(16);
        buf[..n].copy_from_slice(&payload[..n]);
        return (buf, false);
    }
    let big = needs_package64(method, declared_len.max(payload.len()));
    let cap = if big { PACKAGE64 } else { PACKAGE32 };
    let mut buf = vec![0u8; cap];
    buf[0] = param;
    let n = payload.len().min(cap - 1);
    if n > 0 {
        buf[1..=n].copy_from_slice(&payload[..n]);
    }
    (buf, big)
}

/// Split a reply into its flag byte and payload.
///
/// `Flag != 1` is a reported failure, never a silent empty success.
pub fn split_reply(method: Method, reply: &[u8]) -> Result<Vec<u8>> {
    match reply.split_first() {
        None => Err(Error::ShortBlock {
            method: method.name(),
            expected: 1,
            got: 0,
        }),
        Some((&flag, rest)) => {
            if flag != 1 {
                Err(Error::MethodFailed {
                    method: method.name(),
                    flag,
                })
            } else {
                Ok(rest.to_vec())
            }
        }
    }
}

/// Which package class a method uses, for logging.
pub fn package_name(big: bool) -> &'static str {
    if big {
        crate::regs::PACKAGE_64
    } else {
        crate::regs::PACKAGE_32
    }
}
