//! Command line front end. Read-only unless `--apply` was passed.

use msi_hw::gate::Mode;
use msi_hw::{
    battery, capability, fan, keyboard, power, profile, regs, telemetry, EcBus, Hardware,
};
use std::process::ExitCode;

type Hw = Hardware<Box<dyn EcBus>>;

fn open_hardware(demo: bool, mode: Mode) -> Result<Hw, String> {
    if demo {
        return Ok(Hardware::new(Box::new(msi_hw::transport::MockBus::new(msi_hw::Abi::V3)), mode));
    }
    #[cfg(windows)]
    {
        let mut opened = crate::backend::open();
        if !opened.kind.is_hardware() {
            return Err(opened.attempts.join("\n"));
        }
        opened.hardware.set_mode(mode);
        Ok(opened.hardware)
    }
    #[cfg(not(windows))]
    Err("Hardware access requires Windows; use --demo to try the CLI without it.".into())
}

pub fn run(args: &[String], mode: Mode) -> Result<ExitCode, String> {
    let mut argv: Vec<String> = args.iter().filter(|a| a.as_str() != "--apply").cloned().collect();

    if argv.is_empty() {
        print_usage();
        return Ok(ExitCode::SUCCESS);
    }

    let cmd = argv.remove(0);
    let demo = argv.iter().any(|a| a == "--demo");
    argv.retain(|a| a != "--demo");
    match cmd.as_str() {
        "help" | "-h" | "--help" => {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        }
        "autostart" => return autostart_cmd(&argv),
        "windows-power" if demo => return Err("windows-power changes Windows settings and does not support --demo".into()),
        "windows-power" => return windows_power_cmd(&argv, mode),
        "model" => {
            let hw = open_hardware(demo, Mode::DryRun);
            model(hw, &argv);
            return Ok(ExitCode::SUCCESS);
        }
        "scenario" => return scenario_cmd(&argv, demo, mode),
        "fan" if demo && argv.first().is_some_and(|arg| arg == "restore-msi-baseline") => {
            return Err("fan restore-msi-baseline reads the local MSI installation and does not support --demo".into());
        }
        "gpu" if argv.first().is_some_and(|arg| arg == "telemetry") => {
            if demo {
                return Err("gpu telemetry uses the installed NVIDIA driver and does not support --demo".into());
            }
            return gpu_telemetry_cmd(&argv[1..]);
        }
        "battery" if argv.first().is_some_and(|arg| arg == "readings") => {
            if demo || argv.len() != 1 {
                return Err("battery readings takes no arguments and does not support --demo".into());
            }
            return battery_readings_cmd();
        }
        "msi-schema" if demo => return Err("msi-schema does not support --demo".into()),
        "taillight" if demo => return Err("taillight uses the laptop's board identity and does not support --demo".into()),
        "msi-schema" => {
            let result = match argv.as_slice() {
                [] => msi_hw::schema::status(),
                [command, path] if command == "install" => {
                    msi_hw::schema::install(std::path::Path::new(path), mode)
                }
                _ => return Err("msi-schema [install <msiapcfg.dll> [--apply]]".into()),
            };
            println!("{}", result.map_err(|error| error.to_string())?);
            return Ok(ExitCode::SUCCESS);
        }
        "status" | "st" | "probe" | "profile" | "fan" | "gpu" | "power" | "battery" | "keyboard" | "webcam" | "taillight" => {}
        other => return Err(format!("unknown command '{other}' (try `opencenter-cli help`)")),
    }
    let mut hw = open_hardware(demo, mode)?;

    match cmd.as_str() {
        "status" | "st" => {
            let json = argv.iter().any(|a| a == "--json");
            let watch = argv.iter().position(|a| a == "--watch").map(|index| {
                argv.get(index + 1)
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|secs| *secs > 0)
                    .ok_or("--watch needs a positive interval in seconds")
            }).transpose()?;
            match watch {
                Some(secs) => {
                    // Lightweight in-process polling loop: no service, no daemon.
                    loop {
                        let snap = hw.snapshot().map_err(|e| e.to_string())?;
                        if json {
                            println!("{}", json_status(&snap));
                        } else {
                            println!("--- {}", now_stamp());
                            print_status(&mut hw, &snap);
                        }
                        std::thread::sleep(std::time::Duration::from_secs(secs.max(1)));
                    }
                }
                None => {
                    let snap = hw.snapshot().map_err(|e| e.to_string())?;
                    if json {
                        println!("{}", json_status(&snap));
                    } else {
                        print_status(&mut hw, &snap);
                    }
                    Ok(ExitCode::SUCCESS)
                }
            }
        }
        "probe" => {
            probe(&mut hw, &argv);
            Ok(ExitCode::SUCCESS)
        }
        "profile" => {
            let name = argv
                .first()
                .ok_or("profile <comfort|green|eco|user|sport|powersurge|manual>")?;
            let p = profile::Profile::parse(name).ok_or_else(|| format!("unknown profile '{name}'"))?;
            let r = hw.set_profile(p).map_err(|e| e.to_string())?;
            print_report(&r)?;
            Ok(ExitCode::SUCCESS)
        }
        "fan" => fan_cmd(&mut hw, &argv),
        "gpu" => gpu_cmd(&mut hw, &argv),
        "power" => power_cmd(&mut hw, &argv),
        "battery" => battery_cmd(&mut hw, &argv),
        "keyboard" => keyboard_cmd(&mut hw, &argv),
        "webcam" => webcam_cmd(&mut hw, &argv),
        "taillight" => taillight_cmd(&mut hw, &argv),
        _ => unreachable!("hardware command already validated"),
    }
}

fn scenario_cmd(argv: &[String], demo: bool, mode: Mode) -> Result<ExitCode, String> {
    use msi_hw::scenario::{self, Preset, ScenarioPlan};

    if demo {
        return Err("scenario uses the local MSI Center registry and does not support --demo".into());
    }
    if matches!(argv, [name] if name == "live") {
        let mut hw = open_scenario_hardware(Mode::DryRun)?;
        let live = scenario::live_state(hw.bus_mut()).map_err(|error| error.to_string())?;
        println!("Shift: {} (EC 0xD2 = 0x{:02X})", live.shift.profile.map_or("unknown", |p| p.name()), live.shift.raw);
        println!("Keyboard: 0x{:02X} (EC 0xD3)", live.keyboard_raw);
        println!("Fan mode: 0x{:02X} (EC 0xD4); bit 4: {}; custom curve: {}",
            live.fan_mode_raw, live.fan_mode_raw & 0x10 != 0, live.fan_mode_raw & 0x80 != 0);
        return Ok(ExitCode::SUCCESS);
    }
    if let [name] = argv {
        let preset = Preset::parse(name)
            .ok_or("scenario [live|extreme-performance|balanced|silent|customize] [--apply]")?;
        let plan = ScenarioPlan::installed(preset).map_err(|error| error.to_string())?;
        let mut hw = open_scenario_hardware(mode)?;
        let report = plan.execute(&mut hw).map_err(|error| error.to_string())?;
        print_report(&report)?;
        if report.applied {
            println!("MSI Center retains its saved selection and resume settings.");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if !argv.is_empty() {
        return Err("scenario [live|extreme-performance|balanced|silent|customize] [--apply]".into());
    }
    let rows = scenario::installed().map_err(|error| error.to_string())?;
    if rows.is_empty() {
        println!("No saved MSI Center 2.0 User Scenario settings found");
    }
    for row in rows {
        let shift = |value: Option<profile::Profile>| value.map_or("unavailable", |p| p.name());
        let number = |value: Option<u32>| value.map_or_else(|| "unavailable".into(), |n| n.to_string());
        println!("{} — {}{}", row.index, row.name, if row.selected { " (saved selection)" } else { "" });
        println!("  Saved Shift: {}; saved fan mode: {}", shift(row.saved_shift), number(row.saved_fan));
        if let Some(fixed) = row.fixed_shift {
            println!("  getScenarioDetail Shift override: {}", fixed.name());
        } else if row.index == 3 {
            println!("  Shift override: manual when MSI's Support_TDP flag is active");
        }
        println!("  setScenario fan mode: {}", number(row.effective_fan));
        println!("  Saved keyboard level: {}; saved panel brightness: {}", number(row.saved_keyboard), number(row.saved_panel_brightness));
        if let Some((ac, dc)) = row.windows_modes {
            println!("  Windows power: plugged in {}; on battery {}", ac.label(), dc.label());
        } else {
            println!("  Windows power: no change by this index");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn open_scenario_hardware(mode: Mode) -> Result<Hw, String> {
    #[cfg(windows)]
    {
        let mut opened = crate::backend::open_without_repair();
        if !opened.kind.is_hardware() {
            return Err(opened.attempts.join("\n"));
        }
        opened.hardware.set_mode(mode);
        Ok(opened.hardware)
    }
    #[cfg(not(windows))]
    open_hardware(false, mode)
}

fn windows_power_cmd(argv: &[String], mode: Mode) -> Result<ExitCode, String> {
    use msi_hw::windows_power::{self, PowerMode, Supply};

    match argv {
        [] => {
            let mut available = false;
            for supply in [Supply::Ac, Supply::Battery] {
                match windows_power::current(supply) {
                    Ok(current) => {
                        println!("{}: {}", supply.label(), current.label());
                        available = true;
                    }
                    Err(error) => eprintln!("{}: {error}", supply.label()),
                }
            }
            if !available {
                return Ok(ExitCode::FAILURE);
            }
        }
        [source, selected] => {
            let supply = match source.as_str() {
                "ac" => Supply::Ac,
                "battery" => Supply::Battery,
                _ => return Err("Expected power source: ac or battery".into()),
            };
            let requested = PowerMode::parse(selected)
                .ok_or("Expected mode: efficiency, balanced, or performance")?;
            windows_power::set(supply, requested, mode).map_err(|error| error.to_string())?;
            let action = if mode.is_apply() { "Verified" } else { "Dry run: would select" };
            println!("{action}: {} — {}", supply.label(), requested.label());
        }
        _ => return Err("windows-power [ac|battery efficiency|balanced|performance] [--apply]".into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn probe(hw: &mut Hw, argv: &[String]) {
    let ec_dump = argv.iter().any(|a| a == "--ec-dump");
    println!("transport : {}", hw.describe());
    println!("ABI       : {}", hw.abi());
    println!();
    for (name, param, bytes, note) in hw.probe() {
        let hex: String = bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        println!("{name:<24} {param:>4}  {hex} {}", note.unwrap_or_default());
    }
    if ec_dump {
        println!();
        println!("EC page 0 (Get_Data per byte):");
        let page = telemetry::dump_ec_page0(hw.bus_mut());
        for chunk in page.chunks(16) {
            let line: String = chunk
                .iter()
                .map(|(_, v)| match v {
                    Some(b) => format!("{b:02X} "),
                    None => "-- ".to_string(),
                })
                .collect();
            println!("  {:02X}: {}", chunk[0].0, line);
        }
    }
}

fn model(hw: Result<Hw, String>, argv: &[String]) {
    let table = load_fan_table(argv);
    let whisper = load_whisper_list(argv);
    let m = capability::detect(&table, &whisper);
    let (bios, board) = capability::read_firmware_identity();
    let identity = |value: &str| if value.is_empty() { "unavailable".to_owned() } else { value.to_owned() };
    println!("SystemProductName : {}", identity(&m.product_name));
    println!("BaseBoardProduct  : {}", identity(&board));
    println!("BIOSVersion       : {}", identity(&bios));
    println!("fan count         : {:?}", m.fan_count);
    println!("Whisper model list: {}", if whisper.is_empty() {
        "not loaded"
    } else if m.whisper_mode {
        "matched"
    } else {
        "no match"
    });
    match hw {
        Ok(mut hw) => {
            println!("ABI               : {}", hw.abi());
            println!("Webcam switch     : {}", match hw.webcam_state() {
                Ok(Some(_)) => "advertised".into(),
                Ok(None) => "not advertised by the modern interface".into(),
                Err(error) => format!("unknown ({error})"),
            });
        }
        Err(error) => println!("MSI interface     : {error}"),
    }
}

fn fan_cmd(hw: &mut Hw, argv: &[String]) -> Result<ExitCode, String> {
    match argv.first().map(|s| s.as_str()) {
        Some("cooler-boost") | Some("cb") => {
            let on = match argv.get(1).map(|s| s.as_str()) {
                Some("on") | Some("1") => true,
                Some("off") | Some("0") => false,
                _ => return Err("fan cooler-boost <on|off>".into()),
            };
            let r = hw.set_cooler_boost(on).map_err(|e| e.to_string())?;
            print_report(&r)?;
            Ok(ExitCode::SUCCESS)
        }
        Some("curve") => {
            let idx: u8 = argv
                .get(1)
                .ok_or("fan curve <index 1..2> <p1,p2,p3,p4,p5,p6>")?
                .parse()
                .map_err(|_| "fan index must be 1..2".to_string())?;
            let csv = argv.get(2).ok_or("fan curve <index> <p1,p2,p3,p4,p5,p6>")?;
            let pts = parse_points(csv)?;
            let r = hw.set_fan_curve(idx, &pts).map_err(|e| e.to_string())?;
            print_report(&r)?;
            Ok(ExitCode::SUCCESS)
        }
        Some("auto") => {
            let r = hw.restore_auto_curve().map_err(|e| e.to_string())?;
            print_report(&r)?;
            Ok(ExitCode::SUCCESS)
        }
        Some("restore-msi-baseline") if argv.len() == 1 => {
            let table = load_fan_table(argv);
            let count = capability::detect(&table, &[]).fan_count
                .ok_or("MSI baseline restore needs a model with a known fan count")?;
            let baseline = msi_hw::scenario::installed_fan_baseline().map_err(|error| error.to_string())?;
            let report = hw.restore_msi_fan_baseline(&baseline, count).map_err(|error| error.to_string())?;
            print_report(&report)?;
            Ok(ExitCode::SUCCESS)
        }
        Some("show") => {
            let bus = hw.bus_mut();
            // Block 0 carries tachometers, blocks 1..3 carry duty curves.
            if let Ok(rpm) = telemetry::read_fan_tach(bus, 4) {
                let text: Vec<String> = rpm
                    .iter()
                    .enumerate()
                    .map(|(i, v)| match v {
                        Some(r) => format!("#{} {r} RPM", i + 1),
                        None => format!("#{} no signal", i + 1),
                    })
                    .collect();
                println!("tach (Get_Fan 0): {}", text.join(", "));
            }
            for idx in 1..4u8 {
                if let Ok(block) = fan::read_fan(bus, idx) {
                    println!(
                        "curve {idx}: duty {:?} raw0/7 = {:02X}/{:02X}",
                        block.points(),
                        block.opaque().0,
                        block.opaque().1
                    );
                }
            }
            println!(
                "cooler boost: {}   custom curve active: {}",
                fan::read_cooler_boost(bus).map(|c| c.enabled.to_string()).unwrap_or_else(|e| format!("unavailable ({e})")),
                fan::custom_curve_active(bus).map(|enabled| enabled.to_string()).unwrap_or_else(|e| format!("unavailable ({e})"))
            );
            Ok(ExitCode::SUCCESS)
        }
        Some("check") if argv.len() == 1 => {
            match msi_hw::fan_check::read(hw.bus_mut()).map_err(|error| error.to_string())? {
                Some(check) => {
                    println!("MSI fan check (EC 0x5B = 0x{:02X}): {}", check.raw, if check.running {
                        "running"
                    } else if check.start_requested {
                        "start requested; no fresh result confirmed"
                    } else {
                        "current firmware result"
                    });
                    if !check.running && !check.start_requested {
                        for (label, status) in [("CPU", check.cpu), ("GPU", check.gpu)] {
                            if let Some(status) = status {
                                println!("  {label} fan: {}", status.label());
                            }
                        }
                    }
                }
                None => println!("MSI fan check is not advertised by this firmware"),
            }
            Ok(ExitCode::SUCCESS)
        }
        _ => Err("fan <cooler-boost|curve|auto|restore-msi-baseline|show|check>".into()),
    }
}

fn autostart_cmd(argv: &[String]) -> Result<ExitCode, String> {
    if !cfg!(windows) {
        return Err("Autostart requires Windows".into());
    }
    match argv.first().map(|s| s.as_str()) {
        Some("on") | Some("enable") => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("opencenter.exe");
            crate::task::enable(&exe)?;
            println!("autostart enabled: {}", crate::task::task_command(&exe));
            Ok(ExitCode::SUCCESS)
        }
        Some("off") | Some("disable") => {
            crate::task::disable()?;
            println!("autostart disabled");
            Ok(ExitCode::SUCCESS)
        }
        None | Some("status") => {
            println!("autostart: {}", if crate::task::is_enabled()? { "enabled" } else { "disabled" });
            Ok(ExitCode::SUCCESS)
        }
        Some(other) => Err(format!("autostart <on|off|status>, got '{other}'")),
    }
}

fn gpu_telemetry_cmd(argv: &[String]) -> Result<ExitCode, String> {
    let interval = match argv {
        [] => None,
        [flag, seconds] if flag == "--watch" => Some(std::time::Duration::from_secs(
            seconds.parse::<u64>().ok().filter(|n| *n > 0)
                .ok_or("gpu telemetry --watch needs a positive interval in seconds")?,
        )),
        _ => return Err("gpu telemetry [--watch N]".into()),
    };
    loop {
        let readings = msi_hw::nvidia::sample().map_err(|error| error.to_string())?;
        if interval.is_some() {
            println!("--- {}", now_stamp());
        }
        if readings.is_empty() {
            println!("No NVIDIA GPU reported by NVAPI");
        }
        for reading in readings {
            println!("{}", reading.name);
            for (name, value, unit) in [
                ("Core clock", reading.core_mhz, "MHz"),
                ("Memory clock", reading.memory_mhz, "MHz"),
                ("Utilization", reading.utilization_percent.map(u32::from), "%"),
            ] {
                println!("  {name}: {}", format_reading(value, unit));
            }
        }
        match interval {
            Some(wait) => std::thread::sleep(wait),
            None => return Ok(ExitCode::SUCCESS),
        }
    }
}

fn gpu_cmd(hw: &mut Hw, argv: &[String]) -> Result<ExitCode, String> {
    let state = hw.gpu_state().map_err(|e| e.to_string())?;
    println!(
        "VGA type        : {}",
        if state.vga_type() { "discrete" } else { "integrated / hybrid" }
    );
    println!("switch pending  : {}", state.switch_pending());
    println!(
        "EC 0xD1         : 0x{:02X} (legacy discrete request {})",
        state.ec_d1,
        if state.discrete_requested() { "set" } else { "clear" }
    );

    let want = argv.iter().any(|a| a == "--discrete");
    if !want {
        println!();
        println!("add --discrete to plan the legacy discrete-GPU request (EC 0xD1)");
        return Ok(ExitCode::SUCCESS);
    }
    let confirmed = argv.iter().any(|a| a == "--confirm-gpu-switch");
    if hw.mode() == Mode::Apply && !confirmed {
        return Err(
            "refusing to change the display path without --confirm-gpu-switch: a wrong value \
             can leave the panel dark until a firmware reset"
                .into(),
        );
    }
    let r = hw.request_discrete_gpu().map_err(|e| e.to_string())?;
    print_report(&r)?;
    println!();
    println!("the vendor follows this with an S5 shutdown (shutdown /s) so the firmware");
    println!("re-trains the display path; restart the machine to apply it.");
    Ok(ExitCode::SUCCESS)
}

fn parse_points(csv: &str) -> Result<[u8; regs::limits::FAN_CURVE_POINTS], String> {
    let mut out = [0u8; regs::limits::FAN_CURVE_POINTS];
    let parts: Vec<&str> = csv
        .split([',', ';', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != regs::limits::FAN_CURVE_POINTS {
        return Err(format!(
            "expected {} comma separated duty percentages, got {}",
            regs::limits::FAN_CURVE_POINTS,
            parts.len()
        ));
    }
    for (i, p) in parts.iter().enumerate() {
        out[i] = p
            .trim()
            .parse::<u8>()
            .map_err(|_| format!("'{p}' is not a percentage"))?;
    }
    Ok(out)
}

fn power_cmd(hw: &mut Hw, argv: &[String]) -> Result<ExitCode, String> {
    let mut pl1: Option<u16> = None;
    let mut pl2: Option<u16> = None;
    let mut boost: Option<u8> = None;
    let mut thermal: Option<u8> = None;

    let mut i = 0;
    while i < argv.len() {
        let val = |i: usize| -> Result<String, String> {
            argv.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{} needs a value", argv[i]))
        };
        match argv[i].as_str() {
            "--pl1" => {
                pl1 = Some(val(i)?.parse().map_err(|_| "--pl1 must be a number")?);
                i += 2;
            }
            "--pl2" => {
                pl2 = Some(val(i)?.parse().map_err(|_| "--pl2 must be a number")?);
                i += 2;
            }
            "--pl-max" => {
                let v: u16 = val(i)?.parse().map_err(|_| "--pl-max must be a number")?;
                hw.set_pl_max(v);
                i += 2;
            }
            "--dynamic-boost" | "--boost" => {
                boost = Some(val(i)?.parse().map_err(|_| "--dynamic-boost must be a number")?);
                i += 2;
            }
            "--thermal" => {
                thermal = Some(val(i)?.parse().map_err(|_| "--thermal must be a number")?);
                i += 2;
            }
            other => return Err(format!("unexpected power argument '{other}'")),
        }
    }

    if boost.is_some_and(|watts| watts > regs::limits::DYNAMIC_BOOST_MAX_W) {
        return Err("dynamic boost must be in 0..=30 W".into());
    }
    if thermal.is_some_and(|celsius| !(regs::limits::THERMAL_TARGET_MIN..=regs::limits::THERMAL_TARGET_MAX).contains(&celsius)) {
        return Err("thermal target must be in 60..=100 °C".into());
    }
    if let (Some(a), Some(b)) = (pl1, pl2) {
        let r = hw.set_power_limits(a, b).map_err(|e| e.to_string())?;
        print_report(&r)?;
    } else if pl1.is_some() || pl2.is_some() {
        return Err("--pl1 and --pl2 must be given together".into());
    }
    if let Some(w) = boost {
        let r = hw.set_dynamic_boost(w).map_err(|e| e.to_string())?;
        print_report(&r)?;
    }
    if let Some(t) = thermal {
        let r = hw.set_thermal_target(t).map_err(|e| e.to_string())?;
        print_report(&r)?;
    }

    let state = power::read(hw.bus_mut()).map_err(|e| e.to_string())?;
    println!(
        "current: PL1 = {} W, PL2 = {} W, dynamic boost = {} W ({}), thermal target = {} °C",
        state.pl1,
        state.pl2,
        state.dynamic_boost_watts(),
        if state.dynamic_boost_enabled() { "on" } else { "off" },
        state.thermal_target
    );
    Ok(ExitCode::SUCCESS)
}

fn battery_cmd(hw: &mut Hw, argv: &[String]) -> Result<ExitCode, String> {
    if let [command, selected] = argv {
        if command == "preset" {
            let preset = battery::ChargePreset::parse(selected)
                .ok_or("Expected battery preset: mobility, balanced, or battery")?;
            let report = hw.set_charge_preset(preset).map_err(|error| error.to_string())?;
            print_report(&report)?;
            return Ok(ExitCode::SUCCESS);
        }
    }
    let mut limit: Option<u8> = None;
    let mut disable = false;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--limit" => {
                limit = Some(
                    argv.get(i + 1)
                        .ok_or("--limit needs a value")?
                        .parse()
                        .map_err(|_| "--limit must be a number")?,
                );
                i += 2;
            }
            "--disable" => {
                disable = true;
                i += 1;
            }
            other => return Err(format!("unexpected battery argument '{other}'")),
        }
    }

    let current = battery::read(hw.bus_mut()).map_err(|e| e.to_string())?;
    println!(
        "current ceiling: {}% (limit {})",
        current.percent,
        if current.enabled { "enabled" } else { "disabled" }
    );
    if let Some(pct) = limit.or_else(|| disable.then_some(100)) {
        let r = hw
            .set_charge_limit(pct, !disable)
            .map_err(|e| e.to_string())?;
        print_report(&r)?;
    }
    if let Some(os) = battery::os_status() {
        println!(
            "OS battery: {}% (AC {}, charging {})",
            os.percent, os.ac_online, os.charging
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn battery_readings_cmd() -> Result<ExitCode, String> {
    if let Some(os) = battery::os_status() {
        println!("OS battery: {}% (AC {}, charging {})", os.percent, os.ac_online, os.charging);
        println!("Remaining runtime: {}", format_reading(os.remaining_seconds, "s"));
    } else {
        println!("OS battery status unavailable");
    }
    let packs = battery::pack_readings().map_err(|error| error.to_string())?;
    if packs.is_empty() {
        println!("No active battery reported by Windows WMI");
    }
    for (index, pack) in packs.iter().enumerate() {
        println!("Battery {}:", index + 1);
        for (label, value, unit) in pack.fields() {
            println!("  {label}: {}", format_reading(value, unit));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn format_reading(value: Option<u32>, unit: &str) -> String {
    value.map_or_else(|| "unavailable".into(), |value| format!("{value} {unit}"))
}

fn taillight_cmd(hw: &mut Hw, argv: &[String]) -> Result<ExitCode, String> {
    match argv {
        [] => match hw.taillight_state().map_err(|error| error.to_string())? {
            Some(enabled) => println!("MSI taillight: {}", if enabled { "on" } else { "off" }),
            None => println!("MSI taillight unavailable on this model"),
        },
        [selected] if matches!(selected.as_str(), "on" | "off") => {
            let report = hw.set_taillight(selected == "on").map_err(|error| error.to_string())?;
            print_report(&report)?;
        }
        _ => return Err("taillight [on|off] [--apply]".into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn webcam_cmd(hw: &mut Hw, argv: &[String]) -> Result<ExitCode, String> {
    match argv {
        [] => match hw.webcam_state().map_err(|error| error.to_string())? {
            Some(enabled) => println!("MSI webcam switch: {}", if enabled { "on" } else { "off" }),
            None => println!("MSI webcam switch unavailable"),
        },
        [selected] if matches!(selected.as_str(), "on" | "off") => {
            let report = hw.set_webcam(selected == "on").map_err(|error| error.to_string())?;
            print_report(&report)?;
        }
        _ => return Err("webcam [on|off] [--apply]".into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn keyboard_cmd(hw: &mut Hw, argv: &[String]) -> Result<ExitCode, String> {
    let mut level: Option<u8> = None;
    let mut off = false;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--level" => {
                level = Some(
                    argv.get(i + 1)
                        .ok_or("--level needs a value")?
                        .parse()
                        .map_err(|_| "--level must be a number")?,
                );
                i += 2;
            }
            "--off" => {
                off = true;
                i += 1;
            }
            other => return Err(format!("unexpected keyboard argument '{other}'")),
        }
    }
    let current = keyboard::read(hw.bus_mut()).map_err(|e| e.to_string())?;
    println!(
        "current backlight: level {} ({})",
        current.level,
        if current.enabled { "on" } else { "off" }
    );
    if let Some(l) = level.or_else(|| off.then_some(current.level.min(regs::limits::BACKLIGHT_LEVEL_MAX))) {
        let r = hw.set_backlight(l, !off).map_err(|e| e.to_string())?;
        print_report(&r)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn print_report(r: &msi_hw::WriteReport) -> Result<(), String> {
    for a in &r.actions {
        println!("  {}", a.describe());
    }
    println!("{}: {}", if r.applied { "applied" } else { "dry-run" }, r.detail);
    match r.verified {
        Some(true) => println!("verify: ok"),
        Some(false) => return Err("Write verification failed: read-back did not match.".into()),
        None => {}
    }
    Ok(())
}

fn print_status(hw: &mut Hw, s: &telemetry::Snapshot) {
    println!("transport        : {}", hw.describe());
    println!(
        "ABI              : {}   firmware {}.{}",
        s.abi, s.wmi_version.0, s.wmi_version.1
    );
    if !s.ec_firmware.is_empty() {
        println!("EC firmware      : {}", s.ec_firmware);
    }
    if s.has_reading("profile") {
        println!(
            "profile          : {} (raw 0x{:02X}, capable {}, active {})",
            s.shift.profile.map(|p| p.name()).unwrap_or("unknown"),
            s.shift.raw,
            s.shift.capable,
            s.shift.active
        );
    }
    if s.has_reading("power limits") {
        println!(
            "power            : PL1 {} W, PL2 {} W, dynamic boost {} W ({}), thermal {} °C",
            s.power.pl1,
            s.power.pl2,
            s.power.dynamic_boost_watts(),
            if s.power.dynamic_boost_enabled() { "on" } else { "off" },
            s.power.thermal_target
        );
    }
    println!(
        "temperatures     : CPU {} / GPU {}",
        fmt_temp(s.temps.cpu_c),
        fmt_temp(s.temps.gpu_c)
    );
    // Only slots that actually answered are listed; a chassis is never credited
    // with a fan the tachometers did not report.
    let mut rpm: Vec<String> = Vec::new();
    for i in s.fan_presence.indices() {
        let name = match i {
            0 => "CPU",
            1 => "GPU",
            _ => "chassis",
        };
        rpm.push(match s.fan_rpm.get(i).copied().flatten() {
            Some(r) => format!("{name} {r} RPM"),
            None => format!("{name} (stopped or no signal)"),
        });
    }
    if rpm.is_empty() {
        rpm.push(format!(
            "none answered (raw {:02X?})",
            s.fan_presence.raw
        ));
    }
    println!(
        "fan speeds       : {}   [{} fan slot(s) detected]",
        rpm.join(", "),
        s.fan_presence.count
    );
    println!(
        "cooler boost     : {}   custom fan curve: {}",
        reading(s, "cooler boost", s.cooler_boost.enabled), reading(s, "custom curve", s.custom_curve)
    );
    // Block 0 is the tachometer block; blocks 1..3 carry duty curves.
    for f in s.fans.iter().filter(|f| f.index >= 1) {
        println!(
            "fan curve {}      : duty {:?} (raw 0/7 = {:02X}/{:02X})",
            f.index,
            f.points(),
            f.opaque().0,
            f.opaque().1
        );
    }
    println!(
        "curve temps      : CPU {} / GPU {}",
        reading(s, "CPU curve temperatures", format!("{:?}", s.cpu_curve_temps)),
        reading(s, "GPU curve temperatures", format!("{:?}", s.gpu_curve_temps))
    );
    if s.has_reading("keyboard backlight") {
        println!(
            "keyboard         : level {} ({})",
            s.keyboard.level,
            if s.keyboard.enabled { "on" } else { "off" }
        );
    }
    if s.has_reading("charge ceiling") {
        println!(
            "charge ceiling   : {}% (limit {})",
            s.charge.percent,
            if s.charge.enabled { "enabled" } else { "disabled" }
        );
    }
    if let Some(os) = s.os_battery {
        println!(
            "battery (OS)     : {}% AC {} charging {}",
            os.percent, os.ac_online, os.charging
        );
    }
    for warning in &s.warnings {
        println!("unavailable      : {warning}");
    }
}

fn reading(s: &telemetry::Snapshot, name: &str, value: impl ToString) -> String {
    if s.has_reading(name) { value.to_string() } else { "unavailable".into() }
}

fn load_fan_table(argv: &[String]) -> fan::FanTable {
    if let Some(path) = arg_value(argv, "--fan-table") {
        if let Ok(text) = std::fs::read_to_string(&path) {
            return fan::FanTable::parse(&text);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(text) = std::fs::read_to_string(dir.join("Fan.txt")) {
                return fan::FanTable::parse(&text);
            }
        }
    }
    fan::FanTable::default()
}

fn load_whisper_list(argv: &[String]) -> Vec<String> {
    let path = arg_value(argv, "--whisper-list").map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok().map(|exe| exe.with_file_name("WhisperModeList.txt")));
    path.and_then(|path| std::fs::read_to_string(path).ok())
        .map_or_else(Vec::new, |text| capability::parse_whisper_list(&text))
}

fn arg_value(argv: &[String], flag: &str) -> Option<String> {
    argv.iter()
        .position(|a| a == flag)
        .and_then(|i| argv.get(i + 1).cloned())
}

fn print_usage() {
    println!(
        r#"opencenter — offline MSI hardware controls (no account, no network, no telemetry)

usage:
  opencenter-cli <command> [args] [--apply]

Read-only by default: every write is printed as the exact EC offset/value pair
that would be sent. Add --apply (as Administrator) to perform it.

commands:
  status [--demo] [--json] [--watch N]   read-only snapshot; --json for scripts,
                               --watch N to poll every N seconds in-process
  probe [--ec-dump]            dump every ABI block (read-only calibration tool)
  model [--fan-table FILE] [--whisper-list FILE]  model and interface diagnostics
  profile <name>               comfort|green|eco|user|sport|powersurge|manual
  scenario                     inspect saved MSI Center 2.0 User Scenario settings
  scenario live                read the EC Shift, keyboard and fan-mode bytes
  scenario extreme-performance|balanced|silent|customize [--apply]   use saved settings (GF63 Thin 11UCX)
  fan cooler-boost <on|off>    EC 0x98 bit 7
  fan curve <idx> p1..p6       fan curve, idx 1 = CPU, 2 = GPU
  fan auto                     restore the EC's own curve (EC 0xD4 bit 7)
  fan restore-msi-baseline     restore MSI Center's captured default duties, then Auto
  fan show                     read fan blocks
  fan check                    read the MSI fan dust-check state
  power --pl1 N --pl2 N        power limits (safe ordering, needs both)
        [--pl-max N] [--dynamic-boost N] [--thermal N]
  windows-power              read Windows 11 power modes without MSI WMI
  windows-power ac|battery efficiency|balanced|performance [--apply]
  msi-schema [install <msiapcfg.dll> [--apply]]  inspect or register MSI's WMI schema
  gpu [--discrete [--confirm-gpu-switch]]   GPU / display-path state; legacy request
  gpu telemetry [--watch N]    NVIDIA utilization and clocks without MSI WMI
  autostart <on|off|status>    manage the GUI's Windows logon task
  battery [--limit N] [--disable]
  battery preset mobility|balanced|battery [--apply]
  battery readings             Windows battery rates, capacity and runtime
  keyboard [--level N] [--off]
  webcam [on|off]              MSI firmware camera switch on supported models
  taillight [on|off]           MSI chassis taillight on supported boards

safety:
  * ACPI WMI only - no kernel driver, no port I/O, no pipe, no service
  * bounds: PL1/PL2 5..pl_max W, thermal 60..100 C, boost 0..30 W,
    fan points 0..100 %, charge 50..100 %
  * every write is read back and reported as verified or mismatched"#
    );
}

fn now_stamp() -> String {
    // Seconds since the Unix epoch: no chrono, no timezone database, no network.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("t={secs}")
}

/// Machine-readable snapshot. Field names are stable; units are in the name.
pub(crate) fn json_status(s: &telemetry::Snapshot) -> String {
    use crate::json::Obj;

    let mut profile = Obj::new();
    profile
        .str("name", s.shift.profile.map(|p| p.name()).unwrap_or("unknown"))
        .num("code", s.shift.profile.map(|p| p.code() as i64).unwrap_or(-1))
        .num("raw", s.shift.raw as i64)
        .bool("capable", s.shift.capable)
        .bool("active", s.shift.active);

    let mut power = Obj::new();
    power
        .num("pl1_w", s.power.pl1 as i64)
        .num("pl2_w", s.power.pl2 as i64)
        .num("dynamic_boost_w", s.power.dynamic_boost_watts() as i64)
        .bool("dynamic_boost_enabled", s.power.dynamic_boost_enabled())
        .num("thermal_target_c", s.power.thermal_target as i64);

    let mut keyboard = Obj::new();
    keyboard
        .num("level", s.keyboard.level as i64)
        .bool("enabled", s.keyboard.enabled);

    let mut charge = Obj::new();
    charge
        .num("ceiling_percent", s.charge.percent as i64)
        .bool("limit_enabled", s.charge.enabled);

    let mut temperatures = Obj::new();
    match s.temps.cpu_c {
        Some(c) => temperatures.num("cpu_c", c as i64),
        None => temperatures.raw("cpu_c", "null"),
    };
    match s.temps.gpu_c {
        Some(c) => temperatures.num("gpu_c", c as i64),
        None => temperatures.raw("gpu_c", "null"),
    };

    let mut curve = Obj::new();
    for (key, name, values) in [
        ("cpu", "CPU curve temperatures", &s.cpu_curve_temps),
        ("gpu", "GPU curve temperatures", &s.gpu_curve_temps),
    ] {
        if s.has_reading(name) {
            curve.arr(key, values);
        } else {
            curve.raw(key, "null");
        }
    }

    let mut rpm = String::from("[");
    for (i, v) in s.fan_rpm.iter().enumerate() {
        if i > 0 {
            rpm.push(',');
        }
        match v {
            Some(r) => rpm.push_str(&r.to_string()),
            None => rpm.push_str("null"),
        }
    }
    rpm.push(']');

    let mut fans = String::from("[");
    for (i, f) in s.fans.iter().filter(|f| f.index >= 1).enumerate() {
        if i > 0 {
            fans.push(',');
        }
        let mut o = Obj::new();
        o.num("index", f.index as i64)
            .arr("curve_points", &f.points())
            .num("raw0", f.opaque().0 as i64)
            .num("raw7", f.opaque().1 as i64);
        fans.push_str(&o.finish());
    }
    fans.push(']');

    let mut root = Obj::new();
    root.num("abi_major", s.abi.major() as i64)
        .num("wmi_major", s.wmi_version.0 as i64)
        .num("wmi_minor", s.wmi_version.1 as i64)
        .str("ec_firmware", &s.ec_firmware)
        .obj("temperatures", &temperatures)
        .raw("fan_rpm", &rpm)
        .obj("curve_temps", &curve)
        .raw("fans", &fans);
    for (key, name, value) in [
        ("profile", "profile", profile.finish()),
        ("power", "power limits", power.finish()),
        ("keyboard", "keyboard backlight", keyboard.finish()),
        ("charge", "charge ceiling", charge.finish()),
        ("cooler_boost", "cooler boost", s.cooler_boost.enabled.to_string()),
        ("custom_fan_curve", "custom curve", s.custom_curve.to_string()),
    ] {
        root.raw(key, if s.has_reading(name) { &value } else { "null" });
    }
    let warnings = s.warnings.iter().map(|message| crate::json::escape(message)).collect::<Vec<_>>();
    root.raw("warnings", &format!("[{}]", warnings.join(",")));
    if let Some(os) = s.os_battery {
        let mut b = Obj::new();
        b.num("percent", os.percent as i64)
            .bool("ac_online", os.ac_online)
            .bool("charging", os.charging);
        root.obj("battery", &b);
    }
    root.finish()
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_setup_commands_never_route_demo_to_real_system_changes() {
        use super::*;

        for args in [
            ["windows-power", "ac", "performance", "--demo"],
            ["msi-schema", "install", "msiapcfg.dll", "--demo"],
        ] {
            let args = args.map(str::to_owned);
            assert!(run(&args, Mode::Apply).unwrap_err().contains("--demo"));
        }
    }

    #[test]
    fn msi_battery_presets_work_in_demo_but_windows_readings_do_not() {
        use super::*;

        let preset = ["battery", "preset", "balanced", "--demo"].map(str::to_owned);
        assert_eq!(run(&preset, Mode::Apply).unwrap(), ExitCode::SUCCESS);
        let readings = ["battery", "readings", "--demo"].map(str::to_owned);
        assert!(run(&readings, Mode::DryRun).unwrap_err().contains("--demo"));
    }

    #[test]
    fn invalid_watch_and_unverified_writes_are_errors() {
        use super::*;

        let invalid = ["status", "--demo", "--watch", "nonsense"].map(str::to_owned);
        assert!(run(&invalid, Mode::DryRun).is_err());
        let report = msi_hw::WriteReport {
            applied: true,
            actions: Vec::new(),
            verified: Some(false),
            detail: "test mismatch".into(),
        };
        assert!(print_report(&report).is_err());
    }

    #[test]
    fn status_json_uses_null_for_unavailable_hardware() {
        let mut bus = msi_hw::transport::MockBus::new(msi_hw::Abi::V3);
        let mut snapshot = msi_hw::telemetry::snapshot(&mut bus).unwrap();
        snapshot.warnings.push("charge ceiling: unsupported".into());
        let json = super::json_status(&snapshot);
        assert!(json.contains(r#""charge":null"#));
        assert!(json.contains(r#""warnings":["charge ceiling: unsupported"]"#));
    }

    #[test]
    fn json_status_is_balanced_and_has_the_expected_keys() {
        let mut bus = msi_hw::transport::MockBus::new(msi_hw::Abi::V3);
        let snap = msi_hw::telemetry::snapshot(&mut bus).unwrap();
        let s = super::json_status(&snap);

        assert!(s.starts_with('{') && s.ends_with('}'), "not an object: {s}");
        let mut depth: i32 = 0;
        let mut in_str = false;
        let mut esc = false;
        for c in s.chars() {
            if in_str {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    in_str = false;
                }
                continue;
            }
            match c {
                '"' => in_str = true,
                '{' | '[' => depth += 1,
                '}' | ']' => {
                    depth -= 1;
                    assert!(depth >= 0, "unbalanced at {c}");
                }
                _ => {}
            }
        }
        assert_eq!(depth, 0, "unbalanced JSON");
        for key in [
            "\"abi_major\"",
            "\"profile\"",
            "\"power\"",
            "\"cooler_boost\"",
            "\"fans\"",
            "\"keyboard\"",
            "\"charge\"",
        ] {
            assert!(s.contains(key), "missing {key} in {s}");
        }
        // No NaN/Infinity tokens, which are not valid JSON.
        assert!(!s.contains("NaN") && !s.contains("inf"));
    }
}

fn fmt_temp(v: Option<u8>) -> String {
    match v {
        Some(c) => format!("{c} °C"),
        None => "n/a".to_string(),
    }
}
