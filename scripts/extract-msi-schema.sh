#!/usr/bin/env bash
# Extract the audited schema from an official MSI Center 2.0.76.0 ZIP without running it.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  printf 'Usage: bash %s <MSI-Center.zip> <new-output-directory>\n' "$0" >&2
  exit 2
fi

archive=$(realpath -- "$1")
output=$2
extractor=${INNOEXTRACT:-innoextract}
bundle='app/c3a7e23d006c4d19aa841957670112a1.appxbundle'
appx='MSI%20Center_2.0.76.0_x64.appx'
sdk='DCv2/Package/MSI%20Center%20SDK.exe'
foundation='tmp/PrePackage/MSI NBFoundation Service_2.0.2611.1101.exe'
schema='syswow64/msiapcfg.dll'
digest='a16f8a5875f3dc19678885d13cea76fd645df9d7a882b9f09048891f2ed91483'

if [ -e "$output" ] || [ -L "$output" ]; then
  printf 'Output directory must not already exist: %s\n' "$output" >&2
  exit 1
fi
stage=$(mktemp -d "${TMPDIR:-/tmp}/opencenter-schema.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT

extract_member() {
  # Read the named member only, preserving the literal percent signs in AppX names.
  python3 - "$1" "$2" "$3" <<'PY'
import shutil
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1]) as archive, archive.open(sys.argv[2]) as source:
    with open(sys.argv[3], 'xb') as destination:
        shutil.copyfileobj(source, destination)
PY
}

extract_member "$archive" 'MSI Center_2.0.76.0.exe' "$stage/center.exe"
"$extractor" --extract --include "$bundle" --output-dir "$stage" "$stage/center.exe"
extract_member "$stage/$bundle" "$appx" "$stage/center.appx"
extract_member "$stage/center.appx" "$sdk" "$stage/sdk.exe"
"$extractor" --extract --include "$foundation" --output-dir "$stage" "$stage/sdk.exe"
"$extractor" --extract --include "$schema" --output-dir "$stage" "$stage/$foundation"
printf '%s  %s\n' "$digest" "$stage/$schema" | sha256sum --check -

mkdir -- "$output"
cp -- "$stage/$schema" "$output/msiapcfg.dll"
printf 'Verified schema: %s/msiapcfg.dll\n' "$output"
