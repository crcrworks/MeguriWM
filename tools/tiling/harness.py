"""What the tiling E2E tests share: the paths, the fixture, meguriwm's output, and
reads of WindowServer's windows through SkyLight (reads only: nothing here changes a
window)."""

import atexit
import ctypes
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

from .geometry import natural

ROOT = Path(__file__).resolve().parents[2]
# MEGURIWM_BIN names another build (a frozen one, say); the debug build otherwise.
MEGURIWM = (Path(os.environ["MEGURIWM_BIN"]) if os.environ.get("MEGURIWM_BIN")
            else ROOT / "target/debug/meguriwm")
# The built-in config, named so that a config of your own does not change the gaps
# and borders this expects.
CONFIG = ROOT / "crates/meguriwm/src/config/default.lua"
# The session is saved here rather than in yours, and not taken up: a run starts afresh
# and leaves your saved workspaces alone.
STATE = Path(tempfile.mkdtemp(prefix="meguriwm-e2e-")) / "session"
atexit.register(shutil.rmtree, STATE.parent, ignore_errors=True)
FIXTURE = ROOT / "target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture"
BUNDLE = "dev.meguri.fixture"
# Time for a placement to land and the fixture to report it.
SETTLE_S = 0.6
# Animations take 800 ms from the send; time after SETTLE_S for them to end.
LOOK_S = 1.0
FRAME_BUDGET_MS = 1000 / 144


class CGAffineTransform(ctypes.Structure):
    _fields_ = [(n, ctypes.c_double) for n in ("a", "b", "c", "d", "tx", "ty")]


class CGPoint(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]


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
CF.CFMachPortCreateRunLoopSource.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_long]
CF.CFMachPortCreateRunLoopSource.restype = ctypes.c_void_p
CF.CFRunLoopGetCurrent.restype = ctypes.c_void_p
CF.CFRunLoopAddSource.argtypes = [ctypes.c_void_p] * 3
CF.CFRunLoopRemoveSource.argtypes = [ctypes.c_void_p] * 3
CF.CFMachPortInvalidate.argtypes = [ctypes.c_void_p]
CF.CFRunLoopRunInMode.argtypes = [ctypes.c_void_p, ctypes.c_double, ctypes.c_bool]
CG = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
CG.CGWindowListCreate.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
CG.CGWindowListCreate.restype = ctypes.c_void_p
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
LEFT_MOUSE_DOWN, LEFT_MOUSE_UP, MOUSE_MOVED = 1, 2, 5
# kCGMouseEventWindowUnderMousePointerThatCanHandleThisEvent is 92; this is the
# window under the pointer, which is what a click lands on.
WINDOW_UNDER_POINTER = 91


def pointer_location():
    here = CG.CGEventCreate(None)
    origin = CG.CGEventGetLocation(here)
    CF.CFRelease(here)
    return origin


def post_mouse(kind, x, y):
    event = CG.CGEventCreateMouseEvent(None, kind, CGPoint(x, y), 0)
    CG.CGEventPost(0, event)
    CF.CFRelease(event)


def windows_under(points):
    """The window WindowServer finds under each point, read from the mouse-moved events
    it annotates (a listen-only tap). None where no event came."""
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
    origin = pointer_location()
    found = []
    try:
        for x, y in points:
            seen.clear()
            post_mouse(MOUSE_MOVED, x, y)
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
    t = CGAffineTransform()
    if SKY.SLSGetWindowTransform(SKY.SLSMainConnectionID(), wid, ctypes.byref(t)):
        return None
    return (t.a, t.b, t.c, t.d, t.tx, t.ty)


def bounds(wid):
    r = (ctypes.c_double * 4)()
    if SKY.SLSGetWindowBounds(SKY.SLSMainConnectionID(), wid, ctypes.byref(r)):
        return None
    return tuple(r)


def _consistent(wid):
    """`wid`'s bounds and transform, the bounds read on both sides of the transform; or
    None when a read fails or the window moved in between: a transform is compared
    only with the bounds it was applied to."""
    before, t, after = bounds(wid), transform(wid), bounds(wid)
    if before is None or t is None or before != after:
        return None
    return before, t


def shown_elsewhere(wid):
    """Whether `wid` is shown away from its own bounds right now (no, when unsure)."""
    read = _consistent(wid)
    return read is not None and not natural(read[1], read[0])


def look(wid, elsewhere=False):
    """Where `wid` is shown and the size of its buffer: its bounds mapped through its
    transform, as (x, y, w, h) and (w, h); or None. `elsewhere`: None too while it is
    shown at its own bounds."""
    read = _consistent(wid)
    if read is None:
        return None
    frame, (a, _, _, d, tx, ty) = read
    if a <= 0 or d <= 0 or (elsewhere and natural(read[1], frame)):
        return None
    return (-tx / a, -ty / d, frame[2] / a, frame[3] / d), (frame[2], frame[3])


def _window_list(option):
    array = CG.CGWindowListCreate(option, 0)
    if not array:
        return []
    ids = [CF.CFArrayGetValueAtIndex(array, i) or 0 for i in range(CF.CFArrayGetCount(array))]
    CF.CFRelease(array)
    return ids


def on_screen():
    """Ids of the windows on screen, front to back."""
    return _window_list(1)  # kCGWindowListOptionOnScreenOnly


def listed():
    """Ids of every window, on screen or not."""
    return _window_list(0)  # kCGWindowListOptionAll


def alpha(wid):
    a = ctypes.c_float()
    if SKY.SLSGetWindowAlpha(SKY.SLSMainConnectionID(), wid, ctypes.byref(a)):
        return None
    return a.value


def owner(wid):
    cid, pid = ctypes.c_int(), ctypes.c_int()
    if SKY.SLSGetWindowOwner(SKY.SLSMainConnectionID(), wid, ctypes.byref(cid)):
        return None
    if SKY.SLSConnectionGetPID(cid, ctypes.byref(pid)):
        return None
    return pid.value


class Lines:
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


def displays(out):
    """Display IDs and their (bounds, visible frame) from `debug windows`."""
    pattern = (r"^\s+(\d+) bounds \((-?\d+),(-?\d+) (\d+)x(\d+)\) "
               r"visible \((-?\d+),(-?\d+) (\d+)x(\d+)\)")
    return {m[1]: (tuple(map(int, m.groups()[1:5])), tuple(map(int, m.groups()[5:])))
            for m in re.finditer(pattern, out, re.M)}


def test_display(out):
    """The runner's display, or the display at the origin when run directly."""
    screens = displays(out)
    target = os.environ.get("MEGURIWM_TEST_DISPLAY_ID")
    if target is not None:
        if target not in screens:
            sys.exit(f"display {target} is missing from `meguriwm debug windows`")
        return screens[target]
    for bounds, visible in screens.values():
        if bounds[:2] == (0, 0):
            return bounds, visible
    sys.exit("no display at the origin in `meguriwm debug windows`")


def debug_windows():
    """`debug windows --redact` output. It names other apps: keep it in memory."""
    return subprocess.run(
        [MEGURIWM, "debug", "windows", "--redact"], capture_output=True, text=True, timeout=30
    ).stdout


def window_frames(out):
    return {
        int(m[1]): (int(m[2]), m[3])
        for m in re.finditer(r"^\s+(\d+)\s+(\d+)\s+.*?(\(-?[\d.]+,-?[\d.]+ [\d.]+x[\d.]+\))", out, re.M)
    }


FRAME = r"(-?[\d.]+),(-?[\d.]+) ([\d.]+)x([\d.]+)$"


class Fixture:
    """The fixture app running its `tile` scenario, held open for commands."""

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

    def created(self, name):
        """The frame window `name` was created at, before meguriwm could touch it."""
        m = self.out.wait_for(rf" create {name} wid=\d+ {FRAME}", 1)
        return tuple(float(m[i]) for i in range(1, 5)) if m else None

    def send(self, line):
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
                if m := re.search(rf" frame (\w) wid=\d+ {FRAME}", line):
                    found[m[1]] = tuple(float(m[i]) for i in range(2, 6))
            if len(found) >= expected:
                return found
            time.sleep(0.02)
        return found

    def wid_alive(self):
        gone = set(re.findall(r" destroy (\w)$", "\n".join(self.out.lines), re.M))
        return {n: w for n, w in self.wid.items() if n not in gone}
