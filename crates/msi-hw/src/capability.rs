//! Capability / model gating.
//!
//! The original decides what to show from three places, all of which are read
//! locally and without any network access:
//!
//! * `HKLM\HARDWARE\DESCRIPTION\System\BIOS\SystemProductName` — marketing name
//!   (`SharedData/API.cs`, `MSI.CentralServer/C_NB_Features.cs`).
//! * `Fan.txt` — `"<model>:<fan count>"`, shipped beside `MSIAPService.exe`.
//! * `WhisperModeList.txt` — model codes that expose Whisper Mode.
//!
//! Feature availability itself comes from the ACPI handshake: with
//! `WmiMajorVersion < 2` the original degrades to the kernel/port path, and this
//! rewrite reports the feature as unsupported instead of guessing registers.

use crate::error::{Abi, Result};

/// Model identity as the shipped code sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// `SystemProductName` verbatim (e.g. `Titan GT77HX 13VI`).
    pub product_name: String,
    /// Fan count from the supplied model table or an audited built-in entry.
    pub fan_count: Option<u8>,
    /// `true` when the MSI Center 2.0 broker's board or product match succeeds.
    pub whisper_mode: bool,
}

impl Model {
    pub fn fan_count_or(&self, default: u8) -> u8 {
        self.fan_count.unwrap_or(default).clamp(1, 4)
    }
}

/// `SystemProductName` from the BIOS registry key, or an empty string.
#[allow(unsafe_code)]
pub fn read_product_name() -> String {
    read_bios_value("SystemProductName")
}

/// BIOS revision and baseboard model reported by Windows, with no serial numbers.
pub fn read_firmware_identity() -> (String, String) {
    (read_bios_value("BIOSVersion"), read_bios_value("BaseBoardProduct"))
}

#[cfg(windows)]
pub(crate) fn is_msi_system() -> bool {
    let manufacturer = read_bios_value("SystemManufacturer");
    let manufacturer = manufacturer.trim().to_ascii_lowercase();
    manufacturer == "msi" || manufacturer.starts_with("micro-star international")
}

#[allow(unsafe_code)]
fn read_bios_value(value: &str) -> String {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegGetValueW, HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
        };

        const SUBKEY: &str = "HARDWARE\\DESCRIPTION\\System\\BIOS";

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(core::iter::once(0)).collect()
        }

        let subkey = wide(SUBKEY);
        let value_name = wide(value);
        let mut key = HKEY::default();
        // SAFETY: all pointers reference live, NUL-terminated UTF-16 buffers and a
        // correctly sized output buffer; the key is closed on every path.
        unsafe {
            let rc = windows::Win32::System::Registry::RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR::from_raw(subkey.as_ptr()),
                0,
                windows::Win32::System::Registry::KEY_READ,
                &mut key,
            );
            if rc.is_err() {
                return String::new();
            }
            let mut buf = [0u16; 256];
            let mut size = (buf.len() * 2) as u32;
            let rc = RegGetValueW(
                key,
                PCWSTR::null(),
                PCWSTR::from_raw(value_name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                Some(&mut size),
            );
            let _ = RegCloseKey(key);
            if rc.is_err() {
                return String::new();
            }
            let n = (size as usize / 2).min(buf.len());
            let end = buf[..n].iter().position(|c| *c == 0).unwrap_or(n);
            String::from_utf16_lossy(&buf[..end])
        }
    }
    #[cfg(not(windows))]
    {
        let _ = value;
        String::new()
    }
}

/// Parse `WhisperModeList.txt` (comma separated model codes/names).
pub fn parse_whisper_list(text: &str) -> Vec<String> {
    text.split([',', '\n', '\r'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Build the model record used for gating.
pub fn detect(fan_table: &crate::fan::FanTable, whisper_list: &[String]) -> Model {
    let product_name = read_product_name();
    let board = read_bios_value("BaseBoardProduct");
    let fan_count = model_fan_count(&product_name, fan_table);
    let whisper_mode = whisper_list_matches(&board, &product_name, whisper_list);
    Model {
        product_name,
        fan_count,
        whisper_mode,
    }
}

// OmApSvcBroker.CS/WhisperMode.cs:372–399, the MSI Center 2.0 path.
// Require a real identifier before matching: an empty string would match every entry.
fn whisper_list_matches(board: &str, product: &str, list: &[String]) -> bool {
    let board = board.replace("MS-", "");
    if board == "1571" {
        return false;
    }
    let matches = [board.trim(), product.trim()].into_iter().any(|id| {
        !id.is_empty() && list.iter().any(|entry| entry.contains(id))
    });
    matches
}

fn model_fan_count(product_name: &str, table: &crate::fan::FanTable) -> Option<u8> {
    table.fan_count(product_name).or_else(|| {
        // MSI NBFoundation 2.0.2611.1101, app/Fan.txt:107,121. Exact model only.
        product_name.eq_ignore_ascii_case("GF63 Thin 11UCX").then_some(1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fan::FanTable;

    #[test]
    fn gf63_11ucx_uses_the_audited_fan_count_without_assuming_sibling_models() {
        let empty = FanTable::default();
        assert_eq!(model_fan_count("GF63 Thin 11UCX", &empty), Some(1));
        assert_eq!(model_fan_count("GF63 Thin 11UC", &empty), None);
        let local = FanTable::parse("GF63 Thin 11UCX:2");
        assert_eq!(model_fan_count("GF63 Thin 11UCX", &local), Some(2));
    }

    #[test]
    fn whisper_matching_uses_msi_board_and_product_rules() {
        let list = parse_whisper_list("1781-variant,Stealth GS66 12UG,1571");
        assert!(whisper_list_matches("MS-1781", "", &list));
        assert!(whisper_list_matches("MS-9999", "Stealth GS66", &list));
        assert!(!whisper_list_matches("MS-1571", "Stealth GS66", &list));
        assert!(!whisper_list_matches("", "stealth gs66", &list));
        assert!(!whisper_list_matches("", "", &list));
    }
}

/// Which features may be driven at all, given the ABI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub abi: Abi,
    pub profile: bool,
    pub power_limits: bool,
    pub fan_curve: bool,
    pub cooler_boost: bool,
    pub charge_limit: bool,
    pub keyboard_backlight: bool,
}

impl Capabilities {
    pub fn from_abi(abi: Abi) -> Capabilities {
        let ok = abi >= Abi::V2;
        Capabilities {
            abi,
            profile: ok,
            power_limits: ok,
            fan_curve: ok,
            cooler_boost: ok,
            charge_limit: ok,
            keyboard_backlight: ok,
        }
    }

    pub fn require(&self, feature: &'static str, enabled: bool) -> Result<()> {
        if enabled {
            Ok(())
        } else {
            Err(crate::error::Error::Unsupported(feature))
        }
    }
}
