#!/usr/bin/env bash
# Build PocCam and wrap it in a .app bundle.
#
# A bundle is not cosmetic: macOS reads NSCameraUsageDescription from
# Info.plist and terminates a process that touches the camera without it.
# The ad-hoc signature gives the bundle a stable identity so Screen Recording
# permission survives between launches.
#
#   ./bundle.sh            # release build
#   ./bundle.sh debug      # debug build
#   ./bundle.sh release run   # build and launch

set -euo pipefail
cd "$(dirname "$0")"

PROFILE="${1:-release}"
shift || true

case "$PROFILE" in
    release) cargo build --release; BIN="target/release/poc_camera" ;;
    debug)   cargo build;           BIN="target/debug/poc_camera" ;;
    *) echo "usage: $0 [release|debug] [run]" >&2; exit 2 ;;
esac

APP="target/PocCam.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/poc_camera"
cp Info.plist "$APP/Contents/Info.plist"

# Ad-hoc signature (no Developer ID required for local use).
if ! codesign --force --sign - "$APP" 2>/dev/null; then
    echo "warning: ad-hoc codesign failed; macOS may re-prompt for permissions after each build" >&2
fi

echo "built $(pwd)/$APP"

if [ "${1:-}" = "run" ]; then
    open "$APP"
fi
