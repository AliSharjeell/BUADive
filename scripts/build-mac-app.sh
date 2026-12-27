#!/bin/sh
# Builds target/release/BUA Dive.app, signed for this Mac only.
set -eu
cd "$(dirname "$0")/.."
host="$(uname -m | sed 's/arm64/aarch64/')-apple-darwin"
cargo "+1.99.1-$host" build --locked --release -p buadive-app "$@"

out="${CARGO_TARGET_DIR:-target}/release"
app="$out/BUA Dive.app"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$out/buadive" "$app/Contents/MacOS/buadive"

icons=$(mktemp -d)
trap 'rm -rf "$icons"' EXIT
mkdir "$icons/icon.iconset"
for size in 16 32 128 256 512; do
    sips -z $size $size assets/logo.png --out "$icons/icon.iconset/icon_${size}x$size.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) assets/logo.png --out "$icons/icon.iconset/icon_${size}x$size@2x.png" >/dev/null
done
iconutil -c icns "$icons/icon.iconset" -o "$app/Contents/Resources/icon.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleIdentifier</key><string>com.buadive.companion</string>
    <key>CFBundleName</key><string>BUA Dive</string>
    <key>CFBundleExecutable</key><string>buadive</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>BUA Dive listens for your spoken commands and transcribes them on this Mac.</string>
</dict></plist>
PLIST
codesign --force --sign - --identifier com.buadive.companion "$app"
echo "Built $app"
