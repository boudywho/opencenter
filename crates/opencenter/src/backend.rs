//! Choosing a transport.
//!
//! MSI ships **two** ACPI interfaces and which one a laptop exposes depends on the
//! firmware generation:
//!
//! * modern — class `MSI_ACPI` with a method table (`GetData`/`SetData`/`GetFan`/…),
//!   used when its `WmiMajorVersion` is 2 or 3 (`WmiAcpiLib2.cs`, `InvokeWmiMethod`);
//! * legacy — the property classes `MSI_System`, `MSI_AP`, `MSI_CPU`, `MSI_VGA`,
//!   `MSI_Device`, `MSI_Software`, addressed by instance ordinal
//!   (`MSIAPService/Service1.cs:782-880`, `API_NB_Monitor/SCM.cs`).
//!
//! The vendor tests the legacy interface with `SELECT * FROM MSI_AP` and only then
//! trusts `MSI_ACPI` when `WmiMajorVersion >= 2` (`Service1.cs:524`, `:790`). We do the
//! same, but in the opposite order of cost: try the modern transport first (one
//! handshake), then fall back to legacy, and report *both* failures when neither works
//! so the window can show something actionable instead of "not reachable".

use crate::diaglog;
use msi_hw::gate::Mode;
use msi_hw::{diag, v1, wmi, Abi, EcBus, Error, Hardware};

/// Which transport ended up open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// `MSI_ACPI` responded; the ABI tells us the method-table generation.
    Acpi(Abi),
    /// The legacy property classes responded.
    Legacy,
    /// Nothing responded — the app runs in read-only "no hardware" mode.
    Unavailable,
}

impl Kind {
    pub fn label(&self) -> String {
        match self {
            Kind::Acpi(Abi::V3) => "ACPI WMI v3".to_string(),
            Kind::Acpi(Abi::V2) => "ACPI WMI v2".to_string(),
            Kind::Acpi(_) => "ACPI WMI v1 method table".to_string(),
            Kind::Legacy => "legacy property interface".to_string(),
            Kind::Unavailable => "no ACPI interface".to_string(),
        }
    }

    #[allow(dead_code)]
    pub fn is_hardware(&self) -> bool {
        !matches!(self, Kind::Unavailable)
    }
}

/// Result of opening the hardware.
pub struct Opened {
    pub hardware: Hardware<Box<dyn EcBus>>,
    pub kind: Kind,
    /// Human-readable account of what was tried, newest last. Shown in Diagnostics.
    pub attempts: Vec<String>,
    /// First hard failure, when nothing opened.
    pub error: Option<String>,
}

/// Try modern, then legacy, then give up with a diagnosis.
pub fn open() -> Opened {
    let mut attempts = Vec::new();

    // 1. Modern interface.
    match wmi::WmiAcpi::connect() {
        Ok(bus) => {
            let abi = bus.abi();
            attempts.push(format!(
                "MSI_ACPI: connected at {} (abi {}), instance {}",
                bus.instance_path(),
                abi.major(),
                bus.instance_path()
            ));
            diaglog::log(format!(
                "transport=acpi abi={} instance={}",
                abi.major(),
                bus.instance_path()
            ));
            return Opened {
                hardware: Hardware::new(Box::new(bus), Mode::DryRun),
                kind: Kind::Acpi(abi),
                attempts,
                error: None,
            };
        }
        Err(e) => {
            let line = format!("MSI_ACPI: {}", e.detail());
            diaglog::log(format!("transport=acpi failed: {}", e.detail()));
            attempts.push(line)
        }
    }

    // 2. Legacy property interface.
    if v1::is_available() {
        match v1::V1Wmi::connect() {
            Ok(bus) => {
                let probe = v1::probe();
                diaglog::log(format!("transport=legacy {}", probe.summary()));
                attempts.push(format!(
                    "legacy classes: connected ({})",
                    probe.summary()
                ));
                return Opened {
                    hardware: Hardware::new(Box::new(bus), Mode::DryRun),
                    kind: Kind::Legacy,
                    attempts,
                    error: None,
                };
            }
            Err(e) => {
                diaglog::log(format!("transport=legacy failed: {e}"));
                attempts.push(format!("legacy classes: {e}"))
            }
        }
    } else {
        diaglog::log("transport=legacy unavailable: no MSI_AP instances");
        attempts.push("legacy classes: no MSI_AP instances answered".to_string());
    }

    // 3. Nothing worked: keep the window usable and explain why.
    let mut inv = diag::inventory();
    for line in diag::render_text(&inv).lines() {
        if line.starts_with("MSI_") || line.contains("abi") {
            attempts.push(format!("inventory: {}", line.trim()));
        }
    }
    inv.note("no transport could be opened");
    diaglog::log("transport=none: neither interface answered");
    Opened {
        hardware: Hardware::new(
            Box::new(msi_hw::Unavailable::new(
                "No MSI ACPI interface answered (see Diagnostics)",
            )),
            Mode::DryRun,
        ),
        kind: Kind::Unavailable,
        attempts,
        error: Some(
            "Neither MSI_ACPI nor the legacy MSI_* property classes responded. \
             Run as administrator and open Diagnostics for the full inventory."
                .to_string(),
        ),
    }
}

/// Explain an error from the modern transport, including the elevation hint.
#[allow(dead_code)]
pub fn explain(err: &Error) -> String {
    // `Error::Wmi` already carries the step/HRESULT detail the transport produced.
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::Kind;
    use msi_hw::Abi;

    #[test]
    fn labels_are_honest_about_the_transport() {
        assert_eq!(Kind::Acpi(Abi::V3).label(), "ACPI WMI v3");
        assert_eq!(Kind::Legacy.label(), "legacy property interface");
        assert_eq!(Kind::Unavailable.label(), "no ACPI interface");
        assert!(!Kind::Unavailable.is_hardware());
        assert!(Kind::Legacy.is_hardware());
    }
}
