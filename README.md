# OpenCenter

A lightweight, fully offline replacement for the hardware-control half of
**MSI Center 2.0.76.0**, written in Rust.

Built from a static reverse engineering pass over the official package
(`MSI-Center.zip` → Inno Setup → `AppX` bundle → `DCv2/` → nested SDK installer).
Every register, WMI method name, data length and privilege requirement is traced
to a decompiled call site — see [`docs/re/REVERSE_ENGINEERING_SPEC.md`](docs/re/REVERSE_ENGINEERING_SPEC.md).

> **No account. No network. No telemetry. No updater. No kernel driver. No service.**

---

## Install

Download **`OpenCenter-1.0.0-setup.exe`** from the release page and run it.

* installs to `%PROGRAMFILES%\OpenCenter`, one `opencenter.exe`, no third-party DLLs;
* components: desktop shortcut, Start-menu entries, and **“Start OpenCenter when
  Windows starts”** (default on — registered as a logon **scheduled task** with
  `RunLevel=Highest`, so it starts elevated with no UAC prompt, minimised to the tray);
* silent install: `OpenCenter-1.0.0-setup.exe /S`, custom directory: `… /S /D=C:\Tools\OpenCenter`;
* uninstall keeps `%APPDATA%\OpenCenter\settings.ini` so your preferences survive;
* the window runs **elevated** (the ACPI WMI methods are not reachable from a filtered
  token). The same toggle lives in Settings → Startup;
* the console binary `opencenter-cli.exe` is installed alongside for scripting and is
  never needed for normal use.

**GUI first.** Double-clicking `opencenter.exe` opens the window. The CLI is the same
binary with a subcommand — `opencenter status`, `opencenter --help`. If you only ever
click the icon, you never need the terminal.

---

## Which interface it uses

MSI laptops do not all expose the same ACPI surface, so the app probes and picks:

| Transport | What it is | Selected when |
|---|---|---|
| `ACPI WMI v2 / v3` | class `MSI_ACPI` in `root\WMI`, method table (`GetData`/`SetData`/`GetFan`/`GetTemperature`…), `Package_32`/`Package_64` buffers | `Get_WMI` answers and reports ABI ≥ 2 |
| `legacy property interface` | classes `MSI_System`, `MSI_AP`, `MSI_CPU`, `MSI_VGA`, `MSI_Device`, `MSI_Software`, addressed by instance ordinal | `SELECT * FROM MSI_AP` returns rows and `MSI_ACPI` is absent |

That is the vendor's own order of preference (`MSIAPService/Service1.cs:524`, `:790`).
The status bar always names the transport in use, and anything the chosen transport
cannot serve is listed under **“N feature(s) unavailable”** rather than shown as a
fabricated zero. On the legacy interface temperatures, fan RPM, fan curves and the
performance profile work; power limits, Cooler Boost, the charge ceiling and the
backlight are reported as unavailable because the vendor drives those through EC
access that needs a kernel driver (`findings/v1-interface.md`).

## Troubleshooting

Open **Settings → Diagnostics → Show diagnostics**. It prints the transport it chose,
whether the process is elevated, the exact HRESULT of every failed call, and a live
inventory of every `MSI_*` class in `root\WMI` with its instance count. Typical causes:

| Symptom | Meaning |
|---|---|
| `handshake failed (0x80070005 access denied)` | not elevated — the app must run as administrator |
| `class lookup failed (0x80041010 invalid class)` | this firmware has no `MSI_ACPI`; the legacy probe takes over |
| `instance query failed (0x80041002)` | the class exists but exposes no instances |
| `namespace connection failed (0x8004100E)` | the WMI service itself is unhealthy |
| `no ACPI interface` | neither transport answered — the machine is not an MSI notebook, or WMI is disabled |

No MSI service is required. The WMI classes come from the firmware (ACPI `PNP0C14`),
not from MSI's services; MSI's services are only a broker so *their* UI can run
unelevated. OpenCenter asks for elevation instead, which is why it has no service, no
pipe and no driver to install.

## What it does

| Feature | Mechanism (verified) | CLI |
|---|---|---|
| Performance profile | `Set_Data(0xD2)`, `0xC0 \| code` | `profile <name>` |
| Power limits (TDP) | `Set_Data(0x50/0x51)` with the vendor's safe ordering | `power --pl1 N --pl2 N` |
| Dynamic boost | `Set_Data(0x60, w \| 0x80)` | `power --dynamic-boost N` |
| Thermal target | `Set_Data(0x61)` | `power --thermal N` |
| Cooler Boost | `EC 0x98` bit 7, read-modify-write | `fan cooler-boost on\|off` |
| Fan curve (custom) | `Get_Fan` → bytes 1..6 → `Set_Fan` → `EC 0xD4` bit 7 | `fan curve 1 30,40,50,60,80,95` |
| Back to EC curve | `EC 0xD4` bit 7 cleared | `fan auto` |
| Battery charge ceiling | `EC 0xD7` bits 6:0 = %, bit 7 = enable | `battery --limit 80` |
| Keyboard backlight | `EC 0xD3` bit 7 = on, bits 6:0 = level | `keyboard --level 100` |
| CPU / GPU temperature | `Get_Temperature(0)[0]`, `[1]` | `status` |
| Fan RPM (all fans) | `Get_Fan(0)` 16-bit tachs, `RPM = 480 000 / count` | `status` |
| Fan-curve temperature breakpoints | `Get_Temperature(1\|2)` | `status` |
| GPU / display-path state | `Get_Device(1)[0]` bit6, `Get_AP(0)[1]` bit1 | `gpu` |
| Legacy discrete-GPU request | `Set_Data(0xD1, (old & 0xFC) \| 0x01)` | `gpu --discrete` |
| Battery % / AC | `GetSystemPowerStatus` | `status` |

Transport: `root\WMI` → `MSI_ACPI.InstanceName='ACPI\PNP0C14\0_0'` with the
`Package_32` / `Package_64` embedded parameter objects — the interface the vendor
itself uses. Nothing else is opened.

Readout is real, not raw bytes: the index→quantity mapping, the tach arithmetic and
the curve layout are all traced to decompiled call sites (see spec §3.1 and §4.5).

Explicitly **not** implemented (see spec §9): the three-mode MUX (UEFI variable
`MsiDCVarData`, needs a service + forced shutdown), per-key RGB, Whisper Mode (it is
NVAPI, not EC), EC page banking, and every cloud feature.

---

## The window (`--gui`)

One 880×700 window, a system-tray icon whose tooltip carries live temperatures, and
nothing else running in the background. Layout:

```
┌ OpenCenter ──────────── ABI 3 · Titan GT77HX 13VI · 4 fans ──────── [ ] allow writes ┐
│ ┌─────────┐ ┌─────────┐ ┌──────────┐ ┌──────────┐ ┌─────────┐ ┌──────────┐ │
│ │ CPU     │ │ GPU     │ │ CPU fan  │ │ GPU fan  │ │ CPUload │ │ profile  │ │
│ │  65 °C  │ │  58 °C  │ │ 2400 RPM │ │ 1797 RPM │ │   12 %  │ │ comfort  │ │
│ └─────────┘ └─────────┘ └──────────┘ └──────────┘ └─────────┘ └──────────┘ │
│ Temperature                                                              │
│  100° ┤                                              ╭────╮               │
│   20° ┴──────────────────────────────────────────────╯    ╰──────         │
│                                    CPU ─ GPU              last 180 s      │
│ Fan speed                                                                │
│ 3000  ┤        ╭──────────────────────────────────────────                │
│    0  ┴────────╯                                       CPU ─ GPU          │
│ ▸ Details   EC firmware · PL1/PL2 · boost · thermal · charge · curves      │
├──────────────────────────┬───────────────────────────────────────────────┤
│ Performance profile      │  side controls                                 │
│ Fan · curve · Cooler     │  (unchanged, everything dry-run by default)    │
│ Power · PL1/PL2 · boost  │                                                │
│ Battery · backlight      │                                                │
└──────────────────────────┴───────────────────────────────────────────────┘
```

* Values are sampled once a second and kept for 180 s; the two charts auto-scale
  (`max+10 °C`, `max RPM × 1.15`).
* Temperatures are colour-coded against the vendor's default 87 °C thermal target.
* The charts are painted with `egui::Painter` — **no plotting crate**, so the GUI
  dependency list stays `egui` + `eframe` and nothing else.
* Tray icon: double-click restores (or hides) the window; the tooltip carries
  `CPU 65°C GPU 58°C — fans 2400 / 1797 RPM` on every sample.
* Seven tabs, so every implemented control is reachable without a terminal:
  **Monitor** (cards, charts, raw ACPI detail) · **Cooling** (Cooler Boost, six-point
  curve per fan with the EC's temperature breakpoints, fan inventory and count
  override) · **Power** (profile, PL1/PL2, dynamic boost, thermal target) ·
  **Battery** (ceiling with 60/80/100 presets, OS battery state) · **Input**
  (backlight level and on/off) · **GPU** (display-path state, legacy discrete
  request behind a confirmation) · **Settings** (start with Windows, start
  minimised, poll interval, model/capability info, raw-block dump, copy status as
  JSON, version, settings-file location).
* Preferences persist in `%APPDATA%\OpenCenter\settings.ini`; window size, poll
  interval, fan-count override and the last fan tab are remembered.
* Launching a second copy focuses the running window instead of competing for the EC.

---

## Safety model

1. **Read-only by default.** `Mode::DryRun` is a bus wrapper
   ([`gate.rs`](crates/msi-hw/src/gate.rs)): reads pass through, writes are
   recorded and dropped. Because the wrapper is a bus, the *real* codec code runs
   in both modes — a dry run exercises the real read-modify-write reads, the real
   ordering and the real bounds checks.
2. **`--apply` is required**, and the process must be elevated (ACPI WMI method
   invocation is restricted to administrators; the vendor hides this behind a
   `LocalSystem` service with a pipe any local user could talk to).
3. **Bounds before the EC.** PL1/PL2 5…`pl_max` W, thermal target 60…100 °C,
   dynamic boost 0…30 W, fan points 0…100 %, charge ceiling 50…100 %,
   backlight 0…100, profile only one of the seven traced codes.
4. **Read-modify-write, never blind write.** Cooler Boost, the fan-curve flag and
   the profile byte preserve unrelated bits exactly as the vendor code does.
5. **Verified, not assumed.** After an apply the value is read back through the
   same block and reported `verify: ok` or `verify: MISMATCH` — a WMI return code
   alone is never treated as success.
6. **No kernel driver.** `KernCoreLib64.Sys` (port I/O + physical memory) is
   deliberately not used; machines whose `MSI_ACPI` reports ABI < 2 are reported
   as unsupported instead of falling back to it.

---

## Build

Requirements: Rust (stable), and for the Windows target a mingw-w64 toolchain
(`x86_64-w64-mingw32-gcc`) or MSVC.

```bash
# native check + the full transfer/protocol test suite
cargo test

# Windows executable, CLI only (~350 KB, no GUI dependencies)
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu

# Windows executable with the egui window + tray icon
cargo build --release --target x86_64-pc-windows-gnu --features gui
```

Output: `target/x86_64-pc-windows-gnu/release/opencenter.exe`.
It is a single portable executable — no installer, no service, no registry keys,
no files written at runtime.

Optional data files, read from next to the executable if present:

* `Fan.txt` — the vendor's `"<model>:<fan count>"` table (drives the fan-count
  hint in `opencenter model`). Format is documented in the spec §6.
* `WhisperModeList.txt` — comma separated model codes.

Neither is required; without them the tool assumes 2 fans and reports whisper
mode as unsupported.

---

## Usage

```text
opencenter status [--demo] [--json] [--watch N]   full read-only snapshot
opencenter probe [--ec-dump]        dump every ABI block (read-only calibration)
opencenter model                    SystemProductName + capability flags
opencenter profile sport            performance profile
opencenter fan cooler-boost on      Cooler Boost
opencenter fan curve 1 30,40,50,60,80,95
opencenter fan auto                 back to the EC's own curve
opencenter power --pl1 60 --pl2 90
opencenter power --dynamic-boost 25 --thermal 87
opencenter battery --limit 80
opencenter keyboard --level 100
opencenter gpu [--discrete]         display-path state / legacy discrete request
opencenter --gui                    window + system tray icon
```

`--demo` swaps the transport for the in-memory mock so the whole control surface
can be exercised on any machine:

```console
$ opencenter profile sport --demo
  EC 0xD2 (performance profile) <- 0xC4
dry-run: would write 0xC4 to EC 0xD2 (1 write(s) suppressed)

$ opencenter power --pl1 60 --pl2 90 --demo
  EC 0x50 (PL1) <- 0x37
  EC 0x51 (PL2) <- 0x5A
  EC 0x50 (PL1) <- 0x3C
dry-run: would write EC 0x50=0x37, EC 0x51=0x5A, EC 0x50=0x3C (3 suppressed)
```

---

## Layout

```
crates/msi-hw/            hardware abstraction library (no UI, no unsafe except wmi.rs)
  src/regs.rs             every traced EC offset, method index and ABI data length
  src/transport.rs        EcBus trait + in-memory MockBus used by the tests
  src/wmi.rs              COM/WMI transport (root\WMI → MSI_ACPI, Package_32/64)
  src/gate.rs             dry-run/apply wrapper, action log, ABI guard
  src/profile.rs          shift mode codec      (EC 0xD2)
  src/power.rs            PL1/PL2/boost/thermal (EC 0x50,0x51,0x60,0x61)
  src/fan.rs              cooler boost, fan curve, Fan.txt table (EC 0x98,0xD4)
  src/battery.rs          charge ceiling + OS battery (EC 0xD7)
  src/keyboard.rs         backlight (EC 0xD3)
  src/capability.rs       model gating, ABI→capabilities
  src/telemetry.rs        snapshot, CPU/GPU °C, fan RPM, curve temps, probe
  src/gpu.rs              GPU / display-path state, legacy EC 0xD1 request
  src/wire.rs             Package_32/64 request encoding + reply flag handling
  tests/codec.rs          22 protocol/serialization tests
crates/opencenter/        CLI (+ optional egui window and tray icon)
```

---

## Zero-telemetry verification

See [`VERIFICATION.md`](VERIFICATION.md) for the reproducible audit: the resolved
dependency tree, the imported DLL list of the release binary, and the source
grep for URLs/sockets.

Short version:

* dependencies: `windows` (system API bindings) and, for the GUI feature only,
  `eframe`/`egui`. Nothing else — the charts and the JSON writer are hand-written.
* release binary imports: `KERNEL32`, `advapi32`, `msvcrt`, `ntdll`, `ole32`,
  `oleaut32` (GUI build adds `gdi32`, `user32`, `dwmapi`, `opengl32`, …).
* **no `winhttp`, `wininet`, `ws2_32`, `urlmon`, `dnsapi`** — verified by parsing
  the executable's import table.

---

## License / provenance

The reverse engineering artifacts (decompiled code, strings) are not redistributed
here; only the resulting constants and protocol knowledge, each cited to a call
site. Vendor data files (`Fan.txt`, `WhisperModeList.txt`) are read at runtime
from a user-provided copy and never bundled.
