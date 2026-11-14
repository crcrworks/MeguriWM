#!/bin/sh
# Builds the E2E fixture as an unsigned-identity (ad hoc) app bundle.
# Usage: tools/fixture/build.sh [output-dir]   (default: target/fixture)
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-"$root/target/fixture"}
app="$out/MeguriFixture.app"
mkdir -p "$app/Contents/MacOS"
xcrun clang -O2 -fobjc-arc -Wall -Wextra -Werror "$root/tools/fixture/fixture.m" -framework Cocoa \
    -o "$app/Contents/MacOS/MeguriFixture"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.meguri.fixture</string>
<key>CFBundleName</key><string>MeguriFixture</string>
<key>CFBundleExecutable</key><string>MeguriFixture</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
if ! out=$(codesign --force --sign - "$app" 2>&1); then
    echo "$out" >&2
    exit 1
fi
echo "$app"
