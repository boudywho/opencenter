//! Verified register and ABI constants.
//!
//! Every value in this file is copied from a decompiled call site in
//! MSI Center 2.0.76.0 (see `REVERSE_ENGINEERING_SPEC.md` §2 and §3).
//! Nothing here is guessed: an entry without a call site is not in this file.

/// ACPI WMI namespace used by `MSI_ACPI`.
pub const WMI_NAMESPACE: &str = "ROOT\\WMI";
/// Instance path used by the original (`WmiAcpiLib2.Path`).
pub const WMI_INSTANCE: &str = "MSI_ACPI.InstanceName='ACPI\\PNP0C14\\0_0'";
/// Embedded parameter classes.
pub const PACKAGE_32: &str = "Package_32";
pub const PACKAGE_64: &str = "Package_64";

/// `Methods` enum index (V2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Method {
    GetWmi = 0,
    GetEc = 1,
    GetBios = 2,
    SetBios = 3,
    GetSmbus = 4,
    SetSmbus = 5,
    GetMasterBattery = 6,
    SetMasterBattery = 7,
    GetSlaveBattery = 8,
    SetSlaveBattery = 9,
    GetTemperature = 10,
    SetTemperature = 11,
    GetThermal = 12,
    SetThermal = 13,
    GetFan = 14,
    SetFan = 15,
    GetDevice = 16,
    SetDevice = 17,
    GetPower = 18,
    SetPower = 19,
    GetDebug = 20,
    SetDebug = 21,
    GetAp = 22,
    SetAp = 23,
    GetData = 24,
    SetData = 25,
    GetPackage = 26,
    SetPackage = 27,
    Get64Byte = 28,
    Set64Byte = 29,
    Get5Byte = 30,
    Set5Byte = 31,
    GetByte = 32,
    SetByte = 33,
    GetEc2 = 34,
    GetRange = 35,
    SetRange = 36,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::GetWmi => "Get_WMI",
            Method::GetEc => "Get_EC",
            Method::GetBios => "Get_BIOS",
            Method::SetBios => "Set_BIOS",
            Method::GetSmbus => "Get_SMBUS",
            Method::SetSmbus => "Set_SMBUS",
            Method::GetMasterBattery => "Get_MasterBattery",
            Method::SetMasterBattery => "Set_MasterBattery",
            Method::GetSlaveBattery => "Get_SlaveBattery",
            Method::SetSlaveBattery => "Set_SlaveBattery",
            Method::GetTemperature => "Get_Temperature",
            Method::SetTemperature => "Set_Temperature",
            Method::GetThermal => "Get_Thermal",
            Method::SetThermal => "Set_Thermal",
            Method::GetFan => "Get_Fan",
            Method::SetFan => "Set_Fan",
            Method::GetDevice => "Get_Device",
            Method::SetDevice => "Set_Device",
            Method::GetPower => "Get_Power",
            Method::SetPower => "Set_Power",
            Method::GetDebug => "Get_Debug",
            Method::SetDebug => "Set_Debug",
            Method::GetAp => "Get_AP",
            Method::SetAp => "Set_AP",
            Method::GetData => "Get_Data",
            Method::SetData => "Set_Data",
            Method::GetPackage => "GetPackage",
            Method::SetPackage => "SetPackage",
            Method::Get64Byte => "Get_64Byte",
            Method::Set64Byte => "Set_64Byte",
            Method::Get5Byte => "Get_5Byte",
            Method::Set5Byte => "Set_5Byte",
            Method::GetByte => "Get_Byte",
            Method::SetByte => "Set_Byte",
            Method::GetEc2 => "Get_EC2",
            Method::GetRange => "Get_Range",
            Method::SetRange => "Set_Range",
        }
    }

    /// Payload length the ABI declares for a given `param` byte
    /// (`WmiAcpiLib2.DataLength` / `DataLength_V3`).
    ///
    /// Two kinds of method exist in the vendor tables:
    ///
    /// * **indexed** (`Get_Fan(idx)`, `Get_AP(idx)`, `Get_Temperature(idx)`, …) — `param`
    ///   selects a sub-block and the table entry for that index gives the length;
    /// * **addressed** (`Get_Data(ec_offset)`, `Set_Data(ec_offset)`, `Get_Byte`, …) —
    ///   `param` is an EC address, the table holds a single entry and every address
    ///   uses that same length.
    ///
    /// Getting this wrong silently breaks the addressed methods, so the distinction is
    /// encoded here rather than left to the caller.
    pub fn payload_len(self, abi: crate::error::Abi, param: u8) -> Option<usize> {
        use crate::error::Abi;
        // Addressed methods: one length for every param value.
        let addressed = match self {
            Method::GetData | Method::SetData | Method::GetByte | Method::SetByte => Some(1),
            Method::Get5Byte | Method::Set5Byte => Some(5),
            Method::GetPackage | Method::SetPackage => Some(16),
            Method::Get64Byte | Method::Set64Byte => Some(64),
            Method::GetEc2 => Some(31),
            // Range methods index 256 pages, each 31 bytes.
            Method::GetRange | Method::SetRange => Some(31),
            _ => None,
        };
        if let Some(len) = addressed {
            return Some(len);
        }

        let v2: &[usize] = match self {
            Method::GetWmi => &[2],
            Method::GetEc => &[29],
            Method::GetBios | Method::SetBios => &[8, 8, 4, 6, 6],
            Method::GetSmbus | Method::SetSmbus => &[1, 1, 2, 16, 16, 3],
            Method::GetMasterBattery | Method::SetMasterBattery => &[2, 8, 8, 8, 8],
            Method::GetSlaveBattery | Method::SetSlaveBattery => &[2, 8, 8, 8, 8],
            Method::GetTemperature | Method::SetTemperature => &[3, 8, 8],
            Method::GetThermal | Method::SetThermal => &[2, 7, 7, 7],
            Method::GetFan | Method::SetFan => &[8, 8, 8, 8],
            Method::GetDevice | Method::SetDevice => &[2, 6],
            Method::GetPower | Method::SetPower => &[3],
            Method::GetDebug | Method::SetDebug => &[8, 2],
            Method::GetAp | Method::SetAp => &[6, 3, 7, 8],
            _ => return None,
        };

        // V3 keeps the same parameter meaning but most blocks are resized.
        let v3: &[usize] = match self {
            Method::GetWmi => &[2],
            Method::GetEc => &[29],
            Method::GetBios | Method::SetBios => &[32],
            Method::GetSmbus | Method::SetSmbus => &[39],
            Method::GetMasterBattery | Method::SetMasterBattery => &[26],
            Method::GetSlaveBattery | Method::SetSlaveBattery => &[26],
            Method::GetTemperature | Method::SetTemperature => &[8],
            Method::GetThermal | Method::SetThermal => &[58],
            Method::GetFan | Method::SetFan => &[8],
            Method::GetDevice | Method::SetDevice => &[8],
            Method::GetPower | Method::SetPower => &[3],
            Method::GetDebug | Method::SetDebug => &[10],
            Method::GetAp | Method::SetAp => &[16],
            _ => return None,
        };

        let table = match abi {
            Abi::V3 => v3,
            _ => v2,
        };
        // V3 collapses most indexed tables to a single entry, but the *call sites*
        // still pass their own length; when the table has one entry any param uses it.
        if table.len() == 1 {
            return Some(table[0]);
        }
        table.get(param as usize).copied()
    }

    /// `true` for the four methods the original invokes with no in-parameter block.
    pub fn is_parameterless(self) -> bool {
        matches!(
            self,
            Method::GetWmi | Method::GetEc | Method::GetEc2 | Method::GetPackage
        )
    }
}

/// EC RAM offsets with a traced write in MSI Center 2.0.76.0.
pub mod ec {
    /// PL1 long power limit (watts).
    pub const PL1: u8 = 0x50;
    /// PL2 short power limit (watts).
    pub const PL2: u8 = 0x51;
    /// Dynamic boost: bit7 = enable, bits6:0 = watts.
    pub const DYNAMIC_BOOST: u8 = 0x60;
    /// Thermal target (degrees C).
    pub const THERMAL_TARGET: u8 = 0x61;
    /// Cooler Boost: bit7.
    pub const COOLER_BOOST: u8 = 0x98;
    /// Performance profile / shift mode.
    pub const SHIFT_MODE: u8 = 0xD2;
    /// Keyboard backlight: bit7 = on, bits6:0 = level.
    pub const KEYBOARD_BACKLIGHT: u8 = 0xD3;
    /// Custom fan curve: bit7 = enabled.
    pub const FAN_CURVE_ENABLE: u8 = 0xD4;
    /// Battery charge ceiling: bit7 = enabled, bits6:0 = percent.
    pub const CHARGE_LIMIT: u8 = 0xD7;

    /// Display / backlight feature: bit3.
    pub const DEVICE_BACKLIGHT: u8 = 0x2C;
    /// Webcam: bit1.
    pub const WEBCAM: u8 = 0x2E;
    /// Quick charge (QC3): bit2.
    pub const QUICK_CHARGE: u8 = 0x2F;
    /// Fan-check start flag: bit5.
    pub const FAN_CHECK: u8 = 0x5B;
    /// "Power surge level" (CN SKU): bit0.
    pub const POWER_SURGE: u8 = 0xD0;
    /// BIOS / VGA handshake, written with the value 2.
    pub const VGA_HANDSHAKE: u8 = 0xBE;
    /// Second settings block (semantic unresolved — see spec §9.5).
    pub const SETTINGS_BLOCK_2: u8 = 0xD1;
}

/// Safety bounds applied before any value reaches the EC.
pub mod limits {
    /// Lowest PL1/PL2 the rewrite will send.
    pub const POWER_MIN_W: u16 = 5;
    /// Highest PL1/PL2 the rewrite will send by default; can be raised with `--pl-max`.
    pub const POWER_MAX_DEFAULT_W: u16 = 250;
    /// Thermal target range (degrees C).
    pub const THERMAL_TARGET_MIN: u8 = 60;
    pub const THERMAL_TARGET_MAX: u8 = 100;
    /// Dynamic boost range (watts).
    pub const DYNAMIC_BOOST_MAX_W: u8 = 30;
    /// Fan curve duty range (percent).
    pub const FAN_DUTY_MAX: u8 = 100;
    /// Number of curve points stored in the fan block (bytes 1..=6).
    pub const FAN_CURVE_POINTS: usize = 6;
    /// Battery charge ceiling range (percent).
    pub const CHARGE_LIMIT_MIN: u8 = 50;
    pub const CHARGE_LIMIT_MAX: u8 = 100;
    /// Keyboard backlight level range.
    pub const BACKLIGHT_LEVEL_MAX: u8 = 100;
}

/// Human-readable name for a traced EC offset, used in the action log.
pub fn field_name(offset: u8) -> &'static str {
    match offset {
        ec::PL1 => "PL1",
        ec::PL2 => "PL2",
        ec::DYNAMIC_BOOST => "dynamic boost",
        ec::THERMAL_TARGET => "thermal target",
        ec::COOLER_BOOST => "cooler boost",
        ec::SHIFT_MODE => "performance profile",
        ec::KEYBOARD_BACKLIGHT => "keyboard backlight",
        ec::FAN_CURVE_ENABLE => "fan curve enable",
        ec::CHARGE_LIMIT => "charge limit",
        ec::DEVICE_BACKLIGHT => "device backlight",
        ec::WEBCAM => "webcam",
        ec::QUICK_CHARGE => "quick charge",
        ec::FAN_CHECK => "fan check",
        ec::POWER_SURGE => "power surge",
        ec::VGA_HANDSHAKE => "vga handshake",
        ec::SETTINGS_BLOCK_2 => "settings block 2",
        _ => "untraced EC offset",
    }
}
