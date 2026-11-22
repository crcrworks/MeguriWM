#!/usr/bin/env python3
"""After (or instead of) run.py: check that nothing the probe did is left behind.

  python3 docs/research/probes/resize-clip/verify.py [RESULTS_DIR] [--stop]

Checks: Dock is alive; no probe fixture is running; the payload (if its socket is
there) answers and holds no session; every restore check in RESULTS_DIR passed.
--stop sends STOP (the payload restores, closes its socket and ends its thread) and
checks that the socket is gone. The dylib stays mapped in Dock until Dock restarts.
"""

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import probe as P  # noqa: E402


def pgrep(name):
    out = subprocess.run(["/usr/bin/pgrep", "-x", name], capture_output=True, text=True)
    return [int(p) for p in out.stdout.split()]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("results", nargs="?", type=Path)
    ap.add_argument("--socket", default=P.SOCKET)
    ap.add_argument("--stop", action="store_true")
    args = ap.parse_args()
    checks = []

    def check(what, ok, detail=""):
        checks.append((what, bool(ok), detail))

    dock = pgrep("Dock")
    check("Dock is running", len(dock) == 1, f"pids {dock}")
    fixtures = pgrep("meguri-clip-fixture")
    check("no probe fixture is running", not fixtures, f"pids {fixtures}")

    sock = Path(args.socket)
    if sock.exists():
        try:
            probe = P.Probe(args.socket)
            try:
                r = probe.call(P.PING)
                check("payload answers", True)
                check("payload runs in that Dock", r["dock_pid"] in dock, f"payload pid {r['dock_pid']}")
                check("payload holds no session", r["count"] == 0, f"count {r['count']}")
                if args.stop:
                    probe.call(P.STOP)
            finally:
                probe.close()
            if args.stop:
                deadline = time.monotonic() + 2
                while sock.exists() and time.monotonic() < deadline:
                    time.sleep(0.05)
                check("socket removed after STOP", not sock.exists())
        except (OSError, P.ProbeError) as e:
            check("payload answers", False, str(e))
    else:
        check("payload socket absent (not injected, or stopped)", True)

    if args.results:
        res = json.loads((args.results / "results.json").read_text())
        for n, t in res.get("tests", {}).items():
            restores = t.get("restored", []) + t.get("restored_after_error", [])
            bad = [c for c in restores if not c["ok"]]
            check(f"test {n}: every restore check passed", not bad,
                  f"{len(bad)} of {len(restores)} failed: {bad[:1]}")
            check(f"test {n}: no error", "error" not in t, t.get("error", ""))

    failed = 0
    for what, ok, detail in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {what}" + (f"  ({detail})" if detail and not ok else ""))
        failed += not ok
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
