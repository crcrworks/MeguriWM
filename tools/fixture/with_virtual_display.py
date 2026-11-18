#!/usr/bin/env python3
"""Run a test command with a temporary CGVirtualDisplay in the login session."""

import argparse
import os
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
    try:
        with tempfile.TemporaryDirectory(prefix="meguriwm-display-") as temp:
            helper = Path(temp) / "virtual-display"
            subprocess.run(
                ["xcrun", "clang", "-O2", "-fobjc-arc", "-Wall", "-Wextra", "-Werror",
                 source, "-framework", "Foundation", "-framework", "CoreGraphics", "-o", helper],
                check=True,
            )
            return with_display(helper, command)
    except Interrupted as error:
        return 128 + error.signum
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        print(error, file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
