#!/usr/bin/env bash
set -euo pipefail

# Build and package Beadboard as a native macOS .app bundle at dist/Beadboard.app
# and a versioned release archive at dist/Beadboard-v<version>-macos-<arch>.zip (+ .sha256).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
APP_NAME="Beadboard"
BUNDLE_ID="dev.beadboard.app"
MIN_MACOS_VERSION="13.0"
BINARY_NAME="beadboard"

# Read version dynamically from Cargo.toml
APP_VERSION="$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "${REPO_ROOT}/Cargo.toml")"
if [[ -z "${APP_VERSION}" ]]; then
    echo "Error: could not read package version from Cargo.toml" >&2
    exit 1
fi

ARCH="$(uname -m)"
case "${ARCH}" in
    arm64|aarch64) ARCH_LABEL="arm64" ;;
    x86_64)        ARCH_LABEL="x86_64" ;;
    *)             ARCH_LABEL="${ARCH}" ;;
esac

DIST_DIR="${REPO_ROOT}/dist"
APP_DIR="${DIST_DIR}/${APP_NAME}.app"
CONTENTS_DIR="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
ARCHIVE_NAME="${APP_NAME}-v${APP_VERSION}-macos-${ARCH_LABEL}.zip"
ARCHIVE_PATH="${DIST_DIR}/${ARCHIVE_NAME}"
SHA_PATH="${ARCHIVE_PATH}.sha256"

cd "${REPO_ROOT}"

echo "Building ${APP_NAME} v${APP_VERSION} (${ARCH_LABEL}, release)..."
cargo build --release

echo "Packaging ${APP_DIR}..."
rm -rf "${APP_DIR}" "${ARCHIVE_PATH}" "${SHA_PATH}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

cp -f "${REPO_ROOT}/target/release/${BINARY_NAME}" "${MACOS_DIR}/${BINARY_NAME}"
chmod +x "${MACOS_DIR}/${BINARY_NAME}"

if [[ -f "${REPO_ROOT}/assets/${APP_NAME}.icns" ]]; then
    cp -f "${REPO_ROOT}/assets/${APP_NAME}.icns" "${RESOURCES_DIR}/${APP_NAME}.icns"
fi

cat > "${CONTENTS_DIR}/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleExecutable</key>
    <string>${BINARY_NAME}</string>
    <key>CFBundleIconFile</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${APP_VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${APP_VERSION}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.developer-tools</string>
    <key>LSMinimumSystemVersion</key>
    <string>${MIN_MACOS_VERSION}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
</dict>
</plist>
EOF

echo "Code-signing ${APP_DIR} (ad-hoc bundle signature)..."
codesign --force --deep --sign - "${APP_DIR}"

echo "Creating release archive ${ARCHIVE_NAME}..."
ditto -c -k --sequesterRsrc --keepParent "${APP_DIR}" "${ARCHIVE_PATH}"
(cd "${DIST_DIR}" && shasum -a 256 "${ARCHIVE_NAME}" > "${ARCHIVE_NAME}.sha256")

echo ""
echo "Successfully built:"
echo "  App bundle: ${APP_DIR}"
echo "  Archive:    ${ARCHIVE_PATH}"
echo "  Checksum:   ${SHA_PATH}"
echo ""
echo "Usage:"
echo "  Launch directly:          open \"${APP_DIR}\""
echo "  Install to /Applications: cp -rf \"${APP_DIR}\" /Applications/"
