//! NVIDIA clocks and utilisation through the display driver's NVAPI.
//!
//! Read-only subset of MSI Center 2.0.76's `Monitor.Hardware.Nvidia` (`NVAPI.cs`,
//! `NvidiaGPU.cs`, `PerformanceMonitor.GetGpuUsage`).
//!
//! * Clocks: memory `Clock[8] * 0.001`; core `Clock[30] * 0.0005`, else
//!   `Clock[0] * 0.001`, in MHz. The vendor uses `f32` then truncates with `(int)`.
//! * Utilisation: EX domain 0, fallback to the artifact's legacy
//!   `NvAPI_GPU_GetDynamicPstatesInfo` only when EX is missing or non-OK. An EX
//!   success is final; the percentage is clamped to 0..=100. The legacy name is
//!   MSI's, not a current published NVAPI entry point.
//!
//! The published EX domain has `NvU32 bIsPresent:1`; we test bit 0. Artifact
//! layouts are kept: EX domain 8 bytes (version 72 | 0x10000), legacy domain 16
//! (136 | 0x10000), clocks 288 words (1156 | 0x20000).
//!
//! NVAPI loads from System32 only (`LOAD_LIBRARY_SEARCH_SYSTEM32`), `nvapi64.dll`
//! on 64-bit and `nvapi.dll` on 32-bit. NVML is not initialised. Missing metrics
//! are `None`, no enumerated GPU is `Ok(vec![])`, no DLL is `Unsupported`, and
//! native API failures are `Other`.
#![allow(unsafe_code)]
#![cfg_attr(not(windows), allow(dead_code))]

use crate::{Error, Result};

const MAX_CLOCKS_PER_GPU: usize = 288;
const MAX_PHYSICAL_GPUS: usize = 64;
const MAX_GPU_UTILIZATIONS: usize = 8;
const SHORT_STRING_MAX: usize = 64;

const MEMORY_CLOCK_INDEX: usize = 8;
const CORE_CLOCK_HALF_INDEX: usize = 30;
const CORE_CLOCK_INDEX: usize = 0;

const NVAPI_OK: i32 = 0;

const NVAPI_INITIALIZE_ID: u32 = 0x0150_E828;
const NVAPI_ENUM_PHYSICAL_GPUS_ID: u32 = 0xE5AC_921F;
const NVAPI_GPU_GET_FULL_NAME_ID: u32 = 0xCEEE_8E9F;
const NVAPI_GPU_GET_ALL_CLOCKS_ID: u32 = 0x1BD6_9F49;
const NVAPI_GPU_GET_DYNAMIC_PSTATES_INFO_EX_ID: u32 = 0x60DE_D2ED;
const NVAPI_GPU_GET_DYNAMIC_PSTATES_INFO_ID: u32 = 0x189A_1FDF;

/// One GPU's monitoring reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub name: String,
    pub core_mhz: Option<u32>,
    pub memory_mhz: Option<u32>,
    pub utilization_percent: Option<u8>,
}

/// `NvPhysicalGpuHandle`: an opaque pointer-sized handle.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NvPhysicalGpuHandle(usize);

/// `NvClocks` (`Pack = 8`): 4 + 288 * 4 = 1156 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct NvClocks {
    version: u32,
    clock: [u32; MAX_CLOCKS_PER_GPU],
}

/// `NvUtilizationDomainEx` (`Pack = 8`): `bIsPresent` word + percentage.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NvUtilizationDomainEx {
    present: u32,
    percentage: i32,
}

/// `NvDynamicPstatesInfoEx` (`Pack = 8`): 8 + 8 * 8 = 72 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct NvDynamicPstatesInfoEx {
    version: u32,
    flags: u32,
    utilization_domains: [NvUtilizationDomainEx; MAX_GPU_UTILIZATIONS],
}

/// Artifact's legacy `NvUtilizationDomain` (`Pack = 8`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NvUtilizationDomain {
    present: u32,
    percentage: i32,
    reserved: u64,
}

/// Artifact's legacy `NvDynamicPstatesInfo` (`Pack = 8`): 8 + 8 * 16 = 136 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct NvDynamicPstatesInfo {
    version: u32,
    flags: u32,
    utilization_domains: [NvUtilizationDomain; MAX_GPU_UTILIZATIONS],
}

const GPU_CLOCKS_VER: u32 = core::mem::size_of::<NvClocks>() as u32 | 0x2_0000;
const GPU_DYNAMIC_PSTATES_INFO_EX_VER: u32 =
    core::mem::size_of::<NvDynamicPstatesInfoEx>() as u32 | 0x1_0000;
const GPU_DYNAMIC_PSTATES_INFO_VER: u32 =
    core::mem::size_of::<NvDynamicPstatesInfo>() as u32 | 0x1_0000;

// A layout regression must fail here, not as INCOMPATIBLE_STRUCT_VERSION.
const _: () = assert!(core::mem::size_of::<NvClocks>() == 1156);
const _: () = assert!(core::mem::size_of::<NvUtilizationDomainEx>() == 8);
const _: () = assert!(core::mem::size_of::<NvDynamicPstatesInfoEx>() == 72);
const _: () = assert!(core::mem::size_of::<NvUtilizationDomain>() == 16);
const _: () = assert!(core::mem::size_of::<NvDynamicPstatesInfo>() == 136);
const _: () = assert!(GPU_CLOCKS_VER == 0x2_0484);
const _: () = assert!(GPU_DYNAMIC_PSTATES_INFO_EX_VER == 0x1_0048);
const _: () = assert!(GPU_DYNAMIC_PSTATES_INFO_VER == 0x1_0088);

impl NvClocks {
    fn zeroed_with_version() -> Self {
        Self {
            version: GPU_CLOCKS_VER,
            clock: [0; MAX_CLOCKS_PER_GPU],
        }
    }
}

impl NvDynamicPstatesInfoEx {
    fn zeroed_with_version() -> Self {
        Self {
            version: GPU_DYNAMIC_PSTATES_INFO_EX_VER,
            flags: 0,
            utilization_domains: [NvUtilizationDomainEx::default(); MAX_GPU_UTILIZATIONS],
        }
    }
}

impl NvDynamicPstatesInfo {
    fn zeroed_with_version() -> Self {
        Self {
            version: GPU_DYNAMIC_PSTATES_INFO_VER,
            flags: 0,
            utilization_domains: [NvUtilizationDomain::default(); MAX_GPU_UTILIZATIONS],
        }
    }
}

fn memory_clock_mhz(clocks: &[u32; MAX_CLOCKS_PER_GPU]) -> u32 {
    (clocks[MEMORY_CLOCK_INDEX] as f32 * 0.001_f32) as u32
}

fn core_clock_mhz(clocks: &[u32; MAX_CLOCKS_PER_GPU]) -> u32 {
    if clocks[CORE_CLOCK_HALF_INDEX] != 0 {
        (clocks[CORE_CLOCK_HALF_INDEX] as f32 * 0.0005_f32) as u32
    } else {
        (clocks[CORE_CLOCK_INDEX] as f32 * 0.001_f32) as u32
    }
}

/// EX outcome: `Some(None)` is a successful call with an absent domain and is
/// terminal; `None` means the caller may use the legacy fallback.
fn ex_result(status: i32, domain: NvUtilizationDomainEx) -> Option<Option<u8>> {
    (status == NVAPI_OK)
        .then(|| (domain.present & 1 != 0).then(|| domain.percentage.clamp(0, 100) as u8))
}

fn legacy_utilization(domain: NvUtilizationDomain) -> Option<u8> {
    (domain.present != 0).then(|| domain.percentage.clamp(0, 100) as u8)
}

fn gpu_display_name(name: &[u8; SHORT_STRING_MAX]) -> String {
    let end = name
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(name.len());
    let text = String::from_utf8_lossy(&name[..end]);
    format!("NVIDIA {}", text.trim())
}

fn driver_dll_name() -> &'static str {
    if cfg!(target_pointer_width = "64") {
        "nvapi64.dll"
    } else {
        "nvapi.dll"
    }
}

/// Take one sample on Windows; always [`Error::NotWindows`] elsewhere.
pub fn sample() -> Result<Vec<Reading>> {
    #[cfg(windows)]
    {
        native::sample()
    }
    #[cfg(not(windows))]
    {
        Err(Error::NotWindows)
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use core::ffi::{c_char, c_void};
    use std::sync::OnceLock;
    use windows::core::{s, PCSTR};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;
    type Initialize = unsafe extern "C" fn() -> i32;
    type EnumPhysicalGpus = unsafe extern "C" fn(*mut NvPhysicalGpuHandle, *mut u32) -> i32;
    type GetFullName = unsafe extern "C" fn(NvPhysicalGpuHandle, *mut c_char) -> i32;
    type GetAllClocks = unsafe extern "C" fn(NvPhysicalGpuHandle, *mut NvClocks) -> i32;
    type GetDynamicPstatesInfoEx =
        unsafe extern "C" fn(NvPhysicalGpuHandle, *mut NvDynamicPstatesInfoEx) -> i32;
    type GetDynamicPstatesInfo =
        unsafe extern "C" fn(NvPhysicalGpuHandle, *mut NvDynamicPstatesInfo) -> i32;

    #[derive(Clone, Debug)]
    enum InitError {
        DriverAbsent,
        Native(String),
    }

    impl InitError {
        fn as_error(&self) -> Error {
            match self {
                Self::DriverAbsent => Error::Unsupported(
                    "NVIDIA display driver NVAPI library is not available in System32",
                ),
                Self::Native(detail) => Error::Other(detail.clone()),
            }
        }
    }

    struct NvapiApi {
        enum_physical_gpus: EnumPhysicalGpus,
        get_full_name: Option<GetFullName>,
        get_all_clocks: Option<GetAllClocks>,
        get_dynamic_pstates_info_ex: Option<GetDynamicPstatesInfoEx>,
        get_dynamic_pstates_info: Option<GetDynamicPstatesInfo>,
    }

    impl NvapiApi {
        fn open() -> core::result::Result<Self, InitError> {
            let dll = driver_dll_name();
            let wide: Vec<u16> = dll.encode_utf16().chain(core::iter::once(0)).collect();

            // SAFETY: NUL-terminated wide path; System32-only search, and the
            // module is kept loaded for the process lifetime like the vendor's
            // static P/Invoke load so the cached pointers stay valid.
            let library = unsafe {
                LoadLibraryExW(
                    windows::core::PCWSTR(wide.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
            .map_err(|_| InitError::DriverAbsent)?;

            // SAFETY: nvapi_QueryInterface is the driver's documented export.
            let query: QueryInterface =
                unsafe { resolve_export(library, s!("nvapi_QueryInterface")) }.ok_or_else(
                    || {
                        InitError::Native(
                            "NVAPI library does not export nvapi_QueryInterface".to_owned(),
                        )
                    },
                )?;

            // SAFETY: 0x0150E828 is NvAPI_Initialize in the vendor table.
            let initialize: Initialize = unsafe { query_fn(query, NVAPI_INITIALIZE_ID) }
                .ok_or_else(|| {
                    InitError::Native("NvAPI_Initialize entry point is unavailable".to_owned())
                })?;

            // SAFETY: no arguments, NvStatus result, no hardware write.
            let status = unsafe { initialize() };
            if status != NVAPI_OK {
                return Err(InitError::Native(format!(
                    "NvAPI_Initialize failed with status {status}"
                )));
            }

            // SAFETY: each id comes from the vendor table and query_fn null-checks.
            let enum_physical_gpus: EnumPhysicalGpus = unsafe {
                query_fn(query, NVAPI_ENUM_PHYSICAL_GPUS_ID)
            }
            .ok_or_else(|| {
                InitError::Native("NvAPI_EnumPhysicalGPUs entry point is unavailable".to_owned())
            })?;
            // SAFETY: see above; optional readers degrade to None.
            let get_full_name = unsafe { query_fn(query, NVAPI_GPU_GET_FULL_NAME_ID) };
            // SAFETY: see above.
            let get_all_clocks = unsafe { query_fn(query, NVAPI_GPU_GET_ALL_CLOCKS_ID) };
            // SAFETY: see above.
            let get_dynamic_pstates_info_ex =
                unsafe { query_fn(query, NVAPI_GPU_GET_DYNAMIC_PSTATES_INFO_EX_ID) };
            // SAFETY: see above.
            let get_dynamic_pstates_info =
                unsafe { query_fn(query, NVAPI_GPU_GET_DYNAMIC_PSTATES_INFO_ID) };

            Ok(Self {
                enum_physical_gpus,
                get_full_name,
                get_all_clocks,
                get_dynamic_pstates_info_ex,
                get_dynamic_pstates_info,
            })
        }
    }

    unsafe fn resolve_export<T: Copy>(library: HMODULE, name: PCSTR) -> Option<T> {
        // SAFETY: library lives for the process; name is static and NUL-terminated.
        let address = unsafe { GetProcAddress(library, name) }?;
        // SAFETY: all NVAPI entry points are pointer-sized and C-ABI.
        Some(unsafe { core::mem::transmute_copy(&address) })
    }

    unsafe fn query_fn<T: Copy>(query: QueryInterface, id: u32) -> Option<T> {
        // SAFETY: driver query function; id is a known entry point.
        let pointer = unsafe { query(id) };
        if pointer.is_null() {
            return None;
        }
        // SAFETY: signature is selected by the caller; all are pointer-sized.
        Some(unsafe { core::mem::transmute_copy(&pointer) })
    }

    fn api() -> Result<&'static NvapiApi> {
        static API: OnceLock<core::result::Result<NvapiApi, InitError>> = OnceLock::new();
        match API.get_or_init(NvapiApi::open) {
            Ok(api) => Ok(api),
            Err(error) => Err(error.as_error()),
        }
    }

    pub(super) fn sample() -> Result<Vec<Reading>> {
        let api = api()?;

        let mut handles = [NvPhysicalGpuHandle::default(); MAX_PHYSICAL_GPUS];
        let mut count: u32 = 0;
        // SAFETY: room for the 64-handle ABI maximum; count is an out-parameter.
        let status = unsafe { (api.enum_physical_gpus)(handles.as_mut_ptr(), &mut count) };
        // NVAPI_NVIDIA_DEVICE_NOT_FOUND: the driver is installed without a visible GPU.
        if status == -6 {
            return Ok(Vec::new());
        }
        if status != NVAPI_OK {
            return Err(Error::Other(format!(
                "NvAPI_EnumPhysicalGPUs failed with status {status}"
            )));
        }

        let count = usize::try_from(count)
            .map_err(|_| Error::Other("NVAPI returned an invalid GPU count".to_owned()))?;
        if count > MAX_PHYSICAL_GPUS {
            return Err(Error::Other(format!(
                "NVAPI reported {count} physical GPUs, maximum is {MAX_PHYSICAL_GPUS}"
            )));
        }

        Ok(handles[..count]
            .iter()
            .map(|handle| read_gpu(api, *handle))
            .collect())
    }

    fn read_gpu(api: &'static NvapiApi, handle: NvPhysicalGpuHandle) -> Reading {
        let clocks = read_clocks(api, handle);
        Reading {
            name: read_name(api, handle),
            core_mhz: clocks.map(|(core, _)| core),
            memory_mhz: clocks.map(|(_, memory)| memory),
            utilization_percent: read_utilization(api, handle),
        }
    }

    fn read_name(api: &'static NvapiApi, handle: NvPhysicalGpuHandle) -> String {
        let Some(get_full_name) = api.get_full_name else {
            return "NVIDIA".to_owned();
        };
        let mut name = [0_u8; SHORT_STRING_MAX];
        // SAFETY: vendor delegate writes a 64-byte name buffer.
        let status = unsafe { get_full_name(handle, name.as_mut_ptr().cast::<c_char>()) };
        if status != NVAPI_OK {
            return "NVIDIA".to_owned();
        }
        gpu_display_name(&name)
    }

    fn read_clocks(api: &'static NvapiApi, handle: NvPhysicalGpuHandle) -> Option<(u32, u32)> {
        let get_all_clocks = api.get_all_clocks?;
        let mut clocks = NvClocks::zeroed_with_version();
        // SAFETY: exact C layout/version; handle came from enumeration.
        let status = unsafe { get_all_clocks(handle, &mut clocks) };
        (status == NVAPI_OK).then(|| {
            (
                core_clock_mhz(&clocks.clock),
                memory_clock_mhz(&clocks.clock),
            )
        })
    }

    fn read_utilization(api: &'static NvapiApi, handle: NvPhysicalGpuHandle) -> Option<u8> {
        if let Some(get_ex) = api.get_dynamic_pstates_info_ex {
            let mut info = NvDynamicPstatesInfoEx::zeroed_with_version();
            // SAFETY: exact C layout/version; handle came from enumeration.
            let status = unsafe { get_ex(handle, &mut info) };
            if let Some(result) = ex_result(status, info.utilization_domains[0]) {
                return result;
            }
        }

        let get_legacy = api.get_dynamic_pstates_info?;
        let mut info = NvDynamicPstatesInfo::zeroed_with_version();
        // SAFETY: exact artifact C layout/version; handle came from enumeration.
        let status = unsafe { get_legacy(handle, &mut info) };
        if status != NVAPI_OK {
            return None;
        }
        legacy_utilization(info.utilization_domains[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clocks_with(entries: &[(usize, u32)]) -> [u32; MAX_CLOCKS_PER_GPU] {
        let mut clocks = [0; MAX_CLOCKS_PER_GPU];
        for &(index, value) in entries {
            clocks[index] = value;
        }
        clocks
    }

    #[test]
    fn abi_layouts_and_versions_match_the_artifact() {
        assert_eq!(core::mem::size_of::<NvClocks>(), 1156);
        assert_eq!(GPU_CLOCKS_VER, 0x2_0484);
        assert_eq!(core::mem::size_of::<NvUtilizationDomainEx>(), 8);
        assert_eq!(core::mem::size_of::<NvDynamicPstatesInfoEx>(), 72);
        assert_eq!(GPU_DYNAMIC_PSTATES_INFO_EX_VER, 0x1_0048);
        assert_eq!(core::mem::size_of::<NvUtilizationDomain>(), 16);
        assert_eq!(core::mem::size_of::<NvDynamicPstatesInfo>(), 136);
        assert_eq!(GPU_DYNAMIC_PSTATES_INFO_VER, 0x1_0088);
    }

    #[test]
    fn clock_scaling_matches_msi_indices_and_truncation() {
        let clocks = clocks_with(&[
            (MEMORY_CLOCK_INDEX, 8_000_000),
            (CORE_CLOCK_HALF_INDEX, 3_000_000),
            (CORE_CLOCK_INDEX, 1_000_000),
        ]);
        assert_eq!(memory_clock_mhz(&clocks), 8_000);
        assert_eq!(core_clock_mhz(&clocks), 1_500);

        let fallback = clocks_with(&[(CORE_CLOCK_HALF_INDEX, 0), (CORE_CLOCK_INDEX, 2_500_000)]);
        assert_eq!(core_clock_mhz(&fallback), 2_500);

        // f32 1.999 -> 1 and 1.5005 -> 1, matching the vendor's `(int)` cast.
        assert_eq!(
            memory_clock_mhz(&clocks_with(&[(MEMORY_CLOCK_INDEX, 1_999)])),
            1
        );
        assert_eq!(
            core_clock_mhz(&clocks_with(&[(CORE_CLOCK_HALF_INDEX, 3_001)])),
            1
        );
    }

    #[test]
    fn ex_present_is_bit_zero_of_the_published_b_is_present_word() {
        let absent_with_reserved_bits = NvUtilizationDomainEx {
            present: 0b10,
            percentage: 42,
        };
        let present = NvUtilizationDomainEx {
            present: 1,
            percentage: 101,
        };
        assert_eq!(ex_result(NVAPI_OK, absent_with_reserved_bits), Some(None));
        assert_eq!(ex_result(NVAPI_OK, present), Some(Some(100)));
    }

    #[test]
    fn ex_failure_allows_the_legacy_fallback_but_success_does_not() {
        let domain = NvUtilizationDomain {
            present: 1,
            percentage: 37,
            reserved: 0,
        };
        assert_eq!(ex_result(-9, NvUtilizationDomainEx::default()), None);
        assert_eq!(legacy_utilization(domain), Some(37));
        assert_eq!(
            ex_result(NVAPI_OK, NvUtilizationDomainEx::default()),
            Some(None)
        );
    }

    #[test]
    fn zero_is_a_real_reading_and_absent_is_none() {
        assert_eq!(legacy_utilization(NvUtilizationDomain::default()), None);
        assert_eq!(
            legacy_utilization(NvUtilizationDomain {
                present: 1,
                percentage: 0,
                reserved: 0,
            }),
            Some(0)
        );
        assert_eq!(
            memory_clock_mhz(&clocks_with(&[(MEMORY_CLOCK_INDEX, 0)])),
            0
        );
    }

    #[test]
    fn gpu_name_uses_the_vendor_prefix_and_trim() {
        let mut name = [0_u8; SHORT_STRING_MAX];
        name[..12].copy_from_slice(b"  RTX 4070 \0");
        assert_eq!(gpu_display_name(&name), "NVIDIA RTX 4070");
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_sample_reports_not_windows() {
        assert!(matches!(sample(), Err(Error::NotWindows)));
    }
}
