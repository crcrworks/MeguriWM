#!/usr/bin/env python3
"""End-to-end check of tiling with the self-driven fixture.

Runs `meguriwm run --manage dev.meguri.fixture` confined to a rectangle in the
bottom-right corner of the test display (--area), then the fixture's `tile`
script, and after each step compares the frames AppKit reports for the fixture's
windows (SIGUSR1) with the dwindle layout expected in that rectangle. Then it drives
swap, float, resize and resize drags (as Option + the right mouse button sends them)
through the command input, and, with --focus, move drags (as Option + the left
button sends them). Windows animate (their look moves through their
WindowServer transform); while dragged, only their look follows the pointer, and the
release takes them there at once. Once each step's animations end, every fixture
window must be shown at its own frame again, which this reads with
SLSGetWindowTransform. --no-animations runs without them. --animations-off turns them
off in the config instead: windows move at once, but drags still only move their
look, and the release takes them there at once; a window resized is shown at its
target at once too, as after a drag, until it gets there. Only the fixture's windows
move, which it checks on its own: the frames of every other window (read through
`debug windows`, kept in memory, never printed) must be the same before and after.
No window is focused unless --focus is given (focusing activates the fixture, which
takes focus from the app you are using; a move drag focuses the window it picks up,
which must then be in front of the fixture's other windows). --focus also moves the
pointer over the fixture's windows for a moment, to check that the window under it
is the fixture's window and not its border (which would take the clicks), and clicks
the floating window twice where only it is under the pointer, without moving it:
WindowServer brings a clicked window to the front itself, and its border must stay
right above it from the press until 300 ms after the release. A click after which
the window sits where it did, between the same windows (it was in front already), is
skipped (and says so): it checks nothing.

Tiles go behind every window of an app out of scope (their WindowServer sublevel is
below the default), and only the fixture is in scope here: where another app's
window overlaps the area, a press or the pointer finds that window, not a tile. The
steps that press tiles or point at them are then skipped (and say so); move the
other windows off the bottom-right corner of the test display to run them.

Then it switches workspaces: the windows of a hidden workspace must be parked with
their top-left point in the bottom-right corner of the test display (one point
across left on it, at their own size), and stay there; with animations, a window
of each switch must be seen shown away from its bounds on the way, as for the steps
that move tiles (a slide of Hyprland's `workspaces` animations; where it is shown on
the way is not checked); showing it again,
and moving a window to another workspace, must put every window where its workspace
has it. A window moved to a special workspace opens it over the workspace shown,
which stays (its window in front of theirs); closing it parks its window, and
moving its last window back closes it. With animations, its window must be seen on
its way as it closes and opens again (the `specialWorkspace` animations). Last, it stops meguriwm (SIGTERM) with every
window parked, and the parked windows must be back where their workspace has them.

Tiles keep their border inside their share of the layout. After each step, every
fixture window on screen must have exactly one border window of meguriwm's around
it (its frame grown by the border width), stacked right above it at alpha 1 (a
border hidden with its window is at alpha 0, and must be back at 1); while a window
moves, a border window must be shown around its look; once meguriwm exits, its border
windows must be gone. Other windows are read for their ids and owners only.
--no-borders runs without borders (and checks there are none).

Needs the Dock bridge of this build: `meguriwm dock inject`.
Usage: tools/fixture/tile_e2e.py [--step-ms N] [--no-animations | --animations-off]
                                 [--no-borders] [--focus] [--spring] [--log PATH]
--spring moves windows and switches workspaces along Hyprland's example spring.
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import atexit
import ctypes
import math
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from display import displays, test_display

ROOT = Path(__file__).resolve().parents[2]
MEGURIWM = ROOT / "target/debug/meguriwm"
# The built-in config, named so that a config of your own does not change the gaps
# and borders this expects.
CONFIG = ROOT / "crates/meguriwm/src/config/default.lua"
# --spring: Hyprland's example spring, which overshoots, for the moves and switches.
SPRING = """
hl.curve("easy", { type = "spring", mass = 1, stiffness = 238.1191, damping = 24.21279333 })
hl.animation({ leaf = "windowsMove", enabled = true, speed = 4, spring = "easy" })
hl.animation({ leaf = "workspaces", enabled = true, speed = 4, spring = "easy" })
"""
# --animations-off: no animations, but drags are still shown by transforms.
ANIMATIONS_OFF = """
hl.config({ animations = { enabled = false } })
"""
# The session is saved here rather than in yours, and not taken up: a run starts afresh
# and leaves your saved workspaces alone.
STATE = Path(tempfile.mkdtemp(prefix="meguriwm-e2e-")) / "session"
atexit.register(shutil.rmtree, STATE.parent, ignore_errors=True)
FIXTURE = ROOT / "target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture"
BUNDLE = "dev.meguri.fixture"
# The layout rectangle, gaps as in meguri_core::Gaps::default(), and the border width
# of meguri_core::Style::default().
AREA_W, AREA_H, MARGIN = 700, 500, 20
OUTER, INNER = 20, 5
# Points a `resize` command moves a divider by (or grows a floating window by).
RESIZE = 50
BORDER = 1
# How far an app may lift a parked window to keep its title bar on the screen (above
# the Dock, when it is at the bottom, also by its height).
LIFT = 64
# Time for a placement to land and the fixture to report it.
SETTLE_S = 0.6
# Animations take 800 ms from the send; time after SETTLE_S for them to end.
LOOK_S = 1.0
FRAME_BUDGET_MS = 1000 / 144


class CGAffineTransform(ctypes.Structure):
    _fields_ = [(n, ctypes.c_double) for n in ("a", "b", "c", "d", "tx", "ty")]


SKY = ctypes.CDLL("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight")
SKY.SLSMainConnectionID.restype = ctypes.c_int
SKY.SLSGetWindowTransform.argtypes = [ctypes.c_int, ctypes.c_uint32, ctypes.POINTER(CGAffineTransform)]
SKY.SLSGetWindowTransform.restype = ctypes.c_int
SKY.SLSGetWindowBounds.argtypes = [ctypes.c_int, ctypes.c_uint32, ctypes.POINTER(ctypes.c_double * 4)]
SKY.SLSGetWindowBounds.restype = ctypes.c_int
SKY.SLSGetWindowOwner.argtypes = [ctypes.c_int, ctypes.c_uint32, ctypes.POINTER(ctypes.c_int)]
SKY.SLSGetWindowOwner.restype = ctypes.c_int
SKY.SLSConnectionGetPID.argtypes = [ctypes.c_int, ctypes.POINTER(ctypes.c_int)]
SKY.SLSConnectionGetPID.restype = ctypes.c_int
SKY.SLSGetWindowAlpha.argtypes = [ctypes.c_int, ctypes.c_uint32, ctypes.POINTER(ctypes.c_float)]
SKY.SLSGetWindowAlpha.restype = ctypes.c_int
CF = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
CF.CFArrayGetCount.argtypes = [ctypes.c_void_p]
CF.CFArrayGetCount.restype = ctypes.c_long
CF.CFArrayGetValueAtIndex.argtypes = [ctypes.c_void_p, ctypes.c_long]
CF.CFArrayGetValueAtIndex.restype = ctypes.c_void_p
CF.CFRelease.argtypes = [ctypes.c_void_p]
CG = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
CG.CGWindowListCreate.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
CG.CGWindowListCreate.restype = ctypes.c_void_p


class CGPoint(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]


TAP_CALLBACK = ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32,
                                ctypes.c_void_p, ctypes.c_void_p)
CG.CGEventTapCreate.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32,
                                ctypes.c_uint64, TAP_CALLBACK, ctypes.c_void_p]
CG.CGEventTapCreate.restype = ctypes.c_void_p
CG.CGEventGetIntegerValueField.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
CG.CGEventGetIntegerValueField.restype = ctypes.c_int64
CG.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, CGPoint, ctypes.c_uint32]
CG.CGEventCreateMouseEvent.restype = ctypes.c_void_p
CG.CGEventCreate.argtypes = [ctypes.c_void_p]
CG.CGEventCreate.restype = ctypes.c_void_p
CG.CGEventGetLocation.argtypes = [ctypes.c_void_p]
CG.CGEventGetLocation.restype = CGPoint
CG.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
CG.CGWarpMouseCursorPosition.argtypes = [CGPoint]
CF.CFMachPortCreateRunLoopSource.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_long]
CF.CFMachPortCreateRunLoopSource.restype = ctypes.c_void_p
CF.CFRunLoopGetCurrent.restype = ctypes.c_void_p
CF.CFRunLoopAddSource.argtypes = [ctypes.c_void_p] * 3
CF.CFRunLoopRemoveSource.argtypes = [ctypes.c_void_p] * 3
CF.CFMachPortInvalidate.argtypes = [ctypes.c_void_p]
CF.CFRunLoopRunInMode.argtypes = [ctypes.c_void_p, ctypes.c_double, ctypes.c_bool]
LEFT_MOUSE_DOWN, LEFT_MOUSE_UP, MOUSE_MOVED = 1, 2, 5
# kCGMouseEventWindowUnderMousePointerThatCanHandleThisEvent is 92; this is the
# window under the pointer, which is what a click lands on.
WINDOW_UNDER_POINTER = 91


def windows_under(points):
    """The window WindowServer finds under each point, read from the mouse-moved events
    it annotates (a listen-only tap) while the pointer is moved there; the pointer goes
    back where it was. Nothing is clicked. None where no event came."""
    seen = []

    @TAP_CALLBACK
    def on_event(_proxy, kind, event, _info):
        if kind == MOUSE_MOVED:
            seen.append(CG.CGEventGetIntegerValueField(event, WINDOW_UNDER_POINTER))
        return event

    # Annotated session tap, head, listen-only.
    tap = CG.CGEventTapCreate(2, 0, 1, 1 << MOUSE_MOVED, on_event, None)
    if not tap:
        return [None] * len(points)
    mode = ctypes.c_void_p.in_dll(CF, "kCFRunLoopDefaultMode")
    source = CF.CFMachPortCreateRunLoopSource(None, tap, 0)
    loop = CF.CFRunLoopGetCurrent()
    CF.CFRunLoopAddSource(loop, source, mode)
    here = CG.CGEventCreate(None)
    origin = CG.CGEventGetLocation(here)
    CF.CFRelease(here)
    found = []
    try:
        for x, y in points:
            seen.clear()
            event = CG.CGEventCreateMouseEvent(None, MOUSE_MOVED, CGPoint(x, y), 0)
            CG.CGEventPost(0, event)
            CF.CFRelease(event)
            deadline = time.monotonic() + 0.3
            while not seen and time.monotonic() < deadline:
                CF.CFRunLoopRunInMode(mode, 0.02, False)
            found.append(seen[-1] if seen else None)
    finally:
        CG.CGWarpMouseCursorPosition(origin)
        CF.CFRunLoopRemoveSource(loop, source, mode)
        CF.CFMachPortInvalidate(tap)
        CF.CFRelease(source)
        CF.CFRelease(tap)
    return found


def transform(wid):
    """The transform WindowServer applies to `wid` (read-only), or None."""
    t = CGAffineTransform()
    if SKY.SLSGetWindowTransform(SKY.SLSMainConnectionID(), wid, ctypes.byref(t)):
        return None
    return (t.a, t.b, t.c, t.d, t.tx, t.ty)


def bounds(wid):
    """`wid`'s bounds as WindowServer has them (read-only), or None."""
    r = (ctypes.c_double * 4)()
    if SKY.SLSGetWindowBounds(SKY.SLSMainConnectionID(), wid, ctypes.byref(r)):
        return None
    return tuple(r)


def shown_elsewhere(wid):
    """Whether `wid` is shown away from its own bounds right now. The bounds are read
    on both sides of the transform; if they differ (the window moved in between), or
    a read fails, this says no: a transform is compared only with the bounds it was
    applied to."""
    before, t, after = bounds(wid), transform(wid), bounds(wid)
    if before is None or t is None or before != after:
        return False
    return not natural(t, before)


def on_screen():
    """Ids of the windows on screen, front to back (ids only)."""
    array = CG.CGWindowListCreate(1, 0)  # kCGWindowListOptionOnScreenOnly
    if not array:
        return []
    ids = [CF.CFArrayGetValueAtIndex(array, i) or 0 for i in range(CF.CFArrayGetCount(array))]
    CF.CFRelease(array)
    return ids


def listed():
    """Ids of every window WindowServer lists, on screen or not (ids only)."""
    array = CG.CGWindowListCreate(0, 0)  # kCGWindowListOptionAll
    if not array:
        return []
    ids = [CF.CFArrayGetValueAtIndex(array, i) or 0 for i in range(CF.CFArrayGetCount(array))]
    CF.CFRelease(array)
    return ids


def alpha(wid):
    """The alpha WindowServer composites `wid` with (read-only), or None."""
    a = ctypes.c_float()
    if SKY.SLSGetWindowAlpha(SKY.SLSMainConnectionID(), wid, ctypes.byref(a)):
        return None
    return a.value


def owner(wid):
    """The pid of the process whose connection owns `wid`, or None."""
    cid, pid = ctypes.c_int(), ctypes.c_int()
    if SKY.SLSGetWindowOwner(SKY.SLSMainConnectionID(), wid, ctypes.byref(cid)):
        return None
    if SKY.SLSConnectionGetPID(cid, ctypes.byref(pid)):
        return None
    return pid.value


def shrink(rect, by=BORDER):
    x, y, w, h = rect
    return (x + by, y + by, w - 2 * by, h - 2 * by)


def look(wid):
    """Where `wid` is shown and the size of its buffer: its bounds mapped through
    its transform, as (x, y, w, h) and (w, h); or None. Reads bounds on both sides
    of the transform so a move or resize in between does not mix two states."""
    before, t, after = bounds(wid), transform(wid), bounds(wid)
    if before is None or t is None or before != after or t[0] <= 0 or t[3] <= 0:
        return None
    a, _, _, d, tx, ty = t
    return (-tx / a, -ty / d, before[2] / a, before[3] / d), (before[2], before[3])


def look_elsewhere(wid):
    """`look(wid)` while `wid` is shown away from its own bounds, from one consistent
    bounds/transform read; else None."""
    before, t, after = bounds(wid), transform(wid), bounds(wid)
    if (before is None or t is None or before != after
            or natural(t, before) or t[0] <= 0 or t[3] <= 0):
        return None
    a, _, _, d, tx, ty = t
    return (-tx / a, -ty / d, before[2] / a, before[3] / d), (before[2], before[3])


def at_point_in(rect, frame):
    """Whether `rect` is a point at the centre of `frame`, where meguriwm hides a window
    under its stand-in (scaled by new/old size once the app resizes it)."""
    x, y, w, h = rect
    fx, fy, fw, fh = frame
    return (w <= 10 and h <= 10
            and abs(x - (fx + fw / 2 - 0.5)) <= 1
            and abs(y - (fy + fh / 2 - 0.5)) <= 1)


def natural(t, frame):
    """Whether `t` shows a window at its own `frame`: a translation by its origin."""
    if t is None or frame is None:
        return False
    a, b, c, d, tx, ty = t
    return (abs(a - 1) <= 1e-3 and abs(d - 1) <= 1e-3 and abs(b) <= 1e-3 and abs(c) <= 1e-3
            and abs(tx + frame[0]) <= 1 and abs(ty + frame[1]) <= 1)


class Lines:
    """Collects a pipe's lines on a background thread."""

    def __init__(self, pipe):
        self.lines = []
        self._cond = threading.Condition()
        threading.Thread(target=self._read, args=(pipe,), daemon=True).start()

    def _read(self, pipe):
        for line in pipe:
            with self._cond:
                self.lines.append(line.rstrip("\n"))
                self._cond.notify_all()

    def wait_for(self, pattern, timeout, after=0):
        """The first line from index `after` matching `pattern`, or None."""
        deadline = time.monotonic() + timeout
        with self._cond:
            while True:
                for line in self.lines[after:]:
                    if m := re.search(pattern, line):
                        return m
                left = deadline - time.monotonic()
                if left <= 0:
                    return None
                self._cond.wait(left)


def debug_windows():
    """`debug windows --redact` output. It names other apps: keep it in memory."""
    return subprocess.run(
        [MEGURIWM, "debug", "windows", "--redact"], capture_output=True, text=True, timeout=30
    ).stdout


def window_frames(out):
    """wid -> (pid, frame text) of every window in a `debug windows` listing."""
    return {
        int(m[1]): (int(m[2]), m[3])
        for m in re.finditer(r"^\s+(\d+)\s+(\d+)\s+.*?(\(-?[\d.]+,-?[\d.]+ [\d.]+x[\d.]+\))", out, re.M)
    }


def overlap(a, b):
    w = min(a[0] + a[2], b[0] + b[2]) - max(a[0], b[0])
    h = min(a[1] + a[3], b[1] + b[3]) - max(a[1], b[1])
    return max(w, 0) * max(h, 0)


def park(screen, visible, frame, others):
    """Where a window at `frame` is parked (meguri_core::workspace::park): its top-left
    point in the bottom-right corner of the display's bounds `screen`, unless another
    place reaches less onto the other displays (beside the display, at the top of its
    `visible` frame)."""
    sx, sy, sw, sh = screen
    w, h = frame[2], frame[3]
    right, left, bottom, top = sx + sw - 1, sx - w + 1, sy + sh - 1, visible[1]
    best = (right, bottom, w, h)
    least = sum(overlap(best, o) for o in others)
    for x, y in ((left, bottom), (right, top), (left, top)):
        if least <= 0:
            break
        r = (x, y, w, h)
        o = sum(overlap(r, b) for b in others)
        if o < least:
            best, least = r, o
    return best


def rounded(v):
    """Rounded half away from zero, as Rust's f64::round (for v >= 0)."""
    return math.floor(v + 0.5)


def split(box, shift=0):
    """The boxes of the two halves of `box`, along its longer side (Dwindle::layout);
    the first one `shift` points longer (its divider moved by a resize)."""
    x, y, w, h = box
    if w >= h:
        first = w * 0.5 + shift
        return (x, y, first, h), (x + first, y, w - first, h)
    first = h * 0.5 + shift
    return (x, y, w, first), (x, y + first, w, h - first)


def share(box, work):
    """What a window with this box gets in the area `work` (the layout area less the
    outer gap): its sides rounded, less the inner gap on the sides off the border of
    `work` (Hyprland's gaps_in)."""
    def gap(side, border):
        return 0 if abs(side - border) < 2 else INNER
    x, y, w, h = box
    wx, wy, ww, wh = work
    x0 = rounded(x) + gap(x, wx)
    y0 = rounded(y) + gap(y, wy)
    x1 = rounded(x + w) - gap(x + w, wx + ww)
    y1 = rounded(y + h) - gap(y + h, wy + wh)
    return (x0, y0, x1 - x0, y1 - y0)


def floated(tile, size):
    """Where a tile floats, as `Tiling::floated_frame` has it: at `size`, the size its
    app first gave it, about the centre of its tile; 10 points larger when that is
    within 5 points of the tile's size on both axes."""
    x, y, w, h = tile
    fw, fh = size
    if abs(fw - w) < 5 and abs(fh - h) < 5:
        fw, fh = fw + 10, fh + 10
    return (rounded(x + w / 2 - fw / 2), rounded(y + h / 2 - fh / 2), fw, fh)


def grown(rect, by):
    """A floating window resized by `by` about its centre, with room around it."""
    x, y, w, h = rect
    return (rounded(x - by / 2), rounded(y - by / 2), w + by, h + by)


class Fixture:
    def __init__(self, step_ms):
        self.proc = subprocess.Popen(
            [FIXTURE, "--scenario", "tile", "--hold", "--step-ms", str(step_ms)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        self.out = Lines(self.proc.stdout)
        self.pid = int(self.out.wait_for(r"pid=(\d+)", 5)[1])
        self.wid = {}

    def step(self, text, timeout):
        m = self.out.wait_for(rf"@[\d.]+s ({re.escape(text)})", timeout)
        if not m:
            sys.exit(f"fixture step {text!r} did not come")
        for name, wid in re.findall(r"create (\w) wid=(\d+)", "\n".join(self.out.lines)):
            self.wid[name] = int(wid)

    def send(self, line):
        """A command for the fixture (`open-fixed`, `destroy`)."""
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()

    def frames(self):
        """name -> (x, y, w, h) as AppKit has it now."""
        mark = len(self.out.lines)
        os.kill(self.pid, signal.SIGUSR1)
        expected = len(self.wid_alive())
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            found = {}
            for line in self.out.lines[mark:]:
                if m := re.search(r" frame (\w) wid=\d+ (-?[\d.]+),(-?[\d.]+) ([\d.]+)x([\d.]+)$", line):
                    found[m[1]] = tuple(float(m[i]) for i in range(2, 6))
            if len(found) >= expected:
                return found
            time.sleep(0.02)
        return found

    def wid_alive(self):
        gone = set(re.findall(r" destroy (\w)$", "\n".join(self.out.lines), re.M))
        return {n: w for n, w in self.wid.items() if n not in gone}


def same(a, b):
    return a is not None and b is not None and all(abs(p - q) <= 1 for p, q in zip(a, b))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--step-ms", type=int, default=1500)
    parser.add_argument("--no-animations", action="store_true", help="run meguriwm without them")
    parser.add_argument("--animations-off", action="store_true",
                        help="turn animations off in the config (drags keep transforms)")
    parser.add_argument("--no-borders", action="store_true", help="run meguriwm without them")
    parser.add_argument("--focus", action="store_true", help="also check focus commands")
    parser.add_argument("--spring", action="store_true",
                        help="move windows and switch workspaces along a spring")
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    if args.no_animations and args.animations_off:
        sys.exit("--no-animations and --animations-off do not go together")
    # Windows move with motions; drags are shown by transforms.
    motions = not args.no_animations and not args.animations_off
    transforms = not args.no_animations
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")

    before = debug_windows()
    others_before = window_frames(before)
    screen, (vx, vy, vw, vh) = test_display(before)
    others = [b for b, _ in displays(before).values() if b != screen]
    area = (vx + vw - AREA_W - MARGIN, vy + vh - AREA_H - MARGIN, AREA_W, AREA_H)
    inset = (area[0] + OUTER, area[1] + OUTER, area[2] - 2 * OUTER, area[3] - 2 * OUTER)
    left, right = split(inset)
    top_right, bottom_right = split(right)
    # The divider moved left by a resize: the second window grows.
    narrow_left, wide_right = split(inset, -RESIZE)
    left, right, top_right, bottom_right, narrow_left, wide_right = (
        share(b, inset) for b in (left, right, top_right, bottom_right, narrow_left, wide_right))
    # New windows split the tile nearest this point, and take its second half (right or
    # bottom): the point is in the bottom right corner of the area.
    pointer = (area[0] + area[2] - 1, area[1] + area[3] - 1)
    # What the tiles get: their share less the border.
    border = 0 if args.no_borders else BORDER
    inset, left, right, top_right, bottom_right, narrow_left, wide_right = (
        shrink(r, border)
        for r in (inset, left, right, top_right, bottom_right, narrow_left, wide_right))

    config = CONFIG
    if args.spring or args.animations_off:
        extra = (SPRING if args.spring else "") + (ANIMATIONS_OFF if args.animations_off else "")
        config = STATE.parent / ("spring.lua" if args.spring else "animations-off.lua")
        config.write_text(CONFIG.read_text() + extra)
        # meguriwm names it as resolved (/private/var, not /var).
        config = config.resolve()
    wm = subprocess.Popen(
        [MEGURIWM, "run", "--manage", BUNDLE, "--area", ",".join(map(str, area)),
         "--pointer", ",".join(map(str, pointer)),
         "--config", str(config), "--state", str(STATE), "--no-restore",
         "--no-keys", "--commands-stdin", "--redact"]
        + (["--no-animations"] if args.no_animations else [])
        + (["--no-borders"] if args.no_borders else []),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = Lines(wm.stdout), Lines(wm.stderr)
    checks = []
    # Steps not run, and why.
    skips = []
    # Whether windows resized at the end of a drag get stand-ins: meguriwm says so
    # when it cannot (no Screen Recording access, or no thread for them), as it
    # starts.
    stand_ins = False

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))
        return bool(ok)

    def covering(*names):
        """Windows of other apps in front of the fixture windows named that overlap
        the area (ids only): tiles go behind them, so a press there finds them."""
        order = on_screen()
        found = []
        for n in names:
            wid = fx.wid[n]
            if wid not in order:
                continue
            found += [o for o in order[:order.index(wid)]
                      if o not in found and owner(o) not in (wm.pid, fx.pid)
                      and (b := bounds(o)) and overlap(b, area) > 0]
        return found

    def skipping(steps, names):
        """Skips `steps` when other apps' windows cover the area in front of the
        fixture windows named (see `covering`); says whether it did."""
        over = covering(*names)
        if over:
            skips.extend((step, f"{len(over)} window(s) of other apps over the area in "
                                f"front of {', '.join(names)}") for step in steps)
        return bool(over)

    def command(line):
        wm.stdin.write(line + "\n")
        wm.stdin.flush()

    # Steps that move a tile, and the steps where a window was seen shown away from
    # its bounds (on its way).
    moving, away = [], []
    # Steps that drag windows: with animations off, only these show windows away.
    dragged = set()
    # Every border window of meguriwm seen.
    overlays = set()
    # Per step and moving window: samples of its border while it was shown elsewhere,
    # by what they found (see `follow`).
    following = {}
    # Per step that ends a drag: samples of a window just resized by its app and
    # still shown at the old scale, and of a window hidden under its stand-in (see
    # `layout`).
    rescaled, covered = {}, {}
    mine = []

    def follow(name, n):
        """Samples the border of fixture window `n` once while it is shown elsewhere:
        a border window of meguriwm must be shown around its look. Counts the samples
        where the window's buffer had another size than the border was drawn for: the
        app resized it on the way, and meguriwm draws the ring's corners for that size
        (which only the eye can check). A window its app resizes on its way is hidden
        at a point under a stand-in of meguriwm, shown right above it where the window
        would be (`covered`); the border must be around that. Reads only."""
        wid = fx.wid[n]
        # A move landing between the reads (a window parked, or its app moving it)
        # would compare a transform with other bounds: no sample.
        frame = bounds(wid)
        t = transform(wid)
        seen = look(wid)
        if seen is None or frame is None or natural(t, frame) or bounds(wid) != frame:
            return False
        (sx, sy, sw, sh), size = seen
        hidden = sw <= 10 and sh <= 10
        if hidden:
            cover = stand_in_of(wid, (sx, sy, sw, sh))
            if cover:
                sx, sy, sw, sh = cover
            else:
                hidden = None
        found = None
        for refresh in (False, True):
            if refresh:
                mine[:] = [w for w in on_screen() if owner(w) == wm.pid]
                overlays.update(mine)
            for o in mine:
                got = look(o)
                if got is None:
                    continue
                (ox, oy, ow, oh), (bw, bh) = got
                # The window it frames: the border reaches BORDER of its own points out.
                fx_, fy = ox + BORDER * ow / bw, oy + BORDER * oh / bh
                fw, fh = ow * (bw - 2 * BORDER) / bw, oh * (bh - 2 * BORDER) / bh
                if max(abs(fx_ - sx), abs(fy - sy), abs(fw - sw), abs(fh - sh)) <= 1:
                    found = (bw - 2 * BORDER, bh - 2 * BORDER)
                    break
            if found:
                break
        # A frame landing between the reads compares two frames: skip the sample.
        if transform(wid) != t:
            return True
        kind = ("hidden without a stand-in" if hidden is None
                else "missing" if found is None
                else "around" if max(abs(found[0] - size[0]), abs(found[1] - size[1])) <= 0.5
                else "around, resized")
        if hidden:
            covered[name] = covered.get(name, 0) + 1
        counts = following.setdefault((name, n), {})
        counts[kind] = counts.get(kind, 0) + 1
        return True

    def borders(name, shown):
        """Within 0.5 s: each fixture window named in `shown` has one border window of
        meguriwm around it, right above it on screen at alpha 1, and meguriwm shows no
        other.
        Windows at the same frame (a special workspace's over the one under it) have
        as many borders around it as there are of them, one right above each."""
        deadline = time.monotonic() + 0.5
        while True:
            order = on_screen()
            mine = [w for w in order if owner(w) == wm.pid]
            overlays.update(mine)
            problems = []
            for n in shown:
                wid = fx.wid[n]
                frame = bounds(wid)
                sharing = sum(1 for m in shown if same(bounds(fx.wid[m]), frame))
                around = [o for o in mine
                          if frame and same(bounds(o), shrink(frame, -border))]
                at = order.index(wid) if wid in order else None
                if len(around) != max(sharing, 1):
                    problems.append(f"{n}: {len(around)} borders around {frame}")
                elif not at or order[at - 1] not in around:
                    problems.append(f"{n}: border not right above it")
                elif (a := alpha(order[at - 1])) is None or abs(a - 1) > 0.001:
                    problems.append(f"{n}: border at alpha {a}")
            if len(mine) != len(shown):
                problems.append(f"{len(mine)} border windows on screen for {len(shown)} windows")
            if not problems or time.monotonic() > deadline:
                break
            time.sleep(0.02)
        check(f"{name}: borders", not problems, "; ".join(problems))

    def stand_in_of(wid, point):
        """Where the stand-in of `wid`, shown at `point`, is shown: the smaller of the
        windows of meguriwm right above it (its border and its stand-in, in either
        order) with `point` at its centre; or None."""
        order = on_screen()
        i = order.index(wid) if wid in order else 0
        shown = [g[0] for o in order[max(0, i - 2):i]
                 if owner(o) == wm.pid and (g := look(o)) and at_point_in(point, g[0])]
        return min(shown, key=lambda r: r[2] * r[3], default=None)

    def stand_in_over(wid, point, frame):
        """Whether a window of meguriwm is shown at `frame` right above `wid`, which is
        shown at `point`. A sample where `wid` was shown again meanwhile counts."""
        seen = stand_in_of(wid, point)
        now = look(wid)
        if now is None or now[0] != point:
            return True
        return bool(seen and same(seen, frame))

    def layout(name, expected, moves=True, held=False):
        """After SETTLE_S, every named window is at its expected frame (None: any,
        checked by the caller). Within LOOK_S more, each is shown at its own frame:
        the animations ended.
        Meanwhile notes whether a window was seen away from its bounds (moving).
        `moves`: whether the step moves a tile (else nothing may be seen moving).
        `held`: the step ends a drag, whose windows may be shown away from their
        bounds, but only at their expected frames (they go there without moving), or
        at a point under a stand-in of meguriwm shown there right above them, while
        their apps resize them (`covered`). Without stand-ins (no Screen Recording
        access), a sample right after the app resized a window to its target, before
        meguriwm showed it at its own frame, scales the new size as the old one; those
        are counted apart (`rescaled`). With animations off, every step is `held`: a
        window resized there is shown at its target at once, until it gets there."""
        held = held or args.animations_off
        if moves:
            moving.append(name)
        end = time.monotonic() + SETTLE_S
        sample = not args.no_borders and transforms
        astray = []
        while time.monotonic() < end:
            if held:
                for n in expected:
                    if expected[n] is None:
                        continue
                    seen = look_elsewhere(fx.wid[n])
                    if seen and at_point_in(seen[0], expected[n]):
                        if not stand_in_over(fx.wid[n], seen[0], expected[n]):
                            astray.append(f"{n} hidden without a stand-in over it")
                        covered[name] = covered.get(name, 0) + 1
                        continue
                    if seen and not same(seen[0], expected[n]):
                        if same(seen[1], expected[n][2:]):
                            rescaled[name] = rescaled.get(name, 0) + 1
                        else:
                            astray.append(f"{n} at {tuple(round(v) for v in seen[0])}")
                    if seen and sample:
                        follow(name, n)
            elif sample:
                seen = [follow(name, n) for n in expected]
                if any(seen) and name not in away:
                    away.append(name)
            elif any(shown_elsewhere(fx.wid[n]) for n in expected):
                away.append(name)
                time.sleep(max(0, end - time.monotonic()))
                break
            time.sleep(0.01)
        got = fx.frames()
        bad = [
            f"{n} {got.get(n)} != {want}"
            for n, want in expected.items()
            if want is not None and not same(got.get(n), want)
        ]
        check(name, not bad, "; ".join(bad))
        if held:
            check(f"{name}: shown only at their targets on the way", not astray,
                  "; ".join(astray[:5]))
            if stand_ins:
                check(f"{name}: never at the old scale once resized", not rescaled.get(name),
                      f"{rescaled.get(name)} samples")
        deadline = time.monotonic() + LOOK_S
        while True:
            off = [n for n in expected if not natural(transform(fx.wid[n]), got.get(n))]
            if not off or time.monotonic() > deadline:
                break
            time.sleep(0.02)
        check(f"{name}: shown at their own frames", not off,
              "; ".join(f"{n} {transform(fx.wid[n])}" for n in off))
        bordered = [] if args.no_borders else [n for n in fx.wid_alive() if n not in hidden]
        borders(name, bordered)
        return got

    fx = None
    teardown = None
    workspaces = None
    # Where the floating window is parked, and where it was made.
    away_f = f_frame = None
    # How far apps lifted their parked windows.
    lifts = []
    # Fixture windows not on screen (minimized).
    hidden = set()
    # Output lines of the steps that move F with the mouse, which places it.
    f_carried = []
    try:
        if not out.wait_for(r"^synced after", 15):
            sys.exit("run did not sync within 15 s: " + " | ".join(err.lines))
        stand_ins = transforms and not err.wait_for(r"no Screen Recording|no stand-ins", 0.3)
        fx = Fixture(args.step_ms)
        step_timeout = args.step_ms / 1000 + 3

        fx.step("create A", step_timeout)
        # A's size as created: the size it floats at (unknown, its float step fails).
        m = fx.out.wait_for(r" create A wid=\d+ (-?[\d.]+),(-?[\d.]+) ([\d.]+)x([\d.]+)$", 1)
        a_size = (float(m[3]), float(m[4])) if m else (0.0, 0.0)
        layout("one window fills the area", {"A": inset})
        fx.step("create B", step_timeout)
        layout("two windows side by side", {"A": left, "B": right})
        fx.step("create C", step_timeout)
        layout("third window splits the second", {"A": left, "B": top_right, "C": bottom_right})
        fx.step("create F", step_timeout)
        layout("fixed-size window floats, tiles unchanged",
               {"A": left, "B": top_right, "C": bottom_right}, moves=False)
        # F as created, before meguriwm could have touched it.
        m = fx.out.wait_for(r" create F wid=\d+ (-?[\d.]+),(-?[\d.]+) ([\d.]+)x([\d.]+)$", 1)
        f_frame = tuple(float(m[i]) for i in range(1, 5)) if m else None
        fx.step("minimize B", step_timeout)
        hidden.add("B")
        layout("minimized window leaves the layout", {"A": left, "C": right})
        fx.step("restore B", step_timeout)
        hidden.discard("B")
        # B comes back next to the window inserted last (nothing is focused).
        layout("restored window rejoins", {"A": left, "C": top_right, "B": bottom_right})
        fx.step("destroy C", step_timeout)
        layout("destroyed window leaves the layout", {"A": left, "B": right})
        fx.step("script done", step_timeout)
        check("floating window kept its frame through the script",
              same(fx.frames().get("F"), f_frame), f"{fx.frames().get('F')} != {f_frame}")

        command(f"swap left {fx.wid['B']}")
        layout("swap left exchanges the two", {"B": left, "A": right})
        # A floats at the size it was created at, about the centre of its tile.
        a_floated = floated(right, a_size)
        command(f"float {fx.wid['A']}")
        layout("floating a tile gives its space away", {"B": inset, "A": a_floated})
        command(f"resize {RESIZE} {RESIZE} {fx.wid['A']}")
        layout("resizing a floating window grows it about its centre",
               {"B": inset, "A": grown(a_floated, RESIZE)})
        command(f"float {fx.wid['A']}")
        layout("tiling it again splits the remaining one", {"B": left, "A": right})
        mark = len(out.lines)
        command(f"swap up {fx.wid['A']}")
        layout("swap with nothing in that direction changes nothing", {"B": left, "A": right},
               moves=False)
        check("swap with nothing in that direction reports none and places nothing",
              out.wait_for(rf"command swap-up {fx.wid['A']} -> none$", 1, mark)
              and not any(re.match(r"^\s+place ", l) for l in out.lines[mark:]))
        mark = len(out.lines)
        command(f"swap right {fx.wid['B']}")
        time.sleep(0.2)
        command(f"swap left {fx.wid['B']}")
        layout("swapping back half way ends where it started", {"B": left, "A": right})
        if motions:
            m = out.wait_for(r"^\s+anim motions=\d+ retargets=(\d+) .*", 2, mark)
            check("swapping back half way turns the motions around",
                  m and int(m[1]) >= 2 and not m[0].endswith(" cut"), m[0].strip() if m else "no anim")
        # As Hyprland's resize: negative x moves the divider next to A left, whichever
        # side A is on (A is on the right, so it grows); A spans the area's height, so
        # y changes nothing.
        command(f"resize -{RESIZE} {RESIZE} {fx.wid['A']}")
        layout("resizing a tile moves the divider next to it",
               {"B": narrow_left, "A": wide_right})
        command(f"resize {RESIZE} 0 {fx.wid['A']}")
        layout("resizing it the other way moves the divider back", {"B": left, "A": right})
        mark = len(out.lines)
        command(f"resize {RESIZE} {RESIZE} {fx.wid['F']}")
        layout("resizing a fixed-size window changes nothing", {"B": left, "A": right},
               moves=False)
        check("resizing a fixed-size window reports none",
              out.wait_for(rf"command resize\+{RESIZE}\+{RESIZE} {fx.wid['F']} -> none$", 1, mark))

        # Option + right drags, sent as the mouse tap sends them: the press picks the
        # window WindowServer finds under it and the sides nearest the press, which
        # follow the pointer at once (nothing animates). With animations, only the
        # windows' look follows it, and the release takes them there.
        def drag(name, n, corner, by, expected):
            """Drags fixture window `n` from a point in its `corner` quadrant
            ((-1 or 1, -1 or 1): left or right, top or bottom) by `by` points, in
            three moves (none for (0, 0), a click). The point keeps clear of F."""
            dragged.add(name)
            frames = fx.frames()
            x, y, w, h = frames[n]
            f = frames.get("F")
            for fraction in (0.25, 0.1, 0.4):
                px = x + w * (0.5 + corner[0] * (0.5 - fraction))
                py = y + h * (0.5 + corner[1] * (0.5 - fraction))
                if not f or not (f[0] - 2 <= px <= f[0] + f[2] + 2
                                 and f[1] - 2 <= py <= f[1] + f[3] + 2):
                    break
            before = {m: bounds(fx.wid[m]) for m in expected}
            mark = len(out.lines)
            command(f"drag right press {px} {py}")
            if by != (0, 0):
                for i in (1, 2, 3):
                    command(f"drag right move {px + by[0] * i / 3} {py + by[1] * i / 3}")
                    time.sleep(0.03)
                time.sleep(0.2)
                during = {m: bounds(fx.wid[m]) for m in expected}
                if args.no_animations:
                    # Without transforms, the windows follow the drag themselves, as
                    # fast as their app resizes them.
                    deadline = time.monotonic() + 1.5
                    while (not all(same(during[m], expected[m]) for m in expected)
                           and time.monotonic() < deadline):
                        time.sleep(0.02)
                        during = {m: bounds(fx.wid[m]) for m in expected}
                    check(f"{name}: the windows follow the pointer",
                          all(same(during[m], expected[m]) for m in expected),
                          f"{during} != {expected}")
                else:
                    # Only their look follows it: nothing is placed, no frame changes,
                    # and each is shown at its target (with its border around it).
                    looks = {m: look(fx.wid[m]) for m in expected}
                    check(f"{name}: the windows keep their frames while dragged",
                          all(same(during[m], before[m]) for m in expected)
                          and not any(re.match(r"^\s+place ", l) for l in out.lines[mark:]),
                          f"{during} != {before}")
                    check(f"{name}: and are shown at their targets",
                          all(looks[m] and same(looks[m][0], expected[m]) for m in expected),
                          "; ".join(f"{m} at {looks[m] and looks[m][0]}" for m in expected))
                    if not args.no_borders:
                        for _ in range(5):
                            for m in expected:
                                follow(name, m)
                            time.sleep(0.01)
            command(f"drag right release {px + by[0]} {py + by[1]}")
            layout(name, expected, moves=False, held=True)
            wid = fx.wid[n]
            began = out.wait_for(r"^\s+drag resize begin (\S+)$", 1, mark)
            ended = out.wait_for(r"^\s+drag resize end (\S+)$", 1, mark)
            order = on_screen()
            order = order[:order.index(wid)] if wid in order else order
            front = [o for o in order if owner(o) != wm.pid and (b := bounds(o))
                     and b[0] <= px < b[0] + b[2] and b[1] <= py < b[1] + b[3]]
            check(f"{name}: the drag is {n}'s", began and ended and began[1] == ended[1] == str(wid),
                  f"began {began and began[1]}, ended {ended and ended[1]}, {len(front)} other "
                  f"windows in front of {n} at {px:.0f},{py:.0f}; if you moved one, run again")
            if by == (0, 0):
                check(f"{name}: places nothing",
                      not any(re.match(r"^\s+place ", l) for l in out.lines[mark:]))

        # A is on the right: from its top-left, the divider follows the pointer (the
        # area's top has no split, so up and down change nothing). Each drag starts
        # where the one before left the windows, so they run all or none.
        drags = [("dragging a tile moves the divider nearest the press", "A", (-1, -1),
                  (-RESIZE, -30), {"B": narrow_left, "A": wide_right}),
                 ("dragging the other tile moves it back", "B", (1, 1), (RESIZE, 20),
                  {"B": left, "A": right}),
                 ("pressing without moving changes nothing", "A", (-1, -1), (0, 0),
                  {"B": left, "A": right})]
        if not skipping([d[0] for d in drags], "AB"):
            for d in drags:
                drag(*d)
        check("floating window kept its frame through the commands",
              same(fx.frames().get("F"), f_frame), f"{fx.frames().get('F')} != {f_frame}")

        # Option + left drags move a window, sent as the mouse tap sends them. Picking
        # a window up focuses it, as Hyprland does, which activates the fixture: these
        # run with --focus only. A tile picked up floats, held at its centre at its own
        # size, and the others close up; let go, it splits the tile under the pointer
        # and takes the half on the pointer's side. A floating window is held where it
        # was pressed. With animations, only the carried window's look follows the
        # pointer; let go, it moves from there to its place.
        def exposed(n):
            """The point of fixture window `n` nearest its centre that no other window
            covers (the press must find `n` there), on a grid of 5% steps; None if it
            is covered all over."""
            wid = fx.wid[n]
            x, y, w, h = bounds(wid)
            order = on_screen()
            front = order[:order.index(wid)] if wid in order else order
            front = [b for o in front if owner(o) != wm.pid and (b := bounds(o))]
            grid = sorted(((u / 20, v / 20) for u in range(1, 20) for v in range(1, 20)),
                          key=lambda p: abs(p[0] - 0.5) + abs(p[1] - 0.5))
            for u, v in grid:
                px, py = x + w * u, y + h * v
                if not any(b[0] <= px < b[0] + b[2] and b[1] <= py < b[1] + b[3]
                           for b in front):
                    return px, py
            return None

        def carry(name, n, to, tile, others, expected):
            """Presses fixture window `n`, moves the pointer to `to` in three moves and
            lets it go there. While `n` is carried, the windows in `others` are shown at
            their frames there (without transforms, they get there), and `n` is held
            where the pointer has it: at its centre if it is a `tile`, else where it was
            pressed."""
            dragged.add(name)
            wid = fx.wid[n]
            pressed = exposed(n)
            if not check(f"{name}: a point of {n} is uncovered", pressed,
                         "other windows cover it; if you moved one, run again"):
                return
            px, py = pressed
            before = bounds(wid)
            x, y, w, h = before
            grab = (w / 2, h / 2) if tile else (px - x, py - y)
            held = (to[0] - grab[0], to[1] - grab[1], w, h)
            mark = len(out.lines)
            command(f"drag left press {px} {py}")
            for i in (1, 2, 3):
                command(f"drag left move {px + (to[0] - px) * i / 3} {py + (to[1] - py) * i / 3}")
                time.sleep(0.03)
            others_before = {m: bounds(fx.wid[m]) for m in others}
            deadline = time.monotonic() + SETTLE_S + LOOK_S
            if transforms:
                # Only their look closes up: their apps resize them once it is let go.
                seen = lambda m: (look(fx.wid[m]) or (bounds(fx.wid[m]),))[0]
            else:
                seen = lambda m: bounds(fx.wid[m])
            while (not all(same(seen(m), f) for m, f in others.items())
                   and time.monotonic() < deadline):
                time.sleep(0.02)
            got = {m: seen(m) for m in others}
            check(f"{name}: the others are shown at their places while it is carried",
                  all(same(got[m], others[m]) for m in others), f"{got} != {others}")
            if transforms:
                kept = {m: bounds(fx.wid[m]) for m in others}
                check(f"{name}: and keep their frames until it is let go",
                      all(same(kept[m], others_before[m]) for m in others),
                      f"{kept} != {others_before}")
            names = {w: m for m, w in fx.wid.items()}
            front = [names[o] for o in on_screen() if o in names]
            check(f"{name}: it is in front of the fixture's other windows",
                  front[:1] == [n], f"front to back: {front}")
            if args.no_animations:
                deadline = time.monotonic() + 1.5
                while not same(bounds(wid), held) and time.monotonic() < deadline:
                    time.sleep(0.02)
                check(f"{name}: it follows the pointer", same(bounds(wid), held),
                      f"{bounds(wid)} != {held}")
            else:
                seen = look(wid)
                check(f"{name}: it keeps its frame while carried", same(bounds(wid), before),
                      f"{bounds(wid)} != {before}")
                check(f"{name}: and is shown where the pointer holds it",
                      seen and same(seen[0], held), f"{seen and seen[0]} != {held}")
                if shown_elsewhere(wid) and name not in away:
                    away.append(name)
                if not args.no_borders:
                    for _ in range(5):
                        follow(name, n)
                        time.sleep(0.01)
            command(f"drag left release {to[0]} {to[1]}")
            layout(name, expected)
            if n == "F":
                f_carried.append(range(mark, len(out.lines)))
            began = out.wait_for(r"^\s+drag move begin (\S+)$", 1, mark)
            ended = out.wait_for(r"^\s+drag move end (\S+)$", 1, mark)
            check(f"{name}: the move is {n}'s",
                  began and ended and began[1] == ended[1] == str(wid),
                  f"began {began and began[1]}, ended {ended and ended[1]}, pressed at "
                  f"{px:.0f},{py:.0f}; if a window covered {n} there, run again")

        def click(name, n, forward=False):
            """Clicks fixture window `n` with the left button, where no other window
            covers it and WindowServer finds `n` under the pointer (else nothing is
            clicked), and reads the windows on screen from the press until 300 ms
            after the release: the border right above `n` must stay right above it.
            WindowServer brings a clicked window to the front itself as the button goes
            up; its border goes along, in the window's ordering group. Where `n` and the
            windows next to it, but for its border, are the same throughout (`n` was in
            front already, so WindowServer did not reorder it), the click checked
            nothing: it is skipped, not passed. With `forward`, `n` is behind another
            window, which the click must bring it in front of: it fails instead."""
            wid = fx.wid[n]
            at = exposed(n)
            if not check(f"{name}: a point of {n} is uncovered", at,
                         "other windows cover it; if you moved one, run again"):
                return
            under = windows_under([at])[0]
            if not check(f"{name}: {n} is the window under the point", under == wid,
                         f"{under} at {at[0]:.0f},{at[1]:.0f}; if you moved a window, "
                         f"run again"):
                return
            order = on_screen()
            i = order.index(wid) if wid in order else 0
            ring = order[i - 1] if i and owner(order[i - 1]) == wm.pid else None
            if not check(f"{name}: a border is right above {n}", ring):
                return
            astray = []

            def place(order):
                """Where `n` is on screen, but for its border: its index and the windows
                right in front of it and right behind it."""
                order = [o for o in order if o != ring]
                i = order.index(wid)
                return (i, order[i - 1] if i else None,
                        order[i + 1] if i + 1 < len(order) else None)

            placed = place(order)
            reordered = []

            def watch(until, up):
                while time.monotonic() < until:
                    order = on_screen()
                    if wid not in order:
                        continue
                    i = order.index(wid)
                    if not i or order[i - 1] != ring:
                        astray.append("while pressed" if up is None else
                                      f"{(time.monotonic() - up) * 1000:.1f} ms after the release")
                    if not reordered and place(order) != placed:
                        reordered.append(order)

            def post(kind):
                event = CG.CGEventCreateMouseEvent(None, kind, CGPoint(*at), 0)
                CG.CGEventPost(0, event)
                CF.CFRelease(event)

            here = CG.CGEventCreate(None)
            origin = CG.CGEventGetLocation(here)
            CF.CFRelease(here)
            try:
                post(LEFT_MOUSE_DOWN)
                watch(time.monotonic() + 0.062, None)
                post(LEFT_MOUSE_UP)
                up = time.monotonic()
                watch(up + 0.3, up)
            finally:
                CG.CGWarpMouseCursorPosition(origin)
            if forward:
                check(f"{name}: WindowServer brings {n} forward on the click", reordered,
                      f"{n} stayed at {placed[0]} on screen, between the same windows")
            if astray or reordered or forward:
                check(f"{name}: its border stays right above it", not astray,
                      f"not right above in {len(astray)} samples: {'; '.join(astray[:3])}")
            else:
                skips.append((f"{name}: its border stays right above it",
                              f"WindowServer did not reorder {n} on the click (it stayed "
                              f"at {placed[0]} on screen, between the same windows): "
                              f"nothing to check"))

        def behind_another():
            """Opens fixture window G, fixed-size (so floating, as F is), over the
            top-left corner of F (a third of its width and of its height), which it
            leaves behind it; clicks F where G does not
            cover it, which must bring F in front of G with its border right above it
            all the while ([`click`] with `forward`); then destroys G."""
            name = "clicking the floating window behind another brings it forward"
            x, y, w, h = bounds(fx.wid["F"])
            g = (rounded(x - w * 2 / 3), rounded(y - h * 2 / 3), w, h)
            mark = len(fx.out.lines)
            fx.send(f"open-fixed G {g[0]} {g[1]} {g[2]} {g[3]}")
            m = fx.out.wait_for(r" create G wid=(\d+) ", 3, mark)
            if not check(f"{name}: G opens", m):
                return
            fx.wid["G"] = gw = int(m[1])
            f = fx.wid["F"]
            try:
                # G and its border land in front of F.
                deadline = time.monotonic() + SETTLE_S + LOOK_S
                while True:
                    order = on_screen()
                    ahead = (gw in order and f in order and order.index(gw) < order.index(f)
                             and order.index(gw) > 0 and owner(order[order.index(gw) - 1]) == wm.pid)
                    if ahead or time.monotonic() > deadline:
                        break
                    time.sleep(0.02)
                gb = bounds(gw)
                if not check(f"{name}: G with its border is in front of F, over part of it",
                             ahead and gb and overlap(gb, bounds(f)) > 0,
                             f"G at {gb}, F at {bounds(f)}, front to back "
                             f"{[o for o in order if o in (gw, f)]}"):
                    return
                click(name, "F", forward=True)
                order = on_screen()
                check(f"{name}: F is in front of G after the click",
                      f in order and gw in order and order.index(f) < order.index(gw),
                      f"F at {order.index(f) if f in order else None}, "
                      f"G at {order.index(gw) if gw in order else None}")
            finally:
                mark = len(fx.out.lines)
                fx.send("destroy G")
                fx.out.wait_for(r" destroy G$", 3, mark)
                deadline = time.monotonic() + 1
                while gw in on_screen() and time.monotonic() < deadline:
                    time.sleep(0.02)
                time.sleep(0.3)

        if args.focus and not args.no_borders:
            # The first click focuses F (unless the pointer did), the second clicks it
            # focused; neither moves it.
            for name in ("clicking the floating window keeps its border right above it",
                         "clicking it again keeps its border right above it"):
                click(name, "F")
                time.sleep(0.5)
            check("the clicks do not move the floating window",
                  same(fx.frames().get("F"), f_frame), f"{fx.frames().get('F')} != {f_frame}")
            behind_another()

        if args.focus:
            # F first: picking the tiles up raises them over it. It keeps the point
            # it was pressed at under the pointer.
            shifted = (f_frame[0] - 40, f_frame[1] - 30, f_frame[2], f_frame[3])
            for name, by, want in (("a floating window goes where it is let go",
                                    (-40, -30), shifted),
                                   ("a floating window let go where it was goes back",
                                    (40, 30), f_frame)):
                at = exposed("F") or (0, 0)
                carry(name, "F", (at[0] + by[0], at[1] + by[1]), False,
                      {"B": left, "A": right}, {"F": want, "B": left, "A": right})

            def on_left_of(frame):
                return (frame[0] + frame[2] / 4, frame[1] + frame[3] / 2)

            # A from the right onto the left of B: B takes the area while A is carried.
            # The second puts back what the first changed, so they run both or none.
            carries = ["a tile let go over the left of the other takes the left",
                       "the other tile let go there takes the left back"]
            if not skipping(carries, "AB"):
                carry(carries[0], "A", on_left_of(left), True, {"B": inset},
                      {"A": left, "B": right})
                carry(carries[1], "B", on_left_of(left), True, {"A": inset},
                      {"B": left, "A": right})

        # Workspaces. Nothing is focused (the fixture is not frontmost), so focus
        # stays where it is.
        def parked(frame):
            return park(screen, (vx, vy, vw, vh), frame, others)

        # The Dock at the bottom: an app keeps the title bar above it.
        lift = LIFT + (screen[1] + screen[3]) - (vy + vh)

        def showing(frame):
            """Points of `frame` on the test display, across and down."""
            w = min(frame[0] + frame[2], screen[0] + screen[2]) - max(frame[0], screen[0])
            h = min(frame[1] + frame[3], screen[1] + screen[3]) - max(frame[1], screen[1])
            return max(w, 0), max(h, 0)

        def in_corner(got, want):
            """Parked: in the corner at its size, with a point across (or down) left
            on the screen. The app may lift it (AppKit keeps the title bar on the
            screen); up to `lift` is accepted."""
            return (got is not None and abs(got[0] - want[0]) <= 1
                    and want[1] - lift <= got[1] <= want[1] + 1
                    and all(abs(p - q) <= 1 for p, q in zip(got[2:], want[2:]))
                    and min(showing(got)) == 1)

        def corner(name, expected):
            """Each named window is parked, as AppKit and WindowServer both have it."""
            got = fx.frames()
            bad = []
            for n, want in expected.items():
                server = bounds(fx.wid[n])
                if not (in_corner(got.get(n), want) and same(server, got.get(n))):
                    bad.append(f"{n} {got.get(n)} / {server} not at {want}")
                elif got.get(n):
                    lifts.append(want[1] - got[n][1])
            check(name, not bad, "; ".join(bad))

        def stays(name, expected):
            """A second later, the parked windows are still in their corner: the
            system did not take them back on screen."""
            time.sleep(1.0)
            corner(name, expected)

        workspaces = len(out.lines)
        command("workspace 2")
        hidden.update("ABF")
        away_a, away_b, away_f = parked(right), parked(left), parked(f_frame)
        # Every switch slides: some window of it is seen away from its bounds.
        layout("showing workspace 2 parks every window of workspace 1",
               {"A": None, "B": None, "F": None})
        corner("showing workspace 2 parks every window of workspace 1",
               {"A": away_a, "B": away_b, "F": away_f})
        check("the switch is reported and moves no focus",
              out.wait_for(r"command workspace-2 focused -> switched$", 1, workspaces)
              and out.wait_for(r"^\s+workspace 2 monitor=\S+$", 1, workspaces))
        stays("parked windows stay in their corner", {"A": away_a, "B": away_b, "F": away_f})
        command("workspace 1")
        hidden.difference_update("ABF")
        layout("showing workspace 1 again brings every window back",
               {"B": left, "A": right, "F": f_frame})
        command(f"movetoworkspace 3 {fx.wid['A']}")
        hidden.update("BF")
        layout("a window moved to workspace 3 is shown there alone",
               {"A": inset, "B": None, "F": None})
        corner("the others are parked", {"B": away_b, "F": away_f})
        command("workspace 1")
        hidden.difference_update("BF")
        hidden.add("A")
        layout("workspace 1 goes on without it", {"B": inset, "A": None, "F": f_frame})
        corner("the window moved away is parked", {"A": parked(inset)})
        mark = len(out.lines)
        command(f"movetoworkspace 1 {fx.wid['A']}")
        check("a parked window takes no command",
              out.wait_for(rf"command movetoworkspace-1 {fx.wid['A']} -> none$", 1, mark))
        command("workspace 3")
        hidden.discard("A")
        hidden.update("BF")
        layout("workspace 3 again", {"A": inset, "B": None, "F": None})
        corner("workspace 1 is parked again", {"B": parked(inset), "F": away_f})
        command(f"movetoworkspace 1 {fx.wid['A']}")
        hidden.difference_update("BF")
        layout("moving it back splits the tile it left", {"B": left, "A": right, "F": f_frame})

        # A special workspace opens over workspace 1, which stays shown under it.
        def in_front(name, front, behind):
            """Window `front` is in front of each of `behind` (ids only)."""
            order = on_screen()
            ids = [fx.wid[n] for n in [front, *behind]]
            at = [order.index(i) if i in order else None for i in ids]
            check(name, None not in at and all(at[0] < a for a in at[1:]),
                  f"front to back at {at}")

        mark = len(out.lines)
        command(f"movetoworkspace special:magic {fx.wid['A']}")
        layout("a window moved to a special workspace opens it over workspace 1",
               {"A": inset, "B": inset, "F": f_frame})
        check("the special workspace is reported open",
              out.wait_for(r"^\s+workspace special:magic monitor=\S+$", 1, mark))
        in_front("the special workspace is in front of the one under it", "A", ["B", "F"])
        mark = len(out.lines)
        command("togglespecialworkspace magic")
        hidden.add("A")
        # It slides out, and back in (`specialWorkspaceOut` and `specialWorkspaceIn`).
        layout("closing it parks its window and leaves workspace 1 shown",
               {"A": None, "B": inset, "F": f_frame})
        corner("its window is parked", {"A": parked(inset)})
        check("the special workspace is reported closed",
              out.wait_for(r"^\s+workspace special:magic monitor=\S+ closed$", 1, mark))
        command("togglespecialworkspace magic")
        hidden.discard("A")
        layout("opening it again brings its window back", {"A": inset, "B": inset, "F": f_frame})
        in_front("it comes back in front of the one under it", "A", ["B", "F"])
        mark = len(out.lines)
        command(f"movetoworkspace 1 {fx.wid['A']}")
        layout("its last window moved back splits the tile it left",
               {"B": left, "A": right, "F": f_frame})
        check("emptied, the special workspace closes",
              out.wait_for(r"^\s+workspace special:magic monitor=\S+ closed$", 1, mark))

        if args.focus:
            command(f"focus left {fx.wid['A']}")
            m = out.wait_for(rf"command focus-left {fx.wid['A']} -> focus (\d+)", 2)
            check("focus left picks the left tile", m and int(m[1]) == fx.wid["B"])
            pointer = ("the pointer over a bordered window is over that window, and never "
                       "over a border")
            if not args.no_borders and not skipping([pointer], "AB"):
                # Clicks go through the borders to the windows under them.
                points = []
                for n in "AB":
                    x, y, w, h = bounds(fx.wid[n])
                    points += [(x + w / 2, y + h / 2), (x + 1, y + h / 2)]
                under = windows_under(points)
                centres = [under[i] for i in (0, 2)]
                theirs = [w for w in under if w is None or owner(w) == wm.pid]
                check(pointer,
                      centres == [fx.wid["A"], fx.wid["B"]] and not theirs,
                      f"under {under}, A {fx.wid['A']}, B {fx.wid['B']}, "
                      f"F {fx.wid.get('F')}, meguriwm's {theirs}")

        # Stopping with every window parked puts them back.
        command("workspace 2")
        hidden.update("ABF")
        layout("parking every window before stopping",
               {"A": None, "B": None, "F": None})
        corner("every window is parked before stopping",
               {"A": away_a, "B": away_b, "F": away_f})
        # Every window meguriwm has in WindowServer, on screen or not, is the border
        # of an open fixture window: no stand-in of a drag, and no border of the
        # window closed, stays.
        open_windows = 0 if args.no_borders else len(fx.wid_alive())
        deadline = time.monotonic() + 1
        while (len(have := [w for w in listed() if owner(w) == wm.pid]) != open_windows
               and time.monotonic() < deadline):
            time.sleep(0.02)
        check("before stopping, meguriwm has one window per border and no other",
              len(have) == open_windows,
              f"{len(have)} windows for {open_windows} open fixture windows")
        mark = len(out.lines)
        teardown = mark
        wm.terminate()
        wm.wait(timeout=5)
        check("stopping reports the parked windows it puts back",
              out.wait_for(r"^\s+stop unpark=3$", 1, mark))
        time.sleep(SETTLE_S)
        got = fx.frames()
        back = {"B": left, "A": right, "F": f_frame}
        bad = [f"{n} {got.get(n)} != {want}" for n, want in back.items()
               if not same(got.get(n), want)]
        check("stopping puts the parked windows back where their workspace has them",
              not bad, "; ".join(bad))
        check("meguriwm exits with the signal's status", wm.returncode == 128 + signal.SIGTERM,
              f"status {wm.returncode}")
    finally:
        # The fixture closes its windows one by one as it exits; a placement for the
        # rest can race with their closing (the bridge then reports `not-applied`).
        if teardown is None:
            teardown = len(out.lines)
        if fx:
            fx.proc.terminate()
            fx.proc.wait(timeout=5)
            if wm.poll() is None:
                out.wait_for(r"app- \d+ MeguriFixture", 3)
        if wm.poll() is None:
            wm.terminate()
            wm.wait(timeout=5)

    # meguriwm's border windows went with it.
    left_over = sorted(o for o in overlays if bounds(o) is not None and owner(o) == wm.pid)
    check("border windows are gone once meguriwm exits", not left_over, f"wids {left_over}")
    if not args.no_borders:
        check("border windows were seen", overlays)
    if following:
        # The bridge shows a border with its window in the same transaction.
        worst = {k: c for k, c in following.items()
                 if c.get("missing", 0) > 2 or c.get("hidden without a stand-in")}
        check("moving borders stay around their windows",
              not worst, "; ".join(f"{s} {n}: {c}" for (s, n), c in worst.items()))

    # Every other window, read again after meguriwm and the fixture are gone.
    others_after = window_frames(debug_windows())
    fixture_pid = fx.pid if fx else None
    moved = sorted(
        wid for wid, (pid, frame) in others_before.items()
        if pid != fixture_pid and wid in others_after and others_after[wid][1] != frame
    )
    check("no other window changed its frame", others_before and not moved,
          f"{len(moved)} of {len(others_before)} changed (wids {moved}); if you moved one, run again")

    lines = out.lines
    if args.log:
        args.log.write_text("\n".join(lines) + "\n")
    text = "\n".join(lines)
    before_teardown = "\n".join(lines[:teardown])
    layouts = [float(m) for m in re.findall(r" layout=([\d.]+)ms", text)]
    processing = [float(m) for m in re.findall(r"processing=([\d.]+)ms", text)]
    places = re.findall(r"^\s+place (\d+) .* attempt=(\d+)$", text, re.M)
    managed = set(fx.wid.values()) if fx else set()
    check("only fixture windows were placed", places and all(int(w) in managed for w, _ in places),
          f"{len(places)} placements")
    f_wid = fx.wid.get("F") if fx else None
    before_workspaces = "\n".join(
        line for i, line in enumerate(lines[:workspaces] if workspaces else lines)
        if not any(i in r for r in f_carried))
    after_workspaces = "\n".join(lines[workspaces:]) if workspaces else ""
    f_places = [(int(x), int(y)) for w, x, y in re.findall(
        r"^\s+place (\d+) \((-?\d+),(-?\d+) ", after_workspaces, re.M) if int(w) == f_wid]
    f_allowed = {tuple(f[:2]) for f in (away_f, f_frame) if f}
    check("the floating window was placed only by workspace switches",
          all(int(w) != f_wid
              for w in re.findall(r"^\s+place (\d+) ", before_workspaces, re.M))
          and all(p in f_allowed for p in f_places),
          f"{f_places} not in {sorted(f_allowed)}")
    check("every placement landed on the first attempt", all(a == "1" for _, a in places),
          ", ".join(f"{w}#{a}" for w, a in places if a != "1"))
    check("no window gave up", not re.search(r"^\s+gave-up ", text, re.M))
    check("no move refused, not applied or failed before the fixture exits",
          not re.search(r"^\s+move! ", before_teardown, re.M))
    anims = re.findall(
        r"^\s+anim motions=(\d+) retargets=(\d+) frames=(\d+) skipped=(\d+) "
        r"slowest=([\d.]+)ms took=([\d.]+)ms moving=[\d.]+ms ticks=\d+ gap=[\d.]+ms "
        r"idle=\d+\(held=\d+ covers=\d+ leaving=\d+\)( cut)?$", text, re.M)
    if args.no_animations:
        check("nothing animated", not anims)
        check("no window was ever shown away from its bounds", not away, ", ".join(away))
    elif args.animations_off:
        check("nothing animated", not anims)
        still = [n for n in away if n not in dragged]
        check("only drags showed windows away from their bounds", not still, ", ".join(still))
    else:
        check("windows animated", anims, f"{len(anims)} animations")
        unseen = [n for n in moving if n not in away]
        check("every step that moves tiles showed them on their way, away from their bounds",
              not unseen, ", ".join(unseen))
        still = [n for n in away if n not in moving]
        check("steps that move nothing showed no window away from its bounds",
              not still, ", ".join(still))
        check("no animation was cut short before the fixture exits",
              not re.search(r"^\s+anim .* cut$", before_teardown, re.M))
    # meguriwm names the config it runs at start: not a warning.
    warnings = [l for l in err.lines if l != f"meguriwm: config: {config}"]
    check("no warnings on stderr", not warnings)

    failed = 0
    for name, ok, detail in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    for name, why in skips:
        print(f"skip {name}  ({why})")
    for line in warnings:
        print(f"     stderr: {line}")

    def summary(name, values):
        if not values:
            return f"{name}: -"
        p50 = sorted(values)[len(values) // 2]
        return f"{name}: n={len(values)} p50={p50:.3f}ms max={max(values):.3f}ms"

    print(f"area {area}, {len(places)} placements")
    if lifts:
        print(f"parked windows lifted by their app: {sorted(set(round(v) for v in lifts))} pt")
    print(summary("layout (commands, layout, hand-off to the bridge and AX threads)", layouts))
    print(summary("processing", processing))
    if anims:
        frames = sum(int(a[2]) for a in anims)
        skipped = sum(int(a[3]) for a in anims)
        print(f"animations: {len(anims)} runs, {sum(int(a[0]) for a in anims)} motions, "
              f"{sum(int(a[1]) for a in anims)} retargets, {frames} frames, {skipped} skipped")
        print(summary("animation run (first motion to last reset)", [float(a[5]) for a in anims]))
        print(summary("slowest frame round trip per run", [float(a[4]) for a in anims]))
        print(f"steps where a window was seen on its way: {len(away)} of {len(moving)} moving")
    if covered:
        print("samples hidden under a stand-in: "
              + ", ".join(f"{k} {v}" for k, v in covered.items()))
    if rescaled:
        print("samples at the old scale right after the app resized: "
              + ", ".join(f"{k} {v}" for k, v in rescaled.items()))
    if following:
        totals = {}
        for c in following.values():
            for k, v in c.items():
                totals[k] = totals.get(k, 0) + v
        print("border samples while moving: "
              + ", ".join(f"{k} {v}" for k, v in sorted(totals.items())))
        for (step, n), c in following.items():
            if c.get("missing") or c.get("hidden without a stand-in"):
                print(f"  {step} {n}: {c}")
    if layouts and max(layouts) > FRAME_BUDGET_MS:
        print(f"note: a layout pass exceeded the {FRAME_BUDGET_MS:.2f} ms frame budget")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
