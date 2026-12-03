# OpenCenter Windows installer

`OpenCenter-1.1.3-setup.exe` installs the Rust GUI and console tool offline on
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
OpenCenter-1.1.3-setup.exe /S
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

## Build and inspect on Linux

Install Rust 1.88 or later, the `x86_64-pc-windows-gnu` Rust target, MinGW-w64
(compiler and binutils), Python 3, and NSIS 3.x on the **build host**, then run:

```sh
bash scripts/build-installer.sh
7z l dist/OpenCenter-1.1.3-setup.exe
sha256sum -c SHA256SUMS.txt
```

The build requires both release binaries, validates their embedded-manifest
policy and PE architecture/subsystems, and rejects unexpected imported DLLs
before packaging. `NSIS_VERBOSITY=-V3` shows the full compiler report. See
[`../VERIFICATION.md`](../VERIFICATION.md) for what the host checks prove.
