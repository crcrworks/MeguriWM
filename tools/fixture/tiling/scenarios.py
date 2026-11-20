"""The steps of the tiling E2E run, in order. Each starts where the one before left the
windows: B on the left, A on the right, F floating at the frame it was made with."""

import signal
import time

from . import gestures
from .geometry import RESIZE, floated, grown, same
from .harness import SETTLE_S, bounds, listed, windows_under


def fixture_script(s):
    """The fixture's own script: windows come, float, minimize, come back and go."""
    t = s.tiles
    s.step("create A")
    a = s.fx.created("A")
    # The size it floats at (unknown, its float step fails).
    s.a_size = a[2:] if a else (0.0, 0.0)
    s.layout("one window fills the area", {"A": t.inset})
    s.step("create B")
    s.layout("two windows side by side", {"A": t.left, "B": t.right})
    s.step("create C")
    s.layout("third window splits the second", {"A": t.left, "B": t.top_right, "C": t.bottom_right})
    s.step("create F")
    s.layout("fixed-size window floats, tiles unchanged",
             {"A": t.left, "B": t.top_right, "C": t.bottom_right}, moves=False)
    s.f_frame = s.fx.created("F")
    s.step("minimize B")
    s.hidden.add("B")
    s.layout("minimized window leaves the layout", {"A": t.left, "C": t.right})
    s.step("restore B")
    s.hidden.discard("B")
    # B comes back next to the window inserted last (nothing is focused).
    s.layout("restored window rejoins", {"A": t.left, "C": t.top_right, "B": t.bottom_right})
    s.step("destroy C")
    s.layout("destroyed window leaves the layout", {"A": t.left, "B": t.right})
    s.step("script done")
    s.floating_kept("floating window kept its frame through the script")


def commands(s):
    """Swaps, floating and resizes, by commands."""
    t = s.tiles
    a, b, f = s.wid("A"), s.wid("B"), s.wid("F")
    s.command(f"swap left {b}")
    s.layout("swap left exchanges the two", {"B": t.left, "A": t.right})
    a_floated = floated(t.right, s.a_size)
    s.command(f"float {a}")
    s.layout("floating a tile gives its space away", {"B": t.inset, "A": a_floated})
    s.command(f"resize {RESIZE} {RESIZE} {a}")
    s.layout("resizing a floating window grows it about its centre",
             {"B": t.inset, "A": grown(a_floated, RESIZE)})
    s.command(f"float {a}")
    s.layout("tiling it again splits the remaining one", {"B": t.left, "A": t.right})
    mark = s.mark()
    s.command(f"swap up {a}")
    s.layout("swap with nothing in that direction changes nothing",
             {"B": t.left, "A": t.right}, moves=False)
    s.check("swap with nothing in that direction reports none and places nothing",
            s.reported(rf"command swap-up {a} -> none$", mark) and s.placed_nothing(mark))
    mark = s.mark()
    s.command(f"swap right {b}")
    time.sleep(0.2)
    s.command(f"swap left {b}")
    s.layout("swapping back half way ends where it started", {"B": t.left, "A": t.right})
    if s.motions:
        m = s.reported(r"^\s+anim motions=\d+ retargets=(\d+) .*", mark, timeout=2)
        s.check("swapping back half way turns the motions around",
                m and int(m[1]) >= 2 and not m[0].endswith(" cut"),
                m[0].strip() if m else "no anim")
    # As Hyprland's resize: negative x moves the divider next to A left, whichever side
    # A is on (A is on the right, so it grows); A spans the area's height, so y changes
    # nothing.
    s.command(f"resize -{RESIZE} {RESIZE} {a}")
    s.layout("resizing a tile moves the divider next to it",
             {"B": t.narrow_left, "A": t.wide_right})
    s.command(f"resize {RESIZE} 0 {a}")
    s.layout("resizing it the other way moves the divider back", {"B": t.left, "A": t.right})
    mark = s.mark()
    s.command(f"resize {RESIZE} {RESIZE} {f}")
    s.layout("resizing a fixed-size window changes nothing", {"B": t.left, "A": t.right},
             moves=False)
    s.check("resizing a fixed-size window reports none",
            s.reported(rf"command resize\+{RESIZE}\+{RESIZE} {f} -> none$", mark))


def resize_drags(s):
    """A is on the right: from its top-left, the divider follows the pointer (the
    area's top has no split, so up and down change nothing). Each drag starts where the
    one before left the windows, so they run all or none."""
    t = s.tiles
    drags = [("dragging a tile moves the divider nearest the press", "A", (-1, -1),
              (-RESIZE, -30), {"B": t.narrow_left, "A": t.wide_right}),
             ("dragging the other tile moves it back", "B", (1, 1), (RESIZE, 20),
              {"B": t.left, "A": t.right}),
             ("pressing without moving changes nothing", "A", (-1, -1), (0, 0),
              {"B": t.left, "A": t.right})]
    if not s.skipping([d[0] for d in drags], "AB"):
        for d in drags:
            gestures.drag(s, *d)
    s.floating_kept("floating window kept its frame through the commands")


def clicks(s):
    """With --focus and borders. The first click focuses F (unless the pointer did),
    the second clicks it focused; neither moves it."""
    if not s.args.focus or s.args.no_borders:
        return
    for name in ("clicking the floating window keeps its border right above it",
                 "clicking it again keeps its border right above it"):
        gestures.click(s, name, "F")
        time.sleep(0.5)
    s.floating_kept("the clicks do not move the floating window")
    gestures.behind_another(s)


def move_drags(s):
    """With --focus: picking a window up focuses it, as Hyprland does, which activates
    the fixture. A tile picked up floats, held at its centre at its own size, and the
    others close up; let go, it splits the tile under the pointer and takes the half on
    the pointer's side. A floating window is held where it was pressed. With
    animations, only the carried window's look follows the pointer; let go, it moves
    from there to its place."""
    if not s.args.focus:
        return
    t = s.tiles
    # F first: picking the tiles up raises them over it. It keeps the point it was
    # pressed at under the pointer.
    f = s.f_frame
    shifted = (f[0] - 40, f[1] - 30, f[2], f[3])
    for name, by, want in (("a floating window goes where it is let go", (-40, -30), shifted),
                           ("a floating window let go where it was goes back", (40, 30), f)):
        at = s.exposed("F") or (0, 0)
        gestures.carry(s, name, "F", (at[0] + by[0], at[1] + by[1]), False,
                       {"B": t.left, "A": t.right}, {"F": want, "B": t.left, "A": t.right})

    on_left = (t.left[0] + t.left[2] / 4, t.left[1] + t.left[3] / 2)
    # A from the right onto the left of B: B takes the area while A is carried. The
    # second puts back what the first changed, so they run both or none.
    carries = ["a tile let go over the left of the other takes the left",
               "the other tile let go there takes the left back"]
    if not s.skipping(carries, "AB"):
        gestures.carry(s, carries[0], "A", on_left, True, {"B": t.inset},
                       {"A": t.left, "B": t.right})
        gestures.carry(s, carries[1], "B", on_left, True, {"A": t.inset},
                       {"B": t.left, "A": t.right})


def workspaces(s):
    """Nothing is focused (the fixture is not frontmost), so focus stays where it is."""
    t = s.tiles
    a = s.wid("A")
    s.workspaces = s.mark()
    s.command("workspace 2")
    s.hidden.update("ABF")
    away_a, away_b, s.away_f = s.parked(t.right), s.parked(t.left), s.parked(s.f_frame)
    all_away = {"A": away_a, "B": away_b, "F": s.away_f}
    # Every switch slides: some window of it is seen away from its bounds.
    s.layout("showing workspace 2 parks every window of workspace 1",
             {"A": None, "B": None, "F": None})
    s.corner("showing workspace 2 parks every window of workspace 1", all_away)
    s.check("the switch is reported and moves no focus",
            s.reported(r"command workspace-2 focused -> switched$", s.workspaces)
            and s.reported(r"^\s+workspace 2 monitor=\S+$", s.workspaces))
    s.stays("parked windows stay in their corner", all_away)
    s.command("workspace 1")
    s.hidden.difference_update("ABF")
    s.layout("showing workspace 1 again brings every window back",
             {"B": t.left, "A": t.right, "F": s.f_frame})
    s.command(f"movetoworkspace 3 {a}")
    s.hidden.update("BF")
    s.layout("a window moved to workspace 3 is shown there alone",
             {"A": t.inset, "B": None, "F": None})
    s.corner("the others are parked", {"B": away_b, "F": s.away_f})
    s.command("workspace 1")
    s.hidden.difference_update("BF")
    s.hidden.add("A")
    s.layout("workspace 1 goes on without it", {"B": t.inset, "A": None, "F": s.f_frame})
    s.corner("the window moved away is parked", {"A": s.parked(t.inset)})
    mark = s.mark()
    s.command(f"movetoworkspace 1 {a}")
    s.check("a parked window takes no command",
            s.reported(rf"command movetoworkspace-1 {a} -> none$", mark))
    s.command("workspace 3")
    s.hidden.discard("A")
    s.hidden.update("BF")
    s.layout("workspace 3 again", {"A": t.inset, "B": None, "F": None})
    s.corner("workspace 1 is parked again", {"B": s.parked(t.inset), "F": s.away_f})
    s.command(f"movetoworkspace 1 {a}")
    s.hidden.difference_update("BF")
    s.layout("moving it back splits the tile it left",
             {"B": t.left, "A": t.right, "F": s.f_frame})
    return all_away


def special_workspace(s):
    t = s.tiles
    shown = {"A": t.inset, "B": t.inset, "F": s.f_frame}
    closed = r"^\s+workspace special:magic monitor=\S+ closed$"
    mark = s.mark()
    s.command(f"movetoworkspace special:magic {s.wid('A')}")
    s.layout("a window moved to a special workspace opens it over workspace 1", shown)
    s.check("the special workspace is reported open",
            s.reported(r"^\s+workspace special:magic monitor=\S+$", mark))
    s.in_front("the special workspace is in front of the one under it", "A", ["B", "F"])
    mark = s.mark()
    s.command("togglespecialworkspace magic")
    s.hidden.add("A")
    # It slides out, and back in (`specialWorkspaceOut` and `specialWorkspaceIn`).
    s.layout("closing it parks its window and leaves workspace 1 shown",
             {"A": None, "B": t.inset, "F": s.f_frame})
    s.corner("its window is parked", {"A": s.parked(t.inset)})
    s.check("the special workspace is reported closed", s.reported(closed, mark))
    s.command("togglespecialworkspace magic")
    s.hidden.discard("A")
    s.layout("opening it again brings its window back", shown)
    s.in_front("it comes back in front of the one under it", "A", ["B", "F"])
    mark = s.mark()
    s.command(f"movetoworkspace 1 {s.wid('A')}")
    s.layout("its last window moved back splits the tile it left",
             {"B": t.left, "A": t.right, "F": s.f_frame})
    s.check("emptied, the special workspace closes", s.reported(closed, mark))


def focus(s):
    """With --focus: a focus command, and what the pointer finds over bordered windows."""
    if not s.args.focus:
        return
    a, b = s.wid("A"), s.wid("B")
    s.command(f"focus left {a}")
    m = s.out.wait_for(rf"command focus-left {a} -> focus (\d+)", 2)
    s.check("focus left picks the left tile", m and int(m[1]) == b)
    name = "the pointer over a bordered window is over that window, and never over a border"
    if s.args.no_borders or s.skipping([name], "AB"):
        return
    points = []
    for wid in (a, b):
        x, y, w, h = bounds(wid)
        points += [(x + w / 2, y + h / 2), (x + 1, y + h / 2)]
    under = windows_under(points)
    centres = [under[i] for i in (0, 2)]
    theirs = [w for w in under if w is None or s.theirs(w)]
    s.check(name, centres == [a, b] and not theirs,
            f"under {under}, A {a}, B {b}, F {s.fx.wid.get('F')}, meguriwm's {theirs}")


def stop(s, all_away):
    """Parks every window, then stops meguriwm, which puts them back."""
    t = s.tiles
    s.command("workspace 2")
    s.hidden.update("ABF")
    s.layout("parking every window before stopping", {"A": None, "B": None, "F": None})
    s.corner("every window is parked before stopping", all_away)
    # Every window meguriwm has in WindowServer, on screen or not, is the border of an
    # open fixture window: no stand-in of a drag, and no border of the window closed,
    # stays.
    open_windows = 0 if s.args.no_borders else len(s.fx.wid_alive())
    deadline = time.monotonic() + 1
    while (len(have := [w for w in listed() if s.theirs(w)]) != open_windows
           and time.monotonic() < deadline):
        time.sleep(0.02)
    s.check("before stopping, meguriwm has one window per border and no other",
            len(have) == open_windows,
            f"{len(have)} windows for {open_windows} open fixture windows")
    s.teardown = s.mark()
    s.wm.terminate()
    s.wm.wait(timeout=5)
    s.check("stopping reports the parked windows it puts back",
            s.reported(r"^\s+stop unpark=3$", s.teardown))
    time.sleep(SETTLE_S)
    got = s.fx.frames()
    back = {"B": t.left, "A": t.right, "F": s.f_frame}
    bad = [f"{n} {got.get(n)} != {want}" for n, want in back.items()
           if not same(got.get(n), want)]
    s.check("stopping puts the parked windows back where their workspace has them",
            not bad, "; ".join(bad))
    s.check("meguriwm exits with the signal's status", s.wm.returncode == 128 + signal.SIGTERM,
            f"status {s.wm.returncode}")


def run(s):
    s.start_fixture()
    fixture_script(s)
    commands(s)
    resize_drags(s)
    clicks(s)
    move_drags(s)
    all_away = workspaces(s)
    special_workspace(s)
    focus(s)
    stop(s, all_away)

