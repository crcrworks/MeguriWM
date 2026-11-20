"""Where meguriwm should put the fixture's windows: layout, gaps, floating and parking."""

import math
from typing import NamedTuple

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


def same(a, b):
    return a is not None and b is not None and all(abs(p - q) <= 1 for p, q in zip(a, b))


def shrink(rect, by=BORDER):
    x, y, w, h = rect
    return (x + by, y + by, w - 2 * by, h - 2 * by)


def natural(t, frame):
    """Whether `t` shows a window at its own `frame`: a translation by its origin."""
    if t is None or frame is None:
        return False
    a, b, c, d, tx, ty = t
    return (abs(a - 1) <= 1e-3 and abs(d - 1) <= 1e-3 and abs(b) <= 1e-3 and abs(c) <= 1e-3
            and abs(tx + frame[0]) <= 1 and abs(ty + frame[1]) <= 1)


def at_point_in(rect, frame):
    """Whether `rect` is a point at the centre of `frame`, where meguriwm hides a window
    under its stand-in (scaled by new/old size once the app resizes it)."""
    x, y, w, h = rect
    fx, fy, fw, fh = frame
    return (w <= 10 and h <= 10
            and abs(x - (fx + fw / 2 - 0.5)) <= 1
            and abs(y - (fy + fh / 2 - 0.5)) <= 1)


def contains(rect, x, y):
    return rect[0] <= x < rect[0] + rect[2] and rect[1] <= y < rect[1] + rect[3]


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


class Tiles(NamedTuple):
    """The layout area in the bottom-right corner of the display's `visible` frame,
    and the frames its windows take: one alone (`inset`), two side by side, the
    second split in two, and the first two after a resize. Frames are less `border`."""
    area: tuple
    pointer: tuple
    inset: tuple
    left: tuple
    right: tuple
    top_right: tuple
    bottom_right: tuple
    narrow_left: tuple
    wide_right: tuple

    @classmethod
    def of(cls, visible, border):
        vx, vy, vw, vh = visible
        area = (vx + vw - AREA_W - MARGIN, vy + vh - AREA_H - MARGIN, AREA_W, AREA_H)
        inset = (area[0] + OUTER, area[1] + OUTER, area[2] - 2 * OUTER, area[3] - 2 * OUTER)
        left, right = split(inset)
        top_right, bottom_right = split(right)
        narrow_left, wide_right = split(inset, -RESIZE)
        shared = (share(b, inset)
                  for b in (left, right, top_right, bottom_right, narrow_left, wide_right))
        # New windows split the tile nearest this point, and take its second half (right
        # or bottom): the point is in the bottom right corner of the area.
        pointer = (area[0] + area[2] - 1, area[1] + area[3] - 1)
        return cls(area, pointer, *(shrink(r, border) for r in (inset, *shared)))
