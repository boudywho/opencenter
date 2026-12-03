//! MSI's passive ACPI-WMI class descriptions for the stock Windows mapper.

use crate::{Error, Mode, Result};
use std::path::Path;

/// Report whether the MSI schema is configured, without making changes.
pub fn status() -> Result<String> {
    #[cfg(windows)]
    {
        win::status()
    }
    #[cfg(not(windows))]
    {
        Err(Error::NotWindows)
    }
}

/// Install the exact resource DLL audited from MSI's NBFoundation package.
/// The caller supplies the file; it is never executed or downloaded by OpenCenter.
pub fn install(source: &Path, mode: Mode) -> Result<String> {
    #[cfg(windows)]
    {
        win::install(source, mode)
    }
    #[cfg(not(windows))]
    {
        let _ = (source, mode);
        Err(Error::NotWindows)
    }
}

#[cfg(any(windows, test))]
fn is_vendor_mapping(value: &str, target: &str) -> bool {
    let value = value.strip_prefix(r"\??\").unwrap_or(value);
    value.eq_ignore_ascii_case(target)
        || [
            r"%windir%\SysWOW64\msiapcfg.dll",
            r"%SystemRoot%\SysWOW64\msiapcfg.dll",
            r"\SystemRoot\SysWOW64\msiapcfg.dll",
        ]
        .iter()
        .any(|candidate| value.eq_ignore_ascii_case(candidate))
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use super::*;
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;
    use windows::core::{w, HRESULT, PCWSTR};
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    };
    use windows::Win32::System::SystemInformation::GetSystemWow64DirectoryW;

    const KEY: PCWSTR = w!(r"SYSTEM\CurrentControlSet\Services\WmiAcpi");
    const VALUE: PCWSTR = w!("MofImagePath");
    const FILE_NAME: &str = "msiapcfg.dll";
    const FILE_SIZE: usize = 16_488;
    // MSI Center 2.0.76.0 → NBFoundation 2.0.2611.1101, MOFDATA/MOFRESOURCE.
    const SHA256: [u8; 32] = [
        0xa1, 0x6f, 0x8a, 0x58, 0x75, 0xf3, 0xdc, 0x19, 0x67, 0x88, 0x85, 0xd1, 0x3c, 0xea, 0x76,
        0xfd, 0x64, 0x5d, 0xf9, 0xd7, 0xa8, 0x82, 0xb9, 0xf0, 0x90, 0x48, 0x89, 0x1f, 0x2e, 0xd9,
        0x14, 0x83,
    ];

    fn target() -> Result<PathBuf> {
        let mut path = [0; 512];
        // SAFETY: the OS is given an appropriately sized writable UTF-16 buffer.
        let length = unsafe { GetSystemWow64DirectoryW(Some(&mut path)) } as usize;
        if length == 0 || length >= path.len() {
            return Err(Error::Other(
                "Windows could not resolve its SysWOW64 directory".into(),
            ));
        }
        Ok(PathBuf::from(std::ffi::OsString::from_wide(&path[..length])).join(FILE_NAME))
    }

    fn mapping() -> Result<Option<String>> {
        let mut value = [0_u16; 2048];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        // SAFETY: value owns the writable buffer; the lengths exposed to Windows match it.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                KEY,
                VALUE,
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                None,
                Some(value.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        match result {
            Ok(()) => {
                let end = value
                    .iter()
                    .position(|&word| word == 0)
                    .unwrap_or(value.len());
                Ok(Some(String::from_utf16_lossy(&value[..end])))
            }
            Err(error) if error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => Ok(None),
            Err(error) => Err(Error::Other(format!(
                "Cannot read WmiAcpi MofImagePath: {error}"
            ))),
        }
    }

    pub(super) fn status() -> Result<String> {
        let target = target()?;
        let mapped = mapping()?;
        let target_state = match fs::metadata(&target) {
            Ok(metadata) if metadata.is_file() => "present".into(),
            Ok(_) => "not a file".into(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing".into(),
            Err(error) => format!("could not check: {error}"),
        };
        let summary = match mapped.as_deref() {
            Some("") => "WmiAcpi MofImagePath is set to an empty string. OpenCenter left it unchanged.",
            Some(value) if !is_vendor_mapping(value, &target.to_string_lossy()) => {
                "WmiAcpi MofImagePath does not match the known MSI path. OpenCenter left it unchanged."
            }
            Some(_) => "WmiAcpi points to the MSI schema path. The hardware probe determines whether the interface answers.",
            None => "WmiAcpi MofImagePath is not set.",
        };
        let registry_value =
            mapped.map_or_else(|| "(not set)".into(), |value| format!("{value:?}"));
        Ok(format!(
            "{summary}\n  MofImagePath : {registry_value}\n  MSI file     : {} ({target_state})",
            target.display()
        ))
    }

    fn payload(path: &Path) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(FILE_SIZE + 1);
        File::open(path)
            .and_then(|file| file.take((FILE_SIZE + 1) as u64).read_to_end(&mut bytes))
            .map_err(|error| Error::Other(format!("Cannot read {}: {error}", path.display())))?;
        Ok(bytes)
    }

    pub(super) fn install(source: &Path, mode: Mode) -> Result<String> {
        if crate::capability::read_product_name().is_empty() || !crate::capability::is_msi_system()
        {
            return Err(Error::Unsupported(
                "MSI schema setup requires an MSI system",
            ));
        }
        let prerequisites = crate::prereq::check();
        if !prerequisites.acpi_devices.iter().any(|device| {
            device
                .service
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case("WmiAcpi"))
        }) {
            return Err(Error::Unsupported(
                "no ACPI mapper device bound to Windows WmiAcpi",
            ));
        }
        let bytes = payload(source)?;
        let mut digest = [0; 32];
        // SAFETY: SHA-256 takes the supplied input bytes and writes exactly 32 output bytes.
        let hash_result =
            unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &bytes, &mut digest) };
        if hash_result.0 != 0 || bytes.len() != FILE_SIZE || digest != SHA256 {
            return Err(Error::Other(
                "Schema did not match the audited MSI Center 2.0.76.0 msiapcfg.dll".into(),
            ));
        }

        let target = target()?;
        let target_text = target.to_string_lossy();
        let existing_mapping = mapping()?;
        if let Some(value) = existing_mapping
            .as_deref()
            .filter(|value| !is_vendor_mapping(value, &target_text))
        {
            return Err(Error::Other(format!(
                "WmiAcpi MofImagePath is {value:?}, not the expected MSI path {target_text:?}; it was left unchanged"
            )));
        }
        let already_present = match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_file() && !meta.is_symlink() && payload(&target)? == bytes => true,
            Ok(_) => {
                return Err(Error::Other(
                    "A different or linked msiapcfg.dll already exists; refusing to replace it"
                        .into(),
                ))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(Error::Other(format!(
                    "Cannot inspect MSI schema destination: {error}"
                )))
            }
        };
        if already_present && existing_mapping.is_some() {
            return Ok("MSI schema is already configured. Restart Windows if it has not been restarted since setup.".into());
        }
        if !mode.is_apply() {
            return Ok(format!(
                "Verified MSI schema; would register {} with Windows ACPI WMI",
                target.display()
            ));
        }

        let mut hkey = HKEY::default();
        // SAFETY: opens only the existing WmiAcpi service key; hkey is an owned output handle.
        unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                KEY,
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut hkey,
            )
        }
        .map_err(|error| {
            Error::Other(format!(
                "Cannot open WmiAcpi settings as administrator: {error}"
            ))
        })?;
        let result = (|| {
            if !already_present {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .map_err(|error| {
                        Error::Other(format!("Cannot create MSI schema in SysWOW64: {error}"))
                    })?;
                let result = file.write_all(&bytes).and_then(|()| file.sync_all());
                drop(file);
                if let Err(error) = result {
                    let cleanup = fs::remove_file(&target);
                    return Err(Error::Other(match cleanup {
                        Ok(()) => format!("Cannot write MSI schema: {error}"),
                        Err(cleanup) => format!("Cannot write MSI schema: {error}; cannot remove incomplete file: {cleanup}"),
                    }));
                }
            }
            // Recheck because another installer may have configured the shared mapper meanwhile.
            if let Some(value) = mapping()? {
                if !is_vendor_mapping(&value, &target_text) {
                    return Err(Error::Other(
                        "Another WMI schema was configured during setup; its mapping was preserved"
                            .into(),
                    ));
                }
            } else {
                let data: Vec<u8> = target
                    .as_os_str()
                    .encode_wide()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                // SAFETY: hkey is open and data is a NUL-terminated UTF-16 REG_SZ value.
                unsafe { RegSetValueExW(hkey, VALUE, 0, REG_SZ, Some(&data)) }.map_err(
                    |error| {
                        Error::Other(format!("Cannot register MSI schema with WmiAcpi: {error}"))
                    },
                )?;
            }
            Ok("MSI WMI schema installed. Restart Windows, then check OpenCenter's hardware diagnostics.".into())
        })();
        // SAFETY: release exactly the handle opened above.
        let _ = unsafe { RegCloseKey(hkey) };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::is_vendor_mapping;

    #[test]
    fn accepts_the_vendor_mapping_but_not_other_wmi_schemas() {
        let target = r"C:\Windows\SysWOW64\msiapcfg.dll";
        assert!(is_vendor_mapping(target, target));
        assert!(is_vendor_mapping(r"%windir%\syswow64\msiapcfg.dll", target));
        assert!(is_vendor_mapping(
            r"\SystemRoot\SysWOW64\msiapcfg.dll",
            target
        ));
        assert!(is_vendor_mapping(
            r"\??\C:\Windows\SysWOW64\msiapcfg.dll",
            target
        ));
        assert!(!is_vendor_mapping("", target));
        assert!(!is_vendor_mapping(
            r"C:\Windows\System32\acpimof.dll",
            target
        ));
        assert!(!is_vendor_mapping(r"C:\Other\msiapcfg.dll", target));
    }
}
