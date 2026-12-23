#!/usr/bin/env bash
set -euo pipefail

# Packages Nookim as a macOS .app bundle (dist/Nookim.app) and optional zip archive (dist/nookim-macos.zip).
# Compatible with bash and zsh on macOS.
#
# Usage:
#   ./scripts/package-macos.sh [--no-zip] [--with-tests]

CREATE_ZIP=1
RUN_TESTS=0

for arg in "$@"; do
  case "$arg" in
    --no-zip)
      CREATE_ZIP=0
      ;;
    --with-tests)
      RUN_TESTS=1
      ;;
    -h|--help)
      echo "Usage: $0 [--no-zip] [--with-tests]"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      echo "Usage: $0 [--no-zip] [--with-tests]" >&2
      exit 1
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

cd "${REPO_ROOT}"

APP_VERSION="$(
  awk -F '"' '/^version[[:space:]]*=/ { print $2; exit }' "${REPO_ROOT}/Cargo.toml" 2>/dev/null || true
)"
if [ -z "${APP_VERSION}" ]; then
  APP_VERSION="0.1.0"
fi

if [ "${RUN_TESTS}" -eq 1 ]; then
  echo "[package-macos] Running cargo test --workspace..."
  cargo test --workspace
fi

echo "[package-macos] Building release binary (cargo build --release -p nookim-app)..."
cargo build --release -p nookim-app

BIN_PATH="${REPO_ROOT}/target/release/nookim-app"
if [ ! -f "${BIN_PATH}" ]; then
  echo "[package-macos] Error: release binary not found at ${BIN_PATH}" >&2
  exit 1
fi

DIST_DIR="${REPO_ROOT}/dist"
APP_BUNDLE="${DIST_DIR}/Nookim.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
PLIST_PATH="${CONTENTS_DIR}/Info.plist"
ZIP_PATH="${DIST_DIR}/nookim-macos.zip"
SHA_PATH="${DIST_DIR}/nookim-macos.sha256.txt"
BUNDLE_ID="com.nookim.desktop"

resolve_sign_identity() {
  if [ -n "${MACOS_SIGN_IDENTITY:-}" ]; then
    printf '%s' "${MACOS_SIGN_IDENTITY}"
    return 0
  fi
  if ! command -v security >/dev/null 2>&1; then
    printf '%s' "-"
    return 0
  fi
  local identities match
  identities="$(security find-identity -v -p codesigning 2>/dev/null || true)"
  match="$(printf '%s\n' "${identities}" | sed -n 's/.*"\(Apple Development: [^"]*\)".*/\1/p' | head -n 1)"
  if [ -z "${match}" ]; then
    match="$(printf '%s\n' "${identities}" | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -n 1)"
  fi
  if [ -z "${match}" ]; then
    match="$(printf '%s\n' "${identities}" | sed -n 's/^[[:space:]]*[0-9][0-9]*)[[:space:]]*[0-9A-F]\{40\}[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  fi
  if [ -n "${match}" ]; then
    printf '%s' "${match}"
  else
    printf '%s' "-"
  fi
}

rm -rf "${APP_BUNDLE}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

cp "${BIN_PATH}" "${MACOS_DIR}/nookim-app"
chmod +x "${MACOS_DIR}/nookim-app"

cat > "${PLIST_PATH}" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Nookim</string>
  <key>CFBundleExecutable</key>
  <string>nookim-app</string>
  <key>CFBundleIdentifier</key>
  <string>${BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Nookim</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${APP_VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${APP_VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

echo "[package-macos] Created app bundle: ${APP_BUNDLE}"

if command -v codesign >/dev/null 2>&1; then
  SIGN_IDENTITY="$(resolve_sign_identity)"
  CODESIGN_ARGS=(--force --sign "${SIGN_IDENTITY}" --identifier "${BUNDLE_ID}")
  if [ "${MACOS_ENABLE_TIMESTAMP:-0}" != "1" ]; then
    CODESIGN_ARGS+=(--timestamp=none)
  fi
  if [ "${SIGN_IDENTITY}" = "-" ]; then
    echo "[package-macos] Warning: no signing identity found; falling back to ad-hoc signature (rebuilds will reset macOS TCC/Keychain approvals)." >&2
  else
    echo "[package-macos] Signing app bundle with identity: ${SIGN_IDENTITY}"
  fi
  codesign "${CODESIGN_ARGS[@]}" "${APP_BUNDLE}"
  codesign --verify --deep --strict "${APP_BUNDLE}"
else
  echo "[package-macos] Warning: 'codesign' not found on this host; skipping signature." >&2
fi

if [ "${CREATE_ZIP}" -eq 1 ]; then
  if command -v ditto >/dev/null 2>&1; then
    rm -f "${ZIP_PATH}" "${SHA_PATH}"
    echo "[package-macos] Archiving with ditto -> ${ZIP_PATH}..."
    ditto -c -k --keepParent "${APP_BUNDLE}" "${ZIP_PATH}"
    if command -v shasum >/dev/null 2>&1; then
      (cd "${DIST_DIR}" && shasum -a 256 "$(basename "${ZIP_PATH}")") > "${SHA_PATH}"
    fi
  else
    echo "[package-macos] Warning: 'ditto' not found on this host; skipping zip archive." >&2
  fi
fi

echo ""
echo "Nookim macOS package ready:"
echo "  App Bundle : ${APP_BUNDLE}"
echo "  Binary     : ${MACOS_DIR}/nookim-app"
if [ -f "${ZIP_PATH}" ]; then
  ZIP_SIZE="$(du -sh "${ZIP_PATH}" | awk '{print $1}')"
  echo "  Archive    : ${ZIP_PATH} (${ZIP_SIZE})"
fi
if [ -f "${SHA_PATH}" ]; then
  echo "  SHA256     : ${SHA_PATH}"
fi
echo ""
echo "Install hint:"
echo "  rm -rf /Applications/Nookim.app && cp -R \"${APP_BUNDLE}\" /Applications/Nookim.app"
echo "  Data dir: ~/.local/share/nookim/"
