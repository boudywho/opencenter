# MSI Center 2.0.76.0 — native fan / GPU-MUX / Whisper-Mode findings

Scope: static only, no MSI binary executed. Artifacts analysed:

- `/root/OpenCenter/work/pre/MSI_NBFoundation_Service_2.0.2611.1101/app/` (NBFoundation Service 2.0.2611.1101 payload; `MSIAPService.exe` assembly version **1.1.2611.1101**, MVID `1c902bf7-120c-42b6-b9da-93b983209a82`, SHA-256 `5acec320…e9485`)
- `/root/OpenCenter/analysis/decompiled/` (pre-existing ILSpy tree) plus fresh decompiles this session: `decompiled/MSIAPService2`, `decompiled/MSIWMIACPI2new`, `decompiled/gpuControl`, `decompiled/OmApSvcBroker`

Tooling used: `x86_64-w64-mingw32-objdump`, `strings`, `ilspycmd -p`, python3/`pefile`, and REA managed-metadata inspection (`inspect_managed_members`, CIL `field_accesses`) for the delegate-binding question.

---

## Q1 — Fan RPM tachometer (`api_GetCPUfanSpeed` / `api_GetSYSfanCount` / `api_GetSYSfanSpeed` / `api_GetGPUUsage`)

**Verdict: partially resolved.**
The `api_*` fan entry points the task describes **do not exist as callable code in this build** — they are delegate fields that nothing ever assigns. The live fan path in 2.0.76.0 is an ACPI/WMI method (`MSI_ACPI.Get_Fan`), and the RPM tach conversion is fully recovered (formula + byte layout). The EC offsets that firmware-side `Get_Fan` actually touches are **not** in this payload (they live in the BIOS ASL); that part stays unresolved with a named next experiment.

### 1a. Which DLL `WinIO.cs` loads — `KernCoreLib64.dll`, and only for raw port/memory I/O

`analysis/decompiled/MSIAPService2/MSIAPService/WinIO.cs` (`loadWinIO`, lines 316–345):

```csharp
string directoryName = Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location);
directoryName += "\\KernCoreLib64.dll";
if (!File.Exists(directoryName)) { ... "KernCoreLib64.dll not found" ... return; }
pDllWinIO = LoadLibrary(directoryName);
IntPtr procAddress  = GetProcAddress(pDllWinIO, "InitializeKernCoreLib");
IntPtr procAddress2 = GetProcAddress(pDllWinIO, "GetPortVal");
IntPtr procAddress3 = GetProcAddress(pDllWinIO, "SetPortVal");
IntPtr procAddress4 = GetProcAddress(pDllWinIO, "GetPhysLong");
IntPtr procAddress5 = GetProcAddress(pDllWinIO, "SetPhysLong");
IntPtr procAddress6 = GetProcAddress(pDllWinIO, "ShutdownKernCoreLib");
```

`KernCoreLib64.dll` export table (objdump, 10 exports) — **no `api_*` names**:

```
GetPhysLong  GetPortVal  InitializeKernCoreLib  InstallKernCoreLibDriver
MapPhysToLin RemoveKernCoreLibDriver SetPhysLong SetPortVal
ShutdownKernCoreLib UnmapPhysicalMemory
```

`KernCoreLib64.Sys` is a WinIo-lineage driver (PDB `D:\Source code\WinIo_KernCoreLib_2017\WinIo\x64\Release\KernCoreLib64.pdb`, imports `HalTranslateBusAddress`/`IoCreateDevice`) exposing `\Device\WinIo` + `\Device\PhysicalMemory`. It is the privilege primitive behind `SetPortVal`/`GetPortVal`, not an EC or fan implementation.

### 1b. The `api_GetCPUfan*` path is dead code in 2.0.76.0 (CIL-verified)

`WinIO.cs` declares the P/Invoke-style delegates but never binds them:

```csharp
[UnmanagedFunctionPointer(CallingConvention.StdCall)] private unsafe delegate int Api_GetCPUfanSpeed(ushort* CPUFanSpeed);
...
private static Api_GetCPUfanSpeed api_GetCPUfanSpeed;
...
public unsafe static string GetMBCtl_CPUFanSpeed(int iCPUFanIndex)
{
    ushort num = 0;
    int num2 = api_GetCPUfanSpeed(&num);      // delegate is null -> NullReferenceException
    if (num2 == 0) return "0;" + (&num)[iCPUFanIndex];
    return num2 + ";ERR";
}
```

CIL evidence (REA `inspect_managed_members` on `MSIAPService.exe`, type `MSIAPService.WinIO`, evidence `ev_205a52d8…8d63c`, 65/65 field accesses, `parent_evidence_id ev_94b6af02…d749`): **not one `stsfld` in the whole type targets an `api_*` field.** The eight `api_*` fields (`api_GetCPUfanCount`, `api_GetCPUfanSpeed`, `api_GetSYSfanCount`, `api_GetSYSfanSpeed`, `api_GetGPUCount`, `api_GetGPUUsage`, `api_Initialization`, `api_Release`) appear **only as `ldsfld` reads inside the `GetMBCtl_*` methods**. All writes are elsewhere: `.cctor` (`0x06000103`) sets `EC_Ram_Address`/`EC_HIGH`/`EC_LOW`/`EC_DATA`/`pDllWinIO`/`tryErrorTimes`; `loadWinIO` sets `initializeWinIo`, `getPortVal`, `setPortVal`, `getPhysLong`, `setPhysLong`, `shutdownWinIo`, `pDllWinIO`; `checkBackDoor` rewrites the three EC port fields; `ReadMemory`/`WriteMemory`/`freeWinIO` touch `tryErrorTimes`/`pDllWinIO`. `loadWinIO()` resolves only the six KernCore names above.

Corroboration: a `strings` sweep of every PE in `/root/OpenCenter/work` finds the literal `api_GetCPUfan*` / `api_GetSYSfan*` / `api_GetGPUUsage` only inside `MSIAPService.exe` (as delegate/metadata names). No payload DLL exports them.

Consequence for the pipe API: `MBCTL_CFCREQ / MBCTL_CFSREQ / MBCTL_SFCREQ / MBCTL_SFSREQ / MBCTL_GCREQ / MBCTL_GUREQ` (`NativeNamedPipeServer.cs:1037-1066`) all end in `catch { return "...;ERR"; }` — they are shipped-but-broken in this version.

### 1c. The live fan read: named pipe `GFAN_REQ` → WMI `MSI_ACPI.Get_Fan`

`NativeNamedPipeServer.cs:2483` and `:2989`:

```csharp
case "GFAN_REQ":
    text  = "WMI2:GFAN_RST:";
    text4 = Get_Fan(arrayCommandData);
...
private static string Get_Fan(string[] arrayCommandData)
{
    int num  = Convert.ToInt32(arrayCommandData[0]);
    int num2 = 8;
    invokeResults = (_wmiAcpiLib.WmiMajorVersion < 3)
        ? _wmiAcpiLib.InvokeWmiMethod(WmiAcpiLib2.Methods.Get_Fan, (byte)num, new byte[num2])
        : _wmiAcpiLib.InvokeWmiMethod_V3(WmiAcpiLib2.Methods_V3.Get_Fan, (byte)num, new byte[num2]);
    if (invokeResults.Flag == 1) { /* join invokeResults.Data[0..7] with ',' */ }
```

WMI binding (`MSIWMIACPI2.dll`, managed, "MSI WMI ACPI Library", `WmiAcpiLib2.cs`):

```csharp
public string Scope { get; set; } = "root\\WMI";
public string Path  { get; set; } = "MSI_ACPI.InstanceName='ACPI\\PNP0C14\\0_0'";
...
ManagementClass val = new ManagementClass("root\\wmi", "Package_32", (ObjectGetOptions)null);
ManagementObject val2 = val.CreateInstance();
((ManagementBaseObject)val2)["Bytes"] = array;   // array[0] = block index, payload follows
methodParameters["Data"] = val2;
ManagementBaseObject val3 = m_MoClassInstance.InvokeMethod(methodName, methodParameters, ...);
```

So the wire call is: **WMI class `root\WMI:MSI_ACPI` (PNP0C14 WMI mapper), method `Get_Fan`, parameter `Data` = `Package_32.Bytes[32]`, `Bytes[0]` = data-block index, 8-byte reply → `Flag` + `Data[]`.**

Block indices in use: `0` = all fan tachometers (8 bytes), `1` = CPU fan curve/telemetry block, `2` = system fan curve block (`UserScenario.cs:3684` uses `b = isCPU ? 1 : 2`).

### 1d. The RPM formula and byte layout (this is the tach decode)

`API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:2011` — identical copy at `API_NB_BaseModule/API_Base_Module/UserScenario.cs:3854`:

```csharp
private string CalculateFanSpeed(int nFanSpeedHbit, int nFanSpeedLbit)
{
    int num = 0;
    if (nFanSpeedHbit != 0 || nFanSpeedLbit != 0)
    {
        num = (int)(60000000.0 / ((double)(((nFanSpeedHbit << 8) + nFanSpeedLbit) * 2) * 62.5));
    }
    if (num < 0) return "N/A";
    return num + " RPM";
}
```

Fan slot mapping (`PerformanceMonitor.GetFanSpeed`, `:2051`):

```csharp
InvokeResults val = _wmiAcpiLib2.InvokeWmiMethod((Methods)14, (byte)0, new byte[8]);
text  = CalculateFanSpeed(val.Data[0], val.Data[1]);   // fan 1
text2 = CalculateFanSpeed(val.Data[2], val.Data[3]);   // fan 2
if (_supportDatailData.FanCount > 2) {
    text3 = CalculateFanSpeed(val.Data[4], val.Data[5]);
    if (_supportDatailData.FanCount == 4)
        text4 = CalculateFanSpeed(val.Data[6], val.Data[7]);
}
```

Interpretation (derived, consistent with both code paths): each fan is a **16-bit tach period count, little-endian (`lo` = `Data[2n]`, `hi` = `Data[2n+1]`)**, counted against a **62.5 ns tick (16 MHz)** with **2 pulses/rev**; `RPM = 60e6 / (count * 2 * 62.5)` → e.g. count 6000 → 80 RPM, count 750 → 640 RPM.

The same formula appears in the legacy WMI-1.x branch, reading the ACPI `MSI_AP` property array (`MSI_AP.AP[i]`), which pins the semantics of the two bytes:

```csharp
ManagementObjectSearcher ... "SELECT * FROM MSI_AP"
nValue = Convert.ToInt16(((ManagementBaseObject)val2)["AP"].ToString());
if (nItem == 2) num  = nValue;      // fan1 lo
if (nItem == 3) { num2 = nValue;    // fan1 hi
    num3 = (int)(60000000.0 / ((double)(((num2 << 8) + num) * 2) * 62.5)); }
if (nItem == 4) num  = nValue;      // fan2 lo
if (nItem == 5) { num2 = nValue;
    num4 = (int)(60000000.0 / ((double)(((num2 << 8) + num) * 2) * 62.5)); break; }
```

Fan **count** is model-gated, not probed: `Fan.txt` (payload root) is `"MarketingName:count"` and is written at install time into registry `HKLM\SOFTWARE\Wow6432Node\MSI\MSI Center\Component\Base Module\GeneralSetting` value `Fan` (method `RecordFanSpeedAndLEDToRegistry`, `NBFoundationSvc/Setup/MainWindow.cs:1031`, list read at `:1035`), then consumed as `_supportDatailData.FanCount` by `PerformanceMonitor`. `Fan.txt` (604 lines) uses values 1 (395 models), 3 (184), 4 (19) — i.e. 1-, 3- and 4-fan chassis.

### 1e. EC / port constants that do exist in this payload (and what they are *not*)

`WinIO.cs:53-57` and `readECRam` (`:286`):

```csharp
private static uint   EC_Ram_Address = 244u;   // 0xF4
private static ushort EC_HIGH = 845;           // 0x34D
private static ushort EC_LOW  = 846;           // 0x34E
private static ushort EC_DATA = 847;           // 0x34F
...
for (int i = 0; i < 4; i++)
{
    setPortVal(EC_HIGH, EC_Ram_Address, 1);    // port 0x34D <- 0xF4
    setPortVal(EC_LOW,  (uint)(160 + i), 1);   // port 0x34E <- 0xA0..0xA3
    getPortVal(EC_DATA, &num, 1);              // port 0x34F
}
... if (text2 == "FFFFFFFF") return false;
```

`checkBackDoor()` (`:105-121`) tries the `0x34D/0x34E/0x34F` triple first and falls back to `77/78/79` (`0x4D/0x4E/0x4F`). This is the MSI EC "backdoor" register window (index `0xF4`, data at EC offset `0xA0+i`), used **only** to detect whether the EC answers — it returns `bool`, never a fan value, and `readECRam`'s result is not used by any fan code path.

No literal LPC/eSPI-config (`0x2E/0x2F`), i8042 (`0x62/0x66`), PCI-config (`0xCF8/0xCFC`) or direct SMBus primitive is referenced by any fan code path: the only `ReadPort`/`WritePort` callers take both port and width from the pipe *client* (`NativeNamedPipeServer.cs:1085-1120`, `RPREQ`/`WPREQ`), and `readECRam` hard-codes only the EC backdoor triple above. SMBus exists solely as ACPI transactions — `WmiAcpiLib2.Methods.Get_SMBUS / Set_SMBUS` (enum indices 4/5), reached only from the `GSMB_REQ`/`SSMB_REQ` pipe commands (`NativeNamedPipeServer.cs:2742`, `:3415`); no fan read uses them.

(Scope of that negative: it is a code-path result — every port/EC constant that appears in `MSIAPService`, `MSIWMIACPI2`, `WMILib`, `MSIWmiAcpi`, `GInf`/`Ginf2` and `msiapcfg` was enumerated; the payload contains no SMBus controller driver, and no immediate-constant port sequence other than the EC backdoor triple.)

### 1f. Ruled out / remaining

Ruled out as the RPM source: `KernCoreLib64.dll` (raw port I/O only, no fan exports), `MSIWMIACPI2.dll`/`WMILib.dll` (managed WMI client library — parses nothing, decodes nothing), `MSIWmiAcpi.dll` (C++ WMI *client* helper for the 1.x path: `CMSIWmiAcpi::MethodWMI`, `QueryWMIProperty`), `MSI_AP`/`MSI_CPU`/`MSI_VGA` legacy WMI classes (fallback path only, same formula), SMBus methods, and the `api_*` delegates.

Unresolved: the EC offsets/registers that firmware-side `Get_Fan` reads (the tach timer register and the 8-byte result block) are inside the ACPI ASL behind the PNP0C14 WMI mapper — not in any file in this payload.

Smallest remaining experiment: on hardware, `Get-WmiObject -Namespace root\WMI -Class MSI_ACPI` then invoke `Get_Fan` with `Data.Bytes[0]=0`; or dump the DSDT/SSDT (`acpidump`/`iasl -d`) and disassemble the `Get_Fan`/`_WDG`-mapped method to read the `EC` field offsets. Neither requires executing an MSI binary.

---

## Q2 — GPU MUX / hybrid switch

**Verdict: resolved for "what is written and with which values"; the premise about `gpuControl.exe` is wrong (it is unrelated to the MUX).**

### 2a. `gpuControl.exe` in the NBFoundation payload is a GPU **overclock** helper, not a MUX switcher

`analysis/decompiled/gpuControl/gpuControl/MainWindow.cs` is 112 lines; the entire behaviour is:

```csharp
[DllImport("GInf.dll")] private static extern bool InitialAndGetCurrentG();
[DllImport("GInf.dll")] private static extern bool Unload();
[DllImport("GInf.dll", CallingConvention = CallingConvention.Cdecl)]
private static extern bool GetGInfo([MarshalAs(UnmanagedType.Struct)] ref GPUInfoStruct gpuInfoStruct);
[DllImport("GInf.dll")] private static extern bool SetGPUOC(int delta);
[DllImport("GInf.dll")] private static extern bool SetMemoryOC(int delta);
...
private void MainWindow_ContentRendered(object sender, EventArgs e)
{
    SetGPUOC(gpu);        // gpu    = int.Parse(args[1])
    SetMemoryOC(memory);  // memory = int.Parse(args[2])
    ((Window)this).Close();
    Unload();
}
```

No registry write, no `Set_Data`, no `Set_BIOS`/`Set_AP`, no `DeviceIoControl`, no reboot. `GInf.dll`'s exports are all NVIDIA OC/profile calls (`SetGPUOC`, `SetMemoryOC`, `SetHighPerformanceProfile`, `CreateProfileAndSetGPU`, …). Ruled out: `gpuControl.exe` for Q2 entirely.

### 2b. The MUX write on "old" switch machines: EC `0xD1`, bits 1:0 — one bit pattern, not two

`API_NB_BaseModule/API_Base_Module/C_GeneralSettings.cs:2617` (`SetStatus`, `case "GraphicsSwithc"`):

```csharp
case "GraphicsSwithc":
    if (DataCenter._wmiAcpiLib2.WmiMajorVersion >= 2)
    {
        InvokeResults val = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)22, (byte)0, new byte[6]);  // Get_AP, block 0
        if (val.InvokeMethodResult && val.Flag > 0)
        {
            byte b = val.Data[1];
            b = ByteExtensions.SetBit(b, 0, false);
            b = ByteExtensions.SetBit(b, 1, false);
            b = ByteExtensions.SetBit(b, 0, true);          // => (old & 0xFC) | 0x01
            InvokeResults val2 = DataCenter._wmiAcpiLib2.InvokeWmiMethod((Methods)25, (byte)209, new byte[1] { b });  // Set_Data @ 0xD1
            if (!val2.InvokeMethodResult || val2.Flag <= 0)
                Console.WriteLine($"Failed to write data {b} into EC address 0xD1. " + val2.Message);
        }
    }
    else { SCM.SetWMIValue("Graphics_switch", OnOff: true); }
```

`Methods` enum index 22 = `Get_AP`, 25 = `Set_Data` (`MSIWMIACPI2/WmiAcpiLib2.cs:18-52`). So the payload is **1 byte to EC offset 0xD1 = `(current & 0xFC) | 0x01`** — i.e. a single "switch to discrete at next boot" request bit; the mode index never reaches the EC. The legacy (`WmiMajorVersion < 2`) equivalent is the same bit pattern through the `MSI_System` WMI class, index 4, via the `\\.\pipe\simple` WMI bridge (`API_NB_Monitor/API_Monitor/SCM.cs:396`):

```csharp
case ControlType.Graphics_switch:
    index = 4;  text = "System";
    num = LoadWMIValue("MSI_System", index);
    num &= 0xFC;
    num |= 1;
    break;
...
string text2 = "root\\WMI:S:MSI_" + text + ":" + text + ":" + index + ":" + num;
CallNamedPipe("\\\\.\\pipe\\simple", ...);
```

Current MUX state read back: `VGA_Type` = `Get_Device(block 1, 6 bytes)`, `Data[0]` **bit 6**; "BIOS accepted the switch" flag `VGA_BIOS_Status` = `Get_AP(block 0)` `Data[1]` **bit 1**, and when set the app acks it by writing **EC 0xBE (190) = 2** (`C_GeneralSettings.cs:1611-1640`).

### 2c. The MUX write on "new GPU switch" (3-mode, Hybrid/Discrete/Integrated): **UEFI variable**, not EC

`OmApSvcBroker` (payload `OmApSvcBroker.exe`, the Fn-hotkey broker) watches the registry value `GPUswitchCH` and writes the UEFI variable (`OmApSvcBroker.CS/WinAndFnChange.cs:242`):

```csharp
internal static void Set_BIOS_Flag_Of_New_GPU_Switch(int isChangeMode = 0)
{
    byte[] array = new byte[4096];
    int uEFIVariableEx = GetUEFIVariableEx("MsiDCVarData", "{DD96BAAF-145E-4F56-B1CF-193256298E99}", array);
    switch (isChangeMode)
    {
    case 0: { byte num5 = array[5]; array[5] = (byte)(num5 & 0xFC);        break; }  // Hybrid      -> bits1:0 = 0
    case 1: { byte num3 = array[5]; array[5] = (byte)((num3 & 0xFC) | 1);  break; }  // Discrete    -> bits1:0 = 1
    case 2: { byte num  = array[5]; array[5] = (byte)((num  & 0xFC) | 2);  break; }  // Integrated  -> bits1:0 = 2
    }
    SetUEFIVariableEx("MsiDCVarData", "{DD96BAAF-145E-4F56-B1CF-193256298E99}", array, uEFIVariableEx);
}
```

`GetUEFIVariableEx`/`SetUEFIVariableEx` are `[DllImport("UEFIVaribleDll.dll", CallingConvention = CallingConvention.Cdecl)]` (i.e. `GetFirmwareEnvironmentVariableExW`/`SetFirmwareEnvironmentVariableExW` wrappers). Driver of the write: `OmApSvcBroker/MainWindow.cs:1999` `watcherGPU_EventArrived` → `Set_BIOS_Flag_Of_New_GPU_Switch(int.Parse(registry "GPUswitchCH"))`; the UI sets that value in `UC_General_Setting.cs:1851/1972` and `UC_User_P_ScenarioIntelligent.cs:2877`.

Mode encoding and capability bits in the same variable byte 5 (`WinAndFnChange.IsSupport_WinAndFnKeyChange_Function`):

```csharp
if (array[5] != 0) {
    byte num = array[5];
    if ((num & 0x10) == 16) isSupport_New_GPU_Switch = true;   // bit4: 3-mode switch supported
    if ((num & 0x20) == 32) isSupport_UMA_Switch     = true;   // bit5: Integrated/UMA available
    if ((num & 0x40) == 0)  isSupport_Discrete_Switch = true;  // bit6: active-low -> discrete available
    currentGPU_Switch_Status = (num & 0xC) >> 2;               // bits3:2: current mode
}
```

Mode index semantics (`GraphicsSwitchWnd.CurrentGPU_Switch_Status`, and `UxDiscrete_Click`/`UxMSHyberid_Click`/`UxIntergrated_Click` in `UC_User_P_ScenarioIntelligent.cs:4824-4888`): **0 = MSHybrid, 1 = Discrete, 2 = Integrated (UMA)**. Also gated by `GPUswitchSP` (bit4 support), `GPUswitchUMA`, `GPUswitchST` (current status) registry values (`UC_General_Setting.cs:2504-2518`).

Note: `watcherGPU_EventArrived` does not re-check availability before writing — it acts on any change of `GPUswitchCH`. The read helper's return value (variable length, 0 when the variable is absent) is used elsewhere (`IsSupport_WinAndFnKeyChange_Function`) to decide whether the UEFI path exists at all; the UI only offers the 3-mode selector when bit4 of that byte is set, so the write is only reachable on machines that have the variable.

### 2d. Reboot required — yes; power-off (S5) after a mode change, restart in the "reset" path

Normal mode change: user confirms in `GraphicsSwitchWnd` → `UxPopGrid_IsVisibleChanged` (`UC_General_Setting.cs:1968-1990`) writes the request and then:

```csharp
NativeNamedPipeClient.WriteRegistry(..., "GPUswitchCH", ((Selector)cboBox_GraphicsSwithc).SelectedIndex.ToString());
Thread_Set = new Thread(SetStatus);
Thread_Set.Start(string.Join(";", "GraphicsSwithc", getGPU_Switch()));
Thread.Sleep(2000);
if (GetCurrentStatus("VGA_BIOS_Status") == 1)
{
    try { Process.Start(new ProcessStartInfo("shutdown", "/f /s /t 0") { CreateNoWindow = true, UseShellExecute = false }); }
    catch { MessageBox.Show("Please restart computer to apply this setting."); }
}
else
{
    MessageBox.Show("Process is fail, please try again.");
    // revert combo to currentGPU_Switch_Status  (:1994-2004)
}
```

`ReSetCommand()` (`:1758`, the "reset everything" path) contains the same GPU block (`:1851-1872`) and, when the switch is already at index 0 (Hybrid), just restarts:

```csharp
if (((Selector)cboBox_GraphicsSwithc).SelectedIndex == 0)      // :1832-1841
{
    Thread.Sleep(2000);
    Process.Start(new ProcessStartInfo("shutdown", "/r /f /t 0") { CreateNoWindow = true, UseShellExecute = false });
    return;
}
```

So a mode change always requires a reboot/power-cycle: the app issues `shutdown /f /s /t 0` (S5, needed for the MUX re-train) once the firmware acknowledges (`VGA_BIOS_Status==1`), otherwise it reports failure; the reset path uses `shutdown /r /f /t 0`. The UEFI-variable path (2c) has no in-app reboot: firmware consumes the flag at the next boot.

### 2e. `UC_General_Setting.cs` / `EX_GraphicsEngine` cross-check

- `UC_General_Setting.cs`: `GetCurrentStatus("VGA_Type")` is the read-back described in 2b (`Data[0]` bit 6 → registry `GPU_Switch`), `isSupport_New_GPU_Switch` is read from UEFI byte5 bit4 as in 2c, and `setGPU_Switch(int)` is only a ComboBox setter (`:1753`). No other write path.
- `CS_CommonAPI/EX_GraphicsEngine.cs`: **not MUX-related**. It parses `VGADataV2.dat` (`ParseSupportData`) and fills `CardSettings` (HWID, clocks, PowerLimit, ZeroFrozr, SmartFan tables, `bSupportFANTool`). Nothing about hybrid/discrete.

### 2f. Ruled out / remaining

Ruled out: `gpuControl.exe` and `GInf.dll` (OC only); `GInf2.dll` (OC + Whisper Mode only); NVAPI/driver IOCTLs for the MUX (no such call in any MUX path); `EX_GraphicsEngine` (VGA metadata only); `Set_BIOS` (unused for the switch — only `Get_AP`/`Set_Data` are used in the EC path).

Unresolved (small): whether some models take the EC `0xD1` path while others take the UEFI-variable path is decided at runtime by `array[5] & 0x10` (UEFI) vs. `GPU_Switch_Support` registry + `Data[0] & 0x40` (EC). Not resolvable without the target's firmware variable contents. Smallest experiment: read `MsiDCVarData` byte 5 via `GetFirmwareEnvironmentVariableExW` (PowerShell/`UEFIVaribleDll.dll`) — read-only, no MSI binary execution.

---

## Q3 — Whisper Mode (`WhisperModeList.txt`)

**Verdict: resolved.** Whisper Mode is **NVIDIA Whisper Mode 2.0** driven through `GInf2.dll` → `nvapi64.dll`. It is **neither EC nor WMI**; there is no register, offset or ACPI method to report. The model gate is the `.txt` list, read by `OmApSvcBroker.exe`.

### 3a. Consumer of `WhisperModeList.txt` — `OmApSvcBroker.exe`, `WhisperMode.CheckSupportWhisperMode()`

`analysis/decompiled/OmApSvcBroker/OmApSvcBroker.CS/WhisperMode.cs:372-399`:

```csharp
private bool CheckSupportWhisperMode()
{
    if (MainWindow.str_Series == "MSI Center_V2") return true;
    string BaseBoardProduct  = Registry.GetValue("HKEY_LOCAL_MACHINE\\HARDWARE\\DESCRIPTION\\System\\BIOS", "BaseBoardProduct",  "").ToString().Replace("MS-", "");
    string SystemProductName = Registry.GetValue("HKEY_LOCAL_MACHINE\\HARDWARE\\DESCRIPTION\\System\\BIOS", "SystemProductName", "").ToString();
    if (BaseBoardProduct.Equals("1571")) return false;
    string path = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "WhisperModeList.txt");
    if (File.Exists(path))
    {
        Cfunction.Log("WhisperModeList.txt  Exists");
        List<string> source = File.ReadAllText(path).Split(new char[1] { ',' }).ToList();
        bool flag = source.Any((string p) => p.Contains(BaseBoardProduct.Trim()));
        if (!flag) flag = source.Any((string p) => p.Contains(SystemProductName.Trim()));
        Cfunction.Log("WhisperMode " + flag);
        return flag;
    }
    Cfunction.Log("WhisperModeList.txt not Exists ");
    return false;
}
```

Matching is comma-split, case-sensitive `String.Contains` — so the list holds both bare board IDs (`15G,17N,157,15F2,…,261L,1861,1862`) and full marketing names (`Crosshair 16 HX D14VGG`, `Titan 18 HX A2WJ`, …). `BaseBoardProduct` is read with the `MS-` prefix stripped, which is why the list entries have no prefix. Hard exclusions: series `MSI Center_V2` → always supported; board `1571` → never. Initialised in the ctor (`isSupportWhisperMode = CheckSupportWhisperMode()`), and only then `Release(); RegisterCallback();`.

The NBFoundation-side copy (`UC_NB_BaseModule/OmApSvcBroker.CS/WhisperMode.cs`, 95 lines) has **no** list gate — it is only the User-Scenario hook; the model gate lives solely in the broker.

### 3b. What toggling actually does — NVAPI Whisper Mode 2.0 (SPL cap + frame pacing)

`WhisperMode.cs:60-70` (declarations) and the call sites (`WatcherUserScenarioMode_EventArrived_V2`, `:282`):

```csharp
[DllImport("GInf2.dll")] private static extern bool Unload2();
[DllImport("GInf2.dll")] private static extern bool SetWhisperModeStatus(bool onoff, int mode, int fps);
[DllImport("GInf2.dll")] private static extern bool RegistrWhisperModeCallback(bool status);
[DllImport("GInf2.dll", CallingConvention = CallingConvention.Cdecl)]
private static extern bool GetWhisperModeStatus([MarshalAs(UnmanagedType.Struct)] ref WM2Data wm2Info);
...
switch (Registry.GetValue(MainWindow.str__UserScenario_registry, "Mode", "0").ToString())
{
case "1": SetWhisperModeStatus(onoff: false, 2, 30); break;
case "2": SetWhisperModeStatus(onoff: false, 2, 60); break;
case "3": SetWhisperModeStatus(onoff: true,  1, 40); break;   // only case with onoff=true
case "4": SetWhisperModeStatus(onoff: false, 2, 60); break;
case "5": SetWhisperModeStatus(onoff: false, 2, 30); break;
}
```

`WM2Data` is declared `[StructLayout(LayoutKind.Sequential, Pack = 1)]` with `bool WM2splenable; uint WM2splLimit; uint WM2MiniFPS; bool WM2jppEnable; uint WM2jppLimit; bool splEnablePlatform;`, and the native writer confirms 4-byte bools: `GetWhisperModeStatus` stores at offsets `0x00 / 0x04 / 0x08 / 0x0C / 0x10 / 0x14` (packed assembly `mov %al,(%rbx)` … `mov %eax,0x10(%rbx)` … `mov %al,0x14(%rbx)`), i.e. a 0x18-byte native layout even though the managed fields are 1-byte `bool`. Names say what the feature is: Whisper Mode 2.0 = software power limit (SPL cap) + minimum-FPS / JPP frame pacing. `(onoff, mode, fps)` = enable, WM generation (0/1/2), FPS floor. The `Mode` registry values are the User-Scenario index (`UC_User_P_ScenarioIntelligent.UserScenarioModeEnum` enumerates `SmartAuto, ACA, HightPerformance, Balanced, Silent, SuperBattery`), so the mapping above is the raw 1..5 switch, not a label table. One per-model special case exists: a board whose name contains `14K1` gets `(false, 2, 60)` instead of `(true, 2, 60)` (`UC_NB_BaseModule` copy, `WatcherUserScenarioMode_EventArrived`).

`GInf2.dll` is a native x64 NVAPI wrapper; no static import of NVAPI — it loads it dynamically:

```
strings: nvapi64.dll ; nvapi_QueryInterface ; nvapi_pepQueryInterface
GetProcAddress slot @0x1800090a0 , name pointer 0x1800092a8 -> "nvapi_QueryInterface"
```

`SetWhisperModeStatus` @ RVA `0x74e0`:

```asm
180007504:  movzbl %cl,%esi                 ; onoff
180007507:  mov    %r8d,%edi                 ; fps
180007511:  mov    %edx,%ebx                 ; mode
180007525:  test   %ebx,%ebx                 ; normalize mode -> 0/1/2
...
180007555:  mov    $0x1e,%eax                ; fps floor = 30
18000755a:  movl   $0x104c8,0x20(%rsp)       ; struct version 0x000104C8, size 0x4C8
180007571:  mov    %sil,0x6c(%rsp)           ; +0x6C  = onoff
180007584:  mov    %edi,0xb4(%rsp)           ; +0xB4  = fps (max(fps,30))
18000758b:  mov    %ebx,0x90(%rsp)           ; +0x90  = mode
180007592:  movl   $0x2,0xb0(%rsp)           ; +0xB0  = 2 (field meaning unknown)
18000759d:  movl   $0x3,0x24(%rsp)           ; +0x24  = 3 (field meaning unknown)
1800075a5:  call   0x180001f90              ; NVAPI thunk
```

and the thunk resolves the function through `nvapi_QueryInterface` with the literal id:

```asm
180001fcf:  mov    $0xd2561b69,%ecx          ; QueryInterface id for "set whisper mode"
180001fd4:  call   *%rax                    ; nvapi_QueryInterface
```

`RegistrWhisperModeCallback` @ `0x79f0` uses the sibling id **`0x8C45954D`** with a `0x98`-byte struct (version `0x10098`) and installs a callback (`0x180007780` when `status==1`); `GetWhisperModeStatus` @ `0x7990` does not call NVAPI at all — it copies six cached globals (`0x18000e6e8/6ec/6f0/6f4/6f8/6fc`) into `WM2Data`, which is what makes `IsWhisperMode` a cheap poll. `Release()` calls `RegistrWhisperModeCallback(false)` + `Unload2()`.

### 3c. Ruled out / remaining

Ruled out as the Whisper-Mode sink: `Set_Data`/`Get_Data` (EC), `Set_Fan`, `Set_BIOS`, `Set_AP`, registry-only toggles beyond the `WhisperMode`/`WhisperModeEnable` state values, and `MSIWMIACPI2` entirely. The only state the app persists is the registry value `…\Component\Base Module\GeneralSetting\WhisperMode` (watched via `RegistryValueChangeEvent`) and `WhisperModeEnable` (mirrors `WM2splenable`).

Unresolved (naming only): NVAPI ids `0xD2561B69` / `0x8C45954D` are resolved dynamically and are not declared in any header shipped in these artifacts; their *meaning* above is inferred from the call site (struct version `0x104C8`, `onoff`/`mode`/`fps` fields, and the `WM2*` field names in the managed struct). Smallest remaining experiment: resolve both ids against a local `nvapi64.dll` export/NVAPI header set, or trace `nvapi_QueryInterface` — read-only, no MSI binary execution.

---

## Quick reference

| Item | Address / value | Cite |
|---|---|---|
| Fan DLL actually loaded by `WinIO.cs` | `KernCoreLib64.dll` (+`KernCoreLib64.Sys`, `\Device\WinIo`) | `WinIO.cs` `loadWinIO` |
| `api_GetCPUfanSpeed` etc. | declared delegates, **never assigned** (`stsfld` absent from CIL) → dead | REA `ev_205a52d8…8d63c` |
| Live fan read | pipe `GFAN_REQ` → WMI `root\WMI:MSI_ACPI` `Get_Fan`, `Data=Package_32.Bytes`, `Bytes[0]`=block | `NativeNamedPipeServer.cs:2483,2989` |
| Fan blocks | `0` = all tachs (8 B), `1` = CPU curve, `2` = SYS curve | `UserScenario.cs:3684` |
| Tach decode | `RPM = 60e6 / (((hi<<8)+lo) * 2 * 62.5)`; `lo=Data[2n]`, `hi=Data[2n+1]` | `PerformanceMonitor.cs:2011` |
| Fan count | `Fan.txt` → registry `Fan` → `_supportDatailData.FanCount` | `Setup/MainWindow.cs:1031` |
| EC backdoor ports | index `0xF4` @ port `0x34D`, offset @ `0x34E` (`0xA0+i`), data `0x34F`; fallback `0x4D/0x4E/0x4F` | `WinIO.cs:53-57,286-306` |
| MUX write (EC path) | `Set_Data` block `0xD1` (209), 1 byte = `(old & 0xFC) \| 0x01` | `C_GeneralSettings.cs:2617` |
| MUX write (legacy WMI) | `MSI_System` index 4, `(old & 0xFC) \| 1`, pipe `\\.\pipe\simple` | `SCM.cs:396` |
| MUX write (3-mode) | UEFI var `MsiDCVarData` `{DD96BAAF-145E-4F56-B1CF-193256298E99}` byte 5 bits1:0 = 0 Hybrid / 1 Discrete / 2 Integrated | `WinAndFnChange.cs:242` |
| MUX state read-back | `Get_AP(0).Data[0]` bit6 = `VGA_Type`; `Data[1]` bit1 = switch-pending; ack writes EC `0xBE`=2 | `C_GeneralSettings.cs:1611,1643` |
| MUX reboot | `shutdown /f /s /t 0` after an acknowledged change; `shutdown /r /f /t 0` in the reset path | `UC_General_Setting.cs:1976-1989`, `:1832-1841` |
| Whisper gate | `WhisperModeList.txt`, comma-split `Contains` on `BaseBoardProduct`/`SystemProductName`; `MSI Center_V2`=always; `1571`=never | `OmApSvcBroker WhisperMode.cs:372` |
| Whisper sink | NVAPI via `GInf2.dll` `SetWhisperModeStatus(onoff, mode, fps)`; ids `0xD2561B69` / `0x8C45954D` | `Ginf2.dll` @0x74e0 / @0x79f0 |
