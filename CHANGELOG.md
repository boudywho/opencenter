# Changelog

All notable changes to OpenCenter. Versioning follows [SemVer](https://semver.org/).

## 1.2.3 — 2026-12-03

* Use Open Dial for the app, taskbar, notification area, installer, and uninstaller.
* Includes the sidebar, Windows tray behavior, MSI WMI connection fixes, and
  optional offline schema provisioning from the 1.2.0–1.2.2 development builds.

## 1.2.2 — Unreleased

* Move navigation to the sidebar and show MSI firmware controls first under
  User Scenario. Windows power preferences are labeled separately.
* Minimize or close to the tray; left-click to hide or restore, right-click for
  the native Open/Hide and Exit menu.
* Recognize the GF63 Thin 11UCX's one-fan layout from MSI's model table even
  without a local `Fan.txt`.

## 1.2.1 — Unreleased

* Configure local WMI proxies to authenticate and impersonate the existing
  caller, for both firmware method calls and instance enumeration. Diagnostics
  distinguish a proxy setup failure from a provider denial without inferring elevation.

## 1.2.0 — Unreleased

* Support offline provisioning of the audited MSI WMI schema without installing
  MSI Center or its services. Diagnostics distinguish missing classes from empty
  classes and include the firmware identity and WMI schema status.
* Add independent Windows 11 power modes for AC and battery. CPU load and the
  Windows battery readout remain available when MSI hardware is unavailable.

## 1.1.3 — 2026-12-03

### Changed

* Offline x64 Windows setup installs both executables in Program Files and
  checks their runtime DLLs at build time. Autostart is an opt-in logon task
  shared by Settings and the CLI. Uninstall preserves user-supplied files.
* The GUI uses Direct3D 12 and can select the inbox Windows software adapter.
  Startup failures show a Windows dialog and are written to the local log.

### Fixed

* Both front ends decode the flagged WMI handshake and fall back to the legacy
  property interface. A failed namespace connection can recover a stopped WMI
  service, and GUI repair reconnects without requiring a restart.
* Invalid power limit pairs and unverified fan-curve indices are rejected before
  any writes. Read-back mismatches now fail CLI commands.
* Fixed legacy fan RPM byte order, idle GUI refresh, duplicate window launches,
  and per-request WMI allocations. Missing hardware readings are shown as
  unavailable and exported as JSON `null` where applicable.

## 1.1.2 — 2026-12-03

Makes the app work inside a GUI process, and adds local-only diagnostics.

### Fixed

* **"no ACPI interface" on machines that have one** — `COM initialisation failed
  (0x80010106 COM apartment conflict)`. The transports demanded a multithreaded
  apartment, but `winit`/`eframe` initialises COM as an **STA** (OLE drag-and-drop)
  before the window's constructor runs, so every transport and the inventory failed on
  the same conflict. COM is now initialised through `crates/msi-hw/src/com.rs`, which
  accepts whatever apartment the host already chose (synchronous WMI calls are legal from
  an STA), only uninitialises when it was the one that initialised, and reports the
  apartment in diagnostics.
* The error text for a genuine COM failure is unchanged; only a *conflict* is now
  treated as success, and `RPC_E_CHANGED_MODE` can never again masquerade as "not
  installed".

### Added

* **Prerequisite check and repair** (`msi-hw/src/prereq.rs`): WMI service state via SCM,
  the `ACPI\PNP0C14` device nodes from the registry, elevation, and the real OS build
  from `RtlGetVersion`. `Repair` may only start a stopped `Winmgmt` — it never installs,
  downloads or writes the registry.
* **Local diagnostics log** (`src/diaglog.rs`): append-only
  `%LOCALAPPDATA%\OpenCenter\logs\opencenter.log` (1 MiB rotation), recording startup,
  transport choice, every write with its verification result, repairs and failures.
  No network code exists in the binary; nothing is uploaded. *Save diagnostics file…*
  writes one plain-text bundle (prerequisites + connection attempts + WMI inventory +
  log tail) the user can read and share.
* Settings → Diagnostics gained **Check prerequisites**, **Repair**, **Show diagnostics**
  and **Save diagnostics file…**.

## 1.1.1 — 2026-12-03

Fixes a startup failure introduced in 1.1.0.

### Fixed

* **"The application has failed to start because its side-by-side configuration is
  incorrect" (ERROR_SXS_CANT_GEN_ACTCTX, 14001).** The embedded manifest declared
  `processorArchitecture="*"` on the application's own `assemblyIdentity`. A wildcard is
  only legal on a *dependency*; on an application identity Windows cannot build the
  activation context and refuses to load the image — before `main()`, so nothing was
  logged anywhere. The identity now names `amd64`, and the `<dependency>` on
  Common-Controls v6 is gone (egui paints its own controls; that block was only another
  way for SxS resolution to fail).
* `scripts/check-manifest.py` now runs inside `scripts/build-installer.sh` and fails the
  build on: malformed XML, more than one `assemblyIdentity`, a wildcard or bogus
  architecture, a version that disagrees with `Cargo.toml`, a missing/incorrect
  `requestedExecutionLevel`, any `<dependentAssembly>`, more than one embedded manifest,
  or an embedded copy that differs from the source file. It also walks the PE resource
  table to confirm exactly one `RT_MANIFEST` (24) resource with id 1.

## 1.1.0 — 2026-12-03

Compatibility and packaging pass: the app now works on firmware that never had
`MSI_ACPI`, starts without a console window, and starts elevated at logon.

### Fixed

* **"MSI_ACPI not reachable" on machines without the modern interface.** MSI ships two
  ACPI surfaces; the app now probes both and falls back the way the vendor does
  (`SELECT * FROM MSI_AP`), so a legacy-interface laptop gets temperatures, fan RPM,
  fan curves and profiles instead of an error.
* **Instance path was hardcoded** to `ACPI\PNP0C14\0_0`. It is now discovered with
  `SELECT * FROM MSI_ACPI` and the first row's `__PATH`, with the literal path only as a
  reported fallback.
* **Wrong fan count.** The status bar claimed the model table's number (or 2). It is now
  *measured* from the tachometer block: a slot counts only if its counter is neither
  `0x0000` nor `0xFFFF`. One-fan laptops say “1 fan detected”.
* **Console window on launch.** The window binary is now a Windows GUI-subsystem
  program; the CLI moved to `opencenter-cli.exe`.
* **Elevation.** The window embeds a manifest with `requireAdministrator`; without it
  ACPI WMI method calls fail with `E_ACCESSDENIED`, which previously surfaced as the
  generic "not reachable" message.
* Per-feature read failures no longer abort the snapshot: unavailable values are listed
  by name under "N feature(s) unavailable" instead of silently reading zero.

### Added

* **Legacy transport** (`msi-hw/src/v1.rs`, `v1_map.rs`): `MSI_System/AP/CPU/VGA/Device`
  property access behind the same `EcBus` trait, with a 40-row evidence table
  (`docs/re/v1-interface.md`) and `Error::Unsupported` for every offset the evidence
  does not cover.
* **Diagnostics panel**: chosen transport, elevation state, exact HRESULT per failed
  step with the remedy, and a live inventory of `MSI_*` classes and instance counts.
* **Scheduled-task autostart** (`RunLevel=Highest`) instead of a `Run` key entry, so
  logon does not raise a UAC prompt. Installer and Settings use the same task.
* `careful` error vocabulary: `handshake failed (0x80070005 access denied) — ACPI WMI
  method calls need administrator`, etc.

### Changed

* Version 1.1.0; installer ships `opencenter.exe` (window) plus `opencenter-cli.exe`
  (console, optional tooling).

## 1.0.0 — 2026-12-03

First public release.

### Hardware control (reverse engineered from MSI Center 2.0.76.0)

* Performance profiles — `Set_Data(0xD2)`, `0xC0 | code`, seven verified codes
  (Comfort / Green / ECO / User / Sport / Power Surge / Manual).
* Power limits — PL1 `0x50`, PL2 `0x51`, written in the vendor's safe order
  (lower PL1 → write PL2 → raise PL1), plus dynamic boost `0x60` and thermal
  target `0x61`.
* Cooler Boost — `EC 0x98` bit 7, read-modify-write.
* Fan curves — six duty points via `Get_Fan`/`Set_Fan` (bytes 1..6) plus the
  `EC 0xD4` bit 7 enable, with the matching temperature breakpoints read from
  `Get_Temperature(1|2)`.
* Battery charge ceiling — `EC 0xD7` (percent + enable bit), 50–100 %.
* Keyboard backlight — `EC 0xD3` (level + on/off).
* GPU / display-path state and the legacy discrete request `EC 0xD1`.

### Telemetry (local only)

* CPU and GPU package temperature from `Get_Temperature(0)`.
* Fan RPM for up to four fans from `Get_Fan(0)` tach counters,
  `RPM = 480 000 / count`.
* CPU load from `GetSystemTimes`; battery state from `GetSystemPowerStatus`.
* Live 180-second charts, per-value cards, tray tooltip with temperatures.

### Application

* **GUI first**: double-clicking `opencenter.exe` opens the window; the same
  binary is the CLI (`opencenter status`, `opencenter fan curve …`).
* Seven tabs — Monitor, Cooling, Power, Battery, Input, GPU, Settings — covering
  every implemented control.
* Writes are off by default. With writes off, every action is printed as the
  exact EC offset/value it *would* send. With writes on, each write is read back
  and reported as verified or mismatched.
* Start with Windows: per-user toggle in Settings (`HKCU\…\Run`) and an optional
  machine-wide component in the installer (`HKLM\…\Run`), both launching
  `--minimized` into the tray.
* Settings persisted in `%APPDATA%\OpenCenter\settings.ini` (poll interval,
  window size, fan-count override, start-minimized, last fan tab).
* Single-instance guard: launching again focuses the running window.
* NSIS installer (`OpenCenter-1.0.0-setup.exe`) with components, Start-menu
  entries, an uninstaller that keeps your settings, and silent-install support.

### Deliberately absent

* No network code, telemetry, analytics, account, updater or crash reporter.
* No kernel driver and no port I/O: only the ACPI WMI interface the vendor uses.
* No service and no named pipe.
* No per-key RGB / Mystic Light (vendor HID protocol unresolved), no
  three-mode MUX (UEFI variable + forced shutdown), no Whisper Mode (NVAPI).

See `REVERSE_ENGINEERING_SPEC.md` for the evidence behind every constant and
`docs/re/` for the full analysis notes.
