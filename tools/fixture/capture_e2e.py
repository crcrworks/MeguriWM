#!/usr/bin/env python3
"""Captures every frame of the screen while meguriwm resizes the fixture's tiles, and
counts what was seen (capture_frames.py): stretched content, blank and empty windows,
holes, and how long the new shape and the new content took to show.

Runs on the test display (MEGURIWM_TEST_DISPLAY_ID, from with_virtual_display.py) and
manages the fixture only. The fixture draws its --paint pattern (`stripes` draws at
once, `kitty` and `chromium` mimic those apps, see fixture.m). Steps, repeated
--repeat times: a second and a third window split the layout, `resize` commands move
the dividers both ways and on both axes at once, and the windows go again.

Needs the Dock bridge of the build it runs (MEGURIWM_BIN, else target/debug/meguriwm)
and Screen Recording access for the terminal it runs in.
Usage: tools/fixture/capture_e2e.py [--paint stripes|kitty|chromium] [--paint-delay-ms N]
                                    [--no-clip] [--animations-off] [--repeat N]
                                    [--step-ms N] [--area WxH] [--borders] [--out DIR]
       tools/fixture/capture_e2e.py --analyze RUN_DIR...   (counts a finished run again)
       tools/fixture/capture_e2e.py --table DIR            (one table over DIR's runs)
Build first: tools/fixture/build.sh
"""

import argparse
import json
import os
import re
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import capture_frames  # noqa: E402
from display import test_display  # noqa: E402
from tiling.harness import (BUNDLE, CONFIG, FIXTURE, MEGURIWM, ROOT, STATE, Lines,  # noqa: E402
                            debug_windows)

# The built-in config of the commit the frozen builds come from, when given.
CONFIG_COMMIT = os.environ.get("MEGURIWM_CONFIG_COMMIT")

ANIMATIONS_OFF = """
hl.config({ animations = { enabled = false } })
"""
FRAME = r"(-?[\d.]+),(-?[\d.]+) ([\d.]+)x([\d.]+)$"
# meguriwm's `anim` line: took, motions, then the stand-ins' paint checks.
ANIM = re.compile(r"^\s+anim motions=(\d+) .*?took=([\d.]+)ms .*?"
                  r"(?:paint=new:(\d+),old:(\d+),blank:(\d+),unsure:(\d+) unpainted=(\d+) "
                  r"waited=([\d.]+)ms)?(?: cut)?$", re.M)


def uptime_ms():
    return time.clock_gettime(time.CLOCK_UPTIME_RAW) * 1000


def parse_args():
    p = argparse.ArgumentParser()
    p.add_argument("--paint", choices=("stripes", "kitty", "chromium"), default="stripes")
    p.add_argument("--paint-delay-ms", type=int, default=100)
    p.add_argument("--no-clip", action="store_true")
    p.add_argument("--animations-off", action="store_true")
    p.add_argument("--repeat", type=int, default=3)
    p.add_argument("--step-ms", type=int, default=1500)
    p.add_argument("--area", default="1200x700")
    p.add_argument("--borders", action="store_true", help="keep meguriwm's borders")
    p.add_argument("--out", type=Path, default=Path(tempfile.gettempdir()) / "meguri-capture")
    p.add_argument("--analyze", type=Path, nargs="+")
    p.add_argument("--table", type=Path)
    return p.parse_args()


def build_helper(out):
    helper = out / "capture"
    subprocess.run(
        ["xcrun", "clang", "-O2", "-fobjc-arc", "-Wall", "-Wextra", "-Werror",
         str(Path(__file__).with_name("capture.m")), "-framework", "Cocoa",
         "-framework", "ScreenCaptureKit", "-framework", "CoreMedia", "-framework", "CoreVideo",
         "-framework", "ImageIO", "-framework", "UniformTypeIdentifiers", "-lz", "-o", str(helper)],
        check=True)
    return helper


class App:
    """The fixture in its `commands` scenario, drawing the --paint pattern."""

    def __init__(self, args, log):
        self.proc = subprocess.Popen(
            [FIXTURE, "--scenario", "commands", "--paint", args.paint,
             "--paint-delay-ms", str(args.paint_delay_ms)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.out = Lines(self.proc.stdout)
        self.log = log
        m = self.out.wait_for(r"pid=(\d+)", 5)
        if not m:
            sys.exit("fixture did not start")
        self.pid = int(m[1])

    def send(self, line):
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()

    def wid(self, name):
        found = re.findall(rf" create {name} wid=(\d+)", "\n".join(self.out.lines))
        return int(found[-1]) if found else None

    def frames(self):
        mark = len(self.out.lines)
        os.kill(self.pid, signal.SIGUSR1)
        time.sleep(0.15)
        found = {}
        for line in self.out.lines[mark:]:
            if m := re.search(rf" frame (\w) wid=\d+ {FRAME}", line):
                found[m[1]] = [float(m[i]) for i in range(2, 6)]
        return found

    def paints(self):
        out = []
        for line in self.out.lines:
            if m := re.search(r"@([\d.]+)s paint (\w) (new|blank|old) ([\d.]+x[\d.]+)$", line):
                out.append({"t_ms": float(m[1]) * 1000, "name": m[2], "kind": m[3], "size": m[4]})
        return out


def steps_once(first):
    """(label, target, line): target 'app' or 'wm'; wm lines end with a window name,
    replaced by its id."""
    out = [] if not first else [("open A", "app", "open A", True)]
    return out + [
        ("open B (A splits)", "app", "open B", False),
        ("resize +150 0 A (A grows, B shrinks)", "wm", "resize 150 0 A", False),
        ("resize -150 0 A (A shrinks, B grows)", "wm", "resize -150 0 A", False),
        ("open C (B splits)", "app", "open C", False),
        ("resize 0 +100 B", "wm", "resize 0 100 B", False),
        ("resize -100 -150 B (mixed)", "wm", "resize -100 -150 B", False),
        ("resize +100 +50 B (mixed)", "wm", "resize 100 50 B", False),
        ("destroy C (B grows)", "app", "destroy C", False),
        ("destroy B (A grows)", "app", "destroy B", False),
    ]


def config_path(args, run):
    base = CONFIG.read_text()
    if CONFIG_COMMIT:
        base = subprocess.run(["git", "-C", str(ROOT), "show",
                               f"{CONFIG_COMMIT}:crates/meguriwm/src/config/default.lua"],
                              capture_output=True, text=True, check=True).stdout
    config = run / "config.lua"
    config.write_text(base + (ANIMATIONS_OFF if args.animations_off else ""))
    return config.resolve()


def drive(args):
    display_id = os.environ.get("MEGURIWM_TEST_DISPLAY_ID")
    if not display_id:
        sys.exit("run under tools/fixture/with_virtual_display.py (MEGURIWM_TEST_DISPLAY_ID)")
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}")
    label = "-".join(["noclip" if args.no_clip else "clip",
                      "off" if args.animations_off else "anim", args.paint])
    run = args.out / f"{label}-{time.strftime('%H%M%S')}"
    run.mkdir(parents=True, exist_ok=True)
    helper = build_helper(run)
    info = json.loads(subprocess.run([helper, "info", display_id], capture_output=True,
                                     text=True, check=True).stdout)
    before = debug_windows()
    screen, visible = test_display(before)
    aw, ah = (int(v) for v in args.area.split("x"))
    vx, vy, vw, vh = visible
    aw, ah = min(aw, vw - 40), min(ah, vh - 40)
    area = (vx + vw - aw - 20, vy + vh - ah - 20, aw, ah)
    pointer = (area[0] + area[2] - 1, area[1] + area[3] - 1)
    cap = [area[0] - 10, area[1] - 10, area[2] + 20, area[3] + 20]
    (run / "palette.txt").write_text(capture_frames.palette_lines())

    cap_proc = subprocess.Popen(
        [helper, "stream", display_id, *map(str, cap), str(run), str(run / "palette.txt")],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    cap_out = Lines(cap_proc.stdout)
    if not cap_out.wait_for(r"^started", 10):
        cap_proc.kill()
        sys.exit("capture did not start (Screen Recording access?)")
    # The first frame, before any window of the fixture, is the wallpaper.
    if not cap_out.wait_for(r"^baseline", 3):
        sys.exit("capture took no baseline")

    wm = subprocess.Popen(
        [MEGURIWM, "run", "--manage", BUNDLE,
         "--area", ",".join(map(str, area)), "--pointer", ",".join(map(str, pointer)),
         "--config", str(config_path(args, run)), "--state", str(STATE), "--no-restore",
         "--no-keys", "--commands-stdin", "--redact"]
        + ([] if args.borders else ["--no-borders"])
        + (["--no-clip"] if args.no_clip else []),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    out, err = Lines(wm.stdout), Lines(wm.stderr)
    app = None
    steps = []
    try:
        if not out.wait_for(r"^synced after", 15):
            sys.exit("run did not sync within 15 s: " + " | ".join(err.lines))
        app = App(args, run / "fixture.log")
        known = {}
        for r in range(args.repeat):
            for label_, target, line, setup in steps_once(r == 0):
                before_frames = app.frames() if known else {}
                if target == "wm":
                    *rest, name = line.split()
                    line = " ".join(rest + [str(app.wid(name))])
                t = uptime_ms()
                if target == "wm":
                    wm.stdin.write(line + "\n")
                    wm.stdin.flush()
                else:
                    app.send(line)
                time.sleep(args.step_ms / 1000)
                after_frames = app.frames()
                steps.append({"label": f"{r + 1}: {label_}", "line": line, "t_ms": t,
                              "setup": setup, "before": before_frames,
                              "after": after_frames})
                known = after_frames
        cap_proc.stdin.write("snap last\n")
        cap_proc.stdin.flush()
        time.sleep(0.3)
    finally:
        if app:
            app.proc.terminate()
            app.proc.wait(timeout=5)
            if wm.poll() is None:
                out.wait_for(r"app- \d+ MeguriFixture", 3)
        if wm.poll() is None:
            wm.terminate()
            wm.wait(timeout=5)
        try:
            cap_proc.stdin.write("quit\n")
            cap_proc.stdin.flush()
            cap_proc.wait(timeout=10)
        except (BrokenPipeError, subprocess.TimeoutExpired):
            cap_proc.kill()
    (run / "meguriwm.out").write_text("\n".join(out.lines) + "\n")
    (run / "meguriwm.err").write_text("\n".join(err.lines) + "\n")
    if app:
        (run / "fixture.log").write_text("\n".join(app.out.lines) + "\n")
    tsv = (run / "frames.tsv").read_text().splitlines()
    times = [float(line.split("\t")[1]) for line in tsv]
    gaps = sorted(b - a for a, b in zip(times, times[1:]) if b > a)
    measured = round(1000 / statistics.median(gaps[:max(1, len(gaps) // 2)]), 1) if gaps else None
    meta = {
        "config": {"clip": not args.no_clip, "animations": not args.animations_off,
                   "paint": args.paint, "paint_delay_ms": args.paint_delay_ms,
                   "borders": args.borders, "binary": str(MEGURIWM)},
        "display": {**info, "measured_hz": measured, "id": display_id},
        "area": area, "capture_rect": cap, "step_ms": args.step_ms,
        "steps": steps, "paints": app.paints() if app else [],
    }
    (run / "run.json").write_text(json.dumps(meta, indent=1))
    return run


def short(r):
    c = r["counts"]
    st = {k: v for k, v in c.items() if ":" in k and not k.endswith("slight")}
    return (f"{r['step'][:38]:38} {r['window']} {r['kind'][0][0]}{r['kind'][1][0]} "
            f"n={r['frames']:3} shape={r['shape_first_ms']}/{r['shape_stable_ms']} "
            f"new={r['new_first_ms']}/{r['new_stable_ms']} app={r['app_new_ms']} "
            f"str={c.get('stretched', 0)}{st or ''} sl={c.get('slight', 0)} "
            f"blank={c.get('blank', 0)}({r['ms'].get('blank', 0):.0f}ms) "
            f"bpart={c.get('blank_part', 0)} empty={c.get('empty', 0)} hole={c.get('hole', 0)} "
            f"old={c.get('old', 0)} px={r['period_x_range']} py={r['period_y_range']}")


def report(result, path):
    (path / "summary.json").write_text(json.dumps(result, indent=1))
    lines = [f"{result['run']}", f"config {result['config']}",
             f"display {result['display']} frame_ms={result['frame_ms']:.2f} "
             f"frames={result['frames']}"]
    lines += [short(r) for r in result["resizes"]]
    text = "\n".join(lines)
    (path / "summary.txt").write_text(text + "\n")
    print(text)


def kind_of(r):
    k = set(r["kind"]) - {"same"}
    return "mixed" if len(k) > 1 else k.pop()


def stats(values):
    v = [x for x in values if x is not None]
    if not v:
        return "-"
    return f"{statistics.median(v):.0f} / {max(v):.0f}"


def mean_max(values):
    return f"{statistics.mean(values):.1f} / {max(values):.0f}" if values else "-"


def table(root):
    """Markdown tables over every run under `root` (summary.json, made if missing)."""
    results = []
    for run in sorted(p.parent for p in root.glob("*/run.json")):
        path = run / "summary.json"
        results.append(json.loads(path.read_text()) if path.exists()
                       else capture_frames.analyze_run(run))
    key = lambda c: (not c["animations"], c["paint"], not c["clip"])  # noqa: E731
    results.sort(key=lambda r: key(r["config"]))
    out = ["| config | resizes | stretched (fill / stale / min-whole / min-cut) | slight | "
           "blank frames per shrink (mean / max) | blank frames per grow | blank ms per resize "
           "(mean / max) | part-blank | empty | hole | old | shape ms (median / max) | "
           "new ms (median / max) | app drew ms (median) |",
           "|" + "---|" * 14]
    stale = []
    for res in results:
        c = res["config"]
        name = (f"{'clip' if c['clip'] else 'no-clip'} {'anim' if c['animations'] else 'off'} "
                f"{c['paint']}")
        rs = res["resizes"]
        fm = res["frame_ms"]

        def total(flag):
            return sum(r["counts"].get(flag, 0) for r in rs)

        def axes(suffix):
            return sum(r["counts"].get(f"x:{suffix}", 0) + r["counts"].get(f"y:{suffix}", 0)
                       for r in rs)

        blank_s = [r["ms"].get("blank", 0) / fm for r in rs if kind_of(r) == "shrink"]
        blank_g = [r["ms"].get("blank", 0) / fm for r in rs if kind_of(r) != "shrink"]
        blank_ms = [r["ms"].get("blank", 0) for r in rs]
        cmds = [r for r in rs if r["step"].split(": ", 1)[1].startswith("resize")]
        out.append(
            f"| {name} | {len(rs)} | {total('stretched')} ({axes('fill')} / {axes('stale')} / "
            f"{axes('whole')} / {axes('cut')}) | {total('slight')} | {mean_max(blank_s)} | "
            f"{mean_max(blank_g)} | {mean_max(blank_ms)} | {total('blank_part')} | "
            f"{total('empty')} | {total('hole')} | {total('old')} | "
            f"{stats([r['shape_first_ms'] for r in cmds])} | "
            f"{stats([r['new_stable_ms'] for r in cmds])} | "
            f"{stats([r['app_new_ms'] for r in cmds])} |")
        for r in rs:
            for t, j, flags, _ in r["timeline"]:
                if "x:stale" in flags or "y:stale" in flags or "slight" in flags:
                    stale.append(f"- {name} {r['step']} {r['window']} {r['kind']} "
                                 f"t={t}ms frame {j}: {flags}")
    anim = ["| config | anim lines | took ms (median / max) | paint new / old / blank / unsure | "
            "unpainted | waited ms (median / max) |", "|" + "---|" * 6]
    for res in results:
        c = res["config"]
        name = (f"{'clip' if c['clip'] else 'no-clip'} {'anim' if c['animations'] else 'off'} "
                f"{c['paint']}")
        text = (Path(res["run"]) / "meguriwm.out").read_text()
        lines = ANIM.findall(text)
        paint = [0, 0, 0, 0]
        for m in lines:
            for i in range(4):
                paint[i] += int(m[2 + i] or 0)
        anim.append(f"| {name} | {len(lines)} | {stats([float(m[1]) for m in lines])} | "
                    f"{' / '.join(map(str, paint))} | {sum(int(m[6] or 0) for m in lines)} | "
                    f"{stats([float(m[7]) for m in lines if m[7]])} |")
    text = "\n".join(out + [""] + anim + ["", "Stale or slight frames:"] + (stale or ["- none"]))
    (root / "table.md").write_text(text + "\n")
    print(text)


def main():
    args = parse_args()
    if args.table:
        table(args.table)
        return
    runs = args.analyze or [drive(args)]
    for run in runs:
        report(capture_frames.analyze_run(run), Path(run))


if __name__ == "__main__":
    main()
