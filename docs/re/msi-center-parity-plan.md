# MSI Center Laptop Parity Implementation Plan

**Goal:** Reproduce MSI Center 2.0.76.0 laptop behavior in OpenCenter, with per-model evidence.

**Architecture:** Keep firmware operations behind `msi-hw` and use the same OS or vendor transport shown by the shipped modules. Expose completed operations through the existing GUI and CLI. Track evidence and remaining gaps in [MSI Center laptop parity](msi-center-parity.md).

## First independent slice: battery

- [x] Reuse `battery.rs`, `Hardware` and the existing write gate for the vendor's Mobility, Balanced and Best for Battery modes. Assert 100/80/60 keep EC `0xD7` bit 7 in both states, dry-run sends no writes, and read-back is checked.
- [x] Read the calibration tool's Windows battery fields using `wmi.rs` and `battery.rs`. Match active battery rows by WMI instance name and tag so a pack's full capacity cannot be attributed to another pack. Treat unknown flags, units and values as unavailable and test the normalization.
- [x] Add the presets and read-only readings to the GUI Battery tab and the CLI. Keep custom `--limit` and `--disable` behavior. `battery readings` must not require MSI ACPI or allow demo data to be confused with real data.
- [x] Run the Linux workspace suite and the Windows-target check.
- [ ] Compare live battery readings and preset read-back; exercise calibration and its recovery on Windows hardware.

## NVIDIA monitoring

- [x] Port the NVIDIA-clock and utilization readers from the embedded monitor's NVAPI path to `crates/msi-hw/src/nvidia.rs`. Assert ABI layout, MSI's clock scaling and utilization-domain behavior. Use the driver-installed System32 DLL and treat absent metrics distinctly from zero.
- [x] Add `gpu telemetry [--watch N]` to the CLI and on-demand NVIDIA metrics to the GUI GPU tab. Keep the existing MUX command independent.
- [x] Check Windows compilation.
- [ ] Compare readings against MSI Center on Windows hardware.

## General Settings: webcam

- [x] Add the modern ACPI firmware switch through the existing write gate. Test that `Get_Device(1)[1]` bit 1 gates writes and `Get_Device(1)[0]` bit 1 is the only bit changed when writing EC `0x2E`.
- [x] Expose `webcam [on|off]` in the CLI and the control in the GUI only when the firmware reports support.
- [ ] Compare webcam device enumeration and state on a supported Windows laptop. Trace the legacy named WMI route separately.

## Model, User Scenario and fan baseline

- [x] Decode the shipped package manifest and expose an offline component/dependency inventory. Correct the MSI Center 2.0 Whisper model-list lookup.
- [x] Separate saved Shift enum ordinals from EC codes and expose User Scenario values and known overrides through the CLI.
- [x] Implement the separate captured-baseline restore operation with a matching EC revision, known fan count, preflight, dry-run, and read-back.
- [ ] Compare the baseline against the running vendor installation and capture scenario transitions on the GF63 Thin 11UCX and other representative boards before hardware acceptance of combined scenario apply and resume.

## Remaining workstreams

### Apply saved Extreme Performance and Balanced

- [x] Resolve the requested MSI record and the installed Base Module mode. Start with the modern one-fan GF63 Thin 11UCX path and stay within the known gaming, non-manual-TDP transition. Accept saved Auto or Cooler Boost, including the Windows power preference override when Intelligent is 1. Refuse transitions from Silent or Super Battery until their additional exit actions are implemented.
- [x] Add a shared scenario operation in `msi-hw/src/scenario.rs`. Preflight Shift, cooling and both Windows preferences; apply in MSI order (Shift, cooling, then AC/DC preferences), verify, and identify any failed stage. Dry run must never write to either interface. Test ordered writes, short reads, and partial failure with a mock EC and Windows preference provider.
- [x] Add a shared app entry point with CLI and User Scenario GUI controls. Keep the read-only `scenario` inspection and existing standalone controls.
- [ ] Compare the applied settings against MSI Center on Windows, including whether the vendor service reasserts its own saved selection.

### Apply saved Silent and User/Customize

- [x] Reuse the GF63 non-TDP resolver. Read Silent (index 3) and User/Customize (index 5) from MSI's saved policy. Apply Auto, Advanced (`User_Fan`) or Cooler Boost. For Silent, leave the Windows preferences unchanged unless Intelligent is 1.
- [x] Before Shift, set or clear only EC `0xD4` bit 4 based on the live mirror and target, with immediate and final read-back. Use the live flag so leaving a Silent preset applied by OpenCenter works even if MSI's saved index is older. Reject live Eco/Manual and saved Super Battery; its keyboard restoration is a different transition.
- [x] Expose the presets in the existing GUI and CLI. Test the order, adjacent bits, dry-run, no Windows preference calls in regular Silent, and the Smart Auto override.
- [ ] Compare Silent enter/exit and the saved Customize curve against MSI Center on Windows.

### Fan dust-check diagnostics

- [x] Decode the modern firmware's fan-check result in `msi-hw/src/fan_check.rs`; expose it in Cooling and `fan check`. Distinguish a start request from an active check and omit the GPU result on single-fan models.
- [ ] Implement the System Diagnosis start path with its board, display-language, BIOS and setup gates, then subscribe to its `MSI_Event` completion notification before requesting a check.
- [ ] Verify request, active and completed states on a supported laptop before claiming fresh results across every firmware version.

### Chassis taillight

- [x] Apply the vendor board/product gate and bit-preserving WMI write in General Settings and the CLI, using OpenCenter's dry-run and read-back path.
- [ ] Compare the actual lighting and read-back on a supported board and a Creator SKU.

Model policy: identify which bundled and downloaded inputs affect model feature selection; implement exact lookups as formats and precedence are recovered. For User Scenario and cooling, replay each supported scenario with its own fan and power policy, then test apply, restore and resume against the vendor. For monitoring and GPU, implement the identified provider and device gates by feature. For General Settings and lighting, test each end-to-end operation only on a matching board/controller. Add dependencies only after their version, interface and need are established, and track Windows acceptance per model in the parity evidence file.

## First Windows comparison

On the GF63 Thin 11UCX with MSI Center 2.0.76.0 installed, collect the following
from an elevated console. These commands do not change a scenario:

```powershell
.\opencenter-cli.exe model
.\opencenter-cli.exe scenario
.\opencenter-cli.exe scenario live
.\opencenter-cli.exe status --json
.\opencenter-cli.exe fan show
.\opencenter-cli.exe windows-power
.\opencenter-cli.exe gpu telemetry
.\opencenter-cli.exe battery readings
```

Run the scenario, status, fan and Windows power commands after changing the
scenario in MSI Center, then again after sleep/resume and on battery. Record
the exact labels MSI offers and whether Intelligent/Smart Auto is enabled.
Identify each comparison by model, BIOS/EC revision and SDK version. For the
one-fan GF63, compare CPU fan duty and tachometer readings; a reply to the
second curve block does not show that a second fan is fitted.
