#!/usr/bin/env python3
"""Resize-clip probe: can a window be shown 1:1, cropped by WindowServer
(SLSTransactionSetWindowGlobalClipShape), while it is already resized to its final
size by AX? Runs Tests 1-7 against the probe fixture on the test display, saves
captures, and writes results.json and summary.txt.

Run on a virtual display, after build.sh and with the payload in Dock:
  tools/fixture/with_virtual_display.py -- \
      python3 docs/research/probes/resize-clip/run.py --runtime /tmp/mg-clip [--only 1,2]

It touches only the fixture it starts (the payload checks the PID and the binary
name), and restores every change after each scenario, on error, and on Ctrl-C (by
closing the connection, which makes the payload restore).
"""

import argparse
import json
import math
import os
import select
import subprocess
import sys
import time
import traceback
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import probe as P  # noqa: E402

TESTS = {}


def test(n, title):
    def wrap(fn):
        TESTS[n] = (title, fn)
        return fn
    return wrap


class Session:
    def __init__(self, args, out):
        self.args, self.out = args, out
        self.tool = P.Tool(args.runtime, args.display)
        self.fixture = None
        self.probe = None
        self.sign = 1  # display shift = sign * (-delta tx); measured in Test 2
        self.dir = out
        self.flagged_png = 0
        self.display_bounds = self.tool.display_info()["bounds"]

    # ------------------------------------------------------------ lifecycle
    def start_fixture(self):
        fxdir = self.out / "fixture"
        fxdir.mkdir(parents=True, exist_ok=True)
        cmd = [str(self.args.runtime / "meguri-clip-fixture"), str(fxdir), "--display",
               str(self.args.display), "--origin", self.args.origin, "--size", self.args.size]
        if self.args.borderless:
            cmd.append("--borderless")
        self.fixture = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        line = self.read_fixture(10)
        if not line.startswith("ready"):
            raise P.ProbeError(f"fixture did not start: {line!r}")
        m = json.loads((fxdir / "windows.json").read_text())
        self.pid, self.wid = m["pid"], m["target"]["wid"]
        self.backdrop = m["backdrop"]["wid"]
        self.T0 = [float(v) for v in m["target"]["frame"]]
        self.clicks = fxdir / "clicks.csv"
        time.sleep(0.3)

    def read_fixture(self, timeout):
        if not select.select([self.fixture.stdout], [], [], timeout)[0]:
            return ""
        return self.fixture.stdout.readline().strip()

    def stop_fixture(self):
        if self.fixture and self.fixture.poll() is None:
            try:
                self.fixture.stdin.write("quit\n")
                self.fixture.stdin.flush()
                self.fixture.wait(timeout=5)
            except (OSError, subprocess.TimeoutExpired):
                self.fixture.terminate()
                self.fixture.wait(timeout=5)
        self.fixture = None

    def connect(self):
        self.probe = P.Probe(self.args.socket)
        flags = P.S_COPY_SHAPES if self.args.copy_shapes else 0
        r = self.probe.call(P.SNAPSHOT, wids=[self.wid], owner_pid=self.pid, flags=flags)
        self.snapshot = {"copied_clip": r["state"][0], "copied_shape": r["state"][1]}
        self.S0 = self.probe.state(self.wid)
        self.base = self.shot("_session-baseline", self.out)

    def disconnect(self):
        if self.probe:
            self.probe.close()
            self.probe = None
            time.sleep(0.2)

    def restart(self):
        """New fixture windows, as PoC 1 does after changes it cannot read back."""
        self.disconnect()
        self.stop_fixture()
        self.start_fixture()
        self.connect()

    # ------------------------------------------------------------ helpers
    def cap_rect(self, *extra):
        rects = [self.T0, *extra]
        x0 = min(r[0] for r in rects) - 80
        y0 = min(r[1] for r in rects) - 80
        x1 = max(r[0] + r[2] for r in rects) + 80
        y1 = max(r[1] + r[3] for r in rects) + 80
        dx, dy, dw, dh = self.display_bounds
        x0, y0 = max(x0, dx), max(y0, dy)
        x1, y1 = min(x1, dx + dw), min(y1, dy + dh)
        return [x0, y0, x1 - x0, y1 - y0]

    def apply(self, ops, method=None, flags=0, check=True):
        r = self.probe.call(P.APPLY, ops=ops, method=self.args.commit if method is None else method,
                            flags=flags, check=False)
        if check and r["status"]:
            names = [P.STATUS.get(s, s) for s in r["op_status"][:len(ops)]]
            raise P.ProbeError(f"apply failed: {r['status_text']} per op {names}")
        return r

    def settle(self, s=None):
        time.sleep(self.args.settle if s is None else s)

    def shot(self, name, d=None, rect=None):
        return self.tool.capture(rect or self.cap_rect(), (d or self.dir) / name)

    def resize(self, rect, order="pos,size"):
        t0 = P.uptime_ms()
        if self.args.resize_via == "ax":
            info = self.tool.ax_frame(self.pid, self.wid, rect, order)
        else:
            self.fixture.stdin.write("frame {} {} {} {}\n".format(*[round(v) for v in rect]))
            self.fixture.stdin.flush()
            info = {"reply": self.read_fixture(5)}
        info["via"] = self.args.resize_via
        info["issued_ms"], info["returned_ms"] = t0, P.uptime_ms()
        return info

    def bounds(self):
        return self.probe.state(self.wid)["bounds"]

    def shift_tx(self, dx, dy):
        """The fixture's snapshot transform, moved so that it shows (dx, dy) points away."""
        a, b, c, d, tx, ty = self.S0["transform"]
        return [a, b, c, d, tx - self.sign * dx, ty - self.sign * dy]

    def clip(self, rect, **kw):
        return P.op(P.OP_GLOBAL_CLIP, self.wid, rects=[rect], **kw)

    def reset(self, result=None, key="restored"):
        """Frame back to T0 (while anything still clips it), then RESTORE, then check."""
        try:
            b = self.bounds()
            if not P.rect_close(b, self.T0, 0.5):
                self.resize(self.T0, "pos,size")
                self.settle()
        finally:
            self.probe.call(P.RESTORE)
        self.settle()
        st = self.probe.state(self.wid)
        img = self.shot("_after-restore", self.dir)
        ok_bounds = P.rect_close(st["bounds"], self.T0, 0.5)
        ok_tx = all(abs(p - q) < 1e-3 for p, q in zip(st["transform"], self.S0["transform"]))
        ratio = P.match_ratio(img, self.base, self.T0)
        check = {"bounds": st["bounds"], "transform": st["transform"], "bounds_ok": ok_bounds,
                 "transform_ok": ok_tx, "pixels_match": ratio,
                 "ok": ok_bounds and ok_tx and (ratio or 0) >= 0.97}
        if result is not None:
            result.setdefault(key, []).append(check)
        return check

    def keepalive(self):
        if self.probe:
            self.probe.call(P.PING)

    def burst(self, name, rect, action, seconds=None):
        d = self.dir / f"{name}-burst"
        b = self.tool.burst(rect, seconds or self.args.burst_seconds, d)
        time.sleep(0.15)
        t_action = P.uptime_ms()
        info = action()
        t_done = P.uptime_ms()
        frames = b.wait()
        self.keepalive()
        return frames, t_action, t_done, info, d


def intersect(a, b):
    """Intersection of two [x, y, w, h] rects, or None."""
    x0, y0 = max(a[0], b[0]), max(a[1], b[1])
    x1, y1 = min(a[0] + a[2], b[0] + b[2]), min(a[1] + a[3], b[1] + b[3])
    return [x0, y0, x1 - x0, y1 - y0] if x1 > x0 and y1 > y0 else None


def borders(img, gy, x0, x1):
    """x (points) of the first and last yellow pixels along a row: the fixture's left and
    right frame lines, when visible."""
    cl, s = img.row_classes(gy, x0, x1)
    ys = [i for i, c in enumerate(cl) if c == "Y"]
    if not ys:
        return None, None
    return round(s + ys[0] / img.scale, 2), round(s + (ys[-1] + 1) / img.scale, 2)


def frames_report(sess, name, frames, t_action, clip_of, anchor_right=None, anchor_left=None,
                  outdir=None):
    """Per-frame bbox, leak outside the expected clip, and anchors. `clip_of(i, frame)`
    gives the rect the window must stay inside in that frame (None: no constraint)."""
    rows = []
    bad = 0
    T = sess.T0
    probe_rect = sess.cap_rect()
    mid = T[1] + T[3] * 0.55
    last_ping = time.monotonic()
    for i, f in enumerate(frames):
        if time.monotonic() - last_ping >= 1.5:
            sess.keepalive()
            last_ping = time.monotonic()
        when = f.meta.get("display_ms", 0) - t_action
        bbox = P.visible_bbox(f, probe_rect)
        c = clip_of(i, f)
        leak = None
        if c is not None:
            st = P.area_stats(f, f.rect, exclude=c, stride=4, margin=1.5)
            leak = round(st["window"], 5)
        lb, rb = borders(f, mid, f.rect[0], f.rect[0] + f.rect[2])
        flags = []
        if leak:
            flags.append("leak")
        if anchor_right is not None and when > 0 and (rb is None or abs(rb - anchor_right) > 1.5):
            flags.append("right-anchor")
        if anchor_left is not None and (lb is None or abs(lb - anchor_left) > 1.5):
            flags.append("left-anchor")
        if bbox is None:
            flags.append("no-window")
        if flags:
            bad += 1
            if sess.flagged_png < sess.args.max_flagged_png and outdir is not None:
                f.save_png(outdir / f"flagged-{i:03d}.png")
                sess.flagged_png += 1
        rows.append({"i": i, "t_ms": round(when, 2), "bbox": bbox, "clip": c, "leak": leak,
                     "left_border": lb, "right_border": rb, "flags": flags})
    if frames and outdir is not None:
        frames[-1].save_png(outdir / "last.png")
    after = [r for r in rows if r["t_ms"] > 0]
    return {"frames": len(rows), "frames_after_action": len(after), "bad_frames": bad,
            "bad_after_action": sum(1 for r in after if r["flags"]), "rows": rows}


# ====================================================================== tests

@test(1, "GlobalClip basics and coordinate system")
def test1(sess, res):
    x, y, w, h = sess.T0
    C = [x + 40, y + 48, w - 120, h - 110]
    base = sess.shot("baseline")
    res["clip_rect_global"] = C
    sy = y + 72 + 24 - 8  # a row between black stripes (local y % 32 = 24)
    res["baseline"] = {"bbox": P.visible_bbox(base, sess.T0),
                       "stripes": P.stripes(base, sy, x, x + w)}

    def measure(img, label):
        bbox = P.visible_bbox(img, sess.T0)
        out = {"bbox": bbox,
               "outside_clip_in_window": P.area_stats(img, sess.T0, exclude=C),
               "inside_clip_match": P.match_ratio(img, base, C),
               "stripes": P.stripes(img, sy, C[0], C[0] + C[2]),
               "shift": P.content_shift(img, base, sy, C[0], C[0] + C[2], 40),
               "bbox_is_global_rect": P.rect_close(bbox, C),
               "bbox_is_window": P.rect_close(bbox, sess.T0, 3)}
        p = out["stripes"]["period_px"]
        out["one_to_one"] = (p is not None and abs(p - 32 * img.scale) <= 1
                             and out["shift"]["shift_pt"] == 0)
        res[label] = out

    sess.apply([sess.clip(C)])
    sess.settle()
    measure(sess.shot("global"), "global")
    sess.reset(res)

    local = [40, 48, w - 120, h - 110]
    sess.apply([sess.clip(local)])
    sess.settle()
    measure(sess.shot("local"), "local")
    sess.reset(res)

    two = [[x + 30, y + 60, 120, 120], [x + w - 170, y + h - 170, 140, 140]]
    sess.apply([P.op(P.OP_GLOBAL_CLIP, sess.wid, rects=two)])
    sess.settle()
    img = sess.shot("two-rects")
    res["two_rects"] = {"rects": two, "inside": [P.area_stats(img, r, stride=2) for r in two],
                        "between": P.area_stats(img, [x + 170, y + 60, w - 360, 100], stride=2)}
    sess.reset(res)
    g, lo = res["global"], res["local"]
    res["verdict"] = {
        "global_rect_crops": g["bbox_is_global_rect"] and g["outside_clip_in_window"]["green"] > 0.97,
        "local_rect_crops_same_place": lo["bbox_is_global_rect"],
        "coordinate_system": ("global" if g["bbox_is_global_rect"] and not lo["bbox_is_global_rect"]
                              else "window-local" if lo["bbox_is_global_rect"] and not g["bbox_is_global_rect"]
                              else "unclear"),
        "pixels_one_to_one": bool(g["one_to_one"] or lo["one_to_one"]),
    }


@test(2, "Translation transform and GlobalClip in one transaction")
def test2(sess, res):
    x, y, w, h = sess.T0
    dx, dy = 60, 40
    C = [x + 40, y + 48, w - 120, h - 110]
    base = sess.shot("baseline")
    sy = y + 72 + 24 - 8
    big = sess.cap_rect([x + dx, y + dy, w, h])

    # The sign of tx first, without a clip.
    sess.apply([P.op(P.OP_TRANSFORM, sess.wid, sess.shift_tx(dx, dy))])
    sess.settle()
    img = sess.shot("transform-only", rect=big)
    bbox = P.visible_bbox(img, sess.cap_rect([x + dx, y + dy, w, h]))
    res["transform_only"] = {"bbox": bbox}
    if bbox and abs(bbox[0] - (x - dx)) < 3:
        sess.sign = -1
    res["sign"] = sess.sign
    sess.reset(res)

    for order in ("clip-then-transform", "transform-then-clip"):
        ops = [sess.clip(C), P.op(P.OP_TRANSFORM, sess.wid, sess.shift_tx(dx, dy))]
        if order == "transform-then-clip":
            ops.reverse()
        frames, t_action, _, r, d = sess.burst(order, big, lambda ops=ops: sess.apply(ops))
        sess.settle()
        img = sess.shot(f"{order}-final", rect=big)
        bbox = P.visible_bbox(img, [x - 80, y - 80, w + dx + 160, h + dy + 160])
        # The window ends up (dx, dy) away. A clip in screen space crops it to
        # window ∩ C; a clip that travels with the window shows C moved by (dx, dy).
        # Comparing with C itself would miss the first case whenever the moved window
        # no longer covers all of C (here its left edge is inside C).
        window = [x + dx, y + dy, w, h]
        screen = intersect(window, C)
        moved = intersect(window, [C[0] + dx, C[1] + dy, C[2], C[3]])
        final = {"bbox": bbox, "expected_screen": screen, "expected_moved": moved,
                 "clip_in_screen_space": P.rect_close(bbox, screen),
                 "clip_moves_with_window": P.rect_close(bbox, moved),
                 "content_shift": P.content_shift(img, base, sy + dy, x - 20, x + w + dx + 20)}
        before_state, after_state = sess.T0, bbox
        rep = frames_report(sess, order, frames, t_action, lambda i, f: None, outdir=d)
        states = []
        for row in rep["rows"]:
            b = row["bbox"]
            states.append("before" if P.rect_close(b, before_state, 2) else
                          "after" if P.rect_close(b, after_state, 2) else "other")
        rep["states"] = states
        rep["mixed_frames"] = states.count("other")
        res[order] = {"final": final, "frames": rep, "build_ns": r["build_ns"],
                      "commit_ns": r["commit_ns"]}
        sess.reset(res)
    res["verdict"] = {
        "atomic": all(res[o]["frames"]["mixed_frames"] == 0 for o in ("clip-then-transform", "transform-then-clip")),
        "clip_space": {o: ("screen" if res[o]["final"]["clip_in_screen_space"] else
                           "window" if res[o]["final"]["clip_moves_with_window"] else "unclear")
                       for o in ("clip-then-transform", "transform-then-clip")},
    }


@test(3, "Releasing the clip")
def test3(sess, res):
    x, y, w, h = sess.T0
    C = [x + 40, y + 48, w - 120, h - 110]
    base = sess.shot("baseline")
    variants = {"huge-rect": dict(rects=[[-32768, -32768, 65536, 65536]]),
                "window-rect": dict(rects=[sess.T0]),
                "display-rect": dict(rects=[sess.tool.display_info()["bounds"]]),
                "empty-region": dict(flags=P.F_EMPTY_REGION)}
    if sess.args.null_region:
        variants["null"] = dict(flags=P.F_NULL_REGION)  # last: may take Dock down
    for name, kw in variants.items():
        sess.apply([sess.clip(C)])
        sess.settle()
        clipped = P.visible_bbox(sess.shot(f"{name}-clipped"), sess.T0)
        rects = kw.get("rects") or [[0, 0, 1, 1]]
        sess.apply([P.op(P.OP_GLOBAL_CLIP, sess.wid, rects=rects if "rects" in kw else (),
                         flags=kw.get("flags", 0))])
        sess.settle()
        img = sess.shot(f"{name}-released")
        st = sess.probe.state(sess.wid)
        bbox = P.visible_bbox(img, sess.T0)
        res[name] = {"clipped_bbox": clipped, "released_bbox": bbox,
                     "window_match": P.match_ratio(img, base, sess.T0),
                     "fully_released": P.rect_close(bbox, P.visible_bbox(base, sess.T0), 1.5),
                     "readback_clip": st["clip"]}
        sess.reset(res)
    res["verdict"] = {k: v["fully_released"] for k, v in res.items() if isinstance(v, dict) and "fully_released" in v}


def resize_scenario(sess, res, name, pre_ops, target, order, clip, anchor_right=None,
                    anchor_left=None, animate=None, final_clip=None):
    """Clip first, then resize through AX (or the fixture), streaming the screen."""
    if pre_ops:
        sess.apply(pre_ops)
        sess.settle()
    rect = sess.cap_rect(target)
    log = {}

    def action():
        log["resize"] = sess.resize(target, order)
        if animate:
            log["animation"] = animate()
        return log
    frames, t_action, _, _, d = sess.burst(name, rect, action)
    sess.settle()
    img = sess.shot(f"{name}-final", rect=rect)
    st = sess.probe.state(sess.wid)
    clip_of = (lambda i, f: clip) if not callable(clip) else clip
    rep = frames_report(sess, name, frames, t_action, clip_of, anchor_right, anchor_left, d)
    bbox = P.visible_bbox(img, sess.cap_rect(target))
    if final_clip is None and not callable(clip):
        final_clip = clip
    res[name] = {"target": target, "order": order, "resize": log.get("resize"),
                 "animation": log.get("animation"), "bounds_after": st["bounds"],
                 "resized": P.rect_close(st["bounds"], target, 1),
                 "final_bbox": bbox, "final_clip": final_clip,
                 "clip_kept": P.rect_close(bbox, final_clip, 1.5),
                 "frames": rep}
    sess.reset(res)


@test(4, "AX resize under a kept GlobalClip")
def test4(sess, res):
    x, y, w, h = sess.T0
    dw, dh = sess.args.delta, sess.args.delta // 2
    if sess.args.resize_via == "ax" and not sess.tool.ax_trusted():
        raise P.ProbeError("the runner may not use AX; grant it or pass --resize-via fixture")
    T = sess.T0
    resize_scenario(sess, res, "4a-grow-right", [sess.clip(T)], [x, y, w + dw, h], "size", T,
                    anchor_left=x)
    small = [x, y, w - dw, h]
    resize_scenario(sess, res, "4b-shrink-right", [sess.clip(small)], small, "size", small,
                    anchor_left=x)
    for order in ("pos,size", "size,pos"):
        resize_scenario(sess, res, f"4c-grow-left-{order.replace(',', '-')}", [sess.clip(T)],
                        [x - dw, y, w + dw, h], order, T, anchor_right=x + w)
    left = [x + dw, y, w - dw, h]
    resize_scenario(sess, res, "4d-shrink-left", [sess.clip(left)], left, "pos,size", left,
                    anchor_right=x + w)
    resize_scenario(sess, res, "4e-grow-down", [sess.clip(T)], [x, y, w, h + dh], "size", T,
                    anchor_left=x)

    # Method 1 itself: resize to the final size at once, then open the clip frame by
    # frame from the old rect to the new one.
    F = [x, y, w + dw, h]
    n = sess.args.animation_frames
    sched = []

    def animate():
        period = 1 / sess.args.hz
        t_next = time.perf_counter()
        out = []
        for k in range(1, n + 1):
            u = k / n
            c = [x, y, w + dw * u, h]
            r = sess.apply([sess.clip(c)])
            sched.append((P.uptime_ms(), c))
            out.append(r["rtt_ns"])
            t_next += period
            time.sleep(max(0, t_next - time.perf_counter()))
        return {"rtt": P.percentiles(out)}

    def clip_at(i, f):
        t = f.meta.get("display_ms", 0)
        cur = T
        for when, c in sched:
            if when <= t:
                cur = c
        # A frame may show the request after the one sent just before it: allow one
        # step of slack on the moving edge.
        return [cur[0], cur[1], cur[2] + dw / n + 1, cur[3]]
    resize_scenario(sess, res, "4f-grow-right-animated-clip", [sess.clip(T)], F, "size", clip_at,
                    anchor_left=x, animate=animate, final_clip=F)
    names = [k for k in res if k[:2] in ("4a", "4b", "4c", "4d", "4e", "4f")]
    res["verdict"] = {k: {"resized": res[k]["resized"], "clip_kept": res[k]["clip_kept"],
                          "bad_frames_after_action": res[k]["frames"]["bad_after_action"]}
                      for k in names}


@test(5, "Shadow, corners, hit testing, window capture")
def test5(sess, res):
    x, y, w, h = sess.T0
    C = [x + 40, y + 48, w - 120, h - 110]
    base = sess.shot("baseline")
    bb = P.visible_bbox(base, sess.T0) or sess.T0
    res["baseline"] = {"bbox": bb, "shadow": P.shadow_profile(base, bb), "corners": P.corner_insets(base, bb)}

    sess.apply([sess.clip(C)])
    sess.settle()
    img = sess.shot("clip")
    cb = P.visible_bbox(img, sess.T0) or C
    res["clip"] = {"bbox": cb, "shadow_around_clip": P.shadow_profile(img, cb),
                   "shadow_around_window": P.shadow_profile(img, sess.T0),
                   "corners": P.corner_insets(img, cb)}

    # Hit testing and clicks: one point outside the clip (inside the window), one inside.
    out_pt, in_pt = (x + 20, y + h / 2), (C[0] + C[2] / 2, C[1] + C[3] / 2)
    hits = {}
    for label in ("clipped", "unclipped"):
        if label == "unclipped":
            sess.reset(res)
        for where, (px, py) in (("outside", out_pt), ("inside", in_pt)):
            hv = sess.tool.hit(px, py)
            entry = {"point": [px, py], "hit_wid": hv.get("wid"), "hit_is_target": hv.get("wid") == sess.wid,
                     "hit_is_backdrop": hv.get("wid") == sess.backdrop}
            if not sess.args.no_click:
                before = sess.clicks.read_text() if sess.clicks.exists() else ""
                sess.tool.click(px, py)
                time.sleep(0.25)
                after = sess.clicks.read_text() if sess.clicks.exists() else ""
                new = after[len(before):].strip().splitlines()
                entry["clicked"] = new[-1].split(",")[0] if new else None
            hits[f"{label}-{where}"] = entry
    res["hits"] = hits

    # Window capture with the clip on (cover::Paint uses this picture).
    sess.apply([sess.clip(C)])
    sess.settle()
    for label in ("clipped", "unclipped"):
        if label == "unclipped":
            sess.reset(res)
        try:
            pic = sess.tool.capture_window(sess.wid, sess.dir / f"capture-window-{label}")
            s = pic.scale = sess.tool.display_info()["scale"]
            pic.rect = [0, 0, pic.width / s, pic.height / s]
            # Picture coordinates are window-local; the clip, local:
            lc = [C[0] - x, C[1] - y, C[2], C[3]]
            transparent = 0
            total = 0
            for iy in range(0, pic.height, 4):
                for ix in range(0, pic.width, 4):
                    gx, gy = ix / s, iy / s
                    if P.inside([lc[0] - 2, lc[1] - 2, lc[2] + 4, lc[3] + 4], gx, gy):
                        continue
                    total += 1
                    transparent += pic.px(ix, iy)[3] < 16
            res[f"capture_{label}"] = {"size_px": [pic.width, pic.height],
                                       "capture_ms": pic.meta.get("capture_ms"),
                                       "transparent_outside_clip": round(transparent / max(total, 1), 4)}
        except P.ProbeError as e:
            res[f"capture_{label}"] = {"error": str(e)}

    # Corners: CornerRadius, SystemCornerRadius, and a rounded region.
    variants = {"corner-radius-24": [sess.clip(C), P.op(P.OP_CORNER_RADIUS, sess.wid, [24])],
                "system-corner-radius-24": [sess.clip(C), P.op(P.OP_SYSTEM_CORNER_RADIUS, sess.wid, [24])],
                "rounded-region-24": [P.op(P.OP_GLOBAL_CLIP, sess.wid, rects=P.rounded_rects(C, 24))]}
    for name, ops in variants.items():
        r = sess.apply(ops, check=False)
        sess.settle()
        img = sess.shot(name)
        cb = P.visible_bbox(img, sess.T0) or C
        res[name] = {"status": r["op_status"][:len(ops)], "bbox": cb, "corners": P.corner_insets(img, cb),
                     "shadow": P.shadow_profile(img, cb)}
        sess.reset(res)
    res["verdict"] = {
        "shadow_follows_clip": (res["clip"]["shadow_around_clip"].get("bottom") or 0) > 0.05,
        "shadow_left_at_window_edge": (res["clip"]["shadow_around_window"].get("bottom") or 0) > 0.05,
        "click_passes_outside_clip": hits.get("clipped-outside", {}).get("clicked") == "backdrop",
        "hit_test_passes_outside_clip": hits.get("clipped-outside", {}).get("hit_is_backdrop"),
        "capture_respects_clip": (res.get("capture_clipped", {}).get("transparent_outside_clip") or 0) > 0.9,
        "rounded_region_rounds": (res["rounded-region-24"]["corners"].get("bl") or 0) >= 4,
        # Measured at the corners of the clip, not of the window: CornerRadius rounds
        # only the window's own frame corners, so false here means "the cut edges stay
        # square", not "CornerRadius does nothing".
        "corner_radius_rounds": (res["corner-radius-24"]["corners"].get("bl") or 0) >= 4,
    }
    sess.restart()


@test(6, "Per-frame cost of region + GlobalClip + transform")
def test6(sess, res):
    x, y, w, h = sess.T0
    n = sess.args.frames
    period = 1 / sess.args.hz
    budget_ms = 1000 / sess.args.hz
    variants = [("clip+transform", True, True), ("transform-only", False, True), ("clip-only", True, False)]
    for method in sess.args.perf_methods:
        for label, use_clip, use_tx in variants:
            samples = {k: [] for k in ("rtt", "build", "region", "commit", "service")}
            late = 0
            t_next = time.perf_counter()
            for k in range(n):
                u = (k % 90) / 90
                ops = []
                if use_tx:
                    ops.append(P.op(P.OP_TRANSFORM, sess.wid, sess.shift_tx(40 * u, 0)))
                if use_clip:
                    ops.append(sess.clip([x + 40 * u, y, w - 80 * u, h]))
                r = sess.apply(ops, method=method)
                samples["rtt"].append(r["rtt_ns"] / 1e6)
                samples["build"].append(r["build_ns"] / 1e6)
                samples["region"].append(r["region_ns"] / 1e6)
                samples["commit"].append(r["commit_ns"] / 1e6)
                samples["service"].append(r["service_ns"] / 1e6)
                late += r["rtt_ns"] / 1e6 > budget_ms
                t_next += period
                time.sleep(max(0, t_next - time.perf_counter()))
            res[f"method{method}-{label}"] = {"frames": n, "over_budget": late, "budget_ms": budget_ms,
                                              **{k: P.percentiles(v) for k, v in samples.items()}}
            sess.reset(res)


def test7_shape(sess, res):
    """SetWindowShape on another app's window. Opt-in: on 26.2 it moved the window's
    bounds to the shape rect and the restore of that run did not bring them back, so
    the fixture is rebuilt afterwards."""
    x, y, w, h = sess.T0
    T = sess.T0
    local = [20, 48, w - 120, h - 110]
    r = sess.apply([P.op(P.OP_SHAPE, sess.wid, rects=[local])], check=False)
    sess.settle()
    img = sess.shot("shape-local")
    bbox = P.visible_bbox(img, T)
    res["shape"] = {"status": P.STATUS.get(r["status"], r["status"]), "rect_local": local, "bbox": bbox,
                    "as_local": P.rect_close(bbox, [x + local[0], y + local[1], local[2], local[3]]),
                    "readback": sess.probe.state(sess.wid)["shape"],
                    "click": None}
    if not sess.args.no_click and not r["status"]:
        before = sess.clicks.read_text() if sess.clicks.exists() else ""
        sess.tool.click(x + 10, y + h / 2)
        time.sleep(0.25)
        new = (sess.clicks.read_text() if sess.clicks.exists() else "")[len(before):].strip().splitlines()
        res["shape"]["click"] = new[-1].split(",")[0] if new else None
    sess.reset(res)
    res["shape"]["after_restore"] = res["restored"][-1]
    sess.restart()


@test(7, "LockedBounds, SetWindowShape, overlay compositing group")
def test7(sess, res):
    x, y, w, h = sess.T0
    dw = sess.args.delta
    base = sess.shot("baseline")
    T = sess.T0
    places = [None] + sess.args.locked_places
    for place in places:
        name = "locked" if place is None else f"locked-at-{place:#x}"
        if place is None:
            lock = P.op(P.OP_LOCKED_BOUNDS, sess.wid, T)
        else:
            lock = P.op(P.OP_LOCKED_BOUNDS, sess.wid, T + [place], flags=P.F_AT_PLACE)
        r = sess.apply([lock], check=False)
        res[name + "-status"] = P.STATUS.get(r["status"], r["status"])
        if r["status"]:
            continue
        sess.settle()
        locked = P.visible_bbox(sess.shot(f"{name}-applied"), T)
        resize_scenario(sess, res, name, [], [x, y, w + dw, h], "size", None, anchor_left=x)
        res[name]["locked_bbox_before_resize"] = locked
        res[name]["matches_baseline_before_resize"] = P.rect_close(locked, P.visible_bbox(base, T))

    if not sess.args.shape:
        res["shape"] = {"status": "skipped (pass --shape)"}
    else:
        test7_shape(sess, res)
    C = [x + 40, y + 48, w - 120, h - 110]
    r = sess.apply([P.op(P.OP_OVERLAY_GROUP, sess.wid, [1]), sess.clip(C)], check=False)
    sess.settle()
    img = sess.shot("overlay-group-clip")
    cb = P.visible_bbox(img, T)
    res["overlay_group"] = {"status": P.STATUS.get(r["status"], r["status"]), "bbox": cb,
                            "shadow": P.shadow_profile(img, cb or C)}
    sess.reset(res)
    if sess.args.experimental:
        r = sess.apply([P.op(P.OP_OVERLAY_CONTEXT, sess.wid, [0], flags=P.F_EXPERIMENTAL)], check=False)
        sess.settle()
        res["overlay_context_0"] = {"status": P.STATUS.get(r["status"], r["status"]),
                                    "bbox": P.visible_bbox(sess.shot("overlay-context-0"), T)}
        sess.reset(res)
    sess.restart()


# ====================================================================== main

def summarize(results):
    lines = []
    for n, r in results["tests"].items():
        lines.append(f"Test {n}: {r['title']}")
        if "error" in r:
            lines.append(f"  ERROR {r['error']}")
        for k, v in (r.get("verdict") or {}).items():
            lines.append(f"  {k}: {json.dumps(v)}")
        restores = r.get("restored", [])
        if restores:
            lines.append(f"  restored after every step: {all(c['ok'] for c in restores)} ({len(restores)} checks)")
        for k, v in r.items():
            if k.startswith("method") and isinstance(v, dict):
                lines.append(f"  {k}: rtt p50 {v['rtt']['p50']:.3f} p95 {v['rtt']['p95']:.3f} max {v['rtt']['max']:.3f} ms"
                             f" | build p95 {v['build']['p95']:.3f} region p95 {v['region']['p95']:.3f}"
                             f" commit p95 {v['commit']['p95']:.3f} ms | over {v['budget_ms']:.2f} ms: {v['over_budget']}")
    return "\n".join(lines) + "\n"


def parse_list(s):
    return [int(v, 0) for v in s.split(",") if v]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--runtime", type=Path, default=Path("/tmp/mg-clip"), help="build.sh output")
    ap.add_argument("--out", type=Path, help="results directory (default: /tmp/mg-clip-results-<time>)")
    ap.add_argument("--display", type=int, default=int(os.environ.get("MEGURIWM_TEST_DISPLAY_ID", "0")),
                    help="display ID (default: $MEGURIWM_TEST_DISPLAY_ID)")
    ap.add_argument("--only", type=parse_list, help="tests to run, e.g. 1,2,4")
    ap.add_argument("--skip", type=parse_list, default=[], help="tests to leave out")
    ap.add_argument("--socket", default=P.SOCKET)
    ap.add_argument("--origin", default="400,220", help="fixture origin on the display (points)")
    ap.add_argument("--size", default="640x420", help="fixture size (points)")
    ap.add_argument("--borderless", action="store_true", help="borderless fixture window")
    ap.add_argument("--resize-via", choices=("ax", "fixture"), default="ax",
                    help="ax: the runner's AX request (as MeguriWM); fixture: the app resizes itself")
    ap.add_argument("--commit", type=int, default=0, help="SLSTransactionCommit argument (MeguriWM: 0)")
    ap.add_argument("--perf-methods", type=parse_list, default=[0, 1])
    ap.add_argument("--frames", type=int, default=180, help="Test 6 frames per variant")
    ap.add_argument("--hz", type=float, default=144.0)
    ap.add_argument("--delta", type=int, default=200, help="resize amount in points")
    ap.add_argument("--animation-frames", type=int, default=36)
    ap.add_argument("--settle", type=float, default=0.15, help="seconds to wait after a commit")
    ap.add_argument("--burst-seconds", type=float, default=1.2)
    ap.add_argument("--locked-places", type=parse_list, default=[],
                    help="extra places for ...LockedBoundsAtPlace (plain = 0x7ffffeff; 0 is refused)")
    ap.add_argument("--no-null-region", dest="null_region", action="store_false",
                    help="Test 3: leave out the release with NULL (safe on 26.2, so on by default)")
    ap.add_argument("--shape", action="store_true",
                    help="Test 7: also try SetWindowShape (moves the fixture's bounds; fixture is rebuilt)")
    ap.add_argument("--experimental", action="store_true", help="Test 7: SetWindowOverlayContext(0)")
    ap.add_argument("--copy-shapes", action="store_true",
                    help="read back with SLSCopyWindowClipShape / SLSCopyWindowShape (ABI still a guess)")
    ap.add_argument("--no-click", action="store_true", help="hit-test only; post no clicks")
    ap.add_argument("--keep-raw", action="store_true", help="keep .bgra files")
    ap.add_argument("--max-flagged-png", type=int, default=40)
    ap.add_argument("--allow-any-display", action="store_true",
                    help="run without $MEGURIWM_TEST_DISPLAY_ID (not recommended)")
    ap.add_argument("--stop", action="store_true", help="send STOP at the end (payload thread exits)")
    ap.add_argument("--abi-sizes", action="store_true", help="print the protocol struct sizes and exit")
    args = ap.parse_args()
    if args.abi_sizes:
        print(" ".join(f"{k}={v}" for k, v in P.SIZES.items()))
        return 0
    if not args.display:
        sys.exit("no display: run under tools/fixture/with_virtual_display.py or pass --display")
    if "MEGURIWM_TEST_DISPLAY_ID" not in os.environ and not args.allow_any_display:
        sys.exit("not on the runner's virtual display; pass --allow-any-display to insist")
    if args.keep_raw:
        os.environ["MGC_KEEP_RAW"] = "1"
    if not Path(args.socket).exists():
        sys.exit(f"{args.socket} is missing: inject first (sudo {args.runtime}/loader {args.runtime}/payload.dylib)")
    for f in ("tool", "meguri-clip-fixture"):
        if not (args.runtime / f).exists():
            sys.exit(f"missing {args.runtime / f}; run build.sh")
    out = args.out or Path(f"/tmp/mg-clip-results-{time.strftime('%Y%m%d-%H%M%S')}")
    out.mkdir(parents=True, exist_ok=True)
    selected = [n for n in sorted(TESTS) if (args.only is None or n in args.only) and n not in args.skip]
    sess = Session(args, out)
    results = {"started": time.strftime("%Y-%m-%dT%H:%M:%S"), "args": {k: str(v) for k, v in vars(args).items()},
               "tests": {}}
    status = 0

    def save():
        (out / "results.json").write_text(json.dumps(results, indent=2))
        (out / "summary.txt").write_text(summarize(results))
    try:
        info = sess.tool.display_info()
        results["display"] = info
        sess.start_fixture()
        sess.connect()
        results["caps"] = sess.probe.caps()
        results["dock_pid"] = sess.probe.call(P.PING)["dock_pid"]
        results["fixture"] = {"pid": sess.pid, "wid": sess.wid, "backdrop": sess.backdrop, "frame": sess.T0}
        results["snapshot"] = {**sess.snapshot, "state": sess.S0}
        missing = [k for k, v in results["caps"].items() if not v]
        if missing:
            print(f"payload is missing {', '.join(missing)}: ops needing them fail with 'symbol missing'",
                  file=sys.stderr)
        for n in selected:
            title, fn = TESTS[n]
            r = {"title": title}
            results["tests"][n] = r
            sess.dir = out / f"test{n}"
            sess.dir.mkdir(parents=True, exist_ok=True)
            print(f"Test {n}: {title}", flush=True)
            try:
                fn(sess, r)
            except P.Disconnected as e:
                r["error"] = f"disconnected: {e}"
                status = 1
                save()
                print("the payload went away; stopping", file=sys.stderr)
                break
            except Exception as e:  # keep going with the next test
                r["error"] = f"{type(e).__name__}: {e}"
                r["traceback"] = traceback.format_exc()
                status = 1
                print(r["traceback"], file=sys.stderr)
                try:
                    sess.reset(r, "restored_after_error")
                except Exception as e2:
                    r["restore_error"] = repr(e2)
                    sess.restart()
            save()
    except KeyboardInterrupt:
        status = 130
    finally:
        try:
            if sess.probe:
                try:
                    sess.probe.call(P.STOP if args.stop else P.RESTORE, check=False)
                except P.ProbeError:
                    pass
            sess.disconnect()
        finally:
            sess.stop_fixture()
            results["finished"] = time.strftime("%Y-%m-%dT%H:%M:%S")
            save()
    print(summarize(results))
    print(f"results: {out}")
    return status


if __name__ == "__main__":
    sys.exit(main())
