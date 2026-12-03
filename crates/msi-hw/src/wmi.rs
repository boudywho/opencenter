//! Windows ACPI WMI transport.
//!
//! Implements exactly what `MSIWMIACPI2.WmiAcpiLib2` does, with the same
//! namespace, instance path, embedded parameter classes and method names:
//!
//! ```text
//! namespace : ROOT\WMI
//! instance  : MSI_ACPI.InstanceName='ACPI\PNP0C14\0_0'
//! in-params : Data = instance of Package_32 / Package_64  (property "Bytes": SAFEARRAY)
//! out-params: Data.Bytes[0] = Flag (1 = success), Data.Bytes[1..] = payload
//! ```
//!
//! No HTTP, no socket, no DNS: the only handle this module opens is a COM proxy to
//! the local WMI service.
#![allow(unsafe_code)]

use windows::core::{BSTR, ComInterface, PCWSTR};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VARENUM, VT_ARRAY, VT_UI1, VT_UNKNOWN,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_RETURN_WBEM_COMPLETE,
    WBEM_GENERIC_FLAG_TYPE,
};

use crate::error::{Abi, Error, Result};
use crate::regs::{Method, PACKAGE_32, PACKAGE_64, WMI_INSTANCE, WMI_NAMESPACE};
use crate::transport::EcBus;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

fn wmi_err(what: &str, e: windows::core::Error) -> Error {
    Error::Wmi(format!("{what}: {e}"))
}

fn varenum_or(a: VARENUM, b: VARENUM) -> VARENUM {
    VARENUM(a.0 | b.0)
}

/// Owns the COM apartment.
struct Com;

impl Com {
    fn init() -> Result<Com> {
        // SAFETY: standard COM initialisation; balanced by `CoUninitialize` in Drop.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .map_err(|e| wmi_err("CoInitializeEx", e))?;
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: paired with the successful CoInitializeEx in `init`.
        unsafe { CoUninitialize() };
    }
}

/// Live connection to `root\WMI` → `MSI_ACPI`.
pub struct WmiAcpi {
    _com: Com,
    services: IWbemServices,
    class: IWbemClassObject,
    package32: IWbemClassObject,
    package64: IWbemClassObject,
    instance_path: BSTR,
    abi: Abi,
    wmi_version: (u8, u8),
}

impl WmiAcpi {
    /// Connect and perform the version handshake (`Get_WMI`).
    pub fn connect() -> Result<WmiAcpi> {
        let com = Com::init()?;
        let locator: IWbemLocator = {
            // SAFETY: WbemLocator is the registered CLSID for the WMI locator.
            unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| wmi_err("CoCreateInstance(WbemLocator)", e))?
        };
        let services = {
            // SAFETY: all arguments are valid BSTRs / null; a local namespace needs no credentials.
            unsafe {
                locator.ConnectServer(
                    &BSTR::from(WMI_NAMESPACE),
                    &BSTR::from(""),
                    &BSTR::from(""),
                    &BSTR::from(""),
                    0,
                    &BSTR::from(""),
                    None,
                )
            }
            .map_err(|e| wmi_err("ConnectServer(ROOT\\WMI)", e))?
        };

        let class = get_class(&services, "MSI_ACPI")?;
        let package32 = get_class(&services, PACKAGE_32)?;
        let package64 = get_class(&services, PACKAGE_64)?;

        let mut acpi = WmiAcpi {
            _com: com,
            services,
            class,
            package32,
            package64,
            instance_path: BSTR::from(WMI_INSTANCE),
            abi: Abi::Legacy,
            wmi_version: (0, 0),
        };

        // Handshake: Get_WMI takes no in-parameter block.
        let bytes = acpi.invoke_raw(Method::GetWmi, None)?;
        let major = bytes.first().copied().unwrap_or(0);
        let minor = bytes.get(1).copied().unwrap_or(0);
        acpi.wmi_version = (major, minor);
        acpi.abi = Abi::from_major(major, minor);
        Ok(acpi)
    }

    pub fn wmi_version(&self) -> (u8, u8) {
        self.wmi_version
    }

    /// Build the embedded parameter object for this ABI.
    fn package(&mut self, len: usize) -> Result<&IWbemClassObject> {
        let use_64 = self.abi == Abi::V3 && len > 32 || len > 32;
        Ok(if use_64 {
            &self.package64
        } else {
            &self.package32
        })
    }

    fn invoke_raw(&mut self, method: Method, payload: Option<&[u8]>) -> Result<Vec<u8>> {
        let name = method.name();
        let wname = wide(name);

        let mut in_sig: Option<IWbemClassObject> = None;
        let mut out_sig: Option<IWbemClassObject> = None;
        // SAFETY: `wname` outlives the call; the two out-pointers are valid.
        unsafe {
            self.class
                .GetMethod(
                    PCWSTR::from_raw(wname.as_ptr()),
                    0,
                    &mut in_sig,
                    &mut out_sig,
                )
                .map_err(|e| wmi_err("IWbemClassObject::GetMethod", e))?;
        }
        let in_sig = in_sig.ok_or_else(|| Error::Wmi(format!("{name}: no in-parameter signature")))?;
        let in_params = {
            // SAFETY: plain factory call on a valid class object.
            unsafe { in_sig.SpawnInstance(0) }.map_err(|e| wmi_err("SpawnInstance(in)", e))?
        };

        if let Some(payload) = payload {
            let len = payload.len().max(1);
            let package = self.package(len)?;
            // SAFETY: factory call on a valid class object.
            let pkg = unsafe { package.SpawnInstance(0) }.map_err(|e| wmi_err("SpawnInstance(pkg)", e))?;
            // `Bytes` must be VT_ARRAY|VT_UI1 sized to the ABI's fixed block.
            let sa = make_safearray(payload)?;
            let var = array_variant(sa);
            let wbytes = wide("Bytes");
            // SAFETY: `pkg` is a freshly spawned instance, `var` a well-formed array variant.
            unsafe {
                pkg.Put(PCWSTR::from_raw(wbytes.as_ptr()), 0, &var, 0)
                    .map_err(|e| wmi_err("Put(Bytes)", e))?;
                // Ownership transfer for embedded objects is not guaranteed by the COM
                // contract; leaking this reference is preferable to a double release.
                core::mem::forget(var);
            }

            let unknown: windows::core::IUnknown = pkg
                .cast()
                .map_err(|e| wmi_err("cast Package -> IUnknown", e))?;
            let var_data = unknown_variant(unknown);
            let wdata = wide("Data");
            // SAFETY: `in_params` is a valid instance object.
            unsafe {
                in_params
                    .Put(PCWSTR::from_raw(wdata.as_ptr()), 0, &var_data, 0)
                    .map_err(|e| wmi_err("Put(Data)", e))?;
                core::mem::forget(var_data);
            }
        }

        let mut out: Option<IWbemClassObject> = None;
        // SAFETY: instance path and method name are valid BSTRs; out pointer is valid.
        unsafe {
            self.services.ExecMethod(
                &self.instance_path,
                &BSTR::from(name),
                WBEM_FLAG_RETURN_WBEM_COMPLETE as WBEM_GENERIC_FLAG_TYPE,
                None,
                &in_params,
                Some(&mut out),
                None,
            )
            .map_err(|e| wmi_err(&format!("ExecMethod({name})"), e))?;
        }
        let out = out.ok_or_else(|| Error::Wmi(format!("{name}: no out parameters")))?;
        extract_bytes(&out)
    }
}

impl EcBus for WmiAcpi {
    fn abi(&self) -> Abi {
        self.abi
    }

    fn call(&mut self, method: Method, param: u8, data: &[u8]) -> Result<Vec<u8>> {
        // The vendor sizes the package from the caller's buffer, not from the ABI
        // table, so `data.len()` is what decides Package_32 vs Package_64.
        let (buf, _big) = crate::wire::build(method, param, data, data.len());
        let out = self.invoke_raw(method, Some(&buf))?;
        crate::wire::split_reply(method, &out)
    }

    fn call_bare(&mut self, method: Method) -> Result<Vec<u8>> {
        let out = self.invoke_raw(method, None)?;
        crate::wire::split_reply(method, &out)
    }

    fn describe(&self) -> String {
        format!(
            "MSI_ACPI over root\\WMI (ABI {}, firmware-reported {}.{})",
            self.abi.major(),
            self.wmi_version.0,
            self.wmi_version.1
        )
    }
}

fn get_class(services: &IWbemServices, name: &str) -> Result<IWbemClassObject> {
    let mut out: Option<IWbemClassObject> = None;
    // SAFETY: valid BSTR + valid out pointer; the class lives in the connected namespace.
    unsafe {
        services
            .GetObject(
                &BSTR::from(name),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut out),
                None,
            )
            .map_err(|e| wmi_err(&format!("GetObject({name})"), e))?;
    }
    out.ok_or_else(|| Error::Wmi(format!("{name}: class not found")))
}

fn make_safearray(data: &[u8]) -> Result<*mut SAFEARRAY> {
    // SAFETY: standard SAFEARRAY creation for a byte vector.
    unsafe {
        let sa = SafeArrayCreateVector(VT_UI1, 0, data.len().max(1) as u32);
        if sa.is_null() {
            return Err(Error::Wmi("SafeArrayCreateVector failed".into()));
        }
        let mut ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        SafeArrayAccessData(sa, &mut ptr).map_err(|e| wmi_err("SafeArrayAccessData", e))?;
        core::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        SafeArrayUnaccessData(sa).map_err(|e| wmi_err("SafeArrayUnaccessData", e))?;
        Ok(sa)
    }
}

fn array_variant(sa: *mut SAFEARRAY) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: core::mem::ManuallyDrop::new(VARIANT_0_0 {
                vt: varenum_or(VT_ARRAY, VT_UI1),
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { parray: sa },
            }),
        },
    }
}

fn unknown_variant(obj: windows::core::IUnknown) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: core::mem::ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_UNKNOWN,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 {
                    punkVal: core::mem::ManuallyDrop::new(Some(obj)),
                },
            }),
        },
    }
}

fn copy_safearray(sa: *mut SAFEARRAY) -> Result<Vec<u8>> {
    // SAFETY: bounds and element type are validated by OleAut32 accessors.
    unsafe {
        let lbound = SafeArrayGetLBound(sa, 1).map_err(|e| wmi_err("SafeArrayGetLBound", e))?;
        let ubound = SafeArrayGetUBound(sa, 1).map_err(|e| wmi_err("SafeArrayGetUBound", e))?;
        let count = (ubound - lbound + 1).max(0) as usize;
        let mut ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        SafeArrayAccessData(sa, &mut ptr).map_err(|e| wmi_err("SafeArrayAccessData", e))?;
        let mut out = vec![0u8; count];
        if count > 0 && !ptr.is_null() {
            core::ptr::copy_nonoverlapping(ptr as *const u8, out.as_mut_ptr(), count);
        }
        SafeArrayUnaccessData(sa).map_err(|e| wmi_err("SafeArrayUnaccessData", e))?;
        Ok(out)
    }
}

/// Read `Data.Bytes` from an out-parameter object.
fn extract_bytes(out: &IWbemClassObject) -> Result<Vec<u8>> {
    let wdata = wide("Data");
    let mut var = VARIANT::default();
    // SAFETY: valid property name and valid VARIANT out-pointer.
    unsafe {
        out.Get(
            PCWSTR::from_raw(wdata.as_ptr()),
            0,
            &mut var,
            Some(core::ptr::null_mut()),
            Some(core::ptr::null_mut()),
        )
        .map_err(|e| wmi_err("Get(Data)", e))?;
    }

    // VT_UNKNOWN -> IWbemClassObject -> Bytes
    let dispatch = unsafe {
        if (*var.Anonymous.Anonymous).vt == VT_UNKNOWN {
            (*var.Anonymous.Anonymous).Anonymous.punkVal.as_ref().cloned()
        } else {
            None
        }
    };
    let Some(unknown) = dispatch else {
        return Err(Error::Wmi("out Data is not an embedded object".into()));
    };
    let obj: IWbemClassObject = unknown
        .cast()
        .map_err(|e| wmi_err("cast Data -> IWbemClassObject", e))?;

    let wbytes = wide("Bytes");
    let mut var2 = VARIANT::default();
    // SAFETY: as above.
    unsafe {
        obj.Get(
            PCWSTR::from_raw(wbytes.as_ptr()),
            0,
            &mut var2,
            Some(core::ptr::null_mut()),
            Some(core::ptr::null_mut()),
        )
        .map_err(|e| wmi_err("Get(Bytes)", e))?;
    }
    let sa = unsafe { (*var2.Anonymous.Anonymous).Anonymous.parray };
    if sa.is_null() {
        return Ok(Vec::new());
    }
    copy_safearray(sa)
}

/// Unused helper kept for completeness: convert a VARIANT_BOOL to bool.
#[allow(dead_code)]
fn vb(b: VARIANT_BOOL) -> bool {
    b.as_bool()
}
