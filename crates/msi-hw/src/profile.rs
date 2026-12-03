//! Performance profile ("User Scenario" / shift mode).
//!
//! Traced from `Dragon_Center.Controls.TuneMgr.SetFunction.Shift`:
//!
//! ```text
//! code = 0..6  (Comfort, Green, ECO, User, Sport, PowerSurge, Manual)
//! byte = 0xC0 | code          // bit7 shift-capable, bit6 shift-activated
//! write: Set_Data(0xD2, [byte])
//! read : Get_AP(param 0, 6 bytes)[2]      (falls back to Get_Data(0xD2))
//! ```

use crate::error::{Error, Result};
use crate::regs::{ec, Method};
use crate::transport::EcBus;

/// The seven profile codes the original can write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Profile {
    /// `ShiftType.ComfortMode`, EC code 0.
    Comfort,
    /// `ShiftType.GreenMode`, code 1.
    Green,
    /// `ShiftType.ECO`, code 2.
    Eco,
    /// `ShiftType.User`, code 3.
    User,
    /// `ShiftType.SportMode`, code 4.
    Sport,
    /// `ShiftType.PowerSurge`, code 5.
    PowerSurge,
    /// `ShiftType.Manual`, code 6.
    Manual,
}

impl Profile {
    pub const ALL: [Profile; 7] = [
        Profile::Comfort,
        Profile::Green,
        Profile::Eco,
        Profile::User,
        Profile::Sport,
        Profile::PowerSurge,
        Profile::Manual,
    ];

    /// Encoded low bits of EC `0xD2`, distinct from the vendor's `ShiftType` ordinal.
    pub fn code(self) -> u8 {
        match self {
            Profile::Comfort => 0,
            Profile::Green => 1,
            Profile::Eco => 2,
            Profile::User => 3,
            Profile::Sport => 4,
            Profile::PowerSurge => 5,
            Profile::Manual => 6,
        }
    }

    pub fn from_code(code: u8) -> Option<Profile> {
        Some(match code {
            0 => Profile::Comfort,
            1 => Profile::Green,
            2 => Profile::Eco,
            3 => Profile::User,
            4 => Profile::Sport,
            5 => Profile::PowerSurge,
            6 => Profile::Manual,
            _ => return None,
        })
    }

    /// MSI's `ShiftType` enum as stored in `<n>_Scenario\Performance`.
    pub fn from_msi_shift_type(ordinal: u32) -> Option<Self> {
        Some(match ordinal {
            0 => Self::Sport,
            1 => Self::Comfort,
            2 => Self::Green,
            3 => Self::Eco,
            4 => Self::User,
            5 => Self::PowerSurge,
            6 => Self::Manual,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Profile::Comfort => "comfort",
            Profile::Green => "green",
            Profile::Eco => "eco",
            Profile::User => "user",
            Profile::Sport => "sport",
            Profile::PowerSurge => "powersurge",
            Profile::Manual => "manual",
        }
    }

    pub fn parse(s: &str) -> Option<Profile> {
        let s = s.trim().to_ascii_lowercase();
        Profile::ALL.into_iter().find(|p| {
            p.name() == s
                || match p {
                    Profile::Comfort => s == "balanced" || s == "silent",
                    Profile::Sport => s == "extreme" || s == "performance",
                    Profile::PowerSurge => s == "turbo",
                    Profile::Manual => s == "custom",
                    _ => false,
                }
        })
    }

    /// The EC byte the original writes for this profile (`0xC0 | code`).
    pub fn to_ec(self) -> u8 {
        0xC0 | self.code()
    }

    /// Decode a raw `0xD2` byte. Returns `None` when the low three bits are not
    /// one of the seven codes the original can produce.
    pub fn from_ec(byte: u8) -> Option<Profile> {
        Profile::from_code(byte & 0x07)
    }
}

/// Decoded state of `EC 0xD2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShiftState {
    pub raw: u8,
    /// `false` when the low bits do not decode (BIOS wrote a value the app never does).
    pub profile: Option<Profile>,
    /// bit7 — the platform supports shift mode.
    pub capable: bool,
    /// bit6 — a shift profile is currently engaged.
    pub active: bool,
}

impl ShiftState {
    pub fn parse(raw: u8) -> ShiftState {
        ShiftState {
            raw,
            profile: Profile::from_ec(raw),
            capable: raw & 0x80 != 0,
            active: raw & 0x40 != 0,
        }
    }
}

/// Read the current shift/profile byte.
///
/// The original prefers the `Get_AP(0, 6)` mirror at index 2 and falls back to a
/// direct `0xD2` read; both are tried here, mirror first.
pub fn read<B: EcBus>(bus: &mut B) -> Result<ShiftState> {
    if let Ok(block) = bus.read_block(Method::GetAp, 0, 6) {
        if let Some(&raw) = block.get(2) {
            return Ok(ShiftState::parse(raw));
        }
    }
    Ok(ShiftState::parse(bus.read_ec(ec::SHIFT_MODE)?))
}

/// Encode the byte to write for `profile`, preserving the two capability bits
/// exactly like `CalculateNewShiftModeValueInEC` does.
pub fn encode(profile: Profile, current: u8) -> u8 {
    let mut v = current & 0xC0; // keep "capable" and "active"
    v &= 0xFC; // clear the 2-bit field …
    v |= profile.code(); // … then add the 0..6 code (may carry into bit 2)
    v
}

/// Apply `profile` as a read-modify-write of `EC 0xD2`.
///
/// Returns the byte that was (or, in dry-run, would be) written.
pub fn write<B: EcBus>(bus: &mut B, profile: Profile) -> Result<u8> {
    require_capability(read(bus)?)?;
    let value = profile.to_ec();
    bus.write_ec(ec::SHIFT_MODE, value)?;
    Ok(value)
}

pub(crate) fn require_capability(current: ShiftState) -> Result<()> {
    if !current.capable {
        return Err(Error::Unsupported("firmware does not advertise Shift profiles"));
    }
    Ok(())
}

/// Ensure the ABI can drive the EC at all.
pub fn require_abi<B: EcBus>(bus: &B) -> Result<()> {
    match bus.abi() {
        crate::error::Abi::Legacy => Err(Error::LegacyAbiRequired),
        _ => Ok(()),
    }
}
