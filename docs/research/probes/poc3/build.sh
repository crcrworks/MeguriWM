#!/bin/sh
set -eu
cd "$(dirname "$0")"
P3_OUT=${1:-/tmp/mg-p3}
mkdir -p "$P3_OUT"
xcrun clang -O2 -arch arm64e ../poc1/loader.m -framework Cocoa -o "$P3_OUT/loader"
xcrun clang -O2 -fobjc-arc -arch arm64e -dynamiclib payload.m -framework Cocoa -F/System/Library/PrivateFrameworks -framework SkyLight -o "$P3_OUT/payload.dylib"
xcrun clang -O2 -fobjc-arc fixture.m -framework Cocoa -framework ApplicationServices -F/System/Library/PrivateFrameworks -framework SkyLight -o "$P3_OUT/fixture"
for name in A B; do
    mkdir -p "$P3_OUT/MeguriP3$name.app/Contents/MacOS"
    cp "$P3_OUT/fixture" "$P3_OUT/MeguriP3$name.app/Contents/MacOS/MeguriP3$name"
    cat > "$P3_OUT/MeguriP3$name.app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.meguri.poc3.$name</string><key>CFBundleName</key><string>MeguriP3$name</string><key>CFBundleExecutable</key><string>MeguriP3$name</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>
PLIST
    codesign --force --sign - "$P3_OUT/MeguriP3$name.app"
done
for source in monitor action order inspect; do
    xcrun clang -O2 -fobjc-arc "$source.m" -framework Cocoa -framework ApplicationServices -framework Carbon -F/System/Library/PrivateFrameworks -framework SkyLight -o "$P3_OUT/$source"
done
codesign --force --sign - "$P3_OUT/loader" "$P3_OUT/payload.dylib"
