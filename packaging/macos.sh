#!/bin/sh
# Makes dist/Rosebush.app, and a zip file of it, for Intel and Apple chips.
# Usage: packaging/macos.sh [Rust target...], by default both.
set -eu
cd "$(dirname "$0")/.."
[ $# -gt 0 ] || set -- aarch64-apple-darwin x86_64-apple-darwin
export MACOSX_DEPLOYMENT_TARGET=11.0
# Apple wants numbers only.
version=$(packaging/version.sh | sed 's/[^0-9.].*//')
app=dist/Rosebush.app
rm -rf "$app" dist/Rosebush-macos.zip
# src/main.rs looks for the service in libexec.
mkdir -p "$app/Contents/MacOS" "$app/Contents/libexec" "$app/Contents/Resources"
for target in "$@"; do cargo build --release -p rosebud -p rosebush --target "$target"; done
combine() {
    name=$1 folder=$2
    shift 2
    files=
    for target in "$@"; do files="$files target/$target/release/$name"; done
    # Not quoted, to be several words.
    lipo -create $files -output "$app/Contents/$folder/$name"
}
combine rosebud MacOS "$@"
combine rosebush libexec "$@"
cp assets/app/rosebush.icns "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<END
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>dev.rosebush.app</string>
    <key>CFBundleName</key><string>Rosebush</string>
    <key>CFBundleExecutable</key><string>rosebud</string>
    <key>CFBundleIconFile</key><string>rosebush</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>Rosebush listens for the wake word and sends your requests to Home Assistant.</string>
    <key>NSLocalNetworkUsageDescription</key><string>Rosebush connects to Home Assistant and to music servers in your network.</string>
</dict>
</plist>
END
# Without a certificate from Apple. Apple chips refuse programs without any signature.
codesign --force --sign - "$app/Contents/libexec/rosebush"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
ditto -c -k --keepParent "$app" dist/Rosebush-macos.zip
