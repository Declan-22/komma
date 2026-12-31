#!/usr/bin/env bash
# Verification tests for packaging/linux/install.sh
# Tests HTTPS scheme validation, redirect downgrade protection, SHA-256 verification,
# shasum fallback, and missing hash tool failure.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALL_SCRIPT="${SCRIPT_DIR}/install.sh"

case "$(uname -m)" in
  x86_64|amd64) ARCH="x64" ;;
  aarch64|arm64) ARCH="arm64" ;;
  *)
    echo "Unsupported architecture for test: $(uname -m)" >&2
    exit 1
    ;;
esac

WORK_DIR="$(mktemp -d)"
PIDS_FILE="${WORK_DIR}/server_pids.txt"
: > "${PIDS_FILE}"
cleanup() {
  if [ -f "${PIDS_FILE}" ]; then
    while IFS= read -r pid; do
      [ -n "${pid}" ] && kill "${pid}" >/dev/null 2>&1 || true
    done < "${PIDS_FILE}"
  fi
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

# 1. Build an inert Komma-linux-${ARCH}.tar.gz fixture
PKG_SRC="${WORK_DIR}/pkg/komma"
mkdir -p "${PKG_SRC}"
cat > "${PKG_SRC}/komma" <<'EOF'
#!/usr/bin/env sh
echo "komma-inert-test"
EOF
cat > "${PKG_SRC}/komma-llm" <<'EOF'
#!/usr/bin/env sh
echo "komma-llm-inert-test"
EOF
chmod +x "${PKG_SRC}/komma" "${PKG_SRC}/komma-llm"
printf 'png-placeholder' > "${PKG_SRC}/komma.png"
cat > "${PKG_SRC}/komma.desktop" <<'EOF'
[Desktop Entry]
Name=Komma
Exec=%INSTALL_DIR%/komma %U
Icon=%ICON_PATH%
Type=Application
EOF

ARCHIVE_NAME="Komma-linux-${ARCH}.tar.gz"
ARCHIVE_PATH="${WORK_DIR}/${ARCHIVE_NAME}"
tar -C "${WORK_DIR}/pkg" -czf "${ARCHIVE_PATH}" "komma"

if command -v sha256sum >/dev/null 2>&1; then
  GOOD_SHA256="$(sha256sum "${ARCHIVE_PATH}" | awk '{print $1}')"
else
  GOOD_SHA256="$(shasum -a 256 "${ARCHIVE_PATH}" | awk '{print $1}')"
fi
BAD_SHA256="0000000000000000000000000000000000000000000000000000000000000000"
if [ "${GOOD_SHA256}" = "${BAD_SHA256}" ]; then
  BAD_SHA256="1111111111111111111111111111111111111111111111111111111111111111"
fi

# Prepare fixture directories
HTTP_ROOT="${WORK_DIR}/http_root"
HTTPS_GOOD_ROOT="${WORK_DIR}/https_good_root"
HTTPS_BAD_SHA_ROOT="${WORK_DIR}/https_bad_sha_root"
HTTPS_MALFORMED_SHA_ROOT="${WORK_DIR}/https_malformed_sha_root"
HTTPS_MISSING_SHA_ROOT="${WORK_DIR}/https_missing_sha_root"

for dir in "${HTTP_ROOT}" "${HTTPS_GOOD_ROOT}" "${HTTPS_BAD_SHA_ROOT}" "${HTTPS_MALFORMED_SHA_ROOT}" "${HTTPS_MISSING_SHA_ROOT}"; do
  mkdir -p "${dir}/latest"
  cp "${ARCHIVE_PATH}" "${dir}/latest/${ARCHIVE_NAME}"
done

printf '%s  %s\n' "${GOOD_SHA256}" "${ARCHIVE_NAME}" > "${HTTP_ROOT}/latest/${ARCHIVE_NAME}.sha256"
printf '%s  %s\n' "${GOOD_SHA256}" "${ARCHIVE_NAME}" > "${HTTPS_GOOD_ROOT}/latest/${ARCHIVE_NAME}.sha256"
printf '%s  %s\n' "${BAD_SHA256}" "${ARCHIVE_NAME}" > "${HTTPS_BAD_SHA_ROOT}/latest/${ARCHIVE_NAME}.sha256"
printf 'not-a-valid-sha256  %s\n' "${ARCHIVE_NAME}" > "${HTTPS_MALFORMED_SHA_ROOT}/latest/${ARCHIVE_NAME}.sha256"
# HTTPS_MISSING_SHA_ROOT intentionally omits the .sha256 file

# Generate self-signed TLS cert for 127.0.0.1
CERT_FILE="${WORK_DIR}/cert.pem"
KEY_FILE="${WORK_DIR}/key.pem"
openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout "${KEY_FILE}" -out "${CERT_FILE}" \
  -days 1 -subj "/CN=127.0.0.1" \
  -addext "subjectAltName=IP:127.0.0.1" >/dev/null 2>&1

# Helper to start a Python HTTP or HTTPS server and print its bound port
start_server() {
  local mode="$1"
  local root_dir="$2"
  local redirect_target="${3:-}"
  local port_file="${WORK_DIR}/port_${RANDOM}_$$.txt"

  python3 - "${mode}" "${root_dir}" "${CERT_FILE}" "${KEY_FILE}" "${port_file}" "${redirect_target}" <<'PYEOF' >/dev/null 2>&1 &
import functools
import http.server
import ssl
import sys

mode, root_dir, cert_file, key_file, port_file, redirect_target = sys.argv[1:7]

class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def do_GET(self):
        if redirect_target:
            self.send_response(302)
            self.send_header("Location", f"{redirect_target}{self.path}")
            self.end_headers()
            return
        super().do_GET()

handler = functools.partial(QuietHandler, directory=root_dir)
httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
if mode == "https":
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(certfile=cert_file, keyfile=key_file)
    httpd.socket = ctx.wrap_socket(httpd.socket, server_side=True)

port = httpd.server_address[1]
with open(port_file, "w", encoding="utf-8") as f:
    f.write(str(port))
httpd.serve_forever()
PYEOF
  echo "$!" >> "${PIDS_FILE}"

  for _ in $(seq 1 50); do
    if [ -s "${port_file}" ]; then
      cat "${port_file}"
      return 0
    fi
    sleep 0.05
  done
  echo "Timed out waiting for ${mode} server to start" >&2
  return 1
}

HTTP_PORT="$(start_server http "${HTTP_ROOT}")"
HTTPS_GOOD_PORT="$(start_server https "${HTTPS_GOOD_ROOT}")"
HTTPS_BAD_SHA_PORT="$(start_server https "${HTTPS_BAD_SHA_ROOT}")"
HTTPS_MALFORMED_SHA_PORT="$(start_server https "${HTTPS_MALFORMED_SHA_ROOT}")"
HTTPS_MISSING_SHA_PORT="$(start_server https "${HTTPS_MISSING_SHA_ROOT}")"
HTTPS_REDIRECT_PORT="$(start_server https "${HTTPS_GOOD_ROOT}" "http://127.0.0.1:${HTTP_PORT}")"

PASS_COUNT=0
assert_fails_without_install() {
  local name="$1"
  shift
  local fake_home="${WORK_DIR}/home_${RANDOM}"
  mkdir -p "${fake_home}"

  set +e
  HOME="${fake_home}" "$@" >"${WORK_DIR}/out.log" 2>&1
  local rc=$?
  set -e

  if [ "${rc}" -eq 0 ]; then
    echo "FAIL [${name}]: expected non-zero exit code, got 0" >&2
    cat "${WORK_DIR}/out.log" >&2
    exit 1
  fi
  if [ -e "${fake_home}/.local/lib/komma/komma" ] || [ -e "${fake_home}/.local/bin/komma" ]; then
    echo "FAIL [${name}]: installer modified ~/.local despite failure" >&2
    exit 1
  fi
  echo "PASS [${name}]"
  PASS_COUNT=$((PASS_COUNT + 1))
}

# Test 1: Reject cleartext HTTP KOMMA_RELEASES_URL
assert_fails_without_install "reject-http-url" \
  env KOMMA_RELEASES_URL="http://127.0.0.1:${HTTP_PORT}" \
  bash "${INSTALL_SCRIPT}"

# Test 2: Reject non-HTTPS schemes and invalid https:// URLs
assert_fails_without_install "reject-file-url" \
  env KOMMA_RELEASES_URL="file:///tmp" \
  bash "${INSTALL_SCRIPT}"

assert_fails_without_install "reject-empty-https-host" \
  env KOMMA_RELEASES_URL="https:///" \
  bash "${INSTALL_SCRIPT}"

# Test 3: Reject HTTPS -> HTTP redirect downgrade
assert_fails_without_install "reject-https-to-http-redirect" \
  env CURL_CA_BUNDLE="${CERT_FILE}" KOMMA_RELEASES_URL="https://127.0.0.1:${HTTPS_REDIRECT_PORT}" \
  bash "${INSTALL_SCRIPT}"

# Test 4: Reject SHA-256 mismatch over HTTPS
assert_fails_without_install "reject-sha256-mismatch" \
  env CURL_CA_BUNDLE="${CERT_FILE}" KOMMA_RELEASES_URL="https://127.0.0.1:${HTTPS_BAD_SHA_PORT}" \
  bash "${INSTALL_SCRIPT}"

# Test 5: Reject malformed SHA-256 file over HTTPS
assert_fails_without_install "reject-malformed-sha256" \
  env CURL_CA_BUNDLE="${CERT_FILE}" KOMMA_RELEASES_URL="https://127.0.0.1:${HTTPS_MALFORMED_SHA_PORT}" \
  bash "${INSTALL_SCRIPT}"

# Test 6: Reject missing .sha256 file (404) over HTTPS
assert_fails_without_install "reject-missing-sha256" \
  env CURL_CA_BUNDLE="${CERT_FILE}" KOMMA_RELEASES_URL="https://127.0.0.1:${HTTPS_MISSING_SHA_PORT}" \
  bash "${INSTALL_SCRIPT}"

# Test 7: Succeed on valid HTTPS archive + matching SHA-256 (with trailing slash)
GOOD_HOME="${WORK_DIR}/home_good"
mkdir -p "${GOOD_HOME}"
HOME="${GOOD_HOME}" \
CURL_CA_BUNDLE="${CERT_FILE}" \
KOMMA_RELEASES_URL="https://127.0.0.1:${HTTPS_GOOD_PORT}/" \
  bash "${INSTALL_SCRIPT}" >"${WORK_DIR}/out.log" 2>&1

if [ ! -x "${GOOD_HOME}/.local/lib/komma/komma" ] || [ ! -x "${GOOD_HOME}/.local/lib/komma/komma-llm" ] || [ ! -L "${GOOD_HOME}/.local/bin/komma" ]; then
  echo "FAIL [valid-https-install]: expected installed binaries and symlink" >&2
  cat "${WORK_DIR}/out.log" >&2
  exit 1
fi
echo "PASS [valid-https-install]"
PASS_COUNT=$((PASS_COUNT + 1))

# Helper to build a restricted PATH with specific commands symlinked
make_restricted_bin() {
  local dir="$1"
  shift
  mkdir -p "${dir}"
  for cmd in "$@"; do
    local resolved
    resolved="$(command -v "${cmd}" 2>/dev/null || true)"
    if [ -n "${resolved}" ]; then
      ln -sf "${resolved}" "${dir}/${cmd}"
    fi
  done
}

BASE_CMDS=(bash sh uname mktemp rm curl awk tr grep tar gzip mkdir cp chmod ln sed)

# Test 8: Fallback to shasum when sha256sum is absent
if command -v shasum >/dev/null 2>&1; then
  SHASUM_BIN="${WORK_DIR}/bin_shasum_only"
  make_restricted_bin "${SHASUM_BIN}" "${BASE_CMDS[@]}" shasum perl
  SHASUM_HOME="${WORK_DIR}/home_shasum"
  mkdir -p "${SHASUM_HOME}"
  HOME="${SHASUM_HOME}" \
  PATH="${SHASUM_BIN}" \
  CURL_CA_BUNDLE="${CERT_FILE}" \
  KOMMA_RELEASES_URL="https://127.0.0.1:${HTTPS_GOOD_PORT}" \
    bash "${INSTALL_SCRIPT}" >"${WORK_DIR}/out.log" 2>&1
  if [ ! -x "${SHASUM_HOME}/.local/lib/komma/komma" ]; then
    echo "FAIL [shasum-fallback]: expected install to succeed with shasum" >&2
    cat "${WORK_DIR}/out.log" >&2
    exit 1
  fi
  echo "PASS [shasum-fallback]"
  PASS_COUNT=$((PASS_COUNT + 1))
fi

# Test 9: Fail clearly when neither sha256sum nor shasum is installed
NOHASH_BIN="${WORK_DIR}/bin_no_hash"
make_restricted_bin "${NOHASH_BIN}" "${BASE_CMDS[@]}"
assert_fails_without_install "reject-missing-hash-tool" \
  env PATH="${NOHASH_BIN}" CURL_CA_BUNDLE="${CERT_FILE}" KOMMA_RELEASES_URL="https://127.0.0.1:${HTTPS_GOOD_PORT}" \
  bash "${INSTALL_SCRIPT}"

echo "All ${PASS_COUNT} Linux installer verification tests passed."
