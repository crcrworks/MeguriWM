#!/usr/bin/env python3
"""End-to-end check of the opacity of focused and other windows.

Runs `meguriwm run --manage dev.meguri.fixture` confined to a rectangle in the
bottom-right corner of the test display, as tile_e2e.py does, with the built-in
config plus `decoration.active_opacity = ACTIVE`, `decoration.inactive_opacity =
INACTIVE`, and workspace switches that fade (`style = "fade"`). The fixture's
`commands` scenario opens its windows: A and B on workspace 1, C on workspace 2.

No getter returns a window's system alpha (`SLSGetWindowAlpha` reads the one its app
sets, 1 here), but a picture of the window (`SLSHWCaptureWindowList`, as the
stand-ins take one) has it in: the fixture's windows are opaque, so the alpha of the
pixel in the middle of the picture is the system alpha. A picture takes a few
milliseconds. A window parked in its corner (mostly off the display) reads about 0.63
of its alpha in a picture (also at alpha 1), so only windows on screen are checked
at rest. Checks:
- windows opened while another app is in front rest at INACTIVE;
- focusing A (which activates the fixture) takes it to ACTIVE, the others stay; the
  change fades (`fadeSwitch`, 800 ms by default): sampled meanwhile, A only grows
  more opaque and shows alphas between the two, and B only ever fades;
- fading switches back and forth (--switches), where the focus moves to the window
  coming in while it fades in: sampled as fast as pictures go, the window coming in
  only ever grows more opaque and never past ACTIVE (an alpha set at once while it
  fades would show until the next frame), the one going out only ever fades until it
  is gone, and once a switch is over, the focused window rests at ACTIVE and the
  other on screen at INACTIVE;
- once meguriwm stops (SIGTERM), every fixture window is back at 1.
Focusing activates the fixture, which takes focus from the app you are using. Other
windows are not read. Prints the alphas sampled during the first switch.

Needs the Dock bridge of this build (`meguriwm dock inject`), and Screen Recording
access for the terminal (for the pictures).
Usage: tools/fixture/opacity_e2e.py [--switches N] [--log PATH]
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import ctypes
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

from display import test_display
from tile_e2e import (AREA_H, AREA_W, BUNDLE, CF, CONFIG, FIXTURE, LOOK_S, MARGIN, MEGURIWM,
                      SETTLE_S, SKY, STATE, Lines, bounds, debug_windows, natural,
                      transform)

ACTIVE, INACTIVE = 0.9, 0.6
# How far a sample may be off: alphas are read back as bytes.
EPS = 1.5 / 255
# The fade of a switch takes 800 ms (speed 8).
FADE_S = 0.8
SETTINGS = f"""
hl.config({{ decoration = {{ active_opacity = {ACTIVE}, inactive_opacity = {INACTIVE} }} }})
hl.animation({{ leaf = "workspaces", enabled = true, speed = 8, bezier = "default", style = "fade" }})
"""

SKY.SLSHWCaptureWindowList.argtypes = [ctypes.c_int, ctypes.POINTER(ctypes.c_uint32),
                                       ctypes.c_int, ctypes.c_uint32]
SKY.SLSHWCaptureWindowList.restype = ctypes.c_void_p
CG = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
CG.CGPreflightScreenCaptureAccess.restype = ctypes.c_bool
for name in ("CGImageGetWidth", "CGImageGetHeight", "CGImageGetBytesPerRow",
             "CGImageGetBitsPerPixel"):
    getattr(CG, name).argtypes = [ctypes.c_void_p]
    getattr(CG, name).restype = ctypes.c_size_t
CG.CGImageGetBitmapInfo.argtypes = [ctypes.c_void_p]
CG.CGImageGetBitmapInfo.restype = ctypes.c_uint32
CG.CGImageGetDataProvider.argtypes = [ctypes.c_void_p]
CG.CGImageGetDataProvider.restype = ctypes.c_void_p
CG.CGDataProviderCopyData.argtypes = [ctypes.c_void_p]
CG.CGDataProviderCopyData.restype = ctypes.c_void_p
CF.CFDataGetBytePtr.argtypes = [ctypes.c_void_p]
CF.CFDataGetBytePtr.restype = ctypes.POINTER(ctypes.c_uint8)
CF.CFDataGetLength.argtypes = [ctypes.c_void_p]
CF.CFDataGetLength.restype = ctypes.c_long
# As meguri_sys::overlay::capture takes it.
CAPTURE_OPTIONS = (1 << 11) | (1 << 8)
# kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst: B, G, R, A in memory.
BGRA = 0x2002


def alpha(wid):
    """The system alpha of `wid`, from the pixel in the middle of a picture of it, or
    None."""
    w = ctypes.c_uint32(wid)
    images = SKY.SLSHWCaptureWindowList(SKY.SLSMainConnectionID(), ctypes.byref(w), 1,
                                        CAPTURE_OPTIONS)
    if not images:
        return None
    try:
        if CF.CFArrayGetCount(images) < 1:
            return None
        image = CF.CFArrayGetValueAtIndex(images, 0)
        if CG.CGImageGetBitmapInfo(image) != BGRA or CG.CGImageGetBitsPerPixel(image) != 32:
            return None
        data = CG.CGDataProviderCopyData(CG.CGImageGetDataProvider(image))
        if not data:
            return None
        try:
            at = (CG.CGImageGetBytesPerRow(image) * (CG.CGImageGetHeight(image) // 2)
                  + CG.CGImageGetWidth(image) // 2 * 4 + 3)
            if at >= CF.CFDataGetLength(data):
                return None
            return CF.CFDataGetBytePtr(data)[at] / 255
        finally:
            CF.CFRelease(data)
    finally:
        CF.CFRelease(images)


def monotonic(values, rising):
    """Whether `values` never go the wrong way by more than EPS."""
    return all((b >= a - EPS) if rising else (b <= a + EPS) for a, b in zip(values, values[1:]))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--switches", type=int, default=6, help="fading switches to make")
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")
    if not CG.CGPreflightScreenCaptureAccess():
        sys.exit("no Screen Recording access for the pictures that read alphas")

    config = STATE.parent / "opacity.lua"
    config.write_text(CONFIG.read_text() + SETTINGS)
    _, (vx, vy, vw, vh) = test_display(debug_windows())
    area = (vx + vw - AREA_W - MARGIN, vy + vh - AREA_H - MARGIN, AREA_W, AREA_H)
    pointer = (area[0] + area[2] - 1, area[1] + area[3] - 1)
    wm = subprocess.Popen(
        [MEGURIWM, "run", "--manage", BUNDLE, "--area", ",".join(map(str, area)),
         "--pointer", ",".join(map(str, pointer)),
         "--config", str(config), "--state", str(STATE), "--no-restore",
         "--no-keys", "--commands-stdin", "--redact"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = Lines(wm.stdout), Lines(wm.stderr)
    checks = []
    wid = {}
    fx = fx_out = None

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))
        return bool(ok)

    def command(line):
        wm.stdin.write(line + "\n")
        wm.stdin.flush()

    def send(line):
        fx.stdin.write(line + "\n")
        fx.stdin.flush()

    def open_window(name):
        mark = len(fx_out.lines)
        send(f"open {name}")
        m = fx_out.wait_for(rf" create {name} wid=(\d+) ", 3, mark)
        if not m:
            sys.exit(f"fixture window {name} did not open")
        wid[name] = int(m[1])

    def settle():
        time.sleep(SETTLE_S)
        deadline = time.monotonic() + LOOK_S
        while time.monotonic() < deadline:
            if all(natural(transform(w), bounds(w)) for w in wid.values()):
                break
            time.sleep(0.02)

    def alphas_become(name, want, timeout=1.0):
        """Within `timeout`, the alphas of the windows named are `want`."""
        deadline = time.monotonic() + timeout
        while True:
            have = {n: alpha(wid[n]) for n in want}
            if all(have[n] is not None and abs(have[n] - a) <= EPS for n, a in want.items()):
                return check(name, True)
            if time.monotonic() >= deadline:
                return check(name, False, ", ".join(f"{n}={have[n]}" for n in want))
            time.sleep(0.01)

    def switch(n, to, incoming, outgoing):
        """Switches to workspace `to`, sampling the windows coming in and going out;
        returns the samples of the one coming in."""
        samples = {incoming: [], outgoing: []}
        stop = threading.Event()

        def sample():
            while not stop.is_set():
                for w in samples:
                    if (a := alpha(wid[w])) is not None:
                        samples[w].append(a)

        sampler = threading.Thread(target=sample)
        sampler.start()
        command(f"workspace {to}")
        time.sleep(FADE_S + 0.4)
        stop.set()
        sampler.join()
        come, gone_out = samples[incoming], samples[outgoing]
        # Gone out, it then rests in its corner: up to the first time it is gone.
        gone = next((i for i, a in enumerate(gone_out) if a <= EPS), len(gone_out))
        what = f"switch {n + 1} to workspace {to}"
        check(f"{what}: {incoming}, coming in and focused, only grows more opaque",
              come and monotonic(come, True),
              " ".join(f"{a:.2f}" for a in come))
        check(f"{what}: {incoming} never goes past the active opacity",
              come and max(come) <= ACTIVE + EPS, f"max {max(come) if come else None}")
        check(f"{what}: {outgoing}, going out, only fades until it is gone",
              gone < len(gone_out) and monotonic(gone_out[:gone + 1], False),
              " ".join(f"{a:.2f}" for a in gone_out))
        return come

    try:
        if not out.wait_for(r"synced after", 10):
            sys.exit("meguriwm did not start")
        fx = subprocess.Popen([FIXTURE, "--scenario", "commands"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
        fx_out = Lines(fx.stdout)
        if not fx_out.wait_for(r"pid=(\d+)", 5):
            sys.exit("the fixture did not start")

        # Opened while another app is in front: none is focused.
        for n in "ABC":
            open_window(n)
        settle()
        command(f"movetoworkspacesilent 2 {wid['C']}")
        settle()
        alphas_become("windows opened behind another app rest at the inactive opacity",
                      {"A": INACTIVE, "B": INACTIVE})

        # Focusing A activates the fixture; its alpha fades there.
        samples = {"A": [], "B": []}
        stop = threading.Event()

        def sample_focus():
            while not stop.is_set():
                for w in samples:
                    if (a := alpha(wid[w])) is not None:
                        samples[w].append(a)

        sampler = threading.Thread(target=sample_focus)
        sampler.start()
        command(f"focus left {wid['B']}")
        time.sleep(FADE_S + 0.3)
        stop.set()
        sampler.join()
        a_s = samples["A"]
        check("focused, A only grows more opaque", a_s and monotonic(a_s, True),
              " ".join(f"{a:.2f}" for a in a_s))
        check("focused, A fades: it shows alphas between the two",
              any(INACTIVE + 3 * EPS < a < ACTIVE - 3 * EPS for a in a_s),
              " ".join(f"{a:.2f}" for a in a_s))
        check("B, not focused, never grows more opaque",
              samples["B"] and monotonic(samples["B"], False))
        alphas_become("the focused window goes to the active opacity, the other stays",
                      {"A": ACTIVE, "B": INACTIVE})

        # Fading switches: the window coming in is focused as it fades in.
        first = None
        for n in range(args.switches):
            if n % 2 == 0:
                come = switch(n, 2, "C", "A")
                alphas_become(f"switch {n + 1}: C rests at the active opacity",
                              {"C": ACTIVE})
            else:
                come = switch(n, 1, "A", "C")
                alphas_become(f"switch {n + 1}: A rests at the active opacity, B at the "
                              "inactive", {"A": ACTIVE, "B": INACTIVE})
            first = first or come
        if first:
            step = max(1, len(first) // 16)
            print(f"C during the first switch ({len(first)} samples): "
                  + " ".join(f"{a:.2f}" for a in first[::step]))

        # Stopping gives every window 1 back, the parked ones too.
        wm.terminate()
        wm.wait(timeout=5)
        check("meguriwm exits with the signal's status", wm.returncode == 128 + signal.SIGTERM,
              f"status {wm.returncode}")
        alphas_become("once meguriwm stops, every window is back at 1",
                      {"A": 1.0, "B": 1.0, "C": 1.0})
    finally:
        if fx and fx.poll() is None:
            send("quit")
            try:
                fx.wait(timeout=5)
            except subprocess.TimeoutExpired:
                fx.terminate()
        if wm.poll() is None:
            wm.terminate()
            wm.wait(timeout=5)

    if args.log:
        args.log.write_text("\n".join(out.lines) + "\n")
    # meguriwm names the config it runs at start: not a warning.
    warnings = [l for l in err.lines
                if not (l.startswith("meguriwm: config: ") and l.endswith(config.name))]
    check("no warnings on stderr", not warnings)
    failed = 0
    for name, ok, detail in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    for line in warnings:
        print(f"  stderr: {line}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
