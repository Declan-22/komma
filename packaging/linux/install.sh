#!/usr/bin/env bash
# Komma Linux Installer (Zed-style per-user install, no sudo required)
# Usage:
#   curl -fsSL https://releases.komma.so/install.sh | sh

set -euo pipefail

BASE_URL="${KOMMA_RELEASES_URL:-https://releases.komma.so}"
UNAME_ARCH="$(uname -m)"

case "${UNAME_ARCH}" in
  x86_64|amd64)
    ARCH="x64"
    ;;
  aarch64|arm64)
    ARCH="arm64"
    ;;
  *)
    echo "Unsupported Linux architecture: ${UNAME_ARCH}" >&2
    exit 1
    ;;
esac

INSTALL_DIR="${HOME}/.local/lib/komma"
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/.local/share/applications"
ICON_DIR="${HOME}/.local/share/icons/hicolor/256x256/apps"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

ARCHIVE_URL="${BASE_URL}/latest/Komma-linux-${ARCH}.tar.gz"
echo "Downloading Komma for Linux (${ARCH})..."
curl -fL --progress-bar "${ARCHIVE_URL}" -o "${TMP_DIR}/komma.tar.gz"

echo "Installing to ${INSTALL_DIR}..."
tar -xzf "${TMP_DIR}/komma.tar.gz" -C "${TMP_DIR}"

mkdir -p "${INSTALL_DIR}" "${BIN_DIR}" "${APP_DIR}" "${ICON_DIR}"
cp -f "${TMP_DIR}/komma/komma" "${INSTALL_DIR}/komma"
cp -f "${TMP_DIR}/komma/komma-llm" "${INSTALL_DIR}/komma-llm"
chmod +x "${INSTALL_DIR}/komma" "${INSTALL_DIR}/komma-llm"

for so in "${TMP_DIR}/komma/"*.so; do
  [ -e "${so}" ] && cp -f "${so}" "${INSTALL_DIR}/"
done

ln -sf "${INSTALL_DIR}/komma" "${BIN_DIR}/komma"

ICON_PATH="${ICON_DIR}/komma.png"
if [ -f "${TMP_DIR}/komma/komma.png" ]; then
  cp -f "${TMP_DIR}/komma/komma.png" "${ICON_PATH}"
fi

if [ -f "${TMP_DIR}/komma/komma.desktop" ]; then
  sed \
    -e "s|%INSTALL_DIR%|${INSTALL_DIR}|g" \
    -e "s|%ICON_PATH%|${ICON_PATH}|g" \
    "${TMP_DIR}/komma/komma.desktop" > "${APP_DIR}/komma.desktop"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${APP_DIR}" >/dev/null 2>&1 || true
fi

echo ""
echo "Komma installed successfully!"
echo "Launch it from your app launcher or run: komma"
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *) echo "Note: Add ${BIN_DIR} to your PATH to run 'komma' from the terminal." ;;
esac
