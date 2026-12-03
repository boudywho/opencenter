# OpenCenter

> **Experimental:** OpenCenter is still being tested across MSI laptop models and
> firmware versions. If anything goes wrong, copy the exact error and
> [open a new GitHub issue](https://github.com/boudywho/opencenter/issues/new).
> Include your MSI model, Windows and OpenCenter versions, and the steps that
> triggered the issue. If the app opens, go to **Settings → Diagnostics → Show
> diagnostics → Save diagnostics file…**, then review and attach the report. If
> the app cannot open, copy the startup error and check
> `%LOCALAPPDATA%\OpenCenter\logs\opencenter.log` for details.

A Rust replacement for the local laptop hardware controls in **MSI Center 2.0.76.0**.
Available controls depend on the laptop's firmware and are listed in the app.

Built from a static reverse engineering pass over the official package
(`MSI-Center.zip` → Inno Setup → `AppX` bundle → `DCv2/` → nested SDK installer).
Every register, WMI method name, data length and privilege requirement is traced
to a decompiled call site — see [`docs/re/REVERSE_ENGINEERING_SPEC.md`](docs/re/REVERSE_ENGINEERING_SPEC.md).

> **No account. No network. No telemetry. No updater. No kernel driver. No service.**

---

## Install

Run the [OpenCenter installer](https://github.com/boudywho/opencenter/releases)
on an Intel or AMD PC with **x64 Windows 10 or 11**.
Setup works offline and installs both executables in `%ProgramFiles%\OpenCenter`.
It requires no Rust toolchain, MSI Center/SDK, .NET, VC++ Redistributable, or WebView2.
The GUI uses Windows' Direct3D 12 stack and can select the inbox software adapter when
it is available. If Windows cannot initialize graphics, OpenCenter displays an error
and records it in `%LOCALAPPDATA%\OpenCenter\logs\opencenter.log`.

* Launch **OpenCenter** from the Start menu and approve the Windows administrator prompt.
  The console is optional: run `opencenter-cli status` from an administrator terminal.
* Autostart is opt-in in **Settings → Startup**. It uses one logon task for the
  administrator account that enables it. A normal upgrade preserves the existing task.
* For unattended setup use `/S`. Close the GUI and CLI before upgrade or uninstall.
  Uninstall preserves settings and user-supplied files such as `Fan.txt`.
* Windows supplies WMI. Some MSI laptops also need the vendor's WMI **schema**
  registered before Windows exposes their firmware methods. OpenCenter can provision
  just that component from an audited, user-supplied DLL. See
  [MSI schema setup](installer/README.md#msi-wmi-schema-on-clean-windows).

---

## Which interface it uses

MSI laptops do not all expose the same ACPI surface, so the app probes and picks:

| Transport | What it is | Selected when |
|---|---|---|
| `ACPI WMI v2 / v3` | class `MSI_ACPI` in `root\WMI`, method table (`GetData`/`SetData`/`GetFan`/`GetTemperature`…), `Package_32`/`Package_64` buffers | `Get_WMI` answers and reports ABI ≥ 2 |
| `legacy property interface` | classes `MSI_System`, `MSI_AP`, `MSI_CPU`, `MSI_VGA`, `MSI_Device`, `MSI_Software`, addressed by instance ordinal | `SELECT * FROM MSI_AP` returns rows after the modern connection fails |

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
| `handshake failed (0x80070005 or 0x80041003 access denied)` | Windows denied the hardware method; check the separately reported elevation state and the failing operation |
| `class lookup failed (0x80041010 invalid class)` | this firmware has no `MSI_ACPI`; the legacy probe takes over |
| `instance query failed (0x80041002)` | the class exists but exposes no instances |
| `namespace connection failed (0x8004100E)` | the WMI service itself is unhealthy |
| `no ACPI interface` | neither transport answered; the diagnostics distinguish missing MSI classes from WMI connection or query failures |

A running WMI service and a `PNP0C14` device only confirm that the Windows ACPI
WMI mapper is present. If `root\WMI` opens but Windows reports `MSI_ACPI` and
`MSI_AP` as missing or invalid classes, check **MSI schema** in Diagnostics.
If the schema is configured and neither hardware probe works, the firmware
interface remains unverified. Restarting WMI alone does not install the schema.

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
| MSI battery presets | Mobility, Balanced, and Best for Battery set 100%, 80%, and 60% while preserving the current enable bit | `battery preset balanced` |
| Battery details | The same Windows provider readings used by MSI Battery Calibration: remaining runtime, charge/discharge rates and capacity | `battery readings` |
| Webcam switch | MSI's firmware toggle, offered only when the ACPI device block reports support | `webcam [on\|off]` |
| Chassis taillight | Uses MSI's baseboard and product rules and preserves the other lighting bits on the firmware byte | `taillight [on\|off]` |
| NVIDIA clocks and utilization | Uses the NVIDIA driver interface called by MSI Center's Monitor module | `gpu telemetry [--watch N]` |
| Saved MSI User Scenario policy | Read-only view of registry values from an existing MSI Center 2.0 installation | `scenario` |
| Apply saved MSI preset settings | On GF63 Thin 11UCX, apply saved Extreme Performance, Balanced, Silent or User/Customize with supported fan policy and Windows preferences | `scenario silent --apply` |
| Restore MSI's captured fan curves | Uses the existing MSI Center baseline for a matching EC revision and known one- or two-fan model, then selects Auto | `fan restore-msi-baseline` |
| MSI fan dust-check status | Reads firmware-advertised state and per-fan result without starting a check | `fan check` |
| Keyboard backlight | `EC 0xD3` bit 7 = on, bits 6:0 = level | `keyboard --level 100` |
| CPU / GPU temperature | `Get_Temperature(0)[0]`, `[1]` | `status` |
| Fan RPM (all fans) | `Get_Fan(0)` 16-bit tachs, `RPM = 480 000 / count` | `status` |
| Fan-curve temperature breakpoints | `Get_Temperature(1\|2)` | `status` |
| GPU / display-path state | `Get_Device(1)[0]` bit6, `Get_AP(0)[1]` bit1 | `gpu` |
| Legacy discrete-GPU request | `Set_Data(0xD1, (old & 0xFC) \| 0x01)`, requires the modern firmware capability bit and explicit confirmation | `gpu --discrete --confirm-gpu-switch` |
| Battery % / AC | `GetSystemPowerStatus` | `status` |

The modern transport discovers the `MSI_ACPI` instance in `root\WMI` and uses
`Package_32` / `Package_64` for parameterized calls. The old literal instance path is
a fallback.

Readout is real, not raw bytes: the index→quantity mapping, the tach arithmetic and
the curve layout are all traced to decompiled call sites (see spec §3.1 and §4.5).

Explicitly **not** implemented (see spec §9): the three-mode MUX (UEFI variable
`MsiDCVarData`, needs a service + forced shutdown), per-key RGB, Whisper Mode (it is
NVAPI, not EC), EC page banking, and every cloud feature.

---

## The window (`opencenter.exe`)

The main window uses a left sidebar and a hardware status bar. The Overview
page includes these readings when available:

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
* The charts are painted with `egui::Painter`; eframe renders the window through
  wgpu's Direct3D 12 backend.
* Minimize or close the window to the notification area (including **Hidden Icons**).
  Left-click the icon to hide or restore; right-click for **Open/Hide** or **Exit**.
  The tooltip shows live temperatures and fan RPM when available.
* The sidebar includes **Overview** (cards, charts, raw ACPI detail) ·
  **Cooling** (Cooler Boost, six-point
  curve per fan with the EC's temperature breakpoints, fan inventory and count
  override) · **User Scenario** (MSI firmware profile, PL1/PL2, dynamic boost,
  thermal target, and separate Windows power preferences) ·
  **Battery** (ceiling with 60/80/100 presets, OS battery state) · **Keyboard**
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
3. **Bounds before the EC.** PL1/PL2 5…`pl_max` W, at most 255 W and PL1 ≤ PL2;
   thermal target 60…100 °C,
   dynamic boost 0…30 W, fan points 0…100 %, charge ceiling 50…100 %,
   backlight 0…100, profile only one of the seven traced codes.
4. **Firmware checks before writes.** Writes require reachable controls; custom
   fan-curve writes are limited to CPU/GPU indices 1 and 2. Shift profile changes
   require the capability bit and engage the requested profile.
5. **Verified, not assumed.** After an apply the value is read back through the
   same block and reported `verify: ok` or `verify: MISMATCH` — a WMI return code
   alone is never treated as success.
6. **No kernel driver.** `KernCoreLib64.Sys` (port I/O + physical memory) is
   deliberately not used; machines whose `MSI_ACPI` reports ABI < 2 are reported
   as unsupported instead of falling back to it.

---

## Build

Release packaging on Linux: Rust 1.88 or later, the `x86_64-pc-windows-gnu` Rust
target, MinGW-w64 compiler and binutils, Python 3, and NSIS 3.x.

```bash
# native check + the full transfer/protocol test suite
cargo test --locked --workspace --all-features

rustup target add x86_64-pc-windows-gnu
bash scripts/build-installer.sh
```

Output: `dist/OpenCenter-1.2.3-setup.exe` plus the two standalone executables.

Optional data files, read from next to the executable if present:

* `Fan.txt` — the vendor's `"<model>:<fan count>"` table (drives the fan-count
  hint in `opencenter model`). Format is documented in the spec §6.
* `WhisperModeList.txt` — comma separated model codes.

Neither is required. Tachometer readings work without a vendor fan table. A fan
without a tach signal may be stopped; the observed count is not a physical inventory.

---

## Usage

```text
opencenter-cli status [--demo] [--json] [--watch N]
opencenter-cli probe [--ec-dump]
opencenter-cli model
opencenter-cli profile sport
opencenter-cli fan cooler-boost on
opencenter-cli fan curve 1 30,40,50,60,80,95
opencenter-cli fan auto
opencenter-cli power --pl1 60 --pl2 90
opencenter-cli power --dynamic-boost 25 --thermal 87
opencenter-cli windows-power
opencenter-cli windows-power ac performance --apply
opencenter-cli msi-schema
opencenter-cli battery --limit 80
opencenter-cli keyboard --level 100
opencenter-cli gpu
```

`--demo` swaps the transport for the in-memory mock so the whole control surface
can be exercised on any machine:

```console
$ opencenter-cli profile sport --demo
  EC 0xD2 (performance profile) <- 0xC4
dry-run: would write 0xC4 to EC 0xD2 (1 write(s) suppressed)

$ opencenter-cli power --pl1 60 --pl2 90 --demo
  EC 0x50 (PL1) <- 0x2D
  EC 0x51 (PL2) <- 0x5A
  EC 0x50 (PL1) <- 0x3C
dry-run: would write EC 0x50=0x2D, EC 0x51=0x5A, EC 0x50=0x3C (3 suppressed)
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

See [`VERIFICATION.md`](VERIFICATION.md) for the checks run on the Windows
payloads, and the clean-Windows and real-hardware checks still needed.

---

## License / provenance

The reverse engineering artifacts (decompiled code, strings) are not redistributed
here; only the resulting constants and protocol knowledge, each cited to a call
site. Vendor data files (`Fan.txt`, `WhisperModeList.txt`) are read at runtime
from a user-provided copy and never bundled.
