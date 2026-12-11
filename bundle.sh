#!/bin/sh
# Builds Gerb in release mode and wraps the binary in a Gerb.app bundle,
# which is what makes macOS treat it as a real app (Dock icon, app name).
set -e
cd "$(dirname "$0")"
cargo build --release
# APP=... builds somewhere else, such as scripts/check.sh's copy, so the
# Gerb in use is left alone.
APP=${APP:-target/Gerb.app}
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/gerb "$APP/Contents/MacOS/Gerb"

# The app draws its own icon; sips and iconutil turn it into the sizes macOS wants.
ICONS=target/Gerb.iconset
rm -rf "$ICONS" && mkdir -p "$ICONS" "$APP/Contents/Resources"
target/release/gerb --icon target/icon.png
for size in 16 32 128 256 512; do
    sips -z $size $size target/icon.png --out "$ICONS/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) target/icon.png --out "$ICONS/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONS" -o "$APP/Contents/Resources/Gerb.icns"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Gerb</string>
    <key>CFBundleDisplayName</key><string>Gerb</string>
    <key>CFBundleIdentifier</key><string>com.freddyrosa16.gerb</string>
    <key>CFBundleIconFile</key><string>Gerb</string>
    <key>CFBundleExecutable</key><string>Gerb</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
echo "Built $APP"
