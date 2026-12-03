# MSI Center 2.0.76.0 — Reverse Engineering Specification

Target package: `https://download-2.msi.com/uti_exe/desktop/MSI-Center.zip`
(595,192,036 B ZIP → `MSI Center_2.0.76.0.exe`, 595,191,856 B Inno Setup 5.4.2 unicode installer,
FileVersion `2.0.76.0`, `LegalCopyright © 2026 Micro-Star INT'L CO., LTD.`)

All analysis below is **static**. Nothing in the package was executed. Every control
mechanism is traced to decompiled method bodies or to an explicitly cited native
artifact; anything that could not be traced is listed in
[§9 Open gaps](#9-open-gaps--live-hardware-probing-required) and is **not** implemented
as a hardware write in the Rust rewrite.

---

## 1. Unpacking chain and component boundary

```
MSI-Center.zip
└── "MSI Center_2.0.76.0.exe"          Inno Setup 5.4.2 (u)  — loader magic rDlPtS…, rev 1
    ├── app/setup.ps1                  Remove-AppxPackage + Add-AppxPackage
    ├── app/AUMIDs.txt                 9426MICRO-STARINTERNATION.MSICenter_kzh8wxbdkxb8p!App
    ├── app/c3a7…121a1.appxbundle      565 MiB AppX bundle (x64 only)
    │   └── "MSI Center_2.0.76.0_x64.appx"
    │       ├── AppxManifest.xml       Full-trust Win32 (runFullTrust), startupTask, protocol msi-mc
    │       └── DCv2/                  ← the entire shipped application (169 files)
    ├── app/MPAP_…_001.provxml         provisioning (AppXPath/LicensePath)
    ├── app/SetAccessRight.exe
    └── app/inno_install.dat

DCv2/Package/MSI Center SDK.exe       Inno Setup 5.4.2 (u), 262 MB  → nested PrePackage/*.exe
    ├── app/MSI.CentralServer.exe      feature/plugin host (support packages, store)
    ├── app/MSI_Central_Service.exe    native helper service
    ├── app/API_Kernel.dll             native: SetPowerPlan/_SendCommand/SMBIOS/HID
    ├── app/CS_CommonAPI.dll           managed common API (C_API, DefineCMD, C_Network, C_Web)
    ├── app/MsiHid.dll                 native HID transport
    ├── app/NB_Support.dll
    ├── app/gcapi_dll.dll              GPU/display control (native)
    ├── app/Data/PackageDataV2.dat     component support and dependency manifest (247 KiB)
    ├── app/Data/DefineBaseV1.dat      base feature definitions
    ├── app/Data/CreatorDataV2.dat     creator-mode definitions
    ├── app/Data/GameDataV4.dat        game profiles
    └── tmp/PrePackage/*.exe           per-module installers (see below)
```

### Module layer (`tmp/PrePackage`)

| installer | Inno ver | state | content |
|---|---|---|---|
| `MSI NBFoundation Service_2.0.2611.1101.exe` | 5.4.2 | **extracted (167 files)** | **hardware layer**: `MSIWMIACPI2.dll`, `MSIWmiAcpi.dll`, `WMILib.dll`, `KernCoreLib64.dll/.Sys`, `MSIAPService.exe`, `gpuControl.exe`, `MSIBatteryCalibration.exe`, `Fan.txt`, `WhisperModeList.txt`, `USB_LED.txt` |
| `Burn Recovery_2.0.0.35.exe` | 5.4.2 | extracted | WinPE recovery images |
| `General Settings_1.0.0.15.exe` | 5.4.2 | extracted | legacy settings module |
| `Power Supply Unit_1.0.0.38.exe` | 5.4.2 | extracted | PSU telemetry |
| `Service_1.0.0.06.exe` | 5.4.2 | extracted | service bootstrap |
| `AI Engine_1.0.2607.2901.exe` | 6.3.0 | **extracted** | `API_NB_AI Engine.dll`, `MSI_AI_Engine.exe` |
| `User Scenario_3.2026`, `My Device`, `Support`, `Engine Lib`, `Engine`, `Case`, `Coreliquid`, `Gaming Gear` | 6.7.0 | **loader reversed, payload not extracted** (see below) | their target DLLs are already present in `DCv2/` (client) and `MSI NBFoundation` (server), which is what this spec analyses |

#### Inno "setup loader revision 2" (6.5.0+)

These installers use a wider loader offset table. Proven byte-for-byte
(`analysis/findings/inno-rev2.md`, resource `RCDATA #11111` at file offset `0xd9524`):

```
  0  12  ID "rDlPtS" + 6 bytes
 12   4  Version = 2
 16   8  TotalSize
 24   8  OffsetEXE                 (setup.e32)
 32   4  UncompressedSizeEXE
 36   4  CRCEXE
 40   8  Offset0 -> setup header ID string
 48   8  Offset1 -> file data
 56   4  reserved
 60   4  TableCRC = crc32 of bytes [0,60)
```

The 53 bytes after the 64-byte header ID string are a setup-header *encryption*
header (`crc32 | use_flag | salt[16] | iterations | nonce[24] | password_test`), and the
block format is `crc32(4) | stored_size u64 | compressed u8` + 4 KiB CRC'd chunks +
LZMA1. innoextract was patched to implement all of that (rev-2 path only), which
validates every CRC but still stops in the Inno 6.7.0 `TSetupHeader` tail.

This costs nothing for the rewrite: the statically recovered payload inventory shows
`User Scenario` ships exactly one DLL (`{app}\API_User Scenario.dll`) and **no**
fan-curve, EC or Whisper configuration files, and the profile logic that DLL would
call is already analysed from `API_NB_Base Module.dll` (`UserScenario.cs`).

### Runtime component boundary

```
UI shell            DCv2.exe (WPF, .NET Framework 4.8 per the shipped config) + UC_*.dll
                     └─ UC_User Scenario.dll     profiles, fan-curve UI, cooler boost
                     └─ UC_NB_Base Module.dll    "Base Module" host UI + scenario model
                     └─ UC_NB_Monitor.dll        monitor dashboard
service layer       MSIAPService.exe  (Windows service, pipe \\.\pipe\MSI_SERVICE_2)
                     └─ NativeNamedPipeServer.cs  ~70 commands: IO, WMI2, registry, process, cert
hardware layer      API_NB_Base Module.dll  (SDK, managed)  ── direct COM/WMI to MSI_ACPI
                     MSIWMIACPI2.dll  WmiAcpiLib2          ── root\WMI  MSI_ACPI
                     WMILib.dll / MSIWmiAcpi.dll (native)  ── legacy 32-bit WMI bridge
kernel driver       KernCoreLib64.Sys + KernCoreLib64.dll   ── port I/O + physmem (WinRing0-class)
device modules      Device/{GM6070,GH70,GK7080,GM08,GM20Elite,GM41W,OSD}/*   peripherals
```

Evidence for the boundary: `MSIAPService/NativeNamedPipeServer.cs`
(`processInputCommandWMI2` dispatch, `Set_WMIACPI2`), `API_NB_BaseModule/API_Base_Module/UserScenario.cs`,
`MSIWMIACPI2/MSIWMIACPI2/WmiAcpiLib2.cs`.

---

## 2. The ACPI WMI transport (verified)

`MSIWMIACPI2.WmiAcpiLib2` (`analysis/decompiled/MSIWMIACPI2/MSIWMIACPI2/WmiAcpiLib2.cs`)

| item | value | source |
|---|---|---|
| WMI namespace | `root\WMI` | `Scope` property, L206 |
| instance path | `MSI_ACPI.InstanceName='ACPI\PNP0C14\0_0'` | `Path` property, L209 |
| method input | property `Data` = embedded instance of `Package_32` or `Package_64`, whose `Bytes` is `byte[32]` / `byte[80]` | `InvokeWmiGet` L531, `InvokeWmiSet` L611 |
| method output | `Data.Bytes[0]` = **Flag** (1 = success), `Data.Bytes[1..]` = payload | `InvokeWmiMethod` L1534 |
| `Get_*` parameter packing | `Bytes[0]=param1, Bytes[1]=param2, Bytes[2]=param3`, rest zero | `InvokeWmiGet` L575 |
| `Set_*` parameter packing | `Bytes[0]=param`, `Bytes[1..]=payload` (`Header_Length_For_Set_Method = 1`) | `InvokeWmiSet` L630 |
| package selection on set | `Package_64` when method name contains `64` **or** `dataLength > 32`, else `Package_32` | `InvokeWmiSet` L634 |
| no-parameter methods | `Get_WMI`, `Get_EC`, `Get_EC2`, `GetPackage` (invoked with `null` inParams) | `InvokeWmiGet` L543 |

### 2.1 Version handshake

* `Get_WMI` (no params, 2-byte buffer) → `Data[0] = major`, `Data[1] = minor`;
  value `< 2` (or a failed call) means the machine only has the legacy path.
  (`Parse_WMI_Info` L1113)
* `Get_EC` (no params, 29-byte buffer) → `Data[0] == 1`; `Data[1]` flags:
  bit7 Tiger-Lake platform, bit6 EC RAM page changed, bits5:4 EC RAM main
  version, bits3:0 sub version; `Data[2..29]` = EC firmware version/date string.
  (`Parse_EC_Info` L1135)

`WmiMajorVersion` selects the ABI: `< 2` legacy, `2` = V2 table, `>= 3` = V3 table
(`InvokeWmiMethod` L1536, `ExecuteWmiMethod` L1367). V3 replaces V2 for every
method in `MethodNames_V3` — including a different (shorter) data length per method.

### 2.2 Method table (verified from `DataLength` / `DataLength_V3` tables)

V2 (`enum Methods`, index order) — data length per `param` (0…n):

| idx | method | V2 length(param→len) | V3 length | used for (verified caller) |
|---|---|---|---|---|
| 0 | `Get_WMI` | — → 2 | 2 | version handshake |
| 1 | `Get_EC` | — → 29 | 29 | EC firmware string |
| 2/3 | `Get_/Set_BIOS` | 8, 8, 4, 6, 6 | 32 | BIOS variables |
| 4/5 | `Get_/Set_SMBUS` | 1, 1, 2, 16, 16, 3 | 39 | SMBus transactions |
| 6/7 | `Get_/Set_MasterBattery` | 2, 8, 8, 8, 8 | 26 | battery info |
| 8/9 | `Get_/Set_SlaveBattery` | 2, 8, 8, 8, 8 | 26 | 2nd battery |
| 10/11 | `Get_/Set_Temperature` | 3, 8, 8 | 8 | temperature blocks |
| 12/13 | `Get_/Set_Thermal` | 2, 7, 7, 7 | 58 | thermal blocks — **param 3, byte0 = EC 0x98** |
| 14/15 | `Get_/Set_Fan` | 8, 8, 8, 8 | 8 | fan curve block per fan |
| 16/17 | `Get_/Set_Device` | 2, 6 | 8 | device switches — **param 1 = 6-byte device block** |
| 18/19 | `Get_/Set_Power` | 3 | 3 | power block |
| 20/21 | `Get_/Set_Debug` | 8, 2 | 10 | debug |
| 22/23 | `Get_/Set_AP` | 6, 3, 7, 8 | 16 | **param 0 = 6-byte "AP" block (profile/keyboard/VGA state)**; param 1 = 3-byte fan-mode block |
| 24/25 | `Get_/Set_Data` | 1 | 1 | **generic EC byte/range access: param = EC offset** |
| 26/27 | `Get_/SetPackage` | 16 | 16 | 16-byte generic package |
| 28/29 | `Get_/Set_64Byte` | 64 | 64 | 64-byte block |
| 30/31 | `Get_/Set_5Byte` | 5 | 5 | 5-byte block |
| 32/33 | `Get_/Set_Byte` | 1 | 1 | single byte |
| 34 | `Get_EC2` | 31 | 31 | 31-byte EC page |
| 35/36 | `Get_/Set_Range` | 31 × 256 | 31 × 256 | 256-page EC dump |
| — | `Get_/Set_PE` | — | 64 | V3 only |
| — | `WMI_SEND_V1_out/in` | — | 31 | V3 only |

**`Set_Data` is the write primitive**: `Set_Data(ec_offset, payload[1..n])` writes
`payload` starting at EC RAM offset `ec_offset`; `Get_Data(ec_offset, n)` reads it back.

---

## 3. Verified EC register map (from decompiled call sites)

Every row below is a literal `Set_Data(<offset>, …)` / `Get_*` call in decompiled
managed code. Offsets are EC RAM byte offsets as used by `Set_Data`/`Get_Data`.

| EC | bits | meaning | evidence |
|---|---|---|---|
| **0x50** | all | **PL1 long power limit (W)** | `UserScenario.cs` `setPowerLimit_PL1` → `WMI2.Set_Data(80, …)` |
| **0x51** | all | **PL2 short power limit (W)** | `setPowerLimit_PL2` → `Set_Data(81, …)` |
| **0x60** | b7 | dynamic boost enable; b6:0 = dynamic boost (W, default 25) | `setDynamicBoost`: `b \|= 0x80; Set_Data(96,[b])` |
| **0x61** | all | thermal target (°C, default 87) | `setThermalTarget`: `Set_Data(97,[v])` |
| **0x98** | b7 | **Cooler Boost** on/off; b6:0 rest of the byte preserved | `UserScenario.IsCoolerBoost` get/set (L170–L240) |
| **0xD2** | b7,b6 | shift-capable / shift-activated | `Shift.cs` `CalculateNewShiftModeValueInEC` |
| **0xD2** | b3:0 | **performance profile code** — see §4 | `Shift.cs` `SetShiftModeValueInEC` → `Set_Data(210,[v])` |
| **0xD3** | b7 | keyboard backlight on/off | `setScenario()`: `num = (b & 0x7F) + KB; Set_Data(211,[num])` |
| **0xD3** | b6:0 | keyboard backlight level | same |
| **0xD4** | b7 | **custom fan curve enabled** (0 = auto curve, 1 = user curve) | `Auto_Fan()` clears, `Adv_Fan()` sets, both → `Set_Data(212,[v])` |
| **0xD7** | b6:0 | **battery charge ceiling in %** (`0x64`=100, `0x50`=80, `0x3C`=60) | `MSIBatteryCalibration/MainWindow.cs` L748 `[EC 0xD7] … 0x64=100/0x50=80/0x3C=60` |
| **0xD7** | b7 | charge limit enable | same |
| **0x2C** | b3 | display/backlight feature enable | `C_GeneralSettings.cs` L362 `Set_Data(44,[…b3…])` |
| **0x2E** | b1 | webcam enable | `C_GeneralSettings.cs` L484 `Set_Data(46,…)` |
| **0x2F** | b2 | quick-charge (QC3) enable | `C_GeneralSettings.cs` L1434 `Set_Data(47,…)` |
| **0x5B** | b5 | fan-check start flag | `C_GeneralSettings.StartFanCheck` → `Set_Data(91,…)` |
| **0xD0** | b0 | "power surge level" (CN SKU only) | `C_GeneralSettings` L1144 `Get_Data(208)`/`Set_Data(208)` |
| **0xBE** | value | VGA-switch acknowledgment, written with `2` | `C_GeneralSettings` L1621 `Set_Data(190,[2])` |
| **0xD1** | b0 | **legacy "switch to discrete GPU" request**: `(old & 0xFC) \| 0x01` | `UC_General_Setting.GraphicsSwithc`, legacy path |

Reading a byte before a read-modify-write uses the block read that carries it
(the service uses `Get_Device(1,6)`, `Get_AP(0,6)` or `Get_Thermal(3,7)`), and
modern code reads the raw byte with `Get_Data(offset,1)`.

### 3.1 Composite read blocks (resolved)

The same method carries a *different* payload per `param`; the mapping below is
cited to the consumer that decodes it.

| call | bytes | layout (verified) | evidence |
|---|---|---|---|
| `Get_Temperature(0)` | 3 | `[0]` **CPU package °C**, `[1]` **dGPU °C**, `[2]` unused (read then discarded); `0`/`255` = "no sensor" | `API_NB_Monitor/PerformanceMonitor.cs:1300-1305`, consumed `:1332-1348`, `:1425-1442` |
| `Get_Temperature(1)` | 8 | `[0],[3],[4],[5],[6],[7]` = six **CPU** fan-curve **temperature** breakpoints °C (bytes 1,2 unused) | `API_NB_BaseModule/UserScenario.cs:807-816`, stored `:977` |
| `Get_Temperature(2)` | 8 | same layout, six **GPU** curve temperatures | `UserScenario.cs:887-896` |
| `Get_Thermal(3)` | 7 | `[0]` bit7 = **Cooler Boost**; bytes 1..6 unused by every consumer | `UserScenario.cs:3477-3495` |
| `Get_Thermal(0..2)` | 2/7/7 | no consumer found | — |
| `Get_Fan(0)` | 8 | **four big-endian 16-bit tach counters**: `[0..1]` CPU, `[2..3]` GPU, `[4..5]` fan3, `[6..7]` fan4; `RPM = 480_000 / count` | `PerformanceMonitor.cs:2011` (`CalculateFanSpeed(int H, int L)`), called `:2051-2062` |
| `Get_Fan(1)` | 8 | `[1..6]` = six **CPU** fan-curve **duty** breakpoints; `[0]`,`[7]` reserved | `UserScenario.cs:817-826` read, `:3638-3695` write-back |
| `Get_Fan(2)` | 8 | same, **GPU** duty curve | `UserScenario.cs:897-906` |
| `Get_Fan(3)` | 8 | no consumer found | — |
| `Get_AP(0)` | 6 | `[1]` bit1 = VGA switch pending; `[2]` = EC 0xD2 mirror; `[3]` = EC 0xD3 mirror | `Shift.cs`, `setScenario` |
| `Get_AP(1)` | 3 | `[0]` bit7 = custom fan curve active | `Auto_Fan`/`Adv_Fan` |
| `Get_Device(1)` | 6 | `[0]` bit1 webcam, bit6 **VGA type**; `[1]` bit2 QC3; `[2]` bit3 backlight feature | `C_GeneralSettings.cs` |
| `Get_AP(2..3)` | 7/8 | no consumer found | — |

**Fan curve = (temperature, duty) pairs.** The EC stores the six duty points in the
`Get_Fan(1|2)` block and the matching six temperature breakpoints in the
`Get_Temperature(1|2)` block; the vendor reads both and rebuilds the editor state.

## 4. Feature → mechanism (in scope)

### 4.1 Performance profile / User Scenario

**Verified encoding** (`Shift.cs`, `ShiftType` enum and `CalculateNewShiftModeValueInEC`):

```
value = 0xC0 | code          // bit7 = shift capable, bit6 = shift activated, bits2:0 = code
code: Comfort=0, Green=1, ECO=2, User=3, Sport=4, PowerSurge=5, Manual=6
ShiftType ordinal (saved Performance): Sport=0, Comfort=1, Green=2, ECO=3,
                                       User=4, PowerSurge=5, Manual=6
write: Set_Data(0xD2, [value])
read : Get_AP(param 0, 6 bytes) -> Data[2]
legacy fallback: root\WMI  SELECT System FROM MSI_System  (index 7)
```

The notebook Base Module UI (`UC_User_Scenario.ScenarioIndex_UI_Change`) uses
`1` = Extreme Performance, `2` = Balanced, `3` = Silent, `4` = Super Battery,
`5` = User/Customize. Intelligent is a separate setting. `setScenario()` maps the UI index to
`setShift(Scenario_Info.Performance)` → `Shift.CurrentShiftType` → EC 0xD2, plus
`setFan(Scenario_Info.Fan)`, `Set_TDP()` and `setPowerMode(Index)`.

### 4.2 Power limits (TDP)

```
setPowerLimit(PL1, PL2):
    Set_Data(0x50, [55])      // safe intermediate: PL1 dropped first
    Set_Data(0x51, [PL2])
    Set_Data(0x50, [PL1])     // PL1 raised last
```
Manual mode only (`Scenario_Info.Index == 3`); otherwise `setPowerLimit(0,0)` reverts.
Companion knobs: `Set_Data(0x60, [25|0x80])` dynamic boost, `Set_Data(0x61, [87])`
thermal target. (`UserScenario.Set_TDP` / `Set_PRC`, L3154–L3176, L3106.)

### 4.3 Fan control

Three independent levers:

1. **Cooler Boost** — `EC 0x98` bit7.
   ```
   b = Get_Thermal(3,7).Data[0] ; b = b with bit7 = on ; Set_Data(0x98,[b])
   ```
2. **Fan curve (advanced/manual)** — per fan, `Get_Fan(idx,8)`, overwrite
   `Data[1..6]` with the six curve points, `Set_Fan(idx, Data)`, then
   `Set_Data(0xD4, EC0xD4 | 0x80)` to activate the custom curve.
   `Auto_Fan()` clears bit7 of `0xD4` (returns to the EC's own curve).
   Fan indices used by MSI: `1` = CPU, `2` = GPU, `3` = third fan (`0` unused in
   `Adv_Fan`); the UI allows up to 4 (`UC_CC_FanControl.FanControlCount = 4`).
3. **Whisper / fan-count model gating** — `Fan.txt` (`model:count`) and
   `WhisperModeList.txt` (comma list of model codes, e.g. `15G,17N,157,15F2,…,
   Titan 18 HX A2WJ,…`) shipped next to the service.

`setFan(mode)` mapping (UI "Fan Mode"): `0` = Auto/default curve,
`1` = High/user curve, `2` = Cooler Boost, `3` = Menu curve.

### 4.4 Battery charge limit / calibration

```
read : Get_Data(0xD7, 1)  -> bits6:0 = ceiling %, bit7 = limit enabled
write: Set_Data(0xD7, [(enable<<7) | pct])     // pct in 0x3C..0x64 (60..100)
```
(`MSIBatteryCalibration/MainWindow.cs` L748, L3985–L4045.)

Battery state itself (percentage, AC line, charge rate, remaining time) is read
via standard `GetSystemPowerStatus` / `Win32_Battery`, not via the EC.

### 4.5 Telemetry readout (local only)

All local, all verified:

| quantity | mechanism | state |
|---|---|---|
| CPU package °C | `Get_Temperature(0)[0]` | verified |
| dGPU °C | `Get_Temperature(0)[1]` | verified |
| CPU fan RPM | `Get_Fan(0)[0..1]`, `RPM = 480_000 / (hi<<8 \| lo)` | verified formula, see note |
| GPU fan RPM | `Get_Fan(0)[2..3]` | verified |
| chassis fan RPM (fan3/fan4) | `Get_Fan(0)[4..7]`, only read when `Fan.txt` says the model has 3/4 fans | verified layout; per-model gating from `Fan.txt` |
| fan-curve duty points | `Get_Fan(1|2)[1..6]` | verified |
| fan-curve temperature breakpoints | `Get_Temperature(1|2)[0],[3..7]` | verified |
| profile / cooler boost / keyboard / charge | `Get_AP`, `Get_Thermal(3)`, `Get_Data` | verified |
| battery % / AC / charging | `GetSystemPowerStatus` | n/a (OS API) |
| CPU/GPU **usage, clocks, power** | NVML / performance counters inside `API_NB_Monitor` | out of scope here (not EC, not implemented) |

Note on RPM: the constant `62.5` and the `*2` are read straight from
`CalculateFanSpeed`; the physical interpretation (62.5 µs tach tick, 2 pulses/rev) is
**inferred**, so a factor-of-two error would show as exactly 2× the real RPM. The
rewrite exposes the value the vendor computes and prints "no signal" for a zero counter.

The vendor's older `api_GetCPUfanSpeed` / `api_GetSYSfanSpeed` path is **dead code** in
2.0.76.0: `MSIAPService.WinIO` never assigns those delegate fields (no `stsfld` in the
type), so the `MBCTL_*` pipe commands always answer `…;ERR`. The live path is
`GFAN_REQ` → `Get_Fan`, which is what this rewrite uses. That also means the
`KernCoreLib64.Sys` port-I/O driver is not needed for fan telemetry.

### 4.6 Keyboard / chassis lighting

Only EC-level backlight is verified: level `EC 0xD3` bits6:0, on/off bit7.
Per-key / Mystic Light effects are **out of scope** — they go through
`MSILedDll_MyDevice.dll` / `Mystic Light/MsiGKbApi_x64.dll` / `MsiHid.dll` HID
report protocols that were not resolved (see §9).

### 4.7 GPU switch / MUX

Two distinct mechanisms, both traced:

**Legacy request (implemented, read-only by default)**

```
read : Get_Device(param 1)[0] bit 6   -> VGA_Type (discrete vs hybrid output)
       Get_AP(param 0)[1]    bit 1   -> switch pending
write: Set_Data(0xD1, (old & 0xFC) | 0x01)     // "request discrete", not a mode index
ack  : Set_Data(0xBE, 2)                       // ACPI side acknowledges
```

The value is a *request*: the mode index never reaches the EC. A restart is
mandatory — the vendor follows the switch with `shutdown /s` (S5) so the firmware can
re-train the display path.

**Three-mode MUX (not implemented)**

Newer machines store Hybrid / Discrete / Integrated in the UEFI variable
`MsiDCVarData` `{DD96BAAF-145E-4F56-B1CF-193256298E99}`, **byte 5 bits 1:0**
(`0` hybrid, `1` discrete, `2` integrated); the same byte carries capability bits
(bit4 new-switch support, bit5 UMA, bit6 discrete, bits3:2 current mode). It is written
by the vendor's `OmApSvcBroker` service and requires a privileged UEFI variable write
plus a forced shutdown, so it is out of scope for a no-service, no-driver tool and is
reported as unsupported (spec §9).

`gpuControl.exe` in the payload is **not** a MUX tool: it is a 112-line WPF shim that
calls `GInf.dll` `SetGPUOC`/`SetMemoryOC` (GPU overclock), with no EC, ACPI, registry or
IOCTL access.

### 4.8 Power scheme (standard API)

`UserScenario.setPowerMode` calls
`PowerSetUserConfiguredACPowerMode` / `PowerSetUserConfiguredDCPowerMode`
(`powrprof.dll`) with GUIDs selected by scenario index:

| scenario index | AC / DC scheme |
|---|---|
| 1 Extreme | Performance / Performance |
| 2 Balanced | Balanced / Balanced |
| 3 Silent | (none — leaves the scheme) |
| 4 Super Battery | Effective / Effective |
| 5 User / Customize | Balanced / Effective |

`Set_TDP()` selects Windows mode index 5 regardless of the scenario if the
separate `Intelligent` registry value is 1.

---

## 5. Privilege model

| operation | required privilege | why |
|---|---|---|
| `MSI_ACPI` WMI method invocation | **Administrator** | ACPI WMI method execution is restricted to elevated callers; the shipped design puts every call in `MSIAPService`, a service running as `LocalSystem` |
| fan / power-limit / profile / charge-limit writes | **Administrator** (same path) | all are `Set_Data` on `MSI_ACPI` |
| EC access when `WmiMajorVersion < 2` | **Administrator + kernel driver** | `KernCoreLib64.Sys` (`GetPortVal`/`SetPortVal`/`MapPhysToLin`) or the `0xFC0008xx` physical EC window |
| named-pipe IPC | any local user | SDDL `D:P(A;OICI;GRGW;;;AU)(A;OICI;GA;;;BA)(A;OICI;GA;;;SY)` — **this is a design weakness of the original**: any authenticated user can ask the SYSTEM service to write EC/BIOS/memory, run a signed executable, or touch the registry |
| power scheme change | standard user | `PowerSetUserConfigured*PowerMode` operates on the current user's scheme |

The rewrite has **no service and no pipe**: it calls `root\WMI` itself and
therefore requires the user to run it elevated (a clear UAC prompt) instead of
shipping an always-on SYSTEM broker.

---

## 6. Model / board gating

* Board identity: `HKLM\HARDWARE\DESCRIPTION\System\BIOS\SystemProductName`
  (`SharedData/API.cs` L363, `MSI.CentralServer/C_NB_Features.cs` L25,
  `UC_General_Settings/UC_MainEntry.cs` L257).
* Fan count per model: `Fan.txt` — `"<marketing name>:<n>"`, n ∈ {1,3,4}
  (e.g. `Titan GT77HX 13VI:4`, `Stealth GS66 12UG:3`, `Thin GF63 12UC:1`).
* Whisper-mode support: `WhisperModeList.txt` — comma separated model codes
  (`15G,17N,157,15F2,…,1861,1862`).
* USB-LED chassis: `USB_LED.txt`.
* Component support manifest: [`Data/PackageDataV2.dat`](dat-formats.md), decoded.
  The registry tree `HKLM\SOFTWARE\WOW6432Node\MSI\MSI Center\Component\Base Module\…`
  and firmware probes supply separate control-level policy and state.

**Fallback behaviour** in the original: if `WmiMajorVersion < 2` every hardware
feature silently degrades to the driver/port path; if a capability flag is
missing the UI element is removed rather than disabled.

Rewrite policy: capability-gated features are read-only until the ACPI WMI
handshake succeeds; fan count comes from `Fan.txt` when present, otherwise 2,
clamped to 4.

---

## 7. Stripped components (excluded from the rewrite)

| component | file(s) | why excluded |
|---|---|---|
| account / login / registration | `Microsoft.Identity.Client.dll` (MSAL), `UC_My Device.dll`, `UC_MSI Router.dll`, `registration_product.cs`, `Facebook.dll` | cloud, credentials |
| cloud endpoints | see §8 | network |
| feature store / plugin downloader | `MSI.CentralServer.exe`, `API_LiveUpdate_x64.dll`, `UC_NB_Live Update.dll`, `OneDC_Updater.exe`, `PackageDataV2.dat` installer entries | downloader / updater |
| auto-updater | `API_LiveUpdate_x64.dll`, `liveupdate.msi.com` | updater |
| telemetry / analytics | `C_Web`/`C_Network` in `CS_CommonAPI.dll`, `websocket-sharp.dll`, `Microsoft.Web.WebView2`, promotion feeds in `DCv2.exe` | telemetry |
| game booster / AI engine | `UC_AI Engine.dll`, `UC_NB_AI Engine.dll`, `Microsoft.AI.Skills.SkillInterface.dll`, `AI Engine_*.exe` | out of scope gimmick |
| voice / noise | `API_MSIxVoiceModLib.dll`, `NahimicAPI.dll`, `XearAudio.dll`, `NAudio.dll` | out of scope |
| crash reporter | `UC_Analysis.dll`, `UC_Support.dll` upload paths | telemetry |
| RGB effects | `MSILedDll_MyDevice.dll`, `CMSILedDll.dll`, `Mystic Light/*`, `Coreliquid/*`, `ffmpeg.exe` | out of scope / unresolved protocol |
| burn recovery / backup | `Burn Recovery/*`, `RE_DRIVE2/*`, `msiRecovery.exe` | out of scope |
| LAN manager / WiFi analysis / router | `UC_LAN Manager.dll`, `UC_WiFi Analysis.dll`, `UC_MSI Router.dll` | network |
| kernel driver | `KernCoreLib64.Sys`, `KernCoreLib64.dll`, `WinIO.cs` | unsafe port-I/O driver; not needed when ACPI WMI ≥ 2 |

---

## 8. Network / telemetry endpoint inventory (from static strings)

Extracted from 176 DLL/EXE in `DCv2/`, `sdkroot/app/`, `pre/` — ASCII **and**
UTF-16 string tables, certificate/CRL/schema noise removed.

**Service endpoints (all removed):**

```
https://liveupdate.msi.com/autobios/OneDC                       (DCv2.exe)
https://liveupdate.msi.com/autobios/OneDC/Release               (DCv2.exe)
https://liveupdate-2.msi.com/autobios/msicenter                 (CS_CommonAPI.dll)
https://liveupdate.msi.cn/autobios/msicenter                    (CS_CommonAPI.dll)
https://liveupdate.msi.com/autobios/msi_product_pic/MB/4490/list_4490_1p0.dat   (UC_DYNAMIC DASHBOARD.dll)
https://account.msi.com/api/Yef7qPUtpw6ZAqgk[/ask-quick-login|/verification]
https://account.msi.com/api/ygxZaH9cVF3PtD6N
https://account.msi.com  (+ /<lang>/{unsubscribe,terms/member,terms/privacy_policy}, /auth/forgetPassword)
https://account.msi.cn   (+ same paths, zh-Hans/zh-Hant)
https://register.msi.com/ap_register/       https://register.msi.com/rest/ZeyATrASwupacu7w?msiakey=…
https://register.msi.com/home/login?ref=service/ocss
https://webservice.msi.com …                https://download.msi.com/uti_exe/gaming-gear/Nahimic_for_Headset.zip
https://www.msi.com/Landing/MSI-Center      https://www.msi.com/faq/notebook-1774
https://cn.msi.com/faq/notebook-8845        https://www.msi.com/Gaming-Gear/MAESTRO-500-WIRELESS/support
https://login.microsoftonline.com           https://aka.ms/msal-net-telemetry
```

**Transport code that must not survive:** `HttpClient`/`WebRequest` in `C_Web`,
`C_Network`; `websocket-sharp`; MSAL; `Microsoft.Web.WebView2`; the `wininet.dll`
`InternetGetConnectedState` import in `MSIAPService` (`NativeNamedPipeServer.cs` L1261).

**Local (kept) channels only:** `root\WMI`, registry, named pipes of the original
(not re-implemented), HID (not implemented).

---

## 9. Open gaps

Status after the second analysis pass. "Closed" means the answer is now traced to a
call site; the remaining items are genuinely unresolvable without hardware or a
firmware/ASL image.

| # | item | state |
|---|---|---|
| 1 | CPU/GPU temperature sensor mapping | **closed** — `Get_Temperature(0)[0]` = CPU °C, `[1]` = dGPU °C (`PerformanceMonitor.cs:1300-1305`) |
| 2 | Fan curve semantics | **closed** — six temperatures in `Get_Temperature(1\|2)`, six duties in `Get_Fan(1\|2)` bytes 1..6 |
| 3 | Fan RPM tachometer | **closed for the ACPI path** — `Get_Fan(0)` = four big-endian 16-bit counters, `RPM = 480_000 / count`. The physical constant (62.5 µs, 2 pulses/rev) is inferred. The legacy `api_Get*FanSpeed` native path is dead code and not needed. |
| 4 | GPU MUX | **closed for the legacy request** (`EC 0xD1`), **out of scope for the 3-mode UEFI variable** (`MsiDCVarData`, needs a service + UEFI write + S5) |
| 5 | `0xD1` semantics | **closed** — legacy GPU switch request |
| 6 | Whisper Mode register | **closed, not EC** — it is NVAPI (`GInf2.dll` → `nvapi_QueryInterface` id `0xD2561B69`), so it is excluded, not reimplemented |
| 7 | `Get_Thermal(0..2)`, `Get_AP(2..3)`, `Get_Fan(3)` | **open** — no consumer in any shipped binary; the rewrite reads them only in `probe` |
| 8 | Firmware-side EC offsets behind `Get_Fan` / `Get_Temperature` | **open** — resolved by the ACPI/BIOS ASL, not present in the package; irrelevant to this design because the ACPI methods are the interface |
| 9 | EC page banking (`Get_EC` bit6) | **open** — nothing in the managed layer addresses offsets ≥ 0x100 |
| 10 | `PackageDataV2.dat` component manifest | [Decoded](dat-formats.md). The 1.2.3 rewrite gates controls through the ACPI interface and `Fan.txt`; it does not use this manifest for optional module visibility. |
| 11 | Inno 6.7 module payloads | **loader fully reversed, extraction still blocked** by the 6.7.0 header tail; the payload inventory recovered statically shows these modules ship only DLLs already analysed (`API_*`) and no config data — `analysis/findings/inno-rev2.md` |

Remaining live-probing value is now small: `probe` still dumps every block so a user can
confirm the header byte order of `Get_Fan(0)` on a 3/4-fan model and the RPM factor
against an independent tach source.

## 10. Safety rules applied in the rewrite

1. Every hardware write goes through `msi_hw::SafetyGate`; the default mode is
   **read-only / dry-run** — writes are printed, not issued.
2. Writes require an explicit `--apply` **and** a per-feature confirmation of
   the value range:
   * PL1/PL2: 5…`pl_max` W (default ceiling 250, hard floor 5) with the original
     safe ordering (drop PL1 → write PL2 → raise PL1)
   * thermal target: 60…100 °C
   * dynamic boost: 0…30 W
   * fan curve points: 0…100 %
   * charge ceiling: 50…100 %
   * profile code: only the seven verified codes
3. Cooler Boost, fan curve and profile writes are always read-modify-write on
   the byte that carries the field, so unrelated bits are preserved exactly as
   the original does.
4. No kernel driver, no port I/O, no physical-memory access, no named pipe, no
   process execution, no registry writes.
5. A write is read back through the same `Get_Data`/`Get_*` block and reported
   as verified or failed; the tool never claims success on a bare WMI return code.

---

## 11. Spec → implementation map (Rust deliverable)

| spec section | Rust module | test |
|---|---|---|
| §2 WMI transport, Package_32/64, flag extraction | `msi-hw/src/wmi.rs` | compile-checked for `x86_64-pc-windows-gnu`; exercised end-to-end through `EcBus` with `MockBus` |
| §2.2 method/data-length table | `msi-hw/src/regs.rs` (`Method::payload_len`) | `probe_is_read_only` |
| §3 EC register map | `msi-hw/src/regs.rs` (`mod ec`, `field_name`) | every codec test asserts the offset |
| §4.1 profiles (`0xC0 \| code`) | `msi-hw/src/profile.rs` | `profile_codes_match_the_traced_enum`, `profile_encode_keeps_capability_bits` |
| §4.2 PL1/PL2 ordering, boost, thermal | `msi-hw/src/power.rs` | `power_limits_use_the_safe_ordering`, `power_limits_are_bounded` |
| §4.3 Cooler Boost, fan curve, `Fan.txt` | `msi-hw/src/fan.rs` | `cooler_boost_preserves_low_bits`, `fan_curve_lands_in_bytes_1_to_6_and_enables_custom_curve`, `fan_table_parses_the_shipped_format` |
| §4.4 charge ceiling | `msi-hw/src/battery.rs` | `charge_limit_encoding_matches_the_calibration_tool` |
| §4.5 CPU/GPU °C, fan RPM, curve temps | `msi-hw/src/telemetry.rs` (`read_temperatures`, `tach_to_rpm`, `read_fan_tach`, `read_curve_temps`) | `fan_tach_conversion_matches_the_vendor_formula`, `temperatures_decode_and_map_sentinels`, `curve_temperatures_use_bytes_0_3_4_5_6_7` |
| §4.7 GPU state + legacy request | `msi-hw/src/gpu.rs` | `discrete_request_preserves_the_upper_bits`, `gpu_state_decodes_the_vendor_bits`, `discrete_request_is_a_single_byte_read_modify_write` |
| §4.6 keyboard backlight | `msi-hw/src/keyboard.rs` | `keyboard_backlight_encoding` |
| §5 privilege model | `msi-hw/src/gate.rs` (`require_write_abi`), README "Safety model" | `abi_gating_rejects_legacy` |
| §6 model gating | `msi-hw/src/capability.rs` | `fan_table_parses_the_shipped_format`, `whisper_list_parses` |
| §7/§8 exclusions | absence of any network dependency (VERIFICATION.md §1–§4) | `cargo tree` + import-table audit |
| §9 open gaps | `opencenter probe`, `opencenter probe --ec-dump` (read-only) | `probe_is_read_only` |
| wire format (§2) | `msi-hw/src/wire.rs` | `set_data_wire_layout`, `get_temperature_wire_uses_param_index`, `sixty_four_byte_method_needs_package64`, `reply_flag_is_checked` |
| §10 safety rules | `Mode::DryRun` default in `main.rs`, bounds in `regs::limits` | `dry_run_never_writes`, `apply_mode_writes_through` |

### Gate status for write operations

Writes are implemented but **cannot** reach hardware by accident:

1. `main.rs` selects `Mode::DryRun` unless `--apply` is present.
2. `Mode::DryRun` is enforced by a bus wrapper, not by a flag inside each feature,
   so a missed check cannot leak a write.
3. ABI < 2 is refused outright (`Error::LegacyAbiRequired`) instead of falling
   back to the vendor's kernel port-I/O driver.
4. Every apply is read back and reported `verified: true` / `verified: false`.

The remaining uncertainty in §9 is about *decoding* (sensor index → quantity) and
*unverified writes* (GPU MUX, EC banking, whisper mode) — none of those is
implemented as a write. The one calibration tool the user needs is
`opencenter probe`, which is read-only by construction.

---

## 12. Evidence index

| file | content |
|---|---|
| `analysis/findings/monitoring.md` | full production chain for temperatures/RPM, byte-by-byte layouts, every WMI class/property, per-class consumers |
| `analysis/findings/native-fan-mux-whisper.md` | fan tach path (and why the native `api_*` path is dead), GPU MUX (EC vs UEFI variable), Whisper Mode (NVAPI) |
| `analysis/findings/dat-formats.md` | vendor data-file containers (`Fan.txt`, `!!MSI!!` armored blob) |
| `analysis/findings/inno-rev2.md` | the rev-2 Inno loader layout and what could be extracted from it |
| `analysis/decompiled/` | ILSpy output for every assembly analysed (`API_NB_Monitor`, `API_NB_BaseModule`, `MSIWMIACPI2`, `MSIAPService`, `UC_*`, …) |
