#!/bin/sh
# Builds the resize-clip probe. Nothing is injected or run here.
# Usage: sh docs/research/probes/resize-clip/build.sh [out-dir]   (default /tmp/mg-clip)
set -eu
cd "$(dirname "$0")"
OUT=${1:-/tmp/mg-clip}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
WARN="-Wall -Wextra -Werror"
SKY="-F/System/Library/PrivateFrameworks -framework SkyLight"
# loader.m is PoC 1's (yabai-derived) file, kept byte-for-byte: built with PoC 1's flags.
xcrun clang -O2 -arch arm64e loader.m -framework Cocoa -o "$OUT/loader"
# Same flags as PoC 1's payload, plus warnings. Every SkyLight symbol is dlsym'd, so
# SkyLight is not linked.
xcrun clang -O2 -fobjc-arc -arch arm64e -dynamiclib $WARN payload.m \
    -framework Foundation -framework QuartzCore -framework CoreGraphics -o "$OUT/payload.dylib"
xcrun clang -O2 -fobjc-arc $WARN fixture.m -framework Cocoa -o "$OUT/meguri-clip-fixture"
xcrun clang -O2 -fobjc-arc $WARN tool.m -framework Cocoa -framework ApplicationServices \
    -framework CoreMedia -framework CoreVideo -framework ScreenCaptureKit -framework ImageIO \
    -framework UniformTypeIdentifiers $SKY -o "$OUT/tool"
codesign --force --sign - "$OUT/loader" "$OUT/payload.dylib" "$OUT/meguri-clip-fixture" "$OUT/tool"
# The payload must export nothing but its constructor's image: no symbol may collide
# with Dock or with MeguriWM's bridge.
exported=$(nm -gU "$OUT/payload.dylib" | awk '{print $3}' | grep -v '^$' || true)
if [ -n "$exported" ]; then
    echo "payload exports symbols:" >&2
    echo "$exported" >&2
    exit 1
fi
lipo -archs "$OUT/payload.dylib" | grep -qw arm64e
# The Python mirror of protocol.h must have the same layout.
printf '#include <stdio.h>\n#include "protocol.h"\nint main(void){printf("MgcOp=%%zu MgcRequest=%%zu MgcResponse=%%zu\\n",sizeof(MgcOp),sizeof(MgcRequest),sizeof(MgcResponse));}\n' > "$OUT/sizes.c"
xcrun clang $WARN -I. "$OUT/sizes.c" -o "$OUT/sizes"
c_sizes=$("$OUT/sizes")
py_sizes=$(python3 run.py --abi-sizes)
if [ "$c_sizes" != "$py_sizes" ]; then
    echo "protocol mismatch: C $c_sizes, Python $py_sizes" >&2
    exit 1
fi
rm -f "$OUT/sizes.c" "$OUT/sizes"
python3 -m py_compile probe.py run.py verify.py
rm -rf __pycache__
echo "$OUT"
