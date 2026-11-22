"""What is checked once meguriwm has exited, from what is left and from its output; and
the printed results."""

import re

from .harness import FRAME_BUDGET_MS, bounds, debug_windows, owner, window_frames

ANIM = re.compile(
    r"^\s+anim motions=(\d+) retargets=(\d+) frames=(\d+) skipped=(\d+) "
    r"slowest=([\d.]+)ms took=([\d.]+)ms moving=[\d.]+ms ticks=\d+ gap=[\d.]+ms "
    r"idle=\d+\(held=\d+ covers=\d+ leaving=\d+\)"
    r"(?: paint=new:\d+,old:\d+,blank:\d+,unsure:\d+ unpainted=(\d+) waited=([\d.]+)ms)?"
    r"( cut)?$", re.M)


def after_exit(s):
    """What meguriwm left behind it, and that nothing else moved."""
    left_over = sorted(o for o in s.overlays if bounds(o) is not None and owner(o) == s.wm.pid)
    s.check("border windows are gone once meguriwm exits", not left_over, f"wids {left_over}")
    if not s.args.no_borders:
        s.check("border windows were seen", s.overlays)
    if s.following:
        # The bridge shows a border with its window in the same transaction.
        worst = {k: c for k, c in s.following.items()
                 if c.get("missing", 0) > 2 or c.get("hidden without a stand-in")}
        s.check("moving borders stay around their windows",
                not worst, "; ".join(f"{step} {n}: {c}" for (step, n), c in worst.items()))
    if s.clipping:
        s.check("clipped windows were never scaled down or stretched on non-growing axes",
                not s.stretched,
                "; ".join(f"{step}: {bad[:2]}" for step, bad in s.stretched.items()))
        s.check("clipped windows were never hidden at 1pt",
                not s.hidden_clipped,
                ", ".join(f"{step} {count}" for step, count in s.hidden_clipped.items()))
    others_before = s.other_frames_before()
    others_after = window_frames(debug_windows())
    fixture_pid = s.fx.pid if s.fx else None
    moved = sorted(
        wid for wid, (pid, frame) in others_before.items()
        if pid != fixture_pid and wid in others_after and others_after[wid][1] != frame
    )
    s.check("no other window changed its frame", others_before and not moved,
            f"{len(moved)} of {len(others_before)} changed (wids {moved}); "
            f"if you moved one, run again")


def from_output(s):
    """Checks of meguriwm's output: placements, animations and warnings. Returns the
    figures the summary prints."""
    lines = s.out.lines
    if s.args.log:
        s.args.log.write_text("\n".join(lines) + "\n")
    text = "\n".join(lines)
    before_teardown = "\n".join(lines[:s.teardown])
    places = re.findall(r"^\s+place (\d+) .* attempt=(\d+)$", text, re.M)
    managed = set(s.fx.wid.values()) if s.fx else set()
    s.check("only fixture windows were placed",
            places and all(int(w) in managed for w, _ in places), f"{len(places)} placements")
    f_wid = s.fx.wid.get("F") if s.fx else None
    before_workspaces = "\n".join(
        line for i, line in enumerate(lines[:s.workspaces] if s.workspaces else lines)
        if not any(i in r for r in s.f_carried))
    after_workspaces = "\n".join(lines[s.workspaces:]) if s.workspaces else ""
    f_places = [(int(x), int(y)) for w, x, y in re.findall(
        r"^\s+place (\d+) \((-?\d+),(-?\d+) ", after_workspaces, re.M) if int(w) == f_wid]
    f_allowed = {tuple(f[:2]) for f in (s.away_f, s.f_frame) if f}
    s.check("the floating window was placed only by workspace switches",
            all(int(w) != f_wid
                for w in re.findall(r"^\s+place (\d+) ", before_workspaces, re.M))
            and all(p in f_allowed for p in f_places),
            f"{f_places} not in {sorted(f_allowed)}")
    s.check("every placement landed on the first attempt", all(a == "1" for _, a in places),
            ", ".join(f"{w}#{a}" for w, a in places if a != "1"))
    s.check("no window gave up", not re.search(r"^\s+gave-up ", text, re.M))
    s.check("no move refused, not applied or failed before the fixture exits",
            not re.search(r"^\s+move! ", before_teardown, re.M))
    anims = ANIM.findall(text)
    motion_anims = [a for a in anims if int(a[0]) > 0]
    if s.args.no_animations or s.args.animations_off:
        s.check("nothing animated", not motion_anims)
    if s.args.no_animations:
        s.check("no window was ever shown away from its bounds", not s.away, ", ".join(s.away))
    elif s.args.animations_off:
        still = [n for n in s.away if n not in s.dragged]
        s.check("only drags showed windows away from their bounds", not still, ", ".join(still))
    else:
        s.check("windows animated", motion_anims, f"{len(motion_anims)} animations")
        unseen = [n for n in s.moving if n not in s.away]
        s.check("every step that moves tiles showed them on their way, away from their bounds",
                not unseen, ", ".join(unseen))
        still = [n for n in s.away if n not in s.moving]
        s.check("steps that move nothing showed no window away from its bounds",
                not still, ", ".join(still))
        s.check("no animation was cut short before the fixture exits",
                not re.search(r"^\s+anim .* cut$", before_teardown, re.M))
    # meguriwm names the config it runs at start: not a warning.
    warnings = [line for line in s.err.lines if line != f"meguriwm: config: {s.config}"]
    s.check("no warnings on stderr", not warnings)
    return {
        "layouts": [float(m) for m in re.findall(r" layout=([\d.]+)ms", text)],
        "processing": [float(m) for m in re.findall(r"processing=([\d.]+)ms", text)],
        "places": places,
        "anims": anims,
        "warnings": warnings,
    }


def _summary(name, values):
    if not values:
        return f"{name}: -"
    p50 = sorted(values)[len(values) // 2]
    return f"{name}: n={len(values)} p50={p50:.3f}ms max={max(values):.3f}ms"


def _counts(counts):
    return ", ".join(f"{k} {v}" for k, v in counts.items())


def print_results(s, figures):
    """Prints every check and the figures of the run; returns how many failed."""
    failed = 0
    for name, ok, detail in s.checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    for name, why in s.skips:
        print(f"skip {name}  ({why})")
    for line in figures["warnings"]:
        print(f"     stderr: {line}")
    layouts, anims = figures["layouts"], figures["anims"]
    print(f"area {s.tiles.area}, {len(figures['places'])} placements")
    if s.lifts:
        print(f"parked windows lifted by their app: {sorted(set(round(v) for v in s.lifts))} pt")
    print(_summary("layout (commands, layout, hand-off to the bridge and AX threads)", layouts))
    print(_summary("processing", figures["processing"]))
    if anims:
        frames = sum(int(a[2]) for a in anims)
        skipped = sum(int(a[3]) for a in anims)
        unpainted = sum(int(a[6]) for a in anims if a[6])
        waited = [float(a[7]) for a in anims if a[7]]
        print(f"animations: {len(anims)} runs, {sum(int(a[0]) for a in anims)} motions, "
              f"{sum(int(a[1]) for a in anims)} retargets, {frames} frames, {skipped} skipped, "
              f"unpainted={unpainted}")
        print(_summary("animation run (first motion to last reset)", [float(a[5]) for a in anims]))
        print(_summary("slowest frame round trip per run", [float(a[4]) for a in anims]))
        if waited:
            print(_summary("paint wait per run", waited))
        print(f"steps where a window was seen on its way: {len(s.away)} of {len(s.moving)} moving")
    if s.covered:
        print("samples hidden under a stand-in: " + _counts(s.covered))
    if s.rescaled:
        print("samples at the old scale right after the app resized: " + _counts(s.rescaled))
    if s.following:
        totals = {}
        for c in s.following.values():
            for k, v in c.items():
                totals[k] = totals.get(k, 0) + v
        print("border samples while moving: " + _counts(dict(sorted(totals.items()))))
        for (step, n), c in s.following.items():
            if c.get("missing") or c.get("hidden without a stand-in"):
                print(f"  {step} {n}: {c}")
    if layouts and max(layouts) > FRAME_BUDGET_MS:
        print(f"note: a layout pass exceeded the {FRAME_BUDGET_MS:.2f} ms frame budget")
    return failed
