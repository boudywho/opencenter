# OpenCenter — Windows installer

NSIS 3.x / Modern UI 2 installer for **OpenCenter 1.0.0**, the offline hardware
controls app for MSI laptops (fan curves, power limits, temperatures).

| Path | Purpose |
| --- | --- |
| `installer/opencenter.nsi` | The installer/uninstaller script (source of truth). |
| `installer/LICENSE.txt` | Text shown on the License page (MIT + hardware disclaimer). |
| `scripts/build-installer.sh` | One-shot build: cargo → `dist/opencenter.exe` → `makensis`. |
| `dist/OpenCenter-1.0.0-setup.exe` | Output. Single self-contained `.exe`, LZMA-compressed. |

The installer ships exactly one program file, `opencenter.exe` (x86_64, portable,
no third-party DLLs — it imports only OS libraries). There is no service, no
network component and no per-user scheduled task.

## Build

```sh
scripts/build-installer.sh
```

Requirements on the build host:

* Rust toolchain with the `x86_64-pc-windows-gnu` target
* `x86_64-w64-mingw32-gcc` (selected by `.cargo/config.toml`)
* `makensis` (Debian/Ubuntu: `apt-get install nsis`)

What the script does:

1. `cargo build --release --target x86_64-pc-windows-gnu --features gui`
   (with `$HOME/.cargo/bin` prepended to `PATH`).
2. Copies `target/x86_64-pc-windows-gnu/release/opencenter.exe` → `dist/opencenter.exe`.
3. Ships `dist/Fan.txt` **only if it exists and is non-empty**. An absent or
   empty table is simply omitted, and the app falls back to its built-in
   fan-count heuristic (2 fans, overridable in Settings).
4. Runs `makensis -V2 installer/opencenter.nsi`.
5. Prints the installer path and size in bytes.

A manual build works too, as long as `dist/opencenter.exe` already exists:

```sh
makensis -V2 installer/opencenter.nsi
```

## Installer behaviour

* `RequestExecutionLevel admin` — required for `$PROGRAMFILES64` and the
  machine-wide autostart value.
* Default directory: `$PROGRAMFILES64\OpenCenter` (the directory page is
  editable; an existing `InstallLocation` is reused on upgrade).
* Pages: Welcome → License → Components → Directory → Start menu folder →
  Install → Finish ("Launch OpenCenter", checked by default).
* Uninstaller: `$INSTDIR\uninstall.exe`, registered under
  `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\OpenCenter`
  (`DisplayName`, `DisplayVersion`, `Publisher`, `DisplayIcon`,
  `UninstallString`, `QuietUninstallString`, `InstallLocation`, `AppId`,
  `NoModify`, `NoRepair` — the last two hide *Repair*/ *Modify* in
  Apps & features).
* Version resource: `VIProductVersion 1.0.0.0` plus ProductName, CompanyName
  (`boudywho`), FileDescription, FileVersion and LegalCopyright keys.
* Product GUID (hardcoded as `APP_ID`, also written to the uninstall key as
  `AppId`): `{ffe82154-d8e8-4892-afcb-fc15d70f7b7f}`. Regenerate only for a
  deliberately different product line.

### Components

| Component | Default | Effect |
| --- | --- | --- |
| `OpenCenter (required)` | on, locked | `opencenter.exe`, `uninstall.exe`, uninstall registration. Also clears the old autostart value so upgrades are idempotent. |
| `Desktop shortcut` | on | `%PUBLIC%\Desktop\OpenCenter.lnk`. |
| `Start Menu shortcuts` | on | Folder chosen on the Start menu page: `OpenCenter.lnk`, `OpenCenter (tray).lnk` (starts with `--minimized`), `Uninstall OpenCenter.lnk`. |
| `Start OpenCenter when Windows starts` | **on** | Machine-wide autostart, see below. |

### Autostart (HKLM) vs. the app's own toggle (HKCU)

When the *Start OpenCenter when Windows starts* component is selected the
installer writes:

```
HKLM\Software\Microsoft\Windows\CurrentVersion\Run
    OpenCenter = "<install dir>\opencenter.exe" --minimized
```

so the app comes up hidden in the notification area for **every** user of the
machine.

The application additionally has **its own per-user toggle in its Settings
panel**, which maintains a separate `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
value. The two mechanisms are **independent**:

* Unticking the installer component does not delete the user's HKCU entry, and
  toggling the app's setting off does not remove the HKLM entry.
* If both exist, Windows starts one instance per entry; the app's single-instance
  guard makes the second one exit immediately, so this is harmless but the
  machine-wide entry keeps bringing OpenCenter up at every logon until it is
  removed (untick the component on reinstall, or use the Settings toggle only
  if the HKLM entry is not present).
* Users who want *only* their own preference should untick the component and
  use the in-app toggle.

### Optional `dist/Fan.txt`

`Fan.txt` (the vendor `"<model>:<fan count>"` table) is optional:

* **Chosen mechanism: compile-time `!if /FileExists` guard plus an emptiness
  probe.** `installer/opencenter.nsi` defines `FAN_TXT_AVAILABLE` only when
  `..\dist\Fan.txt` exists **and** is non-empty (`!define /file` is used as a
  one-shot content probe and immediately `!undef`-ed). Only then is a `File`
  directive compiled in — a missing file is never a build error.
* The build script additionally creates an **empty placeholder** when the file is
  absent, so the packaging step runs the same code path on every machine, and
  deletes it again on exit (the build never leaves generated files in `dist/`).
  Because the compiler skips zero-byte tables, neither the placeholder nor a
  deliberately empty table is ever shipped: the installer then simply has no
  `Fan.txt`, and OpenCenter falls back to its default fan count of 4.
  Verified for all three states (absent / empty / non-empty): only a non-empty
  table ends up in the packaged file list.
* If `Fan.txt` is packed, it is installed with `SetOverwrite off`, so a
  `Fan.txt` the user placed in the install directory by hand is never replaced.

### Silent install / uninstall

NSIS built-ins, no extra switches needed:

```bat
:: silent install to the default directory
OpenCenter-1.0.0-setup.exe /S

:: silent install to a custom directory (/D= must be LAST and unquoted)
OpenCenter-1.0.0-setup.exe /S /D=C:\Program Files\OpenCenter

:: silent uninstall
"%PROGRAMFILES%\OpenCenter\uninstall.exe" /S
```

* `/S` installs the default component selection (all four components selected),
  skips every page and never shows the Finish page — so nothing is launched
  automatically. The autostart value *is* written, because the autostart
  component is selected by default.
* `/D=` sets the install directory; it must be the final argument, unquoted,
  and **no** trailing backslash. It cannot be combined with a licensed
  `/S`-style argument list, and it does not create the directory tree's parents.
* Silent uninstall (`uninstall.exe /S`, also advertised as
  `QuietUninstallString`) runs `un.SilentUninstall`: it terminates a running
  `opencenter.exe` (`taskkill /IM opencenter.exe /F` via `nsExec::Exec`, return
  code ignored — 128 simply means "was not running", so a failure is never
  fatal), deletes the autostart value, removes the shortcuts, deletes the
  uninstall registration and `RMDir /r`s the install directory.

### What uninstall preserves

`%APPDATA%\OpenCenter\settings.ini` (and the app's own `HKCU` preferences) are
**user data and are deliberately kept** across uninstall — a reinstall picks the
settings up again. The uninstaller never touches `$APPDATA\OpenCenter`; delete
that folder manually for a clean slate.

## Verification (on Linux, without running the installer)

```sh
scripts/build-installer.sh
7z l dist/OpenCenter-1.0.0-setup.exe | head       # shows the LZMA-compressed block
strings -a dist/OpenCenter-1.0.0-setup.exe | grep -i opencenter | head
```

The script calls `makensis -V2` (warnings and errors only), which keeps CI logs
short but hides the size report. For the full report — `Output:`, `Total size:`,
compression ratio — either run

```sh
NSIS_VERBOSITY=-V3 scripts/build-installer.sh
```

or compile the script directly:

```sh
makensis -V3 installer/opencenter.nsi
```

The installer is an ANSI NSIS build (`Unicode false`) on purpose: the UI is
English-only, so there is no reason to pay the ~2x table cost of a Unicode
build.

One nuance when inspecting the artifact: with `SetCompressor /SOLID lzma` every
script string, file name and the payload itself live inside the compressed
datablock, so `strings -a` finds only stub/manifest text. The product strings
that *are* in the clear come from the PE version resource, which Windows stores
as UTF-16LE:

```sh
strings -a -e l dist/OpenCenter-1.0.0-setup.exe | grep -i -E "opencenter|boudywho"
# -> boudywho / OpenCenter Setup - offline MSI hardware controls / 1.0.0 /
#    Copyright (C) 2026 boudywho / OpenCenter
```

`7z l` reports `Method = LZMA:26`, `Solid = +` and lists `opencenter.exe` (plus
`uninstall.exe`, the shortcuts' icon source and the MUI plugin DLLs) from the
script's file table — that is the containment check that matters.

## Notes / known NSIS quirks handled here

* `MUI_PAGE_STARTMENU` needs its output variable declared (`Var StartMenuFolder`)
  before the macro is inserted, otherwise MUI fails with
  `Usage: StrCpy $(user_var: output) ...` inside `MUI_FUNCTION_STARTMENUPAGE`.
* The MUI Start menu page macros (`MUI_STARTMENU_WRITE_BEGIN/END`) wrap both the
  shortcut creation and the registry write, so the folder name is only recorded
  when the Start menu component is actually selected.
* `StrCmp`/`RMDir` on a possibly-empty folder name are guarded; the uninstaller
  falls back to `OpenCenter` when no `StartMenuFolder` value exists.
