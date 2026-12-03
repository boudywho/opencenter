//! Prerequisite check + bounded, honest automatic repair.
//!
//! This module answers one question — *can this machine run the ACPI WMI calls
//! this crate makes, and if not, why not?* — and then fixes exactly one class of
//! failure: a stopped **Windows-shipped** service that Windows itself will happily
//! start.
//!
//! It is deliberately **not** "install the dependencies like MSI Center does".
//! Nothing here downloads anything, installs anything, creates a service, writes
//! the registry, or shells out to `sc.exe` / `netsh`. [`repair`] may only call
//! `StartServiceW` on `Winmgmt`, and only after [`check`] saw it stopped.
//!
//! # Why MSI's own services are **not** prerequisites
//!
//! A stock MSI Center installation registers three services —
//! `MSIAPService`, `MSI_Central_Service` and `OmApSvcBroker` — and it is tempting
//! to treat their absence as a broken prerequisite. They are not:
//!
//! * `MSIAPService` / `OmApSvcBroker` are an **elevation broker**. MSI Center's UI
//!   runs unelevated and asks the broker to perform privileged work on its behalf.
//!   This crate does not broker anything: the single process is manifested
//!   `requireAdministrator` and calls the EC itself, so an unelevated-UI broker has
//!   no job to do here.
//! * `MSI_Central_Service` is MSI Center's own updater/telemetry host. We do not
//!   ship an updater, do not phone home, and have no background work to host.
//! * The **WMI provider is not in any of those services**. `MSI_ACPI` is exposed by
//!   the firmware: the ACPI namespace declares `ACPI\PNP0C14` (Microsoft's ACPI WMI
//!   mapper, `mofcomp`-ed from the DSDT's `_WDG`), and Windows' own `WmiAcpi`/`ACPI`
//!   stack publishes it into `root\WMI`. A machine with all three MSI services
//!   removed still answers `Get_WMI`; a machine with no `PNP0C14` device answers
//!   nothing no matter how many services are installed.
//!
//! So: **we are not bundling MSI's services, we never install them, and we do not
//! require them.** Requiring them would make this app depend on the very stack it
//! replaces. What the app really needs is (a) `Winmgmt` reachable, (b) an ACPI WMI
//! device in the firmware, (c) an elevated token, and (d) a supported OS — and
//! those four are exactly what [`check`] probes.
//!
//! # `Winmgmt` is trigger-started — "stopped" is not fatal by itself
//!
//! `Winmgmt` runs with `SERVICE_TRIGGER_START` on the WMI namespace paths, so on a
//! healthy box it is *Stopped* until something touches `root\WMI`, then starts on
//! demand. A `Stopped` reading is therefore **not** proof of a broken machine, and
//! [`check`] says so in the problem text rather than declaring failure.
//!
//! What *is* fatal is a `Winmgmt` that refuses to start. The usual cause is the
//! ACPI namespace: the WMI service loads the ACPI mapper (`WmiAcpi`) as part of its
//! provider set, and a firmware whose `PNP0C14` device fails to start (or is absent
//! from the DSDT) leaves `Winmgmt` dead in `SERVICE_STOPPED` with event-log error
//! `0x8007001F`/`0x80041014` instead of trigger-starting. That is why the report
//! shows the service state **and** the enumerated `PNP0C14` devices side by side:
//! "service stopped, zero devices" and "service stopped, one device" are different
//! bugs with different remedies.
//!
//! # OS version: `RtlGetVersion`, never `VerifyVersionInfo`
//!
//! `VerifyVersionInfo` / `GetVersionEx` are shimmed by the compatibility layer and
//! **lie** unless the binary carries a `<compatibility>` manifest section: an
//! unmanifested process is told it runs on Windows 8 (6.2), forever. `ntdll!RtlGetVersion`
//! is not shimmed and reports the real `major.minor.build`, which is what the report
//! shows. (`crates/opencenter` does embed a manifest, but this crate is also linked
//! into `opencenter-cli` and into tests, and a version probe that depends on
//! manifest state is a bug waiting to happen.)
//!
//! # No third-party runtime is required
//!
//! See [`THIRD_PARTY_RUNTIME_DLLS`] — the list is empty, and the evidence is the
//! release binary's import table, quoted there.
//!
//! # Why some Win32 calls here are hand-declared
//!
//! `Cargo.toml` enables a fixed set of `windows` features. Service control
//! (`Win32_System_Services`) and `ntdll!RtlGetVersion` are outside that set, and this
//! change is scoped to this file plus one `pub mod` line, so those six entry points
//! are declared with `#[link]` against `advapi32`/`ntdll` instead of widening the
//! feature list. The declarations are ABI-exact (`extern "system"`, `DWORD`/`BOOL`
//! as `u32`/`i32`, `SC_HANDLE` as an opaque pointer) and each call site carries a
//! `// SAFETY:` note. Everything else — the registry enumeration, the token query —
//! uses the `windows` crate bindings that are already enabled.
//!
//! # Shape of the API
//!
//! * [`check`] — never panics, never writes, never blocks meaningfully. Every probe
//!   failure becomes a [`Problem`] with a remedy; a probe that *cannot run* is still
//!   reported, so the report can never be silently empty.
//! * [`repair`] — acts only on [`Problem::repairable`] entries. Today that is exactly
//!   "start a stopped `Winmgmt` and wait (bounded, 10 s) for `SERVICE_RUNNING`".
//! * [`render_text`] — the block the GUI shows and the user pastes into a bug report.
//!
//! `repair` blocks for up to [`START_TIMEOUT`], so a GUI must call it off the render
//! thread.
//!
//! On a non-Windows host [`check`] returns a report with a single `not-windows`
//! problem and [`repair`] returns an empty vector: there is nothing to start and
//! nothing to pretend.

use core::fmt;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// The WMI service. Shipped with Windows; trigger-started on demand.
pub const WINMGMT: &str = "Winmgmt";

/// Hard upper bound on how long [`repair`] waits for `SERVICE_RUNNING`.
///
/// `Winmgmt` normally reaches `SERVICE_RUNNING` in well under a second; 10 s is the
/// budget for a machine whose provider set is cold and whose disk is busy. When the
/// budget expires we report the last observed state instead of hanging.
pub const START_TIMEOUT: core::time::Duration = core::time::Duration::from_secs(10);

/// Poll interval used while waiting for `SERVICE_RUNNING`.
pub const POLL_INTERVAL: core::time::Duration = core::time::Duration::from_millis(150);

/// Third-party runtime DLLs this crate's binaries import: **none**.
///
/// Evidence (release binary, `objdump -p dist/opencenter.exe | grep 'DLL Name'`, with
/// the case-duplicated kernel32/shell32/user32 entries collapsed):
///
/// ```text
/// ADVAPI32.dll  GDI32.dll  KERNEL32.dll  OPENGL32.dll  SHELL32.dll  USER32.dll
/// api-ms-win-core-synch-l1-2-0.dll  bcryptprimitives.dll  dwmapi.dll  imm32.dll
/// msvcrt.dll  ntdll.dll  ole32.dll  oleaut32.dll  shlwapi.dll  uxtheme.dll
/// ```
///
/// Every name in that table is a component of Windows itself. `msvcrt.dll` is the
/// OS copy of the C runtime (present in `%SystemRoot%\System32` on every install),
/// not the redistributable `vcruntime140.dll` family, because the GNU toolchain links
/// against the system CRT. There is no VC++ redistributable, no .NET, no
/// `MSIAPService` shim, and no MSI runtime to install — which is why [`check`] has no
/// runtime-DLL probe at all. If a future build ever gains a native dependency, list
/// it here and add the probe; the empty slice is the assertion, see
/// `third_party_runtime_is_empty`.
pub const THIRD_PARTY_RUNTIME_DLLS: &[&str] = &[];

/// Every [`Problem::id`] this module can emit, in report order.
///
/// A GUI can match on these; the unit tests assert that everything [`check`]
/// constructs is a member, so an id can never drift out of the list unnoticed.
pub const PROBLEM_IDS: &[&str] = &[
    "not-windows",
    "os-version-unknown",
    "not-elevated",
    "wmi-service-probe-failed",
    "wmi-service-not-running",
    "wmi-service-start-pending",
    "wmi-service-not-installed",
    "wmi-service-unknown",
    "acpi-enum-failed",
    "acpi-wmi-missing",
    "acpi-wmi-service-missing",
];

/// Remedy text for the one problem [`repair`] can fix.
pub const REMEDY_START_WINMGMT: &str = "run repair(): StartServiceW(\"Winmgmt\"), then poll \
     QueryServiceStatusEx until SERVICE_RUNNING (10 s budget). Winmgmt is trigger-started, so a \
     stopped service is only a fault when it refuses to come up";

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// State of the WMI service, as the service control manager reports it.
///
/// [`ServiceState::Unknown`] carries the raw `dwCurrentState` so an exotic state
/// (paused, stop-pending, continue-pending) is visible instead of being folded into
/// a wrong bucket. `Unknown(0)` is the one synthetic value: it means "the probe never
/// ran" (non-Windows build, or a probe that failed before the status query).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// `SERVICE_RUNNING` (4).
    Running,
    /// `SERVICE_STOPPED` (1) — not fatal on its own, see the module docs.
    Stopped,
    /// `SERVICE_START_PENDING` (2).
    StartPending,
    /// `OpenServiceW` reported `ERROR_SERVICE_DOES_NOT_EXIST` (1060).
    NotInstalled,
    /// Any other `dwCurrentState`; 0 means "not probed".
    Unknown(u32),
}

impl ServiceState {
    /// Map a raw `SERVICE_STATUS_PROCESS::dwCurrentState`. **Pure.**
    ///
    /// Only the three states the report models are named; `SERVICE_STOP_PENDING` (3),
    /// `SERVICE_CONTINUE_PENDING` (5), `SERVICE_PAUSE_PENDING` (6) and
    /// `SERVICE_PAUSED` (7) stay [`ServiceState::Unknown`] with their code, because
    /// calling a paused service "running" would be a lie and calling a stop-pending
    /// one "stopped" would be premature.
    #[must_use]
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            1 => ServiceState::Stopped,
            2 => ServiceState::StartPending,
            4 => ServiceState::Running,
            other => ServiceState::Unknown(other),
        }
    }

    /// Raw `dwCurrentState` back, or `None` for [`ServiceState::NotInstalled`].
    #[must_use]
    pub fn code(self) -> Option<u32> {
        match self {
            ServiceState::Running => Some(4),
            ServiceState::Stopped => Some(1),
            ServiceState::StartPending => Some(2),
            ServiceState::NotInstalled => None,
            ServiceState::Unknown(code) => Some(code),
        }
    }

    /// Is the service up?
    #[must_use]
    pub fn is_running(self) -> bool {
        matches!(self, ServiceState::Running)
    }

    /// Does the service exist in the SCM database at all?
    #[must_use]
    pub fn is_installed(self) -> bool {
        !matches!(self, ServiceState::NotInstalled)
    }

    /// Short lowercase label, the same text [`render_text`] prints.
    #[must_use]
    pub fn label(self) -> String {
        self.to_string()
    }
}

impl fmt::Display for ServiceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServiceState::Running => f.write_str("running"),
            ServiceState::Stopped => f.write_str("stopped"),
            ServiceState::StartPending => f.write_str("start pending"),
            ServiceState::NotInstalled => f.write_str("not installed"),
            // 0 is our own sentinel for "no probe ran"; do not print "code 0" and
            // invite the reader to look up a service state that does not exist.
            ServiceState::Unknown(0) => f.write_str("unknown (not probed)"),
            ServiceState::Unknown(code) => write!(f, "unknown (code {code})"),
        }
    }
}

/// One `ACPI\PNP0C14\<instance>` device node and the values we could read from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpiDevice {
    /// Full device instance id, e.g. `ACPI\PNP0C14\0`.
    pub instance: String,
    /// `Service` value: the driver that claimed the node. `None` when the value is
    /// absent/unreadable — which is the "device is there but the class is missing"
    /// case, reported as a [`Problem`].
    pub service: Option<String>,
    /// `DeviceDesc` value: the firmware-supplied description, best effort.
    pub description: Option<String>,
}

impl fmt::Display for AcpiDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let service = self.service.as_deref().unwrap_or("(none)");
        match &self.description {
            Some(desc) => write!(f, "{}  service={}  desc=\"{}\"", self.instance, service, desc),
            None => write!(f, "{}  service={}  desc=(none)", self.instance, service),
        }
    }
}

/// Real OS version, from `ntdll!RtlGetVersion`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl OsVersion {
    /// Build a version and drop a zero major (never produced by `RtlGetVersion`).
    #[must_use]
    pub fn new(major: u32, minor: u32, build: u32) -> Self {
        OsVersion {
            major,
            minor,
            build,
        }
    }

    /// `major >= 10` — every OS this crate was verified against.
    #[must_use]
    pub fn is_windows_10_or_newer(self) -> bool {
        self.major >= 10
    }
}

impl fmt::Display for OsVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.build)
    }
}

/// One thing that is wrong, in words a user can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Stable machine-readable id; always one of [`PROBLEM_IDS`].
    pub id: &'static str,
    /// What was observed, including the raw error when there was one.
    pub detail: String,
    /// Whether [`repair`] can fix it. `true` today means "start a stopped service".
    pub repairable: bool,
    /// What the user (or [`repair`]) should do about it.
    pub remedy: String,
}

/// Everything [`check`] observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrereqReport {
    pub wmi_service: ServiceState,
    /// Sorted by instance id; see [`sort_devices`].
    pub acpi_devices: Vec<AcpiDevice>,
    pub elevated: bool,
    /// `None` when `RtlGetVersion` failed (also `None` on non-Windows).
    pub os: Option<OsVersion>,
    /// Never empty when a probe failed — a failure is never hidden.
    pub problems: Vec<Problem>,
}

impl PrereqReport {
    /// Is every prerequisite satisfied?
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.problems.is_empty()
    }

    /// Does [`repair`] have anything to try?
    #[must_use]
    pub fn repairable(&self) -> Vec<&Problem> {
        self.problems.iter().filter(|p| p.repairable).collect()
    }

    /// Append a problem, if there is one. Private helper for the Windows probe;
    /// on a non-Windows host the only report is built without it.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn push(&mut self, problem: Option<Problem>) {
        if let Some(problem) = problem {
            debug_assert!(
                PROBLEM_IDS.contains(&problem.id),
                "problem id {:?} is not in PROBLEM_IDS",
                problem.id
            );
            self.problems.push(problem);
        }
    }
}

/// What [`repair`] actually did for one problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairOutcome {
    /// The [`Problem::id`] this outcome answers.
    pub id: &'static str,
    pub ok: bool,
    pub detail: String,
}

// ---------------------------------------------------------------------------
// Pure construction helpers (unit-tested on every host)
// ---------------------------------------------------------------------------

/// Build the [`Problem`] for a service state, or `None` when nothing is wrong.
///
/// **Pure.** This is the whole policy of "is a service state a fault?", in one
/// place, so the Windows probe cannot disagree with the text the GUI shows. The
/// coded "the probe itself failed" variant is
/// [`wmi_probe_failed_problem`], because only the probe knows the Win32 code.
#[must_use]
pub fn service_problem(state: ServiceState) -> Option<Problem> {
    match state {
        ServiceState::Running => None,
        ServiceState::Stopped => Some(Problem {
            id: "wmi-service-not-running",
            detail: "Winmgmt reports SERVICE_STOPPED. Winmgmt is trigger-started on the WMI \
                     namespace paths, so this is not by itself fatal — but if a root\\WMI call \
                     then fails, this is where to look. The usual cause of a Winmgmt that will \
                     not start is a firmware ACPI namespace whose PNP0C14 device does not \
                     start: the service cannot load its ACPI provider and stays stopped."
                .to_string(),
            repairable: true,
            remedy: REMEDY_START_WINMGMT.to_string(),
        }),
        ServiceState::StartPending => Some(Problem {
            id: "wmi-service-start-pending",
            detail: "Winmgmt reports SERVICE_START_PENDING: a start is already in flight. \
                     repair() waits for it to finish instead of starting it twice."
                .to_string(),
            repairable: true,
            remedy: REMEDY_START_WINMGMT.to_string(),
        }),
        ServiceState::NotInstalled => Some(Problem {
            id: "wmi-service-not-installed",
            detail: "OpenServiceW(\"Winmgmt\") reported ERROR_SERVICE_DOES_NOT_EXIST (1060): the \
                     service is absent from the SCM database, so nothing in root\\WMI can answer."
                .to_string(),
            repairable: false,
            remedy: "repair() may only start a service that exists — it never creates one. The \
                     WMI service is part of Windows: re-run Windows Setup's repair, or check that \
                     the image was not stripped (Winmgmt is disabled in some custom/N editions)."
                .to_string(),
        }),
        // The sentinel only reaches this function if a caller passes it explicitly;
        // `win::check` reports the failing code through `wmi_probe_failed_problem`
        // instead, so the user sees *why* the probe failed, not just that it did.
        ServiceState::Unknown(0) => Some(Problem {
            id: "wmi-service-probe-failed",
            detail: "the Winmgmt probe never completed, so its state is unknown (0 is the \
                     sentinel for \"not probed\", not a Win32 state)."
                .to_string(),
            repairable: false,
            remedy: "re-run with administrator rights to rule out access denied on the SCM; a \
                     probe that still fails is a bug worth reporting with the render_text() \
                     block attached."
                .to_string(),
        }),
        ServiceState::Unknown(code) => Some(Problem {
            id: "wmi-service-unknown",
            detail: format!(
                "Winmgmt reports dwCurrentState = {code}, a state this build does not model \
                 (stop/continue/pause pending or paused)."
            ),
            repairable: false,
            remedy: "inspect the service by hand (services.msc) and restart the machine; \
                     repair() only acts on Stopped and StartPending, so it will not touch a \
                     paused or stop-pending service."
                .to_string(),
        }),
    }
}

/// The problem for a service probe that failed before the status query. **Pure.**
///
/// Kept separate from [`service_problem`] so the raw Win32 code appears once: the
/// probe knows the error, the renderer only knows the state.
#[must_use]
pub fn wmi_probe_failed_problem(code: u32) -> Problem {
    Problem {
        id: "wmi-service-probe-failed",
        detail: format!(
            "the {WINMGMT} probe failed (Win32 error {code}) while opening the service control \
             manager or the service, so its state is unknown."
        ),
        repairable: false,
        remedy: "re-run with administrator rights to rule out access denied on the SCM; a probe \
                 that still fails is a bug worth reporting with the render_text() block attached."
            .to_string(),
    }
}

/// The problem for a filtered (non-elevated) process token, or `None` when elevated.
/// **Pure.**
///
/// `CheckTokenMembership` on the Administrators SID returns `true` only when the SID
/// is *enabled* in the token, so a member of Administrators who launched the process
/// through UAC filtering — the SID is `SE_GROUP_USE_FOR_DENY_ONLY` — reads as `false`
/// here. That is the distinction that matters: a filtered token cannot drive the
/// ACPI WMI methods.
#[must_use]
pub fn elevation_problem(elevated: bool) -> Option<Problem> {
    if elevated {
        return None;
    }
    Some(Problem {
        id: "not-elevated",
        detail: "CheckTokenMembership(Administrators) says the Administrators SID is not \
                 enabled in this process token: the process runs with a filtered \
                 (non-elevated) token."
            .to_string(),
        repairable: false,
        remedy: "restart OpenCenter as administrator. OpenCenter is manifested \
                 requireAdministrator, so a normal launch is elevated; a debugger, a scheduled \
                 task or a stripped manifest is not, and MSI_ACPI reads/writes will then fail \
                 with E_ACCESSDENIED."
            .to_string(),
    })
}

/// The problem for a token query that failed outright. **Pure.**
///
/// Still reported as `not-elevated`, because "cannot tell" must fail closed: the
/// caller gets the safe answer plus the reason.
#[must_use]
pub fn elevation_query_failed_problem(detail: &str) -> Problem {
    Problem {
        id: "not-elevated",
        detail: format!("could not query the process token, treated as not elevated: {detail}"),
        repairable: false,
        remedy: "restart OpenCenter as administrator; if this persists the token query itself \
                 is broken, which is worth reporting."
            .to_string(),
    }
}

/// The problem for an `RtlGetVersion` failure. **Pure.** Informational only.
#[must_use]
pub fn os_version_problem(detail: &str) -> Problem {
    Problem {
        id: "os-version-unknown",
        detail: detail.to_string(),
        repairable: false,
        remedy: "the OS version is informational and does not block hardware access; include \
                 this line if the rest of the check looks wrong."
            .to_string(),
    }
}

/// The problem for a failed device-tree walk. **Pure.**
///
/// Distinct from [`missing_acpi_problem`] on purpose: a walk that failed must never
/// be read as "your firmware has no ACPI WMI device".
#[must_use]
pub fn acpi_enum_failed_problem(detail: &str) -> Problem {
    Problem {
        id: "acpi-enum-failed",
        detail: detail.to_string(),
        repairable: false,
        remedy: "the device tree could not be read, so \"no ACPI WMI device\" cannot be \
                 concluded; re-run elevated before believing that verdict."
            .to_string(),
    }
}

/// Sort the device list by instance id (ASCII case-insensitive, then raw) and drop
/// duplicate instances. **Pure.**
///
/// The registry enumerates in unspecified order, so without this the pasted report
/// would differ between runs and between machines for the same hardware.
pub fn sort_devices(devices: &mut Vec<AcpiDevice>) {
    devices.sort_by(|a, b| {
        let key = |s: &str| s.to_ascii_lowercase();
        key(&a.instance)
            .cmp(&key(&b.instance))
            .then_with(|| a.instance.cmp(&b.instance))
    });
    devices.dedup_by(|a, b| a.instance.eq_ignore_ascii_case(&b.instance));
}

/// The problem for a device list that contains no `PNP0C14` node at all. **Pure.**
#[must_use]
pub fn missing_acpi_problem(devices: &[AcpiDevice]) -> Option<Problem> {
    if !devices.is_empty() {
        return None;
    }
    Some(Problem {
        id: "acpi-wmi-missing",
        detail: "no ACPI\\PNP0C14 device node exists under \
                 HKLM\\SYSTEM\\CurrentControlSet\\Enum\\ACPI. The firmware exposes no ACPI WMI \
                 mapper, so there is no MSI_ACPI provider to call and no amount of service \
                 repair will create one."
            .to_string(),
        repairable: false,
        remedy: "this is a firmware/model matter: update the BIOS/UEFI, or accept that this \
                 machine has no MSI ACPI WMI interface. repair() never writes the registry and \
                 never installs a driver, so it cannot invent the device."
            .to_string(),
    })
}

/// The problem for a `PNP0C14` node whose `Service` value is missing. **Pure.**
///
/// This is the other half of the "which failure is it?" question: the device is in
/// the firmware, but no driver claimed it, so the WMI class will never appear.
#[must_use]
pub fn unbound_device_problem(device: &AcpiDevice) -> Option<Problem> {
    if device.service.is_some() {
        return None;
    }
    Some(Problem {
        id: "acpi-wmi-service-missing",
        detail: format!(
            "{} exists but has no Service value: the device node is present in the firmware and \
             nothing has bound a driver to it, so the ACPI WMI class is missing rather than the \
             device.",
            device.instance
        ),
        repairable: false,
        remedy: "the ACPI WMI mapper (WmiAcpi) ships with Windows and binds automatically when \
                 the firmware's _WDG block is valid; a node that stays unbound points at a \
                 firmware defect or a vendor filter driver. Update the BIOS, or install the \
                 vendor's ACPI driver package — repair() never installs drivers."
            .to_string(),
    })
}

// ---------------------------------------------------------------------------
// render_text
// ---------------------------------------------------------------------------

/// The block the GUI shows and the user copies into a bug report. **Pure.**
///
/// Layout is stable and line-oriented so it diffs cleanly between two machines:
/// a fixed header of five probe lines, one line per ACPI device, then the problem
/// list with `detail:` and `remedy:` on their own indented lines.
#[must_use]
pub fn render_text(r: &PrereqReport) -> String {
    let mut out = String::new();
    out.push_str("prerequisite check\n");

    let os = match &r.os {
        Some(v) => v.to_string(),
        None => "unknown (RtlGetVersion did not answer)".to_string(),
    };
    out.push_str(&format!("  {:<19}: {}\n", "os version", os));
    out.push_str(&format!(
        "  {:<19}: {}\n",
        "elevated",
        if r.elevated { "yes" } else { "no" }
    ));
    out.push_str(&format!("  {:<19}: {}\n", "wmi service", r.wmi_service));
    out.push_str(&format!(
        "  {:<19}: {}\n",
        "acpi wmi devices",
        r.acpi_devices.len()
    ));
    for device in &r.acpi_devices {
        out.push_str(&format!("    {device}\n"));
    }
    out.push_str(&format!(
        "  {:<19}: {}\n",
        "third-party runtime",
        if THIRD_PARTY_RUNTIME_DLLS.is_empty() {
            "none required (import table: OS DLLs only)"
        } else {
            "listed in THIRD_PARTY_RUNTIME_DLLS"
        }
    ));

    out.push('\n');
    out.push_str(&format!("problems ({})\n", r.problems.len()));
    if r.problems.is_empty() {
        out.push_str("  (none)\n");
        return out;
    }
    for problem in &r.problems {
        out.push_str(&format!(
            "  * {}  [{}]\n",
            problem.id,
            if problem.repairable {
                "repairable"
            } else {
                "not repairable"
            }
        ));
        // Keep multi-line prose inside the bullet so the block stays aligned when
        // pasted into an issue (same rule as `diag::render_text`).
        let mut lines = problem.detail.lines();
        if let Some(first) = lines.next() {
            out.push_str(&format!("      detail: {first}\n"));
        }
        for rest in lines {
            out.push_str(&format!("              {rest}\n"));
        }
        let mut lines = problem.remedy.lines();
        if let Some(first) = lines.next() {
            out.push_str(&format!("      remedy: {first}\n"));
        }
        for rest in lines {
            out.push_str(&format!("              {rest}\n"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// check / repair — Windows
// ---------------------------------------------------------------------------

/// Probe every prerequisite. Never panics; never writes; no network.
///
/// A probe that fails contributes a [`Problem`], so the report is never silently
/// empty on a broken machine. Costs a handful of Win32 calls plus one registry walk.
#[cfg(windows)]
#[must_use]
pub fn check() -> PrereqReport {
    win::check()
}

/// Probe every prerequisite. Non-Windows: one `not-windows` problem.
#[cfg(not(windows))]
#[must_use]
pub fn check() -> PrereqReport {
    PrereqReport {
        // 0 is the documented "probe never ran" sentinel.
        wmi_service: ServiceState::Unknown(0),
        acpi_devices: Vec::new(),
        elevated: false,
        os: None,
        problems: vec![Problem {
            id: "not-windows",
            detail: "this build has no Windows APIs".to_string(),
            repairable: false,
            remedy: "run the Windows build; nothing can be checked or repaired on this host."
                .to_string(),
        }],
    }
}

/// Apply the safe subset of fixes. Blocks for up to [`START_TIMEOUT`].
///
/// Only [`Problem::repairable`] entries are attempted, and the only action is
/// `StartServiceW` on `Winmgmt` — a service Windows ships. No install, no download,
/// no `sc.exe`, no `netsh`, no registry write.
#[cfg(windows)]
#[must_use]
pub fn repair(r: &PrereqReport) -> Vec<RepairOutcome> {
    win::repair(r)
}

/// Apply the safe subset of fixes. Non-Windows: nothing to do.
#[cfg(not(windows))]
#[must_use]
pub fn repair(_r: &PrereqReport) -> Vec<RepairOutcome> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    //! The only part of the module that talks to Windows.
    //!
    //! Two lanes:
    //!
    //! * SCM + `ntdll!RtlGetVersion` — hand-declared `#[link]` entry points, because
    //!   `Cargo.toml`'s `windows` feature list has neither `Win32_System_Services`
    //!   nor `Win32_System_SystemInformation` and this change may not touch it.
    //! * Registry + token — the `windows` crate bindings that *are* enabled
    //!   (`Win32_System_Registry`, `Win32_Security`, `Win32_System_Threading`).
    #![allow(unsafe_code)]
    #![allow(non_snake_case)]
    #![allow(clippy::cast_possible_truncation)]

    use core::ffi::c_void;
    use core::ptr;
    use std::time::Instant;

    use windows::core::{Error as WinError, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, PSID};
    use windows::Win32::Security::{
        CheckTokenMembership, CreateWellKnownSid, WinBuiltinAdministratorsSid,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::{
        acpi_enum_failed_problem, elevation_problem, elevation_query_failed_problem,
        missing_acpi_problem, os_version_problem, service_problem, sort_devices,
        unbound_device_problem, wmi_probe_failed_problem, AcpiDevice, OsVersion, PrereqReport,
        RepairOutcome, ServiceState, POLL_INTERVAL, START_TIMEOUT, WINMGMT,
    };

    // -- SCM access rights (winsvc.h) --------------------------------------
    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SERVICE_QUERY_STATUS: u32 = 0x0004;
    const SERVICE_START: u32 = 0x0010;
    /// `SC_STATUS_PROCESS_INFO`
    const SC_STATUS_PROCESS_INFO: i32 = 0;
    /// `ERROR_SERVICE_DOES_NOT_EXIST`
    const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
    /// `ERROR_SERVICE_ALREADY_RUNNING` — `StartServiceW` on a running service.
    const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
    /// `ERROR_SERVICE_DISABLED` — start type Disabled; `StartServiceW` refuses.
    const ERROR_SERVICE_DISABLED: u32 = 1058;

    /// `SERVICE_STATUS_PROCESS` (winsvc.h): nine `DWORD`s, 36 bytes.
    ///
    /// `QueryServiceStatusEx` with `SC_STATUS_PROCESS_INFO` writes exactly this; both
    /// the size and the field order are fixed win32 ABI, which is why the layout is
    /// spelled out here instead of pulled from a crate feature we do not have.
    #[repr(C)]
    #[derive(Default)]
    struct ServiceStatusProcess {
        service_type: u32,
        current_state: u32,
        controls_accepted: u32,
        win32_exit_code: u32,
        service_specific_exit_code: u32,
        check_point: u32,
        wait_hint: u32,
        process_id: u32,
        service_flags: u32,
    }

    // -- Hand-declared advapi32 / ntdll entry points -----------------------
    //
    // Signatures are ABI-exact against winsvc.h / winternl.h. `SC_HANDLE` is an
    // opaque pointer-sized handle, so `*mut c_void` models it faithfully (null =
    // failure); `BOOL` is an `int`, i.e. `i32`.
    #[link(name = "advapi32")]
    extern "system" {
        fn OpenSCManagerW(
            lp_machine_name: *const u16,
            lp_database_name: *const u16,
            dw_desired_access: u32,
        ) -> *mut c_void;
        fn OpenServiceW(
            h_sc_manager: *mut c_void,
            lp_service_name: *const u16,
            dw_desired_access: u32,
        ) -> *mut c_void;
        fn QueryServiceStatusEx(
            h_service: *mut c_void,
            info_level: i32,
            lp_buffer: *mut u8,
            cb_buf_size: u32,
            pcb_bytes_needed: *mut u32,
        ) -> i32;
        fn StartServiceW(
            h_service: *mut c_void,
            dw_num_service_args: u32,
            lp_service_arg_vectors: *const *const u16,
        ) -> i32;
        fn CloseServiceHandle(h_sc_object: *mut c_void) -> i32;
    }

    /// `RTL_OSVERSIONINFOW` (winternl.h). 128 `WCHAR`s of CSD text, unused here but
    /// part of the struct the function writes.
    #[repr(C)]
    struct RtlOsVersionInfoW {
        os_version_info_size: u32,
        major_version: u32,
        minor_version: u32,
        build_number: u32,
        platform_id: u32,
        csd_version: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        /// `NTSTATUS RtlGetVersion(RTL_OSVERSIONINFOW *)` — 0 is `STATUS_SUCCESS`.
        /// Not shimmed by the compatibility layer, unlike `VerifyVersionInfo`.
        fn RtlGetVersion(lp_version_information: *mut RtlOsVersionInfoW) -> i32;
    }

    /// UTF-16, NUL-terminated, for the `W` entry points.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }

    /// `windows` reports Win32 failures as `HRESULT_FROM_WIN32(code)`
    /// (`0x8007_0000 | code`); recover the plain code so we can single out
    /// "not found" (2), "no more items" (259) and "service does not exist" (1060).
    fn win32_code(e: &WinError) -> u32 {
        let hr = e.code().0 as u32;
        if hr & 0xFFFF_0000 == 0x8007_0000 {
            hr & 0x0000_FFFF
        } else {
            hr
        }
    }

    fn last_error() -> u32 {
        std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(0) as u32
    }

    /// Owning wrapper so an early `?` cannot leak a service handle.
    struct ServiceHandle(*mut c_void);

    impl Drop for ServiceHandle {
        // SAFETY: `self.0` is non-null and came from `OpenSCManagerW`/`OpenServiceW`;
        // it is closed exactly once, by this drop, and nothing else uses it. The
        // handle is owned by the kernel, not by us, so a failure code is advisory.
        fn drop(&mut self) {
            if self.0.is_null() {
                return;
            }
            let _ = unsafe { CloseServiceHandle(self.0) };
        }
    }

    /// Query `dwCurrentState` for one service.
    ///
    /// Returns `Ok(NotInstalled)` for a missing service (that is an answer, not an
    /// error) and `Err(code)` for anything that stopped us from finding out.
    fn query_state(service: &str) -> Result<ServiceState, u32> {
        // SAFETY: null machine/database names mean "local machine, SERVICES_ACTIVE_
        // DATABASE", which is what we want; both are documented as optional. The
        // returned handle is null on failure, which we check before using it, and it
        // is closed exactly once by `ServiceHandle::drop`.
        let scm = ServiceHandle(unsafe {
            OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT)
        });
        if scm.0.is_null() {
            return Err(last_error());
        }

        let name = wide(service);
        // SAFETY: `name` is a NUL-terminated UTF-16 buffer alive for the call; the
        // manager handle is open with SC_MANAGER_CONNECT. The handle is null on
        // failure, checked below, and closed once by its own wrapper.
        let svc = ServiceHandle(unsafe {
            OpenServiceW(scm.0, name.as_ptr(), SERVICE_QUERY_STATUS)
        });
        if svc.0.is_null() {
            let code = last_error();
            return if code == ERROR_SERVICE_DOES_NOT_EXIST {
                Ok(ServiceState::NotInstalled)
            } else {
                Err(code)
            };
        }

        let mut status = ServiceStatusProcess::default();
        let mut needed: u32 = 0;
        // SAFETY: `status` is a correctly sized, correctly aligned
        // `SERVICE_STATUS_PROCESS` and `cb_buf_size` advertises exactly its size, so
        // `QueryServiceStatusEx` writes only inside it. `needed` is a valid out-
        // parameter. The handle carries SERVICE_QUERY_STATUS.
        let queried = unsafe {
            QueryServiceStatusEx(
                svc.0,
                SC_STATUS_PROCESS_INFO,
                ptr::from_mut(&mut status).cast::<u8>(),
                core::mem::size_of::<ServiceStatusProcess>() as u32,
                &mut needed,
            )
        };
        if queried == 0 {
            return Err(last_error());
        }
        Ok(ServiceState::from_raw(status.current_state))
    }

    /// Start a stopped service and wait (bounded) for `SERVICE_RUNNING`.
    ///
    /// Returns a human sentence either way. Never escalates: if `StartServiceW`
    /// reports `ERROR_SERVICE_DISABLED` or access denied, that is the answer.
    fn start_and_wait(service: &str) -> Result<String, String> {
        let before = query_state(service).map_err(|code| {
            format!("could not query {service} before starting it (Win32 error {code})")
        })?;

        let mut note = String::new();
        match before {
            ServiceState::Running => {
                return Ok(format!("{service} was already SERVICE_RUNNING"));
            }
            ServiceState::StartPending => {
                note.push_str("a start was already in flight; ");
            }
            ServiceState::Stopped => {
                // SAFETY: same handle discipline as `query_state`; the service handle
                // additionally carries SERVICE_START. `dwNumServiceArgs = 0` with a
                // null argument vector is the documented "no arguments" form.
                let scm = ServiceHandle(unsafe {
                    OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT)
                });
                if scm.0.is_null() {
                    return Err(format!(
                        "OpenSCManagerW failed (Win32 error {})",
                        last_error()
                    ));
                }
                let name = wide(service);
                let svc = ServiceHandle(unsafe {
                    OpenServiceW(
                        scm.0,
                        name.as_ptr(),
                        SERVICE_START | SERVICE_QUERY_STATUS,
                    )
                });
                if svc.0.is_null() {
                    return Err(format!(
                        "OpenServiceW({service}, SERVICE_START) failed (Win32 error {}); \
                         running without administrator rights is the usual cause",
                        last_error()
                    ));
                }
                // SAFETY: `svc.0` carries SERVICE_START; we pass no arguments, so the
                // argument pointer is never dereferenced by the API.
                let started = unsafe { StartServiceW(svc.0, 0, ptr::null()) };
                if started == 0 {
                    let code = last_error();
                    if code == ERROR_SERVICE_ALREADY_RUNNING {
                        note.push_str("StartServiceW said already running; ");
                    } else if code == ERROR_SERVICE_DISABLED {
                        return Err(format!(
                            "{service} is disabled in the service database (Win32 error {code}); \
                             repair() starts services, it never changes a start type"
                        ));
                    } else {
                        return Err(format!("StartServiceW({service}) failed (Win32 error {code})"));
                    }
                } else {
                    note.push_str("StartServiceW accepted the start; ");
                }
            }
            other => {
                return Err(format!(
                    "{service} is {other}, which repair() does not start"
                ));
            }
        }

        // Bounded wait. Winmgmt normally reaches RUNNING in well under a second.
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            match query_state(service) {
                Ok(ServiceState::Running) => {
                    return Ok(format!(
                        "{note}{service} reached SERVICE_RUNNING (QueryServiceStatusEx)"
                    ));
                }
                Ok(state) => {
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "{note}{service} did not reach SERVICE_RUNNING within {} s \
                             (last state: {state})",
                            START_TIMEOUT.as_secs()
                        ));
                    }
                }
                Err(code) => {
                    return Err(format!(
                        "{note}querying {service} after the start failed (Win32 error {code})"
                    ));
                }
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// `ntdll!RtlGetVersion` — the honest version, see the module docs.
    fn os_version() -> Result<OsVersion, String> {
        let mut info = RtlOsVersionInfoW {
            os_version_info_size: core::mem::size_of::<RtlOsVersionInfoW>() as u32,
            major_version: 0,
            minor_version: 0,
            build_number: 0,
            platform_id: 0,
            csd_version: [0; 128],
        };
        // SAFETY: `info` is a correctly sized, correctly aligned
        // `RTL_OSVERSIONINFOW` whose `dwOSVersionInfoSize` field names its own size,
        // which is what the API validates before writing. It lives on this stack
        // frame for the whole call and is read only afterwards.
        let status = unsafe { RtlGetVersion(ptr::from_mut(&mut info)) };
        if status < 0 {
            return Err(format!("RtlGetVersion returned NTSTATUS 0x{status:08X}"));
        }
        if info.major_version == 0 {
            return Err("RtlGetVersion returned version 0.0.0".to_string());
        }
        Ok(OsVersion::new(
            info.major_version,
            info.minor_version,
            info.build_number,
        ))
    }

    /// `SID` storage for one well-known SID (`SECURITY_MAX_SID_SIZE` is 68).
    ///
    /// Aligned to 8 so the `SID` structure the API writes has the natural alignment
    /// of the `DWORD` fields inside it.
    #[repr(align(8))]
    struct SidBuffer([u8; 68]);

    /// Ask the process token whether the Administrators SID is **enabled**.
    ///
    /// `CheckTokenMembership` reports whether the SID is enabled, not merely present:
    /// a member of Administrators who launched the process through UAC filtering
    /// holds the group as `SE_GROUP_USE_FOR_DENY_ONLY`, so this returns `false` —
    /// exactly the distinction that matters, because a filtered token cannot drive
    /// the ACPI WMI methods (`crates/opencenter/src/elevation.rs` makes the same
    /// point via `TokenElevation`; that check lives in the binary crate, which
    /// depends on this one, so it cannot be called from here).
    ///
    /// We pass an explicit process token rather than a null handle so the answer
    /// describes this process even if the calling thread is impersonating.
    fn is_elevated() -> Result<bool, String> {
        use windows::Win32::Security::TOKEN_QUERY;

        let mut sid = SidBuffer([0; 68]);
        let mut sid_len: u32 = 68;
        // SAFETY: `sid` is 68 bytes and 8-aligned, which is at least
        // `SECURITY_MAX_SID_SIZE`; `sid_len` advertises exactly that capacity, and the
        // API writes at most that many bytes into it. A null domain SID means "the
        // local machine", which is what the builtin Administrators alias lives on.
        unsafe {
            CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                PSID::default(),
                PSID(sid.0.as_mut_ptr().cast::<c_void>()),
                &mut sid_len,
            )
        }
        .map_err(|e| format!("CreateWellKnownSid(Administrators) failed: {e}"))?;

        let mut token = windows::Win32::Foundation::HANDLE::default();
        // SAFETY: `GetCurrentProcess` is a pseudo-handle requiring no cleanup;
        // `token` is a valid out-parameter for one HANDLE. The token is closed on
        // both paths below.
        let opened =
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        opened.map_err(|e| format!("OpenProcessToken(TOKEN_QUERY) failed: {e}"))?;

        let mut member = windows::Win32::Foundation::BOOL::default();
        // SAFETY: `token` carries TOKEN_QUERY and is closed exactly once below; the
        // SID buffer outlives the call and was filled by `CreateWellKnownSid`;
        // `member` is a valid, aligned out-parameter for one BOOL.
        let checked = unsafe {
            CheckTokenMembership(
                token,
                PSID(sid.0.as_mut_ptr().cast::<c_void>()),
                &mut member,
            )
        };
        // SAFETY: `token` is the handle opened above, not used again afterwards.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(token) };

        checked.map_err(|e| format!("CheckTokenMembership(Administrators) failed: {e}"))?;
        Ok(member.as_bool())
    }

    // -- Registry walk -----------------------------------------------------

    /// Registry path of the ACPI device enumeration root (`RegEnumKeyExW` target).
    const ACPI_ENUM: &str = r"SYSTEM\CurrentControlSet\Enum\ACPI";
    /// ACPI WMI mapper hardware id — the only child we care about.
    const PNP0C14: &str = "PNP0C14";

    /// Owning wrapper so an early `?` cannot leak the opened key.
    struct Key(HKEY);

    impl Drop for Key {
        // SAFETY: `self.0` is an open registry key produced by `RegOpenKeyExW` below
        // and closed exactly once here. `RegCloseKey` releases a kernel handle and
        // touches no memory we own, so a failure code is advisory.
        fn drop(&mut self) {
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    /// Open one key below `HKLM` for reading. Errors carry the raw Win32 code.
    fn open_key(path: &str) -> Result<Key, u32> {
        let wide_path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: `wide_path` is a NUL-terminated UTF-16 buffer alive for the call and
        // `key` is a valid out-parameter for one HKEY. No open options are requested;
        // the handle is closed exactly once by `Key::drop`.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide_path.as_ptr()),
                0,
                KEY_READ,
                &mut key,
            )
        };
        opened.map_err(|e| win32_code(&e))?;
        Ok(Key(key))
    }

    /// Subkey names under one key, in registry order, bounded.
    fn subkeys(key: &Key) -> Result<Vec<String>, u32> {
        const MAX_NAME: usize = 256;
        const MAX_SUBKEYS: usize = 4_096;
        let mut names = Vec::new();
        let mut buf = [0u16; MAX_NAME];
        for index in 0..MAX_SUBKEYS as u32 {
            let mut len = MAX_NAME as u32;
            // SAFETY: `buf` is `len` writable UTF-16 units and `len` says so; the API
            // writes the name only, and on success `len` is the character count
            // written. The key is open with KEY_READ (which includes
            // KEY_ENUMERATE_SUB_KEYS) and outlives the call.
            let enumerated = unsafe {
                RegEnumKeyExW(
                    key.0,
                    index,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                )
            };
            match enumerated {
                Ok(()) => {
                    let used = (len as usize).min(MAX_NAME);
                    names.push(String::from_utf16_lossy(&buf[..used]));
                }
                Err(e) if win32_code(&e) == ERROR_NO_MORE_ITEMS.0 => return Ok(names),
                Err(e) => return Err(win32_code(&e)),
            }
        }
        Ok(names)
    }

    /// Read one `REG_SZ`/`REG_EXPAND_SZ` value. Missing value and wrong type are
    /// both `Ok(None)`; only a real API failure is an `Err` (with the Win32 code).
    fn read_string(key: &Key, name: &str) -> Result<Option<String>, u32> {
        let wide_name = wide(name);
        let mut ty = REG_SZ;
        let mut size: u32 = 0;
        // First pass: type + byte size only.
        // SAFETY: `key.0` is open with KEY_READ, `wide_name` is NUL-terminated and
        // alive; `ty`/`size` are valid out-parameters and `lpData = None` is the
        // documented size query, so only those two scalars are written.
        let sized = unsafe {
            RegQueryValueExW(
                key.0,
                PCWSTR(wide_name.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut size),
            )
        };
        match sized {
            Ok(()) => {}
            Err(e) if win32_code(&e) == ERROR_FILE_NOT_FOUND.0 => return Ok(None),
            Err(e) => return Err(win32_code(&e)),
        }
        if (ty != REG_SZ && ty != REG_EXPAND_SZ) || size == 0 || size > 64 * 1024 {
            return Ok(None);
        }
        let mut buf = vec![0u8; size as usize];
        let mut got = size;
        // SAFETY: `buf` has exactly `got == size` bytes of writable capacity, which is
        // what `lpcbData` advertises, so the API writes at most that many bytes and
        // lowers `got` to the real length. Everything is initialised; we read only
        // `buf[..got]` afterwards.
        let read = unsafe {
            RegQueryValueExW(
                key.0,
                PCWSTR(wide_name.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr()),
                Some(&mut got),
            )
        };
        read.map_err(|e| win32_code(&e))?;
        let used = (got as usize).min(buf.len()) & !1;
        let mut units: Vec<u16> = buf[..used]
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        // `DeviceDesc` is conventionally `@%SystemRoot%\...\;Description`; keep it raw
        // — inventing a friendly string would hide what the registry actually says.
        Ok(Some(String::from_utf16_lossy(&units)))
    }

    /// Enumerate `ACPI\PNP0C14\<instance>` nodes and their `Service`/`DeviceDesc`.
    ///
    /// `Ok(empty)` means "the Enum key has no PNP0C14 child" (the firmware exposes no
    /// ACPI WMI device); `Err` means the walk itself failed, which is a different
    /// problem with a different remedy.
    fn acpi_devices() -> Result<Vec<AcpiDevice>, String> {
        let root = open_key(ACPI_ENUM).map_err(|code| {
            format!(
                "RegOpenKeyExW(HKLM\\{ACPI_ENUM}) failed (Win32 error {code}); running without \
                 administrator rights is the usual cause"
            )
        })?;

        let children = subkeys(&root).map_err(|code| {
            format!("RegEnumKeyExW(HKLM\\{ACPI_ENUM}) failed (Win32 error {code})")
        })?;

        let mut devices = Vec::new();
        for child in children.iter().filter(|c| c.eq_ignore_ascii_case(PNP0C14)) {
            let parent_path = format!("{ACPI_ENUM}\\{child}");
            let parent = match open_key(&parent_path) {
                Ok(key) => key,
                // A child that vanished between the two calls is not a fault.
                Err(code) if code == ERROR_FILE_NOT_FOUND.0 => continue,
                Err(code) => {
                    return Err(format!(
                        "RegOpenKeyExW(HKLM\\{parent_path}) failed (Win32 error {code})"
                    ));
                }
            };
            let instances = subkeys(&parent).map_err(|code| {
                format!("RegEnumKeyExW(HKLM\\{parent_path}) failed (Win32 error {code})")
            })?;
            for instance in instances {
                let instance_path = format!("{parent_path}\\{instance}");
                let node = match open_key(&instance_path) {
                    Ok(key) => key,
                    Err(code) if code == ERROR_FILE_NOT_FOUND.0 => continue,
                    Err(code) => {
                        return Err(format!(
                            "RegOpenKeyExW(HKLM\\{instance_path}) failed (Win32 error {code})"
                        ));
                    }
                };
                // Best effort by design: an unreadable value leaves `None` and the
                // "no Service" problem below tells the user which case it was, using
                // the instance id of the node that is missing the binding.
                let service = read_string(&node, "Service").unwrap_or(None);
                let description = read_string(&node, "DeviceDesc").unwrap_or(None);
                devices.push(AcpiDevice {
                    instance: format!("ACPI\\{child}\\{instance}"),
                    service,
                    description,
                });
            }
        }
        sort_devices(&mut devices);
        Ok(devices)
    }

    pub(super) fn check() -> PrereqReport {
        let mut report = PrereqReport {
            wmi_service: ServiceState::Unknown(0),
            acpi_devices: Vec::new(),
            elevated: false,
            os: None,
            problems: Vec::new(),
        };

        // 1. OS version — cosmetic, but a failure is still reported.
        match os_version() {
            Ok(version) => report.os = Some(version),
            Err(detail) => report.push(Some(os_version_problem(&detail))),
        }

        // 2. Elevation — a probe failure is reported as "not elevated" plus a problem,
        //    never silently swallowed, because an unelevated token is the single most
        //    common reason MSI_ACPI calls fail.
        match is_elevated() {
            Ok(true) => report.elevated = true,
            Ok(false) => report.push(elevation_problem(false)),
            Err(detail) => report.push(Some(elevation_query_failed_problem(&detail))),
        }

        // 3. The WMI service. A probe failure leaves the Unknown(0) sentinel in place
        //    (it is not a Win32 state) and reports the raw code.
        match query_state(WINMGMT) {
            Ok(state) => {
                report.wmi_service = state;
                report.push(service_problem(state));
            }
            Err(code) => report.push(Some(wmi_probe_failed_problem(code))),
        }

        // 4. The ACPI WMI device. "Walk failed" and "no device" are different
        //    problems with different remedies, so they are constructed separately.
        match acpi_devices() {
            Ok(devices) => {
                report.push(missing_acpi_problem(&devices));
                for device in &devices {
                    report.push(unbound_device_problem(device));
                }
                report.acpi_devices = devices;
            }
            Err(detail) => report.push(Some(acpi_enum_failed_problem(&detail))),
        }

        report
    }

    pub(super) fn repair(r: &PrereqReport) -> Vec<RepairOutcome> {
        let mut outcomes = Vec::new();
        for problem in r.problems.iter().filter(|p| p.repairable) {
            // The only safe action this module has: start a Windows-shipped service.
            if problem.id == "wmi-service-not-running" || problem.id == "wmi-service-start-pending"
            {
                let (ok, detail) = match start_and_wait(WINMGMT) {
                    Ok(detail) => (true, detail),
                    Err(detail) => (false, detail),
                };
                outcomes.push(RepairOutcome {
                    id: problem.id,
                    ok,
                    detail,
                });
            } else {
                // Defensive: a new `repairable` id must get a real action here, and
                // saying so is better than silently reporting success.
                outcomes.push(RepairOutcome {
                    id: problem.id,
                    ok: false,
                    detail: "no repair action is implemented for this id in this build"
                        .to_string(),
                });
            }
        }
        outcomes
    }
}

// ---------------------------------------------------------------------------
// Tests — everything below is portable unless it is explicitly cfg'd to Windows.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> PrereqReport {
        PrereqReport {
            wmi_service: ServiceState::Running,
            acpi_devices: Vec::new(),
            elevated: true,
            os: Some(OsVersion::new(10, 0, 22621)),
            problems: Vec::new(),
        }
    }

    fn device(instance: &str, service: Option<&str>, desc: Option<&str>) -> AcpiDevice {
        AcpiDevice {
            instance: instance.to_string(),
            service: service.map(str::to_string),
            description: desc.map(str::to_string),
        }
    }

    /// A report shaped like the one from a healthy MSI laptop, used as the golden
    /// example for `render_text`.
    fn healthy_example() -> PrereqReport {
        PrereqReport {
            wmi_service: ServiceState::Running,
            acpi_devices: vec![AcpiDevice {
                instance: "ACPI\\PNP0C14\\0".to_string(),
                service: Some("msi-acpi".to_string()),
                description: Some("MSI ACPI WMI".to_string()),
            }],
            elevated: true,
            os: Some(OsVersion::new(10, 0, 22621)),
            problems: Vec::new(),
        }
    }

    #[test]
    fn service_state_from_raw_maps_the_states_we_model() {
        assert_eq!(ServiceState::from_raw(1), ServiceState::Stopped);
        assert_eq!(ServiceState::from_raw(2), ServiceState::StartPending);
        assert_eq!(ServiceState::from_raw(4), ServiceState::Running);
        // Stop-pending, continue-pending, pause-pending and paused are deliberately
        // not folded into a modelled bucket.
        for raw in [0u32, 3, 5, 6, 7, 99] {
            assert_eq!(ServiceState::from_raw(raw), ServiceState::Unknown(raw));
        }
    }

    #[test]
    fn service_state_round_trips_its_code() {
        assert_eq!(ServiceState::from_raw(4).code(), Some(4));
        assert_eq!(ServiceState::from_raw(1).code(), Some(1));
        assert_eq!(ServiceState::from_raw(2).code(), Some(2));
        assert_eq!(ServiceState::from_raw(7).code(), Some(7));
        assert_eq!(ServiceState::NotInstalled.code(), None);
    }

    #[test]
    fn service_state_labels_are_stable() {
        assert_eq!(ServiceState::Running.label(), "running");
        assert_eq!(ServiceState::Stopped.label(), "stopped");
        assert_eq!(ServiceState::StartPending.label(), "start pending");
        assert_eq!(ServiceState::NotInstalled.label(), "not installed");
        assert_eq!(ServiceState::Unknown(0).label(), "unknown (not probed)");
        assert_eq!(ServiceState::Unknown(7).label(), "unknown (code 7)");
    }

    #[test]
    fn running_is_the_only_state_without_a_problem() {
        assert_eq!(service_problem(ServiceState::Running), None);
        for state in [
            ServiceState::Stopped,
            ServiceState::StartPending,
            ServiceState::NotInstalled,
            ServiceState::Unknown(0),
            ServiceState::Unknown(6),
        ] {
            assert!(
                service_problem(state).is_some(),
                "{state} must produce a problem"
            );
        }
    }

    #[test]
    fn stopped_and_start_pending_are_the_repairable_ones() {
        let stopped = service_problem(ServiceState::Stopped).expect("problem");
        assert_eq!(stopped.id, "wmi-service-not-running");
        assert!(stopped.repairable);
        assert!(stopped.remedy.contains("StartServiceW"), "{}", stopped.remedy);
        // The docs' central claim, in the text the user actually reads.
        assert!(
            stopped.detail.contains("trigger-started"),
            "a stopped service must not be called fatal: {}",
            stopped.detail
        );

        let pending = service_problem(ServiceState::StartPending).expect("problem");
        assert_eq!(pending.id, "wmi-service-start-pending");
        assert!(pending.repairable);

        for state in [
            ServiceState::NotInstalled,
            ServiceState::Unknown(0),
            ServiceState::Unknown(3),
        ] {
            let problem = service_problem(state).expect("problem");
            assert!(!problem.repairable, "{state} must not be repairable");
        }
    }

    /// Every problem this module can construct, from every pure constructor.
    fn every_problem() -> Vec<Problem> {
        let mut problems: Vec<Problem> = [
            ServiceState::Stopped,
            ServiceState::StartPending,
            ServiceState::NotInstalled,
            ServiceState::Unknown(0),
            ServiceState::Unknown(5),
        ]
        .iter()
        .filter_map(|state| service_problem(*state))
        .collect();
        problems.push(elevation_problem(false).expect("not-elevated"));
        problems.push(elevation_query_failed_problem("OpenProcessToken said no"));
        problems.push(os_version_problem("RtlGetVersion returned NTSTATUS 0xC000000D"));
        problems.push(wmi_probe_failed_problem(5));
        problems.push(acpi_enum_failed_problem("RegOpenKeyExW failed (5)"));
        problems.push(missing_acpi_problem(&[]).expect("missing"));
        problems.push(
            unbound_device_problem(&device("ACPI\\PNP0C14\\0", None, None)).expect("unbound"),
        );
        problems
    }

    #[test]
    fn every_problem_id_is_registered_and_has_real_text() {
        for problem in every_problem() {
            assert!(
                PROBLEM_IDS.contains(&problem.id),
                "{:?} is missing from PROBLEM_IDS",
                problem.id
            );
            assert!(!problem.detail.is_empty(), "{} has no detail", problem.id);
            assert!(!problem.remedy.is_empty(), "{} has no remedy", problem.id);
            // Every remedy must be something a user can act on, not a stub.
            assert!(
                problem.remedy.len() > 40,
                "{} remedy is a stub: {:?}",
                problem.id,
                problem.remedy
            );
        }
    }

    #[test]
    fn no_registered_id_is_dead() {
        // The reverse direction: an id in the public list that nothing can produce
        // would be a lie in the docs and a dead match arm in a GUI.
        let produced: Vec<&str> = every_problem().iter().map(|p| p.id).collect();
        for id in PROBLEM_IDS {
            // `not-windows` is only built by the non-Windows `check()`, so it is the
            // one id not reachable through the pure constructors on this host.
            if *id == "not-windows" {
                continue;
            }
            assert!(produced.contains(id), "{id} is listed but never constructed");
        }
    }

    #[test]
    fn elevation_problem_is_absent_when_elevated() {
        assert_eq!(elevation_problem(true), None);
        let problem = elevation_problem(false).expect("problem");
        assert_eq!(problem.id, "not-elevated");
        assert!(!problem.repairable);
        assert!(problem.detail.contains("CheckTokenMembership"), "{}", problem.detail);
        // A failed query must fail closed and keep the reason.
        let failed = elevation_query_failed_problem("OpenProcessToken said no");
        assert_eq!(failed.id, "not-elevated");
        assert!(failed.detail.contains("OpenProcessToken said no"));
        assert!(failed.detail.contains("treated as not elevated"));
    }

    #[test]
    fn probe_failures_keep_their_raw_error_code() {
        let service = wmi_probe_failed_problem(5);
        assert_eq!(service.id, "wmi-service-probe-failed");
        assert!(service.detail.contains("Win32 error 5"), "{}", service.detail);
        assert!(service.detail.contains("Winmgmt"), "{}", service.detail);

        let tree =
            acpi_enum_failed_problem("RegOpenKeyExW(HKLM\\...\\ACPI) failed (Win32 error 5)");
        assert_eq!(tree.id, "acpi-enum-failed");
        // The distinction the user needs: a failed walk is *not* "no device".
        assert!(
            tree.remedy.contains("cannot be concluded"),
            "{}",
            tree.remedy
        );

        let os = os_version_problem("RtlGetVersion returned NTSTATUS 0xC000000D");
        assert_eq!(os.id, "os-version-unknown");
        assert!(os.detail.contains("0xC000000D"));
        assert!(!os.repairable);
    }

    #[test]
    fn missing_devices_is_a_firmware_problem_not_a_repair() {
        let problem = missing_acpi_problem(&[]).expect("problem");
        assert_eq!(problem.id, "acpi-wmi-missing");
        assert!(!problem.repairable);
        assert!(problem.detail.contains("PNP0C14"));
        assert!(problem.remedy.contains("BIOS") || problem.remedy.contains("firmware"));
        // A non-empty list says nothing is missing.
        let present = [device("ACPI\\PNP0C14\\0", Some("msi-acpi"), None)];
        assert_eq!(missing_acpi_problem(&present), None);
    }

    #[test]
    fn unbound_device_is_told_apart_from_a_missing_device() {
        let unbound = unbound_device_problem(&device("ACPI\\PNP0C14\\0", None, Some("desc")))
            .expect("problem");
        assert_eq!(unbound.id, "acpi-wmi-service-missing");
        assert!(!unbound.repairable);
        assert!(
            unbound.detail.contains("ACPI\\PNP0C14\\0"),
            "the detail must name the node: {}",
            unbound.detail
        );
        // Bound: no problem.
        assert_eq!(
            unbound_device_problem(&device("ACPI\\PNP0C14\\0", Some("msi-acpi"), None)),
            None
        );
    }

    #[test]
    fn devices_sort_case_insensitively_and_dedupe() {
        let mut devices = vec![
            device("ACPI\\PNP0C14\\b", Some("b"), None),
            device("ACPI\\PNP0C14\\A", Some("a"), None),
            device("ACPI\\PNP0C14\\10", Some("ten"), None),
            device("ACPI\\PNP0C14\\a", Some("dup"), Some("duplicate")),
            device("ACPI\\PNP0C14\\2", Some("two"), None),
        ];
        sort_devices(&mut devices);
        let ids: Vec<&str> = devices.iter().map(|d| d.instance.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "ACPI\\PNP0C14\\10",
                "ACPI\\PNP0C14\\2",
                "ACPI\\PNP0C14\\A",
                "ACPI\\PNP0C14\\b",
            ]
        );
        // The first occurrence wins the duplicate, so the report shows what the
        // first registry read said rather than a reordered later one.
        assert_eq!(devices[2].service.as_deref(), Some("a"));
        assert_eq!(devices[2].description, None);
    }

    #[test]
    fn sorting_is_stable_for_equal_input() {
        let mut once = vec![
            device("ACPI\\PNP0C14\\1", Some("x"), None),
            device("ACPI\\PNP0C14\\0", Some("y"), None),
        ];
        let mut twice = once.clone();
        sort_devices(&mut once);
        sort_devices(&mut twice);
        assert_eq!(once, twice);
        sort_devices(&mut once);
        assert_eq!(once, twice, "sorting twice must not change anything");
    }

    #[test]
    fn device_display_shows_every_field() {
        let bound = device("ACPI\\PNP0C14\\0", Some("msi-acpi"), Some("MSI ACPI WMI"));
        assert_eq!(
            bound.to_string(),
            "ACPI\\PNP0C14\\0  service=msi-acpi  desc=\"MSI ACPI WMI\""
        );
        let bare = device("ACPI\\PNP0C14\\1", None, None);
        assert_eq!(bare.to_string(), "ACPI\\PNP0C14\\1  service=(none)  desc=(none)");
    }

    #[test]
    fn os_version_display_and_predicate() {
        assert_eq!(OsVersion::new(10, 0, 22621).to_string(), "10.0.22621");
        assert_eq!(OsVersion::new(6, 2, 9200).to_string(), "6.2.9200");
        assert!(OsVersion::new(10, 0, 19045).is_windows_10_or_newer());
        assert!(OsVersion::new(11, 0, 26100).is_windows_10_or_newer());
        // The value VerifyVersionInfo would have claimed without a manifest.
        assert!(!OsVersion::new(6, 2, 9200).is_windows_10_or_newer());
    }

    /// The synthetic "everything that can be wrong, is" machine, used for the golden
    /// `render_text` example in the docs and for the test below.
    fn problem_example() -> PrereqReport {
        let node = device("ACPI\\PNP0C14\\0", None, Some("MSI ACPI WMI"));
        let mut r = PrereqReport {
            wmi_service: ServiceState::Stopped,
            acpi_devices: vec![node.clone()],
            elevated: false,
            os: Some(OsVersion::new(10, 0, 22621)),
            problems: Vec::new(),
        };
        r.push(service_problem(ServiceState::Stopped));
        r.push(elevation_problem(false));
        r.push(unbound_device_problem(&node));
        r
    }

    #[test]
    fn render_text_problem_example_is_exact() {
        let text = render_text(&problem_example());
        let want = r#"prerequisite check
  os version         : 10.0.22621
  elevated           : no
  wmi service        : stopped
  acpi wmi devices   : 1
    ACPI\PNP0C14\0  service=(none)  desc="MSI ACPI WMI"
  third-party runtime: none required (import table: OS DLLs only)

problems (3)
  * wmi-service-not-running  [repairable]
      detail: Winmgmt reports SERVICE_STOPPED. Winmgmt is trigger-started on the WMI namespace paths, so this is not by itself fatal — but if a root\WMI call then fails, this is where to look. The usual cause of a Winmgmt that will not start is a firmware ACPI namespace whose PNP0C14 device does not start: the service cannot load its ACPI provider and stays stopped.
      remedy: run repair(): StartServiceW("Winmgmt"), then poll QueryServiceStatusEx until SERVICE_RUNNING (10 s budget). Winmgmt is trigger-started, so a stopped service is only a fault when it refuses to come up
  * not-elevated  [not repairable]
      detail: CheckTokenMembership(Administrators) says the Administrators SID is not enabled in this process token: the process runs with a filtered (non-elevated) token.
      remedy: restart OpenCenter as administrator. OpenCenter is manifested requireAdministrator, so a normal launch is elevated; a debugger, a scheduled task or a stripped manifest is not, and MSI_ACPI reads/writes will then fail with E_ACCESSDENIED.
  * acpi-wmi-service-missing  [not repairable]
      detail: ACPI\PNP0C14\0 exists but has no Service value: the device node is present in the firmware and nothing has bound a driver to it, so the ACPI WMI class is missing rather than the device.
      remedy: the ACPI WMI mapper (WmiAcpi) ships with Windows and binds automatically when the firmware's _WDG block is valid; a node that stays unbound points at a firmware defect or a vendor filter driver. Update the BIOS, or install the vendor's ACPI driver package — repair() never installs drivers.
"#;
        assert_eq!(text, want);
    }

    #[test]
    fn render_text_healthy_example_is_exact() {
        let text = render_text(&healthy_example());
        let want = "\
prerequisite check
  os version         : 10.0.22621
  elevated           : yes
  wmi service        : running
  acpi wmi devices   : 1
    ACPI\\PNP0C14\\0  service=msi-acpi  desc=\"MSI ACPI WMI\"
  third-party runtime: none required (import table: OS DLLs only)

problems (0)
  (none)
";
        assert_eq!(text, want);
    }

    #[test]
    fn render_text_shows_a_repairable_problem_in_full() {
        let mut r = report();
        r.wmi_service = ServiceState::Stopped;
        r.elevated = false;
        r.problems = vec![
            service_problem(ServiceState::Stopped).expect("problem"),
            missing_acpi_problem(&[]).expect("problem"),
        ];
        let text = render_text(&r);
        assert!(text.contains("wmi service        : stopped"), "{text}");
        assert!(text.contains("elevated           : no"), "{text}");
        assert!(text.contains("acpi wmi devices   : 0"), "{text}");
        assert!(text.contains("problems (2)"), "{text}");
        assert!(
            text.contains("  * wmi-service-not-running  [repairable]"),
            "{text}"
        );
        assert!(
            text.contains("  * acpi-wmi-missing  [not repairable]"),
            "{text}"
        );
        assert!(text.contains("\n      detail: "), "{text}");
        assert!(text.contains("\n      remedy: "), "{text}");
        // Multi-line prose stays inside the bullet, indented past the labels.
        for line in text.lines().skip(3) {
            assert!(
                !line.starts_with("  detail:") && !line.starts_with("  remedy:"),
                "detail/remedy must be indented: {line:?}"
            );
        }
    }

    #[test]
    fn render_text_reports_a_failed_os_probe_instead_of_an_empty_field() {
        let mut r = report();
        r.os = None;
        let text = render_text(&r);
        assert!(
            text.contains("os version         : unknown (RtlGetVersion did not answer)"),
            "{text}"
        );
    }

    #[test]
    fn render_text_is_never_empty_and_always_lists_the_problem_count() {
        let text = render_text(&report());
        assert!(text.starts_with("prerequisite check\n"));
        assert!(text.ends_with('\n'));
        assert!(text.contains("problems (0)"));
        assert!(text.contains("third-party runtime"));
    }

    #[test]
    fn third_party_runtime_is_empty() {
        assert!(
            THIRD_PARTY_RUNTIME_DLLS.is_empty(),
            "the import table is OS-only; see the THIRD_PARTY_RUNTIME_DLLS docs"
        );
        assert!(render_text(&report()).contains("none required"));
    }

    #[test]
    fn repairable_lists_only_repairable_problems() {
        let mut r = report();
        r.problems = vec![
            service_problem(ServiceState::Stopped).expect("problem"),
            missing_acpi_problem(&[]).expect("problem"),
        ];
        assert!(!r.is_healthy());
        let repairable = r.repairable();
        assert_eq!(repairable.len(), 1);
        assert_eq!(repairable[0].id, "wmi-service-not-running");
        assert!(report().is_healthy());
        assert!(report().repairable().is_empty());
    }

    #[test]
    fn check_reports_something_on_every_host() {
        // The one invariant that must hold everywhere: a report is never silently
        // empty, and never panics, whichever host runs this.
        let report = check();
        if cfg!(windows) {
            // A healthy box may legitimately have zero problems (Winmgmt is often
            // Stopped-but-trigger-started, which we do report), so assert the probe
            // ran rather than asserting a count.
            assert!(report.wmi_service != ServiceState::Unknown(0), "probe must run");
            assert!(report.os.is_some(), "RtlGetVersion must answer on Windows");
        } else {
            assert_eq!(report.problems.len(), 1);
            assert_eq!(report.problems[0].id, "not-windows");
            assert_eq!(
                report.problems[0].detail,
                "this build has no Windows APIs"
            );
            assert!(!report.elevated);
            assert!(report.os.is_none());
            assert_eq!(report.wmi_service, ServiceState::Unknown(0));
            assert!(report.acpi_devices.is_empty());
        }
    }

    #[test]
    fn non_windows_repair_does_nothing() {
        let report = check();
        let outcomes = repair(&report);
        if !cfg!(windows) {
            assert!(outcomes.is_empty());
        }
        // Either way nothing may claim success for a problem it did not touch.
        for outcome in outcomes {
            assert!(PROBLEM_IDS.contains(&outcome.id));
            assert!(!outcome.detail.is_empty());
        }
    }

    #[test]
    fn repair_outcome_carries_the_problem_id_it_answers() {
        let mut r = report();
        r.wmi_service = ServiceState::Stopped;
        r.problems = vec![service_problem(ServiceState::Stopped).expect("problem")];
        for outcome in repair(&r) {
            assert_eq!(outcome.id, "wmi-service-not-running");
        }
    }
}
