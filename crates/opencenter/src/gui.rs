//! OpenCenter window — the primary interface.
//!
//! Design: **GUI first**. Every control the hardware exposes is reachable here, laid
//! out in pages so nothing is hidden behind a CLI flag. The window is a thin view over
//! [`msi_hw::Hardware`]; reads are always live, writes stay disabled until
//! "Allow writes" is ticked (and that choice is never persisted).
//!
//! Nothing here talks to the network. The only Win32 surface is the tray icon.

use eframe::egui::{self, Color32, RichText};
use msi_hw::gate::Mode;
use msi_hw::{
    battery, capability, cpu, fan, profile, regs, EcBus, Error, Hardware, WriteReport,
};

use crate::backend::{self, Kind};
use crate::elevation;
use crate::history::{History, Sample};
use crate::plot::{plot, temp_colour, Series};
use crate::settings::Settings;

/// Seconds of history kept (capacity at the default 1 Hz poll rate).
const HISTORY_SECS: usize = 180;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Monitor,
    Cooling,
    Power,
    Battery,
    Input,
    Gpu,
    Settings,
}

impl Tab {
    const ALL: [Tab; 7] = [
        Tab::Monitor,
        Tab::Power,
        Tab::Cooling,
        Tab::Battery,
        Tab::Input,
        Tab::Gpu,
        Tab::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Tab::Monitor => "Overview",
            Tab::Cooling => "Cooling",
            Tab::Power => "User Scenario",
            Tab::Battery => "Battery",
            Tab::Input => "General Settings",
            Tab::Gpu => "GPU",
            Tab::Settings => "Settings",
        }
    }
}

pub fn run() -> Result<(), String> {
    let settings = Settings::load();
    let minimized = std::env::args().any(|a| a == "--minimized") || settings.start_minimized;
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/open-dial.png"))
        .map_err(|error| format!("Could not decode the OpenCenter window icon: {error}"))?;

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            supported_backends: eframe::wgpu::Backends::DX12,
            // Hardware adapters first; the Windows software adapter is eligible too.
            power_preference: eframe::wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        },
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([settings.window_size.0, settings.window_size.1])
            .with_min_inner_size([640.0, 520.0])
            .with_title("OpenCenter")
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "OpenCenter",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, settings, minimized)))),
    )
    .map_err(|e| format!("Direct3D 12 window startup failed: {e}"))
}

struct App {
    hw: Hardware<Box<dyn EcBus>>,
    kind: Kind,
    attempts: Vec<String>,
    open_error: Option<String>,
    elevation: elevation::ElevationState,
    settings: Settings,
    tab: Tab,

    allow_writes: bool,
    status: Option<msi_hw::telemetry::Snapshot>,
    error: Option<String>,
    sample_error: Option<String>,
    message: String,
    last_message_at: f64,
    frame_time: f64,
    hide_on_start: Option<std::sync::mpsc::Receiver<bool>>,

    history: History,
    started: f64,
    last_sample: f64,
    cpu_prev: Option<cpu::SysTimes>,
    fan_check: msi_hw::Result<Option<msi_hw::fan_check::FanCheck>>,

    // editable mirrors of the live values
    pl1: u16,
    pl2: u16,
    boost: u8,
    thermal: u8,
    charge_pct: u8,
    charge_on: bool,
    battery_details: Option<msi_hw::Result<Vec<battery::PackReadings>>>,
    battery_query: Option<std::sync::mpsc::Receiver<msi_hw::Result<Vec<battery::PackReadings>>>>,
    kbd_level: u8,
    kbd_on: bool,
    webcam: msi_hw::Result<Option<bool>>,
    taillight: msi_hw::Result<Option<bool>>,
    fan_index: u8,
    curve: [u8; regs::limits::FAN_CURVE_POINTS],

    model: capability::Model,
    /// Fan slots that actually answered a tachometer read this session.
    measured_fans: Option<u8>,
    autostart: Option<bool>,
    confirm_gpu: bool,
    nvidia_details: Option<msi_hw::Result<Vec<msi_hw::nvidia::Reading>>>,
    nvidia_query: Option<std::sync::mpsc::Receiver<msi_hw::Result<Vec<msi_hw::nvidia::Reading>>>>,
    show_probe: bool,
    probe_text: String,
    repair_result: Option<std::sync::mpsc::Receiver<Vec<msi_hw::prereq::RepairOutcome>>>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, settings: Settings, minimized: bool) -> App {
        if let Some(render_state) = &cc.wgpu_render_state {
            let adapter = render_state.adapter.get_info();
            crate::diaglog::log(format!("graphics: {:?} / {:?} / {}", adapter.backend, adapter.device_type, adapter.name));
        }
        crate::diaglog::log(format!(
            "start {} pid={} args={:?}",
            env!("CARGO_PKG_VERSION"),
            std::process::id(),
            std::env::args().skip(1).collect::<Vec<_>>()
        ));
        let tray_ready = tray::spawn(cc.egui_ctx.clone());

        // Slightly larger default font in a hardware panel is easier to read at a glance.
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.visuals.selection.bg_fill = Color32::from_rgb(108, 38, 48);
        style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(255, 140, 153));
        cc.egui_ctx.set_style(style);

        let table = settings_path_side_file("Fan.txt")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| fan::FanTable::parse(&t))
            .unwrap_or_default();
        let model = capability::detect(&table, &[]);

        let open = backend::open();
        let fan_index = settings.last_fan_index.clamp(1, 2);
        let mut app = App {
            hw: open.hardware,
            kind: open.kind,
            attempts: open.attempts,
            open_error: open.error,
            elevation: elevation::elevation_state(),
            tab: Tab::Monitor,
            allow_writes: false,
            status: None,
            error: None,
            sample_error: None,
            message: String::new(),
            last_message_at: -100.0,
            frame_time: 0.0,
            hide_on_start: minimized.then_some(tray_ready),
            history: History::new(HISTORY_SECS),
            started: 0.0,
            last_sample: -10.0,
            cpu_prev: None,
            fan_check: Ok(None),
            pl1: 45,
            pl2: 60,
            boost: 25,
            thermal: 87,
            charge_pct: 80,
            charge_on: true,
            battery_details: None,
            battery_query: None,
            kbd_level: 100,
            kbd_on: true,
            webcam: Ok(None),
            taillight: Ok(None),
            fan_index,
            curve: [30, 40, 50, 60, 80, 95],
            model,
            measured_fans: None,
            autostart: None,
            confirm_gpu: false,
            nvidia_details: None,
            nvidia_query: None,
            show_probe: false,
            probe_text: String::new(),
            repair_result: None,
            settings,
        };
        crate::diaglog::log(format!(
            "elevated={} transport={}",
            app.elevation.elevated,
            app.kind.label()
        ));
        app.refresh(0.0);
        app.autostart = app.read_autostart();
        app
    }

    /// Fan count for *display*.
    ///
    /// Honor the explicit override, then the model table, then live tach signals.
    fn fan_count(&self) -> Option<u8> {
        self.settings
            .fan_count_override
            .or(self.model.fan_count)
            .or(self.measured_fans.filter(|n| *n > 0))
            .map(|n| n.clamp(1, 4))
    }

    fn read_autostart(&self) -> Option<bool> {
        crate::task::is_enabled().inspect_err(|e| crate::diaglog::log(format!("Task Scheduler: {e}"))).ok()
    }

    fn fan_count_label(&self) -> String {
        match self.fan_count() {
            Some(n) if self.settings.fan_count_override.is_some() => format!("{n} (override)"),
            Some(n) if self.model.fan_count.is_some() => format!("{n} (model table)"),
            Some(n) => format!("{n} tach signal(s)"),
            None => "unknown".into(),
        }
    }

    fn set_autostart(&mut self, want: bool) {
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(format!("cannot locate this executable: {e}"));
                return;
            }
        };
        let r = if want {
            crate::task::enable(&exe)
        } else {
            crate::task::disable()
        };
        match r {
            Ok(()) => {
                self.autostart = Some(want);
                self.notify(if want {
                    "OpenCenter will start with Windows, elevated, minimised to the tray"
                } else {
                    "OpenCenter will no longer start with Windows"
                });
            }
            Err(e) => {
                self.error = Some(format!("scheduled task: {e}"));
                self.autostart = self.read_autostart();
            }
        }
    }

    fn mode(&mut self) -> Mode {
        let m = if self.allow_writes {
            Mode::Apply
        } else {
            Mode::DryRun
        };
        self.hw.set_mode(m);
        m
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.message = text.into();
        self.last_message_at = self.frame_time;
    }

    fn refresh(&mut self, now: f64) {
        if self.tab == Tab::Cooling {
            self.fan_check = msi_hw::fan_check::read(self.hw.bus_mut());
        }
        if self.tab == Tab::Input {
            self.webcam = self.hw.webcam_state();
            self.taillight = self.hw.taillight_state();
        }
        // Windows provides CPU load even when the laptop has no MSI WMI interface.
        let load = cpu::sample().and_then(|current| {
            self.cpu_prev.replace(current).map(|previous| cpu::SysTimes::load_percent(previous, current))
        });
        let hint = self
            .settings
            .fan_count_override
            .or(self.model.fan_count)
            .unwrap_or(4);
        match self.hw.snapshot_for(hint) {
            Ok(s) => {
                if s.fan_presence.count > 0 {
                    self.measured_fans = Some(s.fan_presence.count);
                }
                if self.status.is_none() || self.tab != Tab::Power {
                    self.pl1 = s.power.pl1.into();
                    self.pl2 = s.power.pl2.into();
                    self.boost = s.power.dynamic_boost_watts();
                    self.thermal = s.power.thermal_target;
                }
                if self.status.is_none() || self.tab != Tab::Battery {
                    self.charge_pct = s.charge.percent.clamp(50, 100);
                    self.charge_on = s.charge.enabled;
                }
                if self.status.is_none() || self.tab != Tab::Input {
                    self.kbd_level = s.keyboard.level;
                    self.kbd_on = s.keyboard.enabled;
                }
                if self.status.is_none() || self.tab != Tab::Cooling {
                    if let Some(f) = s.fans.iter().find(|f| f.index == self.fan_index) {
                        self.curve = f.points();
                    }
                }

                if now > 0.0 {
                    self.history.push(Sample {
                        t: now,
                        cpu_c: s.temps.cpu_c,
                        gpu_c: s.temps.gpu_c,
                        fans: s.fan_rpm.clone(),
                        cpu_load: load,
                    });
                }
                tray::set_tooltip(&tray_text(&s));
                self.status = Some(s);
                self.sample_error = None;
            }
            Err(e) => {
                if now > 0.0 {
                    self.history.push(Sample { t: now, cpu_c: None, gpu_c: None, fans: Vec::new(), cpu_load: load });
                }
                self.sample_error = Some(e.to_string());
                self.allow_writes = false;
                self.confirm_gpu = false;
                self.hw.set_mode(Mode::DryRun);
                tray::set_tooltip("OpenCenter — telemetry unavailable");
            }
        }
    }

    fn reconnect(&mut self, now: f64) {
        let opened = backend::open();
        self.hw = opened.hardware;
        self.kind = opened.kind;
        self.attempts = opened.attempts;
        self.open_error = opened.error;
        self.allow_writes = false;
        self.confirm_gpu = false;
        self.status = None;
        self.measured_fans = None;
        self.refresh(now);
    }

    fn has_reading(&self, name: &str) -> bool {
        self.status.as_ref().is_some_and(|snapshot| snapshot.has_reading(name))
    }

    fn report(&mut self, r: Result<WriteReport, Error>) {
        match r {
            Ok(rep) => {
                crate::diaglog::log(format!(
                    "write applied={} verified={:?} {}",
                    rep.applied, rep.verified, rep.detail
                ));
                let text = format!(
                    "{}: {}{}",
                    if rep.applied { "applied" } else { "dry-run" },
                    rep.detail,
                    match rep.verified {
                        Some(true) => "  ✔ verified",
                        Some(false) => "  ✖ verify MISMATCH",
                        None => "",
                    }
                );
                self.notify(text);
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Build the diagnostic report: what transports were tried, the exact errors, and
    /// the live `root\WMI` inventory. This is what makes a failure actionable instead
    /// of a dead end.
    fn show_diagnostics(&mut self) {
        let mut text = String::new();
        text.push_str(&format!("OpenCenter {}\n", env!("CARGO_PKG_VERSION")));
        text.push_str(&format!("transport : {}\n", self.kind.label()));
        text.push_str(&format!(
            "elevated  : {}{}\n",
            self.elevation.elevated,
            if self.elevation.elevated { "" } else { " (ACPI WMI calls will fail)" }
        ));
        text.push_str(&format!("model     : {}\n", self.model.product_name));
        let (bios_version, board) = capability::read_firmware_identity();
        if !bios_version.is_empty() {
            text.push_str(&format!("BIOS      : {bios_version}\n"));
        }
        if !board.is_empty() {
            text.push_str(&format!("baseboard : {board}\n"));
        }
        text.push_str(&format!(
            "fans      : {}\n\n",
            self.fan_count_label(),
        ));

        text.push_str(&msi_hw::prereq::render_text(&msi_hw::prereq::check()));
        text.push_str("This checks Windows prerequisites. The inventory below checks MSI hardware support.\n");
        match msi_hw::schema::status() {
            Ok(status) => text.push_str(&format!("MSI schema: {status}\n")),
            Err(error) => text.push_str(&format!("MSI schema: {error}\n")),
        }
        text.push_str("\nconnection attempts\n-------------------\n");
        for a in &self.attempts {
            text.push_str(&format!("- {a}\n"));
        }
        if let Some(e) = &self.open_error {
            text.push_str(&format!("\nresult: {e}\n"));
        }

        if let Some(st) = &self.status {
            if !st.warnings.is_empty() {
                text.push_str("\nunavailable features\n-------------------\n");
                for w in &st.warnings {
                    text.push_str(&format!("- {w}\n"));
                }
            }
        }

        text.push_str("\n");
        text.push_str(&msi_hw::diag::render_text(&msi_hw::diag::inventory()));

        text.push_str("\nrecent events\n------------\n");
        for line in crate::diaglog::tail(200) {
            text.push_str(&line);
            text.push('\n');
        }

        self.probe_text = text;
        self.show_probe = true;
    }

    fn save_settings(&mut self, ctx: &egui::Context) {
        let size = ctx.screen_rect().size();
        if size.x >= 480.0 && size.y >= 400.0 {
            self.settings.window_size = (size.x, size.y);
        }
        let _ = self.settings.save();
    }
}

/// Text used for the tray tooltip.
fn tray_text(s: &msi_hw::telemetry::Snapshot) -> String {
    let t = |v: Option<u8>| v.map(|c| format!("{c}°C")).unwrap_or_else(|| "--".into());
    let f = |v: Option<u32>| v.map(|r| format!("{r}")).unwrap_or_else(|| "--".into());
    format!(
        "OpenCenter — CPU {} GPU {} — fans {} / {} RPM",
        t(s.temps.cpu_c),
        t(s.temps.gpu_c),
        f(s.fan_rpm.first().copied().flatten()),
        f(s.fan_rpm.get(1).copied().flatten())
    )
}

fn settings_path_side_file(name: &str) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let direct = dir.join(name);
    if direct.exists() {
        return Some(direct);
    }
    let data = dir.join("data").join(name);
    if data.exists() {
        return Some(data);
    }
    None
}

// ---------------------------------------------------------------------------
// small widgets
// ---------------------------------------------------------------------------

fn card(ui: &mut egui::Ui, title: &str, value: String, colour: Color32) {
    egui::Frame::none()
        .fill(ui.visuals().faint_bg_color)
        .rounding(6.0)
        .inner_margin(egui::Margin::same(10.0))
        .show(ui, |ui| {
            ui.set_min_width(96.0);
            ui.vertical(|ui| {
                ui.small(title);
                ui.label(RichText::new(value).size(22.0).strong().color(colour));
            });
        });
}

/// A row of "label — value" with consistent alignment.
fn format_reading(value: Option<u32>, unit: &str) -> String {
    value.map_or_else(|| "unavailable".into(), |value| format!("{value} {unit}"))
}

fn kv(ui: &mut egui::Ui, key: &str, value: impl Into<String>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).weak());
        ui.label(value.into());
    });
}

fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong());
    egui::Frame::none()
        .fill(ui.visuals().faint_bg_color)
        .rounding(6.0)
        .inner_margin(egui::Margin::same(10.0))
        .show(ui, body);
    ui.add_space(4.0);
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = ctx.input(|i| i.time);
        self.frame_time = now;
        if ctx.frame_nr() > 0 {
            if let Some(ready) = &self.hide_on_start {
                match ready.try_recv() {
                    Ok(added) => {
                        self.hide_on_start = None;
                        if added {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => self.hide_on_start = None,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }
        }
        if self.started == 0.0 {
            self.started = now;
        }
        let elapsed = now - self.started;
        if let Some(result) = &self.repair_result {
            match result.try_recv() {
                Ok(outcomes) => {
                    self.repair_result = None;
                    self.reconnect(elapsed);
                    let details = outcomes.into_iter().map(|outcome| {
                        crate::diaglog::log(format!("repair {}: {}", outcome.id, outcome.detail));
                        outcome.detail
                    }).collect::<Vec<_>>().join("\n");
                    let transport = self.kind.label();
                    self.notify(if details.is_empty() { transport } else { format!("{details}\n{transport}") });
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.repair_result = None;
                    self.error = Some("WMI repair worker exited unexpectedly".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let period = self.settings.poll_secs.clamp(1, 10) as f64;
        if now - self.last_sample >= period {
            self.last_sample = now;
            self.refresh(elapsed);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            (self.last_sample + period - now).max(0.001),
        ));
        // Fade transient messages after ~12 s.
        if !self.message.is_empty() && now - self.last_message_at > 12.0 {
            self.message.clear();
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("OpenCenter").size(20.0).strong());
                ui.separator();
                ui.label(RichText::new(self.tab.label()).color(ui.visuals().weak_text_color()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            self.kind.is_hardware() && self.elevation.elevated && self.sample_error.is_none(),
                            egui::Checkbox::new(&mut self.allow_writes, "Allow writes"),
                        )
                        .on_hover_text(
                            "Off = every change is only printed as the EC write it would \
                             perform. On = the write is sent and read back for verification.",
                        )
                        .changed()
                    {
                        let _ = self.mode();
                    }
                });
            });
            ui.add_space(2.0);
        });

        if !self.elevation.elevated || self.open_error.is_some() {
            egui::TopBottomPanel::top("banner").show(ctx, |ui| {
                ui.add_space(4.0);
                if !self.elevation.elevated {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("⚠ not running as administrator").color(
                                Color32::from_rgb(230, 180, 80),
                            ),
                        );
                        ui.label(self.elevation.note);
                        ui.label("Close this window and launch OpenCenter as administrator.");
                    });
                }
                if let Some(err) = self.open_error.clone() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("⚠ no hardware transport").color(
                                Color32::from_rgb(230, 90, 80),
                            ),
                        );
                        ui.label(err);
                        if ui.button("Show diagnostics").clicked() {
                            self.show_diagnostics();
                        }
                    });
                }
                ui.add_space(4.0);
            });
        }

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                    ui.small(self.kind.label());
                ui.separator();
                let model = if self.model.product_name.is_empty() {
                    "model: unknown".to_string()
                } else {
                    self.model.product_name.clone()
                };
                let fans = self.fan_count_label();
                ui.small(format!("{model} · {fans}"));
                ui.separator();
                let (text, colour) = if let Some(e) = &self.error {
                    (format!("error: {e}"), Color32::from_rgb(230, 90, 80))
                } else if let Some(e) = &self.sample_error {
                    (format!("telemetry unavailable or stale: {e}"), Color32::from_rgb(230, 90, 80))
                } else if !self.message.is_empty() {
                    (self.message.clone(), ui.visuals().text_color())
                } else if self.allow_writes {
                    (
                        "writes enabled — each change is verified by read-back".to_string(),
                        Color32::from_rgb(230, 180, 80),
                    )
                } else {
                    (
                        "read-only — changes are simulated only".to_string(),
                        ui.visuals().weak_text_color(),
                    )
                };
                ui.small(RichText::new(text).color(colour));
            });
        });

        egui::SidePanel::left("navigation").exact_width(144.0).resizable(false).show(ctx, |ui| {
            ui.add_space(8.0);
            ui.small("HARDWARE CONTROL");
            ui.add_space(6.0);
            for tab in Tab::ALL {
                let selected = self.tab == tab;
                let button = egui::Button::new(tab.label()).selected(selected).frame(selected);
                if ui.add_sized([ui.available_width(), 32.0], button).clicked() {
                    if !selected && tab == Tab::Input {
                        self.webcam = self.hw.webcam_state();
                        self.taillight = self.hw.taillight_state();
                    }
                    if !selected && tab == Tab::Cooling {
                        self.fan_check = msi_hw::fan_check::read(self.hw.bus_mut());
                    }
                    self.tab = tab;
                }
            }
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            match self.tab {
                Tab::Monitor => self.tab_monitor(ui),
                Tab::Settings => self.tab_settings(ui),
                Tab::Power => self.tab_power(ui),
                Tab::Battery => self.tab_battery(ui),
                tab => {
                    ui.add_enabled_ui(self.kind.is_hardware() && self.sample_error.is_none(), |ui| {
                        match tab {
                            Tab::Cooling => self.tab_cooling(ui),
                            Tab::Input => self.tab_input(ui),
                            Tab::Gpu => self.tab_gpu(ui),
                            _ => unreachable!(),
                        }
                    });
                }
            }
        });

        if self.confirm_gpu {
            let mut open = true;
            egui::Window::new("Switch the display path?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label(
                        "This writes EC 0xD1 and asks the firmware to use the discrete GPU.",
                    );
                    ui.label(
                        "The machine needs a restart to re-train the display path. If the \
                         panel stays dark, a full power cycle restores it.",
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            self.confirm_gpu = false;
                        }
                        if ui
                            .button(RichText::new("Write EC 0xD1").color(Color32::from_rgb(230, 120, 90)))
                            .clicked()
                        {
                            self.confirm_gpu = false;
                            let r = self.hw.request_discrete_gpu();
                            self.report(r);
                        }
                    });
                });
            if !open {
                self.confirm_gpu = false;
            }
        }

        if self.show_probe {
            let mut open = true;
            egui::Window::new("Diagnostics (read-only)")
                .open(&mut open)
                .default_size([560.0, 420.0])
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.probe_text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
                    if ui.button("Copy to clipboard").clicked() {
                        ui.output_mut(|o| o.copied_text = self.probe_text.clone());
                    }
                    if ui.button("Save diagnostics file…").clicked() {
                        match crate::diaglog::export(&self.probe_text) {
                            Ok(path) => {
                                self.notify(format!("diagnostics written to {}", path.display()));
                            }
                            Err(e) => self.error = Some(format!("export failed: {e}")),
                        }
                    }
                });
            if !open {
                self.show_probe = false;
            }
        }

        // Persist a few times a minute and whenever the window closes.
        if (now as i64) % 15 == 0 {
            self.save_settings(ctx);
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.save_settings(ctx);
            if tray::available() && !tray::is_exit_requested() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// tabs
// ---------------------------------------------------------------------------

impl App {
    fn tab_monitor(&mut self, ui: &mut egui::Ui) {
        let (cpu_c, gpu_c, prof) = match &self.status {
            Some(s) => (
                s.temps.cpu_c,
                s.temps.gpu_c,
                s.shift.profile.filter(|_| s.has_reading("profile")).map(|p| p.name().to_string()),
            ),
            None => (None, None, None),
        };
        let load = self.history.latest().and_then(|sample| sample.cpu_load);
        let fans: Vec<Option<u32>> = self
            .status
            .as_ref()
            .map(|s| s.fan_rpm.clone())
            .unwrap_or_default();

        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                card(
                    ui,
                    "CPU",
                    cpu_c.map(|c| format!("{c} °C")).unwrap_or_else(|| "--".into()),
                    temp_colour(cpu_c),
                );
                card(
                    ui,
                    "GPU",
                    gpu_c.map(|c| format!("{c} °C")).unwrap_or_else(|| "--".into()),
                    temp_colour(gpu_c),
                );
                card(
                    ui,
                    if self.fan_count() == Some(1) { "System fan" } else { "CPU fan" },
                    fans.first()
                        .copied()
                        .flatten()
                        .map(|r| format!("{r} RPM"))
                        .unwrap_or_else(|| "--".into()),
                    Color32::from_rgb(120, 170, 230),
                );
                if self.fan_count() != Some(1) {
                    card(
                        ui,
                        "GPU fan",
                        fans.get(1)
                            .copied()
                            .flatten()
                            .map(|r| format!("{r} RPM"))
                            .unwrap_or_else(|| "--".into()),
                        Color32::from_rgb(120, 170, 230),
                    );
                }
                card(
                    ui,
                    "CPU load",
                    load.map(|l| format!("{l} %")).unwrap_or_else(|| "--".into()),
                    Color32::from_rgb(180, 160, 220),
                );
                card(
                    ui,
                    "Profile",
                    prof.unwrap_or_else(|| "--".into()),
                    ui.visuals().text_color(),
                );
            });

            if let Some(st) = &self.status {
                if !st.warnings.is_empty() {
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new(format!(
                        "{} feature(s) unavailable on this transport",
                        st.warnings.len()
                    ))
                    .default_open(true)
                    .show(ui, |ui| {
                        for w in &st.warnings {
                            ui.small(RichText::new(w).color(Color32::from_rgb(200, 170, 90)));
                        }
                    });
                }
            }

            ui.add_space(8.0);
            let t_max = self.history.latest().map(|s| s.t as f32).unwrap_or(1.0);
            let t_min = (t_max - HISTORY_SECS as f32).max(0.0);

            ui.label(RichText::new("Temperature").strong());
            let mut series = Vec::new();
            if !self.history.is_empty() && self.status.is_some() && self.sample_error.is_none() {
                series.push(Series {
                    label: "CPU",
                    colour: Color32::from_rgb(230, 120, 90),
                    points: self.history.series(|s| s.cpu_c.map(|v| v as f32)),
                });
                series.push(Series {
                    label: "GPU",
                    colour: Color32::from_rgb(100, 180, 230),
                    points: self.history.series(|s| s.gpu_c.map(|v| v as f32)),
                });
            }
            let y_max = (self.history.max_temp() + 10.0).max(100.0);
            plot(ui, 140.0, &series, 20.0, y_max, t_min, t_max, "°");

            ui.add_space(6.0);
            ui.label(RichText::new("Fan speed").strong());
            let mut fseries = Vec::new();
            if !self.history.is_empty() && self.status.is_some() && self.sample_error.is_none() {
                let names = ["CPU", "GPU", "fan 3", "fan 4"];
                let colours = [
                    Color32::from_rgb(230, 190, 90),
                    Color32::from_rgb(120, 200, 160),
                    Color32::from_rgb(180, 160, 220),
                    Color32::from_rgb(200, 140, 200),
                ];
                for i in 0..4usize {
                    let pts = self.history.series(move |s| s.fan(i).map(|r| r as f32));
                    if pts.is_empty() {
                        continue;
                    }
                    fseries.push(Series {
                        label: names[i],
                        colour: colours[i],
                        points: pts,
                    });
                }
            }
            let rpm_max = (self.history.max_rpm() * 1.15).max(1000.0);
            plot(ui, 120.0, &fseries, 0.0, rpm_max, t_min, t_max, "");

            ui.add_space(8.0);
            let mut open = self.settings.show_details;
            if ui.checkbox(&mut open, "Show raw details").changed() {
                self.settings.show_details = open;
                let _ = self.settings.save();
            }
            if open {
                if let Some(s) = self.status.clone() {
                    egui::CollapsingHeader::new("ACPI / EC detail")
                        .default_open(true)
                        .show(ui, |ui| {
                            kv(ui, "EC firmware", if s.ec_firmware.is_empty() { "-" } else { &s.ec_firmware });
                            if s.has_reading("profile") {
                                kv(ui, "profile byte", format!("0x{:02X}", s.shift.raw));
                            }
                            if s.has_reading("power limits") {
                                kv(ui, "PL1 / PL2", format!("{} W / {} W", s.power.pl1, s.power.pl2));
                                kv(
                                    ui,
                                    "dynamic boost",
                                    format!(
                                        "{} W ({})",
                                        s.power.dynamic_boost_watts(),
                                        if s.power.dynamic_boost_enabled() { "on" } else { "off" }
                                    ),
                                );
                                kv(ui, "thermal target", format!("{} °C", s.power.thermal_target));
                            }
                            if s.has_reading("charge ceiling") {
                                kv(
                                    ui,
                                    "charge ceiling",
                                    format!(
                                        "{}% ({})",
                                        s.charge.percent,
                                        if s.charge.enabled { "enabled" } else { "disabled" }
                                    ),
                                );
                            }
                            for (name, value) in [
                                ("cooler boost", s.cooler_boost.enabled.to_string()),
                                ("custom curve", s.custom_curve.to_string()),
                                ("CPU curve temperatures", format!("{:?}", s.cpu_curve_temps)),
                                ("GPU curve temperatures", format!("{:?}", s.gpu_curve_temps)),
                            ] {
                                if s.has_reading(name) {
                                    kv(ui, name, value);
                                }
                            }
                            if let Some(os) = s.os_battery {
                                kv(
                                    ui,
                                    "battery (OS)",
                                    format!("{}% AC {} charging {}", os.percent, os.ac_online, os.charging),
                                );
                            }
                        });
                }
            }
        });
    }

    fn tab_cooling(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            let cb_on = self
                .status
                .as_ref()
                .map(|s| s.cooler_boost.enabled)
                .unwrap_or(false);
            let mut want_cb = cb_on;
            section(ui, "Cooler Boost", |ui| {
                if !self.has_reading("cooler boost") {
                    ui.label("Unavailable on this hardware connection.");
                    return;
                }
                ui.label(
                    "Forces both fans to maximum. Writes bit 7 of EC 0x98 and leaves the \
                     other bits untouched.",
                );
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut want_cb, "Enabled").changed() {
                        let r = self.hw.set_cooler_boost(want_cb);
                        self.report(r);
                    }
                    ui.small(if cb_on { "currently on" } else { "currently off" });
                });
            });

            section(ui, "Fan curve", |ui| {
                ui.label(
                    "Six duty points per fan. The matching temperature breakpoints are \
                     read-only here because the vendor writes them through a method this \
                     tool does not drive.",
                );
                ui.horizontal(|ui| {
                    for i in 1..=2u8 {
                        if ui
                            .selectable_label(self.fan_index == i, format!("fan {i}"))
                            .clicked()
                        {
                            self.fan_index = i;
                            self.settings.last_fan_index = i;
                            let _ = self.settings.save();
                            if let Some(s) = &self.status {
                                if let Some(f) = s.fans.iter().find(|f| f.index == i) {
                                    self.curve = f.points();
                                }
                            }
                        }
                    }
                    let custom = self.status.as_ref().filter(|s| s.has_reading("custom curve")).map(|s| s.custom_curve);
                    ui.separator();
                    ui.small(match custom {
                        Some(true) => "custom curve active (EC 0xD4 bit7 = 1)",
                        Some(false) => "EC curve active (EC 0xD4 bit7 = 0)",
                        None => "curve mode unavailable",
                    });
                });

                let curve_readable = self.status.as_ref().is_some_and(|s| s.fans.iter().any(|f| f.index == self.fan_index));
                let temps = self.status.as_ref().and_then(|s| {
                    if self.fan_index == 1 {
                        s.has_reading("CPU curve temperatures").then_some(s.cpu_curve_temps)
                    } else {
                        s.has_reading("GPU curve temperatures").then_some(s.gpu_curve_temps)
                    }
                });

                for i in 0..regs::limits::FAN_CURVE_POINTS {
                    ui.horizontal(|ui| {
                        ui.label(format!("point {}", i + 1));
                        ui.add(
                            egui::Slider::new(&mut self.curve[i], 0..=100).suffix(" %"),
                        );
                        if let Some(temps) = temps {
                            ui.small(format!("@ {} °C", temps[i]));
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(curve_readable && self.has_reading("custom curve"), egui::Button::new("Apply curve")).clicked() {
                        let idx = self.fan_index;
                        let curve = self.curve;
                        let r = self.hw.set_fan_curve(idx, &curve);
                        self.report(r);
                    }
                    if ui.add_enabled(self.has_reading("custom curve"), egui::Button::new("Back to EC curve")).clicked() {
                        let r = self.hw.restore_auto_curve();
                        self.report(r);
                    }
                    if ui.add_enabled(curve_readable, egui::Button::new("Reload from EC")).clicked() {
                        let idx = self.fan_index;
                        if let Some(s) = &self.status {
                            if let Some(f) = s.fans.iter().find(|f| f.index == idx) {
                                self.curve = f.points();
                            }
                        }
                        self.notify("curve reloaded from the EC");
                    }
                });
                if ui.add_enabled(
                    self.sample_error.is_none() && self.model.fan_count.is_some_and(|count| (1..=2).contains(&count))
                        && self.hw.abi() >= msi_hw::Abi::V2,
                    egui::Button::new("Restore MSI Center's saved curves"),
                ).on_hover_text("Uses the default curves captured by an existing MSI Center installation for this EC revision.").clicked() {
                    if let Some(count) = self.model.fan_count {
                        let report = msi_hw::scenario::installed_fan_baseline()
                            .and_then(|baseline| self.hw.restore_msi_fan_baseline(&baseline, count));
                        self.report(report);
                    }
                }
            });

            match &self.fan_check {
                Ok(Some(check)) => section(ui, "MSI fan dust check", |ui| {
                    if check.running {
                        ui.label("Check running…");
                    } else if check.start_requested {
                        ui.label("Start requested; no fresh result confirmed.");
                    } else {
                        ui.label("Current firmware result");
                        for (name, status) in [("CPU fan", check.cpu), ("GPU fan", check.gpu)] {
                            if let Some(status) = status {
                                kv(ui, name, status.label());
                            }
                        }
                    }
                }),
                Err(error) => { ui.small(format!("MSI fan check unavailable: {error}")); }
                Ok(None) => {}
            }
            section(ui, "Fan inventory", |ui| {
                let names = ["CPU", "GPU", "fan 3", "fan 4"];
                if let Some(s) = &self.status {
                    for (i, v) in s.fan_rpm.iter().enumerate() {
                        let present = s.fan_presence.slots[i];
                        if !present {
                            continue; // a slot with no device is not a fan
                        }
                        kv(
                            ui,
                            names.get(i).copied().unwrap_or("fan"),
                            match v {
                                Some(r) => format!("{r} RPM"),
                                None => "stopped".to_string(),
                            },
                        );
                    }
                    ui.small(format!(
                        "tachometer block 0: {:02X?} → {} slot(s) answered",
                        s.fan_presence.raw, s.fan_presence.count
                    ));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("fan count override");
                    let mut count = self.fan_count().unwrap_or(1);
                    egui::ComboBox::from_id_source("fancount")
                        .selected_text(format!("{count}"))
                        .show_ui(ui, |ui| {
                            for n in 1..=4u8 {
                                if ui.selectable_value(&mut count, n, format!("{n}")).clicked() {
                                    self.settings.fan_count_override = Some(n);
                                    let _ = self.settings.save();
                                }
                            }
                        });
                    if self.settings.fan_count_override.is_some() && ui.button("auto").clicked() {
                        self.settings.fan_count_override = None;
                        let _ = self.settings.save();
                    }
                });
                ui.small(format!(
                    "measured now: {} · model table: {}",
                    match self.measured_fans {
                        Some(n) => format!("{n}"),
                        None => "not yet".into(),
                    },
                    self.model
                        .fan_count
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "not listed".into())
                ));
            });
        });
    }

    fn tab_power(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Performance & cooling");
            ui.label("Check the active firmware profile and adjust the controls your laptop reports.");
            if !self.kind.is_hardware() || self.sample_error.is_some() {
                section(ui, "MSI firmware controls", |ui| {
                    ui.label("Shift profiles and hardware power limits require a working MSI hardware interface.");
                    if ui.button("Show hardware diagnostics").clicked() {
                        self.show_diagnostics();
                    }
                });
                self.windows_power(ui);
                return;
            }
            use msi_hw::scenario::{Preset, ScenarioPlan};
            if Preset::supported_model(&self.model.product_name) && self.hw.abi() >= msi_hw::Abi::V2 {
                section(ui, "MSI Center scenarios", |ui| {
                    ui.label("Apply values saved by MSI Center 2.0. MSI Center retains its own saved selection and resume settings.");
                    for preset in [Preset::ExtremePerformance, Preset::Balanced] {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(preset.label());
                            let preview = ui.button("Preview").clicked();
                            let apply = ui.add_enabled(self.allow_writes, egui::Button::new("Apply saved settings")).clicked();
                            if preview || apply {
                                let previous_mode = self.hw.mode();
                                self.hw.set_mode(if apply { Mode::Apply } else { Mode::DryRun });
                                let result = ScenarioPlan::installed(preset).and_then(|plan| plan.execute(&mut self.hw));
                                self.hw.set_mode(previous_mode);
                                if apply {
                                    self.refresh(self.frame_time - self.started);
                                    self.last_sample = self.frame_time;
                                }
                                self.report(result);
                            }
                        });
                    }
                });
            }
            let current = self.status.as_ref().and_then(|s| s.shift.profile);
            section(ui, "MSI firmware profile", |ui| {
                if !self.has_reading("profile") {
                    ui.label("Unavailable on this hardware connection.");
                    return;
                }
                if !self.status.as_ref().is_some_and(|s| s.shift.capable) {
                    ui.label("Firmware does not advertise Shift profiles.");
                    return;
                }
                ui.label("Changes the firmware’s Shift profile. The CPU still chooses its clock speed based on load, power, and temperature.");
                ui.horizontal_wrapped(|ui| {
                    for p in profile::Profile::ALL {
                        let label = match p {
                            profile::Profile::Comfort => "Comfort",
                            profile::Profile::Green => "Green",
                            profile::Profile::Eco => "Eco",
                            profile::Profile::User => "User",
                            profile::Profile::Sport => "Sport",
                            profile::Profile::PowerSurge => "Power Surge",
                            profile::Profile::Manual => "Manual",
                        };
                        let selected = current == Some(p);
                        if ui.selectable_label(selected, label).clicked() {
                            let r = self.hw.set_profile(p);
                            self.report(r);
                        }
                    }
                });
                if let Some(s) = &self.status {
                    ui.small(format!(
                        "raw 0x{:02X} · capable {} · active {}",
                        s.shift.raw, s.shift.capable, s.shift.active
                    ));
                }
            });

            section(ui, "Power limits", |ui| {
                if !self.has_reading("power limits") {
                    ui.label("Unavailable on this hardware connection.");
                    return;
                }
                ui.label(
                    "PL1 is lowered first, PL2 written, then PL1 raised — the same order the \
                     vendor uses so the EC never sees an impossible pair.",
                );
                ui.add(
                    egui::Slider::new(&mut self.pl1, regs::limits::POWER_MIN_W..=regs::limits::POWER_MAX_DEFAULT_W)
                        .text("PL1 (long, W)"),
                );
                ui.add(
                    egui::Slider::new(&mut self.pl2, regs::limits::POWER_MIN_W..=regs::limits::POWER_MAX_DEFAULT_W)
                        .text("PL2 (short, W)"),
                );
                ui.horizontal(|ui| {
                    if ui.button("Apply limits").clicked() {
                        let (a, b) = (self.pl1, self.pl2);
                        let r = self.hw.set_power_limits(a, b);
                        self.report(r);
                    }
                    if ui.button("Copy from EC").clicked() {
                        if let Some(s) = &self.status {
                            self.pl1 = s.power.pl1 as u16;
                            self.pl2 = s.power.pl2 as u16;
                            self.notify("limits reloaded from the EC");
                        }
                    }
                });
            });

            section(ui, "Dynamic boost & thermal target", |ui| {
                if !self.has_reading("power limits") {
                    ui.label("Unavailable on this hardware connection.");
                    return;
                }
                ui.add(
                    egui::Slider::new(&mut self.boost, 0..=regs::limits::DYNAMIC_BOOST_MAX_W)
                        .text("dynamic boost (W)"),
                );
                if ui.button("Apply dynamic boost").clicked() {
                    let v = self.boost;
                    let r = self.hw.set_dynamic_boost(v);
                    self.report(r);
                }
                ui.separator();
                ui.add(
                    egui::Slider::new(
                        &mut self.thermal,
                        regs::limits::THERMAL_TARGET_MIN..=regs::limits::THERMAL_TARGET_MAX,
                    )
                    .text("thermal target (°C)"),
                );
                if ui.button("Apply thermal target").clicked() {
                    let v = self.thermal;
                    let r = self.hw.set_thermal_target(v);
                    self.report(r);
                }
            });
            ui.collapsing("Windows power preference", |ui| self.windows_power(ui));
        });
    }

    fn windows_power(&mut self, ui: &mut egui::Ui) {
        use msi_hw::windows_power::{self, PowerMode, Supply};

        section(ui, "Windows power preference", |ui| {
            ui.small("Changes Windows policy for each power source. It does not set an MSI profile or lock CPU/GPU clocks.");
            for supply in [Supply::Ac, Supply::Battery] {
                match windows_power::current(supply) {
                    Ok(current) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(supply.label());
                            for choice in PowerMode::ALL {
                                if ui.selectable_label(current == choice, choice.label()).clicked() && current != choice {
                                    match windows_power::set(supply, choice, Mode::Apply) {
                                        Ok(()) => {
                                            self.error = None;
                                            self.notify(format!("{}: {}", supply.label(), choice.label()));
                                        }
                                        Err(error) => self.error = Some(error.to_string()),
                                    }
                                }
                            }
                        });
                    }
                    Err(error) => { ui.small(format!("{}: {error}", supply.label())); }
                }
            }
        });
    }

    fn tab_battery(&mut self, ui: &mut egui::Ui) {
        if let Some(query) = &self.battery_query {
            match query.try_recv() {
                Ok(result) => {
                    self.battery_details = Some(result);
                    self.battery_query = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.battery_details = Some(Err(Error::Other("Windows battery query stopped".into())));
                    self.battery_query = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            section(ui, "Charge ceiling", |ui| {
                if self.sample_error.is_some() || !self.has_reading("charge ceiling") {
                    ui.label("Unavailable on this hardware connection.");
                    return;
                }
                ui.label(
                    "EC 0xD7: bits 6:0 hold the ceiling in percent, bit 7 enables it. \
                     The vendor's own calibration tool documents 0x64 = 100 %, 0x50 = 80 %, \
                     0x3C = 60 %.",
                );
                ui.add(
                    egui::Slider::new(
                        &mut self.charge_pct,
                        regs::limits::CHARGE_LIMIT_MIN..=regs::limits::CHARGE_LIMIT_MAX,
                    )
                    .text("ceiling (%)"),
                );
                ui.checkbox(&mut self.charge_on, "limit enabled");
                if ui.button("Apply custom ceiling").clicked() {
                    let r = self.hw.set_charge_limit(self.charge_pct, self.charge_on);
                    self.report(r);
                }
                ui.separator();
                ui.label("MSI battery presets preserve the current limit-enable bit.");
                ui.horizontal_wrapped(|ui| {
                    for preset in battery::ChargePreset::ALL {
                        if ui.button(format!("{} ({}%)", preset.label(), preset.percent())).clicked() {
                            let report = self.hw.set_charge_preset(preset);
                            if report.as_ref().is_ok_and(|r| r.verified == Some(true)) {
                                self.charge_pct = preset.percent();
                                self.charge_on = battery::read(self.hw.bus_mut())
                                    .map_or(self.charge_on, |value| value.enabled);
                            }
                            self.report(report);
                        }
                    }
                });
            });

            section(ui, "Battery (Windows)", |ui| {
                if let Some(os) = battery::os_status() {
                    kv(ui, "charge", format!("{}%", os.percent));
                    kv(ui, "AC", os.ac_online.to_string());
                    kv(ui, "charging", os.charging.to_string());
                    kv(ui, "remaining runtime", format_reading(os.remaining_seconds, "s"));
                } else {
                    ui.label("Windows battery status unavailable.");
                }
                if ui.add_enabled(self.battery_query.is_none(), egui::Button::new("Read battery details")).clicked() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(battery::pack_readings());
                        ctx.request_repaint();
                    });
                    self.battery_query = Some(rx);
                    self.battery_details = None;
                }
                if self.battery_query.is_some() {
                    ui.label("Reading Windows battery details…");
                }
                match &self.battery_details {
                    Some(Ok(packs)) if packs.is_empty() => {
                        ui.label("No active battery reported by Windows WMI.");
                    }
                    Some(Ok(packs)) => {
                        ui.small("Snapshot from the last read");
                        for (index, pack) in packs.iter().enumerate() {
                            ui.label(format!("Battery {}", index + 1));
                            for (label, value, unit) in pack.fields() {
                                kv(ui, label, format_reading(value, unit));
                            }
                        }
                    }
                    Some(Err(error)) => { ui.label(error.to_string()); }
                    None => {}
                }
            });
            if let Some(s) = self.status.as_ref().filter(|s| s.has_reading("charge ceiling")) {
                section(ui, "EC view", |ui| {
                    kv(
                        ui,
                        "0xD7 raw",
                        format!(
                            "0x{:02X} → {}% {}",
                            s.charge.raw,
                            s.charge.percent,
                            if s.charge.enabled { "enabled" } else { "disabled" }
                        ),
                    );
                });
            }
        });
    }

    fn tab_input(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            if let Ok(Some(enabled)) = self.webcam {
                section(ui, "Webcam", |ui| {
                    kv(ui, "Firmware camera switch", if enabled { "On" } else { "Off" });
                    let label = if enabled { "Turn webcam off" } else { "Turn webcam on" };
                    if ui.button(label).clicked() {
                        let report = self.hw.set_webcam(!enabled);
                        self.report(report);
                        self.webcam = self.hw.webcam_state();
                    }
                });
            } else if let Err(error) = &self.webcam {
                ui.small(format!("Webcam status unavailable: {error}"));
            }
            if let Ok(Some(enabled)) = self.taillight {
                section(ui, "Chassis taillight", |ui| {
                    kv(ui, "Taillight", if enabled { "On" } else { "Off" });
                    let label = if enabled { "Turn taillight off" } else { "Turn taillight on" };
                    if ui.button(label).clicked() {
                        let report = self.hw.set_taillight(!enabled);
                        self.report(report);
                        self.taillight = self.hw.taillight_state();
                    }
                });
            } else if let Err(error) = &self.taillight {
                ui.small(format!("Taillight status unavailable: {error}"));
            }
            section(ui, "Keyboard backlight", |ui| {
                if !self.has_reading("keyboard backlight") {
                    ui.label("Unavailable on this hardware connection.");
                    return;
                }
                ui.label("EC 0xD3: bit 7 on/off, bits 6:0 level.");
                ui.add(
                    egui::Slider::new(&mut self.kbd_level, 0..=regs::limits::BACKLIGHT_LEVEL_MAX)
                        .text("level"),
                );
                ui.checkbox(&mut self.kbd_on, "backlight on");
                if ui.button("Apply").clicked() {
                    let (l, on) = (self.kbd_level, self.kbd_on);
                    let r = self.hw.set_backlight(l, on);
                    self.report(r);
                }
                if let Some(s) = &self.status {
                    ui.small(format!("EC 0xD3 = 0x{:02X}", s.keyboard.raw));
                }
            });

            section(ui, "Not implemented", |ui| {
                ui.label(
                    "Per-key RGB and Mystic Light effects use vendor HID report protocols that \
                     were not resolved from the binaries, so they are deliberately absent \
                     rather than guessed at.",
                );
            });
        });
    }

    fn tab_gpu(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            self.nvidia_telemetry(ui);
            match self.hw.gpu_state() {
                Ok(st) => {
                    section(ui, "Display path", |ui| {
                        kv(
                            ui,
                            "VGA type",
                            if st.vga_type() { "discrete" } else { "integrated / hybrid" },
                        );
                        kv(ui, "switch pending", st.switch_pending().to_string());
                        kv(
                            ui,
                            "EC 0xD1",
                            format!(
                                "0x{:02X} (request {})",
                                st.ec_d1,
                                if st.discrete_requested() { "set" } else { "clear" }
                            ),
                        );
                    });
                    section(ui, "Legacy discrete request", |ui| {
                        ui.label(
                            "Writes EC 0xD1 = (old & 0xFC) | 0x01, the same byte the vendor \
                             writes. It is a request, not a mode index, and the machine must be \
                             restarted for the firmware to re-train the display path.",
                        );
                        let enabled = self.allow_writes;
                        ui.add_enabled_ui(enabled, |ui| {
                            if ui.button("Request discrete GPU…").clicked() {
                                self.confirm_gpu = true;
                            }
                        });
                        if !enabled {
                            ui.small("tick “Allow writes” to arm this button");
                        }
                    });
                    section(ui, "Three-mode MUX", |ui| {
                        ui.label(
                            "Machines with Hybrid / Discrete / Integrated store the mode in the \
                             UEFI variable MsiDCVarData, written by a vendor service and \
                             followed by a forced shutdown. That path is out of scope for a \
                             tool that ships no service and no driver.",
                        );
                    });
                }
                Err(e) => {
                    ui.colored_label(
                        Color32::from_rgb(230, 90, 80),
                        format!("GPU state unavailable: {e}"),
                    );
                }
            }
        });
    }

    fn nvidia_telemetry(&mut self, ui: &mut egui::Ui) {
        if let Some(query) = &self.nvidia_query {
            match query.try_recv() {
                Ok(result) => {
                    self.nvidia_details = Some(result);
                    self.nvidia_query = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.nvidia_details = Some(Err(Error::Other("NVIDIA driver query stopped".into())));
                    self.nvidia_query = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        section(ui, "NVIDIA telemetry", |ui| {
            if ui.add_enabled(self.nvidia_query.is_none(), egui::Button::new("Read clocks and utilization")).clicked() {
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let _ = tx.send(msi_hw::nvidia::sample());
                    ctx.request_repaint();
                });
                self.nvidia_query = Some(rx);
                self.nvidia_details = None;
            }
            if self.nvidia_query.is_some() {
                ui.label("Reading the NVIDIA driver…");
            }
            match &self.nvidia_details {
                Some(Ok(readings)) if readings.is_empty() => {
                    ui.label("No NVIDIA GPU reported by NVAPI.");
                }
                Some(Ok(readings)) => {
                    for reading in readings {
                        ui.label(&reading.name);
                        kv(ui, "core clock", format_reading(reading.core_mhz, "MHz"));
                        kv(ui, "memory clock", format_reading(reading.memory_mhz, "MHz"));
                        kv(ui, "utilization", format_reading(reading.utilization_percent.map(u32::from), "%"));
                    }
                }
                Some(Err(error)) => { ui.label(error.to_string()); }
                None => {}
            }
        });
    }

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            section(ui, "Startup", |ui| {
                let mut on = self.autostart.unwrap_or(false);
                let resp = ui.checkbox(&mut on, "Start OpenCenter when Windows starts");
                if resp.changed() {
                    self.set_autostart(on);
                }
                ui.small(
                    "Starts at logon for the administrator account that enables it.",
                );
                if self.autostart.is_none() {
                    ui.small("Task Scheduler status is unavailable; see Diagnostics for details.");
                }
                if ui
                    .checkbox(&mut self.settings.start_minimized, "Start minimised to the tray")
                    .changed()
                {
                    let _ = self.settings.save();
                }
                if let Ok(exe) = std::env::current_exe() {
                    ui.small(format!("runs: {}", crate::task::task_command(&exe)));
                }
            });

            section(ui, "Sampling", |ui| {
                let mut secs = self.settings.poll_secs;
                ui.add(egui::Slider::new(&mut secs, 1..=10).text("poll interval (s)"));
                if secs != self.settings.poll_secs {
                    self.settings.poll_secs = secs;
                    let _ = self.settings.save();
                }
                ui.small("Lower is smoother; 1 s is plenty for thermal time constants.");
            });

            section(ui, "Model", |ui| {
                kv(
                    ui,
                    "SystemProductName",
                    if self.model.product_name.is_empty() {
                        "unknown".to_string()
                    } else {
                        self.model.product_name.clone()
                    },
                );
                kv(
                    ui,
                    "fan count",
                    self.fan_count_label(),
                );
                kv(
                    ui,
                    "whisper mode",
                    if self.model.whisper_mode { "listed" } else { "not listed" }.to_string(),
                );
            });

            section(ui, "Diagnostics", |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Show diagnostics").clicked() {
                        self.show_diagnostics();
                    }
                    if ui.button("Check prerequisites").clicked() {
                        let r = msi_hw::prereq::check();
                        crate::diaglog::log(format!(
                            "prereq: healthy={} problems={}",
                            r.is_healthy(),
                            r.problems.len()
                        ));
                        self.probe_text = msi_hw::prereq::render_text(&r);
                        self.show_probe = true;
                    }
                    if ui.add_enabled(self.repair_result.is_none(), egui::Button::new("Repair / reconnect")).clicked() {
                        let (send, receive) = std::sync::mpsc::channel();
                        let ctx = ui.ctx().clone();
                        self.repair_result = Some(receive);
                        self.notify("Checking the Windows WMI service…");
                        std::thread::spawn(move || {
                            let _ = send.send(msi_hw::prereq::repair(&msi_hw::prereq::check()));
                            ctx.request_repaint();
                        });
                    }
                    if ui.button("Dump raw ACPI blocks").clicked() {
                        let lines = self.hw.probe();
                        let mut text = String::new();
                        for (name, param, bytes, note) in lines {
                            let hex: String = bytes
                                .iter()
                                .map(|b| format!("{b:02X}"))
                                .collect::<Vec<_>>()
                                .join(" ");
                            text.push_str(&format!("{name}({param})  {hex} {}\n", note.unwrap_or_default()));
                        }
                        self.probe_text = text;
                        self.show_probe = true;
                    }
                    if ui.button("Copy status as JSON").clicked() {
                        if let Some(s) = &self.status {
                            ui.output_mut(|o| o.copied_text = crate::cli::json_status(s));
                        }
                        self.notify("status copied as JSON");
                    }
                });
                ui.small("Repair can start Windows Management Instrumentation and retry hardware detection.");
            });

            section(ui, "About", |ui| {
                kv(ui, "version", env!("CARGO_PKG_VERSION"));
                kv(ui, "transport", self.kind.label());
                kv(
                    ui,
                    "elevation",
                    if self.elevation.elevated {
                        "administrator".to_string()
                    } else {
                        format!("standard user — {}", self.elevation.note)
                    },
                );
                kv(
                    ui,
                    "settings file",
                    Settings::path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "unavailable".into()),
                );
                ui.small(
                    "Offline by construction: no network calls, no telemetry, no updater, \
                     no service, no kernel driver.",
                );
            });
        });
    }
}

// ---------------------------------------------------------------------------
// tray
// ---------------------------------------------------------------------------

/// Notification-area icon.
///
/// A hidden window on its own thread owns the icon and the native context menu.
pub mod tray {
    use eframe::egui;
    use core::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
        NIM_MODIFY, NIM_SETVERSION, NIM_SETFOCUS, NIN_SELECT, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
        FindWindowW, GetCursorPos, GetMessageW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        LoadIconW, PostMessageW, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
        SetTimer, ShowWindowAsync, TrackPopupMenu, TranslateMessage, IDI_APPLICATION, MF_SEPARATOR, MF_STRING,
        SW_HIDE, SW_RESTORE, SW_SHOW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE,
        WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    const WM_TRAY: u32 = WM_APP + 1;
    const MINIMIZE_TIMER: usize = 1;
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    static VERSION_4: AtomicBool = AtomicBool::new(false);
    static AVAILABLE: AtomicBool = AtomicBool::new(false);
    static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);

    pub fn available() -> bool {
        AVAILABLE.load(Ordering::Acquire)
    }

    pub fn is_exit_requested() -> bool {
        EXIT_REQUESTED.load(Ordering::Acquire)
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }

    fn tip_array(s: &str) -> [u16; 128] {
        let mut tip = [0u16; 128];
        for (i, c) in s.encode_utf16().take(127).enumerate() {
            tip[i] = c;
        }
        tip
    }

    fn add_icon(hwnd: HWND) -> bool {
        let mut data = NOTIFYICONDATAW {
            cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAY,
            szTip: tip_array("OpenCenter"),
            ..Default::default()
        };
        // SAFETY: the icon and window handles are live and owned by this process.
        unsafe {
            // Resource 101 is the Open Dial icon embedded by build.rs.
            data.hIcon = GetModuleHandleW(PCWSTR::null())
                .and_then(|module| LoadIconW(module, PCWSTR(101 as *const u16)))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                .unwrap_or_default();
            let added = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let version_4 = added && Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool();
            VERSION_4.store(version_4, Ordering::Release);
            AVAILABLE.store(added, Ordering::Release);
            added
        }
    }

    fn main_window() -> Option<HWND> {
        let mut pid = 0;
        // SAFETY: the title is static and pid is a valid out parameter.
        unsafe {
            let main = FindWindowW(PCWSTR::null(), w!("OpenCenter"));
            if main.0 != 0 && GetWindowThreadProcessId(main, Some(&mut pid)) != 0 && pid == std::process::id() {
                return Some(main);
            }
        }
        None
    }

    fn toggle(main: HWND) {
        // SAFETY: main is this process's GUI window. Async show avoids a synchronous cross-thread call.
        unsafe {
            if IsIconic(main).as_bool() {
                let _ = ShowWindowAsync(main, SW_RESTORE);
                let _ = SetForegroundWindow(main);
            } else if IsWindowVisible(main).as_bool() {
                let _ = ShowWindowAsync(main, SW_HIDE);
            } else {
                let _ = ShowWindowAsync(main, SW_SHOW);
                let _ = SetForegroundWindow(main);
            }
        }
    }

    fn show_menu(hwnd: HWND, main: HWND) {
        // SAFETY: the menu is owned here, and all calls use live window or menu handles.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let visible = IsWindowVisible(main).as_bool() && !IsIconic(main).as_bool();
            let label = if visible { w!("Hide OpenCenter") } else { w!("Open OpenCenter") };
            let mut cursor = POINT::default();
            let choice = if AppendMenuW(menu, MF_STRING, 1, label).is_ok()
                && AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()).is_ok()
                && AppendMenuW(menu, MF_STRING, 2, w!("Exit")).is_ok()
                && GetCursorPos(&mut cursor).is_ok()
            {
                let _ = SetForegroundWindow(hwnd);
                let selected = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                    cursor.x, cursor.y, 0, hwnd, None).0;
                let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
                selected
            } else { 0 };
            let _ = DestroyMenu(menu);
            match choice {
                1 => toggle(main),
                2 => {
                    EXIT_REQUESTED.store(true, Ordering::Release);
                    if IsIconic(main).as_bool() {
                        let _ = ShowWindowAsync(main, SW_RESTORE);
                    } else if !IsWindowVisible(main).as_bool() {
                        let _ = ShowWindowAsync(main, SW_SHOW);
                    }
                    if PostMessageW(main, WM_CLOSE, WPARAM(0), LPARAM(0)).is_err() {
                        EXIT_REQUESTED.store(false, Ordering::Release);
                    }
                }
                _ => {
                    let _ = Shell_NotifyIconW(NIM_SETFOCUS, &NOTIFYICONDATAW {
                        cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                        hWnd: hwnd, uID: 1, ..Default::default()
                    });
                }
            }
        }
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_TRAY {
            let event = lp.0 as u32 & 0xFFFF;
            if let Some(main) = main_window() {
                let modern = VERSION_4.load(Ordering::Acquire);
                const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
                match (modern, event) {
                    (true, NIN_SELECT | NIN_KEYSELECT) | (false, WM_LBUTTONUP) => toggle(main),
                    (true, WM_CONTEXTMENU) | (false, WM_RBUTTONUP) => show_menu(hwnd, main),
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Acquire) {
            add_icon(hwnd);
            return LRESULT(0);
        }
        if msg == WM_TIMER && wp.0 == MINIMIZE_TIMER && available() && !is_exit_requested() {
            // eframe stops painting native minimized windows. Detect the transition
            // from the tray thread so the GUI need not render a frame to hide itself.
            if let Some(main) = main_window() {
                unsafe {
                    if IsIconic(main).as_bool() && IsWindowVisible(main).as_bool() {
                        let _ = ShowWindowAsync(main, SW_HIDE);
                    }
                }
            }
            return LRESULT(0);
        }
        // SAFETY: default handling for messages not owned here.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    /// Update the tray tooltip. Safe before the icon exists (no-op).
    pub fn set_tooltip(text: &str) {
        let raw = TRAY_HWND.load(Ordering::Relaxed);
        if raw == 0 {
            return;
        }
        // SAFETY: `raw` is the HWND we created and keep alive for the process lifetime.
        unsafe {
            let nid = NOTIFYICONDATAW {
                cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: HWND(raw),
                uID: 1,
                uFlags: NIF_TIP | NIF_SHOWTIP,
                szTip: tip_array(text),
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Create the tray icon on a background thread.
    pub fn spawn(ctx: egui::Context) -> std::sync::mpsc::Receiver<bool> {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: all Win32 calls below use live handles and valid pointers; the
            // thread owns the window for its whole lifetime.
            unsafe {
                let hinstance = match GetModuleHandleW(PCWSTR::null()) {
                    Ok(h) => h,
                    Err(_) => return,
                };
                let class_name = wide("OpenCenterTray");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: hinstance.into(),
                    lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassW(&wc) == 0 {
                    return;
                }
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    PCWSTR::from_raw(class_name.as_ptr()),
                    PCWSTR::from_raw(class_name.as_ptr()),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    hinstance,
                    None,
                );
                if hwnd.0 == 0 {
                    return;
                }
                TRAY_HWND.store(hwnd.0, Ordering::Relaxed);
                TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Release);
                SetTimer(hwnd, MINIMIZE_TIMER, 250, None);

                let added = add_icon(hwnd);
                let _ = send.send(added);
                ctx.request_repaint();
                let mut msg = core::mem::zeroed();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = Shell_NotifyIconW(NIM_DELETE, &NOTIFYICONDATAW {
                    cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd, uID: 1, ..Default::default()
                });
                AVAILABLE.store(false, Ordering::Release);
                TRAY_HWND.store(0, Ordering::Relaxed);
            }
        });
        receive
    }
}
