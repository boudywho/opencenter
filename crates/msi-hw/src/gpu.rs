//! GPU / MUX state.
//!
//! Two mechanisms exist in the shipped code:
//!
//! * **Legacy request (EC 0xD1).** `Set_Data(0xD1, (old & 0xFC) | 0x01)` requests the
//!   discrete GPU; the value is a *request*, never a mode index. State is read from
//!   `Get_Device(param 1)[0]` bit 6 (`VGA_Type`) and `Get_AP(param 0)[1]` bit 1
//!   (`switch pending`); the ACPI side acknowledges by writing `EC 0xBE = 2`.
//! * **Three-mode MUX (UEFI variable).** Newer machines store Hybrid/Discrete/Integrated
//!   in the UEFI variable `MsiDCVarData` `{DD96BAAF-145E-4F56-B1CF-193256298E99}`,
//!   byte 5 bits 1:0, written by the vendor's `OmApSvcBroker` service. That path needs a
//!   privileged UEFI variable write plus a forced shutdown, so it is **not** implemented
//!   here — see `REVERSE_ENGINEERING_SPEC.md` §9.
//!
//! A MUX change always requires a restart: the vendor runs `shutdown /s` (S5) so the
//! firmware can re-train the display path.

use crate::error::{Abi, Error, Result};
use crate::regs::{ec, Method};
use crate::transport::EcBus;

/// GPU / display-path state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuState {
    /// `Get_Device(1)[0]` — bit 6 is `VGA_Type` (set = discrete/BIOS-driven output).
    pub device_block0: u8,
    /// `Get_AP(0)[1]` — bit 1 is "switch pending".
    pub ap_block1: u8,
    /// Raw `EC 0xD1`.
    pub ec_d1: u8,
}

impl GpuState {
    /// `VGA_Type` bit — the vendor's `GetCurrentStatus("VGA_Type")` source.
    pub fn vga_type(&self) -> bool {
        self.device_block0 & 0x40 != 0
    }

    /// A GPU switch has been requested and not yet acknowledged.
    pub fn switch_pending(&self) -> bool {
        self.ap_block1 & 0x02 != 0
    }

    /// The legacy request bit inside `EC 0xD1`.
    pub fn discrete_requested(&self) -> bool {
        self.ec_d1 & 0x01 != 0
    }
}

pub fn read<B: EcBus>(bus: &mut B) -> Result<GpuState> {
    if bus.abi() == Abi::Legacy {
        let ec_d1 = bus.read_ec(ec::SETTINGS_BLOCK_2)?;
        return Ok(GpuState {
            device_block0: bus.read_ec(ec::WEBCAM)?,
            ap_block1: ec_d1,
            ec_d1,
        });
    }
    let device = bus.read_block(Method::GetDevice, 1, 6)?;
    let ap = bus.read_block(Method::GetAp, 0, 6)?;
    Ok(GpuState {
        device_block0: device.first().copied().unwrap_or(0),
        ap_block1: ap.get(1).copied().unwrap_or(0),
        ec_d1: bus.read_ec(ec::SETTINGS_BLOCK_2)?,
    })
}

/// The exact byte the legacy path writes for a "use the discrete GPU" request.
///
/// Mirrors the vendor expression `(old & 0xFC) | 0x01`.
pub fn encode_discrete_request(current: u8) -> u8 {
    (current & 0xFC) | 0x01
}

/// Issue the legacy discrete-GPU request (`EC 0xD1`).
///
/// Returns the byte written. The caller must treat this as "a restart is required";
/// this function performs exactly one byte write and nothing else.
pub fn request_discrete<B: EcBus>(bus: &mut B) -> Result<u8> {
    // The legacy property map exposes the request byte but does not establish
    // GPU switching support; MSI checks a separate memory location on that path.
    if bus.abi() == Abi::Legacy {
        return Err(Error::Unsupported("GPU switch support is not established by the legacy properties"));
    }
    let device = bus.read_block(Method::GetDevice, 1, 6)?;
    if device[1] & 0x40 == 0 {
        return Err(Error::Unsupported("firmware does not advertise the legacy GPU switch capability"));
    }
    let current = bus.read_block(Method::GetAp, 0, 6)?[1];
    let value = encode_discrete_request(current);
    bus.write_ec(ec::SETTINGS_BLOCK_2, value)?;
    Ok(value)
}

/// Acknowledge a pending switch from the ACPI side (`EC 0xBE = 2`).
///
/// Exposed separately because the vendor writes it from the *event* handler, not from
/// the switch request itself.
pub fn acknowledge<B: EcBus>(bus: &mut B) -> Result<()> {
    bus.write_ec(ec::VGA_HANDSHAKE, 2)
}
