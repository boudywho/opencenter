# Changelog

All notable changes to OpenCenter. Versioning follows [SemVer](https://semver.org/).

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
