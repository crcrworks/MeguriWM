#!/usr/bin/env python3
"""End-to-end check of meguribar against a real `meguriwm run` (docs/design/bar.md §9.3).

meguriwm runs on the test display's own visible frame (no --area) with --socket in a
short private directory under /tmp, and manages the fixture's windows only. meguribar
runs with --socket pointing there and a test config written next to the socket. The
test checks:

  - `meguribar config check`: the built-in config, a valid file and a broken file;
  - the bar's reservation: query.reserves names the bar's pid with a top inset of
    margin.top + height + margin.bottom on the test display, effective_visible moves
    down by it, and the fixture's tiles move down with it;
  - notify over the socket, in the shape MeguriWM takes and in the one meguribar sends;
  - a click on the bar's first workspace button switches the test display to that
    workspace without taking the frontmost app from the fixture, and a click on the
    second one brings the fixture's workspace back;
  - a broken config saved over the running one is not taken up (the reservation
    stays), and a valid one with another height is (the reservation follows);
  - SIGKILL of the bar: after its linger the reservation goes and the tiles go back up;
  - SIGTERM of a second bar: it exits cleanly and its reservation goes;
  - a third bar with anchor = "screen": a click in the margin band above it, at the
    display's top edge (Fitts), still switches workspaces without taking focus;
  - no warnings or panics on either program's stderr, but for the broken-config error,
    which must be the Lua syntax error and nothing else.

The click is a real left click posted at the HID tap, inside the test display only;
the pointer goes back where it was afterwards. Focusing a fixture window activates the
fixture, which takes focus from the app you are using. The bar also shows on your other
displays while it runs. Other windows are never read but through `debug windows
--redact` and the window under the click points.

Run under the virtual display runner:
  tools/fixture/with_virtual_display.py -- tools/fixture/bar_e2e.py
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from display import test_display
from tiling import BUNDLE, CONFIG, FIXTURE, SETTLE_S, STATE, Lines, bounds
from tiling.harness import (LEFT_MOUSE_DOWN, LEFT_MOUSE_UP, MOUSE_MOVED, CG, CGPoint, ROOT,
                            owner, pointer_location, post_mouse, windows_under)

MEGURIWM = ROOT / "target/debug/meguriwm"
MEGURIBAR = ROOT / "target/debug/meguribar"
# Where an out-of-tree fixture build goes when target/fixture has none.
FIXTURE_ALT = Path("/tmp/mg-fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture")

BAR_CLIENT = "meguribar"
MARGIN = {"top": 4, "left": 8, "right": 8, "bottom": 0}
HEIGHT = 36
HEIGHT_RELOADED = 56
LINGER_MS = 250
# The workspace buttons: explicit widths in a row with this gap, from the panel's left.
BUTTON_W = 120
BUTTON_GAP = 4
# Points two frames may differ by and still be the same.
TOLERANCE = 0.5
# Points a tile may sit from where a reservation puts it (rounding of AX placement).
TILE_TOLERANCE = 2.0
# How long an event or a tile move may take to come.
EVENT_S = 2.0
# How long the bar may take to start, load its config and connect.
START_S = 10.0
# How long a saved config may take to be taken up (or not): the watch's quiet time,
# the load, the first layout and the reserve.set.
RELOAD_S = 3.0
# Longest socket path to use: sun_path is 104 bytes with the NUL.
SOCKET_MAX = 100
# meguribar stderr lines that are not just information.
BAD_LINE = re.compile(r"(?i)panic|error|warn|fail|abort|backtrace")
# Never expected, not even while a broken config is being reported.
FATAL_LINE = re.compile(r"(?i)panic|RUST_BACKTRACE|backtrace|abort")
# What the bar prints when the broken config below is saved over the running one: the
# Lua syntax error, at a line of bar.lua (the chunk name may be shortened to ".../").
RELOAD_ERROR = re.compile(
    r"^\[meguribar\] error: config: \S*bar\.lua:\d+: .*\b(unexpected|expected|near)\b")

BAR_LUA = """\
-- bar_e2e.py test config: deterministic geometry, two workspace buttons.
bar.config({
  position = "top",
  anchor = "@ANCHOR@",
  height = @HEIGHT@,
  margin = { top = @M_TOP@, left = @M_LEFT@, right = @M_RIGHT@, bottom = @M_BOTTOM@ },
  level = "status",
  reserve = true,
  linger_ms = @LINGER@,
})

local function shown_on(ctx)
  if not ctx.monitor then return nil end
  for _, ws in ipairs(ctx.wm.workspaces_on(ctx.monitor.uuid)) do
    if ws.shown then return ws.id end
  end
  return nil
end

local function button(ws, shown)
  return bar.box({
    id = "ws-" .. ws,
    width = @BUTTON_W@,
    height = @HEIGHT@,
    radius = 8,
    bg = shown == ws and "#ffffff40" or "#ffffff10",
    align_items = "center",
    justify_content = "center",
    on_click = function()
      wm.dispatch("focus", { workspace = ws })
    end,
    bar.text("ws " .. ws, { color = shown == ws and "#ffffff" or "#ffffff88" }),
  })
end

local buttons = bar.widget({
  subscribe = { "wm.workspace.*", "wm.monitor.*", "wm.state.reset", "wm.connected",
    "wm.disconnected" },
  render = function(ctx)
    local shown = shown_on(ctx)
    return bar.row({
      gap = @BUTTON_GAP@,
      align_items = "center",
      button("@FIRST@", shown),
      button("@SECOND@", shown),
    })
  end,
})

local info = bar.widget({
  subscribe = { "wm.workspace.*", "wm.monitor.*", "wm.window.*", "wm.app.active",
    "wm.state.reset", "wm.connected", "wm.disconnected" },
  render = function(ctx)
    local w = ctx.wm.focused_window
    local title = "-"
    if w then title = (w.title ~= "" and w.title) or w.class end
    return bar.text("[" .. (shown_on(ctx) or "?") .. "] " .. title,
      { ellipsis = true, max_width = 300 })
  end,
})

bar.layout(function(monitor)
  return { left = bar.row({ gap = 8, align_items = "center", buttons, info }) }
end)
"""

BROKEN_LUA = """\
-- bar_e2e.py: a config that does not parse.
bar.config({ position = "top", height =
local x = = 1
"""


def bar_lua(height, first, second, anchor="visible"):
    text = BAR_LUA
    for key, value in {
        "@ANCHOR@": anchor, "@HEIGHT@": height,
        "@M_TOP@": MARGIN["top"], "@M_LEFT@": MARGIN["left"],
        "@M_RIGHT@": MARGIN["right"], "@M_BOTTOM@": MARGIN["bottom"],
        "@LINGER@": LINGER_MS, "@BUTTON_W@": BUTTON_W, "@BUTTON_GAP@": BUTTON_GAP,
        "@FIRST@": first, "@SECOND@": second,
    }.items():
        text = text.replace(key, str(value))
    return text


def inset(height):
    return MARGIN["top"] + height + MARGIN["bottom"]


def write_atomic(path, text):
    """As an editor saves: a new file renamed over the old one."""
    tmp = path.with_name(f".{path.name}.tmp")
    tmp.write_text(text)
    os.replace(tmp, path)


class IpcError(Exception):
    def __init__(self, message, code=None):
        super().__init__(message)
        self.code = code


class Abort(Exception):
    """Stops the run early; the checks made so far are still reported."""


class Ipc:
    """One connection: requests one at a time. Event items pushed meanwhile (there are
    none without subscribe) are kept, in the order they came."""

    def __init__(self, path, name):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(5)
        self.sock.connect(str(path))
        self.buf = b""
        self.next_id = 1
        self.events = []
        self.hello = self.request("hello", protocol=1, client=name, version="e2e")

    def _read(self, deadline):
        while b"\n" not in self.buf:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError
            self.sock.settimeout(left)
            try:
                chunk = self.sock.recv(65536)
            except socket.timeout:
                raise TimeoutError from None
            if not chunk:
                raise IpcError("server closed the connection")
            self.buf += chunk
        line, _, self.buf = self.buf.partition(b"\n")
        return json.loads(line)

    def request(self, op, timeout=5, **fields):
        rid = self.next_id
        self.next_id += 1
        self.sock.sendall((json.dumps({"id": rid, "op": op, **fields}) + "\n").encode())
        deadline = time.monotonic() + timeout
        while True:
            try:
                msg = self._read(deadline)
            except TimeoutError:
                raise IpcError(f"{op}: no answer in {timeout} s") from None
            if "ok" not in msg:
                self.events.extend(msg.get("events") or [])
                continue
            if msg.get("id") != rid:
                raise IpcError(f"{op}: answered id {msg.get('id')!r}, sent {rid}")
            if not msg["ok"]:
                err = msg.get("error")
                code = err.get("code") if isinstance(err, dict) else None
                raise IpcError(f"{op}: {err}", code=code)
            return msg.get("data")

    def close(self):
        self.sock.close()


def near(a, b, tolerance=TOLERANCE):
    return a is not None and b is not None and abs(a - b) <= tolerance


def same_rect(a, b):
    return all(near(a[k], b[k]) for k in ("x", "y", "w", "h"))


def rect(r):
    return f"({r['x']},{r['y']} {r['w']}x{r['h']})" if r else "none"


def same_uuid(a, b):
    return isinstance(a, str) and isinstance(b, str) and a.upper() == b.upper()


def wait_until(probe, timeout, interval=0.05):
    """The first truthy value of `probe()`, or its last value once `timeout` is up."""
    deadline = time.monotonic() + timeout
    while True:
        try:
            value = probe()
        except IpcError as err:
            if err.code == "timeout" and time.monotonic() < deadline:
                time.sleep(interval)
                continue
            raise
        if value or time.monotonic() >= deadline:
            return value
        time.sleep(interval)


def debug_windows(meguriwm):
    """`debug windows --redact` output. It names other apps: keep it in memory."""
    return subprocess.run([meguriwm, "debug", "windows", "--redact"],
                          capture_output=True, text=True, timeout=30).stdout


def click(x, y):
    """A left click at (x, y), the pointer put back where it was afterwards."""
    origin = pointer_location()
    try:
        post_mouse(MOUSE_MOVED, x, y)
        time.sleep(0.1)
        post_mouse(LEFT_MOUSE_DOWN, x, y)
        time.sleep(0.05)
        post_mouse(LEFT_MOUSE_UP, x, y)
        time.sleep(0.05)
    finally:
        CG.CGWarpMouseCursorPosition(CGPoint(origin.x, origin.y))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--meguriwm", type=Path, default=MEGURIWM)
    parser.add_argument("--meguribar", type=Path, default=MEGURIBAR)
    parser.add_argument("--fixture", type=Path,
                        default=FIXTURE if FIXTURE.exists() or not FIXTURE_ALT.exists()
                        else FIXTURE_ALT)
    parser.add_argument("--log", type=Path, help="write meguriwm's stdout here")
    args = parser.parse_args()
    meguriwm, meguribar, fixture = args.meguriwm, args.meguribar, args.fixture
    for path in (meguriwm, meguribar, fixture):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")

    checks = []

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))
        return bool(ok)

    sock_dir = Path(tempfile.mkdtemp(dir="/tmp", prefix="mgbar-"))
    sock_path = sock_dir / "ipc.sock"
    bar_path = sock_dir / "bar.lua"
    if len(os.fsencode(sock_path)) > SOCKET_MAX:
        sys.exit(f"socket path {sock_path} is longer than {SOCKET_MAX} bytes")

    # 1. config check. A home of its own, so the built-in config is the one checked
    # and not one in your ~/.config.
    home = sock_dir / "home"
    (home / "xdg").mkdir(parents=True)
    env = {k: v for k, v in os.environ.items() if k != "MEGURIBAR_CONFIG"}
    env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / "xdg"))

    def config_check(*extra):
        return subprocess.run([meguribar, "config", "check", *extra], env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True,
                              timeout=30)

    done = config_check()
    check("meguribar config check: the built-in config passes", done.returncode == 0,
          f"exit {done.returncode}, stderr {done.stderr.strip()!r}")
    valid = sock_dir / "valid.lua"
    valid.write_text(bar_lua(HEIGHT, "3", "2"))
    done = config_check("--config", str(valid))
    check("meguribar config check --config: the test config passes", done.returncode == 0,
          f"exit {done.returncode}, stderr {done.stderr.strip()!r}")
    broken = sock_dir / "broken.lua"
    broken.write_text(BROKEN_LUA)
    done = config_check("--config", str(broken))
    check("meguribar config check --config: a broken config fails, saying why",
          done.returncode != 0 and (done.stderr.strip() or done.stdout.strip()),
          f"exit {done.returncode}, stderr {done.stderr.strip()!r}")

    (bx, by, bw, bh), (vx, vy, vw, vh) = test_display(debug_windows(meguriwm))
    test_bounds = {"x": bx, "y": by, "w": bw, "h": bh}
    pointer = (vx + vw - 2, vy + vh - 2)
    wm = subprocess.Popen(
        [meguriwm, "run", "--manage", BUNDLE, "--socket", str(sock_path),
         "--pointer", ",".join(map(str, pointer)),
         "--config", str(CONFIG), "--state", str(STATE), "--no-restore",
         "--no-keys", "--no-animations", "--redact"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = Lines(wm.stdout), Lines(wm.stderr)

    fx = fx_out = None
    sub = None
    wid = {}
    # Every bar started, with its stderr and the line range where errors are expected.
    bars = []

    def start_bar():
        proc = subprocess.Popen(
            [meguribar, "run", "--socket", str(sock_path), "--config", str(bar_path)],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
            text=True)
        # "expected": (first, end) line ranges where RELOAD_ERROR lines are allowed.
        entry = {"proc": proc, "err": Lines(proc.stderr), "expected": []}
        bars.append(entry)
        return entry

    def send(line):
        fx.stdin.write(line + "\n")
        fx.stdin.flush()

    def connect(name):
        deadline = time.monotonic() + 5
        while True:
            try:
                return Ipc(sock_path, name)
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)

    def top_of(name):
        b = bounds(wid[name])
        return None if b is None else b[1]

    def wait_tops(want):
        """Waits until every fixture window's top edge is at `want[name]`; their tops."""
        def probe():
            tops = {n: top_of(n) for n in wid}
            return tops if all(near(tops[n], want[n], TILE_TOLERANCE) for n in wid) else None
        return wait_until(probe, EVENT_S) or {n: top_of(n) for n in wid}

    def monitor():
        return next((m for m in sub.request("query.monitors")["monitors"]
                     if same_uuid(m["uuid"], uuid)), None)

    def wait_effective_top(extra):
        """Waits until the test display's effective_visible starts `extra` pt below its
        visible frame; the monitor last read."""
        last = {}

        def probe():
            last["m"] = m = monitor()
            return m if m and near(m["effective_visible"]["y"], m["visible"]["y"] + extra) \
                and near(m["effective_visible"]["h"], m["visible"]["h"] - extra) else None
        return wait_until(probe, RELOAD_S) or last.get("m")

    def bar_reserve(pid):
        """The test display's entry of `pid`'s reservation, and the owner holding it."""
        for r in sub.request("query.reserves")["reserves"]:
            if r.get("pid") != pid:
                continue
            for e in r.get("entries") or []:
                if same_uuid(e.get("monitor"), uuid):
                    return r, e
        return None

    def wait_bar_top(pid, want, timeout):
        def probe():
            held = bar_reserve(pid)
            return held if held and near(held[1]["insets"]["top"], want) else None
        return wait_until(probe, timeout) or bar_reserve(pid)

    def on_display(name):
        b = bounds(wid[name])
        return b is not None and bx <= b[0] < bx + bw and by <= b[1] < by + bh

    def frontmost():
        return sub.request("query.focused").get("frontmost_app") or {}

    try:
        if not out.wait_for(r"^synced after", 15):
            raise Abort("run did not sync within 15 s: " + " | ".join(err.lines))
        sub = connect("bar_e2e")
        if not wait_until(lambda: sub.request("query.monitors").get("ready"), 15):
            raise Abort("meguriwm is not ready over IPC")
        state = sub.request("query.state")
        mon = next((m for m in state.get("monitors", [])
                    if same_rect(m["bounds"], test_bounds)), None)
        if not check("query.state holds the test display", mon,
                     f"no monitor at {rect(test_bounds)}"):
            raise Abort("no test display in the state; stopping")
        uuid, home_ws, visible = mon["uuid"], mon["shown"], mon["visible"]
        check("the test display has no reservation before the bar starts",
              same_rect(mon["effective_visible"], visible),
              f"effective {rect(mon['effective_visible'])}, visible {rect(visible)}")
        shown = {m["shown"] for m in state["monitors"]}
        other = next((ws for ws in map(str, range(1, 11))
                      if ws not in shown and ws != home_ws), None)
        if other is None:
            raise Abort("every workspace is shown on some display; stopping")

        # Focus the test display so newly opened fixture windows arrive on it.
        sub.request("dispatch", name="focus", args={"monitor": uuid}, wait=True)

        # 2. Fixture windows, tiled without the bar.
        fx = subprocess.Popen([fixture, "--scenario", "commands"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
        fx_out = Lines(fx.stdout)
        if not fx_out.wait_for(r"pid=(\d+)", 5):
            raise Abort("the fixture did not start")
        for name in "AB":
            mark = len(fx_out.lines)
            send(f"open {name}")
            m = fx_out.wait_for(rf" create {name} wid=(\d+) ", 3, mark)
            if not m:
                raise Abort(f"fixture window {name} did not open")
            wid[name] = int(m[1])
            got = wait_until(lambda w=wid[name]: next(
                (x for x in sub.request("query.windows")["windows"]
                 if x["id"] == w and x["workspace"] == home_ws
                 and same_uuid(x["monitor"], uuid)), None), EVENT_S)
            check(f"fixture window {name} is managed on workspace {home_ws} of the test "
                  "display", got)
        time.sleep(SETTLE_S)
        y0 = {n: top_of(n) for n in wid}
        for name in wid:
            check(f"without the bar, {name}'s top edge is near the visible frame's top",
                  y0[name] is not None
                  and visible["y"] - TILE_TOLERANCE <= y0[name] < visible["y"] + inset(HEIGHT),
                  f"top {y0[name]}, visible {rect(visible)}")

        # 3. The bar starts and reserves the top of the test display.
        write_atomic(bar_path, bar_lua(HEIGHT, other, home_ws))
        bar = start_bar()
        want = inset(HEIGHT)
        held = wait_bar_top(bar["proc"].pid, want, START_S)
        if not check(f"meguribar starts: query.reserves names its pid with a top inset of "
                     f"{want} pt on the test display",
                     held and held[0].get("client") == BAR_CLIENT
                     and held[1].get("anchor", "visible") == "visible"
                     and near(held[1]["insets"]["top"], want),
                     f"exit {bar['proc'].poll()}, {json.dumps(held)}"):
            raise Abort("the bar holds no reservation; stopping: "
                        + " | ".join(bar["err"].lines[-5:]))
        m = wait_effective_top(want)
        check(f"meguribar starts: effective_visible is {want} pt below the visible frame",
              m and near(m["effective_visible"]["y"], m["visible"]["y"] + want),
              f"visible {rect(m and m['visible'])}, effective "
              f"{rect(m and m['effective_visible'])}")
        effective = m["effective_visible"] if m else None
        tops = wait_tops({n: (y0[n] or 0) + want for n in wid})
        for name in wid:
            check(f"meguribar starts: {name}'s top edge goes down {want} pt, below the bar",
                  y0[name] is not None and near(tops[name], y0[name] + want, TILE_TOLERANCE)
                  and effective and tops[name] >= effective["y"] - TILE_TOLERANCE,
                  f"{y0[name]} -> {tops[name]}, effective {rect(effective)}")

        # The HUD MeguriWM shows for notify (`{"text": ...}`).
        try:
            sub.request("dispatch", name="notify", args={"text": "E2E: HUD check"})
            check("dispatch notify: meguriwm accepts it", True)
        except IpcError as error:
            check("dispatch notify: meguriwm accepts it", False, str(error))
        check("notify: meguriwm keeps running", wm.poll() is None, f"exit {wm.returncode}")

        # 4. Click the bar's workspace buttons.
        sub.request("dispatch", name="window.focus_id", args={"id": wid["A"]}, wait=True)
        before = wait_until(lambda: (lambda f: f if f.get("bundle_id") == BUNDLE else None)(
            frontmost()), EVENT_S) or frontmost()
        check("window.focus_id A: the fixture is the frontmost app",
              before.get("bundle_id") == BUNDLE, json.dumps(before))
        # Let macOS finish activating the fixture and settling the newly shown panel
        # before posting the first synthetic HID click.
        time.sleep(0.2)
        y_mid = visible["y"] + MARGIN["top"] + HEIGHT / 2
        x_first = visible["x"] + MARGIN["left"] + BUTTON_W / 2
        x_second = visible["x"] + MARGIN["left"] + BUTTON_W + BUTTON_GAP + BUTTON_W / 2
        points = [(x_first, y_mid), (x_second, y_mid)]
        if not check("both buttons lie inside the test display",
                     all(bx <= x < bx + bw and by <= y < by + bh for x, y in points),
                     f"{points} vs {rect(test_bounds)}"):
            raise Abort("would click outside the test display; stopping")
        under = windows_under(points)
        owners = [owner(w) if w else None for w in under]
        check("the window under both buttons is the bar's panel",
              all(o == bar["proc"].pid for o in owners),
              f"windows {under}, owners {owners}, bar pid {bar['proc'].pid}")

        click(*points[0])
        m = wait_until(lambda: (lambda m: m if m and m["shown"] == other else None)(
            monitor()), EVENT_S) or monitor()
        check(f"click on ws-{other}: the test display shows workspace {other}",
              m and m["shown"] == other, f"shown {m and m['shown']!r}")
        ws = next((w for w in sub.request("query.workspaces")["workspaces"]
                   if w["id"] == other), None)
        check(f"click on ws-{other}: query.workspaces has it shown on the test display",
              ws and ws["shown"] and same_uuid(ws["monitor"], uuid), json.dumps(ws))
        after = frontmost()
        check(f"click on ws-{other}: the bar does not become the frontmost app",
              after.get("pid") != bar["proc"].pid and after.get("bundle_id") != BAR_CLIENT,
              json.dumps(after))
        check(f"click on ws-{other}: the frontmost app stays the one before the click",
              after.get("bundle_id") == before.get("bundle_id"),
              f"{json.dumps(before)} -> {json.dumps(after)}")

        click(*points[1])
        m = wait_until(lambda: (lambda m: m if m and m["shown"] == home_ws else None)(
            monitor()), EVENT_S) or monitor()
        check(f"click on ws-{home_ws}: the test display shows workspace {home_ws} again",
              m and m["shown"] == home_ws, f"shown {m and m['shown']!r}")
        tops = wait_tops({n: (y0[n] or 0) + want for n in wid})
        for name in wid:
            check(f"click on ws-{home_ws}: {name} is back on the test display, below the bar",
                  on_display(name) and near(tops[name], (y0[name] or 0) + want,
                                            TILE_TOLERANCE),
                  f"bounds {bounds(wid[name])}, want top {(y0[name] or 0) + want}")
        after = frontmost()
        check(f"click on ws-{home_ws}: the bar does not become the frontmost app",
              after.get("pid") != bar["proc"].pid and after.get("bundle_id") != BAR_CLIENT,
              json.dumps(after))

        # 5. A broken config is not taken up; a valid one is.
        mark = len(bar["err"].lines)
        write_atomic(bar_path, BROKEN_LUA)
        time.sleep(RELOAD_S)
        check("broken config saved: meguribar keeps running", bar["proc"].poll() is None,
              f"exit {bar['proc'].poll()}")
        held = bar_reserve(bar["proc"].pid)
        check(f"broken config saved: the reservation stays at {want} pt",
              held and near(held[1]["insets"]["top"], want), json.dumps(held))
        m = monitor()
        check(f"broken config saved: effective_visible stays {want} pt down",
              m and near(m["effective_visible"]["y"], m["visible"]["y"] + want),
              f"effective {rect(m and m['effective_visible'])}")
        reported = bar["err"].wait_for(RELOAD_ERROR, EVENT_S, mark)
        check("broken config saved: meguribar reports the Lua syntax error on stderr",
              reported, f"stderr since the save: {bar['err'].lines[mark:]!r}")
        # The bar sends the error to MeguriWM as a notify (its HUD) while connected.
        check("broken config saved: meguriwm keeps running after the bar's error notify",
              wm.poll() is None, f"exit {wm.returncode}")
        check("broken config saved: meguriwm still answers over IPC", monitor() is not None)

        write_atomic(bar_path, bar_lua(HEIGHT_RELOADED, other, home_ws))
        grown = inset(HEIGHT_RELOADED)
        held = wait_bar_top(bar["proc"].pid, grown, RELOAD_S)
        check(f"valid config saved: the reservation follows to {grown} pt",
              held and near(held[1]["insets"]["top"], grown), json.dumps(held))
        m = wait_effective_top(grown)
        check(f"valid config saved: effective_visible is {grown} pt below the visible frame",
              m and near(m["effective_visible"]["y"], m["visible"]["y"] + grown),
              f"effective {rect(m and m['effective_visible'])}")
        tops = wait_tops({n: (y0[n] or 0) + grown for n in wid})
        for name in wid:
            check(f"valid config saved: {name}'s top edge goes down another "
                  f"{grown - want} pt",
                  near(tops[name], (y0[name] or 0) + grown, TILE_TOLERANCE),
                  f"{tops[name]}, want {(y0[name] or 0) + grown}")
        # The reload error came between the two saves; only it is allowed there.
        bar["expected"].append((mark, len(bar["err"].lines)))

        # 6. SIGKILL: the reservation goes after the linger.
        time.sleep(SETTLE_S)
        bar["proc"].send_signal(signal.SIGKILL)
        bar["proc"].wait(timeout=5)
        killed = time.monotonic()
        gone = wait_until(lambda: bar_reserve(bar["proc"].pid) is None,
                          LINGER_MS / 1000 + EVENT_S)
        check("SIGKILL of meguribar: its reservation goes after the linger", gone,
              f"after {time.monotonic() - killed:.2f} s")
        m = wait_effective_top(0)
        check("SIGKILL of meguribar: effective_visible is the visible frame again",
              m and same_rect(m["effective_visible"], m["visible"]),
              f"visible {rect(m and m['visible'])}, effective "
              f"{rect(m and m['effective_visible'])}")
        tops = wait_tops(y0)
        for name in wid:
            check(f"SIGKILL of meguribar: {name}'s top edge goes back to {y0[name]}",
                  near(tops[name], y0[name], TILE_TOLERANCE), f"{tops[name]}")
        # Let the relayout finish so AX does not race the next start or the teardown.
        time.sleep(SETTLE_S)

        # 7. SIGTERM: a clean exit, and the reservation goes.
        bar = start_bar()
        held = wait_bar_top(bar["proc"].pid, grown, START_S)
        check(f"meguribar starts again: it reserves {grown} pt",
              held and near(held[1]["insets"]["top"], grown),
              f"exit {bar['proc'].poll()}, {json.dumps(held)}")
        wait_tops({n: (y0[n] or 0) + grown for n in wid})
        time.sleep(SETTLE_S)
        bar["proc"].send_signal(signal.SIGTERM)
        try:
            bar["proc"].wait(timeout=3)
            stopped = True
        except subprocess.TimeoutExpired:
            stopped = False
        check("SIGTERM: meguribar exits within 3 s with status 0 (or 143)",
              stopped and bar["proc"].returncode in (0, 143, -signal.SIGTERM),
              f"exit {bar['proc'].returncode}" if stopped else "still running after 3 s")
        gone = wait_until(lambda: bar_reserve(bar["proc"].pid) is None,
                          LINGER_MS / 1000 + EVENT_S)
        check("SIGTERM: the reservation goes", gone)
        m = wait_effective_top(0)
        check("SIGTERM: effective_visible is the visible frame again",
              m and same_rect(m["effective_visible"], m["visible"]),
              f"effective {rect(m and m['effective_visible'])}")
        tops = wait_tops(y0)
        for name in wid:
            check(f"SIGTERM: {name}'s top edge goes back to {y0[name]}",
                  near(tops[name], y0[name], TILE_TOLERANCE), f"{tops[name]}")
        time.sleep(SETTLE_S)

        # 8. anchor = "screen": the panel sits margin.top below the display's top edge,
        # and a click in that margin band goes to the button under it (Fitts).
        write_atomic(bar_path, bar_lua(HEIGHT, other, home_ws, anchor="screen"))
        bar = start_bar()
        held = wait_until(lambda: (lambda h: h if h and h[1].get("anchor") == "bounds"
                                   and h[1]["insets"]["top"] > 0 else None)(
            bar_reserve(bar["proc"].pid)), START_S) or bar_reserve(bar["proc"].pid)
        if not check('anchor = "screen": meguribar reserves the top of the test display '
                     "as a bounds-anchored entry",
                     held and held[1].get("anchor") == "bounds",
                     f"exit {bar['proc'].poll()}, {json.dumps(held)}"):
            raise Abort("the screen-anchored bar holds no reservation; stopping: "
                        + " | ".join(bar["err"].lines[-5:]))
        time.sleep(SETTLE_S)
        sub.request("dispatch", name="window.focus_id", args={"id": wid["A"]}, wait=True)
        before = wait_until(lambda: (lambda f: f if f.get("bundle_id") == BUNDLE else None)(
            frontmost()), EVENT_S) or frontmost()
        check('anchor = "screen": the fixture is the frontmost app before the edge clicks',
              before.get("bundle_id") == BUNDLE, json.dumps(before))
        # One point below the top edge: above the panel (bounds.y + margin.top), in the
        # band. The bar's level (status, 25) is above the menu bar's (24), if any.
        y_edge = by + 1
        x_first = bx + MARGIN["left"] + BUTTON_W / 2
        x_second = bx + MARGIN["left"] + BUTTON_W + BUTTON_GAP + BUTTON_W / 2
        edge_points = [(x_first, y_edge), (x_second, y_edge)]
        check('anchor = "screen": the edge points lie in the margin band of the test display',
              y_edge < by + MARGIN["top"]
              and all(bx <= x < bx + bw for x, _ in edge_points),
              f"{edge_points} vs {rect(test_bounds)}")
        last = {}

        def edge_owners():
            under = windows_under(edge_points)
            last["owners"] = owners = [owner(w) if w else None for w in under]
            last["under"] = under
            return all(o == bar["proc"].pid for o in owners)

        if not check('anchor = "screen": the window at the top edge over both buttons is the '
                     "bar's panel",
                     wait_until(edge_owners, EVENT_S, interval=0.2),
                     f"windows {last.get('under')}, owners {last.get('owners')}, "
                     f"bar pid {bar['proc'].pid}"):
            raise Abort("would click a window other than the bar at the top edge; stopping")

        click(*edge_points[0])
        m = wait_until(lambda: (lambda m: m if m and m["shown"] == other else None)(
            monitor()), EVENT_S) or monitor()
        check(f"edge click above ws-{other}: the test display shows workspace {other}",
              m and m["shown"] == other, f"shown {m and m['shown']!r}")
        after = frontmost()
        check(f"edge click above ws-{other}: the frontmost app stays the one before the click",
              after.get("pid") != bar["proc"].pid and after.get("bundle_id") != BAR_CLIENT
              and after.get("bundle_id") == before.get("bundle_id"),
              f"{json.dumps(before)} -> {json.dumps(after)}")

        click(*edge_points[1])
        m = wait_until(lambda: (lambda m: m if m and m["shown"] == home_ws else None)(
            monitor()), EVENT_S) or monitor()
        check(f"edge click above ws-{home_ws}: the test display shows workspace {home_ws} "
              "again", m and m["shown"] == home_ws, f"shown {m and m['shown']!r}")
        after = frontmost()
        check(f"edge click above ws-{home_ws}: the bar does not become the frontmost app",
              after.get("pid") != bar["proc"].pid and after.get("bundle_id") != BAR_CLIENT,
              json.dumps(after))

        time.sleep(SETTLE_S)
        bar["proc"].send_signal(signal.SIGTERM)
        try:
            bar["proc"].wait(timeout=3)
            stopped = True
        except subprocess.TimeoutExpired:
            stopped = False
        check('anchor = "screen": SIGTERM, meguribar exits within 3 s with status 0 (or 143)',
              stopped and bar["proc"].returncode in (0, 143, -signal.SIGTERM),
              f"exit {bar['proc'].returncode}" if stopped else "still running after 3 s")
        gone = wait_until(lambda: bar_reserve(bar["proc"].pid) is None,
                          LINGER_MS / 1000 + EVENT_S)
        check('anchor = "screen": SIGTERM, the reservation goes', gone)
        wait_tops(y0)
        # Let meguriwm finish placing the tiles before the fixture's windows close.
        time.sleep(SETTLE_S)
    except IpcError as error:
        check("the IPC conversation", False, str(error))
    except Abort as abort:
        check("the run went to the end", False, str(abort))
    except subprocess.TimeoutExpired as expired:
        check("the run went to the end", False, f"timed out: {expired}")
    finally:
        if sub:
            sub.close()
        for b in bars:
            if b["proc"].poll() is None:
                b["proc"].kill()
                b["proc"].wait(timeout=2)
        if fx and fx.poll() is None:
            fx.terminate()
            try:
                fx.wait(timeout=5)
            except subprocess.TimeoutExpired:
                fx.kill()
                fx.wait(timeout=2)
        if wm.poll() is None:
            wm.terminate()
            try:
                wm.wait(timeout=5)
                stopped = True
            except subprocess.TimeoutExpired:
                wm.kill()
                wm.wait(timeout=2)
                stopped = False
            # 143 is 128 + SIGTERM from a handler that exits; -SIGTERM is the default action.
            check("SIGTERM: meguriwm exits within 5 s with status 143 (or 0)",
                  stopped and wm.returncode in (0, 143, -signal.SIGTERM),
                  f"exit {wm.returncode}" if stopped else "killed after 5 s")
        else:
            check("meguriwm is still running at the end", False, f"exit {wm.returncode}")
        shutil.rmtree(sock_dir, ignore_errors=True)

    if args.log:
        args.log.write_text("\n".join(out.lines) + "\n")
    # meguriwm names the config it runs at start: not a warning.
    warnings = [f"meguriwm: {l}" for l in err.lines if l != f"meguriwm: config: {CONFIG}"]
    for i, b in enumerate(bars):
        for n, line in enumerate(b["err"].lines):
            allowed = (RELOAD_ERROR.search(line) and not FATAL_LINE.search(line)
                       and any(lo <= n < hi for lo, hi in b["expected"]))
            if BAD_LINE.search(line) and not allowed:
                warnings.append(f"meguribar #{i + 1}: {line}")
    check("no warnings or panics on stderr (but the expected Lua syntax error)", not warnings)

    failed = 0
    for name, ok, detail in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    for line in warnings:
        print(f"     stderr: {line}")
    print(f"socket {sock_path}; {len(bars)} bar run(s)")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
