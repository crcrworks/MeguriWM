#!/usr/bin/env python3
"""Run a test command with a temporary CGVirtualDisplay in the login session."""

import argparse
import os
import re
import select
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path


class Interrupted(Exception):
    def __init__(self, signum):
        self.signum = signum


def interrupt(signum, _frame):
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    raise Interrupted(signum)


def run_test(command, display_id):
    env = dict(os.environ, MEGURIWM_TEST_DISPLAY_ID=display_id)
    test = subprocess.Popen(command, env=env, start_new_session=True)
    try:
        status = test.wait()
        return 128 - status if status < 0 else status
    except Interrupted:
        # Let the harness close its fixture and WM before the display goes away.
        test.send_signal(signal.SIGINT)
        try:
            test.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass
        try:
            os.killpg(test.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        test.wait()
        raise


def wait_for_removal(helper, display_id):
    deadline = time.monotonic() + 5
    while True:
        online = subprocess.run([helper, display_id], timeout=5).returncode
        if online == 0:
            return True
        if online != 1:
            raise RuntimeError("could not read the online display list during cleanup")
        if time.monotonic() >= deadline:
            print(f"virtual display {display_id} is still online", file=sys.stderr)
            return False
        time.sleep(0.1)


SERVICE = "com.heisannn.meguriwm"


class Deferred:
    """Holds SIGINT and SIGTERM back until the block ends, so cleanup runs to the end."""

    def __enter__(self):
        self.signum = None
        self.old = {s: signal.signal(s, self.record) for s in (signal.SIGINT, signal.SIGTERM)}
        return self

    def record(self, signum, _frame):
        if self.signum is None:
            self.signum = signum

    def __exit__(self, kind, _value, _traceback):
        for s, handler in self.old.items():
            signal.signal(s, handler)
        if self.signum is not None and kind is None and self.old[self.signum] is interrupt:
            interrupt(self.signum, None)


def default_signals():
    # Ignored signals carry over exec: let the child be stopped with Ctrl-C again.
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    signal.signal(signal.SIGTERM, signal.SIG_DFL)


def loaded_agent():
    """The binary of the everyday meguriwm agent if launchd has it loaded. Running or
    waiting to start again, it would also move the fixture's windows and take the test
    display."""
    target = f"gui/{os.getuid()}/{SERVICE}"
    out = subprocess.run(["launchctl", "print", target], capture_output=True, text=True)
    if out.returncode != 0:
        return None
    program = re.search(r"^\tprogram = (.+)$", out.stdout, re.M)
    if program is None:
        raise RuntimeError(f"`launchctl print {target}` names no program")
    return program[1]


def stop_agent(program):
    print(f"stopping {SERVICE} for the test; it starts again afterwards",
          file=sys.stderr, flush=True)
    if subprocess.run([program, "service", "stop"], timeout=60).returncode != 0:
        raise RuntimeError(f"could not stop {SERVICE}")


def start_agent(program):
    # The agent's own binary: `service start` from another build would replace it.
    # No timeout: it may wait for the sudo password to inject the Dock bridge. Ctrl-C
    # there stops only the child, and this runner still says how to start it.
    old = {s: signal.signal(s, signal.SIG_IGN) for s in (signal.SIGINT, signal.SIGTERM)}
    try:
        started = subprocess.run([program, "service", "start"],
                                 preexec_fn=default_signals).returncode == 0
    except (OSError, subprocess.SubprocessError) as error:
        print(error, file=sys.stderr)
        started = False
    finally:
        for s, handler in old.items():
            signal.signal(s, handler)
    if not started:
        print(f"could not start {SERVICE} again; run `{program} service start`",
              file=sys.stderr)
    return started


def with_display(helper, command):
    display = subprocess.Popen([helper], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               text=True, start_new_session=True)
    display_id = None
    try:
        if not select.select([display.stdout], [], [], 15)[0]:
            raise RuntimeError("virtual display helper did not report readiness")
        line = display.stdout.readline().strip()
        if not line.isdecimal() or int(line) == 0:
            raise RuntimeError("virtual display helper could not create a display")
        display_id = line
        print(f"MeguriWM test display: {display_id}", file=sys.stderr, flush=True)
        status = run_test(command, display_id)
    finally:
        with Deferred():
            display.stdin.close()
            display.stdout.close()
            try:
                cleanup = display.wait(timeout=10)
            except subprocess.TimeoutExpired:
                display.kill()
                display.wait()
                raise RuntimeError("virtual display helper timed out during cleanup")
            if cleanup:
                print(f"virtual display helper exited with status {cleanup}", file=sys.stderr)
            removed = display_id is None or wait_for_removal(helper, display_id)
    return status or int(cleanup != 0 or not removed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", nargs=argparse.REMAINDER, help="test command and arguments")
    args = parser.parse_args()
    command = args.command
    if command[:1] == ["--"]:
        command = command[1:]
    if not command:
        parser.error("specify a test command after --")

    signal.signal(signal.SIGINT, interrupt)
    signal.signal(signal.SIGTERM, interrupt)
    source = Path(__file__).with_name("virtual_display.m")
    agent = None
    status = 1
    try:
        with tempfile.TemporaryDirectory(prefix="meguriwm-display-") as temp:
            helper = Path(temp) / "virtual-display"
            subprocess.run(
                ["xcrun", "clang", "-O2", "-fobjc-arc", "-Wall", "-Wextra", "-Werror",
                 source, "-framework", "Foundation", "-framework", "CoreGraphics", "-o", helper],
                check=True,
            )
            # Before the display appears, so the agent never lays out workspaces on it.
            agent = loaded_agent()
            if agent is not None:
                stop_agent(agent)
            status = with_display(helper, command)
    except Interrupted as error:
        status = 128 + error.signum
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        print(error, file=sys.stderr)
        status = 1
    finally:
        # Once the helper has exited, which removes the display (if it is still online,
        # wait_for_removal has failed the run). Also after a failed or interrupted stop,
        # which may have stopped it all the same.
        if agent is not None and not start_agent(agent):
            status = status or 1
    return status


if __name__ == "__main__":
    sys.exit(main())
