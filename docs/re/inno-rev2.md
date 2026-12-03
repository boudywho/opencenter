# Inno Setup "setup loader revision 2" — layout, patch and extraction status

Static analysis only. No MSI binary was executed; innoextract was used for listing/extraction
(no `--gog` / script mode).

Scope of work: `/root/OpenCenter/work/packages/innoextract-master` (patched), outputs in
`/root/OpenCenter/work/pre2/`, this report.

---

## 1. Bottom line

* The **rev-2 loader offset table is fully reversed and byte-verified**: 64 bytes, 64-bit fields,
  trailing CRC32. All 8 rev-2 installers validate (`TableCRC`, encryption-header CRC, every
  per-4 KiB chunk CRC), which is the strongest static check available short of running Setup.
* The **rev-2 block format is proved** (13-byte block header: `crc32(4) | size u64 | compressed u8`,
  CRC over the 9 following bytes) and the setup header block is located and decompressed for all 8.
* innoextract 1.10-dev master is **patched and builds**; the rev-2 loader table, block format and
  the 53-byte setup-header encryption header are implemented and guarded by `revision == 2`.
* **What still blocks extraction:** the *setup data* version these files use is **6.7.0**, whose
  `TSetupHeader` / entry records differ from the newest format innoextract knows (6.4.0.1).
  I ported the 6.5.0/6.6.0/6.7.0 records from the Inno Setup sources (§6), and the header now
  parses through the string list, the counters and most of the tail, but the tail is still off by
  a few bytes (`Unexpected Uninstall Log Mode value: 3`), so `innoextract -l` still aborts.
  Exact remaining delta is in §7 — this is a *field-alignment* problem inside the 6.7.0 header
  struct, not a rev-2 problem.

Extraction result: 1 of 9 installers extracts (the rev-1 / 6.3.0 one). See §8.

---

## 2. Proved rev-2 layout (offset table)

Reference: `TSetupLdrOffsetTable` in `Shared.Struct.pas`, tag `is-7_1_1` / `is-6_7_0`
(`SetupLdrOffsetTableVersion = 2`), and `Compiler.SetupCompiler.pas` `WriteSetupData`.

```
Off  Size  Field                       (rev2)        rev1 equivalent
  0   12   ID  "rDlPtS" + 6 bytes      same          same
 12    4   Version = 2                 1             revision (innoextract warns on != 1)
 16    8   TotalSize                   u32           (new: file size w/o appended signature)
 24    8   OffsetEXE                   u32           exe_offset
 32    4   UncompressedSizeEXE         u32           exe_uncompressed_size
 36    4   CRCEXE (crc32 of setup.e32) u32           exe_checksum
 40    8   Offset0  -> setup header ID u32           header_offset
 48    8   Offset1  -> file data       u32           data_offset
 56    4   ReservedPadding             0             -
 60    4   TableCRC = crc32 of [0,60) -             table checksum
```

Total 64 bytes (rev 1 was 44 + 4). Empirically, the resource starts at file offset **0xd9524**
in all 8 rev-2 samples (`RCDATA #11111`).

Reason rev-1 parsing of these files fails, in order: innoextract reads `revision = 2` and only
warns; it then reads u32 fields, so `exe_offset` becomes `0x0021dc7a` (a 64-bit half), etc., and
the trailing "checksum" never matches → *"Setup loader checksum mismatch!"*, and
`header_offset` is garbage → *"Could not determine setup data version!"*.

### 2.1 Verified byte evidence — `User Scenario_3.2026.1112.01.exe` (2,230,984 bytes)

```
0x0d9524  72 44 6c 50 74 53 cd e6 d7 7b 0b 2a   ID
0x0d9530  02 00 00 00                           Version = 2
0x0d9534  7a dc 21 00 00 00 00 00               TotalSize = 0x21dc7a = 2,219,130
0x0d953c  8b ad 0f 00 00 00 00 00               OffsetEXE = 0x0fad8b
0x0d9544  48 bc 43 00                           UncompressedSizeEXE = 4,439,112
0x0d9548  9b 2e d6 0c                           CRCEXE = 0x0cd62e9b
0x0d954c  53 ff 0d 00 00 00 00 00               Offset0   = 0x0dff53  (header ID)
0x0d9554  00 a4 0d 00 00 00 00 00               Offset1   = 0x0da400  (file data, "zlb\x1a")
0x0d955c  00 00 00 00                           ReservedPadding
0x0d9560  b9 2e 41 9c                           TableCRC = 0x9c412eb9
```

Validation performed (all true):

| check | evidence |
|---|---|
| `crc32(file[0x0d9524..0x0d9560)) == 0x9c412eb9` | table checksum holds |
| `TotalSize` vs file size | 2,230,984 − 2,219,130 = 11,854 = signature + 4-byte alignment + certificate table (same pattern as documented for 7.1.1) |
| `Offset0` → `"Inno Setup Setup Data (6.7.0)"` | 64-byte NUL-padded ID at 0x0dff53, exactly as rev 1 |
| `Offset0 + 64 + 53` → block header | at 0x0dffc8: `f0 7b 2c 85 | 5d ad 01 00 …` = CRC ok, StoredSize 109,917, compressed = 1 |
| block decodes | LZMA1 props `5d 00 00 20 00`, 673,663 bytes decompressed, begins with the UTF-16 string table (`1a 00 00 00 "User Scenario" …`) exactly like a rev-1 header block |
| `OffsetEXE` → block header | at 0x0fad8b, CRC ok, StoredSize 1,191,650, decompresses to `MZ…`, 4,439,112 bytes |
| last block end == TotalSize | 0x0fad8b + 13 + 1,191,650 = 0x21d0a5 ≤ TotalSize |
| `Offset1` | contains `7a 6c 62 1a` ("zlb\x1a") — the file-data chunk magic, same as rev 1 |

### 2.2 Cross-check on all 8 rev-2 installers

| installer | TableCRC | enc-header CRC | block1 chunk CRCs | block1 stored → unpacked | block2 (location) entries |
|---|---|---|---|---|---|
| Case_1.0.0.70 | ok | ok | ok | 107,157 → 652,747 | 8 |
| Coreliquid_4.2026.1112.01 | ok | ok | ok | 107,281 → 654,517 | 13 |
| Engine Lib_3.0.0.76 | ok | ok | ok | 111,773 → 690,301 | 45 |
| Engine_3.2026.1117.01 | ok | ok | ok | 110,421 → 677,864 | 14 |
| Gaming Gear_2.0.0.122 | ok | ok | ok | 24,890 → 169,650 | 484 |
| My Device_2.0.0.38 | ok | ok | ok | 106,271 → 647,216 | 3 |
| Support_3.2026.1104.01 | ok | ok | ok | 110,218 → 678,309 | 11 |
| User Scenario_3.2026.1112.01 | ok | ok | ok | 109,917 → 673,663 | 1 |

`block2 size % 89 == 0` in all 8 — 89 bytes is exactly `TSetupFileLocationEntry` for 6.7.0
(§6.4), so the block chain and the offsets are right.

### 2.3 The 53-byte "setup header encryption header"

Located between the 64-byte ID and block 1 (`Offset0 + 64`, 53 bytes), `WriteSetupData` writes
`crc32(TSetupEncryptionHeader)` followed by the struct:

```
+0    4  CRC32 over the following 49 bytes
+4    1  EncryptionUse  (0 = euNone, 1 = euFiles, 2 = euFull)
+5   16  KDFSalt
+21   4  KDFIterations  (220,000 = 0x35b60 — constant in every 6.7.0 installer)
+25  24  BaseNonce (Int64 RandomXorStartOffset, Int32 RandomXorFirstSlice, 3 × Int32)
+49   4  PasswordTest
```

Sample bytes at 0x0dff93: `b2 89 92 dc | 00 | 00×16 | 60 5b 03 00 | 00×24 | 00 00 00 00` →
`crc32` of the 49 bytes = `0xdc9289b2` = stored value (verified), `EncryptionUse = 0`,
`KDFIterations = 220000`, everything else zero ⇒ **not password protected**, so plain extraction
is possible once the header parses. (This also explains the lead's observation at 917395/917417.)

---

## 3. Block format for revision 2

`stream::block_reader` in rev 1 reads `crc32(4) | stored_size u32 | compressed u8` with the CRC
over the 5 following bytes. Rev 2 widens the size to 64 bit (`TCompressedBlockWriter`):

```
crc32 over the next 9 bytes (u32) | stored_size (u64, includes 4-byte per-chunk CRCs) | compressed (u8)
then 4096-byte chunks, each prefixed by its own crc32, then LZMA1 (props 5d 00 00 20 00, 2 MiB dict)
```

Verified at 0x0dffc8 (`crc32(9 bytes) = 0x852c7bf0`, size 109,917, 26 chunks) and at 0x0fad8b
(291 chunks, size 1,191,650). `stored` blocks keep the same chunking.

Two consequences for innoextract: `block_reader::get()` needs the widened header, and the reader
must be told about it. Because the loader revision is *not* a function of the data version
(this very set contains **6.3.0 with revision 1** and 6.7.0 with revision 2), the flag is carried
on `setup::version::loader_rev2` and set from `loader::offsets::loader_revision`, not derived from
the version string.

---

## 4. Hypotheses that were falsified

| hypothesis | verdict |
|---|---|
| rev 2 is "just" rev 1 with every u32 widened in place | **false** — the field *order/meaning* changed: a new `TotalSize` was inserted after the revision, so `exe_offset` moves from +20 to +24 |
| `header_offset` = 917,843 or 893,952 (u64 guesses) | **false** — 0x0dff53 (917,331) is `Offset0`, 0x0da400 (893,952) is `Offset1`; both lead to different structures |
| the value at 917,417 (`0x35b60` = 220,000) is `stored_size` | **false** — it is `KDFIterations` inside the 53-byte encryption header; `stored_size` (109,917) lives in the block header at 917,448 (0x0dffc8) |
| the header payload starts at 917,463 (`5d 00 00 20 00`) | **true but not the block start** — that is the first chunk's payload; the block header is 13 bytes + 4-byte chunk CRC earlier, at 0x0dffc8 |
| the block header CRC is still over 5 bytes | **false** — it is over 9 bytes (u64 size + flag) |
| the appended signature is part of `TotalSize` | **false** — `TotalSize` excludes it (delta = 11,854 bytes here) |
| rev 2 correlates with the data version | **false** — `AI Engine_1.0.2607.2901.exe` is *revision 1* with data version 6.3.0; the 8 others are *revision 2* with 6.7.0. Revision 2 starts with Inno Setup **6.5.0** (`SetupLdrOffsetTableVersion`: 6.4.0 → 1, 6.5.0/6.6.0/6.7.0/7.1.1 → 2) |
| the block CRC in the header is over the compressed payload | **false** — it is over `size+flag` only |

---

## 5. Patch

Backups of every touched file are in `/tmp/orig_*.cpp|hpp`. `cd build && make -j2` succeeds and
produces `build/innoextract` (13,169,440 bytes). 385 diff lines total.

Files and what changed:

1. `src/loader/offsets.hpp` — new member `loader_revision` (doc: rev 1 = 5.1.5…6.4.0, rev 2 =
   6.5.0+), private `load_offsets_at_rev2()`.
2. `src/loader/offsets.cpp`
   * `loader_revision` initialised to 1 in `load()`; set from the table revision.
   * `revision >= 2` → `load_offsets_at_rev2(is, checksum)`: reads the 64-bit fields *through the
     CRC accumulator* so the existing table checksum logic still applies, warns on mismatch,
     refuses (cleanly) if any offset exceeds 32 bit, then maps
     `OffsetEXE/Offset0/Offset1/UncompressedSizeEXE/CRCEXE` onto
     `exe_offset/header_offset/data_offset/exe_uncompressed_size/exe_checksum` and derives
     `exe_compressed_size = TotalSize − OffsetEXE`.
3. `src/stream/block.cpp` — rev-2 branch: `crc32(4) | u64 stored_size | u8 compressed`, CRC over
   the 9 bytes, size clamped to 32 bit with `block_error("block too large")`.
4. `src/setup/version.hpp` — `bool loader_rev2` (doc: not part of the data version).
5. `src/setup/info.hpp/.cpp` — `info::load(..., bool loader_rev2)`: after `version.load(is)`
   skip the 53-byte encryption header, verify its CRC, warn if the KDF fields are non-zero
   (password-protected installer) and set `version.loader_rev2`.
6. `src/cli/extract.cpp`, `src/cli/debug.cpp` — pass `offsets.loader_revision >= 2`.
7. `src/setup/version.cpp` — added known data versions `6.5.0`, `6.6.0`, `6.7.0` (Unicode).
8. `src/setup/header.hpp/.cpp`, `info.cpp`, `language.cpp`, `component.cpp`, `task.cpp`,
   `file.cpp`, `data.cpp` — ported the 6.5.0/6.6.0/6.7.0 records from the Inno Setup sources (§6).

Representative hunk (`offsets.cpp`):

```c++
+		loader_revision = revision;
+		if(revision >= 2) {
+			return load_offsets_at_rev2(is, checksum);
+		} else if(revision != 1) {
 			log_warning << "Unexpected setup loader revision: " << revision;
 		}
...
+	boost::uint64_t total_size            = checksum.load<boost::uint64_t>(is);
+	boost::uint64_t exe_offset_64         = checksum.load<boost::uint64_t>(is);
+	boost::uint32_t exe_uncompressed_size_32 = checksum.load<boost::uint32_t>(is);
+	boost::uint32_t exe_checksum_value    = checksum.load<boost::uint32_t>(is);
+	boost::uint64_t header_offset_64      = checksum.load<boost::uint64_t>(is);
+	boost::uint64_t data_offset_64        = checksum.load<boost::uint64_t>(is);
+	(void)checksum.load<boost::uint32_t>(is); // padding
```

(`block.cpp`):

```c++
+	if(version.loader_rev2) {
+		boost::uint64_t stored_size64 = actual_checksum.load<boost::uint64_t>(base);
+		boost::uint8_t compressed = actual_checksum.load<boost::uint8_t>(base);
+		...
+		compression = compressed ? LZMA1 : Stored;
+	} else if(version >= INNO_VERSION(4, 0, 9)) { ... }
```

No checksum verification was disabled.

---

## 6. What innoextract 1.10-dev does **not** know: data version 6.7.0

Authoritative source: `jrsoftware/issrc`, tags `is-6_5_0`, `is-6_6_0`, `is-6_7_0`
(`Projects/Src/Shared.Struct.pas`, `Compiler.SetupCompiler.pas`). Changes after 6.4.0.1:

| version | change |
|---|---|
| 6.5.0 | `SetupHeaderStrings` 32 → 34 (`CloseApplicationsFilterExcludes`, `SevenZipLibraryName`); `NumISSigKeyEntries` counter; all encryption fields moved out of the header into the 53-byte encryption header; `TSetupFileEntry` strings 10 → 15 + 1 AnsiString + `Verification{ISSigAllowedKeys, SHA256, type}`; location-entry flag set 9 → 5 bits, `Sign` field removed; loader table revision 2 |
| 6.6.0 | language entry strings 6 → 4, `LanguageID` Cardinal → Word, `TitleFontSize`/`CopyrightFontSize` → `DialogFontBaseScaleHeight/Width`; location `StartOffset` Longint → Int64; header gains `WizardDarkStyle` + `WizardImageBackColor`/`WizardSmallImageBackColor` + their `DynamicDark` variants; 4 wizard image sets |
| 6.7.0 | `SetupHeaderStrings` 34 → 39 (`UsePreviousAppDir/Group/SetupType/Tasks/UserInfo` became strings); header gains `WizardBackColor`, `WizardBackColorDynamicDark`, `WizardImageOpacity`, `WizardBackImageOpacity`, `WizardLightControlStyling`; component/task `Level` Integer → Byte; file option set 35 flags + padding to bit 56 (= 8 bytes); 6 wizard image sets with `-1` dedup marker |

All of the above is implemented in the patch. With it, the 6.7.0 header parses cleanly through the
39 strings, the 4 AnsiStrings (incl. the 3,762-byte `IFPS` compiled script), the 17 counters — which
come out self-consistent for `User Scenario` (`files=2`, `locations=1`, `messages=279`, …) — and then
fails inside the remaining fixed struct.

---

## 7. Remaining open item (precise)

`Tail` = the fixed part of `TSetupHeader` after the 17 counters. Computed from the 6.7.0 record:
`10 (TSetupVersionData ×2) + 8 (WizardSizePercentX/Y) + 1 (WizardDarkStyle) + 1 (AlphaFormat)
+ 12 (3 colours) + 12 (3 dark colours) + 2 (opacities) + 1 (LightControlStyling) + 8
(ExtraDiskSpaceRequired) + 4 (SlicesPerDisk) + 9 (7 enums + 1 set) + 8 (UninstallDisplaySize)
+ 8 (Options) = 84 bytes`.

Observed (three variants actually built and run):

* 84 bytes (all sub-fields as declared) → `Unexpected trailing byte in UTF-16 string` (lands early);
* 90 bytes (both opacities read as u32) → `Unexpected Uninstall Log Mode value: 3` (valid 0…2);
* 87 bytes (opacities u8, `WizardLightControlStyling` u32) → *no* enum warnings at all, and the
  parser then runs off the end of block 1 (`basic_ios::clear`) — i.e. the fixed struct is right up
  to `Uninstall Display Size`/`Options`, but the byte count handed to the following entry list is
  still a few bytes off (the `Options` set width — 8 bytes assumed — and the language-entry width
  are the last two unknowns, and they compensate each other).

The current tree is left in the 87-byte state (it produces no bogus enum values).

Fastest next step (not done, out of time): take `Gaming Gear_2.0.0.122.exe` (484 file entries) and
brute-force the tail length 80…100 with the language entry as the discriminator — the language
entry must be `4 × (len-prefixed UTF-16)` + `4 × (len-prefixed Ansi)` + `u16` + `3 × u32` + `u32`
+ `bool`, and the following `NumLanguageEntries` entries must consume exactly the bytes up to
`block1` end (`header_offset + 64 + 53 + 13 + stored_size1`). That single constraint should
determine the layout uniquely.

---

## 8. Extraction status

Command: `build/innoextract -e -d /root/OpenCenter/work/pre2/<name> -s <installer>`

| installer | data version / loader rev | result |
|---|---|---|
| AI Engine_1.0.2607.2901.exe | 6.3.0 / rev 1 | **OK — 2 files** |
| Case_1.0.0.70.exe | 6.7.0 / rev 2 | fails: header struct tail (§7) |
| Coreliquid_4.2026.1112.01.exe | 6.7.0 / rev 2 | fails: same |
| Engine Lib_3.0.0.76.exe | 6.7.0 / rev 2 | fails: same |
| Engine_3.2026.1117.01.exe | 6.7.0 / rev 2 | fails: same (`Uninstall Log Mode 4`) |
| Gaming Gear_2.0.0.122.exe | 6.7.0 / rev 2 | fails: same |
| My Device_2.0.0.38.exe | 6.7.0 / rev 2 | fails: same |
| Support_3.2026.1104.01.exe | 6.7.0 / rev 2 | fails: same |
| User Scenario_3.2026.1112.01.exe | 6.7.0 / rev 2 | fails: same |

`AI_Engine_1.0.2607.2901/`:

```
app/API_NB_AI Engine.dll         (27 KiB)
pf/MSI/MSI Center/MSI_AI_Engine.exe (33 KiB)
```

Regression check: the rev-1 installers in the same folder (5.4.2, 6.3.0) still list and extract
after the patch; rev-2 listing no longer emits `Unexpected setup loader revision: 2` or
`Setup loader checksum mismatch!` — that part of the bug is gone.

### File inventory obtained statically without the header parser

`block2` (the location-entry block, reached at `Offset0 + 64 + 53 + 13 + stored_size1`) is fully
decodable and gives the exact file counts in §2.2 (User Scenario 1, My Device 3, Case 8,
Support 11, Coreliquid 13, Engine 14, Engine Lib 45, Gaming Gear 484).

Strings recovered from the decompressed `block1` of `User Scenario_3.2026.1112.01.exe` (673,663
bytes, string table at the front, offsets are into that buffer):

```
0x0000  "User Scenario"                                      AppName
0x0004  "User Scenario"                                      AppVerName
0x0054  "{{A94BE873-5B47-4DA6-B22E-AF5F215A2BF3}}"            AppId
0x00b2  "Copyright © 2020 Micro-Star INT'L CO., LTD."
0x0112  "3.2026.1112.01"                                     AppVersion
0x0134  "{pf}\MSI\MSI Center\User Scenario"                  DefaultDirName
0x01b2  "yes" / "no" booleans (AppMutex yes, Uninstallable yes, ChangesEnvironment no, ...)
0x01c0  "*.exe,*.dll,*.chm"                                  CloseApplicationsFilter
0x02ca  five "yes"                                          UsePreviousAppDir/Group/SetupType/Tasks/UserInfo (6.7.0)
0x0308  len 3762 -> 0x030c "IFPS"                            CompiledCodeText (Pascal Script bytecode)
0x12b8  "Inno Setup Messages (6.5.0) (u)"                    embedded message table (all languages)
~0x15xx "{app}\API_User Scenario.dll"                        the single file payload entry
~0x15xx "Software\MSI\MSI Center\Component\\User Scenario"   registry entries (4)
~0x15xx "ByCoolingWizard", "ByModule", "not ByCoolingWizard" [Code] section literals
```

There are **no** JSON/INI/XML/DAT fan-curve, EC-offset or Whisper-mode configuration files inside
`User Scenario` — it ships exactly one DLL (`API_User Scenario.dll`) plus registry writes; the
installer itself is the MSI Center "User Scenario" plug-in. `Engine Lib_3.0.0.76.exe` contains 45
files, but that header cannot be parsed yet (§7), so its file list is not reported rather than
guessed.

---

## 9. Artefacts

* Patched tree: `/root/OpenCenter/work/packages/innoextract-master` (builds; `build/innoextract`).
* Original file copies for diffing: `/tmp/orig_{offsets,block,version,info,extract,debug}*`.
* Extracted: `/root/OpenCenter/work/pre2/AI_Engine_1.0.2607.2901/`.
* Decompressed rev-2 header samples used for the analysis:
  `/tmp/us_hdr.bin` (User Scenario block1, 673,663 bytes), `/tmp/ai_hdr.bin` (AI Engine block1, rev 1).
