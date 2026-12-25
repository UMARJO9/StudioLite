#!/bin/sh
# Builds StudioLite.app and a .dmg with it into target/package. Run on macOS.
# With `universal`, the program is for both Apple Silicon and Intel.
set -eu
cd "$(dirname "$0")"

target="${CARGO_TARGET_DIR:-target}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
out=target/package
app="$out/StudioLite.app"

if [ "${1:-}" = universal ]; then
    programs=
    for arch in aarch64 x86_64; do
        cargo build --release --locked --target "$arch-apple-darwin"
        programs="$programs $target/$arch-apple-darwin/release/StudioLite"
    done
    mkdir -p "$target/release"
    # shellcheck disable=SC2086
    lipo -create -output "$target/release/StudioLite" $programs
else
    cargo build --release --locked
fi
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$target/release/StudioLite" "$app/Contents/MacOS/StudioLite"
cp assets/icon/icon.icns "$app/Contents/Resources/icon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>StudioLite</string>
    <key>CFBundleDisplayName</key><string>StudioLite</string>
    <key>CFBundleIdentifier</key><string>com.mehvar.studiolite.native</string>
    <key>CFBundleExecutable</key><string>StudioLite</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
# Without a developer certificate: enough for the computer it is built on.
codesign --force --sign - "$app"

dmg="$out/StudioLite-$version.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname StudioLite -srcfolder "$app" -ov -format UDZO "$dmg"
echo "$app"
echo "$dmg"
