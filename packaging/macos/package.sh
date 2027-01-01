#!/usr/bin/env bash
# Packages Komma.app + Komma-macos-<arch>.tar.gz (auto-updater) + Komma-macos-<arch>.dmg (website download).
# Usage:
#   ./packaging/macos/package.sh <arm64|x64> <version> <bin-dir> [out-dir]
#
# Optional signing/notarization environment variables (auto-enabled when set):
#   APPLE_SIGNING_IDENTITY   e.g. "Developer ID Application: Your Name (TEAMID)"
#   APPLE_ID                 Apple ID email for notarytool
#   APPLE_TEAM_ID            10-char Apple Team ID
#   APPLE_APP_SPECIFIC_PASSWORD  App-specific password for notarytool

set -euo pipefail

ARCH="${1:?Usage: package.sh <arm64|x64> <version> <bin-dir> [out-dir]}"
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
ENTITLEMENTS_PLIST="${REPO_ROOT}/assets/macos/entitlements.plist"
ICONSET_DIR="${REPO_ROOT}/assets/icons/komma.iconset"
if [[ ! -f "${KOMMA_BIN}" ]]; then echo "Missing ${KOMMA_BIN}" >&2; exit 1; fi
if [[ ! -f "${LLM_BIN}" ]]; then echo "Missing ${LLM_BIN}" >&2; exit 1; fi
if [[ ! -f "${ENTITLEMENTS_PLIST}" ]]; then echo "Missing ${ENTITLEMENTS_PLIST}" >&2; exit 1; fi
if [[ ! -d "${ICONSET_DIR}" ]]; then echo "Missing ${ICONSET_DIR}" >&2; exit 1; fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

APP_DIR="${WORK_DIR}/Komma.app"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "${KOMMA_BIN}" "${APP_DIR}/Contents/MacOS/komma"
cp "${LLM_BIN}" "${APP_DIR}/Contents/MacOS/komma-llm"
chmod +x "${APP_DIR}/Contents/MacOS/komma" "${APP_DIR}/Contents/MacOS/komma-llm"

# Copy any sidecar dylibs if present
shopt -s nullglob
for dylib in "${BIN_DIR}"/*.dylib; do
  cp "${dylib}" "${APP_DIR}/Contents/MacOS/"
done
shopt -u nullglob

iconutil -c icns "${ICONSET_DIR}" -o "${APP_DIR}/Contents/Resources/komma.icns"
cp "${REPO_ROOT}/assets/macos/Info.plist" "${APP_DIR}/Contents/Info.plist"
printf 'APPL????' > "${APP_DIR}/Contents/PkgInfo"

# Inject version into Info.plist
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "${APP_DIR}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "${APP_DIR}/Contents/Info.plist"

# Code signing (inside-out; real Developer ID if configured, otherwise free ad-hoc signing)
sign_target() {
  local target="$1"
  local entitlements="${2:-}"
  local -a args=(--force)

  if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
    args+=(--options runtime --timestamp)
  fi
  if [[ -n "${entitlements}" ]]; then
    args+=(--entitlements "${entitlements}")
  fi
  if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
    args+=(--sign "${APPLE_SIGNING_IDENTITY}")
  else
    args+=(--sign -)
  fi

  codesign "${args[@]}" "${target}"
}

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  echo "Signing Komma.app inside-out with Developer ID: ${APPLE_SIGNING_IDENTITY}"
else
  echo "No APPLE_SIGNING_IDENTITY set — applying free ad-hoc signature inside-out"
fi

# 1. Sign nested framework libraries, binaries, and framework bundles first
if [[ -d "${APP_DIR}/Contents/Frameworks" ]]; then
  while IFS= read -r -d '' item; do
    if [[ "${item}" == *.dylib || "${item}" == *.so || -x "${item}" ]]; then
      sign_target "${item}"
    fi
  done < <(find "${APP_DIR}/Contents/Frameworks" -type f -print0)

  while IFS= read -r -d '' framework; do
    sign_target "${framework}"
  done < <(find "${APP_DIR}/Contents/Frameworks" -depth -type d -name "*.framework" -print0)
fi

# 2. Sign sidecar dylibs in Contents/MacOS/
shopt -s nullglob
for dylib in "${APP_DIR}/Contents/MacOS/"*.dylib; do
  sign_target "${dylib}"
done
shopt -u nullglob

# 3. Sign sidecar worker binary
sign_target "${APP_DIR}/Contents/MacOS/komma-llm"

# 4. Sign main executable and app bundle last with audio-input entitlement
sign_target "${APP_DIR}/Contents/MacOS/komma" "${ENTITLEMENTS_PLIST}"
sign_target "${APP_DIR}" "${ENTITLEMENTS_PLIST}"

# Verify signatures and embedded audio-input entitlement before creating archives
echo "Verifying signatures and entitlements..."
codesign --verify --strict "${APP_DIR}/Contents/MacOS/komma-llm"
codesign --verify --strict "${APP_DIR}/Contents/MacOS/komma"
codesign --verify --strict "${APP_DIR}"

ENTITLEMENTS_OUT="$(codesign -d --entitlements - "${APP_DIR}")"
if ! grep -Fq "com.apple.security.device.audio-input" <<< "${ENTITLEMENTS_OUT}"; then
  echo "Error: Komma.app is missing required com.apple.security.device.audio-input entitlement." >&2
  exit 1
fi

# 1. Auto-updater archive: Komma-macos-<arch>.tar.gz
TAR_PATH="${OUT_DIR}/Komma-macos-${ARCH}.tar.gz"
tar -C "${WORK_DIR}" -czf "${TAR_PATH}" "Komma.app"

# 2. Website drag-to-Applications DMG: Komma-macos-<arch>.dmg
DMG_STAGE="${WORK_DIR}/dmg-stage"
mkdir -p "${DMG_STAGE}"
cp -R "${APP_DIR}" "${DMG_STAGE}/Komma.app"
ln -s /Applications "${DMG_STAGE}/Applications"

DMG_PATH="${OUT_DIR}/Komma-macos-${ARCH}.dmg"
rm -f "${DMG_PATH}"
hdiutil create \
  -volname "Komma" \
  -srcfolder "${DMG_STAGE}" \
  -ov \
  -format UDZO \
  "${DMG_PATH}"

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  codesign --force --timestamp --sign "${APPLE_SIGNING_IDENTITY}" "${DMG_PATH}"
fi

# Optional Apple Notarization (auto-enabled when Apple credentials are set)
if [[ -n "${APPLE_SIGNING_IDENTITY:-}" && -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" ]]; then
  echo "Notarizing ${DMG_PATH}..."
  xcrun notarytool submit "${DMG_PATH}" \
    --apple-id "${APPLE_ID}" \
    --team-id "${APPLE_TEAM_ID}" \
    --password "${APPLE_APP_SPECIFIC_PASSWORD}" \
    --wait
  xcrun stapler staple "${DMG_PATH}"

  # Also staple the app bundle and rebuild tar.gz so in-app updates are notarized too
  xcrun stapler staple "${APP_DIR}"
  tar -C "${WORK_DIR}" -czf "${TAR_PATH}" "Komma.app"
fi

# Generate SHA-256 sidecar files
shasum -a 256 "${TAR_PATH}" | awk '{print $1 "  Komma-macos-'"${ARCH}"'.tar.gz"}' > "${TAR_PATH}.sha256"
shasum -a 256 "${DMG_PATH}" | awk '{print $1 "  Komma-macos-'"${ARCH}"'.dmg"}' > "${DMG_PATH}.sha256"

echo "Created ${TAR_PATH}"
echo "Created ${DMG_PATH}"
