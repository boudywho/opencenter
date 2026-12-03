//! Local-only telemetry readout.
//!
//! Only quantities whose mechanism is traced are decoded. Blocks whose field
//! layout is not proven (temperature sensor indices, `Get_Fan` bytes 0 and 7)
//! are surfaced **raw** by [`Snapshot::raw_blocks`] so a one-off probe run can
//! close the gap instead of an invented mapping being shipped (spec §9).

use crate::error::Result;
use crate::regs::Method;
use crate::transport::EcBus;
use crate::{battery, fan, keyboard, power, profile};

/// A full read-only view of the machine.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub abi: crate::error::Abi,
    pub wmi_version: (u8, u8),
    pub ec_firmware: String,
    pub shift: profile::ShiftState,
    pub power: power::PowerState,
    pub cooler_boost: fan::CoolerBoost,
    pub custom_curve: bool,
    pub fans: Vec<fan::FanBlock>,
    pub keyboard: keyboard::Backlight,
    pub charge: battery::ChargeLimit,
    pub os_battery: Option<battery::BatteryStatus>,
    /// CPU / GPU package temperatures (`Get_Temperature(0)`).
    pub temps: Temps,
    /// Fan tachometers in RPM, index 0 = CPU, 1 = GPU, 2/3 = chassis.
    pub fan_rpm: Vec<Option<u32>>,
    /// How many fan slots actually answered — measured, never assumed.
    pub fan_presence: FanPresence,
    /// Features this transport could not read, and why. Shown, never hidden.
    pub warnings: Vec<String>,
    /// CPU/GPU fan-curve temperature breakpoints (`Get_Temperature(1|2)`).
    pub cpu_curve_temps: [u8; 6],
    pub gpu_curve_temps: [u8; 6],
    /// Untouched blocks for probing: (method, param, bytes).
    pub raw_blocks: Vec<(&'static str, u8, Vec<u8>)>,
}

impl Snapshot {
    /// Whether a named snapshot read succeeded. Failed reads carry a diagnostic.
    pub fn has_reading(&self, name: &str) -> bool {
        !self.warnings.iter().any(|warning| {
            warning.split_once(": ").is_some_and(|(field, _)| field == name)
        })
    }
}

/// CPU / GPU package temperatures.
///
/// `Get_Temperature(param 0)` returns three bytes; the vendor reads `[0]` as the CPU
/// package temperature, `[1]` as the discrete GPU temperature and discards `[2]`.
/// `0` and `255` mean "sensor not present" and are mapped to `None`
/// (API_NB_Monitor/PerformanceMonitor.cs:1300-1305, :1332-1348).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Temps {
    pub cpu_c: Option<u8>,
    pub gpu_c: Option<u8>,
}

fn valid_temp(b: u8) -> Option<u8> {
    match b {
        0 | 255 => None,
        v => Some(v),
    }
}

pub fn read_temperatures<B: EcBus>(bus: &mut B) -> Result<Temps> {
    let block = bus.read_block(Method::GetTemperature, 0, 3)?;
    Ok(Temps {
        cpu_c: block.first().copied().and_then(valid_temp),
        gpu_c: block.get(1).copied().and_then(valid_temp),
    })
}

/// Convert a tach pair to RPM.
///
/// The vendor computes `60_000_000 / (count * 2 * 62.5)` with `count = hi << 8 | lo`,
/// i.e. `480_000 / count`, integer-truncated; `count == 0` means "no tach signal".
/// (`CalculateFanSpeed(int nFanSpeedHbit, int nFanSpeedLbit)`,
/// API_NB_Monitor/PerformanceMonitor.cs:2011, called as `CalculateFanSpeed(Data[0], Data[1])`.)
pub fn tach_to_rpm(hi: u8, lo: u8) -> Option<u32> {
    let count = (hi as u32) << 8 | lo as u32;
    if count == 0 || count == u16::MAX.into() {
        None
    } else {
        Some(480_000 / count)
    }
}

/// Fan tachometers from `Get_Fan(param 0)` — four big-endian 16-bit counters.
///
/// `fan_count` limits how many of the four are reported; the vendor only reads
/// bytes 4..8 when `FanCount > 2` / `== 4` (PerformanceMonitor.cs:2051-2062).
/// What the tachometer block says about how many fans exist.
///
/// This is *measured*, not assumed: the model tables only list some machines, so the
/// app must never print a fan count it did not observe. A slot counts as present when
/// its 16-bit counter is neither `0x0000` (never driven) nor `0xFFFF` (no device).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FanPresence {
    /// Per-slot presence, index 0 = CPU, 1 = GPU, 2/3 = auxiliary.
    pub slots: [bool; 4],
    /// Number of present slots.
    pub count: u8,
    /// Raw bytes as read, so a wrong guess can be diagnosed instead of hidden.
    pub raw: [u8; 8],
}

impl FanPresence {
    /// Interpret a `Get_Fan(0)` reply.
    pub fn from_block(block: &[u8]) -> FanPresence {
        let mut slots = [false; 4];
        let mut raw = [0u8; 8];
        let n = block.len().min(8);
        raw[..n].copy_from_slice(&block[..n]);
        let mut count = 0u8;
        for (slot, pair) in slots.iter_mut().zip(raw.as_chunks::<2>().0) {
            *slot = tach_to_rpm(pair[0], pair[1]).is_some();
            if *slot {
                count += 1;
            }
        }
        FanPresence { slots, count, raw }
    }

    /// Iterate the indices that are present.
    pub fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..4).filter(move |i| self.slots[*i])
    }
}

/// Measure which fan slots respond, without assuming a model table entry.
pub fn measure_fan_presence<B: EcBus>(bus: &mut B) -> Result<FanPresence> {
    let block = bus.read_block(Method::GetFan, 0, 8)?;
    Ok(FanPresence::from_block(&block))
}

pub fn read_fan_tach<B: EcBus>(bus: &mut B, fan_count: u8) -> Result<Vec<Option<u32>>> {
    let block = bus.read_block(Method::GetFan, 0, 8)?;
    Ok(decode_fan_tach(&FanPresence::from_block(&block), fan_count))
}

fn decode_fan_tach(presence: &FanPresence, fan_count: u8) -> Vec<Option<u32>> {
    presence.raw.as_chunks::<2>().0.iter()
        .take(fan_count.clamp(1, 4).into())
        .map(|pair| tach_to_rpm(pair[0], pair[1]))
        .collect()
}

/// The six fan-curve temperature breakpoints the EC reports for a fan.
///
/// `param 1` = CPU, `param 2` = GPU. The six values live in bytes `[0],[3],[4],[5],[6],[7]`
/// (bytes 1 and 2 are unused) — API_NB_BaseModule/UserScenario.cs:807-816, :887-896,
/// cross-checked by MSIAPService/Service1.cs:797-812.
pub fn read_curve_temps<B: EcBus>(bus: &mut B, param: u8) -> Result<[u8; 6]> {
    if param != 1 && param != 2 {
        return Err(crate::error::Error::Unsupported(
            "curve temperatures exist for param 1 (CPU) and 2 (GPU) only",
        ));
    }
    let block = bus.read_block(Method::GetTemperature, param, 8)?;
    let idx = [0usize, 3, 4, 5, 6, 7];
    let mut out = [0u8; 6];
    for (i, j) in idx.iter().enumerate() {
        out[i] = block.get(*j).copied().unwrap_or(0);
    }
    Ok(out)
}

/// Read everything that has a verified decoder.
pub fn snapshot<B: EcBus>(bus: &mut B) -> Result<Snapshot> {
    snapshot_with_fans(bus, 4)
}

/// Snapshot with an explicit fan count (from `Fan.txt`, default 4).
/// Use a value, or record why it is unavailable and fall back to the default.
fn read_or_warn<T: Default>(r: Result<T>, what: &str, warnings: &mut Vec<String>) -> T {
    match r {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!("{what}: {e}"));
            T::default()
        }
    }
}

/// Full snapshot.
///
/// `requested_fans` is a *hint* only (the user's override or a `Fan.txt` entry); the
/// reported fan count always comes from what the tachometer block actually returns, so
/// a model table can never make the UI claim a fan that does not exist.
pub fn snapshot_with_fans<B: EcBus>(bus: &mut B, requested_fans: u8) -> Result<Snapshot> {
    let wmi_version = read_wmi_version(bus).unwrap_or((0, 0));
    let ec_firmware = read_ec_string(bus).unwrap_or_default();

    let mut warnings: Vec<String> = Vec::new();
    let profile = profile::read(bus);
    let temperatures = read_temperatures(bus);
    let tach = measure_fan_presence(bus);
    if profile.is_err() && tach.is_err() {
        if let Err(e) = temperatures {
            return Err(e);
        }
    }
    let shift = read_or_warn(profile, "profile", &mut warnings);
    // Everything below degrades to "unknown" with a named reason. The legacy property
    // transport genuinely cannot serve several of these (see findings/v1-interface.md),
    // and a UI that refused to show temperatures because the backlight offset is
    // unavailable would be useless — but silently showing 0 would be a lie.
    let power = read_or_warn(power::read(bus), "power limits", &mut warnings);
    let cooler_boost = read_or_warn(fan::read_cooler_boost(bus), "cooler boost", &mut warnings);
    let custom_curve = read_or_warn(fan::custom_curve_active(bus), "custom curve", &mut warnings);
    let keyboard = read_or_warn(keyboard::read(bus), "keyboard backlight", &mut warnings);
    let charge = read_or_warn(battery::read(bus), "charge ceiling", &mut warnings);

    let mut fans = Vec::new();
    if let Ok(presence) = &tach {
        fans.push(fan::FanBlock::from_bytes(0, presence.raw));
    }
    for idx in 1..4u8 {
        if let Ok(f) = fan::read_fan(bus, idx) {
            fans.push(f);
        }
    }

    let temps = read_or_warn(temperatures, "temperatures", &mut warnings);
    let fan_presence = read_or_warn(tach, "fan speed", &mut warnings);
    let fan_rpm = decode_fan_tach(&fan_presence, requested_fans);
    let cpu_curve_temps = read_or_warn(read_curve_temps(bus, 1), "CPU curve temperatures", &mut warnings);
    let gpu_curve_temps = read_or_warn(read_curve_temps(bus, 2), "GPU curve temperatures", &mut warnings);

    Ok(Snapshot {
        abi: bus.abi(),
        wmi_version,
        ec_firmware,
        shift,
        power,
        cooler_boost,
        custom_curve,
        fans,
        keyboard,
        charge,
        os_battery: battery::os_status(),
        temps,
        fan_rpm,
        fan_presence,
        warnings,
        cpu_curve_temps,
        gpu_curve_temps,
        raw_blocks: Vec::new(),
    })
}

/// `Get_WMI` → (major, minor).
pub fn read_wmi_version<B: EcBus>(bus: &mut B) -> Result<(u8, u8)> {
    let out = bus.call_bare(Method::GetWmi)?;
    Ok((
        out.first().copied().unwrap_or(0),
        out.get(1).copied().unwrap_or(0),
    ))
}

/// `Get_EC` → EC firmware string at raw bytes 2..30, excluding the reply flag.
pub fn read_ec_string<B: EcBus>(bus: &mut B) -> Result<String> {
    let out = bus.call_bare(Method::GetEc)?;
    let Some(text) = out.get(1..29) else {
        return Ok(String::new());
    };
    let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
    Ok(String::from_utf8_lossy(&text[..end]).trim().to_string())
}

/// Every `Get_*` block declared by the ABI, dumped verbatim.
///
/// This is the read-only calibration tool for spec §9: it never writes.
pub fn probe<B: EcBus>(bus: &mut B) -> Vec<(String, u8, Vec<u8>, Option<String>)> {
    let abi = bus.abi();
    let mut out = Vec::new();
    let probes: &[(Method, u8, usize)] = &[
        (Method::GetWmi, 0, 2),
        (Method::GetEc, 0, 29),
        (Method::GetBios, 0, 8),
        (Method::GetBios, 1, 8),
        (Method::GetBios, 2, 4),
        (Method::GetBios, 3, 6),
        (Method::GetBios, 4, 6),
        (Method::GetSmbus, 0, 1),
        (Method::GetSmbus, 1, 1),
        (Method::GetSmbus, 2, 2),
        (Method::GetMasterBattery, 0, 2),
        (Method::GetMasterBattery, 1, 8),
        (Method::GetSlaveBattery, 0, 2),
        (Method::GetTemperature, 0, 3),
        (Method::GetTemperature, 1, 8),
        (Method::GetTemperature, 2, 8),
        (Method::GetThermal, 0, 2),
        (Method::GetThermal, 1, 7),
        (Method::GetThermal, 2, 7),
        (Method::GetThermal, 3, 7),
        (Method::GetFan, 0, 8),
        (Method::GetFan, 1, 8),
        (Method::GetFan, 2, 8),
        (Method::GetFan, 3, 8),
        (Method::GetDevice, 0, 2),
        (Method::GetDevice, 1, 6),
        (Method::GetPower, 0, 3),
        (Method::GetDebug, 0, 8),
        (Method::GetDebug, 1, 2),
        (Method::GetAp, 0, 6),
        (Method::GetAp, 1, 3),
        (Method::GetAp, 2, 7),
        (Method::GetAp, 3, 8),
        (Method::GetData, 0, 1),
        (Method::GetEc2, 0, 31),
        (Method::GetPackage, 0, 16),
        (Method::Get5Byte, 0, 5),
        (Method::GetByte, 0, 1),
    ];

    for (method, param, len) in probes {
        let name = format!("{}({})", method.name(), param);
        let declared = method.payload_len(abi, *param);
        match if method.is_parameterless() {
            bus.call_bare(*method).map(|v| (v, None))
        } else {
            bus.call(*method, *param, &vec![0u8; *len]).map(|v| {
                (
                    v,
                    Some(format!("declared {:?} bytes, requested {len}", declared)),
                )
            })
        } {
            Ok((bytes, note)) => out.push((name, *param, bytes, note)),
            Err(e) => out.push((name, *param, Vec::new(), Some(format!("error: {e}")))),
        }
    }
    out
}

/// Read the whole EC RAM page 0 (0x00..=0xFF) one byte at a time.
///
/// `Get_Data` is declared as a single byte by both ABI tables, so this issues 256
/// reads. Read-only.
pub fn dump_ec_page0<B: EcBus>(bus: &mut B) -> Vec<(u8, Option<u8>)> {
    (0u8..=0xFF)
        .map(|off| (off, bus.read_ec(off).ok()))
        .collect()
}
