#!/usr/bin/env python3
"""End-to-end check of tiling with the self-driven fixture.

Runs `meguriwm run --manage dev.meguri.fixture` confined to a rectangle in the
bottom-right corner of the primary display (--area), then the fixture's `tile`
script, and after each step compares the frames AppKit reports for the fixture's
windows (SIGUSR1) with the dwindle layout expected in that rectangle. Then it drives
swap and float through the command input. Only the fixture's windows move, which it
checks on its own: the frames of every other window (read through `debug windows`,
kept in memory, never printed) must be the same before and after. No window is
focused unless --focus is given (focusing activates the fixture, which takes focus
from the app you are using).

Needs the Dock bridge of this build: `meguriwm dock inject`.
Usage: tools/fixture/tile_e2e.py [--step-ms N] [--focus] [--log PATH]
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import os
import re
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MEGURIWM = ROOT / "target/debug/meguriwm"
FIXTURE = ROOT / "target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture"
BUNDLE = "dev.meguri.fixture"
# The layout rectangle, and gaps as in meguri_core::Gaps::default().
AREA_W, AREA_H, MARGIN = 700, 500, 20
OUTER, INNER = 8, 8
# Time for a placement to land and the fixture to report it.
SETTLE_S = 0.6
FRAME_BUDGET_MS = 1000 / 144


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


def primary_visible(out):
    """The visible frame of the display at the origin, from `debug windows`."""
    for m in re.finditer(
        r"^\s+\d+ bounds \((-?\d+),(-?\d+) \d+x\d+\) visible \((-?\d+),(-?\d+) (\d+)x(\d+)\)",
        out,
        re.M,
    ):
        if (m[1], m[2]) == ("0", "0"):
            return tuple(int(m[i]) for i in range(3, 7))
    sys.exit("no display at the origin in `meguriwm debug windows`")


def split(rect):
    """Two halves along the longer side, with the inner gap (Dwindle::layout)."""
    x, y, w, h = rect
    if w >= h:
        first = round((w - INNER) * 0.5)
        return (x, y, first, h), (x + first + INNER, y, w - first - INNER, h)
    first = round((h - INNER) * 0.5)
    return (x, y, w, first), (x, y + first + INNER, w, h - first - INNER)


class Fixture:
    def __init__(self, step_ms):
        self.proc = subprocess.Popen(
            [FIXTURE, "--scenario", "tile", "--hold", "--step-ms", str(step_ms)],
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
        gone = set(re.findall(r" destroy (\w)$", "\n".join(self.out.lines)))
        return {n: w for n, w in self.wid.items() if n not in gone}


def same(a, b):
    return a is not None and b is not None and all(abs(p - q) <= 1 for p, q in zip(a, b))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--step-ms", type=int, default=1500)
    parser.add_argument("--focus", action="store_true", help="also check focus commands")
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")

    before = debug_windows()
    others_before = window_frames(before)
    vx, vy, vw, vh = primary_visible(before)
    area = (vx + vw - AREA_W - MARGIN, vy + vh - AREA_H - MARGIN, AREA_W, AREA_H)
    inset = (area[0] + OUTER, area[1] + OUTER, area[2] - 2 * OUTER, area[3] - 2 * OUTER)
    left, right = split(inset)
    top_right, bottom_right = split(right)

    wm = subprocess.Popen(
        [MEGURIWM, "run", "--manage", BUNDLE, "--area", ",".join(map(str, area)),
         "--no-keys", "--commands-stdin", "--redact"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = Lines(wm.stdout), Lines(wm.stderr)
    checks = []

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))

    def command(line):
        wm.stdin.write(line + "\n")
        wm.stdin.flush()

    def layout(name, expected):
        """After SETTLE_S, every named window is at its expected frame (None: any)."""
        time.sleep(SETTLE_S)
        got = fx.frames()
        bad = [
            f"{n} {got.get(n)} != {want}"
            for n, want in expected.items()
            if want is not None and not same(got.get(n), want)
        ]
        check(name, not bad, "; ".join(bad))
        return got

    fx = None
    try:
        if not out.wait_for(r"^synced after", 15):
            sys.exit("run did not sync within 15 s: " + " | ".join(err.lines))
        fx = Fixture(args.step_ms)
        step_timeout = args.step_ms / 1000 + 3

        fx.step("create A", step_timeout)
        layout("one window fills the area", {"A": inset})
        fx.step("create B", step_timeout)
        layout("two windows side by side", {"A": left, "B": right})
        fx.step("create C", step_timeout)
        layout("third window splits the second", {"A": left, "B": top_right, "C": bottom_right})
        fx.step("create F", step_timeout)
        layout("fixed-size window floats, tiles unchanged",
               {"A": left, "B": top_right, "C": bottom_right})
        # F as created, before meguriwm could have touched it.
        m = fx.out.wait_for(r" create F wid=\d+ (-?[\d.]+),(-?[\d.]+) ([\d.]+)x([\d.]+)$", 1)
        f_frame = tuple(float(m[i]) for i in range(1, 5)) if m else None
        fx.step("minimize B", step_timeout)
        layout("minimized window leaves the layout", {"A": left, "C": right})
        fx.step("restore B", step_timeout)
        # B comes back next to the window inserted last (nothing is focused).
        layout("restored window rejoins", {"A": left, "C": top_right, "B": bottom_right})
        fx.step("destroy C", step_timeout)
        layout("destroyed window leaves the layout", {"A": left, "B": right})
        fx.step("script done", step_timeout)
        check("floating window kept its frame through the script",
              same(fx.frames().get("F"), f_frame), f"{fx.frames().get('F')} != {f_frame}")

        command(f"swap left {fx.wid['B']}")
        layout("swap left exchanges the two", {"B": left, "A": right})
        command(f"float {fx.wid['A']}")
        layout("floating a tile gives its space away", {"B": inset, "A": right})
        command(f"float {fx.wid['A']}")
        layout("tiling it again splits the remaining one", {"B": left, "A": right})
        mark = len(out.lines)
        command(f"swap up {fx.wid['A']}")
        layout("swap with nothing in that direction changes nothing", {"B": left, "A": right})
        check("swap with nothing in that direction reports none and places nothing",
              out.wait_for(rf"command swap-up {fx.wid['A']} -> none$", 1, mark)
              and not any(re.match(r"^\s+place ", l) for l in out.lines[mark:]))
        check("floating window kept its frame through the commands",
              same(fx.frames().get("F"), f_frame), f"{fx.frames().get('F')} != {f_frame}")
        if args.focus:
            command(f"focus left {fx.wid['A']}")
            m = out.wait_for(rf"command focus-left {fx.wid['A']} -> focus (\d+)", 2)
            check("focus left picks the left tile", m and int(m[1]) == fx.wid["B"])
    finally:
        if fx:
            fx.proc.terminate()
            fx.proc.wait(timeout=5)
            out.wait_for(r"app- \d+ MeguriFixture", 3)
        wm.terminate()
        wm.wait(timeout=5)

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
    layouts = [float(m) for m in re.findall(r" layout=([\d.]+)ms", text)]
    processing = [float(m) for m in re.findall(r"processing=([\d.]+)ms", text)]
    places = re.findall(r"^\s+place (\d+) .* attempt=(\d+)$", text, re.M)
    managed = set(fx.wid.values()) if fx else set()
    check("only fixture windows were placed", places and all(int(w) in managed for w, _ in places),
          f"{len(places)} placements")
    f_wid = fx.wid.get("F") if fx else None
    check("the floating window was never placed", all(int(w) != f_wid for w, _ in places))
    check("every placement landed on the first attempt", all(a == "1" for _, a in places),
          ", ".join(f"{w}#{a}" for w, a in places if a != "1"))
    check("no window gave up", not re.search(r"^\s+gave-up ", text, re.M))
    check("no move refused or failed", not re.search(r"^\s+move! ", text, re.M))
    check("no warnings on stderr", not err.lines)

    failed = 0
    for name, ok, detail in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    for line in err.lines:
        print(f"     stderr: {line}")

    def summary(name, values):
        if not values:
            return f"{name}: -"
        p50 = sorted(values)[len(values) // 2]
        return f"{name}: n={len(values)} p50={p50:.3f}ms max={max(values):.3f}ms"

    print(f"area {area}, {len(places)} placements")
    print(summary("layout (commands, layout, Dock IPC)", layouts))
    print(summary("processing", processing))
    if layouts and max(layouts) > FRAME_BUDGET_MS:
        print(f"note: a layout pass exceeded the {FRAME_BUDGET_MS:.2f} ms frame budget")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
