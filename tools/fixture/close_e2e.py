#!/usr/bin/env python3
"""End-to-end check that the border of a window that goes goes with it.

Runs `meguriwm run --manage dev.meguri.fixture` confined to a rectangle in the
bottom-right corner of the test display, as tile_e2e.py does, and the fixture's
`commands` scenario, which opens and destroys its windows when told. Each fixture
window that goes, its border (meguriwm's window around it) must leave the screen within
FRAMES display frames of the window, and WindowServer within LIST_MS (WindowServer can be
slow to list what went; this only checks that the border does not stay):
- a window closed where it is;
- a window closed while it moves (its border shown on the way by the Dock bridge);
- a window parked on a hidden workspace;
- a window on a special workspace, shown, then hidden (parked);
- windows closed in pairs, back to back (--rounds times): what left a border behind
  now and then;
- the app quitting with its windows open (one on a hidden workspace, one on a
  special workspace).
After each case, meguriwm must have no window in WindowServer but the borders of the
fixture windows still open: opening and closing windows must not add up. Other
windows are read for their ids and owners only.

Prints how long each border took to leave after its window: off the screen, and out
of WindowServer (CGWindowListCreate, polled about every millisecond).

Needs the Dock bridge of this build: `meguriwm dock inject`.
Usage: tools/fixture/close_e2e.py [--rounds N] [--log PATH]
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import re
import subprocess
import sys
import time
from pathlib import Path

from display import test_display
from tile_e2e import (AREA_H, AREA_W, BORDER, BUNDLE, CF, CG, CONFIG, FIXTURE, LOOK_S, MARGIN,
                      MEGURIWM, SETTLE_S, STATE, Lines, bounds, debug_windows, natural,
                      owner, shown_elsewhere, transform)

# A display frame at 144 Hz, and how many a border may take after its window.
FRAME_MS = 1000 / 144
FRAMES = 2
# What a poll of the lists adds, at most, to a time it reads.
POLL_MS = 3
# How long after its window a border may take to leave WindowServer's list of all its
# windows. Right after a window closes, that list can lag the screen by tens of
# milliseconds (SLSWindowQueryWindows is slow then, as border.md's known issues say)
# with nothing left behind: a border that stays is what this catches.
LIST_MS = 100


def listed(on_screen_only):
    """Ids of the windows WindowServer lists: all, or those on screen (ids only)."""
    array = CG.CGWindowListCreate(1 if on_screen_only else 0, 0)
    if not array:
        return set()
    ids = {CF.CFArrayGetValueAtIndex(array, i) or 0 for i in range(CF.CFArrayGetCount(array))}
    CF.CFRelease(array)
    return ids


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--rounds", type=int, default=20, help="pairs closed back to back")
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")

    _, (vx, vy, vw, vh) = test_display(debug_windows())
    area = (vx + vw - AREA_W - MARGIN, vy + vh - AREA_H - MARGIN, AREA_W, AREA_H)
    pointer = (area[0] + area[2] - 1, area[1] + area[3] - 1)
    wm = subprocess.Popen(
        [MEGURIWM, "run", "--manage", BUNDLE, "--area", ",".join(map(str, area)),
         "--pointer", ",".join(map(str, pointer)),
         "--config", str(CONFIG), "--state", str(STATE), "--no-restore",
         "--no-keys", "--commands-stdin", "--redact"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = Lines(wm.stdout), Lines(wm.stderr)
    checks = []
    # Per case: (border off screen, border out of WindowServer) after its window, in ms;
    # None where the border was not on screen.
    delays = {}
    owners = {}

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))
        return bool(ok)

    def command(line):
        wm.stdin.write(line + "\n")
        wm.stdin.flush()

    def mine():
        """meguriwm's windows in WindowServer."""
        found = set()
        for w in listed(False):
            if w not in owners:
                owners[w] = owner(w)
            if owners[w] == wm.pid:
                found.add(w)
        return found

    fx = fx_out = None
    # meguriwm's windows after each pair closed back to back.
    counts = []
    # Open fixture windows, and the border of each.
    wid, border = {}, {}

    def send(line):
        fx.stdin.write(line + "\n")
        fx.stdin.flush()

    def open_window(name):
        """Opens fixture window `name` and waits for its border: the one window of
        meguriwm's that was not there before."""
        before = mine()
        mark = len(fx_out.lines)
        send(f"open {name}")
        m = fx_out.wait_for(rf" create {name} wid=(\d+) ", 3, mark)
        if not m:
            sys.exit(f"fixture window {name} did not open")
        wid[name] = int(m[1])
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            new = mine() - before
            if len(new) == 1:
                border[name] = new.pop()
                return
            time.sleep(0.01)
        sys.exit(f"no border for fixture window {name}")

    def settle():
        """Waits for the windows to land and their animations to end."""
        time.sleep(SETTLE_S)
        deadline = time.monotonic() + LOOK_S
        while time.monotonic() < deadline:
            if all(natural(transform(w), bounds(w)) for w in wid.values()):
                break
            time.sleep(0.02)

    def only_borders(name):
        """Within 1 s: meguriwm's windows in WindowServer are the borders of the open
        fixture windows."""
        want = set(border.values())
        deadline = time.monotonic() + 1
        while (have := mine()) != want and time.monotonic() < deadline:
            time.sleep(0.02)
        check(f"{name}: meguriwm keeps only the borders of open windows", have == want,
              f"{len(have)} windows for {len(want)} open: extra {sorted(have - want)}, "
              f"missing {sorted(want - have)}")
        return len(have)

    def close(case, names, line):
        """Sends `line`, which closes fixture windows `names`, and times their borders:
        each must leave the screen (if it was on it) within FRAMES frames of its window,
        and WindowServer within LIST_MS."""
        windows = {n: wid.pop(n) for n in names}
        borders = {n: border.pop(n) for n in names}
        everything = listed(False)
        for n in names:
            check(f"{case}: {n}'s border is in WindowServer before its window closes",
                  borders[n] in everything, f"border {borders[n]} already gone")
        shown = listed(True)
        was_shown = {n for n in names if borders[n] in shown}
        # (id, "screen" or "all") -> when it was first seen missing from that list.
        gone = {(w, k): None for w in [*windows.values(), *borders.values()]
                for k in ("screen", "all")}
        send(line)
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            now = time.monotonic()
            lists = {"screen": listed(True), "all": listed(False)}
            for w, k in list(gone):
                if gone[(w, k)] is None and w not in lists[k]:
                    gone[(w, k)] = now
            if all(gone[(b, "all")] is not None for b in borders.values()):
                break
        limit = FRAMES * FRAME_MS + POLL_MS
        list_limit = LIST_MS + POLL_MS
        for n in names:
            w, b = windows[n], borders[n]
            left = gone[(b, "all")]
            if left is None:
                check(f"{case}: {n}'s border leaves WindowServer", False,
                      f"border {b} still there 2 s after window {w} closed")
                delays.setdefault(case, []).append((None, None))
                continue
            after_all = (left - (gone[(w, "all")] or left)) * 1000
            after_screen = None
            if n in was_shown:
                off = gone[(b, "screen")] or left
                after_screen = (off - (gone[(w, "screen")] or off)) * 1000
            delays.setdefault(case, []).append((after_screen, after_all))
            check(f"{case}: {n}'s border leaves the screen within {FRAMES} frames of its "
                  f"window, and WindowServer within {LIST_MS}ms",
                  after_all <= list_limit and (after_screen is None or after_screen <= limit),
                  f"off screen {'-' if after_screen is None else f'+{after_screen:.1f}ms'}, "
                  f"out of WindowServer +{after_all:.1f}ms")

    def moved_silently(case, n):
        """Moves fixture window `n` to hidden workspace 2 and waits for meguriwm to say
        it did."""
        mark = len(out.lines)
        command(f"movetoworkspacesilent 2 {wid[n]}")
        check(f"{case}: {n} goes to hidden workspace 2",
              out.wait_for(rf"command movetoworkspacesilent-2 {wid[n]} -> relayout$", 1, mark))

    def moved_to_special(case, n):
        """Moves fixture window `n` to special workspace magic, shown, and waits for
        meguriwm to say it did."""
        mark = len(out.lines)
        command(f"movetoworkspace special:magic {wid[n]}")
        check(f"{case}: {n} goes to special workspace magic, shown",
              out.wait_for(rf"command movetoworkspace-special:magic {wid[n]} -> switched",
                           1, mark)
              and out.wait_for(r"^\s+workspace special:magic monitor=\S+$", 1, mark))

    try:
        if not out.wait_for(r"^synced after", 15):
            sys.exit("run did not sync within 15 s: " + " | ".join(err.lines))
        check("meguriwm has no window of its own before the fixture's", not mine(),
              f"{len(mine())} windows")
        fx = subprocess.Popen([FIXTURE, "--scenario", "commands"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
        fx_out = Lines(fx.stdout)
        if not fx_out.wait_for(r"pid=(\d+)", 5):
            sys.exit("the fixture did not start")

        # A window closed where it is.
        open_window("A")
        open_window("B")
        settle()
        close("closing a window", "B", "destroy B")
        settle()
        only_borders("closing a window")

        # A window closed on its way: both tiles move when they swap.
        open_window("C")
        settle()
        command(f"swap left {wid['C']}")
        deadline = time.monotonic() + 1
        moving = False
        while time.monotonic() < deadline and not moving:
            moving = shown_elsewhere(wid["C"]) and shown_elsewhere(border["C"])
            time.sleep(0.005)
        check("closing a window on its way: its border is shown on the way first", moving)
        time.sleep(0.1)
        close("closing a window on its way", "C", "destroy C")
        settle()
        only_borders("closing a window on its way")

        # A window parked on a hidden workspace.
        open_window("D")
        settle()
        moved_silently("closing a parked window", "D")
        settle()
        check("closing a parked window: its border is off the screen",
              border["D"] not in listed(True))
        close("closing a parked window", "D", "destroy D")
        settle()
        only_borders("closing a parked window")

        # A window on a special workspace, shown, then hidden.
        open_window("E")
        settle()
        moved_to_special("closing a window on a special workspace", "E")
        settle()
        check("closing a window on a special workspace: its border is on the screen",
              border["E"] in listed(True))
        close("closing a window on a special workspace", "E", "destroy E")
        settle()
        only_borders("closing a window on a special workspace")
        open_window("G")
        settle()
        moved_to_special("closing a window on a hidden special workspace", "G")
        settle()
        mark = len(out.lines)
        command("togglespecialworkspace magic")
        check("closing a window on a hidden special workspace: the special workspace closes",
              out.wait_for(r"^\s+workspace special:magic monitor=\S+ closed$", 1, mark))
        settle()
        check("closing a window on a hidden special workspace: its border is off the screen",
              border["G"] not in listed(True))
        close("closing a window on a hidden special workspace", "G", "destroy G")
        settle()
        only_borders("closing a window on a hidden special workspace")

        # Pairs closed back to back: the fixture frees both in one turn of its loop.
        for _ in range(args.rounds):
            open_window("P")
            open_window("Q")
            settle()
            close("closing two windows back to back", "PQ", "destroy P\ndestroy Q")
            settle()
            counts.append(only_borders("closing two windows back to back"))

        # The app quits with its windows open.
        for n in "RST":
            open_window(n)
        settle()
        moved_silently("quitting the app", "S")
        moved_to_special("quitting the app", "T")
        settle()
        shown = listed(True)
        check("quitting the app: S's border is off the screen and T's on it",
              border["S"] not in shown and border["T"] in shown)
        close("quitting the app", sorted(wid), "quit")
        check("the fixture quit", fx.wait(timeout=5) == 0)
        only_borders("quitting the app")
    finally:
        if fx and fx.poll() is None:
            fx.terminate()
            fx.wait(timeout=5)
        if wm.poll() is None:
            wm.terminate()
            wm.wait(timeout=5)

    if args.log:
        args.log.write_text("\n".join(out.lines) + "\n")
    # meguriwm names the config it runs at start: not a warning.
    warnings = [l for l in err.lines if l != f"meguriwm: config: {CONFIG}"]
    check("no warnings on stderr", not warnings)

    failed = 0
    for name, ok, detail in checks:
        if ok and name.startswith("closing two windows back to back"):
            continue
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    pairs = [c for c in checks if c[0].startswith("closing two windows back to back")]
    print(f"{'ok  ' if all(ok for _, ok, _ in pairs) else 'FAIL'} closing two windows back to "
          f"back: {sum(ok for _, ok, _ in pairs)} of {len(pairs)} checks passed")
    for line in warnings:
        print(f"     stderr: {line}")

    def span(values):
        values = [v for v in values if v is not None]
        if not values:
            return "-"
        return f"{min(values):.1f}..{max(values):.1f}ms"

    print(f"area {area}; a border's time after its window (off screen; out of WindowServer):")
    for case, d in delays.items():
        stayed = sum(1 for _, a in d if a is None)
        print(f"  {case}: {len(d)} borders, off screen {span([s for s, _ in d])}, "
              f"out of WindowServer {span([a for _, a in d])}"
              + (f", {stayed} stayed" if stayed else ""))
    if args.rounds:
        print(f"meguriwm's windows after each pair: {counts[0] if counts else '-'} first, "
              f"{max(counts) if counts else '-'} at most, {counts[-1] if counts else '-'} last "
              f"(1 window open)")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
