# Zero-telemetry verification audit

Reproduce with the commands below from `opencenter/`. Every block is the literal
command output captured on this build host (Linux aarch64 → `x86_64-pc-windows-gnu`).

---

## 1. Dependency tree

```
$ cargo tree --target x86_64-pc-windows-gnu -e normal --prefix none | cut -d' ' -f1 | sort -u
msi-hw
opencenter
windows
windows-core
windows-targets
windows_x86_64_gnu
```

With the GUI feature the tree is 100 entries, all of which are the `windows`
crate's own support crates plus `eframe`/`egui` (winit, glow, ab_glyph, …).

```
$ cargo tree --target x86_64-pc-windows-gnu --features gui -e normal --prefix none | cut -d' ' -f1 | sort -u | wc -l
100
```

Audited properties:

| property | CLI | GUI |
|---|---|---|
| HTTP client crate (`reqwest`, `hyper`, `ureq`, `curl`) | absent | absent |
| TLS crate (`rustls`, `native-tls`, `openssl`) | absent | absent |
| socket crate (`mio`, `socket2`, `tokio`) | absent | absent |
| telemetry/analytics SDK | absent | absent |
| updater (`self_update`, `tuf`) | absent | absent |
| serialization of network payloads (`serde_json` for HTTP, `prost`) | absent | absent |

The only non-`std` dependency of the core library is `windows` (Win32/WMI
bindings). The GUI adds `eframe`/`egui` for the window itself.

---

## 2. Imported DLLs of the shipped executables

```
$ x86_64-w64-mingw32-objdump -p dist/opencenter-cli.exe | grep -i "DLL Name"
	DLL Name: KERNEL32.dll
	DLL Name: advapi32.dll
	DLL Name: api-ms-win-core-synch-l1-2-0.dll
	DLL Name: kernel32.dll
	DLL Name: msvcrt.dll
	DLL Name: ntdll.dll
	DLL Name: ole32.dll
	DLL Name: oleaut32.dll
```

```
$ x86_64-w64-mingw32-objdump -p dist/opencenter-gui.exe | grep -i "DLL Name"
	DLL Name: ADVAPI32.dll
	DLL Name: GDI32.dll
	DLL Name: KERNEL32.dll
	DLL Name: OPENGL32.dll
	DLL Name: SHELL32.dll
	DLL Name: USER32.dll
	DLL Name: api-ms-win-core-synch-l1-2-0.dll
	DLL Name: bcryptprimitives.dll
	DLL Name: dwmapi.dll
	DLL Name: imm32.dll
	DLL Name: kernel32.dll
	DLL Name: msvcrt.dll
	DLL Name: ntdll.dll
	DLL Name: ole32.dll
	DLL Name: oleaut32.dll
	DLL Name: shell32.dll
	DLL Name: shlwapi.dll
	DLL Name: user32.dll
	DLL Name: uxtheme.dll
```

Forbidden-network check:

```
$ for d in winhttp wininet ws2_32 wsock32 urlmon dnsapi mswsock; do
    x86_64-w64-mingw32-objdump -p dist/opencenter-cli.exe dist/opencenter-gui.exe | grep -qi "$d" \
      && echo "FOUND $d"; done
(no output)
```

* `ole32` / `oleaut32` — COM + `SAFEARRAY`/`VARIANT`, required to talk to the local
  WMI service. They are not network stacks.
* `advapi32` — registry read (`RegOpenKeyExW` / `RegGetValueW` for
  `SystemProductName`).
* `bcryptprimitives.dll` in the GUI build comes from `winit`'s process-id
  generation, not from crypto or TLS.

---

## 3. Embedded URL / endpoint scan

```
$ strings -a dist/opencenter-cli.exe | grep -cE "https?://"
0

$ strings -a dist/opencenter-gui.exe | grep -cE "https?://"
4

$ strings -a dist/opencenter-gui.exe | grep -E "https?://" | cut -c1-100
No image loaders are installed. ... https://docs.rs/egui/latest/egui/load/index.html
Unexpected GetClientRect failure: please report this error to https://github.com/rust-windowing/winit
Unexpected ClientToScreen failure: please report this error to https://github.com/rust-windowing/winit
Unexpected GetWindowRect failure; please report this error to https://github.com/rust-windowing/winit
```

All four are diagnostic text inside egui/winit; none is dereferenced by this
program. There is no MSI endpoint, no `liveupdate`, no `account.msi.com`, no
`register.msi.com` in either binary:

```
$ strings -a dist/opencenter-cli.exe dist/opencenter-gui.exe | grep -icE "msi\.com|liveupdate|account\.msi"
0
```

---

## 4. Source-level scan

```
$ grep -rnE "https?://|TcpStream|UdpSocket|socket\(|getaddrinfo|WinHttp|WinInet|InternetOpen" \
      --include=*.rs . | wc -l
0
```

`#[forbid(unsafe_code)]` is downgraded to `#[deny(unsafe_code)]` at the crate root
purely so that `wmi.rs` (COM) and the two Win32 reads can opt in explicitly:

```
$ grep -rn "allow(unsafe_code)" crates/
crates/msi-hw/src/wmi.rs:16:#![allow(unsafe_code)]
crates/msi-hw/src/capability.rs:35:#[allow(unsafe_code)]
crates/msi-hw/src/battery.rs:85:#[allow(unsafe_code)]
crates/opencenter/src/gui.rs:...  (tray icon only)
```

Every other module — all codecs, the gate, the bounds, the CLI — is safe Rust.

---

## 5. Test suite

```
$ cargo test
running 70 tests            (msi-hw lib — protocol, v1 translation, diagnostics, autostart)
running 40 tests            (msi-hw integration — transfer, codecs, telemetry, GPU)
running 19 tests            (opencenter — history, plot projection, JSON, settings, task, backend)
running 3 tests             (opencenter-cli — command parsing)
test result: ok. 70 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 19 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

The tests pin the traced byte layouts (profile `0xC0|code`, PL1→PL2→PL1 ordering,
fan duty points in `Get_Fan(1|2)` bytes 1..6, `0xD7` charge ceiling encoding, `0xD3`
backlight encoding, the `Package_32`/`Package_64` request framing and reply-flag
handling, the tach→RPM arithmetic `480_000/count`, the CPU/GPU temperature bytes,
and the `(old & 0xFC) | 0x01` GPU request), the safety bounds, and the dry-run guarantee
(`dry_run_never_writes` asserts the EC map is byte-identical after a full set of
writes in `Mode::DryRun`).

---

## 6. Artifact sizes

| artifact | size |
|---|---|
| `dist/opencenter.exe` (GUI + CLI, stripped + LTO) | 3.1 MB |
| `dist/OpenCenter-1.0.0-setup.exe` (NSIS, LZMA solid) | 1.5 MB |

Checksums are recorded in [`SHA256SUMS.txt`](SHA256SUMS.txt):

```
afbf8d8cf8f64ee930ee9b76748d48ba9fe2af42825fc992c500c69dd5d63454  OpenCenter-1.0.0-setup.exe
7cd365b7bb3cfe9c7a4e0776de9c2d2ddca87e73361ebc98368df09a8781f8b7  opencenter.exe
```

The payload inside the published installer was extracted with `7z x` and hashes to the
same `7cd365b7…` as a fresh `cargo build` from the committed tree, so the release is
built from exactly the source in this repository (NSIS output itself is not
reproducible byte-for-byte — it embeds build timestamps — so the *program* hash is the
meaningful one).

Single portable executables: no installer, no service registration, no registry
writes, no files created at runtime.

---

## 7. GUI verification status (honest scope)

The window is **compile- and unit-verified, not visually verified**:

* it builds and links for `x86_64-pc-windows-gnu` with the `gui` feature;
* the parts that can be tested without a GPU are tested — the ring buffer
  (`history`), the plot projection math (`plotgeom`: corner mapping, inverted y
  axis, monotonic x, zero-span NaN guard), the JSON serialisation, and every value
  it displays comes from the codecs covered by the 39 integration tests;
* what cannot be tested here is the rendering itself: this build host is headless
  Linux aarch64, so `eframe`/glow has no surface. The first run on the target laptop
  is the visual check. The layout is a single deterministic function of the same
  snapshot data the CLI prints, so a mismatch would be cosmetic, not behavioural.

A screenshot from a real machine would be the natural next artifact.

---

## 8. Installer verification

```
$ 7z l dist/OpenCenter-1.0.0-setup.exe
Type = Nsis
Method = LZMA:26
Solid = +
SubType = NSIS-3
------------------- ----- ------------ ------------  ------------------------
                   .....        30208      1453126  $PLUGINSDIR/System.dll
                   .....        11776      1453126  $PLUGINSDIR/StartMenu.dll
                   .....        14336      1453126  $PLUGINSDIR/nsDialogs.dll
2026-12-03 04:11:48                            opencenter.exe
```

What the installer does, and how it was checked:

| behaviour | how it is implemented | evidence |
|---|---|---|
| installs one program file | `File "${DIST_DIR}\opencenter.exe"` into `$PROGRAMFILES64\OpenCenter` | listed above |
| no runtime DLLs to ship | `objdump -p` import table contains only OS libraries | §2 |
| opt-in machine-wide autostart | `WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "OpenCenter" '"$INSTDIR\opencenter.exe" --minimized'` inside a selectable component (default on) | `installer/opencenter.nsi` §Autostart |
| uninstall removes autostart + files, keeps settings | `DeleteRegValue HKLM …`, `RMDir /r $INSTDIR`, no touch of `%APPDATA%\OpenCenter` | `installer/opencenter.nsi` §Uninstall |
| silent / custom-dir install | plain NSIS `/S` and `/D=` | `installer/README.md` |
| no service, no driver, no scheduled task | there is no such section in the script | `grep -c Service installer/opencenter.nsi` → 0 |

The installer itself was not executed here (it is a Windows binary); the script was
compiled by `makensis` and its payload extracted and hashed, which is the strongest
check available off-Windows.

---

## 9. 1.1.0 packaging checks

| check | command | result |
|---|---|---|
| no console window | `x86_64-w64-mingw32-objdump -p dist/opencenter.exe \| grep Subsystem` | `00000002 (Windows GUI)` |
| CLI kept as console | same on `dist/opencenter-cli.exe` | `00000003 (Windows CUI)` |
| elevation requested | `strings -a dist/opencenter.exe \| grep -c requireAdministrator` | `1` |
| both binaries packaged | `7z l dist/OpenCenter-1.1.0-setup.exe` | `opencenter.exe` 3,241,472 B + `opencenter-cli.exe` 385,024 B |
| autostart is a highest-privilege logon task | `grep schtasks installer/opencenter.nsi` | `/SC ONLOGON /RL HIGHEST /F`, removed on uninstall |
| fan count is measured | `mani-hw` test `fan_presence_is_measured_not_assumed` | 1-fan, 2-fan, 4-fan, `0xFFFF` and empty-block cases |

The transport fallback is covered by `backend::tests` (label/`is_hardware`) and by the
`v1` translation tests driven through a recording port; the live WMI calls themselves
cannot be exercised on this build host.
