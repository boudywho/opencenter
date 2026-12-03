//! `msi-hw` — offline hardware abstraction for MSI laptops.
//!
//! Reverse engineered from MSI Center 2.0.76.0; every register, method name and
//! data length is traced to a decompiled call site (see
//! `REVERSE_ENGINEERING_SPEC.md`).
//!
//! Design rules:
//!
//! * No networking of any kind — the crate has no HTTP, socket, TLS or updater
//!   dependency, and no URL literal.
//! * No kernel driver and no port I/O: only the ACPI WMI interface the vendor
//!   itself uses (`root\WMI`, `MSI_ACPI`).
//! * Writes are opt-in: [`gate::Mode::DryRun`] is the default everywhere.
//! * Bounds are enforced before a value can reach the EC.

#![deny(unsafe_code)]
#![cfg_attr(
    all(windows, not(debug_assertions)),
    warn(clippy::pedantic, clippy::nursery)
)]

pub mod autostart;
pub mod battery;
pub mod com;
pub mod cpu;
pub mod capability;
pub mod diag;
pub mod error;
pub mod fan;
pub mod fan_check;
pub mod gate;
pub mod gpu;
pub mod keyboard;
pub mod nvidia;
pub mod power;
pub mod prereq;
pub mod profile;
pub mod regs;
pub mod scenario;
pub mod taillight;
pub mod schema;
pub mod telemetry;
pub mod wire;
pub mod windows_power;
pub mod transport;
pub mod v1;
pub mod v1_map;

#[cfg(windows)]
pub mod wmi;

pub use error::{Abi, Error, OutOfRange, Result};
pub use gate::{Gated, Mode};
pub use transport::EcBus;

/// Fail-closed transport used on non-Windows hosts and when the ACPI interface is
/// absent. Every call reports the reason; nothing is ever faked.
pub struct Unavailable {
    reason: &'static str,
}

impl Unavailable {
    pub fn new(reason: &'static str) -> Self {
        Unavailable { reason }
    }
}

impl EcBus for Unavailable {
    fn abi(&self) -> Abi {
        Abi::Legacy
    }

    fn call(&mut self, _method: regs::Method, _param: u8, _data: &[u8]) -> Result<Vec<u8>> {
        Err(Error::Unsupported(self.reason))
    }

    fn call_bare(&mut self, _method: regs::Method) -> Result<Vec<u8>> {
        Err(Error::Unsupported(self.reason))
    }

    fn describe(&self) -> String {
        format!("unavailable: {}", self.reason)
    }
}

/// High-level facade: one object that owns a bus and enforces the mode.
pub struct Hardware<B: EcBus> {
    bus: B,
    mode: Mode,
    pl_max: u16,
    actions: Vec<gate::Action>,
}

/// Result of a write attempt: what was sent, and whether it was verified.
#[derive(Debug, Clone)]
pub struct WriteReport {
    pub applied: bool,
    pub actions: Vec<gate::Action>,
    /// `None` in dry-run, `Some(true)` only after a successful read-back.
    pub verified: Option<bool>,
    pub detail: String,
}

impl<B: EcBus + 'static> Hardware<B> {
    pub fn new(bus: B, mode: Mode) -> Self {
        Hardware {
            bus,
            mode,
            pl_max: regs::limits::POWER_MAX_DEFAULT_W,
            actions: Vec::new(),
        }
    }

    /// Mutable access to the underlying bus (used for read-only helpers).
    pub fn bus_mut(&mut self) -> &mut B {
        &mut self.bus
    }

    /// Raise or lower the ceiling accepted for PL1/PL2.
    pub fn set_pl_max(&mut self, pl_max: u16) {
        self.pl_max = pl_max.clamp(regs::limits::POWER_MIN_W, u8::MAX.into());
    }

    pub fn with_pl_max(mut self, pl_max: u16) -> Self {
        self.set_pl_max(pl_max);
        self
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    pub fn abi(&self) -> Abi {
        self.bus.abi()
    }

    pub fn describe(&self) -> String {
        self.bus.describe()
    }

    pub fn capabilities(&self) -> capability::Capabilities {
        capability::Capabilities::from_abi(self.bus.abi())
    }

    pub fn snapshot(&mut self) -> Result<telemetry::Snapshot> {
        telemetry::snapshot(&mut self.bus)
    }

    /// Snapshot with an explicit fan count (from `Fan.txt`), so fan 3/4 are only
    /// reported when the chassis actually has them.
    pub fn snapshot_for(&mut self, fan_count: u8) -> Result<telemetry::Snapshot> {
        telemetry::snapshot_with_fans(&mut self.bus, fan_count)
    }

    pub fn probe(&mut self) -> Vec<(String, u8, Vec<u8>, Option<String>)> {
        telemetry::probe(&mut self.bus)
    }

    fn gated<F, T>(&mut self, f: F) -> Result<(T, Vec<gate::Action>, usize)>
    where
        F: FnOnce(&mut Gated<'_, B>) -> Result<T>,
    {
        let mut gated = Gated::new(&mut self.bus, self.mode);
        let out = f(&mut gated);
        let actions = gated.take_actions();
        let suppressed = gated.suppressed();
        self.actions.extend(actions.iter().cloned());
        let value = match out {
            Err(error) if self.mode.is_apply() && !actions.is_empty() => {
                return Err(Error::Other(format!(
                    "Write sequence stopped after {} attempted step(s); some settings may have changed: {error}",
                    actions.len(),
                )));
            }
            result => result?,
        };
        Ok((value, actions, suppressed))
    }

    pub fn set_profile(&mut self, p: profile::Profile) -> Result<WriteReport> {
        profile::require_capability(profile::read(&mut self.bus)?)?;
        self.write_profile(p)
    }

    fn write_profile(&mut self, p: profile::Profile) -> Result<WriteReport> {
        let value = p.to_ec();
        let (_, actions, suppressed) = self.gated(|g| g.write_ec(regs::ec::SHIFT_MODE, value))?;
        let verified = if self.mode.is_apply() {
            let actual = profile::read(&mut self.bus).map_err(|error| {
                Error::Other(format!("Shift write was sent, but read-back failed: {error}"))
            })?;
            Some(actual.profile == Some(p) && actual.capable && actual.active)
        } else {
            None
        };
        let detail = match verified {
            Some(true) => format!("profile {} active (EC 0xD2 = 0x{value:02X})", p.name()),
            Some(false) => format!("wrote 0x{value:02X} but EC 0xD2 read back a different profile"),
            None => format!(
                "would write 0x{value:02X} to EC 0xD2 ({} write(s) suppressed)",
                suppressed
            ),
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    pub fn set_power_limits(&mut self, pl1: u16, pl2: u16) -> Result<WriteReport> {
        let pl_max = self.pl_max;
        let (seq, actions, suppressed) = self.gated(|g| power::write_limits(g, pl1, pl2, pl_max))?;
        let verified = if self.mode.is_apply() {
            Some(power::verify(&mut self.bus, pl1 as u8, pl2 as u8).is_ok())
        } else {
            None
        };
        let detail = match verified {
            Some(true) => format!("PL1 = {pl1} W, PL2 = {pl2} W verified"),
            Some(false) => format!("wrote PL1 = {pl1} W / PL2 = {pl2} W, read-back mismatch"),
            None => format!(
                "would write {} ({} suppressed)",
                seq.iter()
                    .map(|(o, v)| format!("EC 0x{o:02X}=0x{v:02X}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                suppressed
            ),
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    pub fn set_cooler_boost(&mut self, on: bool) -> Result<WriteReport> {
        let current = fan::read_cooler_boost(&mut self.bus)?.raw;
        self.write_cooler_boost(current, on)
    }

    fn write_cooler_boost(&mut self, current: u8, on: bool) -> Result<WriteReport> {
        let value = fan::cooler_boost_byte(current, on);
        let (_, actions, suppressed) = self.gated(|g| g.write_ec(regs::ec::COOLER_BOOST, value))?;
        let verified = if self.mode.is_apply() {
            let actual = fan::read_cooler_boost(&mut self.bus).map_err(|error| {
                Error::Other(format!("Cooler Boost write was sent, but read-back failed: {error}"))
            })?;
            Some(actual.enabled == on)
        } else {
            None
        };
        let detail = match verified {
            Some(true) => format!("Cooler Boost {} (EC 0x98 = 0x{value:02X})", state(on)),
            Some(false) => "wrote EC 0x98 but read-back disagreed".to_string(),
            None => format!(
                "would set EC 0x98 = 0x{value:02X} ({}) ({} suppressed)",
                state(on),
                suppressed
            ),
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    pub fn set_fan_curve(
        &mut self,
        index: u8,
        points: &[u8; regs::limits::FAN_CURVE_POINTS],
    ) -> Result<WriteReport> {
        let (seq, actions, suppressed) = self.gated(|g| fan::write_curve(g, index, points))?;
        let verified = if self.mode.is_apply() {
            let actual = fan::read_fan(&mut self.bus, index)?;
            Some(actual.points() == *points && fan::custom_curve_active(&mut self.bus)?)
        } else {
            None
        };
        let detail = match verified {
            Some(true) => format!(
                "fan {index} curve {:?} written, custom curve enabled (EC 0xD4 = 0x{:02X})",
                points,
                seq.last().copied().unwrap_or(0)
            ),
            Some(false) => "fan curve or custom-mode flag did not match on read-back".to_string(),
            None => format!(
                "would write fan {index} curve {:?} and enable EC 0xD4 bit7 ({} suppressed)",
                points, suppressed
            ),
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    pub fn restore_auto_curve(&mut self) -> Result<WriteReport> {
        let (value, actions, suppressed) = self.gated(|g| fan::restore_auto_curve(g))?;
        let verified = self.mode.is_apply().then(|| fan::custom_curve_active(&mut self.bus).map(|enabled| !enabled)).transpose()?;
        let detail = if self.mode.is_apply() {
            format!("requested automatic EC curves (EC 0xD4 = 0x{value:02X})")
        } else {
            format!(
                "would clear EC 0xD4 bit7 (0x{value:02X}) ({} suppressed)",
                suppressed
            )
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    /// Restore MSI Center's captured duties before switching to automatic cooling.
    pub fn restore_msi_fan_baseline(
        &mut self,
        baseline: &scenario::SavedFanBaseline,
        fan_count: u8,
    ) -> Result<WriteReport> {
        let blocks = self.prepare_msi_fan_baseline(baseline, fan_count)?;
        let boost = fan::read_cooler_boost(&mut self.bus)?.raw & !0x80;
        self.bus.read_block(regs::Method::GetAp, 1, 3)?;
        self.write_msi_fan_curves(baseline, blocks, boost, false, None)
    }

    fn write_msi_fan_curves(
        &mut self,
        baseline: &scenario::SavedFanBaseline,
        blocks: Vec<(u8, [u8; 8])>,
        boost: u8,
        advanced: bool,
        preview_silent: Option<bool>,
    ) -> Result<WriteReport> {
        let fan_count = blocks.len();
        let channels = &baseline.curves[..fan_count];
        let (_, actions, _) = self.gated(|bus| {
            // MSI's Auto restores the captured duties and then clears custom mode.
            // Keep the live mode intact during the block writes.
            if !advanced {
                bus.write_ec(regs::ec::COOLER_BOOST, boost)?;
            }
            for (index, block) in blocks {
                bus.call(regs::Method::SetFan, index, &block)?;
            }
            let mut curve_mode = bus.read_block(regs::Method::GetAp, 1, 3)?[0];
            if let Some(silent) = preview_silent {
                curve_mode = scenario::with_silent_flag(curve_mode, silent);
            }
            bus.write_ec(regs::ec::FAN_CURVE_ENABLE, (curve_mode & !0x80) | (u8::from(advanced) << 7))?;
            if advanced {
                let live_boost = bus.read_block(regs::Method::GetThermal, 3, 7)?[0];
                bus.write_ec(regs::ec::COOLER_BOOST, fan::cooler_boost_byte(live_boost, false))?;
            }
            Ok(())
        })?;
        let verified = self.mode.is_apply().then(|| {
            let mut matches = !fan::read_cooler_boost(&mut self.bus)?.enabled
                && fan::custom_curve_active(&mut self.bus)? == advanced;
            for (slot, points) in channels.iter().enumerate() {
                matches &= fan::read_fan(&mut self.bus, slot as u8 + 1)?.points() == *points;
            }
            Ok::<_, Error>(matches)
        }).transpose().map_err(|error| Error::Other(format!("MSI fan settings were sent, but read-back failed: {error}")))?;
        let cooling = if advanced { "saved user curves and Advanced" } else { "saved baseline and Auto" };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail: if self.mode.is_apply() {
                format!("requested MSI {cooling} for {fan_count} fan(s)")
            } else {
                format!("would request MSI {cooling} for {fan_count} fan(s)")
            },
        })
    }

    fn prepare_msi_fan_baseline(
        &mut self,
        baseline: &scenario::SavedFanBaseline,
        fan_count: u8,
    ) -> Result<Vec<(u8, [u8; 8])>> {
        if self.abi() < Abi::V2 || !(1..=2).contains(&fan_count) {
            return Err(Error::Unsupported("MSI baseline restore requires modern WMI and a known one- or two-fan model"));
        }
        if telemetry::read_ec_string(&mut self.bus)? != baseline.ec_version {
            return Err(Error::Unsupported("the saved MSI fan baseline does not match the live EC revision"));
        }
        baseline.curves[..usize::from(fan_count)].iter().enumerate().map(|(slot, points)| {
            if points.iter().all(|&duty| duty == 0) {
                return Err(Error::Unsupported("the saved MSI fan baseline has an all-zero curve for a fitted fan"));
            }
            let current = fan::read_fan(&mut self.bus, slot as u8 + 1)?;
            Ok((current.index, current.with_points(points)))
        }).collect()
    }

    pub fn set_charge_limit(&mut self, percent: u8, enabled: bool) -> Result<WriteReport> {
        self.set_charge_ceiling(percent, Some(enabled))
    }

    pub fn set_charge_preset(&mut self, preset: battery::ChargePreset) -> Result<WriteReport> {
        let mut report = self.set_charge_ceiling(preset.percent(), None)?;
        report.detail = format!("{}: {}", preset.label(), report.detail);
        Ok(report)
    }

    fn set_charge_ceiling(&mut self, percent: u8, enabled: Option<bool>) -> Result<WriteReport> {
        let (value, actions, suppressed) = self.gated(|g| battery::write_ceiling(g, percent, enabled))?;
        let target = battery::ChargeLimit::parse(value);
        let verified = if self.mode.is_apply() {
            Some(battery::verify(&mut self.bus, target.percent, target.enabled).is_ok())
        } else {
            None
        };
        let detail = match verified {
            Some(true) => format!(
                "charge ceiling {percent}% {} verified (EC 0xD7 = 0x{value:02X})",
                if target.enabled { "enabled" } else { "disabled" }
            ),
            Some(false) => "wrote EC 0xD7 but read-back mismatched".to_string(),
            None => format!(
                "would write EC 0xD7 = 0x{value:02X} ({}% {}) ({} suppressed)",
                percent,
                if target.enabled { "enabled" } else { "disabled" },
                suppressed
            ),
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    pub fn set_backlight(&mut self, level: u8, enabled: bool) -> Result<WriteReport> {
        let (value, actions, suppressed) = self.gated(|g| keyboard::write(g, level, enabled))?;
        let verified = if self.mode.is_apply() {
            Some(keyboard::verify(&mut self.bus, level, enabled).is_ok())
        } else {
            None
        };
        let detail = match verified {
            Some(true) => format!("backlight level {level} verified (EC 0xD3 = 0x{value:02X})"),
            Some(false) => "wrote EC 0xD3 but read-back mismatched".to_string(),
            None => format!(
                "would write EC 0xD3 = 0x{value:02X} (level {level}) ({} suppressed)",
                suppressed
            ),
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    /// Read the GPU / display-path state (no writes).
    pub fn gpu_state(&mut self) -> Result<gpu::GpuState> {
        gpu::read(&mut self.bus)
    }

    /// State of MSI's firmware camera switch; `None` when the firmware does not offer it.
    pub fn webcam_state(&mut self) -> Result<Option<bool>> {
        Ok(read_webcam_byte(&mut self.bus)?.map(|value| value & 2 != 0))
    }

    pub fn taillight_state(&mut self) -> Result<Option<bool>> {
        let (_, board) = capability::read_firmware_identity();
        taillight::read(&mut self.bus, &board, &capability::read_product_name())
    }

    pub fn set_taillight(&mut self, enabled: bool) -> Result<WriteReport> {
        let (_, board) = capability::read_firmware_identity();
        self.set_taillight_for(&board, &capability::read_product_name(), enabled)
    }

    fn set_taillight_for(&mut self, board: &str, product: &str, enabled: bool) -> Result<WriteReport> {
        let (_, actions, _) = self.gated(|bus| taillight::write(bus, board, product, enabled))?;
        let applying = self.mode.is_apply();
        let verified = applying.then(|| {
            taillight::read(&mut self.bus, board, product).map(|state| state == Some(enabled))
        }).transpose().map_err(|error| Error::Other(format!("Taillight write was sent, but read-back failed: {error}")))?;
        Ok(WriteReport {
            applied: applying,
            actions,
            verified,
            detail: format!("MSI taillight {}", state(enabled)),
        })
    }

    pub fn set_webcam(&mut self, enabled: bool) -> Result<WriteReport> {
        let (_, actions, _) = self.gated(|bus| {
            let current = read_webcam_byte(bus)?.ok_or(Error::Unsupported("MSI webcam switch"))?;
            let next = (current & !2) | (u8::from(enabled) << 1);
            bus.write_ec(regs::ec::WEBCAM, next)
        })?;
        let verified = self.mode.is_apply()
            .then(|| self.webcam_state().map(|value| value == Some(enabled)))
            .transpose()?;
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail: format!("MSI webcam switch {}", state(enabled)),
        })
    }

    /// Legacy "switch to the discrete GPU" request (`EC 0xD1`).
    ///
    /// The vendor pairs this with an S5 shutdown so the firmware can re-train the
    /// display path; the caller is responsible for the restart.
    pub fn request_discrete_gpu(&mut self) -> Result<WriteReport> {
        let (value, actions, suppressed) = self.gated(|g| gpu::request_discrete(g))?;
        let verified = if self.mode.is_apply() {
            Some(self.bus.read_ec(regs::ec::SETTINGS_BLOCK_2)? == value)
        } else {
            None
        };
        let detail = match verified {
            Some(true) => format!(
                "discrete-GPU request written (EC 0xD1 = 0x{value:02X}) — a restart is required"
            ),
            Some(false) => "wrote EC 0xD1 but the request bit did not stick".to_string(),
            None => format!(
                "would write EC 0xD1 = 0x{value:02X} (discrete-GPU request) ({} suppressed)",
                suppressed
            ),
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    pub fn set_dynamic_boost(&mut self, watts: u8) -> Result<WriteReport> {
        let (value, actions, suppressed) = self.gated(|g| power::set_dynamic_boost(g, watts))?;
        let verified = self.mode.is_apply().then(|| self.bus.read_ec(regs::ec::DYNAMIC_BOOST).map(|actual| actual == value)).transpose()?;
        let detail = if self.mode.is_apply() {
            format!("dynamic boost {watts} W enabled (EC 0x60 = 0x{value:02X})")
        } else {
            format!(
                "would write EC 0x60 = 0x{value:02X} ({watts} W) ({} suppressed)",
                suppressed
            )
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }

    pub fn set_thermal_target(&mut self, celsius: u8) -> Result<WriteReport> {
        let (value, actions, suppressed) = self.gated(|g| power::set_thermal_target(g, celsius))?;
        let verified = self.mode.is_apply().then(|| self.bus.read_ec(regs::ec::THERMAL_TARGET).map(|actual| actual == value)).transpose()?;
        let detail = if self.mode.is_apply() {
            format!("thermal target {celsius} °C (EC 0x61 = 0x{value:02X})")
        } else {
            format!(
                "would write EC 0x61 = 0x{value:02X} ({celsius} °C) ({} suppressed)",
                suppressed
            )
        };
        Ok(WriteReport {
            applied: self.mode.is_apply(),
            actions,
            verified,
            detail,
        })
    }
}

// C_GeneralSettings.SupportedWebCam / EnableWebCam: Get_Device(1) byte 1
// carries the capability; byte 0 is the value mirrored to EC 0x2E.
fn read_webcam_byte(bus: &mut impl EcBus) -> Result<Option<u8>> {
    if bus.abi() < Abi::V2 {
        return Ok(None);
    }
    let device = bus.read_block(regs::Method::GetDevice, 1, 6)?;
    Ok((device[1] & 2 != 0).then_some(device[0]))
}

fn state(on: bool) -> &'static str {
    if on {
        "enabled"
    } else {
        "disabled"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taillight_write_respects_dry_run_and_verifies_the_device_mirror() {
        let mut bus = transport::MockBus::new(Abi::V3);
        bus.blocks.insert((regs::Method::GetDevice as u8, 1), vec![0, 0, 0xA8, 0, 0, 0]);
        let mut hardware = Hardware::new(bus, Mode::DryRun);
        let preview = hardware.set_taillight_for("MS-15F3", "Test gaming SKU", true).unwrap();
        assert_eq!(preview.verified, None);
        assert!(hardware.bus_mut().ec_writes().is_empty());

        hardware.set_mode(Mode::Apply);
        let report = hardware.set_taillight_for("MS-15F3", "Test gaming SKU", true).unwrap();
        assert_eq!(report.verified, Some(true));
        assert_eq!(hardware.bus_mut().ec_writes(), [(regs::ec::DEVICE_BACKLIGHT, 0xB8)]);
    }
}
