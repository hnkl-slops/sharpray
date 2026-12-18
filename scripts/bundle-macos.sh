#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <path-to-sharpray-binary> [output.dmg|output.zip] [bundle-dir]" >&2
  exit 1
fi

BIN_PATH="$1"
OUT_ARCHIVE="${2:-}"
BUNDLE_PARENT="${3:-dist}"

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_DIR="${BUNDLE_PARENT}/Sharpray.app"

rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "${REPO_ROOT}/macos/Info.plist" "${APP_DIR}/Contents/Info.plist"
cp "${REPO_ROOT}/macos/AppIcon.icns" "${APP_DIR}/Contents/Resources/AppIcon.icns"
printf 'APPL????' > "${APP_DIR}/Contents/PkgInfo"

cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/sharpray"
chmod 755 "${APP_DIR}/Contents/MacOS/sharpray"

# Ad-hoc sign so Apple Silicon macOS allows execution once quarantine xattr is cleared.
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "${APP_DIR}"
fi

echo "Built app bundle: ${APP_DIR}"

if [[ -n "${OUT_ARCHIVE}" ]]; then
  rm -f "${OUT_ARCHIVE}"
  case "${OUT_ARCHIVE}" in
    *.dmg)
      DMG_STAGE="$(mktemp -d)"
      trap 'rm -rf "${DMG_STAGE}"' EXIT
      cp -R "${APP_DIR}" "${DMG_STAGE}/Sharpray.app"
      ln -s /Applications "${DMG_STAGE}/Applications"
      dmg_ok=0
      for attempt in 1 2 3 4; do
        rm -f "${OUT_ARCHIVE}"
        if hdiutil create \
          -volname "Sharpray" \
          -srcfolder "${DMG_STAGE}" \
          -ov \
          -format UDZO \
          "${OUT_ARCHIVE}"; then
          dmg_ok=1
          break
        fi
        sleep $((attempt * 2))
      done
      if [[ "${dmg_ok}" -ne 1 ]]; then
        echo "Failed to create DMG image" >&2
        exit 1
      fi
      ;;
    *.zip)
      ditto -c -k --sequesterRsrc --keepParent "${APP_DIR}" "${OUT_ARCHIVE}"
      ;;
    *)
      echo "Unsupported archive extension: ${OUT_ARCHIVE}" >&2
      exit 1
      ;;
  esac
  echo "Packaged archive: ${OUT_ARCHIVE}"
fi
