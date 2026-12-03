#!/usr/bin/env bash
#
# Build the OpenCenter Windows installer (dist/OpenCenter-1.1.0-setup.exe).
#
#   scripts/build-installer.sh
#
# Requirements on the build host:
#   * rustup toolchain with the x86_64-pc-windows-gnu target
#   * x86_64-w64-mingw32-gcc (wired up by .cargo/config.toml)
#   * makensis (NSIS 3.x)
#
# The script only writes to target/ and dist/. It touches nothing outside the
# repository.
#
# Optional environment:
#   NSIS_VERBOSITY   makensis verbosity flag (default: -V2, as documented;
#                    use -V3 to see the "Total size:" / "Output:" report).

set -euo pipefail

readonly VERSION="1.1.1"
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
readonly FAN_FILE="${DIST_DIR}/Fan.txt"
readonly NSI_FILE="${REPO_ROOT}/installer/opencenter.nsi"
readonly SETUP_FILE="${DIST_DIR}/${SETUP_NAME}"

die() { printf 'build-installer: error: %s\n' "$*" >&2; exit 1; }
step() { printf '\n==> %s\n' "$*"; }

# --- sanity checks -----------------------------------------------------------
command -v makensis >/dev/null 2>&1 || die \
  "makensis not found in PATH. Install NSIS 3.x (Debian/Ubuntu: apt-get install nsis)."
command -v cargo >/dev/null 2>&1 || die \
  "cargo not found in PATH. Install Rust (https://rustup.rs) or add \$HOME/.cargo/bin to PATH."
[ -f "${NSI_FILE}" ] || die "installer script missing: ${NSI_FILE}"

# --- payload -----------------------------------------------------------------
step "Building ${APP_NAME} for ${TARGET} (${PROFILE}, features=gui)"
cargo build --release --target "${TARGET}" --features gui

[ -f "${SRC_EXE}" ] || die "cargo reported success but ${SRC_EXE} is missing."
mkdir -p "${DIST_DIR}"
cp -f "${SRC_EXE}" "${DIST_EXE}"
# The console front end ships as an optional component; the window is the product.
if [ -f "${SRC_CLI}" ]; then
  cp -f "${SRC_CLI}" "${DIST_CLI}"
  printf '    CLI payload: %s\n' "${DIST_CLI}"
fi
step "Payload: ${DIST_EXE} ($(stat -c '%s' "${DIST_EXE}") bytes)"

# --- optional Fan.txt --------------------------------------------------------
# Fan.txt is optional: installer/opencenter.nsi packs it only when it exists at
# compile time (!if /FileExists) and only when it is non-empty, so a missing
# file can never break the build.
#
# To keep the packaging step identical on every host, a missing Fan.txt gets an
# empty placeholder for the duration of the run; the placeholder is removed
# again on exit so the build never leaves generated files in dist/. The compiler
# skips zero-byte tables, so the installer does not ship an empty file either.
FAN_CREATED=0
if [ ! -f "${FAN_FILE}" ]; then
  : > "${FAN_FILE}"
  FAN_CREATED=1
  printf '    Fan.txt absent: created an empty placeholder for packaging.\n'
elif [ ! -s "${FAN_FILE}" ]; then
  printf '    Fan.txt present but empty: packaging will skip it.\n'
else
  printf '    Fan.txt present (%s bytes): will be packaged.\n' "$(stat -c '%s' "${FAN_FILE}")"
fi

cleanup() {
  if [ "${FAN_CREATED}" -eq 1 ]; then
    rm -f "${FAN_FILE}"
  fi
}
trap cleanup EXIT INT TERM

# --- compile -----------------------------------------------------------------
step "Compiling installer"
rm -f "${SETUP_FILE}"
# Refuse to package a binary whose manifest Windows would reject at load time
# (ERROR_SXS_CANT_GEN_ACTCTX, 14001 — "side-by-side configuration is incorrect").
step "Validating the embedded application manifest"
python3 "${REPO_ROOT}/scripts/check-manifest.py" \
  --exe "${DIST_EXE}" \
  --exe-optional "${DIST_CLI}"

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
printf 'Custom dir:      %s /S /D=C:\\Program Files\\OpenCenter\n' "${SETUP_NAME}"
printf 'Silent uninstall: "%%PROGRAMFILES%%\\OpenCenter\\uninstall.exe" /S\n'
