# Vendor data files — container formats (static)

| file | size | format | evidence |
|---|---|---|---|
| `app/Data/DefineBaseV1.dat` | 25.4 KiB | **plain JSON** (`{"Desc":"MSI Center","UpdateDate":"202608101048",…}`) | first bytes are `{` |
| `app/Data/PackageDataV2.dat` | 247 KiB (253,171 B) | **`!!MSI!!` + base64 armored ciphertext** | first 7 bytes `21 21 4D 53 49 21 21` (`!!MSI!!`), remainder is base64 alphabet (`/1AMTGl7DpdH+WB0dus/TUNKMUcuZGgtFdqY9QXVc6tkl4F+FPjPi…`) |
| `app/Data/PackageData.dat` (`sd/ProgramData/...`) | 289 KiB | same container as above | identical prefix |
| `app/Data/CreatorDataV2.dat` | 18.1 KiB | unknown (not decoded) | — |
| `app/Data/GameDataV4.dat` | 21.6 KiB | unknown (not decoded) | — |
| `app/Data/AI Definition.dat` | 6.9 KiB | unknown (not decoded) | — |
| `Fan.txt` | 13,116 B | plain text `"<model>:<fan count>"` | parsed and unit-tested |
| `WhisperModeList.txt` | — | plain text, comma separated model codes | parsed and unit-tested |
| `USB_LED.txt` | — | plain text, one model per line | — |

The `!!MSI!!` container is not decoded: the key/nonce derivation lives in the
consumer (`Define_UpdateDat` / `C_Encrypt` in `CS_CommonAPI`), and nothing in the
in-scope hardware features depends on it — capability gating is driven by the
ACPI handshake plus `Fan.txt`, so the rewrite does not need this file.
