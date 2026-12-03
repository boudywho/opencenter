# MSI Center fan and performance dependencies

## The missing dependency on clean Windows

The GF63 Thin 11UCX report showed working Windows WMI and an ACPI mapper device,
but no `MSI_ACPI` or `MSI_AP` classes. The mapper and the MSI schema are separate.
[Microsoft documents](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/wmi-acpi-sample/)
how `WmiAcpi.sys` can read compiled class descriptions from the DLL named in its
`MofImagePath` setting. The descriptions map calls to methods implemented by the
laptop's ACPI firmware. Registering a description does not add firmware methods.

MSI Center 2.0.76.0 includes `MSI NBFoundation Service_2.0.2611.1101.exe` inside
`DCv2/Package/MSI Center SDK.exe` (under `tmp/PrePackage`). The extracted
NBFoundation archive has identical copies of `msiapcfg.dll` in `app/` and
`syswow64/`. Both are 16,488 bytes and hash to
`a16f8a5875f3dc19678885d13cea76fd645df9d7a882b9f09048891f2ed91483`.
The PE has no entry point or normal or delayed imports. Its actual resource tree
contains `MOFDATA/MOFRESOURCE` (4,061 bytes) and version information.

In the retained decompilation, `MSIWMIACPI2/WmiAcpiLib2.cs:1685–1767` checks
the file and `WmiAcpi\MofImagePath`, then copies the resource to SysWOW64 and
registers it if needed. `MSIAPService/Service1.cs:291–350` checks this setup
before probing the firmware. [GhostDeck's schema investigation](https://github.com/wygodad/ghostdeck/blob/main/docs/MSI-WMI-SCHEMA.md)
reports that this resolved missing classes on two Raider laptops; that is external
runtime evidence, not a result for the GF63 Thin 11UCX.

To extract the exact payload without running an MSI installer, unpack the
outer Inno installer, extract the x64 member of its `.appxbundle`, extract
`DCv2/Package/MSI Center SDK.exe`, then extract only `syswow64/msiapcfg.dll`
from the NBFoundation installer above. The preserved analysis used an extractor
that handles the MSI package's Inno 5.4.2.1 headers; the stock `innoextract` on
the analysis host rejected those headers. See the [package inventory](REVERSE_ENGINEERING_SPEC.md#1-unpacking-chain-and-component-boundary)
and [setup instructions](../../installer/README.md#msi-wmi-schema-on-clean-windows).
The OpenCenter installer accepts the exact audited resource as an offline input.

## Which components the features use

| Feature | Vendor path | OpenCenter |
|---|---|---|
| Fan RPM, fan curves, Cooler Boost, Shift profiles, PL1/PL2 and thermal targets | Modern `MSI_ACPI` calls through Windows WMI; actual support depends on firmware. | Uses the same WMI interface directly and can provision the schema separately. |
| Older fan RPM and curves, selected profile operations | Older `MSI_*` WMI property classes, including `MSI_AP`. | Uses the supported property routes; other features remain unavailable. |
| Older functions that need direct embedded-controller access | `MemRwService` and MSI's background service on some paths, with a bundled privileged driver. The Cooler Boost fallback is visible in `API_NB_Base_Module/UserScenario.cs:188–237`. | Requires a confirmed supported interface; the vendor driver and service are not installed. |
| Windows 11 power modes | `UserScenario.cs:3039–3104` sets separate plugged-in and battery modes through `PowrProf.dll`, alongside firmware settings. | Can change either Windows preference independently of MSI WMI; this does not change Shift mode, hardware power limits, or fan policy. |
| Vendor interface and optional modules | x64 AppX hosts `DCv2.exe`; its shipped config specifies .NET Framework 4.8 and the package carries WebView2 libraries. The MSIAPService install script uses the OS .NET Framework `InstallUtil`. Accounts, updates, recovery, peripherals, and AI modules are separate. | Rust GUI and CLI use Windows libraries. None of these vendor UI components is required for direct WMI or Windows power modes. |

For GF63 Thin 11UCX acceptance, provision the schema, restart, and capture the
new read-only WMI diagnostics. A successful `Get_WMI` or legacy instance probe
establishes an interface; then compare temperatures and RPM before testing
individual writes. A visible class alone does not establish hardware support.
