#!/usr/bin/env python3
"""End-to-end check of tiling with the self-driven fixture.

Only the fixture's windows may move: the frames of every other window (read through
`debug windows`, kept in memory, never printed) must be the same before and after.

--focus activates the fixture, which takes focus from the app you are using, and
moves the pointer over its windows for a moment. Tiles go behind every window of an
app out of scope, so where another app's window overlaps the area, the steps that
press or point at tiles are skipped; move those windows off the bottom-right corner
of the test display to run them.

Needs the Dock bridge of this build: `meguriwm dock inject`.
Usage: tools/fixture/tile_e2e.py [--step-ms N] [--no-animations | --animations-off]
                                 [--no-borders] [--no-clip] [--focus] [--spring] [--log PATH]
Build first: cargo build && tools/fixture/build.sh

The steps are in tiling/scenarios.py, the checks they make in tiling/session.py.
"""

import argparse
import sys
from pathlib import Path

from tiling import report, scenarios
from tiling.harness import CONFIG, FIXTURE, MEGURIWM, STATE
from tiling.session import Session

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


def parse_args():
    parser = argparse.ArgumentParser()
    parser.add_argument("--step-ms", type=int, default=1500)
    parser.add_argument("--no-animations", action="store_true", help="run meguriwm without them")
    parser.add_argument("--animations-off", action="store_true",
                        help="turn animations off in the config (drags keep transforms)")
    parser.add_argument("--no-borders", action="store_true", help="run meguriwm without them")
    parser.add_argument("--no-clip", action="store_true",
                        help="run meguriwm without global clip (legacy scaling)")
    parser.add_argument("--focus", action="store_true", help="also check focus commands")
    parser.add_argument("--spring", action="store_true",
                        help="move windows and switch workspaces along a spring")
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    if args.no_animations and args.animations_off:
        sys.exit("--no-animations and --animations-off do not go together")
    return args


def config_for(args):
    if not (args.spring or args.animations_off):
        return CONFIG
    extra = (SPRING if args.spring else "") + (ANIMATIONS_OFF if args.animations_off else "")
    config = STATE.parent / ("spring.lua" if args.spring else "animations-off.lua")
    config.write_text(CONFIG.read_text() + extra)
    # meguriwm names it as resolved (/private/var, not /var).
    return config.resolve()


def main():
    args = parse_args()
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")
    session = Session(args, config_for(args))
    try:
        scenarios.run(session)
    finally:
        session.stop()
    report.after_exit(session)
    figures = report.from_output(session)
    sys.exit(1 if report.print_results(session, figures) else 0)


if __name__ == "__main__":
    main()
