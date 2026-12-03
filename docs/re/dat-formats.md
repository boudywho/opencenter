# Vendor data files — container formats (static)

| file | size | format | evidence |
|---|---|---|---|
| `app/Data/DefineBaseV1.dat` | 25.4 KiB | **plain JSON** (`{"Desc":"MSI Center","UpdateDate":"202608101048",…}`) | first bytes are `{` |
| `app/Data/PackageDataV2.dat` | 247 KiB (253,171 B) | **`!!MSI!!` + base64 armored ciphertext** | first 7 bytes `21 21 4D 53 49 21 21` (`!!MSI!!`), remainder is base64 alphabet (`/1AMTGl7DpdH+WB0dus/TUNKMUcuZGgtFdqY9QXVc6tkl4F+FPjPi…`) |
| `sd/ProgramData/MSI/MSI Center/Utility/PackageData.dat` | 247 KiB (253,171 B) | same container as above | byte-identical in the extracted SDK |
| `app/Data/CreatorDataV2.dat` | 18.1 KiB | unknown (not decoded) | — |
| `app/Data/GameDataV4.dat` | 21.6 KiB | unknown (not decoded) | — |
| `app/Data/AI Definition.dat` | 6.9 KiB | unknown (not decoded) | — |
| `Fan.txt` | 13,116 B | plain text `"<model>:<fan count>"` | parsed and unit-tested |
| `WhisperModeList.txt` | — | plain text, comma separated model codes | parsed and unit-tested |
| `USB_LED.txt` | — | plain text, one model per line | — |

`CS_CommonAPI/C_File.cs:GetFileContent` recognizes `!!MSI!!`;
`C_Encrypt.cs` decodes the base64 payload as AES-256-CBC with PKCS#7 padding.
The shipped format constant is the uppercase hex representation of `232345599`
(`DD94FFF`), from `CS_CommonAPI/DataCenter.cs`. The key and IV are the SHA-256
and MD5 digests of the UTF-8 bytes of that string, respectively. This is a fixed
file-format constant; the container does not authenticate its contents.

For the extracted `PackageDataV2.dat` (SHA-256
`c0c0605a2234052f10a20a04e4947d2b8475dba3d7552390cdd7b8210e682c3c`),
the decoded, unpadded JSON is 189,869 bytes (SHA-256
`9f30db27868aa184e6b2b26a6d1dfe038b2ec2ab2be99e887861bb5c7ca56470`).
`UpdateDate` is `202611171540`, `DefinePackage` has 21 entries, and
`UpdateDat` has 22 entries.

The manifest describes optional components and their installer dependencies.
`EX_Support.ParseIsSupport` evaluates `SupportContent`; notebook allow entries
prefix-match the marketing name and some components further require a family or
device match. `User Scenario` and `General Settings` have no `Support` object in
this sample. Their **individual** controls use separate firmware probes and
policy. The notebook download (`PackageDataV2_NB.dat`) is a separate artifact;
the local SDK sample does not establish that the current download is identical.

Inspect a local copy with Python 3 and OpenSSL:

```sh
python3 scripts/inspect-msi-package-data.py /path/to/PackageDataV2.dat
python3 scripts/inspect-msi-package-data.py /path/to/PackageDataV2.dat --json
```
