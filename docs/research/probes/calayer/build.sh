#!/bin/sh
# Builds the CALayer overlay probe. Nothing is run here.
# Usage: sh docs/research/probes/calayer/build.sh [out-dir]   (default /tmp/mg-calayer)
set -eu
cd "$(dirname "$0")"
OUT=${1:-/tmp/mg-calayer}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
# xcrun clang, not Nix's. SkyLight is linked for the calls MeguriWM already makes;
# everything new is dlsym'd.
xcrun clang -O2 -fobjc-arc -Wall -Wextra -Werror calayer.m \
    -framework Cocoa -framework ApplicationServices -framework QuartzCore -framework IOSurface \
    -framework ImageIO -framework UniformTypeIdentifiers \
    -F/System/Library/PrivateFrameworks -framework SkyLight -o "$OUT/calayer"
codesign --force --sign - "$OUT/calayer"
echo "$OUT/calayer"
