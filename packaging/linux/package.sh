#!/usr/bin/env bash
# Packages Komma for Linux (x64 or arm64) as a Zed-style `.tar.gz` archive containing:
#   komma/komma
#   komma/komma-llm
#   komma/komma.png
#   komma/komma.desktop
#
# Usage:
#   ./packaging/linux/package.sh <x64|arm64> <version> <bin-dir> [out-dir]

set -euo pipefail

ARCH="${1:?Usage: package.sh <x64|arm64> <version> <bin-dir> [out-dir]}"
VERSION="${2:?Missing version}"
BIN_DIR="${3:?Missing bin-dir}"
OUT_DIR="${4:-dist}"

SEMVER_RE='^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$'
if [[ ! "${VERSION}" =~ ${SEMVER_RE} ]]; then
  echo "Error: Invalid version '${VERSION}'. Expected SemVer (e.g. 0.2.0 or 0.2.0-rc.1)." >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
mkdir -p "${OUT_DIR}"
OUT_DIR="$(cd "${OUT_DIR}" && pwd)"

KOMMA_BIN="${BIN_DIR}/komma"
LLM_BIN="${BIN_DIR}/komma-llm"
if [[ ! -f "${KOMMA_BIN}" ]]; then echo "Missing ${KOMMA_BIN}" >&2; exit 1; fi
if [[ ! -f "${LLM_BIN}" ]]; then echo "Missing ${LLM_BIN}" >&2; exit 1; fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

PKG_DIR="${WORK_DIR}/komma"
mkdir -p "${PKG_DIR}"

cp "${KOMMA_BIN}" "${PKG_DIR}/komma"
cp "${LLM_BIN}" "${PKG_DIR}/komma-llm"
chmod +x "${PKG_DIR}/komma" "${PKG_DIR}/komma-llm"

# Copy any sidecar .so libraries if present
shopt -s nullglob
for so in "${BIN_DIR}"/*.so; do
  cp "${so}" "${PKG_DIR}/"
done
shopt -u nullglob

cp "${REPO_ROOT}/assets/icons/png/komma-256.png" "${PKG_DIR}/komma.png"

cat > "${PKG_DIR}/komma.desktop" <<EOF
[Desktop Entry]
Name=Komma
Comment=Local-first AI meeting notes & transcription
Exec=%INSTALL_DIR%/komma %U
Icon=%ICON_PATH%
Terminal=false
Type=Application
Categories=Office;AudioVideo;Utility;
StartupWMClass=komma
X-AppImage-Version=${VERSION}
EOF

TAR_PATH="${OUT_DIR}/Komma-linux-${ARCH}.tar.gz"
tar -C "${WORK_DIR}" -czf "${TAR_PATH}" "komma"

sha256sum "${TAR_PATH}" | awk '{print $1 "  Komma-linux-'"${ARCH}"'.tar.gz"}' > "${TAR_PATH}.sha256"
echo "Created ${TAR_PATH}"
