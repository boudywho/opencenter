# OpenCenter verification

## Build-host checks

Run from the repository root. These checks use a Linux build host and do not
require a connected laptop:

```sh
cargo test --locked --workspace --all-features
cargo check --locked --workspace --all-targets --all-features --target x86_64-pc-windows-gnu
bash scripts/build-installer.sh
sha256sum -c SHA256SUMS.txt
```

The protocol tests exercise representative WMI replies, write ordering and
bounds, fan and temperature decoding, unavailable readings, and the dry-run
gate against simulated hardware. Cross-checking compiles the Windows paths,
including GUI, Task Scheduler, WMI and COM; it does not execute them.

The packaging script checks the GUI manifest and Open Dial icon resource, Windows PE architecture and
subsystems, normal imported DLLs, and that there are no delay imports. The
allowed DLLs are Windows components. The DX12 renderer also loads Windows'
`d3d12.dll` and `dxgi.dll` dynamically; the selected FXC path uses the inbox
`d3dcompiler_47.dll`. These checks do not prove that the graphics device can
create a renderer on every Windows image.

Check that the files inside the installer match the loose executables:

```sh
set -o pipefail
for exe in opencenter.exe opencenter-cli.exe; do
  7z x -so dist/OpenCenter-1.2.3-setup.exe "$exe" | cmp - "dist/$exe" || exit 1
done
```

## Windows acceptance still required

- **Offline x64 Windows 10 and 11:** install interactively and silently, launch
  the GUI and CLI with no MSI Center or redistributables, and confirm the GUI
  opens with Microsoft Basic Display Adapter active. The graphics log should
  identify the selected DX12 adapter; a software adapter reports `Cpu`.
- **Windows lifecycle:** start twice; minimize and close to Hidden Icons;
  left-click to hide/show; right-click to open the menu and choose Exit;
  check tray restoration after Explorer restarts. Enable and disable
  the logon task, log on while on battery, and upgrade with a locked executable.
  Uninstall with a user-supplied `Fan.txt` present and check it remains.
- **MSI hardware without the vendor suite:** test a modern ACPI WMI model and a
  legacy property model. Compare read-only temperatures and RPM first. Exercise
  each supported setting and its read-back on the intended model before making
  compatibility claims. GPU switching requires a separate device-matrix test.
- **Schema and Windows power modes:** on a clean MSI laptop, validate offline
  provisioning, reboot, and check that MSI WMI instances answer. Confirm the
  Windows power controls in the Power tab work independently on Windows 11 and
  show an unavailable state if their API is absent on Windows 10.
- **Local WMI authorization:** on the GF63 Thin 11UCX with the MSI schema already
  registered, check that a normal elevated launch can enumerate live MSI instances
  and complete `Get_WMI`. Leave writes disabled and compare the fan RPM reading.
  The Linux build cannot validate Windows COM proxy behavior on that machine.
- **MSI Center parity checkpoint:** compare `scenario`, `battery readings`,
  and `gpu telemetry` against the same MSI Center 2.0.76.0 installation. Use an
  advertised modern webcam switch to check `webcam on/off` and actual camera
  enumeration. Check battery preset read-back with both settings of the ceiling
  enable bit. See the [parity evidence](docs/re/msi-center-parity.md) for what
  remains unverified.
- **Saved User Scenario apply:** on a GF63 Thin 11UCX with MSI Center's
  Extreme Performance or Balanced settings saved, preview `scenario balanced`
  before using `--apply`. Check Shift, the fitted fan and both Windows
  preferences. Repeat with Intelligent set to 1 and compare MSI Center's
  saved selection to the live settings. Observe whether its service later
  reapplies the saved selection.
- **Silent and User/Customize:** On the same model, compare entering and
  leaving Silent and verify the Windows preferences stay unchanged with
  Intelligent off. Apply a saved Advanced curve in User/Customize and compare
  the fitted fan's duty points, custom-curve flag and Cooler Boost state.
- **Additional General Settings:** compare `fan check` before, during and
  after a check started in MSI Center. On a supported taillight board, compare
  `taillight on/off` to the actual light and check that other lighting controls
  are preserved.

The local installer is unsigned. The SHA-256 file records the local build's
bytes; it does not provide an Authenticode signature or publisher identity.
