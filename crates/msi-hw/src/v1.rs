//! Legacy (`WmiMajorVersion < 2`) MSI ACPI-WMI transport — **property interface**.
//!
//! When `MSI_ACPI` is absent, or its `Get_WMI` reports major < 2, MSI ships a second,
//! much older interface: six classes in `root\WMI` (`MSI_System`, `MSI_AP`, `MSI_CPU`,
//! `MSI_VGA`, `MSI_Device`, `MSI_Software`), each with many instances and a single
//! byte-sized property named after the class, addressed by enumeration ordinal.
//!
//! This module turns that into the same [`EcBus`] the modern transport implements, so
//! `profile.rs`, `power.rs`, `fan.rs`, `battery.rs`, `keyboard.rs`, `telemetry.rs` and
//! `gpu.rs` run unchanged:
//!
//! ```text
//! GetTemperature(0)      <- MSI_CPU:1 + MSI_VGA:1        -> [cpu, gpu, 0]
//! GetTemperature(1)      <- MSI_CPU:4..9                 -> 8-byte curve block
//! GetTemperature(2)      <- MSI_VGA:4..9                 -> 8-byte curve block
//! GetFan(0)              <- MSI_AP:2..5                  -> 8-byte tach block
//! GetFan(1|2)            <- MSI_CPU|VGA:11..16           -> 8-byte duty block
//! SetFan(1|2)            -> MSI_CPU|VGA:11..16
//! Get_Data/Set_Data(off) -> the instance listed in `v1_map::EC_ROUTES`
//! everything else        -> Error::Unsupported, naming the missing evidence
//! ```
//!
//! Every mapping is a row in [`crate::v1_map`], which carries a `file:line` into
//! `analysis/decompiled/`. Offsets with no traced legacy mechanism return
//! [`Error::Unsupported`] rather than a guessed value — see `v1_map::BLOCKED`.
//!
//! Nothing here executes an MSI binary: the only handle opened is a COM proxy to the
//! local WMI service.
#![allow(unsafe_code)]

use crate::error::{Abi, Error, Result};
use crate::regs::Method;
use crate::transport::EcBus;
use crate::v1_map::{
    self, Class, Target, CPU_TACH_ORDINALS, CPU_TEMP_ORDINAL, CURVE_BLOCK_LEN,
    CURVE_DUTY_BLOCK_OFFSETS, CURVE_DUTY_ORDINALS, CURVE_TEMP_BLOCK_OFFSETS,
    CURVE_TEMP_ORDINALS, GPU_TACH_ORDINALS, GPU_TEMP_ORDINAL, TEMP_BLOCK_LEN,
};

// ---------------------------------------------------------------------------
// Pure translation helpers (no COM, no WMI, fully unit-tested)
// ---------------------------------------------------------------------------

/// Build the `Get_Temperature(0)` reply: `[cpu, gpu, 0]`.
///
/// Layout cited from `API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:1300-1305`
/// (`Data[0]` = CPU °C, `Data[1]` = dGPU °C, `Data[2]` read then discarded).
/// The legacy interface has no third byte, so it is synthesised as `0`, which the
/// consumer already treats as "sensor not present" (`:1334-1338`, `:2217-2221`).
pub fn temp_block(cpu: u8, gpu: u8) -> [u8; TEMP_BLOCK_LEN] {
    [cpu, gpu, 0]
}

/// Place six fan-curve temperatures into the modern `Get_Temperature(1|2)` layout.
///
/// The six values occupy bytes `[0],[3],[4],[5],[6],[7]`; bytes 1 and 2 are unused
/// (`API_NB_BaseModule/API_Base_Module/UserScenario.cs:807-816`). They are written as
/// `0`, exactly the "unused" value the vendor's own read-back ignores.
pub fn curve_temp_block(values: &[u8]) -> [u8; CURVE_BLOCK_LEN] {
    let mut block = [0u8; CURVE_BLOCK_LEN];
    for (slot, value) in CURVE_TEMP_BLOCK_OFFSETS.iter().zip(values.iter()) {
        block[*slot] = *value;
    }
    block
}

/// Place six fan-curve duties into the modern `Get_Fan(1|2)` layout: bytes `[1]..=[6]`.
///
/// Bytes 0 and 7 stay `0`: the vendor never assigns a meaning to them
/// (`UserScenario.cs:3638-3695` preserves them untouched), and the legacy property
/// instances do not carry them, so they are reported as "not available" instead of
/// being given an invented value.
pub fn curve_duty_block(values: &[u8]) -> [u8; CURVE_BLOCK_LEN] {
    let mut block = [0u8; CURVE_BLOCK_LEN];
    for (slot, value) in CURVE_DUTY_BLOCK_OFFSETS.iter().zip(values.iter()) {
        block[*slot] = *value;
    }
    block
}

/// Build the `Get_Fan(0)` reply from the two tachometer pairs the legacy class carries.
///
/// `MSI_AP` only has the CPU pair (ordinals 2,3) and the GPU pair (ordinals 4,5)
/// (`API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2073-2105`). Slots 3 and 4 are
/// zero-filled, which [`crate::telemetry::FanPresence`] reports as *absent* — the vendor
/// reads fans 3/4 from a kernel-driver EC read instead (`:2117`, `:2128`), so there is
/// nothing here to report.
pub fn tach_block(cpu: (u8, u8), gpu: (u8, u8)) -> [u8; CURVE_BLOCK_LEN] {
    [cpu.0, cpu.1, gpu.0, gpu.1, 0, 0, 0, 0]
}

/// The six property writes a `Set_Fan(1|2)` becomes, as `(ordinal, duty)`.
///
/// Only block bytes `1..=6` travel to the properties (`UserScenario.cs:3737-3763`);
/// the vendor's own legacy write never touches anything else.
pub fn duty_writes(data: &[u8]) -> Result<[(u16, u8); 6]> {
    if data.len() < CURVE_BLOCK_LEN {
        return Err(Error::ShortBlock {
            method: "Set_Fan",
            expected: CURVE_BLOCK_LEN,
            got: data.len(),
        });
    }
    let mut out = [(0u16, 0u8); 6];
    for (i, slot) in CURVE_DUTY_BLOCK_OFFSETS.iter().enumerate() {
        out[i] = (CURVE_DUTY_ORDINALS[i], data[*slot]);
    }
    Ok(out)
}

/// Extract the six curve temperatures back out of a synthesised block (round-trip aid
/// used by tests and by `describe()` diagnostics).
pub fn decode_curve_temps(block: &[u8; CURVE_BLOCK_LEN]) -> [u8; 6] {
    let mut out = [0u8; 6];
    for (i, slot) in CURVE_TEMP_BLOCK_OFFSETS.iter().enumerate() {
        out[i] = block[*slot];
    }
    out
}

/// `true` when this byte starts a fan-curve duty pair the legacy class can serve.
pub fn is_curve_param(param: u8) -> bool {
    param == 1 || param == 2
}

// ---------------------------------------------------------------------------
// Port abstraction: the only part that touches WMI
// ---------------------------------------------------------------------------

/// One property read/write, addressed the way the vendor addresses it.
///
/// Implemented by the COM transport in [`WinPort`] and by [`MockPort`] in tests, so
/// every byte the transport would send can be asserted without Windows.
pub trait V1Port {
    /// Read `class[index].<property>` as a byte.
    fn read_instance(&mut self, class: Class, index: u16) -> Result<u8>;
    /// Write `class[index].<property>`.
    fn write_instance(&mut self, class: Class, index: u16, value: u8) -> Result<()>;
}

/// The legacy transport, generic over the property port.
///
/// [`V1Wmi`] is this type bound to the real COM port.
pub struct V1Bus<P: V1Port> {
    port: P,
}

impl<P: V1Port> V1Bus<P> {
    pub fn new(port: P) -> V1Bus<P> {
        V1Bus { port }
    }

    /// Borrow the port (used by probe/diagnostics).
    pub fn port(&self) -> &P {
        &self.port
    }

    fn read(&mut self, class: Class, index: u16) -> Result<u8> {
        self.port.read_instance(class, index)
    }

    /// `Get_Temperature(param)`, synthesised from the property instances.
    fn temperature(&mut self, param: u8) -> Result<Vec<u8>> {
        match param {
            0 => {
                let cpu = self.read(Class::Cpu, CPU_TEMP_ORDINAL)?;
                // A machine without a discrete GPU simply has no `MSI_VGA` instance;
                // the vendor reports "N/A" there (`:2176-2178`), which the consumer
                // already encodes as `0`.
                let gpu = self.read(Class::Vga, GPU_TEMP_ORDINAL).unwrap_or(0);
                Ok(temp_block(cpu, gpu).to_vec())
            }
            p if is_curve_param(p) => {
                let class = if p == 1 { Class::Cpu } else { Class::Vga };
                let mut values = [0u8; 6];
                for (i, ord) in CURVE_TEMP_ORDINALS.iter().enumerate() {
                    values[i] = self.read(class, *ord)?;
                }
                Ok(curve_temp_block(&values).to_vec())
            }
            _ => Err(Error::Unsupported(
                "Get_Temperature: only param 0 (CPU/GPU) and 1|2 (curve breakpoints) exist on \
                 the legacy interface (API_Monitor/PerformanceMonitor.cs:1300-1305, \
                 API_NB_BaseModule/API_Base_Module/UserScenario.cs:807-816)",
            )),
        }
    }

    /// `Get_Fan(param)`.
    fn fan(&mut self, param: u8) -> Result<Vec<u8>> {
        match param {
            0 => {
                let cpu_hi = self.read(Class::Ap, CPU_TACH_ORDINALS[0])?;
                let cpu_lo = self.read(Class::Ap, CPU_TACH_ORDINALS[1])?;
                let gpu_hi = self.read(Class::Ap, GPU_TACH_ORDINALS[0])?;
                let gpu_lo = self.read(Class::Ap, GPU_TACH_ORDINALS[1])?;
                Ok(tach_block((cpu_hi, cpu_lo), (gpu_hi, gpu_lo)).to_vec())
            }
            p if is_curve_param(p) => {
                let class = if p == 1 { Class::Cpu } else { Class::Vga };
                let mut values = [0u8; 6];
                for (i, ord) in CURVE_DUTY_ORDINALS.iter().enumerate() {
                    values[i] = self.read(class, *ord)?;
                }
                Ok(curve_duty_block(&values).to_vec())
            }
            _ => Err(Error::Unsupported(
                "Get_Fan(3): the legacy interface only carries two fan curves \
                 (MSI_CPU and MSI_VGA instances 11..16, \
                 API_NB_BaseModule/API_Base_Module/UserScenario.cs:3717-3763)",
            )),
        }
    }

    /// `Set_Fan(param, block)` — the six duties only.
    fn set_fan(&mut self, param: u8, data: &[u8]) -> Result<Vec<u8>> {
        if !is_curve_param(param) {
            return Err(Error::Unsupported(
                "Set_Fan: the legacy interface only carries the CPU (1) and GPU (2) curves \
                 (API_NB_BaseModule/API_Base_Module/UserScenario.cs:3717-3763)",
            ));
        }
        let class = if param == 1 { Class::Cpu } else { Class::Vga };
        for (ordinal, value) in duty_writes(data)? {
            self.port.write_instance(class, ordinal, value)?;
        }
        Ok(Vec::new())
    }
}

/// The legacy interface rejects every method-table call it has no property for.
fn not_a_property(method: Method) -> &'static str {
    match method {
        Method::GetAp | Method::SetAp => {
            "Get_AP/Set_AP: the legacy interface has no method table; the equivalent state is \
             split across MSI_System/MSI_Device instances (API_NB_Monitor/API_Monitor/SCM.cs:162-197)"
        }
        Method::GetThermal | Method::SetThermal => {
            "Get_Thermal: on WMI 1.0 the vendor reads EC 0x98 directly through MemRwService \
             (API_NB_BaseModule/API_Base_Module/UserScenario.cs:190)"
        }
        Method::GetDevice | Method::SetDevice => {
            "Get_Device/Set_Device: the legacy equivalent is MSI_Device instances 0..3 \
             (API_NB_Monitor/API_Monitor/SCM.cs:206-229)"
        }
        Method::GetEc => {
            "Get_EC: the EC firmware string needs MemRwService kernel port I/O on WMI 1.0 \
             (API_NB_BaseModule/API_Base_Module/UserScenario.cs:796)"
        }
        Method::GetWmi => {
            "Get_WMI does not exist on the legacy interface; the ABI is 1 by construction"
        }
        _ => "this method does not exist on the legacy (WMI 1.0) property interface",
    }
}

impl<P: V1Port> EcBus for V1Bus<P> {
    fn abi(&self) -> Abi {
        Abi::Legacy
    }

    fn call(&mut self, method: Method, param: u8, data: &[u8]) -> Result<Vec<u8>> {
        match method {
            // The property interface has no `Get_WMI`; report the ABI this transport
            // implements (1.0) instead of a firmware value it cannot read.
            Method::GetWmi => Ok(vec![Abi::Legacy.major(), 0]),
            Method::GetData => Ok(vec![self.read_ec(param)?]),
            Method::SetData => {
                let value = data.first().copied().ok_or(Error::ShortBlock {
                    method: "Set_Data",
                    expected: 1,
                    got: 0,
                })?;
                self.write_ec(param, value)?;
                Ok(Vec::new())
            }
            Method::GetTemperature => self.temperature(param),
            Method::GetFan => self.fan(param),
            Method::SetFan => self.set_fan(param, data),
            other => Err(Error::Unsupported(not_a_property(other))),
        }
    }

    fn call_bare(&mut self, method: Method) -> Result<Vec<u8>> {
        match method {
            Method::GetWmi => Ok(vec![Abi::Legacy.major(), 0]),
            other => Err(Error::Unsupported(not_a_property(other))),
        }
    }

    fn describe(&self) -> String {
        "legacy MSI_* property interface over root\\WMI (MSI_System/MSI_AP/MSI_CPU/\
         MSI_VGA/MSI_Device/MSI_Software, ABI 1)"
            .to_string()
    }

    /// Route an EC offset to the property instance that carries it, or refuse.
    fn read_ec(&mut self, offset: u8) -> Result<u8> {
        match v1_map::resolve(offset) {
            Target::Mapped(route) => self.port.read_instance(route.class, route.index),
            Target::Blocked(reason) => Err(Error::Unsupported(reason)),
        }
    }

    /// Route an EC offset write to the property instance the vendor uses for it.
    ///
    /// The byte is passed through unchanged: every cited legacy call site computes the
    /// same value the modern `Set_Data` would send (`(old & 0xFC) | 1` for 0xD1
    /// `SCM.cs:400-401`, `|0x80` for 0xD4 `UserScenario.cs:3782`, the shift byte for
    /// 0xD2 `Shift.cs:408-448`), so only the transport differs.
    fn write_ec(&mut self, offset: u8, value: u8) -> Result<()> {
        match v1_map::resolve(offset) {
            Target::Mapped(route) => self.port.write_instance(route.class, route.index, value),
            Target::Blocked(reason) => Err(Error::Unsupported(reason)),
        }
    }
}

// ---------------------------------------------------------------------------
// Availability probe
// ---------------------------------------------------------------------------

/// Row counts per class, as observed on this machine.
#[derive(Debug, Clone, Default)]
pub struct V1Probe {
    /// `true` when `SELECT * FROM MSI_AP` returned at least one row
    /// (`MSIAPService/MSIAPService/Service1.cs:528-531`).
    pub present: bool,
    /// `(class, row count)` for every class that answered.
    pub counts: Vec<(Class, u32)>,
    /// First failure, if the probe could not run at all (non-Windows, no COM, …).
    pub error: Option<String>,
}

impl V1Probe {
    /// Row count for one class (`0` when the query failed or the class is absent).
    pub fn count(&self, class: Class) -> u32 {
        self.counts
            .iter()
            .find(|(c, _)| *c == class)
            .map(|(_, n)| *n)
            .unwrap_or(0)
    }

    /// One-line human summary, e.g. `present (AP=8, CPU=17, …)`.
    pub fn summary(&self) -> String {
        if let Some(err) = &self.error {
            return format!("unavailable: {err}");
        }
        let counts = self
            .counts
            .iter()
            .map(|(c, n)| format!("{}={n}", c.name()))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{} ({counts})",
            if self.present { "present" } else { "absent" }
        )
    }
}

/// Cheap check for the legacy interface: one query, one row count.
///
/// Mirrors `MSIAPService.CheckMSIWMI()` (`Service1.cs:522-545`), which asks
/// `SELECT * FROM MSI_AP` and treats `count > 0` as "WMI 1 check passed".
pub fn is_available() -> bool {
    imp::available()
}

/// Full probe: row counts for all six classes.
pub fn probe() -> V1Probe {
    imp::probe()
}

#[cfg(windows)]
mod imp {
    use super::*;

    pub fn available() -> bool {
        match WinPort::connect() {
            Ok(port) => port.count(Class::Ap).map(|n| n > 0).unwrap_or(false),
            Err(_) => false,
        }
    }

    pub fn probe() -> V1Probe {
        let port = match WinPort::connect() {
            Ok(port) => port,
            Err(e) => {
                return V1Probe {
                    present: false,
                    counts: Vec::new(),
                    error: Some(e.to_string()),
                }
            }
        };
        let mut counts = Vec::with_capacity(Class::ALL.len());
        let mut error = None;
        for class in Class::ALL {
            match port.count(class) {
                Ok(n) => counts.push((class, n)),
                Err(e) => {
                    if error.is_none() {
                        error = Some(format!("{}: {e}", class.name()));
                    }
                    counts.push((class, 0));
                }
            }
        }
        V1Probe {
            present: counts
                .iter()
                .any(|(c, n)| *c == Class::Ap && *n > 0),
            counts,
            error,
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn available() -> bool {
        false
    }

    pub fn probe() -> V1Probe {
        V1Probe {
            present: false,
            counts: Vec::new(),
            error: Some(Error::NotWindows.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Windows COM port
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    //! The thin part: `IWbemServices::ExecQuery` + `IWbemClassObject::Get/Put`.
    //!
    //! Every decision (which class, which ordinal, how to pack) lives in
    //! [`super::V1Bus`] / [`crate::v1_map`]; this module only moves bytes.

    use super::*;
    use crate::v1_map::Class;
    use windows::core::{BSTR, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Variant::{
        VariantClear, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR, VT_EMPTY, VT_I2,
        VT_I4, VT_INT, VT_NULL, VT_UI1, VT_UI2, VT_UI4, VT_UINT,
    };
    use windows::Win32::System::Wmi::{
        IEnumWbemClassObject, IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator,
        WBEM_FLAG_CREATE_OR_UPDATE, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
        WBEM_GENERIC_FLAG_TYPE,
    };

    /// Row-fetch timeout for one `Next` call, milliseconds.
    const FETCH_TIMEOUT_MS: i32 = 5_000;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }

    fn wmi_err(what: &str, e: windows::core::Error) -> Error {
        Error::Wmi(format!("{what}: {e}"))
    }

    /// Owns the COM apartment for the lifetime of the port.
    struct Com;

    impl Com {
        fn init() -> Result<Com> {
            // SAFETY: standard COM initialisation; balanced by CoUninitialize in Drop.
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

    /// Live connection to `root\WMI`, able to query and update `MSI_*` instances.
    pub struct WinPort {
        _com: Com,
        services: IWbemServices,
    }

    impl WinPort {
        /// Connect to `root\WMI`. No class is opened here: the property classes are
        /// queried directly, exactly like `ManagementObjectSearcher` does.
        pub fn connect() -> Result<WinPort> {
            let com = Com::init()?;
            let locator: IWbemLocator = {
                // SAFETY: WbemLocator is the registered CLSID for the WMI locator.
                unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
                    .map_err(|e| wmi_err("CoCreateInstance(WbemLocator)", e))?
            };
            // SAFETY: all arguments are valid BSTRs; a local namespace needs no credentials.
            let services = unsafe {
                locator.ConnectServer(
                    &BSTR::from(crate::regs::WMI_NAMESPACE),
                    &BSTR::from(""),
                    &BSTR::from(""),
                    &BSTR::from(""),
                    0,
                    &BSTR::from(""),
                    None,
                )
            }
            .map_err(|e| wmi_err("ConnectServer(ROOT\\WMI)", e))?;
            Ok(WinPort {
                _com: com,
                services,
            })
        }

        /// Every row of `SELECT * FROM <class>`, in provider order.
        fn rows(&self, class: Class) -> Result<Vec<IWbemClassObject>> {
            let flags = WBEM_GENERIC_FLAG_TYPE(
                WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0,
            );
            // SAFETY: valid BSTRs and a valid out-pointer; the enumerator is owned here.
            let enumerator: IEnumWbemClassObject = unsafe {
                self.services.ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(class.query()),
                    flags,
                    None,
                )
            }
            .map_err(|e| wmi_err(&format!("ExecQuery({})", class.name()), e))?;

            let mut out = Vec::new();
            loop {
                let mut row: Option<IWbemClassObject> = None;
                let mut returned = 0u32;
                // SAFETY: one-element output slice; `Next` writes at most one object.
                let hr = unsafe {
                    enumerator.Next(
                        FETCH_TIMEOUT_MS,
                        core::slice::from_mut(&mut row),
                        &mut returned,
                    )
                };
                // S_FALSE (0 rows) is success; only a failing HRESULT is an error.
                hr.ok()
                    .map_err(|e| wmi_err(&format!("Next({})", class.name()), e))?;
                match row {
                    Some(obj) if returned > 0 => out.push(obj),
                    _ => break,
                }
            }
            Ok(out)
        }

        /// Row count for one class.
        pub fn count(&self, class: Class) -> Result<u32> {
            Ok(self.rows(class)?.len() as u32)
        }

        /// The `index`-th row of the class, or `Unsupported` when the class is shorter.
        fn instance(&self, class: Class, index: u16) -> Result<IWbemClassObject> {
            let rows = self.rows(class)?;
            rows.get(index as usize).cloned().ok_or(Error::Unsupported(
                "the legacy WMI class has fewer instances than this mapping requires; \
                 see analysis/findings/v1-interface.md",
            ))
        }
    }

    /// Read a numeric property; `VT_BSTR` payloads are parsed (the vendor calls
    /// `.ToString()` on these properties, so either shape is possible).
    fn property_number(obj: &IWbemClassObject, name: &str) -> Result<i64> {
        let wname = wide(name);
        let mut var = VARIANT::default();
        // SAFETY: valid property name, valid VARIANT out-pointer.
        let got = unsafe {
            obj.Get(
                PCWSTR::from_raw(wname.as_ptr()),
                0,
                &mut var,
                Some(core::ptr::null_mut()),
                Some(core::ptr::null_mut()),
            )
        };
        if let Err(e) = got {
            return Err(wmi_err(&format!("Get({name})"), e));
        }

        // SAFETY: `vt` selects the active union member; only that member is read.
        let vt = unsafe { (*var.Anonymous.Anonymous).vt };
        // SAFETY: `vt` (read immediately above, never mutated) decides which union member
        // is live, and only that member is read; `VariantClear` below owns the cleanup.
        let value = unsafe {
            let inner = &(*var.Anonymous.Anonymous).Anonymous;
            match vt {
                VT_UI1 => Ok(inner.bVal as i64),
                VT_I2 => Ok(inner.iVal as i64),
                VT_UI2 => Ok(inner.uiVal as i64),
                VT_I4 | VT_INT => Ok(inner.lVal as i64),
                VT_UI4 | VT_UINT => Ok(inner.ulVal as i64),
                VT_BSTR => {
                    let text = inner.bstrVal.to_string();
                    text.trim()
                        .parse::<i64>()
                        .map_err(|_| Error::Wmi(format!("{name}: \"{text}\" is not a number")))
                }
                VT_NULL | VT_EMPTY => Err(Error::Wmi(format!("{name}: property is null"))),
                other => Err(Error::Wmi(format!(
                    "{name}: unsupported VARIANT type 0x{:04X}",
                    other.0
                ))),
            }
        };
        // SAFETY: frees a BSTR (if any) exactly once; other types are plain scalars.
        unsafe {
            let _ = VariantClear(&mut var);
        }
        value
    }

    impl V1Port for WinPort {
        fn read_instance(&mut self, class: Class, index: u16) -> Result<u8> {
            let obj = self.instance(class, index)?;
            let value = property_number(&obj, class.property())?;
            u8::try_from(value).map_err(|_| {
                Error::Wmi(format!(
                    "{}[{}].{} = {value} does not fit in a byte",
                    class.name(),
                    index,
                    class.property()
                ))
            })
        }

        fn write_instance(&mut self, class: Class, index: u16, value: u8) -> Result<()> {
            let obj = self.instance(class, index)?;
            let wname = wide(class.property());
            // The vendor boxes a CLR `int` (`SetPropertyValue("System", (object)result)`),
            // which WMI marshals as VT_I4 and coerces to the property's CIM type.
            let var = VARIANT {
                Anonymous: VARIANT_0 {
                    Anonymous: core::mem::ManuallyDrop::new(VARIANT_0_0 {
                        vt: VT_I4,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: VARIANT_0_0_0 {
                            lVal: value as i32,
                        },
                    }),
                },
            };
            // SAFETY: `obj` is a live instance, `name` a valid PCWSTR, `var` a VT_I4.
            unsafe {
                obj.Put(PCWSTR::from_raw(wname.as_ptr()), 0, &var, 0)
                    .map_err(|e| wmi_err(&format!("Put({})", class.property()), e))?;
            }
            // SAFETY: update the instance this query returned (`ManagementObject.Put()`).
            unsafe {
                self.services.PutInstance(
                    &obj,
                    // 0 = `WBEM_FLAG_CREATE_OR_UPDATE`, the flag `ManagementObject.Put()`
                    // uses with no options (windows 0.52 types this parameter as the
                    // generic flag type, so the value is passed through directly).
                    WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_CREATE_OR_UPDATE.0),
                    None,
                    None,
                )
            }
            .map_err(|e| wmi_err(&format!("PutInstance({})", class.name()), e))
        }
    }
}

#[cfg(windows)]
pub use win::WinPort;

/// The legacy transport as the rest of the crate sees it.
#[cfg(windows)]
pub type V1Wmi = V1Bus<win::WinPort>;

#[cfg(windows)]
impl V1Bus<win::WinPort> {
    /// Connect to `root\WMI` and return a legacy transport.
    ///
    /// Fails with [`Error::NotWindows`] only on non-Windows hosts; on Windows a COM or
    /// WMI failure is reported as [`Error::Wmi`]. Whether the machine actually *has*
    /// the legacy interface is a separate question — call [`is_available`] first.
    pub fn connect() -> Result<V1Bus<win::WinPort>> {
        Ok(V1Bus::new(win::WinPort::connect()?))
    }
}

/// Port used on non-Windows hosts: every operation reports [`Error::NotWindows`].
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedPort;

impl V1Port for UnsupportedPort {
    fn read_instance(&mut self, _class: Class, _index: u16) -> Result<u8> {
        Err(Error::NotWindows)
    }
    fn write_instance(&mut self, _class: Class, _index: u16, _value: u8) -> Result<()> {
        Err(Error::NotWindows)
    }
}

/// Type-alias placeholder so `Hardware<V1Wmi>` can be named on every platform.
#[cfg(not(windows))]
pub type V1Wmi = V1Bus<UnsupportedPort>;

#[cfg(not(windows))]
impl V1Bus<UnsupportedPort> {
    /// Always [`Error::NotWindows`].
    pub fn connect() -> Result<V1Bus<UnsupportedPort>> {
        Err(Error::NotWindows)
    }
}

// ---------------------------------------------------------------------------
// Tests: a recording port drives the whole translation, no Windows required
// ---------------------------------------------------------------------------

#[cfg(test)]
pub mod mock {
    //! In-memory stand-in for the six WMI classes.

    use super::*;
    use std::collections::BTreeMap;

    #[derive(Debug, Default, Clone)]
    pub struct MockPort {
        pub values: BTreeMap<(Class, u16), u8>,
        /// `(class, index, value)` for every write, in order.
        pub writes: Vec<(Class, u16, u8)>,
        pub fail_missing: bool,
    }

    impl MockPort {
        pub fn new() -> MockPort {
            MockPort::default()
        }

        pub fn with(mut self, class: Class, index: u16, value: u8) -> MockPort {
            self.values.insert((class, index), value);
            self
        }

        /// The standard fixture: a two-fan machine with everything the legacy
        /// interface can serve populated.
        pub fn fixture() -> MockPort {
            let mut port = MockPort::new();
            // CPU / GPU temperatures.
            port.values.insert((Class::Cpu, 1), 65);
            port.values.insert((Class::Vga, 1), 58);
            // CPU curve: temps 40,50,60,70,80,90 / duties 30,40,50,60,80,95.
            for (i, v) in [40u8, 50, 60, 70, 80, 90].into_iter().enumerate() {
                port.values.insert((Class::Cpu, CURVE_TEMP_ORDINALS[i]), v);
            }
            for (i, v) in [30u8, 40, 50, 60, 80, 95].into_iter().enumerate() {
                port.values.insert((Class::Cpu, CURVE_DUTY_ORDINALS[i]), v);
            }
            // GPU curve: temps 45,55,65,75,85,95 / duties 35,45,55,65,75,100.
            for (i, v) in [45u8, 55, 65, 75, 85, 95].into_iter().enumerate() {
                port.values.insert((Class::Vga, CURVE_TEMP_ORDINALS[i]), v);
            }
            for (i, v) in [35u8, 45, 55, 65, 75, 100].into_iter().enumerate() {
                port.values.insert((Class::Vga, CURVE_DUTY_ORDINALS[i]), v);
            }
            // Tachometers: CPU 0x00C8 (=200), GPU 0x010B (=267).
            port.values.insert((Class::Ap, 2), 0x00);
            port.values.insert((Class::Ap, 3), 0xC8);
            port.values.insert((Class::Ap, 4), 0x01);
            port.values.insert((Class::Ap, 5), 0x0B);
            // Settings bytes.
            port.values.insert((Class::System, v1_map::SHIFT_MODE_ORDINAL), 0xC4);
            port.values.insert((Class::System, v1_map::FAN_CURVE_ORDINAL), 0x80);
            port.values.insert((Class::System, v1_map::GPU_SWITCH_ORDINAL), 0x01);
            port.values.insert((Class::Device, 0), 0x4A);
            port
        }
    }

    impl V1Port for MockPort {
        fn read_instance(&mut self, class: Class, index: u16) -> Result<u8> {
            match self.values.get(&(class, index)) {
                Some(v) => Ok(*v),
                None if self.fail_missing => Err(Error::Unsupported("instance missing")),
                None => Ok(0),
            }
        }

        fn write_instance(&mut self, class: Class, index: u16, value: u8) -> Result<()> {
            self.writes.push((class, index, value));
            self.values.insert((class, index), value);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::MockPort;
    use super::*;
    use crate::telemetry::tach_to_rpm;

    fn bus() -> V1Bus<MockPort> {
        V1Bus::new(MockPort::fixture())
    }

    // ---- pure helpers ----------------------------------------------------

    #[test]
    fn temp_block_matches_the_three_byte_layout() {
        assert_eq!(temp_block(65, 58), [65, 58, 0]);
    }

    #[test]
    fn curve_temps_land_on_bytes_0_3_4_5_6_7() {
        let block = curve_temp_block(&[40, 50, 60, 70, 80, 90]);
        assert_eq!(block, [40, 0, 0, 50, 60, 70, 80, 90]);
        assert_eq!(decode_curve_temps(&block), [40, 50, 60, 70, 80, 90]);
    }

    #[test]
    fn curve_duties_land_on_bytes_1_to_6_and_leave_0_and_7_alone() {
        let block = curve_duty_block(&[30, 40, 50, 60, 80, 95]);
        assert_eq!(block, [0, 30, 40, 50, 60, 80, 95, 0]);
    }

    #[test]
    fn tach_block_pairs_are_big_endian_and_fan3_4_are_absent() {
        let block = tach_block((0x00, 0xC8), (0x01, 0x0B));
        assert_eq!(block, [0x00, 0xC8, 0x01, 0x0B, 0, 0, 0, 0]);
        assert_eq!(tach_to_rpm(block[0], block[1]), Some(2400));
        assert_eq!(tach_to_rpm(block[2], block[3]), Some(1797));
        // Slots 3 and 4 carry no tachometer on the legacy interface.
        assert_eq!(tach_to_rpm(block[4], block[5]), None);
        assert_eq!(tach_to_rpm(block[6], block[7]), None);
    }

    #[test]
    fn duty_writes_use_ordinals_11_to_16_and_ignore_bytes_0_and_7() {
        let block = [0xAA, 30, 40, 50, 60, 80, 95, 0xBB];
        let writes = duty_writes(&block).unwrap();
        assert_eq!(
            writes,
            [
                (11, 30),
                (12, 40),
                (13, 50),
                (14, 60),
                (15, 80),
                (16, 95)
            ]
        );
    }

    #[test]
    fn short_fan_blocks_are_rejected() {
        assert!(matches!(
            duty_writes(&[0u8; 7]),
            Err(Error::ShortBlock { expected: 8, .. })
        ));
    }

    #[test]
    fn curve_params_are_one_and_two_only() {
        assert!(is_curve_param(1));
        assert!(is_curve_param(2));
        assert!(!is_curve_param(0));
        assert!(!is_curve_param(3));
    }

    // ---- EcBus translation ----------------------------------------------

    #[test]
    fn abi_is_legacy_and_get_wmi_reports_it() {
        let mut bus = bus();
        assert_eq!(bus.abi(), Abi::Legacy);
        assert_eq!(bus.call_bare(Method::GetWmi).unwrap(), vec![1, 0]);
        assert!(bus.describe().contains("MSI_System"));
    }

    #[test]
    fn get_temperature_zero_synthesises_cpu_gpu_zero() {
        let mut bus = bus();
        let block = bus.call(Method::GetTemperature, 0, &[0; 3]).unwrap();
        assert_eq!(block, vec![65, 58, 0]);
    }

    #[test]
    fn a_missing_gpu_class_reads_as_no_sensor() {
        let mut port = MockPort::new().with(Class::Cpu, 1, 65);
        port.fail_missing = true;
        let mut bus = V1Bus::new(port);
        // `unwrap_or(0)`: no MSI_VGA instance means "N/A", which the consumer maps to None.
        assert_eq!(bus.call(Method::GetTemperature, 0, &[0; 3]).unwrap(), vec![65, 0, 0]);
    }

    #[test]
    fn curve_temperatures_come_from_the_cpu_and_vga_classes() {
        let mut bus = bus();
        assert_eq!(
            bus.call(Method::GetTemperature, 1, &[0; 8]).unwrap(),
            vec![40, 0, 0, 50, 60, 70, 80, 90]
        );
        assert_eq!(
            bus.call(Method::GetTemperature, 2, &[0; 8]).unwrap(),
            vec![45, 0, 0, 55, 65, 75, 85, 95]
        );
    }

    #[test]
    fn fan_tachometers_come_from_msi_ap_ordinals_2_to_5() {
        let mut bus = bus();
        assert_eq!(
            bus.call(Method::GetFan, 0, &[0; 8]).unwrap(),
            vec![0x00, 0xC8, 0x01, 0x0B, 0, 0, 0, 0]
        );
    }

    #[test]
    fn fan_duties_come_from_ordinals_11_to_16() {
        let mut bus = bus();
        assert_eq!(
            bus.call(Method::GetFan, 1, &[0; 8]).unwrap(),
            vec![0, 30, 40, 50, 60, 80, 95, 0]
        );
        assert_eq!(
            bus.call(Method::GetFan, 2, &[0; 8]).unwrap(),
            vec![0, 35, 45, 55, 65, 75, 100, 0]
        );
    }

    #[test]
    fn set_fan_writes_only_the_six_duty_instances() {
        let port = MockPort::fixture();
        let mut bus = V1Bus::new(port);
        let block = [0xFF, 10, 20, 30, 40, 50, 60, 0xEE];
        bus.call(Method::SetFan, 1, &block).unwrap();
        let writes = bus.port().writes.clone();
        assert_eq!(
            writes,
            vec![
                (Class::Cpu, 11, 10),
                (Class::Cpu, 12, 20),
                (Class::Cpu, 13, 30),
                (Class::Cpu, 14, 40),
                (Class::Cpu, 15, 50),
                (Class::Cpu, 16, 60),
            ]
        );
    }

    #[test]
    fn unsupported_methods_name_their_reason() {
        let mut bus = bus();
        for (method, param) in [
            (Method::GetAp, 0u8),
            (Method::GetThermal, 3),
            (Method::GetDevice, 1),
            (Method::GetFan, 3),
            (Method::GetTemperature, 7),
        ] {
            match bus.call(method, param, &[0; 8]) {
                Err(Error::Unsupported(msg)) => {
                    assert!(!msg.is_empty(), "{}", method.name());
                    assert!(
                        msg.contains(".cs:") || msg.contains("MSI_") || msg.contains("legacy"),
                        "{}: {msg}",
                        method.name()
                    );
                }
                other => panic!("{} must be unsupported, got {other:?}", method.name()),
            }
        }
        assert!(matches!(
            bus.call_bare(Method::GetEc),
            Err(Error::Unsupported(_))
        ));
    }

    // ---- EC routing ------------------------------------------------------

    #[test]
    fn read_ec_routes_shift_mode_and_fan_curve_to_msi_system() {
        let mut bus = bus();
        assert_eq!(bus.read_ec(0xD2).unwrap(), 0xC4); // System:7
        assert_eq!(bus.read_ec(0xD4).unwrap(), 0x80); // System:9
        assert_eq!(bus.read_ec(0xD1).unwrap(), 0x01); // System:4
        assert_eq!(bus.read_ec(0x2E).unwrap(), 0x4A); // Device:0
    }

    #[test]
    fn write_ec_routes_the_same_bytes_the_modern_path_sends() {
        let mut bus = V1Bus::new(MockPort::fixture());
        bus.write_ec(0xD2, 0xC4).unwrap();
        bus.write_ec(0xD4, 0x80).unwrap();
        bus.write_ec(0xD1, 0x01).unwrap();
        bus.write_ec(0xBE, 2).unwrap();
        let writes = bus.port().writes.clone();
        assert_eq!(
            writes,
            vec![
                (Class::System, 7, 0xC4),
                (Class::System, 9, 0x80),
                (Class::System, 4, 0x01),
                (Class::System, 2, 2),
            ]
        );
    }

    #[test]
    fn evidence_blocked_offsets_refuse_instead_of_guessing() {
        let mut bus = bus();
        for offset in [0x98u8, 0xD3, 0xD7, 0x50, 0x51, 0x60, 0x61] {
            match bus.read_ec(offset) {
                Err(Error::Unsupported(msg)) => {
                    assert!(
                        msg.contains("0x") || msg.contains("EC"),
                        "0x{offset:02X}: {msg}"
                    );
                }
                other => panic!("0x{offset:02X} must be unsupported, got {other:?}"),
            }
            assert!(matches!(
                bus.write_ec(offset, 1),
                Err(Error::Unsupported(_))
            ));
        }
        // The port must not have been touched.
        assert!(bus.port().writes.is_empty());
    }

    #[test]
    fn get_data_and_set_data_use_the_ec_routing() {
        let mut bus = V1Bus::new(MockPort::fixture());
        assert_eq!(bus.call(Method::GetData, 0xD2, &[0]).unwrap(), vec![0xC4]);
        bus.call(Method::SetData, 0xD2, &[0xC5]).unwrap();
        assert_eq!(bus.call(Method::GetData, 0xD2, &[0]).unwrap(), vec![0xC5]);
        assert!(matches!(
            bus.call(Method::GetData, 0x98, &[0]),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            bus.call(Method::SetData, 0xD2, &[]),
            Err(Error::ShortBlock { .. })
        ));
    }

    // ---- end-to-end through the unchanged upper layers -------------------

    #[test]
    fn profile_codec_round_trips_over_the_legacy_transport() {
        use crate::profile;
        let mut bus = V1Bus::new(MockPort::fixture());
        assert_eq!(profile::read(&mut bus).unwrap().profile, Some(profile::Profile::Sport));
        profile::write(&mut bus, profile::Profile::Green).unwrap();
        assert_eq!(
            bus.port().writes.clone(),
            vec![(Class::System, 7, 0xC1)],
            "profile byte 0xC0|1 must reach MSI_System:7"
        );
        assert_eq!(profile::read(&mut bus).unwrap().profile, Some(profile::Profile::Green));
    }

    #[test]
    fn telemetry_reads_temperatures_rpm_and_curves_without_writing() {
        use crate::telemetry;
        let mut bus = V1Bus::new(MockPort::fixture());
        let temps = telemetry::read_temperatures(&mut bus).unwrap();
        assert_eq!(temps.cpu_c, Some(65));
        assert_eq!(temps.gpu_c, Some(58));
        assert_eq!(telemetry::read_fan_tach(&mut bus, 2).unwrap(), vec![Some(2400), Some(1797)]);
        assert_eq!(
            telemetry::read_curve_temps(&mut bus, 1).unwrap(),
            [40, 50, 60, 70, 80, 90]
        );
        assert!(bus.port().writes.is_empty());
    }

    #[test]
    fn fan_presence_sees_two_slots_on_the_legacy_interface() {
        use crate::telemetry;
        let mut bus = V1Bus::new(MockPort::fixture());
        let presence = telemetry::measure_fan_presence(&mut bus).unwrap();
        assert_eq!(presence.count, 2);
        assert!(presence.slots[0] && presence.slots[1]);
        assert!(!presence.slots[2] && !presence.slots[3]);
    }

    #[test]
    fn hardware_facade_applies_a_profile_over_the_legacy_transport() {
        use crate::{Hardware, Mode};
        use crate::profile::Profile;
        let mut hw = Hardware::new(V1Bus::new(MockPort::fixture()), Mode::Apply);
        let report = hw.set_profile(Profile::Green).unwrap();
        assert!(report.applied);
        assert_eq!(report.verified, Some(true), "{}", report.detail);
        assert_eq!(
            hw.bus_mut().port().writes.clone(),
            vec![(Class::System, 7, 0xC1)]
        );
    }

    #[test]
    fn hardware_facade_reports_the_blocked_features_as_unsupported() {
        use crate::{Error, Hardware, Mode};
        let mut hw = Hardware::new(V1Bus::new(MockPort::fixture()), Mode::Apply);
        assert!(matches!(
            hw.set_cooler_boost(true),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            hw.set_power_limits(45, 60),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            hw.set_charge_limit(80, true),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn cooler_boost_is_evidence_blocked_not_faked() {
        use crate::fan;
        let mut bus = V1Bus::new(MockPort::fixture());
        assert!(matches!(
            fan::read_cooler_boost(&mut bus),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn probe_reports_unavailable_off_windows() {
        let probe = probe();
        if cfg!(not(windows)) {
            assert!(!probe.present);
            assert!(probe.error.is_some());
        }
        assert!(probe.summary().starts_with("unavailable") || probe.summary().contains("MSI_"));
    }
}
