#!/usr/bin/env bash
# Komma Linux Installer (Zed-style per-user install, no sudo required)
# Usage:
#   curl -fsSL https://releases.komma.so/install.sh | sh

set -euo pipefail

BASE_URL="${KOMMA_RELEASES_URL:-https://releases.komma.so}"
while [ "${BASE_URL%/}" != "${BASE_URL}" ]; do
  BASE_URL="${BASE_URL%/}"
done

case "${BASE_URL}" in
  https://?*)
    case "${BASE_URL}" in
      *[[:space:]]*)
        echo "Error: KOMMA_RELEASES_URL must be a valid https:// URL without whitespace." >&2
        exit 1
        ;;
    esac
    ;;
  *)
    echo "Error: KOMMA_RELEASES_URL must use https:// (got: ${KOMMA_RELEASES_URL:-${BASE_URL}})" >&2
    exit 1
    ;;
esac

if ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
  echo "Error: Neither sha256sum nor shasum is installed; cannot verify download integrity." >&2
  exit 1
fi

curl_https() {
  curl --proto '=https' --proto-redir '=https' --tlsv1.2 "$@"
}

compute_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    echo "Error: Neither sha256sum nor shasum is installed; cannot verify download integrity." >&2
    return 1
  fi
}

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

escape_sed_replacement() {
  printf '%s' "$1" | sed -e 's/[\\&|]/\\&/g'
}

INSTALL_DIR="${HOME}/.local/lib/komma"
BIN_DIR="${HOME}/.local/bin"
DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"
APP_DIR="${DATA_HOME}/applications"
HICOLOR_DIR="${DATA_HOME}/icons/hicolor"
ICON_DIR="${HICOLOR_DIR}/256x256/apps"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

ARCHIVE_URL="${BASE_URL}/latest/Komma-linux-${ARCH}.tar.gz"
CHECKSUM_URL="${ARCHIVE_URL}.sha256"
echo "Downloading Komma for Linux (${ARCH})..."
curl_https -fSL --progress-bar "${ARCHIVE_URL}" -o "${TMP_DIR}/komma.tar.gz"
curl_https -fsSL "${CHECKSUM_URL}" -o "${TMP_DIR}/komma.tar.gz.sha256"

EXPECTED_SHA256="$(awk 'NF {print $1; exit}' "${TMP_DIR}/komma.tar.gz.sha256" | tr -d '\r' | tr '[:upper:]' '[:lower:]')"
if ! printf '%s\n' "${EXPECTED_SHA256}" | grep -Eq '^[0-9a-f]{64}$'; then
  echo "Error: Invalid SHA-256 checksum format in ${CHECKSUM_URL}." >&2
  exit 1
fi

ACTUAL_SHA256="$(compute_sha256 "${TMP_DIR}/komma.tar.gz" | tr '[:upper:]' '[:lower:]')"
if ! printf '%s\n' "${ACTUAL_SHA256}" | grep -Eq '^[0-9a-f]{64}$'; then
  echo "Error: Failed to compute SHA-256 checksum for downloaded archive." >&2
  exit 1
fi

if [ "${ACTUAL_SHA256}" != "${EXPECTED_SHA256}" ]; then
  echo "Error: SHA-256 checksum mismatch for Komma-linux-${ARCH}.tar.gz" >&2
  echo "  Expected: ${EXPECTED_SHA256}" >&2
  echo "  Actual:   ${ACTUAL_SHA256}" >&2
  exit 1
fi

echo "Verified SHA-256 checksum: ${ACTUAL_SHA256}"
echo "Installing to ${INSTALL_DIR}..."
tar -xzf "${TMP_DIR}/komma.tar.gz" -C "${TMP_DIR}"

mkdir -p "${INSTALL_DIR}" "${BIN_DIR}" "${APP_DIR}" "${ICON_DIR}"
cp -f "${TMP_DIR}/komma/komma" "${INSTALL_DIR}/komma"
cp -f "${TMP_DIR}/komma/komma-llm" "${INSTALL_DIR}/komma-llm"
chmod +x "${INSTALL_DIR}/komma" "${INSTALL_DIR}/komma-llm"

for so in "${TMP_DIR}/komma/"*.so "${TMP_DIR}/komma/"*.so.*; do
  if [ -e "${so}" ] || [ -L "${so}" ]; then
    cp -Pf "${so}" "${INSTALL_DIR}/"
  fi
done

ln -sf "${INSTALL_DIR}/komma" "${BIN_DIR}/komma"

ICON_PATH="${ICON_DIR}/komma.png"
if [ -d "${TMP_DIR}/komma/icons/hicolor" ]; then
  for size in 16 24 32 48 64 128 256 512; do
    src_icon="${TMP_DIR}/komma/icons/hicolor/${size}x${size}/apps/komma.png"
    if [ -f "${src_icon}" ]; then
      mkdir -p "${HICOLOR_DIR}/${size}x${size}/apps"
      cp -f "${src_icon}" "${HICOLOR_DIR}/${size}x${size}/apps/komma.png"
    fi
  done
  if [ -f "${TMP_DIR}/komma/icons/hicolor/scalable/apps/komma.svg" ]; then
    mkdir -p "${HICOLOR_DIR}/scalable/apps"
    cp -f "${TMP_DIR}/komma/icons/hicolor/scalable/apps/komma.svg" "${HICOLOR_DIR}/scalable/apps/komma.svg"
  fi
elif [ -f "${TMP_DIR}/komma/komma.png" ]; then
  cp -f "${TMP_DIR}/komma/komma.png" "${ICON_PATH}"
fi

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${HICOLOR_DIR}" >/dev/null 2>&1 || true
fi

if [ -f "${TMP_DIR}/komma/komma.desktop" ]; then
  ESCAPED_INSTALL_DIR="$(escape_sed_replacement "${INSTALL_DIR}")"
  ESCAPED_ICON_PATH="$(escape_sed_replacement "${ICON_PATH}")"
  sed \
    -e "s|%INSTALL_DIR%|${ESCAPED_INSTALL_DIR}|g" \
    -e "s|%ICON_PATH%|${ESCAPED_ICON_PATH}|g" \
    "${TMP_DIR}/komma/komma.desktop" > "${APP_DIR}/komma.desktop"
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${APP_DIR}" >/dev/null 2>&1 || true
  fi
fi

echo ""
echo "Komma installed successfully!"
echo "Launch it from your app launcher or run: komma"
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *) echo "Note: Add ${BIN_DIR} to your PATH to run 'komma' from the terminal." ;;
esac
