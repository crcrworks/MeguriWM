"""Display selection shared by the fixture E2E tests."""

import os
import re
import sys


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
