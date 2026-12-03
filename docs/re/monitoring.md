# MSI ACPI-WMI sensor index mapping — static findings

Target: `MSI Center 2.x` (DCv2 / NBFoundation 2.0.2611.1101), Windows, .NET/WPF.
Method: static decompilation only (ILSpy 8.2). No MSI binary was executed.
All paths below are relative to `/root/OpenCenter` unless absolute.

* App tree: `work/appx/DCv2/` (UI host `DCv2.exe` + plugin DLLs)
* Service/SDK tree: `work/pre/MSI_NBFoundation_Service_2.0.2611.1101/pf/MSI/MSI Center/`
* Decompiled output: `analysis/decompiled/…` (`DCv2`, `API_NB_Monitor`, `API_NB_BaseModule`,
  `MSIAPService`, `NamedPipeClientLib`, `MSIWMIACPI2`, `UC_NB_Monitor`, `UC_Mystic_Light`, …)

Confidence vocabulary used below:
**observed** = literal call/constant cited; **inferred** = consistent with cited code but not
proven; **unknown** = not determinable from these artifacts.

---

## 0. TL;DR — the production chain (answers Q1)

```
UC_NB_Monitor.dll  (WPF UI, plugin inside DCv2.exe)
  UC_Monitor/UC_P_MainEntry.cs:990 / UC_MainEntry.cs:1656
      C_Client.SendData(ComponentID, "UpdateAll")            -> 127.0.0.1:<SDK port>, TCP
                                          |
                                          v
API_NB_Monitor.dll  (server-side SDK plugin, IPlugin_SDK)
  API_Monitor/PluginClass.cs:104   case "UpdateAll":
      C_Monitor.GetAllMonitoringData()  ->  PerformanceMonitor.GetAllPerfMon()
                                          |
                                          v
PerformanceMonitor.UpdateAll()          API_Monitor/PerformanceMonitor.cs:1282
      Get_Temperature(0)  -> CpuTemperature / GpuTemperature   (:1300-1305, :1425-1442)
      Get_Fan(0)          -> CpuFanSpeed / GpuFanSpeed / Fan3 / Fan4  (:1414-1421, :2025-2065)
                                          |
                                          v
MSIWMIACPI2.WmiAcpiLib2.InvokeWmiMethod(...)   root\WMI
      MSI_ACPI.InstanceName='ACPI\PNP0C14\0_0'  (MSIWMIACPI2/WmiAcpiLib2.cs:206-209)
                                          |
                                          v
      JSON (Define_MonitoringData) back to the UI, which only copies fields
      (UC_Monitor/UC_P_MainEntry.cs:1015-1022, UC_MainEntry.cs:1766-1773)
```

The values are **not** produced in the UI process and **not** from
LibreHardwareMonitor/NVML as a temperature source. `API_NB_Monitor.dll` is the only
producer, and it reads them from the MSI ACPI-WMI blocks (with a legacy WMI-class
fallback for `WmiMajorVersion < 2`). NVML/`nvml.dll` is used in the same assembly only
for GPU **usage/clocks/name** (`API_Monitor/AITops.cs`, `GetGpuUsage`), never for
temperature (grep for `nvml` in `API_Monitor/*.cs` hits only `AITops.cs` and
`UC_MainEntry.NVWarrper` in the UI plugin).

Candidates explicitly **excluded** by search (no sensor code found):
`MSI.CentralServer.exe` (only HW inventory/monitor-EDID, `EX_HWInfo.cs`),
`API_Kernel.dll` (`work/sdk/sdkroot/app/`, no temp/fan strings),
`MonitorControlLibrary*.dll` / `CMonitorControlLibrary.dll` (display colour
temperature / DDC-CI only), `DCv2.exe` (UI shell; its only `Temperature` is the
°C/°F unit preference, `DCv2/UC_Setting.cs:530`).

---

## 1. Quantity → mechanism → evidence (Q1)

| Quantity (JSON field) | Mechanism actually used | Source file:line | Confidence |
|---|---|---|---|
| `CpuTemperature`, `CpuTemperature_int` | `Get_Temperature(0)` reply `Data[0]`; `0`/`255` → "N/A" | `analysis/decompiled/API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:1300`, `:1425-1442` | observed |
| `GpuTemperature`, `GpuTemperature_int` | `Get_Temperature(0)` reply `Data[1]`; `0`/`255` → "N/A" | same file `:1300-1305`, `:1332-1348`, `:1386-1401` | observed |
| `CpuFanSpeed` | `Get_Fan(0)` reply bytes 0,1 → tach → RPM | `:2051`, `:2054`, `:1414-1421` | observed |
| `GpuFanSpeed` | `Get_Fan(0)` reply bytes 2,3 → tach → RPM | `:2055` | observed |
| `GpuFanSpeed3` (server-side C# name `Fan_FanSpeed3`) | `Get_Fan(0)` bytes 4,5, only when `FanCount > 2` | `:2056-2058` | observed |
| `GpuFanSpeed4` (server-side C# name `Fan_FanSpeed4`) | `Get_Fan(0)` bytes 6,7, only when `FanCount == 4` | `:2059-2061` | observed |
| (V1 fallback) CPU temp | `MSI_CPU` instance #1, property `CPU` (°C) | `:2200-2240` | observed |
| (V1 fallback) GPU temp | `MSI_VGA` instance #1, property `VGA` (°C) | `:2154-2198` | observed |
| (V1 fallback) fan RPM | `MSI_AP` instances 2/3 (fan1 H,L) and 4/5 (fan2 H,L) | `:2066-2110` | observed |
| (V1 fallback, FanCount>2) fan3/fan4 RPM | physical EC read at `0xFC0008F6` / `0xFC0008D6` | `:2115-2140` | observed |
| `FanCount` | registry `Component\Base Module\GeneralSetting` → `Fan` (default 2) | `:881-885` | observed |
| `CpuTemperature` in *Mystic Light* | unrelated: HID LED controller command 0xFC (`MSI_7B10Led.Get_Temperature`) | `analysis/decompiled/UC_Mystic_Light/…/MSI_7B10Led.cs:630` | observed |

Same data is produced a second time for the Base Module through
`API_NB_BaseModule/API_Base_Module/UserScenario.cs` (`GetFanSpeed`, §3.2) — identical
formula, identical indices; that copy only consumes `Get_Fan(0)` bytes 0-3.

---

## 2. Exact index → quantity mapping (Q2) — observed

`InvokeWmiMethod(Method, index, byte[] input)` returns `InvokeResults { Flag, Data, Message }`.
Unpacking is explicit and matters for every byte index below:

```csharp
// analysis/decompiled/MSIWMIACPI2/MSIWMIACPI2/WmiAcpiLib2.cs:1544-1548
result.InvokeMethodResult = ExecuteWmiMethod(methodName, inParameter_byte, inData_bytes, out var outData_bytes);
result.Flag = outData_bytes[0];                                     // bytes[0] = Flag
result.Data = new byte[Package_32];                                 // 32-byte scratch buffer
Array.Copy(outData_bytes, 1, result.Data, 0, outData_bytes.Length - 1);   // Data[0] = payload byte 0
```

So the established "`Bytes[0]` is the Flag" holds, and **`Data[0]` is payload byte 0**
(the flag is stripped). Two consequences:

* the `new byte[N]` argument passed by callers is the *input* buffer, not the reply
  length — e.g. `InvokeWmiMethod((Methods)10, (byte)1, new byte[3])` still returns 8
  payload bytes;
* `Data` is always a 32-byte buffer (64 for `Get_Thermal`/`Get_SMBUS` on the V3 path,
  `WmiAcpiLib2.cs:1592-1601`), so a caller that reads `Data[7]` of a 3-byte reply gets
  a zero-filled tail rather than an error. That is why the authoritative reply length
  table in the service wrapper matters:

```csharp
// analysis/decompiled/MSIAPService/MSIAPService/NativeNamedPipeServer.cs:2882
private static string Get_Temperature(string[] arrayCommandData)
{
    string text = "";
    int num = Convert.ToInt32(arrayCommandData[0]);      // data-block index
    int num2 = 0;
    switch (num)
    {
    case 0:
        num2 = 3;                                        // index 0 -> 3 bytes
        break;
    case 1:
    case 2:
        num2 = 8;                                        // index 1,2 -> 8 bytes
        break;
    }
    ...
    invokeResults = ((_wmiAcpiLib.WmiMajorVersion < 3)
        ? _wmiAcpiLib.InvokeWmiMethod(WmiAcpiLib2.Methods.Get_Temperature, (byte)num, new byte[num2])
        : _wmiAcpiLib.InvokeWmiMethod_V3(WmiAcpiLib2.Methods_V3.Get_Temperature, (byte)num, new byte[num2]));
    writeLog("results.Flag:" + invokeResults.Flag);
    if (invokeResults.Flag == 1) { /* CSV of Data[0..num2-1] */ }
```

(`Get_Fan` in the same file, `:2989`, always requests 8 bytes.)

### 2.1 `Get_Temperature` (method 10) — matches the known `[3,8,8]`

| index | len | byte → quantity | Named consumer | Evidence |
|---|---|---|---|---|
| **0** | 3 | `[0]` = **CPU package temperature °C**; `[1]` = **GPU (dGPU) temperature °C**; `[2]` = unused (read then discarded) | MSI Center "Hardware Monitor" (`CpuTemperature`, `GpuTemperature`) | `PerformanceMonitor.cs:1300-1305` (`num=Data[0]`, `num2=Data[1]`, `_ = Data[2]`), consumed at `:1332-1348`, `:1386-1401`, `:1425-1442`; second producer `PerformanceMonitor.cs:1502` (`GetExAllPerfMon`) |
| **1** | 8 | `[0],[3],[4],[5],[6],[7]` = **6 CPU fan-curve temperature breakpoints °C** (bytes 1,2 unused) | Base Module User Scenario → registry `Component\Base Module\Scenario\Default_Temp` (then `…\User_Fan`, `High_Fan`, `Menu_Fan` curves) | `API_NB_BaseModule/API_Base_Module/UserScenario.cs:807-816`, stored `:977` |
| **2** | 8 | same layout = **6 GPU fan-curve temperature breakpoints °C** | same consumer, appended to the same `Default_Temp` string | `UserScenario.cs:887-896`, `:977` |

Cross-check (independent copy of the same logic in the service's self-test):
`analysis/decompiled/MSIAPService/MSIAPService/Service1.cs:797-812` calls
`Get_Temperature(1)` and logs `Data[0],Data[3],Data[4],Data[5],Data[6],Data[7]`, then
`Get_Fan(1)` and logs `Data[1..6]` — exactly the byte sets above.

### 2.2 `Get_Thermal` (method 12) — known `[2,7,7,7]`

| index | len | byte → quantity | Named consumer | Evidence |
|---|---|---|---|---|
| 0 | 2 | **unknown / no consumer found** | — | length table only (`NativeNamedPipeServer.cs:2940-2950`) |
| 1 | 7 | **unknown / no consumer found** | — | idem |
| 2 | 7 | **unknown / no consumer found** | — | idem |
| **3** | 7 | `[0]` bit 7 = **Cooler Boost state** (1 = on). `[1..6]` = unknown | Base Module `UserScenario.CoolerBoost_Not()` / `WMI_CoolerBoost()` — sets registry `1_Scenario\Fan` | `UserScenario.cs:3477-3495`, `:3535-3545`; V1 fallback in the same method reads EC `0x98` and tests `>= 128` (`:3501`, `:3548`), which is exactly the mirror of bit 7 |

Note the V1↔V2 equivalence the code itself asserts:
`Get_Thermal(3)[0] & 0x80` ⟺ `EC[0x98] >= 0x80`. **Observed.**

### 2.3 `Get_Fan` (method 14) — known `[8,8,8,8]`, but the layout depends on the index

| index | len | layout | Named consumer | Evidence |
|---|---|---|---|---|
| **0** | 8 | **4 × 16-bit tach counts**: `[0..1]` fan1 (CPU), `[2..3]` fan2 (GPU), `[4..5]` fan3 (if `FanCount>2`), `[6..7]` fan4 (if `FanCount==4`). No duty byte anywhere in this block; on a `FanCount == 2` machine bytes 4-7 are present but never read (see §6.1). | MSI Center Hardware Monitor `CpuFanSpeed`/`GpuFanSpeed`/`…3`/`…4`; Base Module `UserScenario.GetFanSpeed()` | `PerformanceMonitor.cs:2051-2062`; `UserScenario.cs:3887-3892` |
| **1** | 8 | `[1]..[6]` = **6 CPU fan-curve duty breakpoints**; `[0]`, `[7]` unused/reserved by this consumer | Base Module `Adv_Fan(isCPU:true, …)` → `Set_Fan(1, same 8 bytes)`; registry `Default_Fan`/`User_Fan`/`High_Fan`/`Menu_Fan` | `UserScenario.cs:817-826` (read), `:3638-3695` (write-back), `:978-983` (store) |
| **2** | 8 | `[1]..[6]` = **6 GPU fan-curve duty breakpoints** | `Adv_Fan(isCPU:false, …)` → `Set_Fan(2, …)` | `UserScenario.cs:897-906`, `:3638-3695` |
| 3 | 8 | **unknown / no consumer found** | — | — |

`Set_Fan` is method **15** with the same index and the same 8-byte block
(`UserScenario.cs:3671`: `InvokeWmiMethod((Methods)15, b, val.Data)`), i.e. read-modify-write:
`Get_Fan(1|2)` → overwrite bytes 1..6 → `Set_Fan(1|2)`.

### 2.4 `Get_AP` (method 22) — known `[6,3,7,8]` (context, for completeness)

| index | len | byte → quantity | Consumer | Evidence |
|---|---|---|---|---|
| 0 | 6 | `[1]` bit 1 = (unidentified flag), `[2]` = **shift/performance mode id**, `[3]` & 3 = **keyboard LED mode (KB_Led)**, `[3]` also written back verbatim | `Dragon_Center.Controls.TuneMgr.SetFunction/Shift.cs:340-345`; `PerformanceMonitor.cs:1461-1464`, `:1571-1575`; `C_GeneralSettings.cs:1594-1620` | observed |
| 1 | 3 | `[0]` bit 7 = **custom fan curve enabled** (then EC `0xD4` = 212 is written with that byte) | `UserScenario.cs:3687-3697` | observed |
| 2 | 7 | unknown (no consumer found) | — | — |
| 3 | 8 | unknown (no consumer found) | — | — |

### 2.5 Legacy (`WmiMajorVersion < 2`) index tables — the same quantities over `root\WMI` classes

These are the classes the V2 blocks replaced; they document the intended 1:1 index semantics:
`MSI_CPU` instance **1** = CPU °C, `MSI_VGA` instance **1** = GPU °C,
`MSI_CPU` instances **4..9** = the 6 CPU curve temperatures (byte order
`Temp[0]=inst4, [1]=inst5, [2]=inst6, [3]=inst7, [4]=inst8, [5]=inst9`), instances
**11..16** = the 6 CPU curve duties, `MSI_AP` instances **2,3** = fan1 tach H,L and
**4,5** = fan2 tach H,L. (Evidence: `UserScenario.cs:826-880`, `:903-935`;
`PerformanceMonitor.cs:2200-2240`, `:2066-2110`.)

---

## 3. `Get_Fan(0)` byte layout and the RPM conversion (Q3)

### 3.1 The conversion (only arithmetic applied to fan bytes anywhere)

```csharp
// analysis/decompiled/API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2011
private string CalculateFanSpeed(int nFanSpeedHbit, int nFanSpeedLbit)
{
    int num = 0;
    if (nFanSpeedHbit != 0 || nFanSpeedLbit != 0)
    {
        num = (int)(60000000.0 / ((double)(((nFanSpeedHbit << 8) + nFanSpeedLbit) * 2) * 62.5));
    }
    if (num < 0)
    {
        return "N/A";
    }
    return num + " RPM";
}
```

* value = **big-endian 16-bit** `H<<8 | L` taken straight from two reply bytes.
* `RPM = 60_000_000 / (count × 2 × 62.5)` = **`480_000 / count`**.
  `62.5 µs` is the tach sample tick and `×2` the two pulses/rev — **inferred**
  (the constant is observed; the physical meaning is not stated in code).
* `count == 0` → 0 RPM (guarded). No `×100`, `/100`, `/128`, `×128` or shift-by-7/8
  is applied to fan bytes anywhere in the tree — so **there is no "RPM × 100"
  encoding**; the raw ACPI bytes are tach counts, not RPM.
* Format strings: `"<n> RPM"` (monitor) — the UI prints them verbatim
  (`UC_Monitor/UC_MainEntry.cs:2487`, `:2498`).

### 3.2 Byte-by-byte (index 0, the monitoring block)

```
Data[0] = fan1 tach HIGH   Data[1] = fan1 tach LOW    -> CpuFanSpeed
Data[2] = fan2 tach HIGH   Data[3] = fan2 tach LOW    -> GpuFanSpeed
Data[4] = fan3 tach HIGH   Data[5] = fan3 tach LOW    -> Fan3   (FanCount > 2)
Data[6] = fan4 tach HIGH   Data[7] = fan4 tach LOW    -> Fan4   (FanCount == 4)
```
**observed** (`PerformanceMonitor.cs:2051-2062`; independent duplicate
`UserScenario.cs:3887-3892`).

For `FanCount > 2` on V1 firmware the *same* quantities come from a physical memory
read instead, which also fixes the byte order (H is the **earlier** byte):

```csharp
uint num5 = WinAndFnChange.MSI_App_Service_ReadMemoryEC(4227860726uL);  // 0xFC0008F6
uint num6 = num5 >> 24;          // last byte
uint num7 = num5 << 8 >> 24;     // second-to-last byte
num4 = (int)(60000000.0 / ((double)(((num7 << 8) + num6) * 2) * 62.5));
```
(`PerformanceMonitor.cs:2117-2125` fan3; `:2128-2140` fan4 at `0xFC0008D6`.)

EC physical addresses seen in `API_NB_Monitor` (read via
`MSI_App_Service_ReadMemoryEC` → `NativeNamedPipeClient.ReadMemory` →
`"\\.\pipe\…" IO:RMREQ` → `MSIAPService` → `WinIO.getPhysLong`):

| physical | consumer | note |
|---|---|---|
| `0xFC0008F6` (4227860726) | fan3 tach (H=byte+2, L=byte+3) | `PerformanceMonitor.cs:2117` |
| `0xFC0008D6` (4227860694) | fan4 tach | `:2128` |
| `0xFC0008BF` (4227860671) | Win/Fn-key-location flag, bit 4 | `WinAndFnChange.cs:162-167` — same flag the WMI path reads from EC `0xE8` bit 4 (`C_GeneralSettings.cs:2260-2264`) and from `0xBF` bit 4 (`PerformanceMonitor.cs:1622-1626`), so the two transports are **not** byte-identical |
| `0xFC00082C` (4227860524) | QC-function counter, ±1 per call | `WinAndFnChange.cs:153-158` |

`0xFC0008xx` = `0xFC000800 | ec_offset` (`0x8BF` ↔ EC `0xBF`, which is the same flag
byte) — **inferred**, and it implies fan3 tach = EC `0xF6`, fan4 tach = EC `0xD6`
(**inferred, unverified**; the wrapper passes the 32-bit value through unchanged as a
*physical* address, `MSIAPService/NativeNamedPipeServer.cs:1126-1136`).

### 3.3 Duty percentages

Duty does **not** appear in `Get_Fan(0)`. It appears only in the per-fan curve blocks
`Get_Fan(1)`/`Get_Fan(2)` at bytes `1..6`, and is round-tripped verbatim
(`Get_Fan` → registry → `Set_Fan`), so its unit is whatever the EC reports. The Base
Module treats them as integers in the same range as the default EC curve; 0-100 %
is **inferred** (no clamp, scale or `/2.55` conversion exists in the decompiled code).

---

## 4. WMI classes / properties found, with consumers (Q4)

`root\WMI` (all via `System.Management`, `SELECT` is always literal WQL):

| Class | Property | Consumer (file:line) | What it carries |
|---|---|---|---|
| `MSI_ACPI` (`InstanceName='ACPI\PNP0C14\0_0'`) | embedded `Bytes` + `Flag` via `Package_32`/`Package_64` | `MSIWMIACPI2/WmiAcpiLib2.cs:206-209`, `:578`, `:651` | V2 transport for methods 0/1/10..25 (§2) |
| `MSI_CPU` | `CPU` | `PerformanceMonitor.cs:887`, `:2200-2240`; `UserScenario.cs:826-880`, `:3697-3760`; `MSIAPService/Service1.cs:793` | per-instance byte: inst 1 = CPU °C, 4-9 = curve temps, 11-16 = curve duties |
| `MSI_VGA` | `VGA` | `PerformanceMonitor.cs:888`, `:2154-2198`; `UserScenario.cs:903-935` | inst 1 = GPU °C, 4-9 / 11-16 = GPU curve |
| `MSI_AP` | `AP` | `PerformanceMonitor.cs:889`, `:1639`, `:1961-1985`, `:2066-2110`; `Shift.cs:340`; `UserScenario.cs:3906`; `MSIAPService/Service1.cs:528` | inst 2/3 = fan1 tach H/L, 4/5 = fan2 tach H/L, 6/7 = system power H/L, plus shift mode / KB LED |
| `MSI_System` | `System` | `UserScenario.Auto_Fan()` `:3597-3612` (inst 9 `&= 0x3F`), `UserScenario.Adv_Fan()` `:3772-3790` (inst 9 `\|= 0x80`); `Shift.cs:354-370` (inst 7 = shift mode); `SCM.cs:93,233,363,399` (inst 1 bit0 = ECO switch, inst 15 = volume) | instance-indexed flags; inst 9 bit 7 = **custom fan curve enabled** (the `MSI_System` twin of `Get_AP(1)[0]` bit 7), low 6 bits = fan mode |
| `MSI_Device` | `Device` | `SCM.cs:40,57,90` (`API_NB_BaseModule`), `SCM.cs:121,138,171` (`API_NB_Monitor`), `C_GeneralSettings.cs:299,892,952,983,1275` | inst 0 bit0 BT / bit1 webcam / bit3 WiFi; inst 2 bit6 keyboard lock |
| `MSI_Software` | `Software` | `SCM.cs:96,177,393`; `OmApSvcBroker.CS/WMIEvent.cs:369`; `MSIAPService/Service1.cs:290` (write `"1"`, inst 0) | service handshake flag |
| `MSI_Event` | `MSIEvt` | `MSIAPService/NativeNamedPipeServer.cs:2311`; `UC_NB_Monitor/UC_Monitor/PluginClass.cs:130`; `UC_Base_Module/PluginClass.cs:686`; `OmApSvcBroker/MainWindow.cs:694` | hotkey/Fn event stream (`WqlEventQuery("SELECT * FROM MSI_Event")`) |
| `MSI_Battery` | `Master_Battery` | `PerformanceMonitor.cs:1930-1948` | inst 8/10 = current/voltage for the W estimate |
| `MSSmBios_RawSMBiosTables` | `SMBiosData`, `SmbiosMajorVersion`… | `CS_CommonAPI/EX_WMI.cs:255`, `:327` | platform identification |

**No `MSI_EC` class exists** in any binary under `work/` (string search over all files,
ASCII + UTF-16). EC access is either the `Get_Data`/`Set_Data` WMI methods (24/25, one
byte per call) or the raw physical read above.

Non-WMI transports that also carry these class names (worth knowing when hooking):

* `\\.\pipe\simple` textual mini-protocol used by `SCM.cs` in both plugins:
  `"root\WMI:Q:MSI_System:System:<idx>"`, `"root\WMI:S:MSI_System:System:<idx>:<val>"`,
  `"root\WMI:Q:MSI_Device:Device"`, `"root\WMI:Q:MSI_Software:Software"`.
* `MSIAPService` named pipe: `WMI2:GTEMP_REQ:<idx>;<len>` →
  `WMI2:GTEMP_RST:<csv>`, `WMI2:GFAN_REQ:<idx>;<len>` → `WMI2:GFAN_RST:<csv>`
  (`NamedPipeClientLib/NativeNamedPipeClient.cs:586-720`,
  `MSIAPService/NativeNamedPipeServer.cs:2463-2490`).

---

## 5. Raw excerpts (key call sites)

### 5.1 `PerformanceMonitor.UpdateAll()` — CPU/GPU temperature (`Get_Temperature(0)`)

`analysis/decompiled/API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:1282-1312`

```csharp
	public void UpdateAll()
	{
		CPU_Name = DataCenter.PlatformInfo.CPUInfo.Name;
		if (_GPUinfo.isSupportNPU && !worker.IsBusy && DataCenter.NPU_on)
		{
			worker.RunWorkerAsync();
		}
		int num = 0;
		int num2 = 0;
		if (_wmiAcpiLib2.WmiMajorVersion >= 2)
		{
			InvokeResults val = _wmiAcpiLib2.InvokeWmiMethod((Methods)10, (byte)0, new byte[3]);
			if (val.InvokeMethodResult && val.Flag > 0)
			{
				num = val.Data[0];
				num2 = val.Data[1];
				_ = val.Data[2];
			}
		}
```

### 5.2 …and how those two bytes become the JSON fields

`analysis/decompiled/API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:1414-1442`

```csharp
		try
		{
			string[] array = GetFanSpeed().Split(new char[1] { ';' });
			CpuFanSpeed = array[0];
			GpuFanSpeed = array[1];
			Fan_FanSpeed3 = array[2];
			Fan_FanSpeed4 = array[3];
		}
		catch
		{
		}
		if (_wmiAcpiLib2.WmiMajorVersion >= 2)
		{
			if (num == 255 || num == 0)
			{
				CpuTemperature_int = 0;
				CpuTemperature = "N/A";
			}
			else
			{
				CpuTemperature_int = num;
				CpuTemperature = ConvertToCurrentTemperatureUnit(CpuTemperature_int, IsUsingCelsiusDegree);
			}
		}
		else
		{
			CpuTemperature = GetCpuTemperature(IsUsingCelsiusDegree);
		}
```

`ConvertToCurrentTemperatureUnit` is a stub that ignores the unit argument:
`return temperatureInCelsius + " ℃";` (`:2149-2152`). The °F conversion happens in the UI
(`UC_Monitor/UC_MainEntry.cs:1783`, `:1796`).

### 5.3 `GetFanSpeed()` — the fan block (`Get_Fan(0)`)

`analysis/decompiled/API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2025-2065`

```csharp
	public string GetFanSpeed()
	{
		nValue = 0;
		nItem = 0;
		string text = "N/A";
		string text2 = "N/A";
		string text3 = "N/A";
		string text4 = "N/A";
		try
		{
			if (_wmiAcpiLib2.WmiMajorVersion >= 2)
			{
				InvokeResults val = _wmiAcpiLib2.InvokeWmiMethod((Methods)14, (byte)0, new byte[8]);
				if (val.InvokeMethodResult && val.Flag > 0)
				{
					text = CalculateFanSpeed(val.Data[0], val.Data[1]);
					text2 = CalculateFanSpeed(val.Data[2], val.Data[3]);
					if (_supportDatailData.FanCount > 2)
					{
						text3 = CalculateFanSpeed(val.Data[4], val.Data[5]);
						if (_supportDatailData.FanCount == 4)
						{
							text4 = CalculateFanSpeed(val.Data[6], val.Data[7]);
						}
					}
				}
			}
```

### 5.4 Duplicate producer in the Base Module (same formula, only 2 fans)

`analysis/decompiled/API_NB_BaseModule/API_Base_Module/UserScenario.cs:3854-3896`

```csharp
	private static string CalculateFanSpeed(int nFanSpeedHbit, int nFanSpeedLbit)
	{
		int num = 0;
		if (nFanSpeedHbit != 0 || nFanSpeedLbit != 0)
		{
			num = (int)(60000000.0 / ((double)(((nFanSpeedHbit << 8) + nFanSpeedLbit) * 2) * 62.5));
		}
		if (num < 0)
		{
			return "N/A";
		}
		return num + " RPM";
	}

	public static string GetFanSpeed()
	{
		...
			if (DataCenter._wmiAcpiLib2.WmiMajorVersion >= 2)
			{
				InvokeResults val = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)14, (byte)0, new byte[8]);
				if (val.InvokeMethodResult && val.Flag > 0)
				{
					text = CalculateFanSpeed(val.Data[0], val.Data[1]);
					text2 = CalculateFanSpeed(val.Data[2], val.Data[3]);
				}
			}
```

### 5.5 Fan-curve read (`Get_Fan(1|2)`) and write-back (`Set_Fan`)

`analysis/decompiled/API_NB_BaseModule/API_Base_Module/UserScenario.cs:3638-3695`

```csharp
	private static void Adv_Fan(bool isCPU, int value0, int value1, int value2, int value3, int value4, int value5)
	{
		...
		if (DataCenter._wmiAcpiLib2.WmiMajorVersion >= 2)
		{
			byte b = 1;
			if (!isCPU)
			{
				b = 2;
			}
			InvokeResults val = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)14, b, new byte[8]);
			if (val.InvokeMethodResult && val.Flag > 0)
			{
				val.Data[1] = (byte)value0;
				val.Data[2] = (byte)value1;
				val.Data[3] = (byte)value2;
				val.Data[4] = (byte)value3;
				val.Data[5] = (byte)value4;
				val.Data[6] = (byte)value5;
			}
			else
			{
				Console.WriteLine($"Failed to read data by Get_Fan({b}) method. " + val.Message);
			}
			InvokeResults val2 = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)15, b, val.Data);
			if (!val2.InvokeMethodResult || val2.Flag <= 0)
			{
				Console.WriteLine(string.Format("Failed to write data {0} by Set_Fan({1}) method. ", string.Join(", ", val.Data), b) + val2.Message);
			}
			InvokeResults val3 = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)22, (byte)1, new byte[3]);
			byte b2 = 0;
			if (val3.InvokeMethodResult && val3.Flag > 0)
			{
				b2 = val3.Data[0];
				b2 = ByteExtensions.SetBit(b2, 7, true);
			}
			InvokeResults val4 = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)25, (byte)212, new byte[1] { b2 });
			if (!val4.InvokeMethodResult || val4.Flag <= 0)
			{
				Console.WriteLine($"Failed to write data {b2} into EC address 0xD4. " + val4.Message);
			}
			return;
		}
```

### 5.6 Fan-curve temperature read (`Get_Temperature(1)`, then `(2)`)

`analysis/decompiled/API_NB_BaseModule/API_Base_Module/UserScenario.cs:807-826`

```csharp
			InvokeResults val = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)10, (byte)1, new byte[3]);
			if (val.InvokeMethodResult && val.Flag > 0)
			{
				text2 = text2 + val.Data[0] + ";";
				text2 = text2 + val.Data[3] + ";";
				text2 = text2 + val.Data[4] + ";";
				text2 = text2 + val.Data[5] + ";";
				text2 = text2 + val.Data[6] + ";";
				text2 = text2 + val.Data[7] + ";";
			}
			InvokeResults val2 = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)14, (byte)1, new byte[3]);
			if (val2.InvokeMethodResult && val2.Flag > 0)
			{
				text3 = text3 + val2.Data[1] + ";";
				text3 = text3 + val2.Data[2] + ";";
				text3 = text3 + val2.Data[3] + ";";
				text3 = text3 + val2.Data[4] + ";";
				text3 = text3 + val2.Data[5] + ";";
				text3 = text3 + val2.Data[6] + ";";
			}
```

### 5.7 Cooler Boost mirror: `Get_Thermal(3)[0]` bit 7 vs EC `0x98`

`analysis/decompiled/API_NB_BaseModule/API_Base_Module/UserScenario.cs:3477-3506`

```csharp
			InvokeResults val = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)12, (byte)3, new byte[7]);
			if (!val.InvokeMethodResult || val.Flag <= 0)
			{
				return;
			}
			if (ByteExtensions.GetBit(val.Data[0], 7))
			{
				setFan(0, CMD: true);
				...
			}
			else
			{
				setFan(2, CMD: true);
				...
			}
		}
		else if (int.Parse(MemRwService.Read_To_Byte_Array("98")[0].ToString(), CultureInfo.InvariantCulture) >= 128)
```

### 5.8 Server-side dispatch (`UpdateAll` → producer) and client polling

`analysis/decompiled/API_NB_Monitor/API_Monitor/PluginClass.cs:104-116`

```csharp
			case "UpdateAll":
			{
				DataCenter._monitor.GetAllMonitoringData();
				string perfMonData2 = DataCenter._monitor._perfMonData;
				return Encoding.UTF8.GetBytes(perfMonData2);
			}
			case "UpdateAll_F":
			{
				DataCenter._monitor.GetAllMonitoringData_F();
				string perfMonData = DataCenter._monitor._perfMonData;
				return Encoding.UTF8.GetBytes(perfMonData);
			}
```

`analysis/decompiled/UC_NB_Monitor/UC_Monitor/UC_P_MainEntry.cs:986-1022`

```csharp
	private void Process_Timer()
	{
		while (DataCenter.Running && DataCenter.Running)
		{
			ByteBuffer = C_Client.SendData(DataCenter.ComponentID, Encoding.ASCII.GetBytes("UpdateAll"));
			if (ByteBuffer.Length != 0 && ByteBuffer.Length > 100)
			{
				try
				{
					_monitoringData = EX_JSON.JSONDeSerializer<Define_MonitoringData>(Encoding.UTF8.GetString(ByteBuffer));
					...
						CpuFanSpeed = _monitoringData.CpuFanSpeed;
						GpuFanSpeed = _monitoringData.GpuFanSpeed;
						FanFanSpeed3 = _monitoringData.GpuFanSpeed3;
						FanFanSpeed4 = _monitoringData.GpuFanSpeed4;
						CpuTemperature_int = _monitoringData.CpuTemperature_int;
						GpuTemperature_int = _monitoringData.GpuTemperature_int;
						CpuTemperature = _monitoringData.CpuTemperature;
						GpuTemperature = _monitoringData.GpuTemperature;
```

---

## 6. What is still unknown, and the smallest experiment

### 6.1 Unknowns (static analysis exhausted)

1. **`Get_Fan(0)` bytes 4-7 on a 2-fan machine** — the code never reads them when
   `FanCount == 2`; they may be zero, mirror fan2, or carry other data. **unknown.**
2. **`Get_Thermal(3)` bytes 1-6** — no consumer; only `[0]` bit 7 is read. **unknown.**
3. **`Get_Thermal(0|1|2)` (2/7/7 bytes)** and **`Get_AP(2|3)` (7/8 bytes)** — lengths
   known, semantics have no consumer in this build. **unknown.**
4. **`Get_Fan(3)`** — length 8, no consumer. **unknown.**
5. **Fan-curve duty unit** — round-tripped verbatim; "%" is inferred, not observed.
6. Whether fan3/fan4 on V2 firmware are real tach counts or a synth value from the EC
   `0xF6`/`0xD6` mirrors (**inferred** addresses, see §3.2).

### 6.2 Smallest remaining experiment (one pass, real hardware, read-only)

Per index/byte, read the block twice — once **idle**, once under **sustained load**
(`prime95`/`FurMark` or MSI's own stress) — and compare against an independent
reference (HWiNFO64 sensors-only, `nvidia-smi -q -d TEMPERATURE`, Ryzen Master /
XTU). Read through the existing service pipe only (no ACPI writes):

```
# 1) temperature block, 3 bytes
\\.\pipe\<MSIAPService pipe>   WMI2:GTEMP_REQ:0;3      -> WMI2:GTEMP_RST:a,b,c

# 2) fan block, 8 bytes
                               WMI2:GFAN_REQ:0;8       -> WMI2:GFAN_RST:h0,l0,h1,l1,h2,l2,h3,l3
   RPM_expect(fanN) = 480000 / ((hN<<8)|lN)   # verify against HWiNFO "CPU Fan"/"GPU Fan"

# 3) disambiguate Get_Fan(0) bytes 4..7  -> stop each fan in turn (or use a 3/4-fan
#    model) and see which pair changes. Optional, and the only non-read step: flip
#    HKLM\SOFTWARE\Wow6432Node\MSI\MSI Center\Component\Base Module\GeneralSetting\Fan
#    between 2 and 4 and re-read -- that only changes the consumer's decode (FanCount),
#    never the ACPI payload; skip it to stay strictly read-only.

# 4) curve blocks: dump and compare against the UI's own curve table
                               WMI2:GTEMP_REQ:1;8      # expect 6 plausible °C values in
                                                      # bytes 0,3,4,5,6,7 (e.g. 45..95)
                               WMI2:GTEMP_REQ:2;8      # GPU curve
                               WMI2:GFAN_REQ:1;8       # expect 6 duty values in bytes 1..6
                               WMI2:GFAN_REQ:2;8

# 5) remaining unknowns
                               WMI2:GTHERM_REQ:0;2 / :1;7 / :2;7 / :3;7
                               WMI2:GFAN_REQ:3;8
```

Decision rules for the outcome:

* If `480000/count` matches the reference RPM at both idle and load → **layout confirmed**,
  and the `62.5 µs × 2` interpretation is validated.
* If it is off by exactly a factor of 2 → the pulse-per-rev factor is explicit in the
  bytes (i.e. the EC already reports half the count); the formula's `×2` is then a
  firmware-specific assumption.
* If `GTEMP:0` bytes do not track the reference CPU/GPU sensors but `bytes[1]` does →
  the CPU/GPU order in §2.1 is swapped on that platform (would contradict the
  `_ = Data[2]` + `GetCpuTemperature` legacy pairing, so unlikely).
* If `GTHERM:3` byte 0 does **not** mirror EC `0x98` → the established mirror holds only
  for some EC revisions; test with Cooler Boost toggled from the UI.
* For the curve blocks, monotonic 6-value sets that move with the fan curve sliders
  confirm the `[0],[3..7]` (temps) / `[1..6]` (duties) split; a different surviving
  index set means the reserved bytes are shifted on that model.

Everything above is read-only except the marked optional registry flip; the writes
present in these code paths (none were executed for this analysis) are
`Set_Fan(15)`, `Set_Thermal`, `Set_Data(25)` (EC `0xD4`/`0xD0`/`0xBF`/`0xE8`) and
`MSI_CPU`/`MSI_VGA`/`MSI_System` `.Put()` calls — none were executed for this analysis.

---

## 7. Search coverage and negatives (so the gaps are bounded, not unbounded)

* `grep -rn` over `analysis/decompiled` (24 assemblies, 1 528 `.cs` files) for `Get_Temperature|Get_Thermal|
  Get_Fan|MSI_System|CpuTemperature|FanSpeed|InvokeWmiMethod` — all call sites listed in
  §2/§5 are the complete set for the decompiled subset.
* Byte search (ASCII + UTF-16LE) over every file in `work/` for `GetFirstData`,
  `UpdateAll`, `Define_MonitoringData`, `MSI_System`, `GetFanSpeed`, `GetTemperature`,
  `Get_Thermal`, `Get_Fan`, `MSI_EC` — this is what identified
  `pf/MSI/MSI Center/Monitor/API_NB_Monitor.dll` as the producer and established that
  no `MSI_EC` class exists.
* `ilspycmd -p` on `DCv2.exe` (63 files, 23 326 lines) — no sensor code; `Temperature`
  there is only the °C/°F preference.
* Not decompiled (no relevant strings found, so left alone): the remaining ~150 plugin
  DLLs, `MSICenter/CMD_Tool`, `Sendevsvc.exe`, `OmApSvcBroker.exe` (only `MSI_System`
  string, same SCM routing).
* Per the task: nothing outside `/root/OpenCenter/analysis/` was written; no MSI binary
  was executed.
