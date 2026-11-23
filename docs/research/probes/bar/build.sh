#!/bin/sh
# Builds the meguribar AppKit probe. Nothing is run here.
# Usage: sh docs/research/probes/bar/build.sh [out-dir]   (default /tmp/mg-bar)
set -eu
cd "$(dirname "$0")"
OUT=${1:-/tmp/mg-bar}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
# xcrun clang, not Nix's. Public frameworks only: no SkyLight, nothing private.
# ScreenCaptureKit, ImageIO and UniformTypeIdentifiers are for the probe's own pixel
# check (a capture that holds only the probe's windows); the bar does not need them.
xcrun clang -O2 -mmacosx-version-min=26.0 -fobjc-arc -Wall -Wextra -Werror probe.m \
    -framework Cocoa -framework QuartzCore -framework CoreText -framework CoreGraphics \
    -framework ScreenCaptureKit -framework ImageIO -framework UniformTypeIdentifiers \
    -o "$OUT/probe"
codesign --force --sign - "$OUT/probe"
echo "$OUT/probe"
