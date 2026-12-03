//! OpenCenter window — the primary interface.
//!
//! Design: **GUI first**. Every control the hardware exposes is reachable here, laid
//! out in tabs so nothing is hidden behind a CLI flag. The window is a thin view over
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
        Tab::Cooling,
        Tab::Power,
        Tab::Battery,
        Tab::Input,
        Tab::Gpu,
        Tab::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Tab::Monitor => "Monitor",
            Tab::Cooling => "Cooling",
            Tab::Power => "Power",
            Tab::Battery => "Battery",
            Tab::Input => "Input",
            Tab::Gpu => "GPU",
            Tab::Settings => "Settings",
        }
    }
}

pub fn run() -> Result<(), String> {
    let settings = Settings::load();
    let minimized = std::env::args().any(|a| a == "--minimized") || settings.start_minimized;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([settings.window_size.0, settings.window_size.1])
            .with_min_inner_size([640.0, 520.0])
            .with_title("OpenCenter")
            .with_visible(!minimized),
        ..Default::default()
    };
    eframe::run_native(
        "OpenCenter",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, settings)))),
    )
    .map_err(|e| e.to_string())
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
    message: String,
    last_message_at: f64,

    history: History,
    started: f64,
    last_sample: f64,
    cpu_prev: Option<cpu::SysTimes>,

    // editable mirrors of the live values
    pl1: u16,
    pl2: u16,
    boost: u8,
    thermal: u8,
    charge_pct: u8,
    charge_on: bool,
    kbd_level: u8,
    kbd_on: bool,
    fan_index: u8,
    curve: [u8; regs::limits::FAN_CURVE_POINTS],

    model: capability::Model,
    /// Fan slots that actually answered a tachometer read this session.
    measured_fans: Option<u8>,
    autostart: Option<bool>,
    confirm_gpu: bool,
    show_probe: bool,
    probe_text: String,
    prereq_text: Option<String>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, settings: Settings) -> App {
        crate::diaglog::log(format!(
            "start {} pid={} args={:?}",
            env!("CARGO_PKG_VERSION"),
            std::process::id(),
            std::env::args().skip(1).collect::<Vec<_>>()
        ));
        tray::spawn();

        // Slightly larger default font in a hardware panel is easier to read at a glance.
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        cc.egui_ctx.set_style(style);

        let table = settings_path_side_file("Fan.txt")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| fan::FanTable::parse(&t))
            .unwrap_or_default();
        let model = capability::detect(&table, &[]);

        let open = backend::open();
        let fan_index = settings.last_fan_index.clamp(1, 3);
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
            message: String::new(),
            last_message_at: -100.0,
            history: History::new(HISTORY_SECS),
            started: 0.0,
            last_sample: -10.0,
            cpu_prev: None,
            pl1: 45,
            pl2: 60,
            boost: 25,
            thermal: 87,
            charge_pct: 80,
            charge_on: true,
            kbd_level: 100,
            kbd_on: true,
            fan_index,
            curve: [30, 40, 50, 60, 80, 95],
            model,
            measured_fans: None,
            autostart: None,
            confirm_gpu: false,
            show_probe: false,
            probe_text: String::new(),
            prereq_text: None,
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
    /// Measured first (what the tachometers answered), then an explicit user override,
    /// then the model table. It never invents a number: `None` means "not known yet",
    /// which the UI renders as such rather than claiming a fan count.
    fn fan_count(&self) -> Option<u8> {
        if let Some(n) = self.measured_fans.filter(|n| *n > 0) {
            return Some(n);
        }
        self.settings
            .fan_count_override
            .or(self.model.fan_count)
            .map(|n| n.clamp(1, 4))
    }

    fn read_autostart(&self) -> Option<bool> {
        Some(crate::task::is_enabled())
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
                self.autostart = Some(crate::task::is_enabled());
            }
        }
    }

    fn mode(&mut self) -> Mode {
        let m = if self.allow_writes {
            Mode::Apply
        } else {
            Mode::DryRun
        };
        if self.hw.mode() != m {
            let bus = std::mem::replace(
                self.hw.bus_mut(),
                Box::new(msi_hw::Unavailable::new("mode switch")) as Box<dyn EcBus>,
            );
            self.hw = Hardware::new(bus, m);
        }
        m
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.message = text.into();
        self.last_message_at = self.started;
    }

    fn refresh(&mut self, now: f64) {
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
                self.pl1 = s.power.pl1 as u16;
                self.pl2 = s.power.pl2 as u16;
                self.boost = s.power.dynamic_boost_watts();
                self.thermal = s.power.thermal_target;
                self.charge_pct = s.charge.percent.clamp(50, 100);
                self.charge_on = s.charge.enabled;
                self.kbd_level = s.keyboard.level;
                self.kbd_on = s.keyboard.enabled;
                if let Some(f) = s.fans.iter().find(|f| f.index == self.fan_index) {
                    self.curve = f.points();
                }

                let load = match (self.cpu_prev, cpu::sample()) {
                    (Some(a), Some(b)) => {
                        self.cpu_prev = Some(b);
                        Some(cpu::SysTimes::load_percent(a, b))
                    }
                    (None, Some(b)) => {
                        self.cpu_prev = Some(b);
                        None
                    }
                    _ => None,
                };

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
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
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
        text.push_str(&format!(
            "fans      : {}\n\n",
            match self.fan_count() {
                Some(n) => format!("{n} (measured)"),
                None => "unknown".to_string(),
            }
        ));

        text.push_str(&msi_hw::prereq::render_text(&msi_hw::prereq::check()));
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
        self.settings.start_minimized = std::env::args().any(|a| a == "--minimized")
            || self.settings.start_minimized;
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
        if self.started == 0.0 {
            self.started = now;
        }
        let elapsed = (now - self.started) as f64;
        let period = self.settings.poll_secs.clamp(1, 10) as f64;
        if now - self.last_sample >= period {
            self.last_sample = now;
            self.refresh(elapsed);
            ctx.request_repaint_after(std::time::Duration::from_millis(
                (period * 1000.0) as u64 / 2,
            ));
        }
        // Fade transient messages after ~12 s.
        if !self.message.is_empty() && now - self.last_message_at > 12.0 {
            self.message.clear();
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("OpenCenter").size(20.0).strong());
                ui.separator();
                for t in Tab::ALL {
                    if ui
                        .selectable_label(self.tab == t, t.label())
                        .clicked()
                    {
                        self.tab = t;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .checkbox(&mut self.allow_writes, "Allow writes")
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
                        if ui.button("Restart as administrator").clicked() {
                            match elevation::relaunch_elevated() {
                                Ok(()) => std::process::exit(0),
                                Err(e) => self.error = Some(format!("elevation: {e}")),
                            }
                        }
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
            ui.horizontal(|ui| {
                ui.small(self.kind.label());
                ui.separator();
                let model = if self.model.product_name.is_empty() {
                    "model: unknown".to_string()
                } else {
                    self.model.product_name.clone()
                };
                let fans = match self.fan_count() {
                    Some(1) => "1 fan detected".to_string(),
                    Some(n) => format!("{n} fans detected"),
                    None => "fan count: measuring…".to_string(),
                };
                ui.small(format!("{model} · {fans}"));
                ui.separator();
                let (text, colour) = if let Some(e) = &self.error {
                    (format!("error: {e}"), Color32::from_rgb(230, 90, 80))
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

        egui::CentralPanel::default().show(ctx, |ui| {
            match self.tab {
                Tab::Monitor => self.tab_monitor(ui),
                Tab::Cooling => self.tab_cooling(ui),
                Tab::Power => self.tab_power(ui),
                Tab::Battery => self.tab_battery(ui),
                Tab::Input => self.tab_input(ui),
                Tab::Gpu => self.tab_gpu(ui),
                Tab::Settings => self.tab_settings(ui),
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
                                self.message =
                                    format!("diagnostics written to {}", path.display());
                                self.last_message_at = self.started;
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
        }
    }
}

// ---------------------------------------------------------------------------
// tabs
// ---------------------------------------------------------------------------

impl App {
    fn tab_monitor(&mut self, ui: &mut egui::Ui) {
        let (cpu_c, gpu_c, load, prof) = match &self.status {
            Some(s) => (
                s.temps.cpu_c,
                s.temps.gpu_c,
                self.history.latest().and_then(|x| x.cpu_load),
                s.shift.profile.map(|p| p.name().to_string()),
            ),
            None => (None, None, None, None),
        };
        let fans: Vec<Option<u32>> = self
            .status
            .as_ref()
            .map(|s| s.fan_rpm.clone())
            .unwrap_or_default();

        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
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
                    "CPU fan",
                    fans.first()
                        .copied()
                        .flatten()
                        .map(|r| format!("{r} RPM"))
                        .unwrap_or_else(|| "--".into()),
                    Color32::from_rgb(120, 170, 230),
                );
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
            if !self.history.is_empty() {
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
            if !self.history.is_empty() {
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
                            kv(ui, "profile byte", format!("0x{:02X}", s.shift.raw));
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
                            kv(
                                ui,
                                "charge ceiling",
                                format!(
                                    "{}% ({})",
                                    s.charge.percent,
                                    if s.charge.enabled { "enabled" } else { "disabled" }
                                ),
                            );
                            kv(ui, "cooler boost", s.cooler_boost.enabled.to_string());
                            kv(ui, "custom curve", s.custom_curve.to_string());
                            kv(ui, "curve temps CPU", format!("{:?}", s.cpu_curve_temps));
                            kv(ui, "curve temps GPU", format!("{:?}", s.gpu_curve_temps));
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
                    for i in 1..=3u8 {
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
                    let custom = self.status.as_ref().map(|s| s.custom_curve).unwrap_or(false);
                    ui.separator();
                    ui.small(if custom {
                        "custom curve active (EC 0xD4 bit7 = 1)"
                    } else {
                        "EC curve active (EC 0xD4 bit7 = 0)"
                    });
                });

                let temps = if self.fan_index == 1 {
                    self.status.as_ref().map(|s| s.cpu_curve_temps).unwrap_or([0; 6])
                } else {
                    self.status.as_ref().map(|s| s.gpu_curve_temps).unwrap_or([0; 6])
                };

                for i in 0..regs::limits::FAN_CURVE_POINTS {
                    ui.horizontal(|ui| {
                        ui.label(format!("point {}", i + 1));
                        ui.add(
                            egui::Slider::new(&mut self.curve[i], 0..=100).suffix(" %"),
                        );
                        ui.small(format!("@ {} °C", temps[i]));
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Apply curve").clicked() {
                        let idx = self.fan_index;
                        let curve = self.curve;
                        let r = self.hw.set_fan_curve(idx, &curve);
                        self.report(r);
                    }
                    if ui.button("Back to EC curve").clicked() {
                        let r = self.hw.restore_auto_curve();
                        self.report(r);
                    }
                    if ui.button("Reload from EC").clicked() {
                        let idx = self.fan_index;
                        if let Some(s) = &self.status {
                            if let Some(f) = s.fans.iter().find(|f| f.index == idx) {
                                self.curve = f.points();
                            }
                        }
                        self.notify("curve reloaded from the EC");
                    }
                });
            });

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
                    "measured now: {} · Fan.txt: {}",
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
            let current = self.status.as_ref().and_then(|s| s.shift.profile);
            section(ui, "Performance profile", |ui| {
                ui.label("Writes EC 0xD2 as 0xC0 | code, preserving the capability bits.");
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
        });
    }

    fn tab_battery(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            section(ui, "Charge ceiling", |ui| {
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
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        let (p, on) = (self.charge_pct, self.charge_on);
                        let r = self.hw.set_charge_limit(p, on);
                        self.report(r);
                    }
                    for preset in [60u8, 80, 100] {
                        if ui.button(format!("{preset}%")).clicked() {
                            self.charge_pct = preset;
                            self.charge_on = preset < 100;
                        }
                    }
                });
            });

            if let Some(os) = battery::os_status() {
                section(ui, "Battery (Windows)", |ui| {
                    kv(ui, "charge", format!("{}%", os.percent));
                    kv(ui, "AC", os.ac_online.to_string());
                    kv(ui, "charging", os.charging.to_string());
                });
            }
            if let Some(s) = &self.status {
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
            section(ui, "Keyboard backlight", |ui| {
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

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            section(ui, "Startup", |ui| {
                let mut on = self.autostart.unwrap_or(false);
                let resp = ui.checkbox(&mut on, "Start OpenCenter when Windows starts");
                if resp.changed() {
                    self.set_autostart(on);
                }
                ui.small(
                    "Registered as a logon task with highest privileges, so it starts \
                     elevated without a UAC prompt.",
                );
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
                    match self.fan_count() {
                        Some(n) => format!("{n} (measured)"),
                        None => "unknown".to_string(),
                    },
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
                        self.prereq_text = Some(msi_hw::prereq::render_text(&r));
                        self.probe_text = self.prereq_text.clone().unwrap_or_default();
                        self.show_probe = true;
                    }
                    if ui.button("Repair").clicked() {
                        let r = msi_hw::prereq::check();
                        let outcomes = msi_hw::prereq::repair(&r);
                        let mut summary = String::new();
                        for o in &outcomes {
                            crate::diaglog::log(format!(
                                "repair {}: ok={} {}",
                                o.id, o.ok, o.detail
                            ));
                            summary.push_str(&format!(
                                "{}: {}\n",
                                if o.ok { "fixed" } else { "failed" },
                                o.detail
                            ));
                        }
                        if summary.is_empty() {
                            summary = "nothing to repair — every check that can be fixed already passes".into();
                        }
                        self.notify(summary);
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
                            text.push_str(&format!(
                                "{name}({param})  {}\n",
                                note.unwrap_or(hex)
                            ));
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
                ui.small("Both are read-only.");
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
/// A message-only window on its own thread owns the icon; double-clicking restores the
/// main window, and the tooltip shows live temperatures. No network, no extra crate.
pub mod tray {
    use core::sync::atomic::{AtomicIsize, Ordering};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, GetMessageW, LoadIconW,
        PostQuitMessage, RegisterClassW, SetForegroundWindow, ShowWindow, TranslateMessage,
        IDI_APPLICATION, SW_HIDE, SW_SHOW, WM_APP, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WNDCLASSW,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };

    const WM_TRAY: u32 = WM_APP + 1;
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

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

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_TRAY => {
                let event = lp.0 as u32;
                if event == WM_LBUTTONDBLCLK || event == WM_RBUTTONUP {
                    let title = wide("OpenCenter");
                    // SAFETY: title is a live NUL-terminated UTF-16 buffer.
                    unsafe {
                        let main = FindWindowW(PCWSTR::null(), PCWSTR::from_raw(title.as_ptr()));
                        if main.0 != 0 {
                            let vis = windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(main);
                            let _ = ShowWindow(main, if vis.as_bool() { SW_HIDE } else { SW_SHOW });
                            if !vis.as_bool() {
                                let _ = SetForegroundWindow(main);
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            0x0010 /* WM_CLOSE */ => {
                // SAFETY: removing our own icon before the window goes away.
                unsafe {
                    let nid = NOTIFYICONDATAW {
                        cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                        hWnd: hwnd,
                        uID: 1,
                        ..Default::default()
                    };
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => {
                // SAFETY: default handling for every other message.
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            }
        }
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
                uFlags: NIF_TIP,
                szTip: tip_array(text),
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Create the tray icon on a background thread.
    pub fn spawn() {
        std::thread::spawn(|| {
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

                let nid = NOTIFYICONDATAW {
                    cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                    uCallbackMessage: WM_TRAY,
                    hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                    szTip: tip_array("OpenCenter"),
                    ..Default::default()
                };
                if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    let mut msg = core::mem::zeroed();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                }
                TRAY_HWND.store(0, Ordering::Relaxed);
            }
        });
    }
}
