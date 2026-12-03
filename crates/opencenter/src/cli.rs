//! Command line front end. Read-only unless `--apply` was passed.

use msi_hw::gate::Mode;
use msi_hw::{
    battery, capability, fan, keyboard, power, profile, regs, telemetry, EcBus, Hardware,
};
use std::process::ExitCode;

type Hw = Hardware<Box<dyn EcBus>>;

fn open_bus(demo: bool) -> Box<dyn EcBus> {
    if demo {
        return Box::new(msi_hw::transport::MockBus::new(msi_hw::Abi::V3));
    }
    #[cfg(windows)]
    {
        match msi_hw::wmi::WmiAcpi::connect() {
            Ok(bus) => return Box::new(bus),
            Err(e) => {
                eprintln!("warning: {e}");
                eprintln!("warning: no hardware access, every hardware call will report unsupported");
            }
        }
    }
    Box::new(msi_hw::Unavailable::new(
        "no ACPI WMI transport on this host",
    ))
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
    let mut hw = Hardware::new(open_bus(demo), mode);

    match cmd.as_str() {
        "status" | "st" => {
            let json = argv.iter().any(|a| a == "--json");
            let watch: Option<u64> = arg_value(&argv, "--watch").and_then(|v| v.parse().ok());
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
        "model" => {
            model(&mut hw, &argv);
            Ok(ExitCode::SUCCESS)
        }
        "profile" => {
            let name = argv
                .first()
                .ok_or("profile <comfort|green|eco|user|sport|powersurge|manual>")?;
            let p = profile::Profile::parse(name).ok_or_else(|| format!("unknown profile '{name}'"))?;
            let r = hw.set_profile(p).map_err(|e| e.to_string())?;
            print_report(&r);
            Ok(ExitCode::SUCCESS)
        }
        "fan" => fan_cmd(&mut hw, &argv),
        "gpu" => gpu_cmd(&mut hw, &argv),
        "autostart" => autostart_cmd(&argv),
        "power" => power_cmd(&mut hw, &argv),
        "battery" => battery_cmd(&mut hw, &argv),
        "keyboard" => keyboard_cmd(&mut hw, &argv),
        "help" | "-h" | "--help" => {
            print_usage();
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("unknown command '{other}' (try `opencenter help`)")),
    }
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
        match note {
            Some(n) => println!("{name:<24} {param:>4}  {n}"),
            None => println!("{name:<24} {param:>4}  {hex}"),
        }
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

fn model(hw: &mut Hw, argv: &[String]) {
    let table = load_fan_table(argv);
    let whisper = load_whisper_list(argv);
    let m = capability::detect(&table, &whisper);
    println!("SystemProductName : {}", m.product_name);
    println!("fan count         : {:?}", m.fan_count);
    println!("whisper mode      : {}", m.whisper_mode);
    let caps = hw.capabilities();
    println!("ABI               : {}", caps.abi);
    println!(
        "features          : profile={} power={} fan={} cooler={} charge={} kbd={}",
        caps.profile,
        caps.power_limits,
        caps.fan_curve,
        caps.cooler_boost,
        caps.charge_limit,
        caps.keyboard_backlight
    );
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
            print_report(&r);
            Ok(ExitCode::SUCCESS)
        }
        Some("curve") => {
            let idx: u8 = argv
                .get(1)
                .ok_or("fan curve <index 1..3> <p1,p2,p3,p4,p5,p6>")?
                .parse()
                .map_err(|_| "fan index must be 1..3".to_string())?;
            let csv = argv.get(2).ok_or("fan curve <index> <p1,p2,p3,p4,p5,p6>")?;
            let pts = parse_points(csv)?;
            let r = hw.set_fan_curve(idx, &pts).map_err(|e| e.to_string())?;
            print_report(&r);
            Ok(ExitCode::SUCCESS)
        }
        Some("auto") => {
            let r = hw.restore_auto_curve().map_err(|e| e.to_string())?;
            print_report(&r);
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
                fan::read_cooler_boost(bus).map(|c| c.enabled).unwrap_or(false),
                fan::custom_curve_active(bus).unwrap_or(false)
            );
            Ok(ExitCode::SUCCESS)
        }
        _ => Err("fan <cooler-boost|curve|auto|show>".into()),
    }
}

fn autostart_cmd(argv: &[String]) -> Result<ExitCode, String> {
    use msi_hw::autostart::{self, AutostartConfig};
    let cfg = AutostartConfig::for_current_exe();
    match argv.first().map(|s| s.as_str()) {
        Some("on") | Some("enable") => {
            autostart::enable(&cfg).map_err(|e| e.to_string())?;
            println!("autostart enabled: {}", autostart::command_line(&cfg));
            Ok(ExitCode::SUCCESS)
        }
        Some("off") | Some("disable") => {
            autostart::disable(&cfg).map_err(|e| e.to_string())?;
            println!("autostart disabled");
            Ok(ExitCode::SUCCESS)
        }
        None | Some("status") => {
            match autostart::is_enabled(&cfg) {
                Ok(on) => println!("autostart: {}", if on { "enabled" } else { "disabled" }),
                Err(e) => println!("autostart: unknown ({e})"),
            }
            match autostart::current_value(&cfg) {
                Ok(Some(v)) => println!("registry: {v}"),
                Ok(None) => println!("registry: (unset)"),
                Err(e) => println!("registry: unreadable ({e})"),
            }
            println!("would write: {}", autostart::command_line(&cfg));
            Ok(ExitCode::SUCCESS)
        }
        Some(other) => Err(format!("autostart <on|off|status>, got '{other}'")),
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
    print_report(&r);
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

    if let (Some(a), Some(b)) = (pl1, pl2) {
        let r = hw.set_power_limits(a, b).map_err(|e| e.to_string())?;
        print_report(&r);
    } else if pl1.is_some() || pl2.is_some() {
        return Err("--pl1 and --pl2 must be given together".into());
    }
    if let Some(w) = boost {
        let r = hw.set_dynamic_boost(w).map_err(|e| e.to_string())?;
        print_report(&r);
    }
    if let Some(t) = thermal {
        let r = hw.set_thermal_target(t).map_err(|e| e.to_string())?;
        print_report(&r);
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
    if let Some(pct) = limit {
        let r = hw
            .set_charge_limit(pct, !disable)
            .map_err(|e| e.to_string())?;
        print_report(&r);
    }
    if let Some(os) = battery::os_status() {
        println!(
            "OS battery: {}% (AC {}, charging {})",
            os.percent, os.ac_online, os.charging
        );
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
    if let Some(l) = level {
        let r = hw.set_backlight(l, !off).map_err(|e| e.to_string())?;
        print_report(&r);
    }
    Ok(ExitCode::SUCCESS)
}

fn print_report(r: &msi_hw::WriteReport) {
    for a in &r.actions {
        println!("  {}", a.describe());
    }
    println!("{}: {}", if r.applied { "applied" } else { "dry-run" }, r.detail);
    match r.verified {
        Some(true) => println!("verify: ok"),
        Some(false) => println!("verify: MISMATCH"),
        None => {}
    }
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
    println!(
        "profile          : {} (raw 0x{:02X}, capable {}, active {})",
        s.shift
            .profile
            .map(|p| p.name().to_string())
            .unwrap_or_else(|| "unknown".into()),
        s.shift.raw,
        s.shift.capable,
        s.shift.active
    );
    println!(
        "power            : PL1 {} W, PL2 {} W, dynamic boost {} W ({}), thermal {} °C",
        s.power.pl1,
        s.power.pl2,
        s.power.dynamic_boost_watts(),
        if s.power.dynamic_boost_enabled() { "on" } else { "off" },
        s.power.thermal_target
    );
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
        s.cooler_boost.enabled, s.custom_curve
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
        "curve temps      : cpu {:?} / gpu {:?}",
        s.cpu_curve_temps, s.gpu_curve_temps
    );
    println!(
        "keyboard         : level {} ({})",
        s.keyboard.level,
        if s.keyboard.enabled { "on" } else { "off" }
    );
    println!(
        "charge ceiling   : {}% (limit {})",
        s.charge.percent,
        if s.charge.enabled { "enabled" } else { "disabled" }
    );
    if let Some(os) = s.os_battery {
        println!(
            "battery (OS)     : {}% AC {} charging {}",
            os.percent, os.ac_online, os.charging
        );
    }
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
    if let Some(path) = arg_value(argv, "--whisper-list") {
        if let Ok(text) = std::fs::read_to_string(&path) {
            return capability::parse_whisper_list(&text);
        }
    }
    Vec::new()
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
  opencenter                    open the window (Windows build with the gui feature)
  opencenter <command> [args] [--apply]

Read-only by default: every write is printed as the exact EC offset/value pair
that would be sent. Add --apply (as Administrator) to perform it.

commands:
  status [--demo] [--json] [--watch N]   read-only snapshot; --json for scripts,
                               --watch N to poll every N seconds in-process
  probe [--ec-dump]            dump every ABI block (read-only calibration tool)
  model [--fan-table FILE]     model detection and capability flags
  profile <name>               comfort|green|eco|user|sport|powersurge|manual
  fan cooler-boost <on|off>    EC 0x98 bit 7
  fan curve <idx> p1..p6       fan curve, idx 1 = CPU, 2 = GPU, 3 = third fan
  fan auto                     restore the EC's own curve (EC 0xD4 bit 7)
  fan show                     read fan blocks
  power --pl1 N --pl2 N        power limits (safe ordering, needs both)
        [--pl-max N] [--dynamic-boost N] [--thermal N]
  gpu [--discrete [--confirm-gpu-switch]]   GPU / display-path state; legacy request
  autostart <on|off|status>    start with Windows (per-user, HKCU Run key)
  battery [--limit N] [--disable]
  keyboard [--level N] [--off]

  --gui                        open the window (Windows build with the gui feature);
                               live temperature/fan charts plus the tray tooltip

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
    curve.arr("cpu", &s.cpu_curve_temps).arr("gpu", &s.gpu_curve_temps);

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
        .obj("profile", &profile)
        .obj("power", &power)
        .obj("temperatures", &temperatures)
        .raw("fan_rpm", &rpm)
        .obj("curve_temps", &curve)
        .bool("cooler_boost", s.cooler_boost.enabled)
        .bool("custom_fan_curve", s.custom_curve)
        .raw("fans", &fans)
        .obj("keyboard", &keyboard)
        .obj("charge", &charge);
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
