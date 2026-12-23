#!/usr/bin/env bash
set -euo pipefail

# Builds, bundles (target/<profile>/Nookim.app), signs with a stable identity,
# and launches Nookim on macOS so TCC and Keychain approvals persist across rebuilds.
#
# Usage:
#   ./scripts/dev-macos.sh [--release] [--build-only]
#
# Optional env:
#   MACOS_SIGN_IDENTITY  Explicit codesign identity (default: auto-detect valid identity, else ad-hoc '-')

PROFILE="debug"
LAUNCH=1

for arg in "$@"; do
  case "$arg" in
    --release)
      PROFILE="release"
      ;;
    --build-only)
      LAUNCH=0
      ;;
    -h|--help)
      echo "Usage: $0 [--release] [--build-only]"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      echo "Usage: $0 [--release] [--build-only]" >&2
      exit 1
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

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

APP_VERSION="$(
  awk -F '"' '/^version[[:space:]]*=/ { print $2; exit }' "${REPO_ROOT}/Cargo.toml" 2>/dev/null || true
)"
if [ -z "${APP_VERSION}" ]; then
  APP_VERSION="0.1.0"
fi

if [ "${PROFILE}" = "release" ]; then
  echo "[dev-macos] Building release binary..."
  cargo build --release -p nookim-app
else
  echo "[dev-macos] Building debug binary..."
  cargo build -p nookim-app
fi

BIN_PATH="${REPO_ROOT}/target/${PROFILE}/nookim-app"
APP_BUNDLE="${REPO_ROOT}/target/${PROFILE}/Nookim.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
PLIST_PATH="${CONTENTS_DIR}/Info.plist"

if [ ! -f "${BIN_PATH}" ]; then
  echo "[dev-macos] Error: binary not found at ${BIN_PATH}" >&2
  exit 1
fi

mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"
cp -f "${BIN_PATH}" "${MACOS_DIR}/nookim-app"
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

SIGN_IDENTITY="$(resolve_sign_identity)"
if [ "${SIGN_IDENTITY}" = "-" ]; then
  echo "[dev-macos] Warning: 未检测到有效代码签名证书，已退回 ad-hoc 签名；重编后 TCC/钥匙串授权仍会失效。" >&2
  echo "[dev-macos] 提示: 可在「钥匙串访问」创建本地代码签名证书，或通过 MACOS_SIGN_IDENTITY 指定。" >&2
else
  echo "[dev-macos] Signing ${APP_BUNDLE} with: ${SIGN_IDENTITY}"
fi

codesign --force --sign "${SIGN_IDENTITY}" --identifier "${BUNDLE_ID}" --timestamp=none "${APP_BUNDLE}"
codesign --verify --deep --strict "${APP_BUNDLE}"

echo "[dev-macos] Ready: ${APP_BUNDLE}"

if [ "${LAUNCH}" -eq 1 ]; then
  if pgrep -x nookim-app >/dev/null 2>&1; then
    echo "[dev-macos] Stopping existing nookim-app instance..."
    pkill -x nookim-app || true
    for _ in $(seq 1 20); do
      if ! pgrep -x nookim-app >/dev/null 2>&1; then
        break
      fi
      sleep 0.1
    done
  fi
  echo "[dev-macos] Launching via LaunchServices..."
  open "${APP_BUNDLE}"
fi
