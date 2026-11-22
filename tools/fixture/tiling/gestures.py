"""Mouse steps: Option drags sent as meguriwm's mouse tap sends them, and real clicks."""

import time

from .geometry import contains, overlap, rounded, same
from .harness import (CG, LEFT_MOUSE_DOWN, LEFT_MOUSE_UP, LOOK_S, SETTLE_S, bounds, look,
                      on_screen, pointer_location, post_mouse, shown_elsewhere, windows_under)


def _drag_owner(s, name, kind, n, mark, where):
    """The drag that began and ended after `mark` was of fixture window `n`."""
    wid = s.wid(n)
    began = s.reported(rf"^\s+drag {kind} begin (\S+)$", mark)
    ended = s.reported(rf"^\s+drag {kind} end (\S+)$", mark)
    verb = "drag" if kind == "resize" else "move"
    s.check(f"{name}: the {verb} is {n}'s",
            began and ended and began[1] == ended[1] == str(wid),
            f"began {began and began[1]}, ended {ended and ended[1]}, {where}")


def _kept_while_dragged(s, during, before, target):
    """Whether a window a drag shows elsewhere kept its frame. Clipped, a pause of the
    drag has its app resize it where the drag has it: moved there by meguriwm first
    (its look does not change), then resized by its app, so it may be at its frame,
    at the drag's target, or at the target's origin with its old size in between."""
    if same(during, before):
        return True
    if not s.clipping or during is None or before is None:
        return False
    return same(during, target) or same(during, (*target[:2], *before[2:]))


def _shown_at(s, n, seen, target):
    """Whether fixture window `n`, seen so (`look`), is shown at `target` by a drag:
    there, or, clipped, at its own size against a corner of it (cut there; its app not
    yet resized by the drag's pause), or covered there by its stand-in."""
    if seen and same(seen[0], target):
        return True
    if not s.clipping or not seen:
        return False
    rect, size = seen
    unscaled = same(rect[2:], size)
    return ((unscaled and s._anchored(target, rect))
            or s.covered_clipped(s.wid(n), target))


def drag(s, name, n, corner, by, expected):
    """Option + right drag: drags fixture window `n` from a point in its `corner`
    quadrant ((-1 or 1, -1 or 1): left or right, top or bottom) by `by` points, in
    three moves (none for (0, 0), a click). The point keeps clear of F.
    The press picks the window WindowServer finds under it and the sides nearest the
    press, which follow the pointer at once (nothing animates). With animations, only
    the windows' look follows it, and the release takes them there."""
    s.dragged.add(name)
    frames = s.fx.frames()
    x, y, w, h = frames[n]
    f = frames.get("F")
    for fraction in (0.25, 0.1, 0.4):
        px = x + w * (0.5 + corner[0] * (0.5 - fraction))
        py = y + h * (0.5 + corner[1] * (0.5 - fraction))
        if not f or not (f[0] - 2 <= px <= f[0] + f[2] + 2
                         and f[1] - 2 <= py <= f[1] + f[3] + 2):
            break
    before = {m: bounds(s.wid(m)) for m in expected}
    mark = s.mark()
    s.command(f"drag right press {px} {py}")
    if by != (0, 0):
        for i in (1, 2, 3):
            s.command(f"drag right move {px + by[0] * i / 3} {py + by[1] * i / 3}")
            time.sleep(0.03)
        time.sleep(0.2)
        during = {m: bounds(s.wid(m)) for m in expected}
        if s.args.no_animations:
            # Without transforms, the windows follow the drag themselves, as fast as
            # their app resizes them.
            deadline = time.monotonic() + 1.5
            while (not all(same(during[m], expected[m]) for m in expected)
                   and time.monotonic() < deadline):
                time.sleep(0.02)
                during = {m: bounds(s.wid(m)) for m in expected}
            s.check(f"{name}: the windows follow the pointer",
                    all(same(during[m], expected[m]) for m in expected),
                    f"{during} != {expected}")
        else:
            looks = {m: look(s.wid(m)) for m in expected}
            s.check(f"{name}: the windows keep their frames while dragged",
                    all(_kept_while_dragged(s, during[m], before[m], expected[m])
                        for m in expected)
                    and s.placed_nothing(mark),
                    f"{during} != {before}" + (f" nor {expected}" if s.clipping else ""))
            s.check(f"{name}: and are shown at their targets",
                    all(_shown_at(s, m, looks[m], expected[m]) for m in expected),
                    "; ".join(f"{m} at {looks[m] and looks[m][0]}" for m in expected))
            s.follow_a_while(name, expected)
    s.command(f"drag right release {px + by[0]} {py + by[1]}")
    s.layout(name, expected, moves=False, held=True)
    front = [b for b in s.in_front_of_others(n) if contains(b, px, py)]
    _drag_owner(s, name, "resize", n, mark,
                f"{len(front)} other windows in front of {n} at {px:.0f},{py:.0f}; "
                f"if you moved one, run again")
    if by == (0, 0):
        s.check(f"{name}: places nothing", s.placed_nothing(mark))


def carry(s, name, n, to, tile, others, expected):
    """Option + left drag: presses fixture window `n`, moves the pointer to `to` in
    three moves and lets it go there. While `n` is carried, the windows in `others` are
    shown at their frames there (without transforms, they get there), and `n` is held
    where the pointer has it: at its centre if it is a `tile`, else where it was
    pressed."""
    s.dragged.add(name)
    wid = s.wid(n)
    pressed = s.exposed(n)
    if not s.check(f"{name}: a point of {n} is uncovered", pressed,
                   "other windows cover it; if you moved one, run again"):
        return
    px, py = pressed
    before = bounds(wid)
    x, y, w, h = before
    grab = (w / 2, h / 2) if tile else (px - x, py - y)
    held = (to[0] - grab[0], to[1] - grab[1], w, h)
    mark = s.mark()
    s.command(f"drag left press {px} {py}")
    for i in (1, 2, 3):
        s.command(f"drag left move {px + (to[0] - px) * i / 3} {py + (to[1] - py) * i / 3}")
        time.sleep(0.03)
    others_before = {m: bounds(s.wid(m)) for m in others}
    deadline = time.monotonic() + SETTLE_S + LOOK_S
    if s.transforms:
        # Only their look closes up: their apps resize them once it is let go.
        def seen(m):
            return (look(s.wid(m)) or (bounds(s.wid(m)),))[0]
    else:
        def seen(m):
            return bounds(s.wid(m))
    while (not all(same(seen(m), f) for m, f in others.items())
           and time.monotonic() < deadline):
        time.sleep(0.02)
    got = {m: seen(m) for m in others}
    s.check(f"{name}: the others are shown at their places while it is carried",
            all(same(got[m], others[m]) for m in others), f"{got} != {others}")
    if s.transforms:
        kept = {m: bounds(s.wid(m)) for m in others}
        s.check(f"{name}: and keep their frames until it is let go",
                all(same(kept[m], others_before[m]) for m in others),
                f"{kept} != {others_before}")
    names = {w: m for m, w in s.fx.wid.items()}
    front = [names[o] for o in on_screen() if o in names]
    s.check(f"{name}: it is in front of the fixture's other windows",
            front[:1] == [n], f"front to back: {front}")
    if s.args.no_animations:
        deadline = time.monotonic() + 1.5
        while not same(bounds(wid), held) and time.monotonic() < deadline:
            time.sleep(0.02)
        s.check(f"{name}: it follows the pointer", same(bounds(wid), held),
                f"{bounds(wid)} != {held}")
    else:
        shown = look(wid)
        s.check(f"{name}: it keeps its frame while carried", same(bounds(wid), before),
                f"{bounds(wid)} != {before}")
        s.check(f"{name}: and is shown where the pointer holds it",
                shown and same(shown[0], held), f"{shown and shown[0]} != {held}")
        if shown_elsewhere(wid) and name not in s.away:
            s.away.append(name)
        s.follow_a_while(name, [n])
    s.command(f"drag left release {to[0]} {to[1]}")
    s.layout(name, expected)
    if n == "F":
        s.f_carried.append(range(mark, s.mark()))
    _drag_owner(s, name, "move", n, mark,
                f"pressed at {px:.0f},{py:.0f}; if a window covered {n} there, run again")


def click(s, name, n, forward=False):
    """Clicks fixture window `n` where no other window covers it and WindowServer finds
    `n` under the pointer (else nothing is clicked); from the press until 300 ms after
    the release, its border must stay right above it. WindowServer brings a clicked
    window to the front itself as the button goes up; its border goes along, in the
    window's ordering group. If `n` was in front already, the click checked nothing: it
    is skipped, not passed. With `forward`, `n` starts behind another window, and that
    fails instead."""
    wid = s.wid(n)
    at = s.exposed(n)
    if not s.check(f"{name}: a point of {n} is uncovered", at,
                   "other windows cover it; if you moved one, run again"):
        return
    under = windows_under([at])[0]
    if not s.check(f"{name}: {n} is the window under the point", under == wid,
                   f"{under} at {at[0]:.0f},{at[1]:.0f}; if you moved a window, run again"):
        return
    order = on_screen()
    i = order.index(wid) if wid in order else 0
    ring = order[i - 1] if i and s.theirs(order[i - 1]) else None
    if not s.check(f"{name}: a border is right above {n}", ring):
        return
    astray, reordered = [], []

    def place(order):
        """Where `n` is on screen, but for its border: its index and the windows right
        in front of it and right behind it."""
        order = [o for o in order if o != ring]
        i = order.index(wid)
        return (i, order[i - 1] if i else None, order[i + 1] if i + 1 < len(order) else None)

    placed = place(order)

    def watch(until, up):
        while time.monotonic() < until:
            order = on_screen()
            if wid not in order:
                continue
            i = order.index(wid)
            if not i or order[i - 1] != ring:
                astray.append("while pressed" if up is None else
                              f"{(time.monotonic() - up) * 1000:.1f} ms after the release")
            if not reordered and place(order) != placed:
                reordered.append(order)

    origin = pointer_location()
    try:
        post_mouse(LEFT_MOUSE_DOWN, *at)
        watch(time.monotonic() + 0.062, None)
        post_mouse(LEFT_MOUSE_UP, *at)
        up = time.monotonic()
        watch(up + 0.3, up)
    finally:
        CG.CGWarpMouseCursorPosition(origin)
    if forward:
        s.check(f"{name}: WindowServer brings {n} forward on the click", reordered,
                f"{n} stayed at {placed[0]} on screen, between the same windows")
    if astray or reordered or forward:
        s.check(f"{name}: its border stays right above it", not astray,
                f"not right above in {len(astray)} samples: {'; '.join(astray[:3])}")
    else:
        s.skips.append((f"{name}: its border stays right above it",
                        f"WindowServer did not reorder {n} on the click (it stayed at "
                        f"{placed[0]} on screen, between the same windows): nothing to "
                        f"check"))


def behind_another(s):
    """Opens fixed-size (so floating) fixture window G over the top-left third of F,
    then clicks F where G does not cover it ([`click`] with `forward`)."""
    name = "clicking the floating window behind another brings it forward"
    x, y, w, h = bounds(s.wid("F"))
    g = (rounded(x - w * 2 / 3), rounded(y - h * 2 / 3), w, h)
    mark = len(s.fx.out.lines)
    s.fx.send(f"open-fixed G {g[0]} {g[1]} {g[2]} {g[3]}")
    m = s.fx.out.wait_for(r" create G wid=(\d+) ", 3, mark)
    if not s.check(f"{name}: G opens", m):
        return
    s.fx.wid["G"] = gw = int(m[1])
    f = s.wid("F")
    try:
        deadline = time.monotonic() + SETTLE_S + LOOK_S
        while True:
            order = on_screen()
            ahead = (gw in order and f in order and order.index(gw) < order.index(f)
                     and order.index(gw) > 0 and s.theirs(order[order.index(gw) - 1]))
            if ahead or time.monotonic() > deadline:
                break
            time.sleep(0.02)
        gb = bounds(gw)
        if not s.check(f"{name}: G with its border is in front of F, over part of it",
                       ahead and gb and overlap(gb, bounds(f)) > 0,
                       f"G at {gb}, F at {bounds(f)}, front to back "
                       f"{[o for o in order if o in (gw, f)]}"):
            return
        click(s, name, "F", forward=True)
        order = on_screen()
        s.check(f"{name}: F is in front of G after the click",
                f in order and gw in order and order.index(f) < order.index(gw),
                f"F at {order.index(f) if f in order else None}, "
                f"G at {order.index(gw) if gw in order else None}")
    finally:
        mark = len(s.fx.out.lines)
        s.fx.send("destroy G")
        s.fx.out.wait_for(r" destroy G$", 3, mark)
        deadline = time.monotonic() + 1
        while gw in on_screen() and time.monotonic() < deadline:
            time.sleep(0.02)
        time.sleep(0.3)
