#!/bin/sh
set -eu
cd "$(dirname "$0")"
P5_OUT=${1:-/tmp/mg-p5}
mkdir -p "$P5_OUT/MeguriP5.app/Contents/MacOS"
for name in tap fixture stimulate; do
    xcrun clang -O2 -fobjc-arc "$name.m" -framework Cocoa -framework ApplicationServices -framework Carbon -o "$P5_OUT/$name"
done
cp "$P5_OUT/fixture" "$P5_OUT/MeguriP5.app/Contents/MacOS/MeguriP5"
cat > "$P5_OUT/MeguriP5.app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.meguri.poc5.fixture</string><key>CFBundleName</key><string>MeguriP5</string><key>CFBundleExecutable</key><string>MeguriP5</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>
PLIST
codesign --force --sign - "$P5_OUT/MeguriP5.app" "$P5_OUT/tap" "$P5_OUT/stimulate"
