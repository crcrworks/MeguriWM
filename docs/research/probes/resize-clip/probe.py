"""Shared by run.py and verify.py: the payload protocol (ctypes mirror of protocol.h),
the helper tool, and pixel analysis of captures. Standard library only."""

import ctypes as C
import json
import os
import socket
import struct
import subprocess
import time
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAGIC = 0x4D474331
SOCKET = f"/tmp/meguri-clip-probe-{os.getuid()}.sock"
MAX_WINDOWS, MAX_OPS, MAX_RECTS = 4, 8, 64

PING, SNAPSHOT, APPLY, RESTORE, STOP, STATE, CAPS = range(7)
(OP_TRANSFORM, OP_GLOBAL_CLIP, OP_SHAPE, OP_CORNER_RADIUS, OP_LOCKED_BOUNDS, OP_CLEAR_LOCKED,
 OP_MOVE, OP_ALPHA, OP_OVERLAY_GROUP, OP_OVERLAY_CONTEXT, OP_SYSTEM_CORNER_RADIUS) = range(1, 12)
F_NULL_REGION, F_EMPTY_REGION, F_AT_PLACE, F_EXPERIMENTAL = 1, 2, 4, 8
S_COPY_SHAPES, S_RESTORE_HUGE, S_RESTORE_COPIES = 1, 2, 4
DEFAULT_PLACE = 0x7FFFFEFF
SYMBOLS = ["SLSMainConnectionID", "SLSGetWindowBounds", "SLSGetWindowTransform",
           "SLSGetWindowAlpha", "SLSGetWindowOwner", "SLSConnectionGetPID",
           "SLSMoveWindowWithGroup", "SLSTransactionCreate", "SLSTransactionCommit",
           "SLSTransactionSetWindowTransform", "SLSTransactionSetWindowAlpha",
           "SLSTransactionMoveWindowWithGroup", "SLSTransactionSetWindowCornerRadius",
           "SLSTransactionSetWindowSystemCornerRadius", "CGSNewRegionWithRect",
           "CGSNewRegionWithRectList", "CGSNewEmptyRegion",
           "SLSTransactionSetWindowGlobalClipShape", "SLSTransactionSetWindowShape",
           "SLSTransactionSetWindowLockedBoundsAtPlace", "SLSTransactionSetWindowLockedBounds",
           "SLSTransactionClearWindowLockedBoundsAtPlace",
           "SLSTransactionClearWindowLockedBounds", "SLSCopyWindowClipShape",
           "SLSCopyWindowShape", "SLSTransactionSetWindowCreatesOverlayCompositingGroup",
           "SLSTransactionSetWindowOverlayContext", "CGSGetRegionBounds", "CGSRegionIsEmpty"]
STATUS = {0: "ok", -10: "bad request", -11: "session exists", -12: "not the fixture",
          -13: "read failed", -14: "window not in session", -15: "unknown command",
          -16: "unknown op", -20: "symbol missing", -21: "region failed",
          -22: "experimental op not enabled", -23: "no session", -99: "exception"}


class Op(C.Structure):
    _fields_ = [("kind", C.c_uint32), ("wid", C.c_uint32), ("flags", C.c_uint32),
                ("rect_offset", C.c_uint32), ("rect_count", C.c_uint32),
                ("reserved", C.c_uint32), ("v", C.c_double * 8)]


class Request(C.Structure):
    _fields_ = [("magic", C.c_uint32), ("command", C.c_uint32), ("method", C.c_uint32),
                ("owner_pid", C.c_uint32), ("window_count", C.c_uint32),
                ("op_count", C.c_uint32), ("flags", C.c_uint32), ("target", C.c_uint32),
                ("wids", C.c_uint32 * MAX_WINDOWS), ("ops", Op * MAX_OPS),
                ("rects", (C.c_double * 4) * MAX_RECTS)]


class Response(C.Structure):
    _fields_ = [("magic", C.c_uint32), ("status", C.c_int32), ("dock_pid", C.c_int32),
                ("count", C.c_int32), ("build_ns", C.c_double), ("region_ns", C.c_double),
                ("commit_ns", C.c_double), ("service_ns", C.c_double),
                ("op_status", C.c_int32 * MAX_OPS), ("state", C.c_double * 16),
                ("caps", C.c_uint64)]


SIZES = {"MgcOp": C.sizeof(Op), "MgcRequest": C.sizeof(Request), "MgcResponse": C.sizeof(Response)}


class ProbeError(RuntimeError):
    pass


class Disconnected(ProbeError):
    pass


def op(kind, wid, v=(), rects=(), flags=0):
    return {"kind": kind, "wid": wid, "v": list(v), "rects": [list(r) for r in rects], "flags": flags}


class Probe:
    """One connection to the payload. Closing it makes the payload restore and forget
    the session."""

    def __init__(self, path=SOCKET, timeout=4.0):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(timeout)
        self.sock.connect(path)

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass

    def call(self, command, ops=(), wids=(), owner_pid=0, flags=0, method=0, target=0, check=True):
        q = Request(magic=MAGIC, command=command, method=method, owner_pid=owner_pid,
                    flags=flags, target=target)
        if len(wids) > MAX_WINDOWS or len(ops) > MAX_OPS:
            raise ProbeError("too many windows or ops")
        q.window_count = len(wids)
        for i, w in enumerate(wids):
            q.wids[i] = w
        q.op_count = len(ops)
        pool = 0
        for i, o in enumerate(ops):
            d = q.ops[i]
            d.kind, d.wid, d.flags = o["kind"], o["wid"], o.get("flags", 0)
            for k, x in enumerate(o.get("v", ())):
                d.v[k] = x
            rects = o.get("rects", ())
            if pool + len(rects) > MAX_RECTS:
                raise ProbeError("rect pool full")
            d.rect_offset, d.rect_count = pool, len(rects)
            for r in rects:
                for k in range(4):
                    q.rects[pool][k] = r[k]
                pool += 1
        t0 = time.perf_counter_ns()
        try:
            self.sock.sendall(bytes(q))
            data = b""
            while len(data) < C.sizeof(Response):
                part = self.sock.recv(C.sizeof(Response) - len(data))
                if not part:
                    raise Disconnected("payload closed the connection (Dock gone?)")
                data += part
        except (BrokenPipeError, ConnectionResetError) as e:
            raise Disconnected(str(e)) from e
        rtt = time.perf_counter_ns() - t0
        r = Response.from_buffer_copy(data)
        out = {"status": r.status, "status_text": STATUS.get(r.status, "?"), "dock_pid": r.dock_pid,
               "count": r.count, "build_ns": r.build_ns, "region_ns": r.region_ns,
               "commit_ns": r.commit_ns, "service_ns": r.service_ns, "rtt_ns": rtt,
               "op_status": list(r.op_status)[:max(len(ops), 5)], "state": list(r.state),
               "caps": r.caps}
        if r.magic != MAGIC:
            raise ProbeError(f"bad magic in response: {out}")
        if check and r.status:
            raise ProbeError(f"command {command} failed: {out}")
        return out

    def caps(self):
        bits = self.call(CAPS)["caps"]
        return {name: bool(bits >> i & 1) for i, name in enumerate(SYMBOLS)}

    def state(self, wid):
        r = self.call(STATE, target=wid)
        s = r["state"]
        return {"bounds": s[0:4], "transform": s[4:10], "alpha": s[10],
                "clip": {"read": s[11], "bounds": s[12:16]},
                "shape": {"read": r["op_status"][0], "bounds": r["op_status"][1:5]}}


# ---------------------------------------------------------------- helper tool

class Tool:
    def __init__(self, runtime, display):
        self.path = str(Path(runtime) / "tool")
        self.display = str(display)

    def json(self, *args, timeout=15):
        out = subprocess.run([self.path, *map(str, args)], capture_output=True, text=True,
                             timeout=timeout)
        if out.returncode:
            raise ProbeError(f"tool {args[0]} failed ({out.returncode}): {out.stderr.strip()}")
        return json.loads(out.stdout) if out.stdout.strip() else {}

    def display_info(self):
        return self.json("display", self.display)

    def capture(self, rect, out):
        out = Path(out)
        out.parent.mkdir(parents=True, exist_ok=True)
        self.json("capture", self.display, *fmt(rect), out)
        return Image.load(out)

    def capture_window(self, wid, out):
        out = Path(out)
        out.parent.mkdir(parents=True, exist_ok=True)
        self.json("capture-window", wid, out)
        return Image.load(out)

    def hit(self, x, y):
        return self.json("hit", x, y)

    def click(self, x, y):
        self.json("click", x, y)

    def ax_frame(self, pid, wid, rect, order="pos,size"):
        return self.json("ax-frame", pid, wid, *fmt(rect), order)

    def ax_trusted(self):
        return subprocess.run([self.path, "ax-trusted"]).returncode == 0

    def burst(self, rect, seconds, outdir):
        """Start streaming; returns once frames flow. Call .wait() for the frames."""
        return Burst(self, rect, seconds, outdir)


class Burst:
    def __init__(self, tool, rect, seconds, outdir):
        self.outdir = Path(outdir)
        self.proc = subprocess.Popen([tool.path, "burst", tool.display, *fmt(rect), str(seconds),
                                      str(self.outdir)], stdout=subprocess.PIPE, text=True)
        line = self.proc.stdout.readline().strip()
        if line != "started":
            self.proc.kill()
            raise ProbeError("burst capture did not start (screen recording permission?)")

    def wait(self):
        self.proc.wait(timeout=30)
        if self.proc.returncode:
            raise ProbeError(f"burst failed with {self.proc.returncode}")
        index = json.loads((self.outdir / "index.json").read_text())
        return [Image.from_frame(self.outdir, index, f) for f in index["frames"]]


def fmt(rect):
    return [f"{v:.1f}" for v in rect]


def uptime_ms():
    return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW) / 1e6


# ---------------------------------------------------------------- pixels

def classify(r, g, b):
    """One letter per pattern colour: R B W K Y M (fixture), G (backdrop, also under a
    shadow), '?' for anything else (antialiasing, traffic lights, desktop)."""
    if g >= 60 and r < g * 0.6 and b < g * 0.6:
        return "G"
    if r >= 120 and g < r * 0.45 and b < r * 0.45:
        return "R"
    if b >= 120 and r < b * 0.45 and g < b * 0.6:
        return "B"
    if r >= 150 and g >= 150 and b < min(r, g) * 0.5:
        return "Y"
    if r >= 150 and b >= 150 and g < min(r, b) * 0.5:
        return "M"
    if r >= 180 and g >= 180 and b >= 180:
        return "W"
    if r < 70 and g < 70 and b < 70:
        return "K"
    return "?"


WINDOW = set("RBWKYM")


class Image:
    """A BGRA capture of `rect` (global points) at `scale` px per point."""

    def __init__(self, data, width, height, row, rect, scale, path=None, meta=None):
        self.data, self.width, self.height, self.row = data, width, height, row
        self.rect, self.scale, self.path, self.meta = rect, scale, path, meta or {}

    @classmethod
    def load(cls, out, keep_raw=None):
        out = Path(out)
        meta = json.loads(Path(f"{out}.json").read_text())
        raw = Path(f"{out}.bgra")
        data = raw.read_bytes()
        if not (keep_raw if keep_raw is not None else os.environ.get("MGC_KEEP_RAW")):
            raw.unlink()
        scale = meta.get("scale", 1)
        rect = meta.get("rect") or [0, 0, meta["width"] / scale, meta["height"] / scale]
        return cls(data, meta["width"], meta["height"], meta["bytes_per_row"], rect, scale,
                   Path(f"{out}.png"), meta)

    @classmethod
    def from_frame(cls, outdir, index, f):
        raw = outdir / f["file"]
        data = raw.read_bytes()
        if not os.environ.get("MGC_KEEP_RAW"):
            raw.unlink()
        return cls(data, f["width"], f["height"], f["bytes_per_row"], index["rect"], index["scale"],
                   raw.with_suffix(".png"), f)

    def px(self, ix, iy):
        if not (0 <= ix < self.width and 0 <= iy < self.height):
            return None
        o = iy * self.row + ix * 4
        d = self.data
        return d[o + 2], d[o + 1], d[o], d[o + 3]

    def at(self, gx, gy):
        """Pixel at a global point (the pixel whose top-left corner is nearest)."""
        return self.px(int((gx - self.rect[0]) * self.scale), int((gy - self.rect[1]) * self.scale))

    def cls_at(self, gx, gy):
        p = self.at(gx, gy)
        return "-" if p is None else classify(*p[:3])

    def row_classes(self, gy, x0, x1):
        """Classes along global row gy, one per pixel from x0 to x1 (points)."""
        iy = int((gy - self.rect[1]) * self.scale)
        a = max(0, int((x0 - self.rect[0]) * self.scale))
        b = min(self.width, int((x1 - self.rect[0]) * self.scale))
        out = []
        for ix in range(a, b):
            p = self.px(ix, iy)
            out.append("-" if p is None else classify(*p[:3]))
        return "".join(out), self.rect[0] + a / self.scale

    def col_classes(self, gx, y0, y1):
        ix = int((gx - self.rect[0]) * self.scale)
        a = max(0, int((y0 - self.rect[1]) * self.scale))
        b = min(self.height, int((y1 - self.rect[1]) * self.scale))
        out = []
        for iy in range(a, b):
            p = self.px(ix, iy)
            out.append("-" if p is None else classify(*p[:3]))
        return "".join(out), self.rect[1] + a / self.scale

    def save_png(self, path):
        """Minimal RGBA PNG writer, for burst frames worth looking at."""
        rows = []
        for y in range(self.height):
            line = bytearray(self.data[y * self.row:y * self.row + self.width * 4])
            line[0::4], line[2::4] = line[2::4], line[0::4]
            rows.append(b"\0" + bytes(line))

        def chunk(tag, body):
            return (struct.pack(">I", len(body)) + tag + body
                    + struct.pack(">I", zlib.crc32(tag + body) & 0xFFFFFFFF))
        png = (b"\x89PNG\r\n\x1a\n"
               + chunk(b"IHDR", struct.pack(">IIBBBBB", self.width, self.height, 8, 6, 0, 0, 0))
               + chunk(b"IDAT", zlib.compress(b"".join(rows), 6)) + chunk(b"IEND", b""))
        Path(path).write_bytes(png)


def span(classes, start, scale, members=WINDOW):
    """First and last pixel (as points) whose class is in `members`, or None."""
    first = next((i for i, c in enumerate(classes) if c in members), None)
    if first is None:
        return None
    last = len(classes) - 1 - next(i for i, c in enumerate(reversed(classes)) if c in members)
    return [start + first / scale, start + (last + 1) / scale]


def visible_bbox(img, probe_rect):
    """Bounding box (global points) of the fixture's pixels, from 3 rows and 3 columns
    through `probe_rect` (the area the window may cover). Rows skip the titlebar."""
    x, y, w, h = probe_rect
    xs, ys = [], []
    for fy in (0.35, 0.55, 0.8):
        cl, s = img.row_classes(y + h * fy, img.rect[0], img.rect[0] + img.rect[2])
        sp = span(cl, s, img.scale)
        if sp:
            xs.append(sp)
    for fx in (0.45, 0.6, 0.8):
        cl, s = img.col_classes(x + w * fx, img.rect[1], img.rect[1] + img.rect[3])
        sp = span(cl, s, img.scale)
        if sp:
            ys.append(sp)
    if not xs or not ys:
        return None
    return [round(min(a for a, _ in xs), 2), round(min(a for a, _ in ys), 2),
            round(max(b for _, b in xs) - min(a for a, _ in xs), 2),
            round(max(b for _, b in ys) - min(a for a, _ in ys), 2)]


def rect_close(a, b, tol=1.5):
    return a is not None and b is not None and all(abs(p - q) <= tol for p, q in zip(a, b))


def inside(rect, gx, gy):
    return rect[0] <= gx < rect[0] + rect[2] and rect[1] <= gy < rect[1] + rect[3]


def area_stats(img, region, exclude=None, stride=3, margin=2.0):
    """Class counts over `region` minus `exclude` (both global points), sampling every
    `stride` px and skipping `margin` points around the exclusion's edge."""
    counts = {}
    x, y, w, h = region
    step = stride / img.scale
    gy = y + step / 2
    ex = None if exclude is None else [exclude[0] - margin, exclude[1] - margin,
                                       exclude[2] + 2 * margin, exclude[3] + 2 * margin]
    while gy < y + h:
        gx = x + step / 2
        while gx < x + w:
            if ex is None or not inside(ex, gx, gy):
                c = img.cls_at(gx, gy)
                counts[c] = counts.get(c, 0) + 1
            gx += step
        gy += step
    total = sum(counts.values()) or 1
    return {"total": total, "green": counts.get("G", 0) / total,
            "window": sum(v for k, v in counts.items() if k in WINDOW) / total,
            "counts": counts}


def match_ratio(img, base, region, stride=3, inset=3.0):
    """Fraction of sampled points in `region` whose class equals the baseline's."""
    x, y, w, h = region[0] + inset, region[1] + inset, region[2] - 2 * inset, region[3] - 2 * inset
    step = stride / img.scale
    same = total = 0
    gy = y
    while gy < y + h:
        gx = x
        while gx < x + w:
            a, b = img.cls_at(gx, gy), base.cls_at(gx, gy)
            if b != "?":
                total += 1
                same += a == b
            gx += step
        gy += step
    return round(same / total, 4) if total else None


def stripes(img, gy, x0, x1):
    """White stripe runs along a row: centres (points), widths (px), median period (px)."""
    cl, s = img.row_classes(gy, x0, x1)
    runs, i = [], 0
    while i < len(cl):
        if cl[i] == "W":
            j = i
            while j < len(cl) and cl[j] == "W":
                j += 1
            runs.append((i, j - i))
            i = j
        else:
            i += 1
    centres = [s + (a + n / 2) / img.scale for a, n in runs]
    diffs = sorted((centres[k + 1] - centres[k]) * img.scale for k in range(len(centres) - 1))
    period = diffs[len(diffs) // 2] if diffs else None
    return {"centres": [round(c, 2) for c in centres], "widths_px": [n for _, n in runs],
            "period_px": period}


def content_shift(img, base, gy, x0, x1, max_shift_pt=260):
    """Horizontal shift (points) that best aligns this row with the baseline's row, and
    the fraction of matching window pixels at that shift."""
    a, _ = img.row_classes(gy, x0, x1)
    b, _ = base.row_classes(gy, x0, x1)
    best = (None, -1.0)
    limit = int(max_shift_pt * img.scale)
    # Smallest |shift| first, so that the pattern's period cannot win a tie.
    for sh in sorted(range(-limit, limit + 1), key=abs):
        same = total = 0
        for i in range(max(0, -sh), min(len(a), len(b) - sh)):
            ca, cb = a[i], b[i + sh]
            if ca in WINDOW and cb in WINDOW:
                total += 1
                same += ca == cb
        if total > 20 and same / total > best[1]:
            best = (sh, same / total)
    return {"shift_pt": None if best[0] is None else round(-best[0] / img.scale, 2),
            "match": round(best[1], 4)}


def green_level(img, region, stride=2):
    """Mean green channel of backdrop pixels in `region` (darker = shadow)."""
    x, y, w, h = region
    step = stride / img.scale
    vals = []
    gy = y
    while gy < y + h:
        gx = x
        while gx < x + w:
            p = img.at(gx, gy)
            if p and classify(*p[:3]) == "G":
                vals.append(p[1])
            gx += step
        gy += step
    return sum(vals) / len(vals) if vals else None


def shadow_profile(img, box):
    """Shadow strength (1 - band green / far green) in a 24 pt band outside each side of
    `box`, relative to a band 70-90 pt away."""
    x, y, w, h = box
    far = green_level(img, [x - 90, y + h + 70, w + 180, 20]) or green_level(img, [x - 90, y - 90, w + 180, 20])
    out = {}
    for side, band in {"bottom": [x, y + h + 2, w, 24], "top": [x, y - 26, w, 24],
                       "left": [x - 26, y, 24, h], "right": [x + w + 2, y, 24, h]}.items():
        g = green_level(img, band)
        out[side] = None if g is None or not far else round(1 - g / far, 4)
    out["far_green"] = far
    return out


def corner_insets(img, box):
    """For each corner of `box`: how far (points) along the inward diagonal the first
    window pixel is. ~0 for a square corner, ~0.29 r for radius r."""
    x, y, w, h = box
    out = {}
    for name, (cx, cy, dx, dy) in {"tl": (x, y, 1, 1), "tr": (x + w, y, -1, 1),
                                   "bl": (x, y + h, 1, -1), "br": (x + w, y + h, -1, -1)}.items():
        d = 0.0
        step = 1 / img.scale
        found = None
        while d < 40:
            c = img.cls_at(cx + dx * (d + step / 2), cy + dy * (d + step / 2))
            if c in WINDOW:
                found = d
                break
            d += step
        out[name] = None if found is None else round(found, 2)
    return out


def rounded_rects(rect, radius, step=2.0):
    """A rounded rectangle as horizontal strips (for CGSNewRegionWithRectList)."""
    import math
    x, y, w, h = rect
    rects = []
    k = 0.0
    while k < radius:
        dy = radius - (k + step / 2)
        inset = radius - math.sqrt(max(0.0, radius * radius - dy * dy))
        rects.append([x + inset, y + k, w - 2 * inset, step])
        rects.append([x + inset, y + h - k - step, w - 2 * inset, step])
        k += step
    rects.append([x, y + radius, w, h - 2 * radius])
    return rects


def percentiles(values):
    v = sorted(values)
    if not v:
        return None
    import math
    return {"n": len(v), "p50": v[len(v) // 2], "p95": v[math.ceil(0.95 * len(v)) - 1],
            "max": v[-1], "mean": sum(v) / len(v)}
