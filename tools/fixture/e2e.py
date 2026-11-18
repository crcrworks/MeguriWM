#!/usr/bin/env python3
"""End-to-end check of the observation pipeline with the self-driven fixture.

Runs `meguriwm debug watch --redact`, then the fixture script, and checks that every
step of the script shows up for the fixture's own windows, within that step: both
print the same uptime clock, so each watch line is matched to the fixture step it
falls in. Only the fixture's windows change; titles are redacted, and the watch log
is kept only in memory unless --log is given.

Usage: tools/fixture/e2e.py [--scenario basic|kinds] [--step-ms N] [--log PATH]
  basic  one of each change the pipeline reports (default)
  kinds  window kinds and visibility: panels, a child window, a sheet, levels,
         ordering out, minimizing, hiding the app, native tabs
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import math
import os
import re
import subprocess
import sys
import threading
import time
from pathlib import Path

from display import test_display

ROOT = Path(__file__).resolve().parents[2]
MEGURIWM = ROOT / "target/debug/meguriwm"
FIXTURE = ROOT / "target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture"
FRAME_BUDGET_MS = 1000 / 144
# Median batch processing time above which the run fails (measured: about 0.06 ms).
PROCESSING_P50_LIMIT_MS = 1.0
RENAMED_TITLE_CHARS = len("Meguri Fixture A (renamed)")
# A step's window starts this much before its line: the fixture prints a step right
# after acting, and a notification can in principle overtake the print.
STEP_LEAD_S = 0.05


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

    def wait_for(self, pattern, timeout):
        deadline = time.monotonic() + timeout
        with self._cond:
            while not any(re.search(pattern, l) for l in self.lines):
                left = deadline - time.monotonic()
                if left <= 0:
                    return False
                self._cond.wait(left)
            return True


class Steps:
    """The fixture's step lines with their uptime."""

    def __init__(self, stdout):
        self.steps = [
            (float(m[1]), m[2])
            for m in re.finditer(r"^fixture \S+ @([\d.]+)s (.*)$", stdout, re.M)
        ]

    def start(self, prefix):
        return next(t for t, text in self.steps if text.startswith(prefix))

    def span(self, prefix, until=None):
        """From the step starting with `prefix` to the next step (or to `until`)."""
        begin = self.start(prefix)
        if until is not None:
            end = self.start(until)
        else:
            end = next((t for t, _ in self.steps if t > begin), math.inf)
        return begin - STEP_LEAD_S, end - STEP_LEAD_S


class Stream:
    """Watch output lines after the initial snapshot, each with its batch's uptime."""

    def __init__(self, entries):
        self.entries = entries
        self.lines = [l for _, l in entries]

    @classmethod
    def parse(cls, lines):
        base = next(
            float(m[1]) for l in lines if (m := re.match(r"^started at uptime ([\d.]+)s$", l))
        )
        start = next(i for i, l in enumerate(lines) if l.startswith("focus:"))
        entries, at = [], base
        for l in lines[start:]:
            if m := re.match(r"^\[\s*([\d.]+)s\] batch", l):
                at = base + float(m[1])
            entries.append((at, l))
        return cls(entries)

    def between(self, span):
        begin, end = span
        return Stream([(t, l) for t, l in self.entries if begin <= t < end])

    def has(self, pattern):
        return any(re.search(pattern, l) for l in self.lines)

    def count(self, pattern):
        return sum(1 for l in self.lines if re.search(pattern, l))

    def frames(self, w):
        """Origins and sizes of `w` in order: from its addition, then frame changes."""
        pattern = rf"^\s+(?:win\+ {w} \(.*?\) \S+|frame {w}) \((-?\d+),(-?\d+) (\d+x\d+)\)"
        return [
            ((int(m[1]), int(m[2])), m[3]) for l in self.lines if (m := re.search(pattern, l))
        ]

    def last_manage(self, w):
        """How `w` was last reported as managed (win+, state, minimized, manage lines)."""
        patterns = [
            rf"^\s+win\+ {w} \(.*?\) (\S+) ",
            rf"^\s+state {w} (\S+) ",
            rf"^\s+minimized {w} \S+ (\S+)$",
            rf"^\s+manage {w} (\S+)$",
        ]
        found = None
        for l in self.lines:
            for p in patterns:
                if m := re.search(p, l):
                    found = m[1]
        return found


def added(s, pid, w, manage):
    return s.has(rf"^\s+win\+ {w} \({pid} \S+\) {re.escape(manage)} ")


def state(w, manage):
    return rf"^\s+state {w} {re.escape(manage)} "


def basic_checks(s, steps, pid, wid):
    a, b, c = wid["A"], wid["B"], wid["C"]
    during = lambda *args: s.between(steps.span(*args))
    created = during("create A", "move A")
    a_origin = created.frames(a)[0][0] if created.frames(a) else None
    burst = during("burst C start", "burst C end")
    c_frames = s.frames(c)
    return [
        ("A and B added as tiles", all(added(created, pid, w, "tile") for w in (a, b))),
        ("added with real bounds", all(
            s.frames(w) and s.frames(w)[0][1] != "0x0" for w in wid.values()
        )),
        ("A moved", any(
            size == "300x232" and origin != a_origin
            for origin, size in during("move A").frames(a)
        )),
        ("A resized", any(size == "360x240" for _, size in during("resize A").frames(a))),
        ("A retitled",
         during("retitle A").has(rf"^\s+title {a} <{RENAMED_TITLE_CHARS} chars>$")),
        ("B minimized",
         during("minimize B").has(rf"^\s+minimized {b} true ignore:minimized$")),
        ("B restored", during("restore B").has(rf"^\s+minimized {b} false tile$")),
        ("C added", added(during("create C"), pid, c, "tile")),
        ("C burst (>= 30 of 60 moves)", burst.count(rf"^\s+frame {c} ") >= 30),
        ("no listing during the burst", not burst.has(r" listing=")),
        ("C ends where the burst left it (60 moves of -2)", len(c_frames) > 1 and (
            c_frames[-1][0] == (c_frames[0][0][0] - 120, c_frames[0][0][1]))),
        # The fixture has AppKit free C, which destroys it in WindowServer (804).
        ("C removed when destroyed", during("destroy C").has(rf"^\s+win- {c} {pid} ")),
        *[(f"{n} removed", s.has(rf"^\s+win- {wid[n]} {pid} ")) for n in "AB"],
        ("no window left at 0x0", all(
            s.frames(w) and s.frames(w)[-1][1] != "0x0" for w in wid.values()
        )),
    ]


def kinds_checks(s, steps, pid, wid):
    a, f, p, q, k, sh, t = (wid[n] for n in "AFPQKST")
    during = lambda *args: s.between(steps.span(*args))
    shown = {a: "tile", f: "float:not-tileable", p: "float:floating", q: "float:not-tileable"}
    hidden, unhidden = during("hide app"), during("unhide app")
    return [
        ("A (standard) tiles, F (fixed size) floats", (
            added(during("create A", "create P"), pid, a, "tile")
            and added(during("create A", "create P"), pid, f, "float:not-tileable"))),
        ("P (floating panel) floats", added(during("create P"), pid, p, "float:floating")),
        ("Q (plain panel) floats", added(during("create Q"), pid, q, "float:not-tileable")),
        ("K (child) is read and skipped", during("create K", "sheet S").has(
            rf"^\s+skip {k} \({pid} \S+\) child\b") and not s.has(rf"^\s+win\+ {k} ")),
        # While shown, a sheet is a child of its window (attached, floating).
        ("S (sheet) is read and skipped", during("sheet S").has(
            rf"^\s+skip {sh} \({pid} \S+\) child\b") and not s.has(rf"^\s+win\+ {sh} ")),
        ("A floats while raised", during("level A floating").has(state(a, "float:floating"))),
        ("A tiles when lowered", during("level A normal").has(state(a, "tile"))),
        ("alpha changes nothing", not during("alpha A 0", "order out Q").has(rf" {a} ")),
        ("Q ordered out", during("order out Q").has(state(q, "ignore:off-screen"))),
        ("Q ordered in", during("order in Q").has(state(q, "float:not-tileable"))),
        ("F minimized",
         during("minimize F").has(rf"^\s+minimized {f} true ignore:minimized$")),
        ("F restored",
         during("restore F").has(rf"^\s+minimized {f} false float:not-tileable$")),
        ("app hidden: every window ignored", hidden.has(rf"^\s+hidden {pid} \S+ true$")
         and all(hidden.last_manage(w) == "ignore:hidden" for w in shown)),
        ("app shown: every window back to its kind", unhidden.has(
            rf"^\s+hidden {pid} \S+ false$")
         and all(unhidden.last_manage(w) == m for w, m in shown.items())),
        ("A retitled",
         during("retitle A").has(rf"^\s+title {a} <{RENAMED_TITLE_CHARS} chars>$")),
        # A background tab is on no Space and is not listed.
        ("T (background tab) is not tracked", not during("tab T").has(rf"^\s+win\+ {t} ")),
        ("selecting T adds it and sends A back", (
            added(during("select tab T"), pid, t, "tile")
            and during("select tab T").has(state(a, "ignore:off-screen")))),
        ("selecting A sends T back", (
            during("select tab A").has(state(a, "tile"))
            and during("select tab A").has(state(t, "ignore:off-screen")))),
        ("closed panels are ignored", (
            during("close P").has(state(p, "ignore:off-screen"))
            and during("close Q", "script done").has(state(q, "ignore:off-screen")))),
        *[(f"{n} removed", s.has(rf"^\s+win- {wid[n]} {pid} ")) for n in "AFPQT"],
    ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--scenario", choices=["basic", "kinds"], default="basic")
    # Ordering animations take about 250 ms; each step needs them finished.
    parser.add_argument("--step-ms", type=int, default=500)
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")

    watch = subprocess.Popen(
        [MEGURIWM, "debug", "watch", "--redact"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = Lines(watch.stdout), Lines(watch.stderr)
    try:
        if not out.wait_for(r"^synced after", 10):
            sys.exit("watch did not sync within 10 s")
        fixture = subprocess.run(
            [FIXTURE, "--scenario", args.scenario, "--step-ms", str(args.step_ms)],
            capture_output=True,
            text=True,
            timeout=60,
        )
        if fixture.returncode:
            sys.exit(f"fixture exited with {fixture.returncode}: {fixture.stderr.strip()}")
        out.wait_for(r"^\s+app- \d+ MeguriFixture$", 3)
        time.sleep(0.2)
    finally:
        watch.terminate()
        watch.wait(timeout=5)

    lines = out.lines
    if args.log:
        args.log.write_text("\n".join(lines) + "\n")
    fx = fixture.stdout
    pid = int(re.search(r"pid=(\d+)", fx).group(1))
    wid = {m[0]: int(m[1]) for m in re.findall(r"(\w) wid=(\d+)", fx)}
    s = Stream.parse(lines)
    steps = Steps(fx)

    text = "\n".join(s.lines)
    processing = [float(m) for m in re.findall(r"processing=([\d.]+)ms", text)]
    queued = [float(m) for m in re.findall(r"queued=([\d.]+)ms", text)]
    queries = [float(m) for m in re.findall(r"query=\d+/([\d.]+)ms", text)]

    def p50(values):
        return sorted(values)[len(values) // 2] if values else None

    scenario = basic_checks if args.scenario == "basic" else kinds_checks
    checks = [
        ("app added", s.has(rf"^\s+app\+ {pid} MeguriFixture$")),
        *scenario(s, steps, pid, wid),
        ("app removed", s.has(rf"^\s+app- {pid} MeguriFixture$")),
        ("no observation failure", not s.has(rf"^\s+app! {pid} ")),
        ("no failed WindowServer call", not s.has(r",(failed|incomplete)\b")),
        ("no stale events", not s.has(r" stale=\d+")),
        ("no warnings on stderr", not err.lines),
        (f"processing p50 within {PROCESSING_P50_LIMIT_MS} ms",
         processing and p50(processing) <= PROCESSING_P50_LIMIT_MS),
    ]
    if "MEGURIWM_TEST_DISPLAY_ID" in os.environ:
        (x, y, w, h), _ = test_display("\n".join(lines))
        expected = "ABC" if args.scenario == "basic" else "AF"
        on_display = []
        for name in expected:
            frames = s.frames(wid[name])
            if frames:
                (left, top), size = frames[0]
                width, height = map(int, size.split("x"))
                on_display.append(x <= left and left + width <= x + w
                                  and y <= top and top + height <= y + h)
        checks.append(("fixture windows open on the test display", sum(on_display) == len(expected)))

    failed = 0
    for name, ok in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}")
        failed += not ok
    for line in err.lines:
        print(f"     stderr: {line}")

    def summary(name, values):
        if not values:
            return f"{name}: -"
        return f"{name}: n={len(values)} p50={p50(values):.3f}ms max={max(values):.3f}ms"

    print(summary("processing", processing))
    print(summary("queued", queued))
    print(summary("query", queries))
    if processing and max(processing) > FRAME_BUDGET_MS:
        print(f"note: a batch exceeded the {FRAME_BUDGET_MS:.2f} ms frame budget")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
