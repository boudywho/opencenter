# MSI legacy ACPI-WMI ("WMI 1.0") property interface — static findings

Target: `MSI Center 2.x` (DCv2 / NBFoundation 2.0.2611.1101), Windows, .NET/WPF + Win32.
Method: **static decompilation only** (ILSpy 8.2). No MSI binary was executed, no WMI
provider was queried, no hardware was touched.

All `file:line` references are relative to `/root/OpenCenter/analysis/decompiled/`.

Confidence vocabulary (same as `monitoring.md`):

* **observed** — the cited line literally reads/writes that class + ordinal, and the same
  block (or the modern branch beside it) states the meaning;
* **derived** — two cited blocks agree on value and mask, but no single line names both
  sides at once;
* **inferred** — consistent with the cited code, not proven. **No row below is inferred.**
  Anything not provable is listed in [§7](#7-not-established--refused-to-guess) instead.

Implementation: `opencenter/crates/msi-hw/src/v1.rs` (transport) and
`opencenter/crates/msi-hw/src/v1_map.rs` (this table, machine-readable).

---

## 0. TL;DR

| question | answer |
|---|---|
| how is the legacy interface detected? | `SELECT * FROM MSI_AP` row count > 0 (`MSIAPService/MSIAPService/Service1.cs:522-545`, `:528`) |
| when is it used? | `WmiMajorVersion < 2` — the `else` of every `if (WmiMajorVersion >= 2)` (`Shift.cs:338-375`, `UserScenario.cs:805-884`, `PerformanceMonitor.cs:1298-1347`, …) |
| addressing model | class + **instance ordinal** + one byte-sized property named after the class |
| CPU temperature | `MSI_CPU` ordinal **1** (`PerformanceMonitor.cs:2214-2223`) |
| GPU temperature | `MSI_VGA` ordinal **1** (`PerformanceMonitor.cs:2168-2182`) |
| fan tachometers | `MSI_AP` ordinals **2,3** = CPU (lo,hi), **4,5** = GPU (lo,hi) — *only two pairs* (`PerformanceMonitor.cs:2073-2105`) |
| shift mode / profile (EC 0xD2) | `MSI_System` ordinal **7** (`Shift.cs:346-374` read, `:470-476` write) |
| cooler boost (EC 0x98) | **not on this interface** — kernel `MemRwService` only (`UserScenario.cs:190`, `:233-237`) |
| fan-curve enable (EC 0xD4) | `MSI_System` ordinal **9**, bit 7 (`UserScenario.cs:3597-3612`, `:3772-3789`) |
| fully mapped in the Rust transport | temperatures, curve temperatures, tachometers, curve duties (read + write), shift mode, fan-curve enable, GPU switch request, VGA ack, device byte 0x2E |
| evidence-blocked | cooler boost, backlight, charge ceiling, PL1/PL2, dynamic boost, thermal target, fans 3/4 tach, EC firmware string |

---

## 1. The addressing model

The legacy interface has **no method table**. Six classes in `root\WMI` each expose many
*instances*; each instance carries exactly one small-integer property **named after the
class suffix**, and the vendor addresses it by the instance's **enumeration ordinal**.

Two access paths exist, and both mean the same thing:

1. **Direct `System.Management`.** `new ManagementObjectSearcher("root\\WMI",
   "SELECT * FROM MSI_CPU")` then `num++` per row and `row["CPU"]`
   (`MSIAPService/Service1.cs:793`, `:829-863`; `API_NB_Monitor/API_Monitor/PerformanceMonitor.cs:887-889`).
   Writes go through `SetPropertyValue("<Prop>", value); row.Put();`
   (`PerformanceMonitor.cs:1645-1646`, `UserScenario.cs:3607-3608`, `:3740-3761`).
2. **Through MSI's own broker** over the named pipe `\\.\pipe\simple`, with the ASCII
   protocol

   ```text
   root\WMI:Q:<Class>:<Prop>:<index>          -> decimal string value
   root\WMI:S:<Class>:<Prop>:<index>:<value>  -> write
   ```

   (`API_Monitor/SCM.cs:162-197` build + parse, `:199-257` write;
   `API_Base_Module/WinAndFnChange.cs:33-55`; `Dragon_Center.Controls.TuneMgr.SetFunction/Shift.cs:350-374`.)
   The service side turns that into
   `WMI.readWMI(namespace, "SELECT <Prop> FROM <Class>", index)`
   (`MSIAPService/NativeNamedPipeServer.cs:2186-2241`), i.e. the same query, plus an
   integer index into the enumeration.

So "instance *N*" below means "the *N*-th row of `SELECT * FROM <class>` in provider
order", which is exactly how the vendor counts (`nItem`/`num` incremented per row).

`opencenter/crates/msi-hw/src/v1.rs` queries with `IWbemServices::ExecQuery` and indexes
the returned enumerator, i.e. the same ordering the vendor's own `readWMI` uses.

### 1.1 Width / declared type

Every legacy call site reads through `((ManagementBaseObject)row)["<Prop>"].ToString()`
and parses the decimal text (`PerformanceMonitor.cs:2216`, `UserScenario.cs:3605`,
`Shift.cs:370`), and writes a boxed CLR `int` via `SetPropertyValue`
(`UserScenario.cs:3607`). **The declared CIM type of these properties is therefore not
observed**: the payload is a byte-sized value, but whether the class declares
`uint8`, `uint16`, `uint32` or `string` cannot be told from these binaries.

The Rust port consequently accepts any numeric `VARIANT` (`VT_UI1/I2/UI2/I4/UI4/INT/UINT`)
and a decimal `VT_BSTR`, and writes `VT_I4` — matching the vendor's boxed `int`.

---

## 2. Evidence table — instances

`Prop` is the property name; it always equals the class suffix (`SCM.cs:168-179`,
`PerformanceMonitor.cs:887-889`). Width is "1 byte of payload" everywhere (see §1.1).

### 2.1 `MSI_CPU` — property `CPU`

| # | meaning | evidence | confidence |
|---|---|---|---|
| 1 | **CPU package temperature °C**; `0`/`255` = no sensor | `PerformanceMonitor.cs:2214-2223`; same ordinal in `NBFoundationSvc/Setup/MainWindow.cs:378-386` | observed |
| 4 | fan-curve temperature #1 → `Get_Temperature(1)[0]` | `UserScenario.cs:830-841`; `Service1.cs:829-833` | observed |
| 5 | fan-curve temperature #2 → `[3]` | `UserScenario.cs:830-844` | observed |
| 6 | fan-curve temperature #3 → `[4]` | `UserScenario.cs:830-847` | observed |
| 7 | fan-curve temperature #4 → `[5]` | `UserScenario.cs:830-850` | observed |
| 8 | fan-curve temperature #5 → `[6]` | `UserScenario.cs:830-853` | observed |
| 9 | fan-curve temperature #6 → `[7]` | `UserScenario.cs:830-856` | observed |
| 11 | fan-curve duty #1 → `Get_Fan(1)[1]`, percent | `UserScenario.cs:3737-3742` | observed |
| 12 | fan-curve duty #2 → `[2]` | `UserScenario.cs:3743-3746` | observed |
| 13 | fan-curve duty #3 → `[3]` | `UserScenario.cs:3747-3750` | observed |
| 14 | fan-curve duty #4 → `[4]` | `UserScenario.cs:3751-3754` | observed |
| 15 | fan-curve duty #5 → `[5]` | `UserScenario.cs:3755-3758` | observed |
| 16 | fan-curve duty #6 → `[6]` | `UserScenario.cs:3759-3762` | observed |

### 2.2 `MSI_VGA` — property `VGA`

| # | meaning | evidence | confidence |
|---|---|---|---|
| 1 | **discrete-GPU temperature °C**; `0`/`255` = no sensor | `PerformanceMonitor.cs:2168-2182` | observed |
| 4…9 | GPU fan-curve temperatures #1…#6 → `Get_Temperature(2)[0],[3],[4],[5],[6],[7]` | `UserScenario.cs:910-956` | observed |
| 11…16 | GPU fan-curve duties #1…#6 → `Get_Fan(2)[1..6]` | `UserScenario.cs:3723-3762` | observed |

### 2.3 `MSI_AP` — property `AP`

| # | meaning | evidence | confidence |
|---|---|---|---|
| 2 | **CPU fan tachometer, low byte** | `PerformanceMonitor.cs:2073-2091` | observed |
| 3 | **CPU fan tachometer, high byte** | `PerformanceMonitor.cs:2073-2091` | observed |
| 4 | **GPU fan tachometer, low byte** | `PerformanceMonitor.cs:2093-2105` | observed |
| 5 | **GPU fan tachometer, high byte** | `PerformanceMonitor.cs:2093-2105` | observed |
| 6 | AC power accumulator, **low** byte — *not* a tachometer | `PerformanceMonitor.cs:1961-1996` | observed |
| 7 | AC power accumulator, **high** byte — *not* a tachometer | `PerformanceMonitor.cs:1961-1996` | observed |
| 0,1 | **not established** | — | — |

RPM conversion is the crate's existing one, `480_000 / (hi<<8|lo)`, i.e. the vendor's
`60_000_000 / ((count * 2) * 62.5)` (`PerformanceMonitor.cs:2011-2023`).

> **Correction to the brief.** The legacy interface yields **two** tachometer pairs, not
> four. `GetFanSpeed`'s legacy branch stops at ordinal 5 (`:2093-2105`, `break;` inside
> `nItem == 5`); fans 3 and 4 are read through
> `WinAndFnChange.MSI_App_Service_ReadMemoryEC(0xFC0008F6 / 0xFC0008D6)`
> (`:2117-2137`), i.e. the kernel port-I/O path, **not** a WMI property. The four-pair
> layout belongs to the modern `Get_Fan(0)` block only (`:2051-2062`).

### 2.4 `MSI_System` — property `System`

| # | meaning | evidence | confidence |
|---|---|---|---|
| 0 | bit2 = TurboBattery (battery boost) on/off | `SCM.cs:360-365` | observed |
| 1 | bit0 = ECO switch | `SCM.cs:230-235` | observed |
| 2 | S5 wake-up time / **VGA-switch acknowledgment slot**, written with the value `2` | `SCM.cs:403-407`; used as the 0xBE ack in `C_GeneralSettings.cs:1633-1635` | observed |
| 4 | GPU switch: **bit0** = discrete request (`(v & 0xFC) \| 1`), **bit1** = switch pending/ack | `SCM.cs:396-401`; read `C_GeneralSettings.cs:1633` | observed |
| 7 | **shift-mode byte = EC 0xD2** (bits 7:6 capability/active, bits 2:0 code) | read `Shift.cs:346-374`; write `Shift.cs:470-476` | observed |
| 9 | **fan-curve control = EC 0xD4**: bit7 = user curve on; `Auto_Fan` clears bits 7:6 (`&0x3F`) | `UserScenario.cs:3597-3612` (clear), `:3772-3789` (set) | observed |
| 15 | volume level, value passed straight through | `SCM.cs:236-240`, `:414-418` | observed |

### 2.5 `MSI_Device` — property `Device`

| # | meaning | evidence | confidence |
|---|---|---|---|
| 0 | device bitfield: bit0 Bluetooth, bit1 webcam, bit3 Wi-Fi; bit4 panel OD; bit6 VGA type. **This byte is EC 0x2E** (§3) | `SCM.cs:206-229`; `C_GeneralSettings.cs:943-956`; `:1661-1665` | observed |
| 1 | capability bits; **bit1 = webcam supported** | `C_GeneralSettings.cs:299` | observed |
| 2 | bit6 keyboard lock/anti-ghost, bit7 touchpad; bit2 microphone mute | `SCM.cs:224-229`, `:366-371`; `OmApSvcBroker/OmApSvcBroker.CS/WMIEvent.cs:300-316` | observed |
| 3 | bit2 volume mute | `WMIEvent.cs:318-335` | observed |

### 2.6 `MSI_Software` — property `Software`

| # | meaning | evidence | confidence |
|---|---|---|---|
| 0 | SCM-install handshake flag (bit0). `MSIAPService` writes `"1"` at service start | `Service1.cs:290`; `SCM.cs:390-395` | observed |

The handshake is **documented, not replicated**: `WMI.writeWMI("root\\WMI",
"MSI_Software", "Software", 0, "1")` (`Service1.cs:290`) is the vendor's install
announcement, run from *its* service. Nothing in the decompiled code shows a read of
`MSI_Software` gating any hardware behaviour — `SCM_Install` is the only consumer and it
only sets the bit (`SCM.cs:390-395`). The Rust transport therefore never writes it.

---

## 3. EC offset → property route (what `read_ec`/`write_ec` become)

| EC | instance | same byte? | evidence | confidence |
|---|---|---|---|---|
| **0xD2** shift mode / profile | `MSI_System` **7** | yes | read `Shift.cs:346-374`, write `Shift.cs:470-476` | observed |
| **0xD4** custom fan curve | `MSI_System` **9** | yes (bit7; `Auto_Fan` also clears bit6) | `UserScenario.cs:3597-3612`, `:3772-3789` | observed |
| **0x2E** device bitfield | `MSI_Device` **0** | yes — the same `\|0x10` / `&0xEF` mask is applied to `Set_Data(46)` and to `MSI_Device:0` | `C_GeneralSettings.cs:943-957` | observed |
| **0xD1** GPU switch request | `MSI_System` **4** | **partly** — bit0 identical (`&0xFC \|1` both places); bit1 in the legacy byte is the *pending* flag, which the modern path reports as `Get_AP(0)[1]` bit1 | `SCM.cs:396-401` vs `gpu.rs` / `C_GeneralSettings.cs:1633` | derived |
| **0xBE** VGA-switch ack | `MSI_System` **2**, value `2` | value only | `C_GeneralSettings.cs:1633-1641` → `SCM.cs:403-407` | derived |

The shift-mode encoding is identical on both interfaces: the legacy writer runs the same
`& 0xC3` / `| 0xC0` / `+code` arithmetic (`Shift.cs:406-448`) as the modern byte sent to
`Set_Data(0xD2,…)` (`Shift.cs:461-468`), so the byte is passed through unchanged.

---

## 4. Method-surface translation

`v1.rs` synthesises the replies the modern path would return, so every upper-layer codec
runs unchanged.

| modern call | legacy source | layout |
|---|---|---|
| `GetTemperature(0)` | `MSI_CPU:1`, `MSI_VGA:1` | `[cpu, gpu, 0]`; the third byte is unused by the vendor (`PerformanceMonitor.cs:1305`) and `0` already means "no sensor" (`:1334-1338`) |
| `GetTemperature(1)` | `MSI_CPU:4..9` | `[0],[3],[4],[5],[6],[7]` = curve temps, bytes 1–2 = `0` (unused, `UserScenario.cs:807-816`) |
| `GetTemperature(2)` | `MSI_VGA:4..9` | same |
| `GetFan(0)` | `MSI_AP:2..5` | `[cpu_hi,cpu_lo,gpu_hi,gpu_lo,0,0,0,0]` — slots 3/4 zeroed so `FanPresence` reports *absent* instead of inventing a tach |
| `GetFan(1\|2)` | `MSI_CPU\|VGA:11..16` | `[0, d1..d6, 0]`; block bytes 0 and 7 have no legacy carrier and no vendor meaning (`UserScenario.cs:3684-3702` preserves them untouched) |
| `SetFan(1\|2)` | `MSI_CPU\|VGA:11..16` | writes only the six duties; block bytes 0 and 7 are ignored |
| `Get_Data(off)` / `Set_Data(off,v)` | §3 | byte passed through unchanged |
| `Get_WMI` | — | synthesised `[1,0]`: the interface has no `Get_WMI`; `1` is the ABI this transport implements (`Abi::Legacy`) |
| everything else (`Get_AP`, `Get_Thermal`, `Get_Device`, `Get_EC`, `Get_Fan(3)`, …) | — | `Error::Unsupported`, message names the equivalent/instead-mechanism |

---

## 5. Availability probe

| check | vendor | evidence |
|---|---|---|
| interface present | `SELECT * FROM MSI_AP`, `count > 0` ⇒ "WMI 1 check passed" | `Service1.cs:522-545` (`:528` the query, `:531-534` the verdict) |
| per-class row counts | `Searcher_MSI_{CPU,VGA,AP}`, `Searcher_MSI_Power`, `Searcher_MSI_Battery` | `PerformanceMonitor.cs:887-889` |
| WMI version gate | `WmiMajorVersion >= 2` selects modern, else legacy | `Service1.cs:795`, `Shift.cs:338`, `UserScenario.cs:805`, `PerformanceMonitor.cs:1298` |

`v1::is_available()` performs exactly the first row (one query, one count);
`v1::probe()` fills in the per-class counts.

---

## 6. Discrepancies found against the modern map

1. **Tachometers.** Legacy = 2 pairs (`MSI_AP:2..5`); modern = 4 pairs in `Get_Fan(0)`.
   Fans 3/4 on a legacy machine are only reachable through the kernel driver
   (`PerformanceMonitor.cs:2117-2137`).
2. **`Auto_Fan` masks differently.** Legacy `Auto_Fan` clears bits 7 **and 6**
   (`& 0x3F`, `UserScenario.cs:3603-3609`); the modern path only clears bit 7
   (`SetBit(b,7,false)`, `:3585`). `fan.rs` mirrors the modern path, so on a V1 machine
   the two differ in bit 6; the transport passes the caller's byte through unchanged and
   does not "fix" it.
3. **EC 0xD1 vs `MSI_System:4`.** The legacy byte combines request (bit0) and pending
   (bit1); the modern path splits them (`Get_Data(0xD1)` bit0 vs `Get_AP(0)[1]` bit1).
   Only bit0 is a verified equivalence.
4. **Windows/Fn flag address.** For the Win/Fn change flag the modern branch writes
   `EC 0xE8` while the legacy branch uses memory address `0xFC0008BF`
   (`WinAndFnChange.cs:188-265`). The two do not share an offset; the mapping between
   that driver address space and EC RAM is not established (§7).

---

## 7. Not established / refused to guess

Nothing in this list is implemented; the transport returns `Error::Unsupported` with a
message naming the mechanism that would be required.

### 7.1 EC offsets whose legacy fallback is not a WMI property

| EC | vendor's actual legacy mechanism | evidence |
|---|---|---|
| **0x98** cooler boost | `MemRwService.Read_To_Byte_Array("98")` / `MemRwService.Write("98",…)` — kernel port I/O | `UserScenario.cs:190`, `:233-237`, `:3501`, `:3548` |
| **0xD3** keyboard backlight | `WinAndFnChange.MSI_App_Service_ReadMemoryEC(0xFC0008F3)` / `…WriteMemory` via `NativeNamedPipeClient` | `UserScenario.cs:1603`, `:2641-2647`, `:3419-3425` |
| **0xD7** charge ceiling | explicitly skipped: *"[EC 0xD7] read skipped (WMI 1.0 path)"* → returns `-1` | `MSIBatteryCalibration/MSIBatteryCalibration/MainWindow.cs:731-742` |

### 7.2 EC offsets with **no** legacy branch at all

The vendor simply does nothing when `WmiMajorVersion <= 1`:

| EC | function | evidence |
|---|---|---|
| **0x50** PL1 | `setPowerLimit_PL1` guarded by `WmiMajorVersion > 1`, no `else` | `UserScenario.cs:3161-3169` |
| **0x51** PL2 | `setPowerLimit_PL2`, same | `UserScenario.cs:3171-3179` |
| **0x60** dynamic boost | `setDynamicBoost`, same | `UserScenario.cs:3135-3143` |
| **0x61** thermal target | `setThermalTarget`, same | `UserScenario.cs:3145-3152` |
| **0x2C** display/backlight feature | `EnableBackLight` legacy branch hard-codes `false` | `C_GeneralSettings.cs:335-338` |
| **0x2F** quick charge | no WMI-1.0 branch in any decompiled module; only `Set_Data(47,…)` / `Get_Device(1)[1]` bit2 | `C_GeneralSettings.cs` (modern branch only) |
| **0x5B** fan-check flag | no WMI-1.0 branch found | — |
| **0xD0** power-surge level | no WMI-1.0 branch found | — |

Consequence for callers: on a V1 machine `power.rs` (PL1/PL2, dynamic boost, thermal
target), `fan.rs` (cooler boost) and `battery.rs` (charge ceiling) report `Unsupported`;
`telemetry::snapshot()` will therefore fail as a whole because `keyboard::read` propagates
the 0xD3 error. That is deliberate: a snapshot with silently invented keyboard/charge
values would be worse than an error that names the missing evidence.

### 7.3 Ordinals with no traced consumer

* `MSI_AP` ordinals **0, 1** — never read by any decompiled module.
* `MSI_Device` instances **≥ 4** — never referenced.
* `MSI_System` instances **3, 5, 6, 8, 10…14** — never referenced (only 0,1,2,4,7,9,15 are).
* `MSI_CPU` / `MSI_VGA` ordinals **0, 2, 3, 10, ≥17** — never referenced.
* `MSI_Power` (`Power` property) exists in the broker's selector table
  (`OmApSvcBroker/OmApSvcBroker.CS/WMIEvent.cs:372-373`) and is read once as
  `Power & 1` for AC-vs-battery (`PerformanceMonitor.cs:1918-1924`). It is **not** part of
  the six-class mapping implemented here and is not used by any `msi-hw` codec.

### 7.4 Structural unknowns

* **Declared CIM type** of every property (§1.1) — only the byte payload is established.
* **Instance ordering.** The vendor assumes enumeration order is stable and meaningful
  (`num++` per row). It is the same provider and the same query, so the Rust code inherits
  the assumption; it is not independently proven.
* **`MSI_Device` instance ↔ EC offset relation.** Only instance **0** = EC **0x2E** is
  proven (§3). Whether instance *N* equals EC `0x2E + N` is *not* established: instance 1
  holds capability bits (webcam supported, `C_GeneralSettings.cs:299`) and instance 2/3
  hold keyboard/touchpad/mic bits whose EC offsets are unknown. No such arithmetic is
  used anywhere in the crate.
* **Driver address space.** `MSI_App_Service_ReadMemoryEC(0xFC0008xx)` addresses do not
  map onto EC RAM by any rule derivable from the managed code (e.g. `0xFC0008F3` is used
  for the 0xD3 backlight byte, `0xFC0008BF` for the 0xE8 Win/Fn flag, `0xFC00082C` for a
  QC counter). The `+0x20` relation visible for 0xD3/0xD4 is a coincidence of two samples
  and is not used.
* **Whether any firmware *requires* the `MSI_Software:0 = 1` handshake** before the other
  classes answer. Nothing in the managed code proves it; the write is documented in §2.6
  and deliberately not performed.

### 7.5 Integration notes for a caller that wires `V1Wmi`

`V1Wmi::abi()` reports `Abi::Legacy` (that is what the interface is), and two pieces of
the existing crate treat `Abi::Legacy` as "kernel driver required":

| site | effect with `V1Wmi` |
|---|---|
| `crates/msi-hw/src/gpu.rs:72` — `request_discrete()` refuses `Abi::Legacy` | `Hardware::request_discrete_gpu()` returns `LegacyAbiRequired`, **although the mapping exists** (`MSI_System:4`, §3). Relaxing it is a one-line change in `gpu.rs`, which this work is not allowed to touch. |
| `crates/msi-hw/src/gate.rs:193-198` — `require_write_abi()` | defined but **never called**, so it does not affect the facade today. |

Everything else works through the unchanged codecs:

* `Hardware::set_profile`, `set_fan_curve`, `restore_auto_curve` — write `MSI_System:7/9`;
* `snapshot` / `snapshot_for` reads — temperatures, RPM (2 fans), curve points;
* `set_power_limits`, `set_dynamic_boost`, `set_thermal_target`, `set_cooler_boost`,
  `set_charge_limit`, `set_backlight` — `Error::Unsupported` with the §7.1/§7.2 message.

`telemetry::snapshot()` as a whole returns `Err` on a V1 machine because
`keyboard::read()` propagates the 0xD3 refusal (§7.1); callers that want a partial
snapshot must call the individual readers instead of the facade.

---

## 8. Implementation map

| deliverable | file |
|---|---|
| transport (`EcBus` impl, synthesis, probe) | `opencenter/crates/msi-hw/src/v1.rs` |
| evidence table (this document, machine-readable) | `opencenter/crates/msi-hw/src/v1_map.rs` |
| registration | `opencenter/crates/msi-hw/src/lib.rs` (`pub mod v1; pub mod v1_map;`) |

Build / check:

```bash
export PATH=/root/.cargo/bin:$PATH
cargo test --offline -p msi-hw                                   # 70 lib tests, 40 integration tests
cargo check --offline --target x86_64-pc-windows-gnu -p msi-hw   # type-checks the COM code
```

Tests (27, all pure — no Windows, no WMI):

* synthesis: `temp_block`, `curve_temp_block`, `curve_duty_block`, `tach_block`,
  `duty_writes`, `decode_curve_temps`, `is_curve_param`;
* tables: class/property/query names, broker selectors, every row carries a `file:line`,
  `resolve()` for the 5 mapped and 7 blocked offsets, the "no evidence" fallthrough;
* whole-transport: `GetTemperature(0|1|2)`, `GetFan(0|1|2)`, `SetFan(1)` write set,
  `Get_Data`/`Set_Data` routing, unsupported-method messages, end-to-end
  `profile::read/write`, `telemetry::read_temperatures/read_fan_tach/read_curve_temps/
  measure_fan_presence`, and `fan::read_cooler_boost` returning `Unsupported`.
