#!/usr/bin/env python3
"""Offline inventory of MSI Center PackageDataV2.dat (container or plain JSON).

Vendor format: 232345599.ToString("X") == "DD94FFF"; key=SHA256(UTF8(seed)),
iv=MD5(UTF8(seed)); AES-256-CBC/PKCS7; "!!MSI!!"+base64. Public constant, not a
credential/auth tag. Plain JSON accepted (C_File.GetFileContent skips decrypt
without the marker). Decryption uses system openssl; stdlib has no AES.

  inspect-msi-package-data.py FILE [--json [--rules platform,combo_set]]
  inspect-msi-package-data.py --self-test

Emits inventory, exact hashes/counts, selected scalar support metadata, and
dependency metadata; no URLs, command lines, installer paths, raw support
arrays, network, registry, or installer access.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

MAGIC, SEED = b"!!MSI!!", "DD94FFF"
MAX_INPUT_BYTES = 16 * 1024 * 1024
SCALARS = {
    "platform": "Platform",
    "end_os_version": "EndOSVersion",
    "only_intel": "OnlyIntel",
    "deny_nb": "DenyNB",
    "combo_set": "ComboSet",
}
ARRAYS = (
    "Allow",
    "Deny",
    "AllowMIA",
    "DenyMIA",
    "DeviceType",
    "DeviceID",
    "DenyDeviceType",
    "DenyDeviceID",
    "AllowLangID",
    "DenyLangID",
    "Allow_NBFamily",
    "Deny_NBFamily",
)


class Error(Exception):
    pass


def key_iv():
    raw = SEED.encode()
    return hashlib.sha256(raw).hexdigest(), hashlib.md5(
        raw, usedforsecurity=False
    ).hexdigest()


def decrypt(data):
    armor = b"".join(data[len(MAGIC) :].split())
    if not armor:
        raise Error("container has no base64 payload")
    try:
        ciphertext = base64.b64decode(armor, validate=True)
    except (binascii.Error, ValueError) as exc:
        raise Error(f"container base64 payload is malformed: {exc}") from exc
    if not ciphertext or len(ciphertext) % 16:
        raise Error(
            "container payload is empty or not a multiple of the AES block size"
        )
    key, iv = key_iv()
    try:
        proc = subprocess.run(
            ["openssl", "enc", "-d", "-aes-256-cbc", "-K", key, "-iv", iv],
            input=ciphertext,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
    except FileNotFoundError as exc:
        raise Error("openssl executable not found") from exc
    if proc.returncode:
        raise Error(f"openssl could not decrypt the container (exit {proc.returncode})")
    return proc.stdout


def policy(package, selected):
    if "Support" not in package:
        return {"kind": "absent", "allow_all": True}
    support = package["Support"]
    if support is None:
        return {"kind": "null", "allow_all": True}
    if not isinstance(support, dict):
        raise Error(f"{package.get('Component')}: Support must be an object or null")
    chosen = selected or SCALARS
    values = {
        k: support[v]
        for k, v in SCALARS.items()
        if k in chosen and support.get(v) not in (None, "", 0)
    }
    arrays = any(isinstance(support.get(f), list) and support[f] for f in ARRAYS)
    if not support:
        return {"kind": "empty", "allow_all": False}
    return {
        "kind": "rules",
        "allow_all": False,
        **values,
        **({"array_rules": True} if arrays else {}),
    }


def _str(entry, key, label):
    value = entry.get(key)
    if value is not None and not isinstance(value, str):
        raise Error(f"{label}.{key} must be a string")
    return value


def dependency(entry, component, index):
    if not isinstance(entry, dict):
        raise Error(f"{component}: Dependent[{index}] must be an object")
    label, out = f"{component}.Dependent[{index}]", {}
    for source, name in (
        ("File", "file"),
        ("UIVer", "ui_version"),
        ("SDKVer", "sdk_version"),
        ("OnlineVer", "online_version"),
        ("CRC", "crc"),
    ):
        value = _str(entry, source, label)
        if value is not None:
            out[name] = value
    size = entry.get("Size")
    if size is not None and (isinstance(size, bool) or not isinstance(size, int)):
        raise Error(f"{label}.Size must be an integer")
    if size is not None:
        out["size"] = size
    return out


def component(package, index, selected):
    if not isinstance(package, dict):
        raise Error(f"DefinePackage[{index}] must be an object")
    name = package.get("Component")
    if not isinstance(name, str) or not name.strip():
        raise Error(f"DefinePackage[{index}].Component must be a non-empty string")
    deps = package.get("Dependent")
    deps = [] if deps is None else deps
    if not isinstance(deps, list):
        raise Error(f"{name}: Dependent must be an array")
    return {
        "component": name,
        "policy": policy(package, selected),
        "dependencies": [dependency(x, name, i) for i, x in enumerate(deps)],
    }


def data_file(entry, index):
    if not isinstance(entry, dict):
        raise Error(f"UpdateDat[{index}] must be an object")
    value = entry.get("DataType")
    if value is not None and (isinstance(value, bool) or not isinstance(value, int)):
        raise Error(f"UpdateDat[{index}].DataType must be an integer")
    return {
        "file": _str(entry, "File", f"UpdateDat[{index}]"),
        "crc": _str(entry, "CRC", f"UpdateDat[{index}]"),
        "data_type": value,
    }


def inspect(path, selected=()):
    source = Path(path)
    try:
        if not source.is_file():
            raise Error(f"not a regular file: {source}")
        with source.open("rb") as stream:
            data = stream.read(MAX_INPUT_BYTES + 1)
    except OSError as exc:
        raise Error(f"cannot read {source}: {exc}") from exc
    if not data:
        raise Error(f"file is empty: {source}")
    if len(data) > MAX_INPUT_BYTES:
        raise Error(f"file exceeds {MAX_INPUT_BYTES} bytes: {source}")
    plaintext, fmt = (
        (decrypt(data), "msi-container")
        if data.startswith(MAGIC)
        else (data, "plain-json")
    )
    try:
        doc = json.loads(plaintext.decode("utf-8-sig"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise Error(f"decoded data is not valid JSON/UTF-8: {exc}") from exc
    if not isinstance(doc, dict):
        raise Error("top-level JSON must be an object")
    for key in ("Desc", "UpdateDate"):
        _str(doc, key, "root")
    packages, files = doc.get("DefinePackage"), doc.get("UpdateDat")
    packages, files = ([] if x is None else x for x in (packages, files))
    zips = doc.get("DependZip")
    if not isinstance(packages, list) or not isinstance(files, list):
        raise Error("root.DefinePackage and root.UpdateDat must be arrays")
    if zips is not None and not isinstance(zips, list):
        raise Error("root.DependZip must be an array or null")
    report = {
        "source": {
            "path": str(source),
            "size": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
        },
        "format": fmt,
        "metadata": {
            "desc": doc.get("Desc"),
            "update_date": doc.get("UpdateDate"),
            "packages": len(packages),
            "data_files": len(files),
            "depend_zips": len(zips or []),
        },
        "components": [component(x, i, selected) for i, x in enumerate(packages)],
        "data_files": [data_file(x, i) for i, x in enumerate(files)],
    }
    if fmt == "msi-container":
        report["plaintext"] = {
            "size": len(plaintext),
            "sha256": hashlib.sha256(plaintext).hexdigest(),
        }
    return report


def render(report):
    s, m = report["source"], report["metadata"]
    out = [
        f"source: {s['path']}  format: {report['format']}  size: {s['size']}  sha256: {s['sha256']}"
    ]
    if "plaintext" in report:
        pt = report["plaintext"]
        out.append(f"plaintext: {pt['size']}  sha256: {pt['sha256']}")
    out.append(
        f"update date: {m.get('update_date') or '-'}  packages: {m['packages']}  data files: {m['data_files']}"
    )
    for item in report["components"]:
        pol = item["policy"]
        if pol["kind"] == "rules":
            desc = (
                " ".join(f"{k}={v}" for k, v in pol.items() if k in SCALARS) or "rules"
            )
            desc += " array-rules" if pol.get("array_rules") else ""
        else:
            desc = {
                "absent": "absent (vendor: allow-all)",
                "null": "null (vendor: allow-all)",
                "empty": "empty support object",
            }[pol["kind"]]
        deps = ", ".join(d.get("file", "?") for d in item["dependencies"]) or "none"
        out.append(f"  {item['component']}: {desc} | deps: {deps}")
    out += [
        f"  data file: {f.get('file') or '?'} crc={f.get('crc') or '-'} type={f.get('data_type')}"
        for f in report["data_files"]
    ]
    return "\n".join(out)


def parse_rules(value):
    if value is None:
        return ()
    names = tuple(dict.fromkeys(name.strip() for name in value.split(",")))
    if not any(names) or any(not name or name not in SCALARS for name in names):
        raise Error(f"--rules accepts only: {', '.join(SCALARS)}")
    return names


def self_test():
    doc = {
        "Desc": "synthetic",
        "UpdateDate": "202601010000",
        "UpdateDat": [{"File": "data.dat", "CRC": "aa" * 32, "DataType": 1}],
        "DefinePackage": [
            {
                "Component": "A",
                "Support": {"Platform": "1", "Deny": ["bad"]},
                "Dependent": [{"File": "a.exe", "UIVer": "1.0", "Size": 3}],
                "WebPath": "https://bad.invalid",
            },
            {"Component": "B"},
            {"Component": "C", "Support": None},
            {"Component": "D", "Support": {}},
        ],
    }
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "PackageDataV2.dat"
        path.write_text(json.dumps(doc), encoding="utf-8-sig")
        report = inspect(path, ("platform",))
        assert report["format"] == "plain-json" and report["metadata"]["packages"] == 4
        assert [x["policy"]["kind"] for x in report["components"]] == [
            "rules",
            "absent",
            "null",
            "empty",
        ]
        assert report["components"][0]["policy"]["platform"] == "1"
        assert policy(doc["DefinePackage"][0], ("combo_set",))["kind"] == "rules"
        assert "bad.invalid" not in json.dumps(report) and "https" not in json.dumps(
            report
        )
        for data, message in (
            (b"", "empty"),
            (b"{", "not valid JSON"),
            (MAGIC + b"%%%", "base64"),
            (b'{"DefinePackage": {}}', "must be arrays"),
        ):
            path.write_bytes(data)
            try:
                inspect(path)
            except Error as exc:
                assert message in str(exc), (message, str(exc))
            else:
                raise AssertionError(f"accepted {data!r}")
    print("self-test: OK (plain JSON, absent/null/empty, invalid files)")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Offline summary of MSI Center PackageDataV2.dat."
    )
    parser.add_argument(
        "file", nargs="?", help="PackageDataV2.dat (container or plain JSON)"
    )
    parser.add_argument("--json", action="store_true", help="structured output")
    parser.add_argument(
        "--rules", metavar="FIELDS", help="scalar policy fields (requires --json)"
    )
    parser.add_argument("--self-test", action="store_true", help="run synthetic tests")
    args = parser.parse_args(argv)
    if args.self_test:
        if args.file or args.json or args.rules:
            parser.error("--self-test cannot be combined with other arguments")
        return self_test()
    if not args.file:
        parser.error("the file argument is required unless --self-test is used")
    if args.rules is not None and not args.json:
        parser.error("--rules requires --json")
    try:
        report = inspect(args.file, parse_rules(args.rules))
    except Error as exc:
        print(f"inspect-msi-package-data: error: {exc}", file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2) if args.json else render(report))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
