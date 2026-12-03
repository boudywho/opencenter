#!/usr/bin/env python3
"""Validate the application manifest, in the source tree and inside the built exe.

Run on Linux, no Windows needed. Catches the failure mode that produced
"the application has failed to start because its side-by-side configuration is
incorrect" (ERROR_SXS_CANT_GEN_ACTCTX, 14001): a manifest Windows refuses to turn
into an activation context.

Checks
  1. the file is well-formed XML;
  2. exactly one top-level <assembly>, with manifestVersion="1.0";
  3. exactly one <assemblyIdentity>, and its processorArchitecture names a real
     architecture — never "*" (that is only legal on a *dependency*);
  4. its version matches Cargo.toml (x.y.z -> x.y.z.0);
  5. there is a <trustInfo>/requestedExecutionLevel and, for the window binary,
     it is requireAdministrator;
  6. no <dependentAssembly> with an unresolvable identity (we ship none at all);
  7. the built exe embeds the manifest exactly once, byte-identical to the file.

Usage:
  scripts/check-manifest.py [--exe dist/opencenter.exe] [--expect-cli]
"""

from __future__ import annotations

import argparse
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

NS_ASM = "urn:schemas-microsoft-com:asm.v1"
NS_ASM3 = "urn:schemas-microsoft-com:asm.v3"
VALID_ARCH = {"amd64", "x86", "arm64", "arm"}

problems: list[str] = []


def bad(msg: str) -> None:
    problems.append(msg)


def cargo_version(repo: Path) -> str:
    text = (repo / "Cargo.toml").read_text(encoding="utf-8")
    workspace = re.search(r'^\[workspace\.package\](.*?)(?=^\[)', text, re.S | re.M)
    block = workspace.group(1) if workspace else text
    m = re.search(r'^version\s*=\s*"([^"]+)"', block, re.M)
    if not m:
        raise SystemExit("check-manifest: cannot find version in Cargo.toml")
    return m.group(1)


def check_manifest_text(xml_text: str, expect: str, require_admin: bool) -> None:
    try:
        root = ET.fromstring(xml_text)
    except ET.ParseError as e:
        bad(f"manifest is not well-formed XML: {e}")
        return

    if root.tag != f"{{{NS_ASM}}}assembly":
        bad(f"root element is {root.tag}, expected {NS_ASM} assembly")
        return
    if root.get("manifestVersion") != "1.0":
        bad(f"manifestVersion is {root.get('manifestVersion')!r}, expected '1.0'")

    identities = root.findall(f"{{{NS_ASM}}}assemblyIdentity")
    if len(identities) != 1:
        bad(f"expected exactly one assemblyIdentity, found {len(identities)}")
    for ident in identities:
        arch = ident.get("processorArchitecture")
        if arch == "*":
            bad(
                "assemblyIdentity processorArchitecture='*' — illegal on an application "
                "identity and the direct cause of ERROR_SXS_CANT_GEN_ACTCTX (14001)"
            )
        elif arch not in VALID_ARCH:
            bad(f"assemblyIdentity processorArchitecture={arch!r} is not a real architecture")
        if ident.get("type") != "win32":
            bad(f"assemblyIdentity type is {ident.get('type')!r}, expected 'win32'")
        version = ident.get("version")
        if version != expect:
            bad(f"assemblyIdentity version is {version!r}, Cargo.toml says {expect}")

    level = root.find(f".//{{{NS_ASM3}}}requestedExecutionLevel")
    if level is None:
        if require_admin:
            bad("no requestedExecutionLevel — the window would start unelevated")
    else:
        got = level.get("level")
        want = "requireAdministrator" if require_admin else "asInvoker"
        if got != want:
            bad(f"requestedExecutionLevel is {got!r}, expected {want!r}")

    deps = root.findall(f".//{{{NS_ASM}}}dependentAssembly")
    for dep in deps:
        ident = dep.find(f"{{{NS_ASM}}}assemblyIdentity")
        name = ident.get("name") if ident is not None else "?"
        bad(f"unexpected <dependency> on {name!r}: nothing here needs an SxS assembly")


def main() -> int:
    repo = Path(__file__).resolve().parent.parent
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", action="append", default=[], help="built binary that must embed it")
    ap.add_argument(
        "--exe-optional",
        action="append",
        default=[],
        help="built binary that may (and should not) embed it, e.g. the console front end",
    )
    ap.add_argument("--expect-cli", action="store_true", help="allow asInvoker (console build)")
    args = ap.parse_args()

    version = cargo_version(repo)
    expect = version if version.count(".") == 3 else f"{version}.0"

    manifest_path = repo / "crates/opencenter/opencenter.manifest"
    text = manifest_path.read_text(encoding="utf-8")
    check_manifest_text(text, expect, require_admin=not args.expect_cli)
    print(f"source manifest : {manifest_path.relative_to(repo)} (version {expect}) — checked")

    for exe in args.exe:
        path = Path(exe)
        blob = path.read_bytes()
        hits = [m.start() for m in re.finditer(rb"<\?xml[^>]*\?>", blob)]
        if not hits:
            bad(f"{path}: no manifest found in the binary")
            continue
        if len(hits) > 1:
            bad(f"{path}: {len(hits)} manifest prologs embedded — RT_MANIFEST must appear once")
        start = hits[0]
        end = blob.find(b"</assembly>", start)
        if end < 0:
            bad(f"{path}: truncated manifest (no </assembly>)")
            continue
        embedded = blob[start : end + len(b"</assembly>")].decode("utf-8", "replace")
        if embedded.strip() != text.strip():
            bad(f"{path}: embedded manifest differs from opencenter.manifest")
        check_manifest_text(embedded, expect, require_admin=not args.expect_cli)
        print(f"embedded manifest: {path.name} — checked ({len(hits)} occurrence)")

    for exe in args.exe_optional:
        path = Path(exe)
        blob = path.read_bytes()
        if b"<?xml" in blob and b"</assembly>" in blob:
            bad(f"{path.name}: embeds a manifest — the console binary must stay asInvoker")
        print(f"embedded manifest: {path.name} — correctly absent")

    if problems:
        print("\nMANIFEST CHECK FAILED", file=sys.stderr)
        for p in problems:
            print(f"  - {p}", file=sys.stderr)
        return 1

    print("manifest check: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
