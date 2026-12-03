//! WMI diagnostics: the failure vocabulary the UI shows, plus a read-only inventory.
//!
//! Two halves, deliberately separated:
//!
//! * **Portable** — [`WmiStep`], [`WmiError`], the HRESULT table ([`meaning`],
//!   [`hint`]) and [`render_text`]. No `windows` types, so `cargo test` exercises
//!   every string this module produces on any host.
//! * **Windows** — [`inventory`], which enumerates `root\WMI`, counts instances of
//!   every `MSI_*` class and probes the classic names. Best effort by design: a
//!   failing class or namespace becomes a [`WmiInventory::notes`] line, it never
//!   aborts the report, and it never needs elevation.
//!
//! The point of both halves is the same: a user must be able to tell *not elevated*
//! apart from *class missing*, and paste that answer into a bug report.

use core::fmt;

use crate::error::Abi;

// ---------------------------------------------------------------------------
// HRESULT constants
// ---------------------------------------------------------------------------

/// `E_ACCESSDENIED` — COM/Win32 access denied.
pub const E_ACCESSDENIED: u32 = 0x8007_0005;
/// `E_FAIL`.
pub const E_FAIL: u32 = 0x8000_4005;
/// `E_NOINTERFACE`.
pub const E_NOINTERFACE: u32 = 0x8000_4002;
/// `REGDB_E_CLASSNOTREG` — the WMI locator CLSID is not registered.
pub const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
/// `CO_E_NOTINITIALIZED`.
pub const CO_E_NOTINITIALIZED: u32 = 0x8004_01F0;
/// `RPC_E_CHANGED_MODE` — the thread already joined another COM apartment.
pub const RPC_E_CHANGED_MODE: u32 = 0x8001_0106;
/// `WBEM_E_FAILED` — the provider (not WMI) failed.
pub const WBEM_E_FAILED: u32 = 0x8004_1001;
/// `WBEM_E_NOT_FOUND`.
pub const WBEM_E_NOT_FOUND: u32 = 0x8004_1002;
/// `WBEM_E_ACCESS_DENIED` — WMI-level access denied.
pub const WBEM_E_ACCESS_DENIED: u32 = 0x8004_1003;
/// `WBEM_E_INVALID_PARAMETER`.
pub const WBEM_E_INVALID_PARAMETER: u32 = 0x8004_1008;
/// `WBEM_E_NOT_SUPPORTED`.
pub const WBEM_E_NOT_SUPPORTED: u32 = 0x8004_100C;
/// `WBEM_E_INVALID_NAMESPACE` — `root\WMI` does not exist.
pub const WBEM_E_INVALID_NAMESPACE: u32 = 0x8004_100E;
/// `WBEM_E_INVALID_CLASS` — the provider never registered the class.
pub const WBEM_E_INVALID_CLASS: u32 = 0x8004_1010;
/// `WBEM_E_INVALID_METHOD`.
pub const WBEM_E_INVALID_METHOD: u32 = 0x8004_102E;
/// `WBEM_E_PROVIDER_NOT_FOUND`.
pub const WBEM_E_PROVIDER_NOT_FOUND: u32 = 0x8004_1013;
/// `WBEM_E_TRANSPORT_FAILURE`.
pub const WBEM_E_TRANSPORT_FAILURE: u32 = 0x8004_1015;
/// `WBEM_E_INVALID_QUERY`.
pub const WBEM_E_INVALID_QUERY: u32 = 0x8004_1017;

/// One row of the HRESULT table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeMeaning {
    /// The numeric HRESULT, as an unsigned 32-bit value.
    pub code: u32,
    /// Short, lowercase, human meaning — rendered inside the parentheses.
    pub name: &'static str,
    /// What the user can do about it, when that is known.
    pub hint: Option<&'static str>,
}

/// Codes this crate decodes. Anything else still renders its hex value.
pub const KNOWN_HRESULTS: &[CodeMeaning] = &[
    CodeMeaning {
        code: E_ACCESSDENIED,
        name: "access denied",
        hint: Some("run OpenCenter as administrator"),
    },
    CodeMeaning {
        code: WBEM_E_ACCESS_DENIED,
        name: "access denied",
        hint: Some("run OpenCenter as administrator"),
    },
    CodeMeaning {
        code: WBEM_E_NOT_FOUND,
        name: "not found",
        hint: Some("no such class or instance in the namespace"),
    },
    CodeMeaning {
        code: WBEM_E_INVALID_CLASS,
        name: "invalid class",
        hint: Some("the WMI provider did not register this class"),
    },
    CodeMeaning {
        code: WBEM_E_PROVIDER_NOT_FOUND,
        name: "provider not found",
        hint: Some("the provider behind this class is not installed"),
    },
    CodeMeaning {
        code: WBEM_E_FAILED,
        name: "provider failed",
        hint: Some("the provider itself failed; check the WMI-Activity event log"),
    },
    CodeMeaning {
        code: WBEM_E_INVALID_NAMESPACE,
        name: "invalid namespace",
        hint: Some("root\\WMI is missing — is the WMI service running?"),
    },
    CodeMeaning {
        code: WBEM_E_INVALID_QUERY,
        name: "invalid query",
        hint: None,
    },
    CodeMeaning {
        code: WBEM_E_INVALID_METHOD,
        name: "invalid method",
        hint: Some("the class has no such method"),
    },
    CodeMeaning {
        code: WBEM_E_INVALID_PARAMETER,
        name: "invalid parameter",
        hint: None,
    },
    CodeMeaning {
        code: WBEM_E_NOT_SUPPORTED,
        name: "not supported",
        hint: Some("the provider does not implement this operation"),
    },
    CodeMeaning {
        code: WBEM_E_TRANSPORT_FAILURE,
        name: "transport failure",
        hint: Some("WMI lost the provider mid-call; retry, then check the WMI-Activity log"),
    },
    CodeMeaning {
        code: REGDB_E_CLASSNOTREG,
        name: "class not registered",
        hint: Some("the WMI service is not registered — try `winmgmt /verifyrepository`"),
    },
    CodeMeaning {
        code: CO_E_NOTINITIALIZED,
        name: "COM not initialised",
        hint: None,
    },
    CodeMeaning {
        code: RPC_E_CHANGED_MODE,
        name: "COM apartment conflict",
        hint: Some("this thread already joined a different COM apartment"),
    },
    CodeMeaning {
        code: E_NOINTERFACE,
        name: "no such interface",
        hint: Some("the COM class is not the one this build expects"),
    },
    CodeMeaning {
        code: E_FAIL,
        name: "unspecified failure",
        hint: None,
    },
];

/// The table row for `code`, if this crate decodes it.
pub fn meaning(code: u32) -> Option<&'static CodeMeaning> {
    KNOWN_HRESULTS.iter().find(|m| m.code == code)
}

/// Short meaning for `code` (`"access denied"`), if known.
pub fn code_name(code: u32) -> Option<&'static str> {
    meaning(code).map(|m| m.name)
}

/// Whether `code` means "you are not allowed to do that".
///
/// Both spellings occur in the wild: COM reports `E_ACCESSDENIED` while WMI's own
/// providers usually report `WBEM_E_ACCESS_DENIED`.
pub fn is_access_denied(code: u32) -> bool {
    code == E_ACCESSDENIED || code == WBEM_E_ACCESS_DENIED
}

/// What to suggest for `code` **at** `step`.
///
/// A denied WMI operation does not establish whether the caller is elevated.
pub fn hint(step: WmiStep, code: u32) -> Option<&'static str> {
    if is_access_denied(code) {
        return Some(match step {
            WmiStep::Handshake | WmiStep::Invoke => "WMI denied the ACPI method call",
            WmiStep::InstanceQuery => "WMI denied access to live instances",
            WmiStep::ClassLookup => "WMI denied access to the class definition",
            WmiStep::ProxySecurity => "COM rejected the WMI proxy security settings",
            WmiStep::CoInitialize | WmiStep::Locator | WmiStep::ConnectServer => "Windows denied the WMI connection",
        });
    }
    match (step, code) {
        (WmiStep::ClassLookup, WBEM_E_INVALID_CLASS | WBEM_E_NOT_FOUND) => {
            Some("WMI could not find the requested class in this namespace")
        }
        (WmiStep::ClassLookup, WBEM_E_PROVIDER_NOT_FOUND) => {
            Some("the MSI ACPI WMI provider is registered but did not load")
        }
        (WmiStep::InstanceQuery, WBEM_E_NOT_FOUND) => {
            Some("WMI could not find the requested object")
        }
        (WmiStep::InstanceQuery, WBEM_E_INVALID_CLASS) => {
            Some("the requested WMI class is not visible in this namespace")
        }
        (WmiStep::Handshake, WBEM_E_INVALID_METHOD | WBEM_E_NOT_SUPPORTED) => {
            Some("Get_WMI is missing — the firmware ABI is older than 2")
        }
        (WmiStep::Invoke, WBEM_E_INVALID_METHOD) => {
            Some("this method is absent from the firmware's MSI_ACPI method table")
        }
        (WmiStep::ConnectServer, WBEM_E_INVALID_NAMESPACE) => {
            Some("root\\WMI is missing — is the WMI service enabled?")
        }
        (WmiStep::Locator, REGDB_E_CLASSNOTREG) => {
            Some("the WMI service is not registered — try `winmgmt /verifyrepository`")
        }
        _ => meaning(code).and_then(|m| m.hint),
    }
}

// ---------------------------------------------------------------------------
// Steps
// ---------------------------------------------------------------------------

/// The connection step that failed. Every failure the transport can report is
/// attributed to exactly one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WmiStep {
    /// `CoInitializeEx` on the calling thread.
    CoInitialize,
    /// `CoCreateInstance(CLSID_WbemLocator)`.
    Locator,
    /// `IWbemLocator::ConnectServer("root\\WMI")`.
    ConnectServer,
    /// Applying caller authentication and impersonation to a local COM proxy.
    ProxySecurity,
    /// `GetObject` for the class (or for `Package_32` / `Package_64`).
    ClassLookup,
    /// `SELECT * FROM MSI_ACPI` — instance discovery.
    InstanceQuery,
    /// The `Get_WMI` version handshake.
    Handshake,
    /// A later `ExecMethod` call (`EcBus::call` / `call_bare`).
    Invoke,
}

impl WmiStep {
    /// Every step, in connection order.
    pub const ALL: [WmiStep; 8] = [
        WmiStep::CoInitialize,
        WmiStep::Locator,
        WmiStep::ConnectServer,
        WmiStep::ProxySecurity,
        WmiStep::ClassLookup,
        WmiStep::InstanceQuery,
        WmiStep::Handshake,
        WmiStep::Invoke,
    ];

    /// Stable identifier, for logs and for [`WmiError::detail`].
    pub fn token(self) -> &'static str {
        match self {
            WmiStep::CoInitialize => "CoInitialize",
            WmiStep::Locator => "Locator",
            WmiStep::ConnectServer => "ConnectServer",
            WmiStep::ProxySecurity => "ProxySecurity",
            WmiStep::ClassLookup => "ClassLookup",
            WmiStep::InstanceQuery => "InstanceQuery",
            WmiStep::Handshake => "Handshake",
            WmiStep::Invoke => "Invoke",
        }
    }
}

impl fmt::Display for WmiStep {
    /// Sentence form, so an error reads "handshake failed (…)".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WmiStep::CoInitialize => "COM initialisation",
            WmiStep::Locator => "WMI locator creation",
            WmiStep::ConnectServer => "namespace connection",
            WmiStep::ProxySecurity => "WMI proxy security",
            WmiStep::ClassLookup => "class lookup",
            WmiStep::InstanceQuery => "instance query",
            WmiStep::Handshake => "handshake",
            WmiStep::Invoke => "invoke",
        })
    }
}

// ---------------------------------------------------------------------------
// Structured failure
// ---------------------------------------------------------------------------

/// A diagnosable transport failure: which step, which code, which WMI operation.
///
/// Rendered as `handshake failed (0x80070005 access denied) — WMI denied the ACPI
/// method call`. The operation name is kept out of [`fmt::Display`] so the
/// one-line form stays stable, and is included by [`WmiError::detail`] and by the
/// [`crate::error::Error`] conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WmiError {
    /// The step that failed.
    pub step: WmiStep,
    /// The HRESULT (or `WBEM_*`) code, as unsigned 32-bit.
    pub code: u32,
    /// The WMI operation, e.g. `ExecMethod Get_WMI` or `ExecQuery(SELECT * FROM MSI_ACPI)`.
    pub operation: String,
}

impl WmiError {
    /// Build one. `code` is the raw HRESULT value.
    pub fn new(step: WmiStep, code: u32, operation: impl Into<String>) -> Self {
        WmiError {
            step,
            code,
            operation: operation.into(),
        }
    }

    /// Short meaning of [`WmiError::code`], if this crate decodes it.
    pub fn code_name(&self) -> Option<&'static str> {
        code_name(self.code)
    }

    /// Remedy suggestion for this step and code, if known.
    pub fn hint(&self) -> Option<&'static str> {
        hint(self.step, self.code)
    }

    /// Whether the failure is an authorisation failure.
    pub fn is_access_denied(&self) -> bool {
        is_access_denied(self.code)
    }

    /// `0x80070005 access denied`, or just the hex value when the code is unknown.
    pub fn code_text(&self) -> String {
        match self.code_name() {
            Some(name) => format!("0x{:08X} {name}", self.code),
            None => format!("0x{:08X}", self.code),
        }
    }

    /// Multi-line form for logs and the "copy diagnostics" pane.
    pub fn detail(&self) -> String {
        format!(
            "{self}\n  step      : {} ({})\n  operation : {}\n  code      : 0x{:08X}",
            self.step,
            self.step.token(),
            self.operation,
            self.code
        )
    }
}

impl fmt::Display for WmiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed ({})", self.step, self.code_text())?;
        if let Some(hint) = self.hint() {
            write!(f, " — {hint}")?;
        }
        Ok(())
    }
}

impl std::error::Error for WmiError {}

impl From<WmiError> for crate::error::Error {
    /// The `EcBus` side keeps the operation name, since a failing method matters there.
    fn from(e: WmiError) -> Self {
        crate::error::Error::Wmi(format!("{e} [{}]", e.operation))
    }
}

impl From<WmiError> for String {
    /// Front ends that frame their own errors (`Result<_, String>`) can `?` this
    /// without losing the rendered step/code/hint.
    fn from(e: WmiError) -> Self {
        e.to_string()
    }
}

// ---------------------------------------------------------------------------
// Inventory data
// ---------------------------------------------------------------------------

/// Class names probed explicitly, in report order.
///
/// Enumeration of `root\WMI` can be partial (a provider may be unloaded); probing
/// these names keeps the report readable even when it is.
pub const PROBE_CLASSES: [&str; 7] = [
    "MSI_ACPI",
    "MSI_System",
    "MSI_AP",
    "MSI_CPU",
    "MSI_VGA",
    "MSI_Device",
    "MSI_Software",
];

/// One class in the inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassInfo {
    /// WMI class name, e.g. `MSI_ACPI`.
    pub name: String,
    /// Instances returned by the query. Failed queries are listed separately in the notes.
    pub instances: usize,
    /// `__PATH` of the first instance, when one came back.
    pub sample_path: Option<String>,
}

impl ClassInfo {
    /// Convenience constructor.
    pub fn new(name: impl Into<String>, instances: usize, sample_path: Option<String>) -> Self {
        ClassInfo {
            name: name.into(),
            instances,
            sample_path,
        }
    }
}

/// A read-only snapshot of what `root\WMI` currently exposes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WmiInventory {
    /// Namespaces that opened successfully (`root\WMI`, plus `root\CIMV2` as a control).
    pub namespaces: Vec<String>,
    /// Classes found, probes first.
    pub classes: Vec<ClassInfo>,
    /// ABI reported by `Get_WMI`, when the handshake was allowed.
    pub abi: Option<Abi>,
    /// The instance path the transport would use.
    pub instance_path: Option<String>,
    /// Everything that went wrong, one line each — never fatal.
    pub notes: Vec<String>,
}

impl WmiInventory {
    /// Empty inventory.
    pub fn new() -> Self {
        WmiInventory::default()
    }

    /// Append one note.
    pub fn note(&mut self, text: impl Into<String>) {
        self.notes.push(text.into());
    }

    /// The row for `name` (class names are compared case-insensitively, as WMI does).
    pub fn class(&self, name: &str) -> Option<&ClassInfo> {
        self.classes.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Whether any class was found at all.
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// [`render_text`] for this inventory.
    pub fn render(&self) -> String {
        render_text(self)
    }
}

/// Whether `name` is one of the vendor's classes (`MSI_` prefix, case-insensitive).
pub fn is_msi_class(name: &str) -> bool {
    let name = name.trim();
    name.len() > 4 && name.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("MSI_"))
}

/// `0 instances`, `1 instance`, `7 instances`.
pub fn format_instance_count(n: usize) -> String {
    if n == 1 {
        "1 instance".to_string()
    } else {
        format!("{n} instances")
    }
}

/// Probes first (fixed order), then every other enumerated `MSI_*` class, sorted.
///
/// De-duplicates case-insensitively, so a class that enumeration reports *and* that
/// the probe list mentions appears once.
pub fn plan_class_list(enumerated: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for probe in PROBE_CLASSES {
        push_unique(&mut out, probe.to_string());
    }
    let mut extra: Vec<&String> = enumerated.iter().filter(|n| is_msi_class(n)).collect();
    extra.sort_by_key(|n| n.to_ascii_lowercase());
    for name in extra {
        push_unique(&mut out, name.trim().to_string());
    }
    out
}

fn push_unique(out: &mut Vec<String>, name: String) {
    if !out.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
        out.push(name);
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Plain-text, monospace-friendly report for a "copy diagnostics" button.
///
/// Fixed columns, no colour, no trailing blank line — safe to paste into an issue.
pub fn render_text(inv: &WmiInventory) -> String {
    let mut out = String::new();

    out.push_str("WMI inventory (root\\WMI)\n");
    out.push_str("========================\n");

    let namespaces = if inv.namespaces.is_empty() {
        "none reachable".to_string()
    } else {
        inv.namespaces.join(", ")
    };
    out.push_str(&format!("namespace   : {namespaces}\n"));

    match &inv.instance_path {
        Some(path) => out.push_str(&format!("instance    : {path}\n")),
        None => out.push_str("instance    : not discovered\n"),
    }
    match inv.abi {
        Some(abi) => out.push_str(&format!("abi         : {abi}\n")),
        None => out.push_str("abi         : unknown (Get_WMI did not answer)\n"),
    }

    out.push('\n');
    out.push_str(&format!("classes ({})\n", inv.classes.len()));
    if inv.classes.is_empty() {
        out.push_str("  (none)\n");
    }
    for class in &inv.classes {
        let count = format_instance_count(class.instances);
        let tail = match &class.sample_path {
            Some(path) => format!("first: {path}"),
            None => "no instance path".to_string(),
        };
        out.push_str(&format!("  {:<24} {:<13} {}\n", class.name, count, tail));
    }

    out.push('\n');
    out.push_str(&format!("notes ({})\n", inv.notes.len()));
    if inv.notes.is_empty() {
        out.push_str("  (none)\n");
    }
    for note in &inv.notes {
        // Notes may embed a `WmiError::detail()`; keep continuation lines inside the
        // bullet so the block stays aligned when pasted into an issue.
        let mut lines = note.lines();
        if let Some(first) = lines.next() {
            out.push_str(&format!("  * {first}\n"));
        }
        for rest in lines {
            out.push_str(&format!("    {rest}\n"));
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Live inventory
// ---------------------------------------------------------------------------

/// Best-effort, read-only inventory of `root\WMI`. Never panics, needs no elevation.
///
/// Failures are recorded, not propagated: a denied class read appears in
/// [`WmiInventory::notes`] next to the code that caused it.
#[cfg(windows)]
pub fn inventory() -> WmiInventory {
    imp::inventory()
}

/// Best-effort, read-only inventory of `root\WMI`. Never panics, needs no elevation.
#[cfg(not(windows))]
pub fn inventory() -> WmiInventory {
    let mut inv = WmiInventory::default();
    inv.note("WMI inventory needs Windows; this build has no COM/WMI bindings");
    inv
}

#[cfg(windows)]
mod imp {
    //! The only part of this module that talks to COM.

    use super::{
        is_msi_class, plan_class_list, ClassInfo, WmiError, WmiInventory, WmiStep, PROBE_CLASSES,
        WBEM_E_INVALID_CLASS,
    };
    use crate::regs::WMI_NAMESPACE;
    use crate::transport::EcBus;
    use crate::wmi::{string_property, Session, WmiAcpi};
    use windows::Win32::System::Wmi::IWbemClassObject;

    /// Timeout for one `Next` on a class enumeration.
    const CLASS_TIMEOUT_MS: i32 = 2_000;
    /// Timeout for one `Next` on an instance query.
    const INSTANCE_TIMEOUT_MS: i32 = 2_000;
    /// Upper bound on classes kept from `meta_class`, so a hostile namespace cannot
    /// make the report unbounded.
    const MAX_CLASSES: usize = 4_096;
    /// Upper bound on instances counted per class.
    const MAX_INSTANCES: usize = 4_096;
    /// `root\CIMV2` is the control probe: if it opens, the WMI service itself works.
    const CONTROL_NAMESPACE: &str = "root\\CIMV2";

    pub(super) fn inventory() -> WmiInventory {
        let mut inv = WmiInventory::default();

        // 1. Namespace reachability.
        let session = match Session::open(WMI_NAMESPACE) {
            Ok(session) => {
                inv.namespaces.push(WMI_NAMESPACE.to_string());
                Some(session)
            }
            Err(e) => {
                inv.note(format!("namespace {WMI_NAMESPACE}: {}", describe(&e)));
                None
            }
        };
        match Session::open(CONTROL_NAMESPACE) {
            Ok(_) => {
                if !inv.namespaces.iter().any(|n| n == CONTROL_NAMESPACE) {
                    inv.namespaces.push(CONTROL_NAMESPACE.to_string());
                }
                inv.note(format!(
                    "control: {CONTROL_NAMESPACE} opened, so the WMI service itself answers"
                ));
            }
            Err(e) => inv.note(format!("namespace {CONTROL_NAMESPACE}: {}", describe(&e))),
        }
        let Some(session) = session else {
            return inv;
        };

        // 2. Enumerate the classes and keep the vendor's.
        let mut enumerated: Vec<String> = Vec::new();
        let enumeration = {
            let mut seen = 0usize;
            let mut sink = |obj: &IWbemClassObject| {
                seen += 1;
                if let Some(name) = string_property(obj, "__CLASS") {
                    if is_msi_class(&name) {
                        enumerated.push(name);
                    }
                }
                true
            };
            session.for_each(
                "SELECT * FROM meta_class",
                WmiStep::ClassLookup,
                CLASS_TIMEOUT_MS,
                MAX_CLASSES,
                &mut sink,
            )
        };
        match enumeration {
            Ok(seen) => inv.note(format!(
                "enumeration: SELECT * FROM meta_class -> {seen} classes, {} with the MSI_ prefix",
                enumerated.len()
            )),
            Err(e) => inv.note(format!("enumeration: {}", describe(&e))),
        }

        // 3. Count instances for the probes and for everything enumeration found.
        let mut absent = Vec::new();
        for name in plan_class_list(&enumerated) {
            match session.instance_scan(&name, INSTANCE_TIMEOUT_MS, MAX_INSTANCES) {
                Ok((instances, sample)) => {
                    inv.classes.push(ClassInfo::new(name, instances, sample));
                }
                Err(e) if e.code == WBEM_E_INVALID_CLASS => absent.push(name),
                Err(e) => inv.note(format!("{name}: {}", describe(&e))),
            }
        }
        if !absent.is_empty() {
            inv.note(format!(
                "classes not visible in {WMI_NAMESPACE} (0x{WBEM_E_INVALID_CLASS:08X} invalid class): {}",
                absent.join(", ")
            ));
        }

        // 4. The chosen instance path, without needing elevation.
        inv.instance_path = inv
            .class("MSI_ACPI")
            .and_then(|c| c.sample_path.clone());

        // 5. ABI — this is the one step that needs administrator, so record the
        //    failure verbatim: it is the difference between "not elevated" and
        //    "class missing".
        match WmiAcpi::connect() {
            Ok(acpi) => {
                inv.abi = Some(acpi.abi());
                inv.instance_path = Some(acpi.instance_path().to_string());
                inv.note(format!(
                    "handshake: Get_WMI answered, abi {}; {}",
                    acpi.abi(),
                    acpi.instance_source()
                ));
            }
            Err(e) => inv.note(format!("handshake: {}", describe(&e))),
        }

        // 6. Zero instances is a successful query, distinct from a missing class.
        let empty: Vec<&str> = PROBE_CLASSES
            .iter()
            .copied()
            .filter(|p| inv.class(p).is_some_and(|c| c.instances == 0))
            .collect();
        if !empty.is_empty() {
            inv.note(format!("classes present with no instances: {}", empty.join(", ")));
        }

        inv
    }

    /// `0x80070005 access denied — …`, then the operation in brackets.
    fn describe(e: &WmiError) -> String {
        format!("{e} [{}]", e.operation)
    }
}

// ---------------------------------------------------------------------------
// Tests — all portable, so they run on Linux CI as well as on Windows.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> WmiInventory {
        WmiInventory {
            namespaces: vec!["root\\WMI".to_string(), "root\\CIMV2".to_string()],
            classes: vec![
                ClassInfo::new(
                    "MSI_ACPI",
                    2,
                    Some("MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\"".to_string()),
                ),
                ClassInfo::new("MSI_System", 0, None),
            ],
            abi: Some(Abi::V3),
            instance_path: Some("MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\"".to_string()),
            notes: vec![
                "enumeration: SELECT * FROM meta_class -> 511 classes, 9 with the MSI_ prefix"
                    .to_string(),
            ],
        }
    }

    #[test]
    fn required_codes_all_have_a_name() {
        for (code, name) in [
            (E_ACCESSDENIED, "access denied"),
            (WBEM_E_NOT_FOUND, "not found"),
            (WBEM_E_INVALID_CLASS, "invalid class"),
            (WBEM_E_PROVIDER_NOT_FOUND, "provider not found"),
            (WBEM_E_FAILED, "provider failed"),
            (WBEM_E_ACCESS_DENIED, "access denied"),
        ] {
            assert_eq!(code_name(code), Some(name), "0x{code:08X}");
        }
    }

    #[test]
    fn unknown_code_is_none_and_renders_as_hex() {
        assert_eq!(meaning(0xDEAD_BEEF), None);
        let e = WmiError::new(WmiStep::Invoke, 0xDEAD_BEEF, "ExecMethod Get_EC");
        assert_eq!(e.to_string(), "invoke failed (0xDEADBEEF)");
    }

    #[test]
    fn handshake_access_denied_renders_the_documented_line() {
        let e = WmiError::new(WmiStep::Handshake, E_ACCESSDENIED, "ExecMethod Get_WMI");
        assert_eq!(
            e.to_string(),
            "handshake failed (0x80070005 access denied) — WMI denied the ACPI method call"
        );
    }

    #[test]
    fn both_access_denied_spellings_read_the_same() {
        let a = WmiError::new(WmiStep::Handshake, E_ACCESSDENIED, "x");
        let b = WmiError::new(WmiStep::Handshake, WBEM_E_ACCESS_DENIED, "x");
        assert!(a.is_access_denied() && b.is_access_denied());
        assert!(a
            .to_string()
            .contains("access denied) — WMI denied the ACPI method call"));
        assert!(b
            .to_string()
            .contains("access denied) — WMI denied the ACPI method call"));
        // The codes stay distinguishable — that is the point of the hex prefix.
        assert!(a.to_string().contains("0x80070005"));
        assert!(b.to_string().contains("0x80041003"));
    }

    #[test]
    fn hints_are_step_specific() {
        let handshake = hint(WmiStep::Handshake, E_ACCESSDENIED).unwrap();
        let class = hint(WmiStep::ClassLookup, E_ACCESSDENIED).unwrap();
        assert_eq!(handshake, "WMI denied the ACPI method call");
        assert_ne!(handshake, class);
        assert_eq!(
            hint(WmiStep::ClassLookup, WBEM_E_INVALID_CLASS),
            Some("WMI could not find the requested class in this namespace")
        );
        assert_eq!(
            hint(WmiStep::InstanceQuery, WBEM_E_NOT_FOUND),
            Some("WMI could not find the requested object")
        );
        assert_eq!(hint(WmiStep::CoInitialize, 0x1234_5678), None);
    }

    #[test]
    fn class_lookup_versus_handshake_are_distinguishable_in_text() {
        // "not elevated" must not read like "class missing".
        let denied = WmiError::new(WmiStep::Handshake, E_ACCESSDENIED, "ExecMethod Get_WMI");
        let missing = WmiError::new(WmiStep::ClassLookup, WBEM_E_INVALID_CLASS, "GetObject(MSI_ACPI)");
        assert!(denied.is_access_denied() && !missing.is_access_denied());
        assert!(!denied.to_string().contains("administrator"));
        assert!(missing.to_string().contains("invalid class"));
        assert!(missing.to_string().contains("could not find the requested class"));
    }

    #[test]
    fn invalid_class_during_inventory_does_not_imply_a_prior_lookup() {
        let error = WmiError::new(WmiStep::InstanceQuery, WBEM_E_INVALID_CLASS,
            "IEnumWbemClassObject::Next(ExecQuery(SELECT * FROM MSI_AP))");
        let detail = error.detail();
        assert!(detail.contains("the requested WMI class is not visible in this namespace"));
        assert!(detail.contains("SELECT * FROM MSI_AP"));
        assert!(!detail.contains("MSI_ACPI"));
    }

    #[test]
    fn detail_keeps_step_and_operation() {
        let e = WmiError::new(WmiStep::InstanceQuery, WBEM_E_NOT_FOUND, "ExecQuery(SELECT * FROM MSI_ACPI)");
        let detail = e.detail();
        assert!(detail.starts_with("instance query failed (0x80041002 not found) — "));
        assert!(detail.contains("step      : instance query (InstanceQuery)"));
        assert!(detail.contains("operation : ExecQuery(SELECT * FROM MSI_ACPI)"));
        assert!(detail.contains("code      : 0x80041002"));
    }

    #[test]
    fn every_step_has_a_stable_token_and_phrase() {
        assert_eq!(WmiStep::ALL.len(), 8);
        for step in WmiStep::ALL {
            assert!(!step.token().is_empty());
            assert!(!step.to_string().is_empty());
            // Tokens are bare CamelCase identifiers; phrases are prose that never
            // repeats the token verbatim.
            assert!(step.token().chars().next().unwrap().is_uppercase(), "{step:?}");
            assert!(step.token().chars().all(|c| c.is_ascii_alphanumeric()), "{step:?}");
            assert_ne!(step.to_string(), step.token());
        }
        assert_eq!(WmiStep::InstanceQuery.token(), "InstanceQuery");
        assert_eq!(WmiStep::InstanceQuery.to_string(), "instance query");
        assert_eq!(WmiStep::Handshake.to_string(), "handshake");
    }

    #[test]
    fn error_conversion_to_the_crate_error_names_the_operation() {
        let e = WmiError::new(WmiStep::Invoke, E_ACCESSDENIED, "ExecMethod Set_Fan");
        let crate_error = crate::error::Error::from(e);
        let text = crate_error.to_string();
        assert!(text.starts_with("WMI: invoke failed (0x80070005 access denied) — "));
        assert!(text.ends_with("[ExecMethod Set_Fan]"));
    }

    #[test]
    fn msi_filter_matches_only_the_vendor_prefix() {
        for good in ["MSI_ACPI", "MSI_System", "MSI_", "msi_ap", "MSI_X"] {
            assert_eq!(is_msi_class(good), good.len() > 4, "{good}");
        }
        for bad in ["", "MSI", "ACPI_MSI", "NOT_MSI_ACPI", "MSI-ACPI", "M SI_ACPI", "MSI\u{0}_ACPI"] {
            assert!(!is_msi_class(bad), "{bad}");
        }
        // Surrounding whitespace is tolerated (WMI never sends it, humans do).
        assert!(is_msi_class("MSI_ACPI "));
        assert!(is_msi_class(" MSI_ACPI"));
    }

    #[test]
    fn plan_puts_probes_first_then_extras_without_duplicates() {
        let enumerated: Vec<String> = [
            "MSI_ZZZ",
            "MSI_ACPI",   // also a probe
            "msi_acpi",   // case variant of the same probe
            "MSI_Accelerator",
            "Other_Class", // not MSI_
            "MSI_AP",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let plan = plan_class_list(&enumerated);
        let probes: Vec<String> = PROBE_CLASSES.iter().map(|p| p.to_string()).collect();
        assert_eq!(plan[..PROBE_CLASSES.len()].to_vec(), probes);
        assert_eq!(
            plan[PROBE_CLASSES.len()..].to_vec(),
            vec!["MSI_Accelerator".to_string(), "MSI_ZZZ".to_string()]
        );
        // Probes appear exactly once each, whatever the enumeration said.
        for probe in PROBE_CLASSES {
            assert_eq!(plan.iter().filter(|n| n.eq_ignore_ascii_case(probe)).count(), 1);
        }
    }

    #[test]
    fn plan_with_empty_enumeration_is_just_the_probes() {
        let probes: Vec<String> = PROBE_CLASSES.iter().map(|p| p.to_string()).collect();
        assert_eq!(plan_class_list(&[]), probes);
        assert_eq!(plan_class_list(&["bogus".to_string()]), probes);
    }

    #[test]
    fn instance_counts_read_naturally() {
        assert_eq!(format_instance_count(0), "0 instances");
        assert_eq!(format_instance_count(1), "1 instance");
        assert_eq!(format_instance_count(2), "2 instances");
        assert_eq!(format_instance_count(255), "255 instances");
    }

    #[test]
    fn render_text_has_the_documented_shape() {
        let text = render_text(&sample());
        let lines: Vec<&str> = text.lines().collect();

        assert_eq!(lines[0], "WMI inventory (root\\WMI)");
        assert_eq!(lines[1], "========================");
        assert_eq!(lines[2], "namespace   : root\\WMI, root\\CIMV2");
        assert_eq!(
            lines[3],
            "instance    : MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\""
        );
        assert_eq!(lines[4], "abi         : 3 (MSI_ACPI V3 table)");
        assert_eq!(lines[5], "");
        assert_eq!(lines[6], "classes (2)");
        assert!(lines[7].starts_with("  MSI_ACPI "), "{}", lines[7]);
        assert!(lines[7].ends_with("first: MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\""));
        assert!(lines[8].starts_with("  MSI_System "));
        assert!(lines[8].ends_with("no instance path"));
        assert_eq!(lines[9], "");
        assert_eq!(lines[10], "notes (1)");
        assert!(lines[11].starts_with("  * enumeration: "));
        assert_eq!(lines.len(), 12);
        // Monospace alignment: the count column starts at the same offset on every row.
        let count_col = |line: &str| line.find("instance").unwrap() - 2; // "2 "/"0 "
        assert_eq!(count_col(lines[7]), count_col(lines[8]));
        assert_eq!(lines[7].find("2 instances"), lines[8].find("0 instances"));
    }

    #[test]
    fn render_text_is_deterministic_and_ends_with_one_newline() {
        let a = render_text(&sample());
        let b = sample().render();
        assert_eq!(a, b);
        assert!(a.ends_with('\n'));
        assert!(!a.ends_with("\n\n"));
    }

    #[test]
    fn render_text_survives_an_empty_inventory() {
        let text = render_text(&WmiInventory::new());
        assert!(text.contains("namespace   : none reachable"));
        assert!(text.contains("instance    : not discovered"));
        assert!(text.contains("abi         : unknown (Get_WMI did not answer)"));
        assert!(text.contains("classes (0)\n  (none)"));
        assert!(text.contains("notes (0)\n  (none)"));
    }

    #[test]
    fn render_text_quotes_denied_class_notes_verbatim() {
        let mut inv = WmiInventory::new();
        inv.classes.push(ClassInfo::new("MSI_ACPI", 0, None));
        inv.note(format!(
            "MSI_ACPI: {}",
            WmiError::new(WmiStep::InstanceQuery, WBEM_E_ACCESS_DENIED, "ExecQuery(SELECT * FROM MSI_ACPI)")
                .detail()
        ));
        let text = render_text(&inv);
        assert!(text.contains("0x80041003 access denied"));
        assert!(text.contains("WMI denied access to live instances"));
        assert!(text.contains("ExecQuery(SELECT * FROM MSI_ACPI)"));
        // Multi-line details are indented, never unaligned.
        assert!(text.contains("\n  * MSI_ACPI: instance query failed"));
    }

    #[test]
    fn inventory_lookup_is_case_insensitive_and_empty_is_honest() {
        let inv = sample();
        assert!(inv.class("msi_acpi").is_some());
        assert!(inv.class("MSI_VGA").is_none());
        assert!(!inv.is_empty());
        assert!(WmiInventory::new().is_empty());
    }

    #[test]
    fn non_windows_inventory_reports_why_it_is_empty() {
        // On Windows this asserts the opposite branch, so only check the invariant
        // that matters everywhere: it returns, and it explains itself.
        let inv = inventory();
        assert!(!inv.render().is_empty());
        #[cfg(not(windows))]
        {
            assert!(inv.classes.is_empty());
            assert!(inv.notes.iter().any(|n| n.contains("needs Windows")));
        }
    }
}

/// A golden copy of the whole report, built from the shape a real machine produces
/// when the class is present but the process is not elevated.
#[cfg(test)]
mod example {
    use super::{render_text, ClassInfo, WmiInventory};
    use crate::error::Abi;

    fn inventory() -> WmiInventory {
        WmiInventory {
            namespaces: vec!["root\\WMI".to_string(), "root\\CIMV2".to_string()],
            classes: vec![
                ClassInfo::new(
                    "MSI_ACPI",
                    2,
                    Some("MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\"".to_string()),
                ),
                ClassInfo::new(
                    "MSI_System",
                    1,
                    Some("MSI_System.InstanceName=\"ACPI\\PNP0C14\\0_0\"".to_string()),
                ),
                ClassInfo::new("MSI_AP", 0, None),
                ClassInfo::new("MSI_VGA", 0, None),
            ],
            abi: Some(Abi::V3),
            instance_path: Some("MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\"".to_string()),
            notes: vec![
                "enumeration: SELECT * FROM meta_class -> 511 classes, 9 with the MSI_ prefix"
                    .to_string(),
                "handshake: handshake failed (0x80070005 access denied) — WMI denied the ACPI method call [ExecMethod Get_WMI]".to_string(),
                "MSI_VGA: instance query failed (0x80041010 invalid class) — the provider did not register this class [ExecQuery(SELECT * FROM MSI_VGA)]".to_string(),
                "control: root\\CIMV2 opened, so the WMI service itself answers".to_string(),
            ],
        }
    }

    /// The exact text a "copy diagnostics" button puts on the clipboard.
    #[test]
    fn copy_diagnostics_text_is_stable() {
        let expected = concat!(
            "WMI inventory (root\\WMI)\n",
            "========================\n",
            "namespace   : root\\WMI, root\\CIMV2\n",
            "instance    : MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\"\n",
            "abi         : 3 (MSI_ACPI V3 table)\n",
            "\n",
            "classes (4)\n",
            "  MSI_ACPI                 2 instances   first: MSI_ACPI.InstanceName=\"ACPI\\PNP0C14\\0_0\"\n",
            "  MSI_System               1 instance    first: MSI_System.InstanceName=\"ACPI\\PNP0C14\\0_0\"\n",
            "  MSI_AP                   0 instances   no instance path\n",
            "  MSI_VGA                  0 instances   no instance path\n",
            "\n",
            "notes (4)\n",
            "  * enumeration: SELECT * FROM meta_class -> 511 classes, 9 with the MSI_ prefix\n",
            "  * handshake: handshake failed (0x80070005 access denied) — WMI denied the ACPI method call [ExecMethod Get_WMI]\n",
            "  * MSI_VGA: instance query failed (0x80041010 invalid class) — the provider did not register this class [ExecQuery(SELECT * FROM MSI_VGA)]\n",
            "  * control: root\\CIMV2 opened, so the WMI service itself answers\n",
        );
        assert_eq!(render_text(&inventory()), expected);
    }
}
