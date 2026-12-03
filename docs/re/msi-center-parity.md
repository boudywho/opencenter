# MSI Center laptop parity

OpenCenter targets the laptop behavior of MSI Center **2.0.76.0**. A feature is
at parity for a model and firmware when both applications expose the same choices
and produce the same observable state changes, including AC/DC, resume and
restore behavior where applicable. Static code, automated tests and observations
on a laptop are recorded separately.

## Implementation approach

Keep the Rust application and its MSI ACPI WMI transport. Reproduce the vendor's
model rules, preset values, call order and data sources. Use the existing Windows
interface directly where it is sufficient. When a feature depends on a vendor
component, identify the exact component and how it is installed, check its
redistribution terms, and use only the feature's required interface. Loading the
whole vendor suite as a dependency would make model and feature behavior depend
on an uncontrolled install. Using generic substitute settings would miss MSI's
model-specific behavior.

| Area | Work to establish parity | Acceptance evidence |
| --- | --- | --- |
| Model selection | Trace model and board matching, downloaded policy and local capability checks. Keep policy provenance and version separate from live firmware observations. | Compare feature visibility and chosen policy across supported SKUs, BIOS/EC versions and missing-data cases. |
| User Scenario and cooling | Resolve supported scenario values, fan defaults and mode transitions, power limit and AC/DC preferences, and the startup/resume path. | Compare full before/after state in MSI Center and OpenCenter, including on resume, restore and partial failure. |
| Monitoring and GPU | Trace the precise CPU/GPU data sources, clock/power controls, Whisper Mode and GPU-switch capability and lifecycle. | Compare reported units and devices under the same workload; verify pending/current GPU mode across a restart. |
| General Settings and lighting | Trace webcam, Fn/Win swap, display overdrive, USB charging, keyboard and RGB feature gates and transports. | Check read-back and restart persistence per supported model and keyboard/controller. |
| Battery | Reuse the calibration tool's Windows battery readings, establish charge preset behavior, then trace calibration prerequisites, cancellation, and recovery. | Compare battery readings and complete or abort a calibration on a supported device, verifying state restoration. |
| Dependencies | Identify MSI schema, drivers, services and per-feature optional libraries by package/version, distinguishing data, libraries and executable services. | Verify the minimum installation needed per feature on clean Windows and on relevant firmware generations. |

## Verified input artifacts

- `MSI Center_2.0.76.0.exe`: SHA-256
  `3d3442811662676c357dd269acc01d4f6b307dffee9c8bfda5e39c3739dc4a6d`.
- `MSIBatteryCalibration.exe` in `MSI NBFoundation Service_2.0.2611.1101`:
  SHA-256 `25017f69b17d55a13175e78df91de78715fe0558d5c80874e202c77877c083bd`.
  `MSIBatteryCalibration.PowerInfo.GetBatteryWorkingValue` reads `ChargeRate`,
  `DischargeRate` and `RemainingCapacity` from `root\WMI:BatteryStatus`;
  `GetBatteryFullCapacity` reads `FullChargedCapacity` from
  `root\WMI:BatteryFullChargedCapacity`. `getBatteryLifeTime` uses
  `GetSystemPowerStatus`. These are Windows battery-provider reads and do not
  require the MSI schema or service.
  `MainWindow.WriteECBatteryMode_WMIACPI_2` keeps bit 7 of the live EC `0xD7`
  value and writes 100, 80 or 60 in bits 6:0. OpenCenter's MSI Battery presets
  use this operation; its separate custom-ceiling control still edits bit 7.

The [reverse-engineering specification](REVERSE_ENGINEERING_SPEC.md) records the
original 1.2.3 implementation boundary. Its exclusions are gaps in that release,
not the boundary of this parity effort.

## Model and module evidence

- [`PackageDataV2.dat`](dat-formats.md) was decoded and checked against the
  shipped SDK copy. `EX_Support` uses this policy for module eligibility; it does
  not supply all the per-control inputs for User Scenario or General Settings.
- `NB_Support/Features.cs:GetMarketingName`, `GetModelName`, and
  `GetSystemFamily` use separate WMI identities. `IsSupportMsiCenter` also
  checks chassis type and baseboard manufacturer, with generation and model
  exceptions. Model text alone does not establish a laptop's capabilities.
- The NBFoundation `Fan.txt` contains 601 rows, including the GF63 Thin 11UCX.
  `WhisperModeList.txt` and `USB_LED.txt` are separate component inputs.
  `OmApSvcBroker.CS/WhisperMode.cs:372–399` tests substrings of the complete
  comma-delimited entries against the board code and marketing name, with a
  board `1571` exclusion and a higher-priority `MSI Center_V2` bypass.

## User Scenario and cooling evidence

- `UC_NB_BaseModule/UC_User_Scenario.cs:996–1020` establishes indices 1–5:
  Extreme Performance, Balanced, Silent, Super Battery, User/Customize.
  `API_NB_BaseModule/UserScenario.cs:628–676` reads the saved settings; its
  Super Battery branch overrides the saved Shift and fan values to ECO and Auto.
  `Shift.cs:31–40,406–449` translates the saved ordinal into a different EC
  code. The normal first-run Balanced selection uses ordinal 2 (EC Green), not
  Comfort. `opencenter-cli scenario` inspects existing settings without applying
  them. Its Windows-mode prediction covers the common `setScenario` path.
- OpenCenter can now apply settings saved for Extreme Performance, Balanced, Silent, or User/Customize on
  a GF63 Thin 11UCX through modern WMI and the Windows 11 power APIs. It requires
  MSI's saved non-TDP marker and a supported starting configuration. It applies
  saved Shift, Auto, Advanced (`User_Fan`) or Cooler Boost, and any AC/DC preferences, in that order.
  The non-TDP Silent transition changes `0xD4` bit 4 before Shift and preserves
  the other bits. Silent leaves Windows power preferences alone unless
  Intelligent=1, which uses Balanced AC / Efficiency DC. The operation changes live
  settings while MSI Center retains its own saved selection; its background
  service may subsequently reapply that selection. Resume, Smart Auto triggers,
  and transitions into or out of Super Battery are separate work.
- `UserScenario.cs:747–986,3438–3465,3624–3715`: Auto disables Cooler Boost,
  reloads the captured `Default_Fan` duties, then clears the custom-curve bit.
  Advanced, High and Menu use separate global curves; the per-scenario value is
  a mode index. The captured defaults are the initial EC readings, not an
  independently verified factory curve. Verify available fan channels before
  writing; the vendor binary attempts both CPU and GPU curve blocks.
  OpenCenter's separate restore command reads that same saved baseline,
  requires matching live EC revision, and restores only the known one or two
  fan channels. It verifies the requested duties and both Auto/Cooler Boost flags.
- `UserScenario.cs:3039–3119,3332–3435`: TDP and PRC are gated separately from
  the AC/DC Windows preference. The normal TDP revert path uses a firmware
  sentinel; it must not be presented as a general 0 W power limit. Resume has a
  distinct ordered sequence. There is no clean GF63 match in `PluginClass.cs`'s
  `Manaul_DataList`; do not infer TDP support from the WMI ABI.
- `PluginClass.cs:1099–1282` handles Smart Auto AC/DC transitions and the
  10–50% threshold. It is separate from the selected scenario and the Windows
  power preference. `C_GeneralSettings.ResetCommand` resets Windows power
  schemes and selected registry data; it is not the fan-default operation.

## Hardware and dependency evidence

| Feature | Observed MSI path | OpenCenter status |
| --- | --- | --- |
| Webcam | `C_GeneralSettings.SupportedWebCam` and `EnableWebCam`: modern `Get_Device(1)`, capability byte 1 bit 1, state byte 0 bit 1, EC `0x2E` write. Legacy uses a separate named WMI path. | Modern read, write and verification implemented; Windows acceptance pending. |
| Chassis taillight | `C_GeneralSettings.cs:685–747` gates by board substring (`14K1`, `15F2`, `15F3`, `15F4`, `14K2`), excludes Creator products, and mirrors `Get_Device(1)[2]` bit 4 through EC `0x2C`. | Read, write and verification implemented; Windows acceptance pending. |
| Fan dust check | `C_GeneralSettings.cs:257–272,1008–1079` uses modern `Get_Data(0x5B)` for capability, fan count, request, activity and result bits. | Read-only firmware status in Cooling and `fan check`; start and completion tracking pending hardware confirmation. |
| Panel overdrive, USB charging, Fn/Win | `C_GeneralSettings.cs` has panel/baseboard/CPU rules for overdrive; USB charging and Fn/Win use additional firmware and HID gates in `OmApSvcBroker.CS/WinAndFnChange.cs`. | Mappings are partial; UI/firmware comparison pending. |
| Mystic Light | `UC_Mystic_Light/Class_PerKey.cs` defines a 64-byte HID feature-report path for `VID_1462&PID_1565`. `MsiHid_x64.dll` uses Windows HID/SetupAPI. Other PIDs and keyboard families have separate paths. | Controller-specific protocol identified; no cross-device or write verification yet. |
| Calibration | `MSIBatteryCalibration/MainWindow.cs:1516–2169,3029–3044` drives charge/discharge and cleanup across EC, AC simulation, power policy and brightness. The AC simulation byte is shared with other firmware functions. | Presets and readings implemented. The full calibration cycle and cancellation/recovery are pending. |
| NVIDIA monitoring | `API_NB_Monitor` → `NvidiaGPU.Update` uses driver NVAPI for core/memory clocks and GPU utilization. NVML initialization is diagnostic for this path; the Monitor does not populate GPU watts. | Clock and utilization reader implemented. Driver-backed Windows comparison pending. |
| AMD monitoring and CPU clock | `PerformanceMonitor.cs` imports `AInf.dll` (AMD ADL wrapper) and reads Intel XTU's published CPU-frequency registry data. | Paths identified. No substitute measurements counted as parity. |
| Whisper and GPU overclock | `GInf2.dll` for Whisper, `gpuControl.exe` with `GInf.dll` for one GPU OC route. `UC_UserScenario` also has a graphics-engine request whose handler still needs to be resolved. | Whisper list matching implemented for the baseline broker; actual controls pending. |
| GPU switching | Legacy device capability is **byte 1** bit 6 (`C_GeneralSettings.cs:1337–1361`), distinct from **byte 0** bit 6 VGA type. Modern three-mode switching uses a different firmware path. `0xD1` is shared with Battery Boost. | Existing legacy request only; mode and restart behavior still need hardware verification. |

### Fan dust-check start and completion

The shipped `UC_NB_System Diagnosis.dll` (SHA-256
`09bb1e76ce02b447a7569dc0b27631669fcd9174268a7eee0e9f073eca57c0b1`)
adds gates beyond the readable firmware bits. Its `UC_NB_Battery_Base`
visibility check requires modern WMI, board text containing `2651`, MSI's
display LCID `2052`, a readable `FanDustCheck\SuggestFanDustCheckShown` setup
value, and a BIOS suffix in `[0x106, 0x300)` (parsed as hex). The click handler
requires at least `0x112` as well. `RunFanDustChecking` installs a `root\WMI`
watch for `MSI_Event`, then `FanSmartTest.StartFanCheck` sets `0x5B` bit 5 with
read-modify-write. `WMIEventMath` reads the result on `MSIEvt & 0xFF == 65`.
That event is the vendor's completion signal; a cached result or a cleared busy
bit alone cannot establish that a new check finished.

No vendor executable or driver was added in this checkpoint. The new battery
readings need Windows' battery provider; NVIDIA readings need the installed
NVIDIA display driver; webcam and battery preset writes use the existing MSI
WMI schema and firmware transport.
