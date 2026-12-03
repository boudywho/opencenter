#!/usr/bin/env bash
#
# Build the OpenCenter Windows installer in dist/.
#
#   scripts/build-installer.sh
#
# Requirements on the build host:
#   * rustup toolchain with the x86_64-pc-windows-gnu target
#   * x86_64-w64-mingw32-gcc (wired up by .cargo/config.toml)
#   * x86_64-w64-mingw32-objdump and Python 3 (payload validation)
#   * makensis (NSIS 3.x)
#
# The script only writes to target/ and dist/. It touches nothing outside the
# repository.
#
# Optional environment:
#   NSIS_VERBOSITY   makensis verbosity flag (default: -V2, as documented;
#                    use -V3 to see the "Total size:" / "Output:" report).

set -euo pipefail

readonly VERSION="1.2.3"
readonly TARGET="x86_64-pc-windows-gnu"
readonly PROFILE="release"
readonly APP_NAME="opencenter"
readonly SETUP_NAME="OpenCenter-${VERSION}-setup.exe"

# --- resolve the repo root from this script's location -----------------------
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
cd "${REPO_ROOT}"

# Cargo is usually installed per-user on build hosts.
export PATH="${HOME}/.cargo/bin:${PATH}"

readonly DIST_DIR="${REPO_ROOT}/dist"
readonly SRC_EXE="${REPO_ROOT}/target/${TARGET}/${PROFILE}/${APP_NAME}.exe"
readonly DIST_EXE="${DIST_DIR}/${APP_NAME}.exe"
readonly SRC_CLI="${REPO_ROOT}/target/${TARGET}/${PROFILE}/${APP_NAME}-cli.exe"
readonly DIST_CLI="${DIST_DIR}/${APP_NAME}-cli.exe"
readonly NSI_FILE="${REPO_ROOT}/installer/opencenter.nsi"
readonly SETUP_FILE="${DIST_DIR}/${SETUP_NAME}"

die() { printf 'build-installer: error: %s\n' "$*" >&2; exit 1; }
step() { printf '\n==> %s\n' "$*"; }

# --- sanity checks -----------------------------------------------------------
command -v makensis >/dev/null 2>&1 || die \
  "makensis not found in PATH. Install NSIS 3.x (Debian/Ubuntu: apt-get install nsis)."
command -v cargo >/dev/null 2>&1 || die \
  "cargo not found in PATH. Install Rust (https://rustup.rs) or add \$HOME/.cargo/bin to PATH."
command -v python3 >/dev/null 2>&1 || die "Python 3 is required to validate the manifests."
command -v x86_64-w64-mingw32-objdump >/dev/null 2>&1 || die \
  "x86_64-w64-mingw32-objdump is required to audit Windows runtime imports."
[ -f "${NSI_FILE}" ] || die "installer script missing: ${NSI_FILE}"

# --- payload -----------------------------------------------------------------
step "Building ${APP_NAME} for ${TARGET} (${PROFILE}, features=gui)"
cargo build --locked --release --target "${TARGET}" --features gui \
  --bin "${APP_NAME}" --bin "${APP_NAME}-cli"

[ -f "${SRC_EXE}" ] || die "cargo reported success but ${SRC_EXE} is missing."
[ -f "${SRC_CLI}" ] || die "cargo reported success but ${SRC_CLI} is missing."

# --- compile -----------------------------------------------------------------
# Refuse to package a binary whose manifest Windows would reject at load time
# (ERROR_SXS_CANT_GEN_ACTCTX, 14001 — "side-by-side configuration is incorrect").
step "Validating the manifests and Windows runtime imports"
python3 "${REPO_ROOT}/scripts/check-manifest.py" \
  --exe "${SRC_EXE}" --exe-optional "${SRC_CLI}"
for payload in "${SRC_EXE}" "${SRC_CLI}"; do
  if [ "${payload}" = "${SRC_EXE}" ]; then
    expect_gui=1
  else
    expect_gui=0
  fi
  pe_headers=$(x86_64-w64-mingw32-objdump -p "${payload}")
  if ! awk -v expect_gui="${expect_gui}" '
    /file format pei-x86-64/ { amd64 = 1 }
    /^Subsystem[[:space:]]/ { subsystem_ok = ($2 == (expect_gui ? "00000002" : "00000003")) }
    /Delay Import Directory/ { no_delay_imports = ($3 ~ /^0+$/ && $4 ~ /^0+$/) }
    /   Entry: ID:/ && !/    Entry: ID:/ {
      resource_type = $4
      if (resource_type == "0x000018,") manifest_type = 1
    }
    /     Entry: ID:/ && !/      Entry: ID:/ {
      if (resource_type == "0x000018," && $4 == "0x000001,") manifest_id = 1
      if (resource_type == "0x00000e," && $4 == "0x000065,") app_icon = 1
    }
    /DLL Name:/ {
      imports++
      dll = tolower($3)
      if (dll !~ /^(advapi32|api-ms-win-core-synch-l1-2-0|bcrypt|bcryptprimitives|d3dcompiler_47|dwmapi|gdi32|imm32|kernel32|msvcrt|ntdll|ole32|oleaut32|opengl32|shell32|shlwapi|user32|uxtheme)\.dll$/) {
        print "Unexpected Windows runtime import: " dll > "/dev/stderr"
        unexpected = 1
      }
    }
    END { exit !(amd64 && subsystem_ok && no_delay_imports && imports && !unexpected &&
      (expect_gui ? manifest_id && app_icon : !manifest_type)) }
  ' <<< "${pe_headers}"; then
    die "${payload} failed the Windows PE resource, subsystem, or import check."
  fi
  printf '    Windows system imports only: %s\n' "$(basename "${payload}")"
done

mkdir -p "${DIST_DIR}"
cp -f "${SRC_EXE}" "${DIST_EXE}"
cp -f "${SRC_CLI}" "${DIST_CLI}"
step "Compiling installer"
makensis "${NSIS_VERBOSITY:--V2}" "${NSI_FILE}"

[ -f "${SETUP_FILE}" ] || die "makensis finished but ${SETUP_FILE} was not produced."

# --- report ------------------------------------------------------------------
SIZE_BYTES="$(stat -c '%s' "${SETUP_FILE}")"
SIZE_HUMAN="$(du -h "${SETUP_FILE}" | cut -f1)"
step "Done"
printf '    installer : %s\n' "${SETUP_FILE}"
printf '    size      : %s (%s bytes)\n' "${SIZE_HUMAN}" "${SIZE_BYTES}"
printf '    payload   : %s\n' "${DIST_EXE}"
printf '\nSilent install:  %s /S\n' "${SETUP_NAME}"
printf 'Silent uninstall: "%%PROGRAMFILES%%\\OpenCenter\\uninstall.exe" /S\n'
