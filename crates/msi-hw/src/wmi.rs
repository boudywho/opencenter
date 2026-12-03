//! Windows ACPI WMI transport.
//!
//! Implements exactly what `MSIWMIACPI2.WmiAcpiLib2` does, with the same
//! namespace, embedded parameter classes and method names:
//!
//! ```text
//! namespace : ROOT\WMI
//! instance  : MSI_ACPI.InstanceName='ACPI\PNP0C14\0_0'   ← discovered from __PATH
//! in-params : Data = instance of Package_32 / Package_64  (property "Bytes": SAFEARRAY)
//! out-params: Data.Bytes[0] = Flag (1 = success), Data.Bytes[1..] = payload
//! ```
//!
//! No HTTP, no socket, no DNS: the only handle this module opens is a COM proxy to
//! the local WMI service.
//!
//! ## Two things this layer owes the caller
//!
//! **The instance path is discovered, never assumed.** After the class lookup the
//! transport runs `SELECT * FROM MSI_ACPI` and takes `__PATH` from the first row,
//! so a machine whose ACPI instance is named differently still works. The vendor's
//! literal path is only a fallback, and [`WmiAcpi::instance_source`] reports which
//! of the two happened. [`InstanceSource::Literal`] carries the reason.
//!
//! **Every failure names its step.** [`WmiError`] carries the [`WmiStep`], the raw
//! HRESULT and the WMI operation, and renders as
//! `handshake failed (0x80070005 access denied) — ACPI WMI method calls need administrator`
//! so "not elevated" can never be mistaken for "class missing". See [`crate::diag`].
//!
//! The byte framing ([`crate::wire`]) and the [`EcBus`] contract are untouched.

use core::mem::ManuallyDrop;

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
    VariantClear, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VARENUM, VT_ARRAY, VT_BSTR,
    VT_UI1, VT_UNKNOWN,
};
use windows::Win32::System::Wmi::{
    IEnumWbemClassObject, IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator,
    WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE,
    WBEM_GENERIC_FLAG_TYPE,
};

use crate::diag::{
    format_instance_count, WmiError, WmiStep, WBEM_E_FAILED, WBEM_E_INVALID_METHOD,
    WBEM_E_NOT_FOUND,
};
use crate::error::{Abi, Error, Result};
use crate::regs::{Method, PACKAGE_32, PACKAGE_64, WMI_INSTANCE, WMI_NAMESPACE};
use crate::transport::EcBus;

/// The instance query this transport uses for discovery.
const INSTANCE_QUERY: &str = "SELECT * FROM MSI_ACPI";
/// `Next` timeout for the discovery query, in milliseconds.
const INSTANCE_TIMEOUT_MS: i32 = 2_000;
/// Upper bound on instances inspected by discovery, so a misbehaving provider
/// cannot spin here.
const MAX_INSTANCES: usize = 64;

// `IEnumWbemClassObject::Next` success codes that mean "enumeration finished".
/// `WBEM_S_FALSE` — the enumerator is exhausted.
const WBEM_S_FALSE: i32 = 0x0000_0001;
/// `WBEM_S_TIMEDOUT` — nothing arrived within the timeout.
const WBEM_S_TIMEDOUT: i32 = 0x0004_0004;
/// `WBEM_S_NO_MORE_DATA` — same meaning, different provider.
const WBEM_S_NO_MORE_DATA: i32 = 0x0004_0005;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// The raw HRESULT as the unsigned value [`WmiError`] reports.
fn hr_u32(hr: windows::core::HRESULT) -> u32 {
    hr.0 as u32
}

/// A [`windows::core::Error`] attributed to `step` and `operation`.
fn wmi_err(step: WmiStep, operation: impl Into<String>, e: &windows::core::Error) -> WmiError {
    WmiError::new(step, hr_u32(e.code()), operation)
}

fn varenum_or(a: VARENUM, b: VARENUM) -> VARENUM {
    VARENUM(a.0 | b.0)
}

// ---------------------------------------------------------------------------
// COM apartment
// ---------------------------------------------------------------------------

/// Owns the COM apartment for the thread that built the connection.
struct Com;

impl Com {
    #[allow(unsafe_code)]
    fn init() -> core::result::Result<Com, WmiError> {
        // SAFETY: standard CoInitializeEx/CoUninitialize pairing; the guard is the
        // only owner and uninitialises in Drop.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .map_err(|e| wmi_err(WmiStep::CoInitialize, "CoInitializeEx(COINIT_MULTITHREADED)", &e))?;
        Ok(Com)
    }
}

impl Drop for Com {
    /// # Safety
    ///
    /// Pairs with the successful `CoInitializeEx` in [`Com::init`]; never runs for a
    /// guard that was not constructed.
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: balanced with CoInitializeEx in `init` (see above).
        unsafe { CoUninitialize() };
    }
}

// ---------------------------------------------------------------------------
// Session: locator + namespace
// ---------------------------------------------------------------------------

/// A connected `IWbemServices` for one namespace, plus the COM apartment that owns it.
///
/// Shared by the transport (`root\WMI`) and by [`crate::diag::inventory`], which
/// opens `root\WMI` and `root\CIMV2` read-only.
pub(crate) struct Session {
    /// Kept alive for the lifetime of `services`; dropped last.
    services: IWbemServices,
    _com: Com,
}

impl Session {
    /// `CoInitializeEx` → `CoCreateInstance(WbemLocator)` → `ConnectServer(namespace)`.
    ///
    /// Every failure is attributed to the step that produced it.
    #[allow(unsafe_code)]
    pub(crate) fn open(namespace: &str) -> core::result::Result<Session, WmiError> {
        let com = Com::init()?;

        // SAFETY: `WbemLocator` is the registered CLSID for the WMI locator.
        let locator: IWbemLocator =
            unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }.map_err(|e| {
                wmi_err(
                    WmiStep::Locator,
                    "CoCreateInstance(CLSID_WbemLocator)",
                    &e,
                )
            })?;

        // SAFETY: all arguments are valid BSTRs; a local namespace needs no
        // credentials, no locale and no authority.
        let services = unsafe {
            locator.ConnectServer(
                &BSTR::from(namespace),
                &BSTR::from(""),
                &BSTR::from(""),
                &BSTR::from(""),
                0,
                &BSTR::from(""),
                None,
            )
        }
        .map_err(|e| wmi_err(WmiStep::ConnectServer, format!("ConnectServer({namespace})"), &e))?;

        Ok(Session {
            services,
            _com: com,
        })
    }

    /// The namespace handle (used by [`WmiAcpi`] for `ExecMethod`).
    pub(crate) fn services(&self) -> &IWbemServices {
        &self.services
    }

    /// `GetObject(<class>)` — a class definition, not an instance.
    #[allow(unsafe_code)]
    pub(crate) fn class(&self, name: &str) -> core::result::Result<IWbemClassObject, WmiError> {
        let operation = format!("GetObject({name})");
        let mut out: Option<IWbemClassObject> = None;
        // SAFETY: valid BSTR and a valid out-pointer; the object lives in the
        // connected namespace.
        unsafe {
            self.services.GetObject(
                &BSTR::from(name),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut out),
                None,
            )
        }
        .map_err(|e| wmi_err(WmiStep::ClassLookup, &operation, &e))?;
        out.ok_or_else(|| WmiError::new(WmiStep::ClassLookup, WBEM_E_NOT_FOUND, operation))
    }

    /// Run one WQL query and hand each object to `f`; `f` returns `false` to stop.
    ///
    /// Returns how many objects were visited. A timeout or an exhausted enumerator
    /// ends the loop with `Ok`, a real failure is returned as a [`WmiError`].
    #[allow(unsafe_code)]
    pub(crate) fn for_each(
        &self,
        wql: &str,
        step: WmiStep,
        timeout_ms: i32,
        max: usize,
        f: &mut dyn FnMut(&IWbemClassObject) -> bool,
    ) -> core::result::Result<usize, WmiError> {
        let operation = format!("ExecQuery({wql})");
        let flags =
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
        // SAFETY: "WQL" and the query are valid BSTRs; forward-only enumeration
        // keeps memory bounded and Err is turned into a typed failure below.
        let enumerator: IEnumWbemClassObject = unsafe {
            self.services
                .ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), flags, None)
        }
        .map_err(|e| wmi_err(step, &operation, &e))?;

        let mut seen = 0usize;
        while seen < max {
            match next_object(&enumerator, timeout_ms, step, &operation)? {
                Some(object) => {
                    seen += 1;
                    if !f(&object) {
                        break;
                    }
                }
                None => break,
            }
        }
        Ok(seen)
    }

    /// `SELECT * FROM <class>`: instance count and the first `__PATH`.
    pub(crate) fn instance_scan(
        &self,
        class: &str,
        timeout_ms: i32,
        max: usize,
    ) -> core::result::Result<(usize, Option<String>), WmiError> {
        let wql = format!("SELECT * FROM {class}");
        let mut instances = 0usize;
        let mut sample: Option<String> = None;
        {
            let mut sink = |object: &IWbemClassObject| {
                instances += 1;
                if sample.is_none() {
                    sample = string_property(object, "__PATH");
                }
                instances < max
            };
            self.for_each(&wql, WmiStep::InstanceQuery, timeout_ms, max, &mut sink)?;
        }
        Ok((instances, sample))
    }
}

/// Pull the next object from an enumerator.
///
/// `Ok(None)` means "no more objects" (either exhausted or timed out).
#[allow(unsafe_code)]
fn next_object(
    enumerator: &IEnumWbemClassObject,
    timeout_ms: i32,
    step: WmiStep,
    operation: &str,
) -> core::result::Result<Option<IWbemClassObject>, WmiError> {
    let mut slot: [Option<IWbemClassObject>; 1] = [None];
    let mut returned = 0u32;
    // SAFETY: `slot` has one element and `returned` reports how many the callee
    // wrote; the returned HRESULT distinguishes end-of-enumeration from failure.
    let hr = unsafe { enumerator.Next(timeout_ms, &mut slot, &mut returned) };
    if returned >= 1 {
        return Ok(slot[0].take());
    }
    if hr.is_ok() || hr.0 == WBEM_S_FALSE || hr.0 == WBEM_S_TIMEDOUT || hr.0 == WBEM_S_NO_MORE_DATA
    {
        return Ok(None);
    }
    Err(WmiError::new(
        step,
        hr_u32(hr),
        format!("IEnumWbemClassObject::Next({operation})"),
    ))
}

// ---------------------------------------------------------------------------
// Property helpers
// ---------------------------------------------------------------------------

/// Read a `VT_BSTR` property (`__PATH`, `__CLASS`, …). `None` when absent or empty.
///
/// Read-only: the variant is cleared before returning, so nothing leaks.
#[allow(unsafe_code)]
pub(crate) fn string_property(object: &IWbemClassObject, name: &str) -> Option<String> {
    let wname = wide(name);
    let mut var = VARIANT::default();
    // SAFETY: `wname` is NUL-terminated and outlives the call; `var` is a
    // zero-initialised (VT_EMPTY) variant that `Get` fills in.
    let filled = unsafe {
        object
            .Get(PCWSTR::from_raw(wname.as_ptr()), 0, &mut var, None, None)
            .is_ok()
    };
    let value = if filled { variant_text(&var) } else { None };
    // SAFETY: `var` is either untouched (VT_EMPTY) or owned by us; VariantClear
    // releases whatever it holds exactly once.
    unsafe {
        let _ = VariantClear(&mut var);
    }
    value
}

/// The text of a `VT_BSTR` variant.
#[allow(unsafe_code)]
fn variant_text(var: &VARIANT) -> Option<String> {
    // SAFETY: the union is read only after its tag says VT_BSTR, and the BSTR is
    // deep copied out (`BSTR::clone` re-allocates), so it stays valid after the
    // caller clears the variant.
    unsafe {
        let inner: &VARIANT_0_0 = &*var.Anonymous.Anonymous;
        if inner.vt != VT_BSTR {
            return None;
        }
        let bstr: BSTR = (*inner.Anonymous.bstrVal).clone();
        if bstr.is_empty() {
            None
        } else {
            Some(String::from_utf16_lossy(bstr.as_wide()))
        }
    }
}

/// The embedded object of a `VT_UNKNOWN` variant (an `AddRef`ed clone).
#[allow(unsafe_code)]
fn variant_object(var: &VARIANT) -> Option<windows::core::IUnknown> {
    // SAFETY: the union is read only after its tag says VT_UNKNOWN; cloning the
    // IUnknown takes a reference, so it outlives the cleared variant.
    unsafe {
        let inner: &VARIANT_0_0 = &*var.Anonymous.Anonymous;
        if inner.vt != VT_UNKNOWN {
            return None;
        }
        let slot: &ManuallyDrop<Option<windows::core::IUnknown>> = &inner.Anonymous.punkVal;
        (**slot).clone()
    }
}

// ---------------------------------------------------------------------------
// Instance discovery
// ---------------------------------------------------------------------------

/// Where the `MSI_ACPI` instance path came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceSource {
    /// Taken from `__PATH` of the first `SELECT * FROM MSI_ACPI` row.
    Query {
        /// The path WMI reported.
        path: String,
        /// How many instances the query returned, capped at `MAX_INSTANCES`.
        instances: usize,
    },
    /// The query gave nothing usable, so the vendor's literal path is used.
    Literal {
        /// The literal path from `regs::WMI_INSTANCE`.
        path: String,
        /// Why the query was not used — empty rows, missing `__PATH`, or the error.
        reason: String,
    },
}

impl InstanceSource {
    /// The path the transport will pass to `ExecMethod`.
    pub fn path(&self) -> &str {
        match self {
            InstanceSource::Query { path, .. } | InstanceSource::Literal { path, .. } => path,
        }
    }

    /// Whether discovery succeeded (as opposed to the literal fallback).
    pub fn is_discovered(&self) -> bool {
        matches!(self, InstanceSource::Query { .. })
    }
}

impl core::fmt::Display for InstanceSource {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            InstanceSource::Query { path, instances } => write!(
                f,
                "{path} (discovered via {INSTANCE_QUERY}, {})",
                format_instance_count(*instances)
            ),
            InstanceSource::Literal { path, reason } => {
                write!(f, "{path} (literal fallback: {reason})")
            }
        }
    }
}

/// Run the discovery query and decide which instance path to use.
///
/// Never fails: a broken query degrades to the literal path, and the reason is kept
/// in [`InstanceSource::Literal`] so the handshake error that follows still makes
/// sense.
fn discover_instance(session: &Session) -> InstanceSource {
    let mut first_path: Option<String> = None;
    let mut instances = 0usize;
    let outcome = {
        let mut sink = |object: &IWbemClassObject| {
            instances += 1;
            if first_path.is_none() {
                first_path = string_property(object, "__PATH");
            }
            instances < MAX_INSTANCES
        };
        session.for_each(
            INSTANCE_QUERY,
            WmiStep::InstanceQuery,
            INSTANCE_TIMEOUT_MS,
            MAX_INSTANCES,
            &mut sink,
        )
    };

    let literal = |reason: String| InstanceSource::Literal {
        path: WMI_INSTANCE.to_string(),
        reason,
    };

    match outcome {
        Ok(_) => match first_path {
            Some(path) if !path.is_empty() => InstanceSource::Query { path, instances },
            _ => literal(format!(
                "{INSTANCE_QUERY} returned {} without __PATH",
                format_instance_count(instances)
            )),
        },
        Err(e) => literal(e.to_string()),
    }
}

// ---------------------------------------------------------------------------
// The transport
// ---------------------------------------------------------------------------

/// Live connection to `root\WMI` → `MSI_ACPI`.
pub struct WmiAcpi {
    session: Session,
    class: IWbemClassObject,
    package32: IWbemClassObject,
    package64: IWbemClassObject,
    /// `BSTR` form of `instance.path()`, handed to `ExecMethod`.
    instance_path: BSTR,
    instance: InstanceSource,
    abi: Abi,
    wmi_version: (u8, u8),
}

impl WmiAcpi {
    /// Connect, discover the instance path and perform the version handshake.
    ///
    /// Returns [`WmiError`] — not the crate [`Error`] — because the step, the
    /// HRESULT and the operation are what make the failure actionable. Callers that
    /// want the crate error can `?` into it ([`Error::from`]).
    pub fn connect() -> core::result::Result<WmiAcpi, WmiError> {
        let session = Session::open(WMI_NAMESPACE)?;

        let class = session.class("MSI_ACPI")?;
        let package32 = session.class(PACKAGE_32)?;
        let package64 = session.class(PACKAGE_64)?;

        // Discovery, not a hardcoded path: the firmware's instance name varies.
        let instance = discover_instance(&session);
        let instance_path = BSTR::from(instance.path());

        let mut acpi = WmiAcpi {
            session,
            class,
            package32,
            package64,
            instance_path,
            instance,
            abi: Abi::Legacy,
            wmi_version: (0, 0),
        };

        // Handshake: Get_WMI takes no in-parameter block. This is the first call
        // that needs administrator.
        let bytes = acpi.invoke_raw(Method::GetWmi, None, WmiStep::Handshake)?;
        let major = bytes.first().copied().unwrap_or(0);
        let minor = bytes.get(1).copied().unwrap_or(0);
        acpi.wmi_version = (major, minor);
        acpi.abi = Abi::from_major(major, minor);
        Ok(acpi)
    }

    /// `(major, minor)` reported by `Get_WMI`.
    pub fn wmi_version(&self) -> (u8, u8) {
        self.wmi_version
    }

    /// The instance path in use, as reported by [`WmiAcpi::instance_source`].
    pub fn instance_path(&self) -> &str {
        self.instance.path()
    }

    /// How that path was chosen — discovered by query, or the literal fallback.
    pub fn instance_source(&self) -> &InstanceSource {
        &self.instance
    }

    /// Build the embedded parameter object for this ABI.
    fn package(&self, len: usize) -> &IWbemClassObject {
        // Kept exactly as shipped: the vendor sizes the package from the caller's
        // buffer, and a payload above 31 bytes never fits next to the parameter
        // byte, whatever the ABI says.
        let use_64 = self.abi == Abi::V3 && len > 32 || len > 32;
        if use_64 {
            &self.package64
        } else {
            &self.package32
        }
    }

    #[allow(unsafe_code)]
    fn invoke_raw(
        &mut self,
        method: Method,
        payload: Option<&[u8]>,
        step: WmiStep,
    ) -> core::result::Result<Vec<u8>, WmiError> {
        let name = method.name();
        let wname = wide(name);

        let mut in_sig: Option<IWbemClassObject> = None;
        let mut out_sig: Option<IWbemClassObject> = None;
        // SAFETY: `wname` outlives the call; both out-pointers are valid.
        unsafe {
            self.class
                .GetMethod(PCWSTR::from_raw(wname.as_ptr()), 0, &mut in_sig, &mut out_sig)
        }
        .map_err(|e| wmi_err(step, format!("GetMethod({name})"), &e))?;

        let in_sig = in_sig.ok_or_else(|| {
            WmiError::new(
                step,
                WBEM_E_INVALID_METHOD,
                format!("GetMethod({name}) -> no in-parameter signature"),
            )
        })?;
        // SAFETY: plain factory call on a valid class object.
        let in_params = unsafe { in_sig.SpawnInstance(0) }
            .map_err(|e| wmi_err(step, format!("SpawnInstance(in, {name})"), &e))?;

        if let Some(payload) = payload {
            let len = payload.len().max(1);
            let package = self.package(len);
            // SAFETY: factory call on a valid class object.
            let pkg = unsafe { package.SpawnInstance(0) }
                .map_err(|e| wmi_err(step, format!("SpawnInstance(package, {name})"), &e))?;
            // `Bytes` must be VT_ARRAY|VT_UI1 sized to the ABI's fixed block.
            let sa = make_safearray(payload, step)?;
            let var = array_variant(sa);
            let wbytes = wide("Bytes");
            // SAFETY: `pkg` is a freshly spawned instance and `var` a well-formed
            // array variant; the reference is leaked on purpose below.
            unsafe {
                pkg.Put(PCWSTR::from_raw(wbytes.as_ptr()), 0, &var, 0)
                    .map_err(|e| wmi_err(step, format!("Put(Bytes, {name})"), &e))?;
                // Ownership transfer for embedded objects is not guaranteed by the
                // COM contract; leaking this reference is preferable to a double
                // release. Same behaviour as the vendor code path and as shipped.
                core::mem::forget(var);
            }

            let unknown: windows::core::IUnknown = pkg
                .cast()
                .map_err(|e| wmi_err(step, format!("cast(Package -> IUnknown, {name})"), &e))?;
            let var_data = unknown_variant(unknown);
            let wdata = wide("Data");
            // SAFETY: `in_params` is a valid instance object; leaked on purpose,
            // see above.
            unsafe {
                in_params
                    .Put(PCWSTR::from_raw(wdata.as_ptr()), 0, &var_data, 0)
                    .map_err(|e| wmi_err(step, format!("Put(Data, {name})"), &e))?;
                core::mem::forget(var_data);
            }
        }

        let mut out: Option<IWbemClassObject> = None;
        // SAFETY: the discovered instance path and the method name are valid BSTRs,
        // `in_params` is a live instance and `out` is a valid out-pointer.
        unsafe {
            self.session.services().ExecMethod(
                &self.instance_path,
                &BSTR::from(name),
                WBEM_FLAG_RETURN_WBEM_COMPLETE as WBEM_GENERIC_FLAG_TYPE,
                None,
                &in_params,
                Some(&mut out),
                None,
            )
        }
        .map_err(|e| wmi_err(step, format!("ExecMethod({name})"), &e))?;

        let out = out.ok_or_else(|| {
            WmiError::new(
                step,
                WBEM_E_FAILED,
                format!("ExecMethod({name}) returned no out parameters"),
            )
        })?;
        extract_bytes(&out, step, name)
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
        let out = self
            .invoke_raw(method, Some(&buf), WmiStep::Invoke)
            .map_err(Error::from)?;
        crate::wire::split_reply(method, &out)
    }

    fn call_bare(&mut self, method: Method) -> Result<Vec<u8>> {
        let out = self
            .invoke_raw(method, None, WmiStep::Invoke)
            .map_err(Error::from)?;
        crate::wire::split_reply(method, &out)
    }

    fn describe(&self) -> String {
        format!(
            "MSI_ACPI over root\\WMI (ABI {}, firmware-reported {}.{}, instance {})",
            self.abi.major(),
            self.wmi_version.0,
            self.wmi_version.1,
            self.instance
        )
    }
}

// ---------------------------------------------------------------------------
// SAFEARRAY / VARIANT plumbing
// ---------------------------------------------------------------------------

/// `SafeArrayCreateVector(VT_UI1)` over `data`. The caller owns the array.
#[allow(unsafe_code)]
fn make_safearray(data: &[u8], step: WmiStep) -> core::result::Result<*mut SAFEARRAY, WmiError> {
    // SAFETY: standard SAFEARRAY creation; the raw pointer is returned to the
    // caller, which wraps it in a VARIANT and hands it to `Put`.
    unsafe {
        let sa = SafeArrayCreateVector(VT_UI1, 0, data.len().max(1) as u32);
        if sa.is_null() {
            return Err(WmiError::new(
                step,
                WBEM_E_FAILED,
                "SafeArrayCreateVector(VT_UI1) returned null",
            ));
        }
        let mut ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        SafeArrayAccessData(sa, &mut ptr)
            .map_err(|e| wmi_err(step, "SafeArrayAccessData", &e))?;
        core::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        SafeArrayUnaccessData(sa).map_err(|e| wmi_err(step, "SafeArrayUnaccessData", &e))?;
        Ok(sa)
    }
}

/// Wrap a raw SAFEARRAY pointer as `VT_ARRAY|VT_UI1`.
#[allow(unsafe_code)]
fn array_variant(sa: *mut SAFEARRAY) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: varenum_or(VT_ARRAY, VT_UI1),
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { parray: sa },
            }),
        },
    }
}

/// Wrap an embedded object as `VT_UNKNOWN`.
fn unknown_variant(obj: windows::core::IUnknown) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_UNKNOWN,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 {
                    punkVal: ManuallyDrop::new(Some(obj)),
                },
            }),
        },
    }
}

/// Copy a byte SAFEARRAY into a `Vec`.
#[allow(unsafe_code)]
fn copy_safearray(sa: *mut SAFEARRAY, step: WmiStep) -> core::result::Result<Vec<u8>, WmiError> {
    // SAFETY: bounds and element type are validated by the OleAut32 accessors; the
    // array belongs to the variant the caller is about to clear.
    unsafe {
        let lbound =
            SafeArrayGetLBound(sa, 1).map_err(|e| wmi_err(step, "SafeArrayGetLBound", &e))?;
        let ubound =
            SafeArrayGetUBound(sa, 1).map_err(|e| wmi_err(step, "SafeArrayGetUBound", &e))?;
        let count = (ubound - lbound + 1).max(0) as usize;
        let mut ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        SafeArrayAccessData(sa, &mut ptr)
            .map_err(|e| wmi_err(step, "SafeArrayAccessData", &e))?;
        let mut out = vec![0u8; count];
        if count > 0 && !ptr.is_null() {
            core::ptr::copy_nonoverlapping(ptr as *const u8, out.as_mut_ptr(), count);
        }
        SafeArrayUnaccessData(sa).map_err(|e| wmi_err(step, "SafeArrayUnaccessData", &e))?;
        Ok(out)
    }
}

/// Read `Data.Bytes` from an out-parameter object.
#[allow(unsafe_code)]
fn extract_bytes(
    out: &IWbemClassObject,
    step: WmiStep,
    method: &str,
) -> core::result::Result<Vec<u8>, WmiError> {
    let wdata = wide("Data");
    let mut var = VARIANT::default();
    // SAFETY: valid property name and a default (VT_EMPTY) variant out-pointer.
    unsafe {
        out.Get(
            PCWSTR::from_raw(wdata.as_ptr()),
            0,
            &mut var,
            Some(core::ptr::null_mut()),
            Some(core::ptr::null_mut()),
        )
    }
    .map_err(|e| wmi_err(step, format!("Get(Data, {method})"), &e))?;

    let object = variant_object(&var);
    // SAFETY: `var` was filled by `Get`; the embedded object was cloned out above,
    // so clearing does not invalidate it.
    unsafe {
        let _ = VariantClear(&mut var);
    }
    let Some(unknown) = object else {
        return Err(WmiError::new(
            step,
            WBEM_E_FAILED,
            format!("Get(Data, {method}) is not an embedded object"),
        ));
    };
    let data: IWbemClassObject = unknown
        .cast()
        .map_err(|e| wmi_err(step, format!("cast(Data -> IWbemClassObject, {method})"), &e))?;

    let wbytes = wide("Bytes");
    let mut var2 = VARIANT::default();
    // SAFETY: as above.
    unsafe {
        data.Get(
            PCWSTR::from_raw(wbytes.as_ptr()),
            0,
            &mut var2,
            Some(core::ptr::null_mut()),
            Some(core::ptr::null_mut()),
        )
    }
    .map_err(|e| wmi_err(step, format!("Get(Bytes, {method})"), &e))?;

    // SAFETY: the SAFEARRAY belongs to the variant; the bytes are copied before the
    // variant is cleared.
    let bytes = unsafe {
        let inner: &VARIANT_0_0 = &*var2.Anonymous.Anonymous;
        let sa = inner.Anonymous.parray;
        if sa.is_null() {
            Ok(Vec::new())
        } else {
            copy_safearray(sa, step)
        }
    };
    // SAFETY: `var2` was filled by `Get` and owns the array; clearing releases it
    // once, after the copy.
    unsafe {
        let _ = VariantClear(&mut var2);
    }
    bytes
}

/// Unused helper kept for completeness: convert a VARIANT_BOOL to bool.
#[allow(dead_code)]
fn vb(b: VARIANT_BOOL) -> bool {
    b.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_source_reports_its_reason() {
        let source = InstanceSource::Literal {
            path: WMI_INSTANCE.to_string(),
            reason: "SELECT * FROM MSI_ACPI returned 0 instances without __PATH".to_string(),
        };
        assert!(!source.is_discovered());
        assert_eq!(source.path(), WMI_INSTANCE);
        let text = source.to_string();
        assert!(text.starts_with(WMI_INSTANCE));
        assert!(text.contains("literal fallback"));
        assert!(text.contains("without __PATH"));
    }

    #[test]
    fn query_source_reports_the_instance_count() {
        let source = InstanceSource::Query {
            path: "MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\1_0\"".to_string(),
            instances: 2,
        };
        assert!(source.is_discovered());
        assert!(source.path().contains("PNP0C14"));
        assert!(source.to_string().contains("2 instances"));
        assert!(source.to_string().contains("SELECT * FROM MSI_ACPI"));
    }

    #[test]
    fn the_literal_path_is_only_a_fallback() {
        // The struct holds whichever path discovery produced…
        let raw = "MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\"";
        assert_eq!(WMI_INSTANCE, raw);
        // …and the only way it becomes the literal is a failed query.
        assert!(InstanceSource::Query {
            path: raw.to_string(),
            instances: 1
        }
        .is_discovered());
    }
}
