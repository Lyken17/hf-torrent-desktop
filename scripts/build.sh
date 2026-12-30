#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
cargo build --release --locked --lib
name="HF Torrent"
app="dist/$name.app"
extra=()
if [[ "${1:-}" = "--qa" ]]; then
    app="target/$name QA.app"
    extra=(-DQA tests/Capture.swift)
fi
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" target/AppIcon.iconset
cp macos/Info.plist "$app/Contents/Info.plist"
if [[ "${1:-}" == "--qa" ]]; then
    plutil -replace CFBundleIdentifier -string dev.hftorrent.desktop.qa "$app/Contents/Info.plist"
fi
plutil -lint "$app/Contents/Info.plist"
target="$(uname -m)-apple-macos$MACOSX_DEPLOYMENT_TARGET"
if [[ ! -f target/AppIcon.icns || scripts/Icon.swift -nt target/AppIcon.icns ]]; then
    swiftc -sdk "$SDKROOT" -target "$target" scripts/Icon.swift -o target/make-icon
    target/make-icon target/AppIcon.iconset
    iconutil -c icns target/AppIcon.iconset -o target/AppIcon.icns
fi
cp target/AppIcon.icns "$app/Contents/Resources/"
ditto resources/trackerslist "$app/Contents/Resources/trackerslist"
cp vendor/tracker-comms/LICENSE-APACHE "$app/Contents/Resources/tracker-comms-LICENSE.txt"
cp vendor/tracker-comms/README.md "$app/Contents/Resources/tracker-comms-README.md"
# Omit the linker's debug map, which records absolute paths to the Rust archive.
swiftc -sdk "$SDKROOT" -target "$target" -O -parse-as-library -whole-module-optimization \
    -file-prefix-map "$PWD=." -Xlinker -S \
    -import-objc-header macos/Bridge.h macos/*.swift ${extra[@]+"${extra[@]}"} \
    target/release/libhf_torrent.a -framework Security -framework SystemConfiguration \
    -Xlinker -dead_strip -o "$app/Contents/MacOS/$name"
scripts/check-build-paths.sh "$app/Contents/MacOS/$name"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
printf '%s\n' "$PWD/$app"
if [[ "${1:-}" != "--qa" ]]; then
    ditto -c -k --norsrc --keepParent "$app" "dist/HF-Torrent-$(uname -m).zip"
fi
