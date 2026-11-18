#!/usr/bin/env python3
"""End-to-end check of taking windows' shadows away.

Runs `meguriwm run --manage dev.meguri.fixture` confined to a rectangle in the
bottom-right corner of the test display, as tile_e2e.py does, twice, with the
built-in config plus:
- `decoration.shadow.enabled = false`: every fixture window goes without its shadow,
  also once focused, moved by a switch and back, and resized;
- a window rule `no_shadow` for the focused window (`match = { focus = true }`) and
  a workspace rule `no_shadow` for workspace 2: the focused window goes without its
  shadow and the other on workspace 1 has it, the two swap when the focus moves,
  and the window on workspace 2 goes without it.
The fixture's `commands` scenario opens its windows: A and B on workspace 1, C on
workspace 2. A window without its shadow has tag bit 3 (docs/research/poc-results.md,
1-6), read with `SLSGetWindowTags`. Once meguriwm stops (SIGTERM), every fixture
window has its shadow back. Focusing activates the fixture, which takes focus from
the app you are using.

Needs the Dock bridge of this build (`meguriwm dock inject`).
Usage: tools/fixture/shadow_e2e.py [--log PATH]
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import ctypes
import signal
import subprocess
import sys
import time
from pathlib import Path

from display import test_display
from tile_e2e import (AREA_H, AREA_W, BUNDLE, CONFIG, FIXTURE, LOOK_S, MARGIN, MEGURIWM,
                      SETTLE_S, SKY, STATE, Lines, bounds, debug_windows, natural,
                      transform)

NO_SHADOW = 1 << 3
SKY.SLSGetWindowTags.argtypes = [ctypes.c_int, ctypes.c_uint32,
                                 ctypes.POINTER(ctypes.c_uint64), ctypes.c_int]
SKY.SLSGetWindowTags.restype = ctypes.c_int

DISABLED = """
hl.config({ decoration = { shadow = { enabled = false } } })
"""
RULES = """
hl.window_rule({ match = { focus = true }, no_shadow = true })
hl.workspace_rule({ workspace = "2", no_shadow = true })
"""


def shadowless(wid):
    """Whether `wid` goes without its shadow (tag bit 3), or None if unread."""
    tags = ctypes.c_uint64(0)
    if SKY.SLSGetWindowTags(SKY.SLSMainConnectionID(), wid, ctypes.byref(tags), 64):
        return None
    return bool(tags.value & NO_SHADOW)


def run(name, settings, scenario, checks, log):
    config = STATE.parent / f"shadow-{name}.lua"
    config.write_text(CONFIG.read_text() + settings)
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
    wid = {}
    fx = fx_out = None

    def check(what, ok, detail=""):
        checks.append((f"{name}: {what}", bool(ok), detail))
        return bool(ok)

    def command(line):
        wm.stdin.write(line + "\n")
        wm.stdin.flush()

    def send(line):
        fx.stdin.write(line + "\n")
        fx.stdin.flush()

    def open_window(n):
        mark = len(fx_out.lines)
        send(f"open {n}")
        m = fx_out.wait_for(rf" create {n} wid=(\d+) ", 3, mark)
        if not m:
            sys.exit(f"fixture window {n} did not open")
        wid[n] = int(m[1])

    def settle():
        time.sleep(SETTLE_S)
        deadline = time.monotonic() + LOOK_S
        while time.monotonic() < deadline:
            if all(natural(transform(w), bounds(w)) for w in wid.values()):
                break
            time.sleep(0.02)

    def become(what, want, timeout=1.0):
        """Within `timeout`, whether the windows named go without their shadow is
        `want`; and it stays so for a while (an app that sets its tags back would
        bring the shadow back)."""
        deadline = time.monotonic() + timeout
        while True:
            have = {n: shadowless(wid[n]) for n in want}
            if have == want:
                time.sleep(0.3)
                have = {n: shadowless(wid[n]) for n in want}
                return check(what, have == want, f"then {have}")
            if time.monotonic() >= deadline:
                return check(what, False, f"{have}")
            time.sleep(0.01)

    def stopped():
        wm.terminate()
        wm.wait(timeout=5)
        check("meguriwm exits with the signal's status", wm.returncode == 128 + signal.SIGTERM,
              f"status {wm.returncode}")
        become("once meguriwm stops, every window has its shadow back",
               {"A": False, "B": False, "C": False})

    try:
        if not out.wait_for(r"synced after", 10):
            sys.exit("meguriwm did not start")
        fx = subprocess.Popen([FIXTURE, "--scenario", "commands"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
        fx_out = Lines(fx.stdout)
        if not fx_out.wait_for(r"pid=(\d+)", 5):
            sys.exit("the fixture did not start")
        for n in "ABC":
            open_window(n)
        settle()
        command(f"movetoworkspacesilent 2 {wid['C']}")
        settle()
        scenario(wid, command, settle, become, send)
        stopped()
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
    if log:
        log.with_name(f"{log.stem}-{name}{log.suffix}").write_text("\n".join(out.lines) + "\n")
    # meguriwm names the config it runs at start: not a warning.
    warnings = [l for l in err.lines
                if not (l.startswith("meguriwm: config: ") and l.endswith(config.name))]
    checks.append((f"{name}: no warnings on stderr", not warnings, " | ".join(warnings)))


def disabled(wid, command, settle, become, send):
    become("with shadows disabled, no window has its shadow",
           {"A": True, "B": True, "C": True})
    command(f"focus left {wid['B']}")
    settle()
    become("focused, A still has none", {"A": True, "B": True})
    command("workspace 2")
    settle()
    command("workspace 1")
    settle()
    become("switched away and back, none has it", {"A": True, "B": True, "C": True})
    command(f"resize 50 50 {wid['A']}")
    settle()
    become("resized, none has it", {"A": True, "B": True})


def rules(wid, command, settle, become, send):
    # Opened while another app is in front: none is focused.
    become("unfocused windows on workspace 1 have their shadow, the one on workspace 2 "
           "has none", {"A": False, "B": False, "C": True})
    command(f"focus left {wid['B']}")
    become("the focused window goes without its shadow", {"A": True, "B": False})
    command(f"focus right {wid['A']}")
    become("the focus moving gives it back and takes the other's", {"A": False, "B": True})


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")
    checks = []
    run("disabled", DISABLED, disabled, checks, args.log)
    run("rules", RULES, rules, checks, args.log)
    failed = 0
    for name, ok, detail in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
