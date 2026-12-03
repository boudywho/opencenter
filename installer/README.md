# OpenCenter Windows installer

`OpenCenter-1.2.3-setup.exe` installs the Rust GUI and console tool offline on
native x64 Windows 10 and 11. Run setup with administrator rights. The destination
is `%ProgramFiles%\OpenCenter`; custom destinations are no longer supported for
the elevated application. Setup offers desktop and Start menu shortcuts.

Both executables are bundled. The normal Windows image supplies Direct3D 12 and
the related system DLLs, COM, the ACPI WMI mapper, and Windows Management
Instrumentation. OpenCenter does not require the MSI SDK, .NET, VC++ runtimes,
WebView2, or a separately installed driver. Firmware still has to expose the
MSI WMI controls you want to use. A user-supplied `Fan.txt` is optional and is
loaded from next to the executable if present.

## Install, upgrade and remove

```bat
OpenCenter-1.2.3-setup.exe /S
"%ProgramFiles%\OpenCenter\uninstall.exe" /S
```

`/S` selects the default shortcuts and does not launch the GUI. Interactive
setup offers to launch the GUI when finished. Autostart is a separate choice in
**Settings → Startup** and is tied to the administrator account that enables it.
The installer preserves the existing OpenCenter logon task on an in-place upgrade.

Close OpenCenter and the CLI before replacing or removing them. If a previous
version is registered outside Program Files, back up that directory before
removing the legacy installation: older uninstallers recursively removed their
chosen directory. The current uninstaller removes known OpenCenter files and
shortcuts and leaves settings, logs, and user-supplied data in place.

## MSI WMI schema on clean Windows

If the MSI classes already answer, no extra setup is needed. If they are absent,
check `opencenter-cli msi-schema` or the GUI diagnostics. Windows can have a
working ACPI mapper but lack MSI's class descriptions.

Supply `msiapcfg.dll` from the official **MSI Center 2.0.76.0 → MSI NBFoundation
Service 2.0.2611.1101** package. Both `app/msiapcfg.dll` and
`syswow64/msiapcfg.dll` from that package match the audited SHA-256:

```text
a16f8a5875f3dc19678885d13cea76fd645df9d7a882b9f09048891f2ed91483
```

On Linux, `bash scripts/extract-msi-schema.sh MSI-Center.zip schema-output`
automates the extraction and validates the result. It needs Python 3 and an
`innoextract` build that supports the package's 5.4.2.1 headers; set
`INNOEXTRACT` to that executable if the system copy cannot open it.

From an administrator Command Prompt, provision it with setup:

```bat
OpenCenter-1.2.3-setup.exe /SCHEMA="C:\path\to\msiapcfg.dll"
```

Or preview and apply the same change after installing OpenCenter:

```bat
"%ProgramFiles%\OpenCenter\opencenter-cli.exe" msi-schema install "C:\path\to\msiapcfg.dll"
"%ProgramFiles%\OpenCenter\opencenter-cli.exe" msi-schema install "C:\path\to\msiapcfg.dll" --apply
```

Restart Windows after successful provisioning and check Hardware Diagnostics.
OpenCenter installs only the pinned resource DLL, leaves an existing different
schema in place, and does not install MSI services or register a kernel driver.
The schema is system-wide and may be shared with MSI software, so uninstall does
not remove it. See [the dependency audit](../docs/re/msi-hardware-dependencies.md)
for the extraction chain and the distinction between schema and firmware support.

### Migrating from QuietMSI

If Diagnostics shows `MofImagePath` pointing to `Program Files\QuietMSI\Support`,
exit QuietMSI and uninstall it through Windows Installed apps if it is still
installed. QuietMSI's uninstall intentionally retains the shared WMI registration.
It can keep Windows using QuietMSI's schema instead of MSI's own class names.

Use the [migration script](../scripts/migrate-quietmsi-schema.ps1) from an
administrator PowerShell after installing OpenCenter and extracting the audited
`msiapcfg.dll`. Without `-Apply` it only checks and reports what it would do:

```powershell
.\migrate-quietmsi-schema.ps1 -Schema 'C:\path\to\msiapcfg.dll'
.\migrate-quietmsi-schema.ps1 -Schema 'C:\path\to\msiapcfg.dll' -Apply
```

The script backs up the old value and removes only a matching QuietMSI
registration, then runs the existing OpenCenter installer command for the schema.
It restores the old registration if that command fails and the slot is still empty.
It does not delete QuietMSI files or reset Windows WMI. Restart Windows after
success and check `MSI_ACPI` and `MSI_AP` in OpenCenter Diagnostics before enabling
hardware writes.

## Build and inspect on Linux

Install Rust 1.88 or later, the `x86_64-pc-windows-gnu` Rust target, MinGW-w64
(compiler and binutils), Python 3, and NSIS 3.x on the **build host**, then run:

```sh
bash scripts/build-installer.sh
7z l dist/OpenCenter-1.2.3-setup.exe
sha256sum -c SHA256SUMS.txt
```

The build requires both release binaries, validates their embedded-manifest
policy and PE architecture/subsystems, and rejects unexpected imported DLLs
before packaging. `NSIS_VERBOSITY=-V3` shows the full compiler report. See
[`../VERIFICATION.md`](../VERIFICATION.md) for what the host checks prove.
