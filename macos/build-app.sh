#!/bin/sh
# Builds "BUA Dive.app" in macos/dist.
set -eu
cd "$(dirname "$0")"
cargo build --release
app="dist/BUA Dive.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" target/icon.iconset
swiftc -O -parse-as-library app/*.swift -o "$app/Contents/MacOS/BUADive"
cp target/release/buadive-mac "$app/Contents/Resources/"
sips -Z 256 ../assets/logo.png --out "$app/Contents/Resources/logo.png" >/dev/null
for size in 16 32 128 256 512; do
    sips -Z "$size" ../assets/logo.png --out "target/icon.iconset/icon_${size}x${size}.png" >/dev/null
    sips -Z $((size * 2)) ../assets/logo.png --out "target/icon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns target/icon.iconset -o "$app/Contents/Resources/AppIcon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>BUA Dive</string>
  <key>CFBundleIdentifier</key><string>dev.local.buadive-mac</string>
  <key>CFBundleExecutable</key><string>BUADive</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>BUA Dive listens when you press Voice, to take your task.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>BUA Dive turns your speech into a task, on this Mac.</string>
</dict></plist>
PLIST
# Ad-hoc signature: macOS asks for the permissions again after each rebuild.
codesign --force --sign - "$app/Contents/Resources/buadive-mac"
codesign --force --sign - "$app"
echo "Built $PWD/$app"
