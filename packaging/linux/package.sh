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

# Copy any sidecar .so and versioned .so.* libraries if present (preserving symlinks)
shopt -s nullglob
for so in "${BIN_DIR}"/*.so "${BIN_DIR}"/*.so.*; do
  cp -a "${so}" "${PKG_DIR}/"
done
shopt -u nullglob

# Keep top-level komma.png for backward compatibility with older installers/updaters
cp "${REPO_ROOT}/assets/icons/png/komma-256.png" "${PKG_DIR}/komma.png"

# Bundle multi-size PNG icons and scalable SVG into the hicolor icon theme layout
for size in 16 24 32 48 64 128 256 512; do
  ICON_SRC="${REPO_ROOT}/assets/icons/png/komma-${size}.png"
  if [[ ! -f "${ICON_SRC}" ]]; then
    echo "Missing ${ICON_SRC}" >&2
    exit 1
  fi
  mkdir -p "${PKG_DIR}/icons/hicolor/${size}x${size}/apps"
  cp "${ICON_SRC}" "${PKG_DIR}/icons/hicolor/${size}x${size}/apps/komma.png"
done

SVG_SRC="${REPO_ROOT}/assets/icons/kommalogo.svg"
if [[ ! -f "${SVG_SRC}" ]]; then
  echo "Missing ${SVG_SRC}" >&2
  exit 1
fi
mkdir -p "${PKG_DIR}/icons/hicolor/scalable/apps"
cp "${SVG_SRC}" "${PKG_DIR}/icons/hicolor/scalable/apps/komma.svg"

cat > "${PKG_DIR}/komma.desktop" <<EOF
[Desktop Entry]
Name=Komma
Comment=Local-first AI meeting notes & transcription
Exec="%INSTALL_DIR%/komma" %U
Icon=komma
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
