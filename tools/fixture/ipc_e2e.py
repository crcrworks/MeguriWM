#!/usr/bin/env python3
"""End-to-end check of the external IPC socket against a real `meguriwm run`.

meguriwm runs on the test display's own visible frame (no --area) with --socket in a
short private directory under /tmp, and manages the fixture's windows only. Over the
socket, NDJSON as docs/design/ipc.md has it, the test checks:

  - hello: protocol 1, ready, an instance id, and the v1 capabilities;
  - subscribe("*", initial_state): the state holds the test display, and every event
    after it has a strictly greater seq than the one before;
  - fixture windows opening come as window.open, and query.state agrees with them and
    with where WindowServer shows them;
  - dispatch window.focus_id, focus {workspace}, and window.focus_id of a window on the
    workspace left: window.active, workspace.active, query.focused;
  - reserve.set of the top 44 pt of the test display: monitor.changed with
    effective_visible moved down 44 pt, the tiles' top edge 44 pt lower, and
    query.reserves naming this process; then the reserving connection closing without
    reserve.clear (as a bar crashing): monitor.changed back, the tiles back up;
  - `meguriwm msg --socket <path> state` printing that state;
  - `meguriwm msg reserve --hold` in a child process: query.reserves naming its pid,
    and the reservation gone once the child is killed with SIGKILL;
  - meguriwm leaving on SIGTERM: exit status 143 (or 0) and the socket unlinked.

Focusing a fixture window activates the fixture, which takes focus from the app you
are using. Other windows are never read but through `debug windows --redact`.

Needs the Dock bridge of this build: `meguriwm dock inject`.
Usage: tools/fixture/ipc_e2e.py [--log PATH]
Build first: cargo build && tools/fixture/build.sh
"""

import argparse
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from display import test_display
from tiling import (BUNDLE, CONFIG, FIXTURE, MEGURIWM, SETTLE_S, STATE, Lines, bounds,
                    debug_windows)

RESERVE_KEY = "e2e-bar"
RESERVE_TOP = 44.0
CLI_RESERVE_KEY = "cli-bar"
CLI_RESERVE_TOP = 20.0
CAPABILITIES = {"query", "dispatch", "subscribe", "reserve"}
# Events from outside the core: they reuse the latest core seq (ipc.md §6).
NON_CORE_EVENTS = {"keybinds.submap", "config.reloaded", "ipc.resync", "wm.shutdown"}
# Points two frames may differ by and still be the same.
TOLERANCE = 0.5
# How long an event or a tile move may take to come.
EVENT_S = 2.0
# Longest socket path to use: sun_path is 104 bytes with the NUL, and some tools
# want a little room.
SOCKET_MAX = 100


class IpcError(Exception):
    pass


class Abort(Exception):
    """Stops the run early; the checks made so far are still reported."""


class Ipc:
    """One connection: requests one at a time, and the event items pushed meanwhile,
    kept in the order they came."""

    def __init__(self, path, name):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(5)
        self.sock.connect(str(path))
        self.buf = b""
        self.next_id = 1
        self.events = []
        # Batches whose seq_from/seq_to do not match their events.
        self.bad_batches = []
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

    def _batch(self, msg):
        items = msg.get("events") or []
        if (not items or msg.get("seq_from") != items[0].get("seq")
                or msg.get("seq_to") != items[-1].get("seq")):
            self.bad_batches.append(msg)
        self.events.extend(items)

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
                self._batch(msg)
                continue
            if msg.get("id") != rid:
                raise IpcError(f"{op}: answered id {msg.get('id')!r}, sent {rid}")
            if not msg["ok"]:
                raise IpcError(f"{op}: {msg.get('error')}")
            return msg.get("data")

    def wait_event(self, test, timeout=EVENT_S, after=0):
        """The first event item from index `after` on that passes `test`, reading more
        as needed; None if none comes in `timeout`."""
        deadline = time.monotonic() + timeout
        i = after
        while True:
            while i < len(self.events):
                if test(self.events[i]):
                    return self.events[i]
                i += 1
            try:
                msg = self._read(deadline)
            except TimeoutError:
                return None
            if "ok" in msg:
                raise IpcError(f"unsolicited response {msg.get('id')!r}")
            self._batch(msg)

    def close(self):
        self.sock.close()


def near(a, b):
    return abs(a - b) <= TOLERANCE


def same_rect(a, b):
    return all(near(a[k], b[k]) for k in ("x", "y", "w", "h"))


def rect(r):
    return f"({r['x']},{r['y']} {r['w']}x{r['h']})"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    for path in (MEGURIWM, FIXTURE):
        if not path.exists():
            sys.exit(f"missing {path}; run `cargo build` and tools/fixture/build.sh")

    (bx, by, bw, bh), (vx, vy, vw, vh) = test_display(debug_windows())
    sock_dir = Path(tempfile.mkdtemp(dir="/tmp", prefix="mgipc-"))
    sock_path = sock_dir / "ipc.sock"
    if len(os.fsencode(sock_path)) > SOCKET_MAX:
        sys.exit(f"socket path {sock_path} is longer than {SOCKET_MAX} bytes")
    pointer = (vx + vw - 2, vy + vh - 2)
    wm = subprocess.Popen(
        [MEGURIWM, "run", "--manage", BUNDLE, "--socket", str(sock_path),
         "--pointer", ",".join(map(str, pointer)),
         "--config", str(CONFIG), "--state", str(STATE), "--no-restore",
         "--no-keys", "--no-animations", "--redact"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = Lines(wm.stdout), Lines(wm.stderr)
    checks = []

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))
        return bool(ok)

    fx = fx_out = None
    sub = bar = None
    wid = {}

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

    def wait_top(name, want):
        deadline = time.monotonic() + EVENT_S
        while True:
            top = top_of(name)
            if top is not None and near(top, want):
                return top
            if time.monotonic() >= deadline:
                return top
            time.sleep(0.02)

    def window(state, w):
        return next((x for x in state["windows"] if x["id"] == w), None)

    try:
        if not out.wait_for(r"^synced after", 15):
            raise Abort("run did not sync within 15 s: " + " | ".join(err.lines))

        # 1. hello.
        sub = connect("ipc_e2e")
        hello = sub.hello
        check("hello: protocol 1, a ready flag, an instance id, the v1 capabilities",
              hello.get("protocol") == 1 and isinstance(hello.get("ready"), bool)
              and isinstance(hello.get("instance"), str) and hello["instance"]
              and set(hello.get("capabilities") or []) >= CAPABILITIES
              and hello.get("pid") == wm.pid,
              json.dumps(hello))

        # 2. subscribe with the initial state.
        subscribed = sub.request("subscribe", events=["*"], initial_state=True)
        base_seq = subscribed.get("seq")
        state = subscribed.get("state") or {}
        check("subscribe: a seq and the state at it",
              isinstance(base_seq, int) and state.get("seq") == base_seq,
              f"seq {base_seq!r}, state seq {state.get('seq')!r}")
        # Events before this index are not checked against base_seq.
        base_index = 0
        if subscribed.get("ready") is False:
            # Not synced yet when subscribing: the full state follows as state.reset.
            ev = sub.wait_event(lambda e: e["event"] == "state.reset", timeout=15)
            if not check("subscribe while not ready: state.reset follows with the state",
                         ev and ev["data"].get("ready") is True
                         and ev["data"].get("seq") == ev["seq"],
                         json.dumps(ev and {k: ev["data"].get(k) for k in ("ready", "seq")})):
                raise Abort("no usable state.reset; stopping")
            state = ev["data"]
            base_seq = ev["seq"]
            base_index = sub.events.index(ev) + 1
        test_bounds = {"x": bx, "y": by, "w": bw, "h": bh}
        monitor = next((m for m in state.get("monitors", [])
                        if same_rect(m["bounds"], test_bounds)), None)
        if not check("subscribe: the state holds the test display", monitor,
                     f"no monitor at {rect(test_bounds)}"):
            raise Abort("no test display in the state; stopping")
        uuid, home = monitor["uuid"], monitor["shown"]
        visible = monitor["visible"]
        check("the test display has no IPC reservation yet",
              same_rect(monitor["effective_visible"], visible),
              f"effective {rect(monitor['effective_visible'])}, visible {rect(visible)}")
        shown = {m["shown"] for m in state["monitors"]}
        other = next((ws for ws in ["2", *map(str, range(1, 11))]
                      if ws not in shown and ws != home), None)
        if other is None:
            raise Abort("every workspace is shown on some display; stopping")

        # Focus the test display so newly opened fixture windows arrive on it.
        sub.request("dispatch", name="focus", args={"monitor": uuid}, wait=True)

        # 3. Fixture windows open.
        fx = subprocess.Popen([FIXTURE, "--scenario", "commands"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
        fx_out = Lines(fx.stdout)
        if not fx_out.wait_for(r"pid=(\d+)", 5):
            raise Abort("the fixture did not start")
        for name in "AB":
            mark, events = len(fx_out.lines), len(sub.events)
            send(f"open {name}")
            m = fx_out.wait_for(rf" create {name} wid=(\d+) ", 3, mark)
            if not m:
                raise Abort(f"fixture window {name} did not open")
            wid[name] = int(m[1])
            ev = sub.wait_event(lambda e, w=wid[name]: e["event"] == "window.open"
                                and e["data"]["window"]["id"] == w, after=events)
            check(f"window.open for {name}, on workspace {home} of the test display",
                  ev and ev["data"]["window"]["workspace"] == home
                  and ev["data"]["window"]["monitor"] == uuid,
                  json.dumps(ev["data"]) if ev else "no event")
        time.sleep(SETTLE_S)
        state = sub.request("query.state")
        last_seq = sub.events[-1]["seq"] if sub.events else base_seq
        check("query.state is at least as new as the events read",
              state["seq"] >= last_seq, f"state seq {state['seq']}, last event {last_seq}")
        for name, w in wid.items():
            got = window(state, w)
            real = bounds(w)
            check(f"query.state has {name} on workspace {home} where WindowServer shows it",
                  got and got["workspace"] == home and got["monitor"] == uuid
                  and real is not None
                  and same_rect(got["frame"], dict(zip("xywh", real))),
                  f"{got and rect(got['frame'])} vs {real}")

        # Focus B first, so the test display is the focused one.
        mark = len(sub.events)
        sub.request("dispatch", name="window.focus_id", args={"id": wid["B"]}, wait=True)
        ev = sub.wait_event(lambda e: e["event"] == "window.active"
                            and (e["data"]["window"] or {}).get("id") == wid["B"], after=mark)
        check("window.focus_id B: window.active for B", ev)

        # 4. Switch the test display to another workspace.
        mark = len(sub.events)
        done = sub.request("dispatch", name="focus", args={"workspace": other}, wait=True)
        check(f"focus workspace {other}: dispatch waits for the effect",
              isinstance(done, dict) and "effect" in done and done.get("seq", 0) > base_seq,
              json.dumps(done))
        ev = sub.wait_event(lambda e: e["event"] == "workspace.active"
                            and e["data"]["workspace"] == other, after=mark)
        check(f"focus workspace {other}: workspace.active on the test display",
              ev and ev["data"]["monitor"] == uuid, json.dumps(ev and ev["data"]))
        focused = sub.request("query.focused")
        check(f"focus workspace {other}: query.focused names it",
              focused.get("workspace") == other and focused.get("monitor") == uuid,
              f"workspace {focused.get('workspace')!r}, monitor {focused.get('monitor')!r}")

        # 5. Focus a window of the workspace left: it comes back.
        mark = len(sub.events)
        sub.request("dispatch", name="window.focus_id", args={"id": wid["A"]}, wait=True)
        ev = sub.wait_event(lambda e: e["event"] == "workspace.active"
                            and e["data"]["workspace"] == home, after=mark)
        check(f"window.focus_id A: workspace.active back to {home}",
              ev and ev["data"]["monitor"] == uuid, json.dumps(ev and ev["data"]))
        ev = sub.wait_event(lambda e: e["event"] == "window.active"
                            and (e["data"]["window"] or {}).get("id") == wid["A"], after=mark)
        check("window.focus_id A: window.active for A", ev)
        focused = sub.request("query.focused")
        check("window.focus_id A: query.focused names A and its workspace",
              (focused.get("window") or {}).get("id") == wid["A"]
              and focused.get("workspace") == home,
              f"window {(focused.get('window') or {}).get('id')!r}, "
              f"workspace {focused.get('workspace')!r}")

        # 6. Reserve the top of the test display.
        time.sleep(SETTLE_S)
        tops = {n: top_of(n) for n in wid}
        bar = connect("ipc_e2e-bar")
        mark = len(sub.events)
        entry = {"monitor": uuid, "anchor": "visible",
                 "insets": {"top": RESERVE_TOP, "right": 0.0, "bottom": 0.0, "left": 0.0}}
        bar.request("reserve.set", key=RESERVE_KEY, entries=[entry])
        ev = sub.wait_event(lambda e: e["event"] == "monitor.changed"
                            and e["data"]["monitor"]["uuid"] == uuid, after=mark)
        changed = ev and ev["data"]["monitor"]
        check(f"reserve.set: monitor.changed with effective_visible {RESERVE_TOP:g} pt lower",
              changed and near(changed["effective_visible"]["y"],
                               changed["visible"]["y"] + RESERVE_TOP)
              and near(changed["effective_visible"]["h"],
                       changed["visible"]["h"] - RESERVE_TOP),
              f"visible {rect(changed['visible'])}, effective "
              f"{rect(changed['effective_visible'])}" if changed else "no event")
        for name in wid:
            want = (tops[name] or 0) + RESERVE_TOP
            got = wait_top(name, want)
            check(f"reserve.set: {name}'s top edge goes down {RESERVE_TOP:g} pt",
                  tops[name] is not None and got is not None and near(got, want),
                  f"{tops[name]} -> {got}, want {want}")

        # 7. query.reserves names the reservation and this process.
        reserves = sub.request("query.reserves")["reserves"]
        mine = [r for r in reserves if r["key"] == RESERVE_KEY]
        check("query.reserves: the reservation, with this process and client",
              len(mine) == 1 and mine[0]["pid"] == os.getpid()
              and mine[0]["client"] == "ipc_e2e-bar"
              and mine[0]["entries"][0]["monitor"] == uuid
              and near(mine[0]["entries"][0]["insets"]["top"], RESERVE_TOP),
              json.dumps(mine))

        # 8. The reserving connection goes without reserve.clear.
        mark = len(sub.events)
        bar.close()
        bar = None
        ev = sub.wait_event(lambda e: e["event"] == "monitor.changed"
                            and e["data"]["monitor"]["uuid"] == uuid, after=mark)
        changed = ev and ev["data"]["monitor"]
        check("closing the reserving connection: monitor.changed with the visible frame back",
              changed and same_rect(changed["effective_visible"], changed["visible"]),
              f"visible {rect(changed['visible'])}, effective "
              f"{rect(changed['effective_visible'])}" if changed else "no event")
        for name in wid:
            got = wait_top(name, tops[name] or 0)
            check(f"closing the reserving connection: {name}'s top edge goes back up",
                  tops[name] is not None and got is not None and near(got, tops[name]),
                  f"{got}, want {tops[name]}")
        reserves = sub.request("query.reserves")["reserves"]
        check("closing the reserving connection: query.reserves no longer has it",
              not [r for r in reserves if r["key"] == RESERVE_KEY], json.dumps(reserves))

        # 9. The CLI.
        msg = subprocess.run([MEGURIWM, "msg", "--socket", str(sock_path), "state"],
                             capture_output=True, text=True, timeout=10)
        try:
            printed = json.loads(msg.stdout)
        except ValueError:
            printed = None
        check("meguriwm msg state: exits 0 and prints the state with the test display",
              msg.returncode == 0 and printed
              and any(m.get("uuid") == uuid for m in printed.get("monitors", [])),
              f"exit {msg.returncode}, stderr {msg.stderr.strip()!r}")

        # 10. A CLI reservation held by a child process, which then dies hard.
        holder = subprocess.Popen(
            [MEGURIWM, "msg", "--socket", str(sock_path), "reserve", "--key", CLI_RESERVE_KEY,
             "--monitor", uuid, "--top", f"{CLI_RESERVE_TOP:g}", "--hold"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
            text=True)
        try:
            deadline = time.monotonic() + EVENT_S
            held = []
            while not held and time.monotonic() < deadline and holder.poll() is None:
                reserves = sub.request("query.reserves")["reserves"]
                held = [r for r in reserves if r["key"] == CLI_RESERVE_KEY]
                if not held:
                    time.sleep(0.05)
            check("meguriwm msg reserve --hold: query.reserves names the child's pid",
                  len(held) == 1 and held[0]["pid"] == holder.pid
                  and held[0]["client"] == "meguriwm-msg"
                  and near(held[0]["entries"][0]["insets"]["top"], CLI_RESERVE_TOP),
                  f"child {holder.pid} (exit {holder.poll()}), {json.dumps(held)}")
            holder.send_signal(signal.SIGKILL)
            holder.wait(timeout=5)
            deadline = time.monotonic() + EVENT_S
            while True:
                reserves = sub.request("query.reserves")["reserves"]
                held = [r for r in reserves if r["key"] == CLI_RESERVE_KEY]
                if not held or time.monotonic() >= deadline:
                    break
                time.sleep(0.05)
            check("SIGKILL of the reserve --hold child: the reservation is gone",
                  not held, json.dumps(held))
            # Let the relayout after releasing the CLI reservation finish before
            # tearing down the fixture, so AX does not race a dying app.
            for name in wid:
                wait_top(name, tops[name] or 0)
            time.sleep(SETTLE_S)
        finally:
            if holder.poll() is None:
                holder.kill()
                holder.wait(timeout=2)

        seqs = [e["seq"] for e in sub.events[base_index:]
                if e["event"] not in NON_CORE_EVENTS]
        check("every core event's seq is greater than the subscribe seq and the one before",
              seqs and seqs[0] > base_seq and all(a < b for a, b in zip(seqs, seqs[1:])),
              f"subscribe seq {base_seq}, events {seqs}")
        check("every batch's seq_from and seq_to match its events", not sub.bad_batches,
              json.dumps(sub.bad_batches[:3]))
    except IpcError as error:
        check("the IPC conversation", False, str(error))
    except Abort as abort:
        check("the run went to the end", False, str(abort))
    finally:
        for conn in (bar, sub):
            if conn:
                conn.close()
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
            check("SIGTERM: the socket is unlinked", not sock_path.exists(), str(sock_path))
        else:
            check("meguriwm is still running at the end", False, f"exit {wm.returncode}")
        shutil.rmtree(sock_dir, ignore_errors=True)

    if args.log:
        args.log.write_text("\n".join(out.lines) + "\n")
    # meguriwm names the config it runs at start: not a warning.
    warnings = [l for l in err.lines if l != f"meguriwm: config: {CONFIG}"]
    check("no warnings on stderr", not warnings)

    failed = 0
    for name, ok, detail in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    for line in warnings:
        print(f"     stderr: {line}")
    print(f"socket {sock_path}; {len(sub.events) if sub else 0} events read")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
