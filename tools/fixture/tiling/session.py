"""One run of meguriwm over the fixture: its checks, and what they sample on the way."""

import re
import subprocess
import sys
import time

from display import displays, test_display

from .geometry import (BORDER, LIFT, Tiles, at_point_in, contains, natural, overlap, park,
                       same, shrink)
from .harness import (BUNDLE, LOOK_S, MEGURIWM, SETTLE_S, STATE, Fixture, Lines, alpha,
                      bounds, debug_windows, look, on_screen, owner, shown_elsewhere,
                      transform, window_frames)

PLACE = re.compile(r"^\s+place ")


def _plate(seen):
    """Whether a window of meguriwm seen so (`look`) is a background plate: one point of
    one colour, scaled to where a clipped window is shown."""
    _, (bw, bh) = seen
    return bw <= 2 and bh <= 2


class Session:
    def __init__(self, args, config):
        self.args = args
        self.config = config
        # Windows move with motions; drags are shown by transforms.
        self.motions = not args.no_animations and not args.animations_off
        self.transforms = not args.no_animations
        self.clipping = self.transforms and not args.no_clip
        self.border = 0 if args.no_borders else BORDER
        self.checks, self.skips = [], []
        # Whether windows resized at the end of a drag get stand-ins: meguriwm says so
        # when it cannot (no Screen Recording access, or no thread for them), as it
        # starts.
        self.stand_ins = False
        # Steps that move a tile, and the steps where a window was seen shown away from
        # its bounds (on its way).
        self.moving, self.away = [], []
        # Steps that drag windows: with animations off, only these show windows away.
        self.dragged = set()
        self.overlays = set()
        # Per step and moving window: samples of its border while it was shown
        # elsewhere, by what they found (see `follow`).
        self.following = {}
        # Per step that ends a drag: samples of a window just resized by its app and
        # still shown at the old scale, and of a window hidden under its stand-in (see
        # `layout`).
        self.rescaled, self.covered = {}, {}
        # Clip-mode invariants (§4.4) on non-drag steps: unexpected scaling and 1pt hides.
        self.stretched, self.hidden_clipped = {}, {}
        self.mine = []
        # Fixture windows not on screen (minimized or parked).
        self.hidden = set()
        # Where the parked windows were lifted by their app.
        self.lifts = []
        # Output lines of the steps that move F with the mouse, which places it.
        self.f_carried = []
        # Output marks: the first workspace switch, and the stop.
        self.workspaces = self.teardown = None
        # F as created, where it is parked, and A's size as created.
        self.f_frame = self.away_f = None
        self.a_size = (0.0, 0.0)
        self.fx = None

        self.before = debug_windows()
        self.screen, self.visible = test_display(self.before)
        self.others = [b for b, _ in displays(self.before).values() if b != self.screen]
        self.tiles = Tiles.of(self.visible, self.border)
        self.wm = subprocess.Popen(
            [MEGURIWM, "run", "--manage", BUNDLE,
             "--area", ",".join(map(str, self.tiles.area)),
             "--pointer", ",".join(map(str, self.tiles.pointer)),
             "--config", str(config), "--state", str(STATE), "--no-restore",
             "--no-keys", "--commands-stdin", "--redact"]
            + (["--no-animations"] if args.no_animations else [])
            + (["--no-borders"] if args.no_borders else [])
            + (["--no-clip"] if args.no_clip else []),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.out, self.err = Lines(self.wm.stdout), Lines(self.wm.stderr)

    def start_fixture(self):
        if not self.out.wait_for(r"^synced after", 15):
            sys.exit("run did not sync within 15 s: " + " | ".join(self.err.lines))
        self.stand_ins = self.transforms and not self.err.wait_for(
            r"no Screen Recording|no stand-ins", 0.3)
        self.fx = Fixture(self.args.step_ms)
        self.step_timeout = self.args.step_ms / 1000 + 3

    def step(self, text):
        self.fx.step(text, self.step_timeout)

    def check(self, name, ok, detail=""):
        self.checks.append((name, bool(ok), detail))
        return bool(ok)

    def command(self, line):
        self.wm.stdin.write(line + "\n")
        self.wm.stdin.flush()

    def mark(self):
        return len(self.out.lines)

    def reported(self, pattern, mark, timeout=1):
        return self.out.wait_for(pattern, timeout, mark)

    def placed_nothing(self, mark):
        return not any(PLACE.match(line) for line in self.out.lines[mark:])

    def wid(self, n):
        return self.fx.wid[n]

    def theirs(self, wid):
        """Whether `wid` is meguriwm's own (a border or a stand-in)."""
        return owner(wid) == self.wm.pid

    def floating_kept(self, name):
        got = self.fx.frames().get("F")
        self.check(name, same(got, self.f_frame), f"{got} != {self.f_frame}")

    def covering(self, *names):
        """Windows of other apps in front of the fixture windows named that overlap
        the area (ids only): tiles go behind them, so a press there finds them."""
        order = on_screen()
        found = []
        for n in names:
            wid = self.wid(n)
            if wid not in order:
                continue
            found += [o for o in order[:order.index(wid)]
                      if o not in found and owner(o) not in (self.wm.pid, self.fx.pid)
                      and (b := bounds(o)) and overlap(b, self.tiles.area) > 0]
        return found

    def skipping(self, steps, names):
        over = self.covering(*names)
        if over:
            self.skips.extend((step, f"{len(over)} window(s) of other apps over the area in "
                                     f"front of {', '.join(names)}") for step in steps)
        return bool(over)

    def in_front_of_others(self, n):
        """Ids of windows of other apps in front of fixture window `n`, by their bounds."""
        wid = self.wid(n)
        order = on_screen()
        front = order[:order.index(wid)] if wid in order else order
        return [b for o in front if not self.theirs(o) and (b := bounds(o))]

    def exposed(self, n):
        """The point of fixture window `n` nearest its centre that no other window
        covers (the press must find `n` there), on a grid of 5% steps; None if it
        is covered all over."""
        x, y, w, h = bounds(self.wid(n))
        front = self.in_front_of_others(n)
        grid = sorted(((u / 20, v / 20) for u in range(1, 20) for v in range(1, 20)),
                      key=lambda p: abs(p[0] - 0.5) + abs(p[1] - 0.5))
        for u, v in grid:
            px, py = x + w * u, y + h * v
            if not any(contains(b, px, py) for b in front):
                return px, py
        return None

    @staticmethod
    def _anchored(inner, outer, eps=2.0):
        """Whether `inner` aligns with `outer` on left, centre, or right (and top,
        centre, or bottom): the invariant of `Fit::Shift` (with or without `FILL`) and
        `Clip::To`."""
        ix, iy, iw, ih = inner
        ox, oy, ow, oh = outer
        x_ok = (abs(ix - ox) <= eps
                or abs((ix + iw) - (ox + ow)) <= eps
                or abs((ix + iw / 2) - (ox + ow / 2)) <= eps)
        y_ok = (abs(iy - oy) <= eps
                or abs((iy + ih) - (oy + oh)) <= eps
                or abs((iy + ih / 2) - (oy + oh / 2)) <= eps)
        return x_ok and y_ok

    def covered_clipped(self, wid, target):
        """Whether a stand-in of meguriwm right above `wid` (it and the border, in
        either order) is shown against a corner of `target`, at its own size: a window
        shifted against its right or bottom is shown off its target by the bridge from
        its app's resize until meguriwm's next frame, and its stand-in, seen over it
        before it is resized, covers it meanwhile."""
        order = on_screen()
        if wid not in order:
            return False
        i = order.index(wid)
        tx, ty, tw, th = target
        for o in order[max(0, i - 2):i]:
            if not self.theirs(o) or (got := look(o)) is None or _plate(got):
                continue
            (x, y, w, h), size = got
            border = (abs(w - tw - 2 * self.border) <= 0.5 and abs(h - th - 2 * self.border) <= 0.5)
            unscaled = abs(w - size[0]) <= 0.5 and abs(h - size[1]) <= 0.5
            x_ok = abs(x - tx) <= 1 or abs(x + w - tx - tw) <= 1
            y_ok = abs(y - ty) <= 1 or abs(y + h - ty - th) <= 1
            if not border and unscaled and x_ok and y_ok:
                return True
        return False

    def _check_clip_transform(self, name, n, frame, t, seen_rect, target):
        """Records any forbidden scaling or 1pt hide during a non-drag clip episode."""
        if not self.clipping or name in self.dragged:
            return
        a, _, _, d, _, _ = t
        _, _, sw, sh = seen_rect
        if sw <= 10 and sh <= 10:
            self.hidden_clipped[name] = self.hidden_clipped.get(name, 0) + 1
            return
        bad = []
        if a > 1.01:
            bad.append(f"a={a:.3f}>1")
        if d > 1.01:
            bad.append(f"d={d:.3f}>1")
        if target is not None:
            if a < 0.99 and frame[2] >= target[2] - 1.5:
                bad.append(f"a={a:.3f}<1 on non-growing x ({frame[2]:.0f}>={target[2]:.0f})")
            if d < 0.99 and frame[3] >= target[3] - 1.5:
                bad.append(f"d={d:.3f}<1 on non-growing y ({frame[3]:.0f}>={target[3]:.0f})")
        if bad:
            self.stretched.setdefault(name, []).append(f"{n}: {', '.join(bad)}")

    def follow(self, name, n, target=None):
        """Samples the border of fixture window `n` once while it is shown elsewhere.
        Counts apart the samples where the window's buffer had another size than the
        border was drawn for: the app resized it on the way, and the ring's corners for
        that size only the eye can check. A window its app resizes on its way is hidden
        under a stand-in (`covered`); the border must be around that."""
        wid = self.wid(n)
        # A move landing between the reads (a window parked, or its app moving it)
        # would compare a transform with other bounds: no sample.
        frame = bounds(wid)
        t = transform(wid)
        seen = look(wid)
        if seen is None or frame is None or natural(t, frame) or bounds(wid) != frame:
            return False
        (sx, sy, sw, sh), size = seen
        self._check_clip_transform(name, n, frame, t, (sx, sy, sw, sh), target)
        hidden = sw <= 10 and sh <= 10
        if hidden:
            cover = self.stand_in_of(wid, (sx, sy, sw, sh))
            if cover:
                sx, sy, sw, sh = cover
            else:
                hidden = None
        # Drags show windows clipped too: at their own size, cut where the drag has
        # them, which their borders go around.
        clipped = self.clipping and not hidden
        found = None
        for refresh in (False, True):
            if refresh:
                self.mine[:] = [w for w in on_screen() if self.theirs(w)]
                self.overlays.update(self.mine)
            for o in self.mine:
                got = look(o)
                if got is None or _plate(got):
                    continue
                (ox, oy, ow, oh), (bw, bh) = got
                # The window it frames: constant BORDER outset for CA borders, or
                # BORDER scaled by ow/bw for CPU borders.
                for fx, fy, fw, fh in (
                    (ox + BORDER, oy + BORDER, ow - 2 * BORDER, oh - 2 * BORDER),
                    (ox + BORDER * ow / bw, oy + BORDER * oh / bh,
                     ow * (bw - 2 * BORDER) / bw, oh * (bh - 2 * BORDER) / bh),
                ):
                    if max(abs(fx - sx), abs(fy - sy), abs(fw - sw), abs(fh - sh)) <= 1:
                        found = (bw - 2 * BORDER, bh - 2 * BORDER)
                        break
                if found:
                    break
            if found:
                break
        if found is None and clipped:
            # While clipped, `look(wid)` is the unclipped shifted window, whereas its
            # border wraps the clipped rect r(t) right above `wid` (or above S_old).
            # The plate is right below `wid`, never above.
            order = on_screen()
            if wid in order:
                i = order.index(wid)
                above = [o for o in order[max(0, i - 2):i] if self.theirs(o)]
                self.overlays.update(above)
                for o in above:
                    got = look(o)
                    if got is None or _plate(got):
                        continue
                    (ox, oy, ow, oh), (bw, bh) = got
                    for fx, fy, fw, fh in (
                        (ox + BORDER, oy + BORDER, ow - 2 * BORDER, oh - 2 * BORDER),
                        (ox + BORDER * ow / bw, oy + BORDER * oh / bh,
                         ow * (bw - 2 * BORDER) / bw, oh * (bh - 2 * BORDER) / bh),
                    ):
                        if self._anchored((fx, fy, fw, fh), (sx, sy, sw, sh)):
                            found = (bw - 2 * BORDER, bh - 2 * BORDER)
                            break
                    if found:
                        break
        # A frame landing between the reads compares two frames: skip the sample.
        if transform(wid) != t:
            return True
        kind = ("hidden without a stand-in" if hidden is None
                else "missing" if found is None
                else "around" if max(abs(found[0] - size[0]), abs(found[1] - size[1])) <= 0.5
                else "around, resized")
        if hidden:
            self.covered[name] = self.covered.get(name, 0) + 1
        counts = self.following.setdefault((name, n), {})
        counts[kind] = counts.get(kind, 0) + 1
        return True

    def follow_a_while(self, name, names):
        """A few border samples of the named windows, while they are dragged."""
        if self.args.no_borders:
            return
        for _ in range(5):
            for n in names:
                self.follow(name, n)
            time.sleep(0.01)

    def borders(self, name, shown):
        """Within 0.5 s: each fixture window named in `shown` has one border window of
        meguriwm around it, right above it on screen at alpha 1, and meguriwm shows no
        other.
        Windows at the same frame (a special workspace's over the one under it) have
        as many borders around it as there are of them, one right above each."""
        deadline = time.monotonic() + 0.5
        while True:
            order = on_screen()
            mine = [w for w in order if self.theirs(w)]
            self.overlays.update(mine)
            problems = []
            for n in shown:
                wid = self.wid(n)
                frame = bounds(wid)
                sharing = sum(1 for m in shown if same(bounds(self.wid(m)), frame))
                around = [o for o in mine
                          if frame and same(bounds(o), shrink(frame, -self.border))]
                at = order.index(wid) if wid in order else None
                if len(around) != max(sharing, 1):
                    problems.append(f"{n}: {len(around)} borders around {frame}")
                elif not at or order[at - 1] not in around:
                    problems.append(f"{n}: border not right above it")
                elif (a := alpha(order[at - 1])) is None or abs(a - 1) > 0.001:
                    problems.append(f"{n}: border at alpha {a}")
            if len(mine) != len(shown):
                problems.append(f"{len(mine)} border windows on screen for {len(shown)} windows")
            if not problems or time.monotonic() > deadline:
                break
            time.sleep(0.02)
        self.check(f"{name}: borders", not problems, "; ".join(problems))

    def stand_in_of(self, wid, point):
        """Where the stand-in of `wid`, shown at `point`, is shown: the smaller of the
        windows of meguriwm right above it (its border and its stand-in, in either
        order) with `point` at its centre; or None."""
        order = on_screen()
        i = order.index(wid) if wid in order else 0
        shown = [g[0] for o in order[max(0, i - 2):i]
                 if self.theirs(o) and (g := look(o)) and at_point_in(point, g[0])]
        return min(shown, key=lambda r: r[2] * r[3], default=None)

    def stand_in_over(self, wid, point, frame):
        """Whether a window of meguriwm is shown at `frame` right above `wid`, which is
        shown at `point`. A sample where `wid` was shown again meanwhile counts."""
        seen = self.stand_in_of(wid, point)
        now = look(wid)
        if now is None or now[0] != point:
            return True
        return bool(seen and same(seen, frame))

    def layout(self, name, expected, moves=True, held=False):
        """After SETTLE_S, every named window is at its expected frame (None: checked
        by the caller); within LOOK_S more, each is shown at its own frame.
        `held`: the step ends a drag, whose windows may be shown away from their bounds
        only at their expected frames, or under a stand-in while their apps resize them
        (`covered`). Without stand-ins (no Screen Recording access), a sample right
        after the app resized a window, before meguriwm showed it at its own frame,
        scales the new size as the old one; those are counted apart (`rescaled`). With
        animations off, every step is `held`."""
        held = held or self.args.animations_off
        if moves:
            self.moving.append(name)
        end = time.monotonic() + SETTLE_S
        sample = not self.args.no_borders and self.transforms
        astray = []
        while time.monotonic() < end:
            if held:
                for n in expected:
                    if expected[n] is None:
                        continue
                    wid = self.wid(n)
                    frame = bounds(wid)
                    t = transform(wid)
                    seen = look(wid, elsewhere=True)
                    if seen and self.clipping and name not in self.dragged:
                        if frame is not None and t is not None:
                            self._check_clip_transform(name, n, frame, t, seen[0], expected[n])
                        if seen[0][2] <= 10 and seen[0][3] <= 10:
                            astray.append(f"{n} hidden at 1pt")
                        elif not self._anchored(expected[n], seen[0]):
                            if self.covered_clipped(wid, expected[n]):
                                self.covered[name] = self.covered.get(name, 0) + 1
                            else:
                                astray.append(f"{n} at {tuple(round(v) for v in seen[0])}")
                        if sample:
                            self.follow(name, n, expected[n])
                        continue
                    if seen and at_point_in(seen[0], expected[n]):
                        if not self.stand_in_over(wid, seen[0], expected[n]):
                            astray.append(f"{n} hidden without a stand-in over it")
                        self.covered[name] = self.covered.get(name, 0) + 1
                        continue
                    if seen and not same(seen[0], expected[n]):
                        if same(seen[1], expected[n][2:]):
                            self.rescaled[name] = self.rescaled.get(name, 0) + 1
                        else:
                            astray.append(f"{n} at {tuple(round(v) for v in seen[0])}")
                    if seen and sample:
                        self.follow(name, n, expected[n])
            elif sample:
                seen = [self.follow(name, n, expected[n]) for n in expected]
                if any(seen) and name not in self.away:
                    self.away.append(name)
            elif any(shown_elsewhere(self.wid(n)) for n in expected):
                self.away.append(name)
                time.sleep(max(0, end - time.monotonic()))
                break
            time.sleep(0.01)
        got = self.fx.frames()
        bad = [
            f"{n} {got.get(n)} != {want}"
            for n, want in expected.items()
            if want is not None and not same(got.get(n), want)
        ]
        self.check(name, not bad, "; ".join(bad))
        if held:
            self.check(f"{name}: shown only at their targets on the way", not astray,
                       "; ".join(astray[:5]))
            if self.stand_ins:
                self.check(f"{name}: never at the old scale once resized",
                           not self.rescaled.get(name), f"{self.rescaled.get(name)} samples")
        deadline = time.monotonic() + LOOK_S
        while True:
            off = [n for n in expected if not natural(transform(self.wid(n)), got.get(n))]
            if not off or time.monotonic() > deadline:
                break
            time.sleep(0.02)
        self.check(f"{name}: shown at their own frames", not off,
                   "; ".join(f"{n} {transform(self.wid(n))}" for n in off))
        bordered = ([] if self.args.no_borders
                    else [n for n in self.fx.wid_alive() if n not in self.hidden])
        self.borders(name, bordered)
        return got

    def parked(self, frame):
        return park(self.screen, self.visible, frame, self.others)

    def _showing(self, frame):
        """Points of `frame` on the test display, across and down."""
        s = self.screen
        w = min(frame[0] + frame[2], s[0] + s[2]) - max(frame[0], s[0])
        h = min(frame[1] + frame[3], s[1] + s[3]) - max(frame[1], s[1])
        return max(w, 0), max(h, 0)

    def _in_corner(self, got, want):
        """Parked: in the corner at its size, with a point across (or down) left on the
        screen. The app may lift it (AppKit keeps the title bar on the screen); up to
        LIFT, and the Dock's height at the bottom, is accepted."""
        lift = LIFT + (self.screen[1] + self.screen[3]) - (self.visible[1] + self.visible[3])
        return (got is not None and abs(got[0] - want[0]) <= 1
                and want[1] - lift <= got[1] <= want[1] + 1
                and all(abs(p - q) <= 1 for p, q in zip(got[2:], want[2:]))
                and min(self._showing(got)) == 1)

    def corner(self, name, expected):
        """Each named window is parked, as AppKit and WindowServer both have it."""
        got = self.fx.frames()
        bad = []
        for n, want in expected.items():
            server = bounds(self.wid(n))
            if not (self._in_corner(got.get(n), want) and same(server, got.get(n))):
                bad.append(f"{n} {got.get(n)} / {server} not at {want}")
            elif got.get(n):
                self.lifts.append(want[1] - got[n][1])
        self.check(name, not bad, "; ".join(bad))

    def stays(self, name, expected):
        """A second later, the parked windows are still in their corner: the system did
        not take them back on screen."""
        time.sleep(1.0)
        self.corner(name, expected)

    def in_front(self, name, front, behind):
        order = on_screen()
        ids = [self.wid(n) for n in [front, *behind]]
        at = [order.index(i) if i in order else None for i in ids]
        self.check(name, None not in at and all(at[0] < a for a in at[1:]),
                   f"front to back at {at}")

    def stop(self):
        """The fixture closes its windows one by one as it exits; a placement for the
        rest can race with their closing (the bridge then reports `not-applied`)."""
        if self.teardown is None:
            self.teardown = self.mark()
        if self.fx:
            self.fx.proc.terminate()
            self.fx.proc.wait(timeout=5)
            if self.wm.poll() is None:
                self.out.wait_for(r"app- \d+ MeguriFixture", 3)
        if self.wm.poll() is None:
            self.wm.terminate()
            self.wm.wait(timeout=5)

    def other_frames_before(self):
        return window_frames(self.before)
