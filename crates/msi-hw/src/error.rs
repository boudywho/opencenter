//! Error type shared by the whole hardware layer.
//!
//! Every variant names the transport that failed, so a caller can tell a missing
//! ACPI WMI interface apart from a rejected EC write.

use core::fmt;

/// ABI revision reported by `Get_WMI` on `MSI_ACPI`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Abi {
    /// `Get_WMI` failed or reported major < 2 — only the (unimplemented) kernel path exists.
    #[default]
    Legacy,
    /// Major 2 method table.
    V2,
    /// Major 3+ method table (shorter per-parameter blocks, extra methods).
    V3,
}

impl Abi {
    pub fn from_major(major: u8, minor: u8) -> Self {
        match major {
            0 | 1 => Abi::Legacy,
            2 => Abi::V2,
            _ => Abi::V3,
        }
        .with_minor(minor)
    }

    fn with_minor(self, _minor: u8) -> Self {
        self
    }

    pub fn major(self) -> u8 {
        match self {
            Abi::Legacy => 1,
            Abi::V2 => 2,
            Abi::V3 => 3,
        }
    }
}

impl fmt::Display for Abi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Abi::Legacy => write!(f, "legacy (<2, kernel driver required)"),
            Abi::V2 => write!(f, "2 (MSI_ACPI V2 table)"),
            Abi::V3 => write!(f, "3 (MSI_ACPI V3 table)"),
        }
    }
}

/// Reason a value was rejected before it ever reached the hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRange {
    pub field: &'static str,
    pub value: i32,
    pub min: i32,
    pub max: i32,
}

impl fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} = {} is outside the verified safe range {}..={}",
            self.field, self.value, self.min, self.max
        )
    }
}

#[derive(Debug)]
pub enum Error {
    /// `root\WMI` / `MSI_ACPI` is absent.
    NoAcpiWmi,
    /// The ACPI WMI interface is present but reports an ABI older than 2.
    LegacyAbiRequired,
    /// COM or WMI call failed.
    Wmi(String),
    /// The WMI method was invoked but reported `Flag != 1`.
    MethodFailed { method: &'static str, flag: u8 },
    /// A returned block was shorter than the ABI declares.
    ShortBlock {
        method: &'static str,
        expected: usize,
        got: usize,
    },
    /// Value rejected by the safety gate.
    Rejected(OutOfRange),
    /// Feature is not present on this model / ABI.
    Unsupported(&'static str),
    /// Read-back after a write did not match.
    VerifyFailed {
        what: &'static str,
        wrote: u8,
        read: u8,
    },
    /// Running on a non-Windows host (the transport is a stub).
    NotWindows,
    /// Anything else.
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoAcpiWmi => write!(f, "ACPI WMI interface MSI_ACPI not found in root\\WMI"),
            Error::LegacyAbiRequired => write!(
                f,
                "MSI_ACPI reports an ABI older than 2; this build has no kernel port-I/O backend"
            ),
            Error::Wmi(s) => write!(f, "WMI: {s}"),
            Error::MethodFailed { method, flag } => {
                write!(f, "{method} failed (Flag = {flag})")
            }
            Error::ShortBlock {
                method,
                expected,
                got,
            } => write!(f, "{method} returned {got} bytes, ABI declares {expected}"),
            Error::Rejected(r) => write!(f, "rejected: {r}"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
            Error::VerifyFailed { what, wrote, read } => {
                write!(f, "{what}: wrote 0x{wrote:02X} but read back 0x{read:02X}")
            }
            Error::NotWindows => write!(f, "this operation requires Windows"),
            Error::Other(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = core::result::Result<T, Error>;
