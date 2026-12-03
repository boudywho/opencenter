//! Evidence table for the **legacy** MSI ACPI-WMI interface (`WmiMajorVersion < 2`).
//!
//! The legacy interface is property based, not method based. Six classes live in
//! `root\WMI`, each exposing many *instances*; every instance carries one
//! small-integer property **named after the class** (`System`, `AP`, `CPU`,
//! `VGA`, `Device`, `Software`) and is addressed by its **enumeration ordinal**.
//!
//! ```text
//! MSI_Device instance 0  property "Device"   -> one byte of device bits
//! MSI_System instance 7  property "System"   -> the EC 0xD2 shift-mode byte
//! MSI_CPU    instance 1  property "CPU"      -> CPU package temperature, °C
//! ```
//!
//! The vendor reaches this interface two ways, and both are the same query:
//!
//! * directly, `new ManagementObjectSearcher("root\\WMI", "SELECT * FROM MSI_AP")`
//!   (`MSIAPService/Service1.cs:528`, `API_Monitor/PerformanceMonitor.cs:887-889`);
//! * through its own broker over `\\.\pipe\simple`, with the text protocol
//!   `root\WMI:Q:<Class>:<Prop>:<index>` / `root\WMI:S:<Class>:<Prop>:<index>:<value>`
//!   (`API_Monitor/SCM.cs:162-197`, `API_Monitor/SCM.cs:199-257`,
//!   `Dragon_Center.Controls.TuneMgr.SetFunction/Shift.cs:350,472`), which the service
//!   turns into `WMI.readWMI(ns, "SELECT <Prop> FROM <Class>", index)`
//!   (`MSIAPService/NativeNamedPipeServer.cs:2186-2241`).
//!
//! `index` is the **enumeration ordinal** in both cases: the broker's native
//! `readWMI` takes an integer index, and every managed call site here counts rows
//! with `nItem++`/`num++` while enumerating. This module therefore treats
//! "instance N" as "the N-th row of `SELECT * FROM <class>` in provider order".
//!
//! # Path convention
//!
//! Every `source` string is relative to `analysis/decompiled/` in the repository root.
//!
//! # Confidence vocabulary
//!
//! * [`Confidence::Observed`] — the cited line literally reads or writes that
//!   class/ordinal, and the meaning is stated by the same block.
//! * [`Confidence::Derived`] — two cited blocks agree (modern `Set_Data(off)` vs legacy
//!   property write of the same value with the same mask), but no single line names
//!   the offset and the property together.
//! * [`Confidence::Inferred`] — consistent with the cited code, not proven.
//!
//! Nothing below is `Inferred`: an inferred row would be a guess, and the transport
//! returns [`crate::Error::Unsupported`] instead of guessing.

/// How strongly a row is supported by the cited decompiled code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    /// Literally cited: the line reads/writes this class + ordinal and states the meaning.
    Observed,
    /// Two cited lines agree on value and mask but never name both sides at once.
    Derived,
    /// Consistent with the cited code, not proven.
    Inferred,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::Observed => "observed",
            Confidence::Derived => "derived",
            Confidence::Inferred => "inferred",
        }
    }
}

/// The six WMI classes of the legacy interface (`root\WMI`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// `MSI_System` — system-wide settings; property `System`.
    System,
    /// `MSI_AP` — tachometers and the AC power accumulator; property `AP`.
    Ap,
    /// `MSI_CPU` — CPU temperatures and fan-curve points; property `CPU`.
    Cpu,
    /// `MSI_VGA` — GPU temperatures and fan-curve points; property `VGA`.
    Vga,
    /// `MSI_Device` — device enable bits; property `Device`.
    Device,
    /// `MSI_Software` — install/handshake flag; property `Software`.
    Software,
}

impl Class {
    /// All six classes, availability probe order (`MSI_AP` first — see
    /// `MSIAPService/Service1.cs:528`).
    pub const ALL: [Class; 6] = [
        Class::Ap,
        Class::System,
        Class::Cpu,
        Class::Vga,
        Class::Device,
        Class::Software,
    ];

    /// WMI class name, as written in the vendor's `ManagementObjectSearcher`.
    pub fn name(self) -> &'static str {
        match self {
            Class::System => "MSI_System",
            Class::Ap => "MSI_AP",
            Class::Cpu => "MSI_CPU",
            Class::Vga => "MSI_VGA",
            Class::Device => "MSI_Device",
            Class::Software => "MSI_Software",
        }
    }

    /// Instance property name. The vendor code always uses the class suffix
    /// (`((ManagementBaseObject)row)["CPU"]`, `... ["AP"]`, `... ["System"]`).
    pub fn property(self) -> &'static str {
        match self {
            Class::System => "System",
            Class::Ap => "AP",
            Class::Cpu => "CPU",
            Class::Vga => "VGA",
            Class::Device => "Device",
            Class::Software => "Software",
        }
    }

    /// `SELECT * FROM <class>` exactly as the vendor builds it.
    pub fn query(self) -> String {
        format!("SELECT * FROM {}", self.name())
    }

    /// The selector the vendor's broker uses: `root\WMI:Q:<Class>:<Prop>:<index>`.
    pub fn broker_read_selector(self, index: u16) -> String {
        format!("root\\WMI:Q:{}:{}:{index}", self.name(), self.property())
    }

    /// The broker's write selector: `root\WMI:S:<Class>:<Prop>:<index>:<value>`.
    pub fn broker_write_selector(self, index: u16, value: u8) -> String {
        format!(
            "root\\WMI:S:{}:{}:{index}:{value}",
            self.name(),
            self.property()
        )
    }
}

/// One documented instance of one class.
#[derive(Debug, Clone, Copy)]
pub struct Instance {
    pub class: Class,
    pub index: u16,
    /// What the instance holds, in the vendor's own terms.
    pub meaning: &'static str,
    /// `file:line` in `analysis/decompiled/`.
    pub source: &'static str,
    pub confidence: Confidence,
}

/// Every instance whose meaning is established by a cited call site.
pub const INSTANCES: &[Instance] = &[
    // ---- MSI_System ---------------------------------------------------------
    Instance {
        class: Class::System,
        index: 0,
        meaning: "system bitfield; bit2 = TurboBattery (battery boost) on/off",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:360-365",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::System,
        index: 1,
        meaning: "ECO switch (bit0)",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:230-235",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::System,
        index: 2,
        meaning: "S5 wake-up time / VGA-switch acknowledgment slot; written with the value 2",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:403-407",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::System,
        index: 4,
        meaning: "GPU switch state: bit0 = discrete request, bit1 = switch pending/ack",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:396-401",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::System,
        index: 7,
        meaning: "shift-mode byte, same encoding as EC 0xD2",
        source: "API_NB_BaseModule/Dragon_Center.Controls.TuneMgr.SetFunction/Shift.cs:346-374",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::System,
        index: 9,
        meaning: "fan-curve control: bit7 = custom curve enabled (Auto_Fan clears bits 7:6)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3597-3612",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::System,
        index: 15,
        meaning: "volume level passed straight through as the property value",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:236-240",
        confidence: Confidence::Observed,
    },
    // ---- MSI_Device ---------------------------------------------------------
    Instance {
        class: Class::Device,
        index: 0,
        meaning: "device bitfield: bit0 Bluetooth, bit1 webcam, bit3 Wi-Fi (SCM.cs:206-222); \
                  bit4 panel OD (C_GeneralSettings.cs:943-956); bit6 VGA type \
                  (C_GeneralSettings.cs:1661-1665). This byte is the same byte as EC 0x2E.",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:206-229",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Device,
        index: 1,
        meaning: "capability bits; bit1 = webcam supported",
        source: "API_NB_BaseModule/API_Base_Module/C_GeneralSettings.cs:299",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Device,
        index: 2,
        meaning: "bit6 keyboard lock / anti-ghost, bit7 touchpad (SCM.cs:224-229,:366-371); \
                  bit2 microphone mute (OmApSvcBroker/WMIEvent.cs:300-316)",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:224-229",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Device,
        index: 3,
        meaning: "bit2 volume mute",
        source: "OmApSvcBroker/OmApSvcBroker.CS/WMIEvent.cs:318-335",
        confidence: Confidence::Observed,
    },
    // ---- MSI_Software -------------------------------------------------------
    Instance {
        class: Class::Software,
        index: 0,
        meaning: "SCM-install handshake flag (bit0); the service writes \"1\" at startup",
        source: "MSIAPService/MSIAPService/Service1.cs:290",
        confidence: Confidence::Observed,
    },
    // ---- MSI_CPU ------------------------------------------------------------
    Instance {
        class: Class::Cpu,
        index: 1,
        meaning: "CPU package temperature in °C (0 and 255 read as \"no sensor\")",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2214-2223",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 4,
        meaning: "fan-curve temperature #1 (`Get_Temperature(1)[0]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:830-841",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 5,
        meaning: "fan-curve temperature #2 (`Get_Temperature(1)[3]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:830-844",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 6,
        meaning: "fan-curve temperature #3 (`Get_Temperature(1)[4]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:830-847",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 7,
        meaning: "fan-curve temperature #4 (`Get_Temperature(1)[5]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:830-850",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 8,
        meaning: "fan-curve temperature #5 (`Get_Temperature(1)[6]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:830-853",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 9,
        meaning: "fan-curve temperature #6 (`Get_Temperature(1)[7]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:830-856",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 11,
        meaning: "fan-curve duty #1 (`Get_Fan(1)[1]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3727-3742",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 12,
        meaning: "fan-curve duty #2 (`Get_Fan(1)[2]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3727-3745",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 13,
        meaning: "fan-curve duty #3 (`Get_Fan(1)[3]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3727-3749",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 14,
        meaning: "fan-curve duty #4 (`Get_Fan(1)[4]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3727-3753",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 15,
        meaning: "fan-curve duty #5 (`Get_Fan(1)[5]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3727-3757",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Cpu,
        index: 16,
        meaning: "fan-curve duty #6 (`Get_Fan(1)[6]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3727-3761",
        confidence: Confidence::Observed,
    },
    // ---- MSI_VGA ------------------------------------------------------------
    Instance {
        class: Class::Vga,
        index: 1,
        meaning: "discrete-GPU temperature in °C (0 and 255 read as \"no sensor\")",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2168-2182",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 4,
        meaning: "GPU fan-curve temperature #1 (`Get_Temperature(2)[0]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:910-937",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 5,
        meaning: "GPU fan-curve temperature #2 (`Get_Temperature(2)[3]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:910-937",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 6,
        meaning: "GPU fan-curve temperature #3 (`Get_Temperature(2)[4]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:910-937",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 7,
        meaning: "GPU fan-curve temperature #4 (`Get_Temperature(2)[5]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:910-937",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 8,
        meaning: "GPU fan-curve temperature #5 (`Get_Temperature(2)[6]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:910-937",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 9,
        meaning: "GPU fan-curve temperature #6 (`Get_Temperature(2)[7]`)",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:910-937",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 11,
        meaning: "GPU fan-curve duty #1 (`Get_Fan(2)[1]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3723-3742",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 12,
        meaning: "GPU fan-curve duty #2 (`Get_Fan(2)[2]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3723-3745",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 13,
        meaning: "GPU fan-curve duty #3 (`Get_Fan(2)[3]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3723-3749",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 14,
        meaning: "GPU fan-curve duty #4 (`Get_Fan(2)[4]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3723-3753",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 15,
        meaning: "GPU fan-curve duty #5 (`Get_Fan(2)[5]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3723-3757",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Vga,
        index: 16,
        meaning: "GPU fan-curve duty #6 (`Get_Fan(2)[6]`), percent",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3723-3761",
        confidence: Confidence::Observed,
    },
    // ---- MSI_AP -------------------------------------------------------------
    Instance {
        class: Class::Ap,
        index: 2,
        meaning: "CPU fan tachometer, high byte (`Get_Fan(0)[0]`)",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2073-2091",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Ap,
        index: 3,
        meaning: "CPU fan tachometer, low byte (`Get_Fan(0)[1]`)",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2073-2091",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Ap,
        index: 4,
        meaning: "GPU fan tachometer, high byte (`Get_Fan(0)[2]`)",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2093-2105",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Ap,
        index: 5,
        meaning: "GPU fan tachometer, low byte (`Get_Fan(0)[3]`)",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2093-2105",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Ap,
        index: 6,
        meaning: "AC power accumulator, low byte — **not** a tachometer",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:1961-1996",
        confidence: Confidence::Observed,
    },
    Instance {
        class: Class::Ap,
        index: 7,
        meaning: "AC power accumulator, high byte — **not** a tachometer",
        source: "API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:1961-1996",
        confidence: Confidence::Observed,
    },
];

/// Look one instance up by class and ordinal.
pub fn instance(class: Class, index: u16) -> Option<&'static Instance> {
    INSTANCES
        .iter()
        .find(|i| i.class == class && i.index == index)
}

/// Every documented instance of one class, in ordinal order.
pub fn instances_of(class: Class) -> impl Iterator<Item = &'static Instance> {
    INSTANCES.iter().filter(move |i| i.class == class)
}

/// An EC-RAM offset that the legacy interface can serve, and the instance that
/// carries the same byte.
#[derive(Debug, Clone, Copy)]
pub struct EcRoute {
    /// EC RAM offset, as used by `Get_Data`/`Set_Data` on the modern interface.
    pub offset: u8,
    pub class: Class,
    pub index: u16,
    /// What the modern path does with this byte (kept verbatim by the translation).
    pub meaning: &'static str,
    pub source: &'static str,
    pub confidence: Confidence,
    /// Caveat shown in `describe()`/`findings` when the two interfaces differ.
    pub note: &'static str,
}

/// EC offsets the legacy interface really does carry, byte for byte.
pub const EC_ROUTES: &[EcRoute] = &[
    EcRoute {
        offset: 0xD2,
        class: Class::System,
        index: 7,
        meaning: "performance profile / shift mode (bits 7:6 capability, bits 2:0 code)",
        source: "API_NB_BaseModule/Dragon_Center.Controls.TuneMgr.SetFunction/Shift.cs:346-374",
        confidence: Confidence::Observed,
        note: "read and write both cited (`GetShiftModeValueInEC` / `SetShiftModeValueInEC`)",
    },
    EcRoute {
        offset: 0xD4,
        class: Class::System,
        index: 9,
        meaning: "custom fan curve: bit7 = user curve enabled",
        source: "API_NB_BaseModule/API_Base_Module/UserScenario.cs:3772-3789",
        confidence: Confidence::Observed,
        note: "Auto_Fan clears bits 7:6 (`&0x3F`, :3603-3609); Adv_Fan sets bit7 (`|=0x80`, :3782)",
    },
    EcRoute {
        offset: 0xD1,
        class: Class::System,
        index: 4,
        meaning: "GPU switch request, bit0 = discrete requested",
        source: "API_NB_Monitor/API_Monitor/SCM.cs:396-401",
        confidence: Confidence::Derived,
        note: "the byte is not identical to EC 0xD1: bit1 also carries the pending flag \
               (`C_GeneralSettings.cs:1633`), which the modern path reports from `Get_AP(0)[1]` \
               bit1 instead. Only bit0 is a verified equivalence.",
    },
    EcRoute {
        offset: 0xBE,
        class: Class::System,
        index: 2,
        meaning: "VGA-switch acknowledgment, written with the value 2",
        source: "API_NB_BaseModule/API_Base_Module/C_GeneralSettings.cs:1633-1641",
        confidence: Confidence::Derived,
        note: "modern path writes `Set_Data(0xBE,[2])`; legacy calls \
               `SCM.SetWMIValue(\"S5_Wakeup_time\")` which is `index=2, value=2` (`SCM.cs:403-407`)",
    },
    EcRoute {
        offset: 0x2E,
        class: Class::Device,
        index: 0,
        meaning: "device bitfield (webcam bit1, panel OD bit4, VGA type bit6, …)",
        source: "API_NB_BaseModule/API_Base_Module/C_GeneralSettings.cs:943-957",
        confidence: Confidence::Observed,
        note: "same mask (`|=0x10` / `&=0xEF`) applied to `Set_Data(46)` and to `MSI_Device:0`",
    },
];

/// An EC offset the legacy interface **cannot** reach, with the reason.
///
/// `reason` is the string handed to [`crate::Error::Unsupported`]; it names the
/// mechanism the vendor uses instead, so a user can see what is missing rather
/// than a silent zero.
#[derive(Debug, Clone, Copy)]
pub struct Blocked {
    pub offset: u8,
    pub reason: &'static str,
}

/// EC offsets whose legacy fallback is *not* a WMI property.
pub const BLOCKED: &[Blocked] = &[
    Blocked {
        offset: 0x98,
        reason: "EC 0x98 (cooler boost): on WMI 1.0 the vendor reads/writes it through \
                 MemRwService kernel port I/O, not a WMI property \
                 (API_NB_BaseModule/API_Base_Module/UserScenario.cs:190,:233-237,:3501)",
    },
    Blocked {
        offset: 0xD3,
        reason: "EC 0xD3 (keyboard backlight): on WMI 1.0 the vendor uses \
                 MSI_App_Service_ReadMemoryEC(0xFC0008F3) via NativeNamedPipeClient, not a WMI \
                 property (API_NB_BaseModule/API_Base_Module/UserScenario.cs:1603,:2641)",
    },
    Blocked {
        offset: 0xD7,
        reason: "EC 0xD7 (charge ceiling): the vendor explicitly skips it on WMI 1.0 \
                 (MSIBatteryCalibration/MSIBatteryCalibration/MainWindow.cs:735-741 \
                 \"[EC 0xD7] read skipped (WMI 1.0 path)\")",
    },
    Blocked {
        offset: 0x50,
        reason: "EC 0x50 (PL1): `setPowerLimit_PL1` is guarded by `WmiMajorVersion > 1` and has \
                 no else branch (API_NB_BaseModule/API_Base_Module/UserScenario.cs:3161-3169)",
    },
    Blocked {
        offset: 0x51,
        reason: "EC 0x51 (PL2): `setPowerLimit_PL2` is guarded by `WmiMajorVersion > 1` and has \
                 no else branch (API_NB_BaseModule/API_Base_Module/UserScenario.cs:3171-3179)",
    },
    Blocked {
        offset: 0x60,
        reason: "EC 0x60 (dynamic boost): `setDynamicBoost` is guarded by `WmiMajorVersion > 1` \
                 and has no else branch (API_NB_BaseModule/API_Base_Module/UserScenario.cs:3135-3143)",
    },
    Blocked {
        offset: 0x61,
        reason: "EC 0x61 (thermal target): `setThermalTarget` is guarded by `WmiMajorVersion > 1` \
                 and has no else branch (API_NB_BaseModule/API_Base_Module/UserScenario.cs:3145-3152)",
    },
    Blocked {
        offset: 0x2C,
        reason: "EC 0x2C (display/backlight feature): no WMI 1.0 branch exists; the capability \
                 getter just returns false (API_NB_BaseModule/API_Base_Module/C_GeneralSettings.cs:335-338)",
    },
    Blocked {
        offset: 0x2F,
        reason: "EC 0x2F (quick charge): no WMI 1.0 branch found in any decompiled module; only \
                 the modern `Get_Device(1)[1]` bit2 / `Set_Data(0x2F)` path is cited",
    },
    Blocked {
        offset: 0x5B,
        reason: "EC 0x5B (fan-check flag): no WMI 1.0 branch found in any decompiled module",
    },
    Blocked {
        offset: 0xD0,
        reason: "EC 0xD0 (power-surge level): no WMI 1.0 branch found in any decompiled module",
    },
];

/// Fallback message for an offset that appears in neither table.
pub const NO_EVIDENCE: &str = "no legacy (WMI 1.0) call site reaches this EC offset in any \
                               decompiled module; the only other legacy mechanism is \
                               MemRwService kernel port I/O, which this transport does not use";

/// Resolution of one EC offset against the legacy interface.
pub enum Target {
    /// A property instance carries this byte.
    Mapped(&'static EcRoute),
    /// No property instance exists; the reason names the missing evidence.
    Blocked(&'static str),
}

/// Resolve an EC offset to a property instance, or to the reason it cannot be served.
pub fn resolve(offset: u8) -> Target {
    if let Some(route) = EC_ROUTES.iter().find(|r| r.offset == offset) {
        return Target::Mapped(route);
    }
    if let Some(blocked) = BLOCKED.iter().find(|b| b.offset == offset) {
        return Target::Blocked(blocked.reason);
    }
    Target::Blocked(NO_EVIDENCE)
}

// ---------------------------------------------------------------------------
// Ordinal tables (pure; every one of these is a literal in a decompiled switch)
// ---------------------------------------------------------------------------

/// `MSI_CPU` ordinal holding the CPU package temperature.
///
/// `PerformanceMonitor.GetCpuTemperature` reads only `nItem == 1`
/// (`PerformanceMonitor.cs:2214-2223`), and the service's own self-test uses the same
/// ordinal (`NBFoundationSvc/Setup/MainWindow.cs:378-386`).
pub const CPU_TEMP_ORDINAL: u16 = 1;

/// `MSI_VGA` ordinal holding the discrete-GPU temperature
/// (`PerformanceMonitor.cs:2168-2182`).
pub const GPU_TEMP_ORDINAL: u16 = 1;

/// `MSI_CPU` / `MSI_VGA` ordinals holding the six fan-curve temperature breakpoints,
/// in curve order (`UserScenario.cs:830-856` / `:910-937`, `TestReadingMSI_CPU`
/// `Service1.cs:829-846`).
pub const CURVE_TEMP_ORDINALS: [u16; 6] = [4, 5, 6, 7, 8, 9];

/// `MSI_CPU` / `MSI_VGA` ordinals holding the six fan-curve duties, in curve order
/// (`UserScenario.cs:3737-3763`).
pub const CURVE_DUTY_ORDINALS: [u16; 6] = [11, 12, 13, 14, 15, 16];

/// Where the six curve temperatures sit inside the modern `Get_Temperature(1|2)`
/// block: `[0],[3],[4],[5],[6],[7]` (bytes 1 and 2 unused —
/// `UserScenario.cs:807-816`).
pub const CURVE_TEMP_BLOCK_OFFSETS: [usize; 6] = [0, 3, 4, 5, 6, 7];

/// Where the six duties sit inside the modern `Get_Fan(1|2)` block: `[1]..=[6]`
/// (`UserScenario.cs:817-826`).
pub const CURVE_DUTY_BLOCK_OFFSETS: [usize; 6] = [1, 2, 3, 4, 5, 6];

/// `MSI_AP` ordinals of the CPU fan tachometer, high byte then low byte
/// (`PerformanceMonitor.cs:2080-2091`).
pub const CPU_TACH_ORDINALS: [u16; 2] = [2, 3];

/// `MSI_AP` ordinals of the GPU fan tachometer, high byte then low byte
/// (`PerformanceMonitor.cs:2093-2105`).
pub const GPU_TACH_ORDINALS: [u16; 2] = [4, 5];

/// Length of a `Get_Temperature(0)` reply.
pub const TEMP_BLOCK_LEN: usize = 3;
/// Length of a `Get_Fan(idx)` / `Get_Temperature(idx)` reply.
pub const CURVE_BLOCK_LEN: usize = 8;

/// `MSI_System` ordinal 7 — the shift-mode / performance-profile byte (`EC 0xD2`).
pub const SHIFT_MODE_ORDINAL: u16 = 7;
/// `MSI_System` ordinal 9 — the custom-fan-curve control byte (`EC 0xD4`).
pub const FAN_CURVE_ORDINAL: u16 = 9;
/// `MSI_System` ordinal 4 — the GPU-switch byte (`EC 0xD1` request, bit1 pending).
pub const GPU_SWITCH_ORDINAL: u16 = 4;
/// `MSI_System` ordinal 2 — the VGA-switch acknowledgment slot (`EC 0xBE = 2`).
pub const VGA_ACK_ORDINAL: u16 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_names_and_properties_match_the_vendor_queries() {
        for class in Class::ALL {
            assert!(class.name().starts_with("MSI_"));
            assert_eq!(class.name(), format!("MSI_{}", class.property()));
            assert_eq!(class.query(), format!("SELECT * FROM {}", class.name()));
        }
        assert_eq!(Class::Ap.query(), "SELECT * FROM MSI_AP");
        assert_eq!(Class::Cpu.property(), "CPU");
    }

    #[test]
    fn broker_selectors_match_the_pipe_protocol() {
        assert_eq!(
            Class::Device.broker_read_selector(0),
            "root\\WMI:Q:MSI_Device:Device:0"
        );
        assert_eq!(
            Class::System.broker_write_selector(7, 0xC4),
            "root\\WMI:S:MSI_System:System:7:196"
        );
    }

    #[test]
    fn every_instance_row_is_cited_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for row in INSTANCES {
            assert!(seen.insert((row.class, row.index)), "duplicate row {:?}", row);
            assert!(row.source.contains(".cs:"), "row without file:line: {row:?}");
            assert!(!row.meaning.is_empty());
            assert_ne!(row.confidence, Confidence::Inferred, "guessed row: {row:?}");
        }
    }

    #[test]
    fn ec_routes_are_cited_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for row in EC_ROUTES {
            assert!(seen.insert(row.offset), "duplicate route 0x{:02X}", row.offset);
            assert!(row.source.contains(".cs:"));
            assert_ne!(row.confidence, Confidence::Inferred);
        }
        for row in BLOCKED {
            assert!(row.reason.contains(".cs:") || row.reason.contains("no WMI 1.0"));
        }
    }

    #[test]
    fn the_offsets_the_codecs_use_resolve_as_expected() {
        // Servable through a property instance.
        for (offset, class, index) in [
            (0xD2u8, Class::System, SHIFT_MODE_ORDINAL),
            (0xD4, Class::System, FAN_CURVE_ORDINAL),
            (0xD1, Class::System, GPU_SWITCH_ORDINAL),
            (0xBE, Class::System, VGA_ACK_ORDINAL),
            (0x2E, Class::Device, 0),
        ] {
            match resolve(offset) {
                Target::Mapped(route) => {
                    assert_eq!(route.class, class, "0x{offset:02X}");
                    assert_eq!(route.index, index, "0x{offset:02X}");
                }
                Target::Blocked(reason) => panic!("0x{offset:02X} blocked: {reason}"),
            }
        }
        // Evidence-blocked ones.
        for offset in [0x98u8, 0xD3, 0xD7, 0x50, 0x51, 0x60, 0x61] {
            match resolve(offset) {
                Target::Blocked(reason) => assert!(reason.contains("0x") || reason.contains("EC")),
                Target::Mapped(_) => panic!("0x{offset:02X} must not be mapped"),
            }
        }
        // Unknown offsets get the explicit "no evidence" message, never a guess.
        assert!(matches!(resolve(0x11), Target::Blocked(NO_EVIDENCE)));
    }

    #[test]
    fn decayed_lookups_cover_the_ordinal_tables() {
        assert_eq!(instance(Class::Cpu, CPU_TEMP_ORDINAL).unwrap().class, Class::Cpu);
        assert_eq!(instance(Class::Vga, GPU_TEMP_ORDINAL).unwrap().class, Class::Vga);
        for ord in CURVE_TEMP_ORDINALS {
            assert!(instance(Class::Cpu, ord).is_some(), "curve temp {ord}");
            assert!(instance(Class::Vga, ord).is_some(), "curve temp {ord}");
        }
        for ord in CURVE_DUTY_ORDINALS {
            assert!(instance(Class::Cpu, ord).is_some(), "curve duty {ord}");
            assert!(instance(Class::Vga, ord).is_some(), "curve duty {ord}");
        }
        for ord in CPU_TACH_ORDINALS.iter().chain(GPU_TACH_ORDINALS.iter()) {
            assert!(instance(Class::Ap, *ord).is_some(), "tach {ord}");
        }
        assert_eq!(instances_of(Class::Ap).count(), 6);
    }
}
