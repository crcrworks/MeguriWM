#!/bin/sh
set -eu
cd "$(dirname "$0")"
POC_OUT=${1:-/tmp/mg-p1}
mkdir -p "$POC_OUT"
POC_OUT=$(cd "$POC_OUT" && pwd)
xcrun clang -O2 -arch arm64e loader.m -framework Cocoa -o "$POC_OUT/loader"
xcrun clang -O2 -fobjc-arc -arch arm64e -dynamiclib payload.m -framework Cocoa -framework QuartzCore -F/System/Library/PrivateFrameworks -framework SkyLight -o "$POC_OUT/payload.dylib"
xcrun clang -O2 -fobjc-arc fixture.m -framework Cocoa -framework ApplicationServices -F/System/Library/PrivateFrameworks -framework SkyLight -o "$POC_OUT/fixture"
xcrun clang -O2 -fobjc-arc observe.m -framework Cocoa -framework ApplicationServices -F/System/Library/PrivateFrameworks -framework SkyLight -o "$POC_OUT/observe"
xcrun clang -O2 -fobjc-arc -DPOC_BORDERLESS fixture.m -framework Cocoa -framework ApplicationServices -F/System/Library/PrivateFrameworks -framework SkyLight -o "$POC_OUT/fixture-borderless"
xcrun clang -O2 -fobjc-arc -dynamiclib shadow-schema.m -framework Cocoa -F/System/Library/PrivateFrameworks -framework SkyLight -o "$POC_OUT/shadow-schema.dylib"
xcrun clang -O2 -fobjc-arc -c displaylink.m -o "$POC_OUT/displaylink.o"
rustc -O --edition 2024 client.rs -o "$POC_OUT/client" -C "link-arg=$POC_OUT/displaylink.o" -l framework=Cocoa -l framework=QuartzCore -l framework=ApplicationServices -L framework=/System/Library/PrivateFrameworks -l framework=SkyLight
codesign --force --sign - "$POC_OUT/loader" "$POC_OUT/payload.dylib" "$POC_OUT/fixture" "$POC_OUT/client"
