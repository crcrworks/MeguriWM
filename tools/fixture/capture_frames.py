"""Counts what the screen showed during a capture_e2e.py run, frame by frame, from the
class maps capture.m wrote (one byte per pixel, see CLASSES).

The fixture's --paint pattern is measured from each window's top-left, so a window
shown 1:1 keeps its stripes 32 pt apart whatever its size, a scaled one does not, and
its yellow edges say which size it was drawn for. Per resize (a step and a window whose
size changed) this counts, over the frames from the command to the next step:

- stretched: the stripe period along a row (x) or a column (y) is off 32 * scale by
  1 px or more. `fill`: magnified with both of that axis' edges in sight (the whole
  buffer stretched into a larger rect, FILL). `stale`: magnified with an edge cut off
  (a larger buffer under an old scale, clipped). `whole`/`cut` for minified the same
  way. `slight`: off by 0.3 px or more (a 2 % stretch, d = 0.98, is 0.64 px).
- blank: the window's blank colour (the kitty mimic) is 90 % of what it shows in the
  part of the window its old and new frames share; `blank_part`: 10 % or more.
- empty: the chromium mimic's empty colour covers 2 % or more of that part.
- holes: capture.m's green backdrop (or pixels equal to the frame before the run) in
  that part, corners aside.
- shape: the extent along the sampled row and column equals the target frame (2 px).
- new: shape, no stretch, all four edges in sight at the target, no blank or empty.
- old: in shape, pattern on screen, but not new (an old picture, cut or moved).

Times are on CLOCK_UPTIME_RAW in ms, frame times are the frames' display times.
"""

import json
import statistics
import zlib
from pathlib import Path

OTHER, WALL, WHITE, BLACK, EDGE, CORNER = 0, 1, 2, 3, 4, 5
SHARED = (WHITE, BLACK, EDGE, CORNER)
# fixture.m PAINT_FILLS: left, right, blank (kitty), empty (chromium), per window.
FILLS = [
    [(220, 40, 40), (140, 20, 60), (60, 20, 20), (255, 200, 200)],
    [(40, 90, 230), (20, 40, 140), (20, 20, 70), (200, 215, 255)],
    [(40, 180, 70), (20, 100, 40), (20, 60, 25), (200, 255, 210)],
    [(230, 130, 20), (150, 80, 10), (70, 45, 10), (255, 230, 190)],
]
TOLERANCE = 30
PERIOD_PT = 32
CORNER_PT = 30
# A scaled picture blurs its outer pixel: the extent may miss it.
SHAPE_PX = 2


def own(index):
    """Classes of window `index`: left, right, blank, empty."""
    base = 8 + 4 * index
    return base, base + 1, base + 2, base + 3


# capture.m's backdrop: what shows through between and inside the windows.
BACKDROP = (0, 255, 0)


def palette_lines():
    lines = [f"{WALL} {BACKDROP[0]} {BACKDROP[1]} {BACKDROP[2]} {TOLERANCE}",f"{WHITE} 255 255 255 {TOLERANCE}", f"{BLACK} 0 0 0 {TOLERANCE}",
             f"{EDGE} 255 235 0 {TOLERANCE}", f"{CORNER} 255 0 255 {TOLERANCE}"]
    for i, fills in enumerate(FILLS):
        for k, rgb in zip(own(i), fills):
            lines.append(f"{k} {rgb[0]} {rgb[1]} {rgb[2]} {TOLERANCE}")
    return "\n".join(lines) + "\n"


def window_index(name):
    return (ord(name[0]) - ord("A")) % 4


class Frames:
    def __init__(self, run):
        self.data = (run / "frames.bin").read_bytes()
        self.rows = []
        for line in (run / "frames.tsv").read_text().splitlines():
            i, disp, recv, off, length, w, h = line.split("\t")
            self.rows.append((float(disp), int(off), int(length), int(w), int(h)))

    def __len__(self):
        return len(self.rows)

    def time(self, i):
        return self.rows[i][0]

    def map(self, i):
        _, off, length, w, h = self.rows[i]
        return zlib.decompress(self.data[off:off + length]), w, h


def intersect(a, b):
    x0, y0 = max(a[0], b[0]), max(a[1], b[1])
    x1, y1 = min(a[0] + a[2], b[0] + b[2]), min(a[1] + a[3], b[1] + b[3])
    return (x0, y0, x1 - x0, y1 - y0) if x1 > x0 and y1 > y0 else None


class Measure:
    """Reads one window in one class map."""

    def __init__(self, m, w, h, cap, scale):
        self.m, self.w, self.h, self.cap, self.s = m, w, h, cap, scale

    def px(self, gx, gy):
        return round((gx - self.cap[0]) * self.s), round((gy - self.cap[1]) * self.s)

    def at(self, x, y):
        if 0 <= x < self.w and 0 <= y < self.h:
            return self.m[y * self.w + x]
        return OTHER

    def row(self, y, x0, x1):
        x0, x1 = max(0, x0), min(self.w, x1)
        if not 0 <= y < self.h or x1 <= x0:
            return b"", x0
        return self.m[y * self.w + x0:y * self.w + x1], x0

    def col(self, x, y0, y1):
        y0, y1 = max(0, y0), min(self.h, y1)
        if not 0 <= x < self.w or y1 <= y0:
            return b"", y0
        return self.m[y0 * self.w + x:y1 * self.w + x:self.w], y0

    def counts(self, rect, classes, step=3):
        """Counts of `classes` (and the total) over rows `step` px apart in `rect` (pt),
        2 px in from its sides and CORNER_PT off its corners (rounded corners)."""
        x0, y0 = self.px(rect[0], rect[1])
        x1, y1 = self.px(rect[0] + rect[2], rect[1] + rect[3])
        x0, y0, x1, y1 = x0 + 2, y0 + 2, x1 - 2, y1 - 2
        c = round(CORNER_PT * self.s)
        out = dict.fromkeys(classes, 0)
        total = 0
        for y in range(y0, y1, step):
            near = y < y0 + c or y >= y1 - c
            line, _ = self.row(y, x0 + c if near else x0, x1 - c if near else x1)
            total += len(line)
            for k in classes:
                out[k] += line.count(k)
        out["total"] = total
        return out


def runs(line, k):
    """(start, length) of the runs of class `k` in `line`."""
    found, i, n = [], 0, len(line)
    while i < n:
        if line[i] == k:
            j = i
            while j < n and line[j] == k:
                j += 1
            found.append((i, j - i))
            i = j
        else:
            i += 1
    return found


def extent(line, start, allowed, gap=6):
    """The run of `allowed` classes around index `start`, across runs of other colours
    (not the backdrop) up to `gap` long: blends at the stripes' sides in a scaled
    picture, which may come close to another window's colours."""
    if not 0 <= start < len(line) or line[start] not in allowed:
        return None

    def reach(i, step):
        while True:
            j = i + step
            k = 0
            while 0 <= j < len(line) and line[j] not in allowed and line[j] != WALL and k < gap:
                j += step
                k += 1
            if 0 <= j < len(line) and line[j] in allowed:
                i = j
            else:
                return i

    return reach(start, -1), reach(start, 1)


def period(line, a, b, k):
    """Stripe period (px) of class `k` between a and b, from the first and last whole
    stripes: precise to a fraction of a pixel over a window's width."""
    inner = [(s, n) for s, n in runs(line[a:b + 1], k) if s > 0 and s + n < b - a + 1]
    centres = [s + n / 2 for s, n in inner]
    if len(centres) < 3:
        return None
    diffs = [q - p for p, q in zip(centres, centres[1:])]
    med = statistics.median(diffs)
    if med <= 2:
        return None
    span = centres[-1] - centres[0]
    return span / max(1, round(span / med))


def edge_at(line, i, j):
    seg = line[max(0, i):max(0, j)]
    return seg.count(EDGE) >= 2


def measure(fr, name, target, region):
    """What window `name` shows in one frame. `target`: its new frame (pt); `region`:
    the part its old and new frames share (pt)."""
    s = fr.s
    L, R, K, E = own(window_index(name))
    mine = {L, R, K, E}
    allowed = mine | set(SHARED)
    tx, ty = fr.px(target[0], target[1])
    tx1, ty1 = fr.px(target[0] + target[2], target[1] + target[3])
    rx, ry = fr.px(region[0] + region[2] / 2, region[1] + region[3] / 2)
    out = {}
    c = fr.counts(region, (L, R, K, E, WHITE, BLACK, EDGE, WALL, OTHER))
    shown = c[L] + c[R] + c[K] + c[E] + c[WHITE] + c[BLACK] + c[EDGE]
    out["blank_frac"] = c[K] / shown if shown else 0.0
    out["empty_frac"] = c[E] / shown if shown else 0.0
    out["wall_px"] = c[WALL]
    out["other_px"] = c[OTHER]
    out["shown_frac"] = shown / c["total"] if c["total"] else 0.0

    # A row through the middle of the shared part clear of black stripes, and a column
    # clear of white ones.
    margin = round(60 * s)
    half_h = round(region[3] * s / 2) - round(CORNER_PT * s)
    row_y = col_x = None
    for d in range(0, max(1, half_h)):
        for y in (ry - d, ry + d):
            seg, _ = fr.row(y, rx - 20, rx + 20)
            if seg and BLACK not in seg and any(k in mine for k in seg):
                row_y = y
                break
        if row_y is not None:
            break
    half_w = round(region[2] * s / 2) - round(CORNER_PT * s)
    for d in range(0, max(1, half_w)):
        for x in (rx - d, rx + d):
            seg, _ = fr.col(x, ry - 20, ry + 20)
            if seg and WHITE not in seg and any(k in mine for k in seg):
                col_x = x
                break
        if col_x is not None:
            break

    def axis(line, origin, centre, stripe, lo, hi):
        start = centre - origin
        if not 0 <= start < len(line):
            return None
        # Nearest pixel of the window's own colours to the centre.
        for d in range(0, 40):
            if 0 <= start - d < len(line) and line[start - d] in mine:
                start -= d
                break
            if start + d < len(line) and line[start + d] in mine:
                start += d
                break
        else:
            return None
        ext = extent(line, start, allowed)
        if ext is None:
            return None
        a, b = ext
        edge = round(4 * s) + 1
        return {"lo": a + origin, "hi": b + 1 + origin,
                "period": period(line, a, b, stripe),
                "edge_lo": edge_at(line, a, a + edge), "edge_hi": edge_at(line, b + 1 - edge, b + 1),
                "want_lo": lo, "want_hi": hi}

    if row_y is not None:
        line, x0 = fr.row(row_y, tx - margin, tx1 + margin)
        out["x"] = axis(line, x0, rx, WHITE, tx, tx1)
    else:
        out["x"] = None
    if col_x is not None:
        line, y0 = fr.col(col_x, ty - margin, ty1 + margin)
        out["y"] = axis(line, y0, ry, BLACK, ty, ty1)
    else:
        out["y"] = None
    return out


def judge(got, scale):
    """Flags of one window in one frame."""
    want = PERIOD_PT * scale
    flags = set()
    shape = True
    edges = True
    for name in ("x", "y"):
        a = got[name]
        if a is None:
            shape = edges = False
            continue
        if abs(a["lo"] - a["want_lo"]) > SHAPE_PX or abs(a["hi"] - a["want_hi"]) > SHAPE_PX:
            shape = False
        both = a["edge_lo"] and a["edge_hi"]
        if not both:
            edges = False
        p = a["period"]
        if p is None:
            continue
        off = p - want
        if abs(off) >= 1:
            flags.add("stretched")
            if off > 0:
                flags.add(f"{name}:fill" if both else f"{name}:stale")
            else:
                flags.add(f"{name}:whole" if both else f"{name}:cut")
        elif abs(off) >= 0.3:
            flags.add("slight")
            flags.add(f"{name}:slight")
    if got["blank_frac"] >= 0.9:
        flags.add("blank")
    elif got["blank_frac"] >= 0.1:
        flags.add("blank_part")
    if got["empty_frac"] >= 0.02:
        flags.add("empty")
    if got["wall_px"] >= 3:
        flags.add("hole")
    if shape:
        flags.add("shape")
    patterned = got["blank_frac"] < 0.9 and got["shown_frac"] > 0.5
    if (shape and edges and "stretched" not in flags and "slight" not in flags
            and got["blank_frac"] < 0.02 and got["empty_frac"] < 0.02):
        flags.add("new")
    elif shape and patterned and "stretched" not in flags:
        flags.add("old")
    return flags


def axis_kind(before, after):
    def one(a, b):
        return "grow" if b > a + 0.5 else "shrink" if b < a - 0.5 else "same"
    return one(before[2], after[2]), one(before[3], after[3])


def analyze_run(run):
    run = Path(run)
    meta = json.loads((run / "run.json").read_text())
    steps = meta["steps"]
    cap = meta["capture_rect"]
    scale = meta["display"]["scale"]
    frame_ms = 1000 / (meta["display"].get("measured_hz") or meta["display"]["refresh_hz"] or 60)
    frames = Frames(run)
    paints = meta.get("paints", [])
    resizes = []
    fi = 0
    for si, step in enumerate(steps):
        if step.get("setup"):
            continue
        t0 = step["t_ms"]
        t1 = steps[si + 1]["t_ms"] if si + 1 < len(steps) else t0 + meta["step_ms"]
        while fi < len(frames) and frames.time(fi) < t0:
            fi += 1
        idx = []
        j = fi
        while j < len(frames) and frames.time(j) < t1:
            idx.append(j)
            j += 1
        windows = []
        for name, after in step["after"].items():
            before = step["before"].get(name)
            if before is None or after is None:
                continue
            kind = axis_kind(before, after)
            if kind == ("same", "same"):
                continue
            region = intersect(before, after)
            if region is None:
                continue
            windows.append((name, before, after, region, kind))
        if not windows:
            continue
        per = {name: [] for name, *_ in windows}
        for j in idx:
            m, w, h = frames.map(j)
            fr = Measure(m, w, h, cap, scale)
            for name, before, after, region, kind in windows:
                got = measure(fr, name, after, region)
                per[name].append((frames.time(j), judge(got, scale), got, j))
        for name, before, after, region, kind in windows:
            seq = per[name]
            resizes.append(summarize(step, name, before, after, kind, seq, t0, t1, frame_ms,
                                     paints))
    return {"run": str(run), "config": meta["config"], "display": meta["display"],
            "frame_ms": frame_ms, "frames": len(frames), "resizes": resizes}


def summarize(step, name, before, after, kind, seq, t0, t1, frame_ms, paints):
    times = [t for t, *_ in seq]
    ends = times[1:] + [t1]
    durs = [max(0.0, e - t) for t, e in zip(times, ends)]
    counts, ms = {}, {}
    for (t, flags, *_), d in zip(seq, durs):
        for f in flags:
            counts[f] = counts.get(f, 0) + 1
            ms[f] = ms.get(f, 0.0) + d

    def first(flag):
        for t, flags, *_ in seq:
            if flag in flags:
                return round(t - t0, 2)
        return None

    def stable(flag):
        at = None
        for t, flags, *_ in seq:
            if flag in flags:
                if at is None:
                    at = t
            else:
                at = None
        return None if at is None else round(at - t0, 2)

    # The fixture's own draw of the new size (app side).
    size = f"{after[2]:g}x{after[3]:g}"
    app_new = next((round(p["t_ms"] - t0, 2) for p in paints
                    if p["name"] == name and p["kind"] == "new" and p["size"] == size
                    and t0 <= p["t_ms"] < t1), None)
    worst_x = [g["x"]["period"] for _, f, g, _ in seq if g["x"] and g["x"]["period"]]
    worst_y = [g["y"]["period"] for _, f, g, _ in seq if g["y"] and g["y"]["period"]]
    return {
        "step": step["label"], "window": name, "kind": kind,
        "before": before, "after": after,
        "frames": len(seq),
        "counts": counts, "ms": {k: round(v, 2) for k, v in ms.items()},
        "shape_first_ms": first("shape"), "shape_stable_ms": stable("shape"),
        "new_first_ms": first("new"), "new_stable_ms": stable("new"),
        "app_new_ms": app_new,
        "period_x_range": [round(min(worst_x), 2), round(max(worst_x), 2)] if worst_x else None,
        "period_y_range": [round(min(worst_y), 2), round(max(worst_y), 2)] if worst_y else None,
        "timeline": [[round(t - t0, 2), j, sorted(f),
                      {k: g[k] for k in ("blank_frac", "empty_frac", "wall_px")}]
                     for t, f, g, j in seq],
    }


def render(run, index, path):
    """Writes frame `index`'s class map as a PPM picture (wallpaper in green, unknown
    in grey), to look at what was counted."""
    frames = Frames(Path(run))
    m, w, h = frames.map(index)
    colours = {OTHER: (128, 128, 128), WALL: (0, 255, 0), WHITE: (255, 255, 255),
               BLACK: (0, 0, 0), EDGE: (255, 235, 0), CORNER: (255, 0, 255)}
    for i, fills in enumerate(FILLS):
        for k, rgb in zip(own(i), fills):
            colours[k] = rgb
    lut = bytearray()
    for k in range(256):
        lut += bytes(colours.get(k, (0, 128, 255)))
    pixels = bytearray(w * h * 3)
    for i, k in enumerate(m):
        pixels[3 * i:3 * i + 3] = lut[3 * k:3 * k + 3]
    Path(path).write_bytes(f"P6 {w} {h} 255\n".encode() + bytes(pixels))
