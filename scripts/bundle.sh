#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
cargo build --locked --target-dir target

app="target/Interview Assist.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 target/debug/interview-assist "$app/Contents/MacOS/Interview Assist"
install -m 644 assets/fonts/OFL.txt "$app/Contents/Resources/Geist-OFL.txt"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>Interview Assist</string>
    <key>CFBundleIdentifier</key>
    <string>local.interview-assist.preview</string>
    <key>CFBundleName</key>
    <string>Interview Assist</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>NSAudioCaptureUsageDescription</key>
    <string>Interview Assist captures selected system playback audio only when you click Listen or trigger the shortcut. It never opens the microphone.</string>
</dict>
</plist>
PLIST
codesign --force --sign - "$app"
printf '%s\n' "$app"
