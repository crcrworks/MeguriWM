#!/bin/sh
# Reversible PoC only. No installation, defaults write, or yabai startup.
set -eu
cd "$(dirname "$0")"
POC_DIR=$(pwd)
POC_RUNTIME=${1:-/tmp/mg-p1}
POC_RESULTS=${2:-"$POC_DIR/results-$(date +%Y%m%d-%H%M%S)"}
POC_SOCKET="/tmp/meguri-poc1-$(id -u).sock"
POC_FIXTURE_PID=
POC_INJECTED=0
POC_DOCK_PID=$(pgrep -x Dock)
if pgrep -f '(^|/)(yabai|skhd|AeroSpace|amethyst|glide)( |$)' >/dev/null; then
    echo 'A competing WM is running. Stop it before this PoC.' >&2; exit 1
fi
csrutil status | rg -q 'disabled'
nvram boot-args | rg -q -- '-arm64e_preview_abi'
if test -S "$POC_SOCKET"; then echo "Existing PoC socket: $POC_SOCKET; finish that session first." >&2; exit 1; fi
mkdir -p "$POC_RUNTIME" "$POC_RESULTS"
POC_RUNTIME=$(cd "$POC_RUNTIME" && pwd)
POC_RESULTS=$(cd "$POC_RESULTS" && pwd)
cleanup() {
    set +e
    python3 - "$POC_SOCKET" <<'PY'
import socket,sys
from operations import exchange
try:
    s=socket.socket(socket.AF_UNIX);s.settimeout(1);s.connect(sys.argv[1]);exchange(s,5);s.close()
except (OSError,RuntimeError):pass
PY
    if test -n "$POC_FIXTURE_PID"; then kill -TERM "$POC_FIXTURE_PID" 2>/dev/null; wait "$POC_FIXTURE_PID" 2>/dev/null; fi
    if test "$POC_INJECTED" = 1 && test "$(pgrep -x Dock)" = "$POC_DOCK_PID"; then
        kill -TERM "$POC_DOCK_PID"
        for i in $(seq 1 50); do
            POC_NEW_DOCK=$(pgrep -x Dock)
            if test -n "$POC_NEW_DOCK" && test "$POC_NEW_DOCK" != "$POC_DOCK_PID"; then break; fi
            sleep .1
        done
        printf 'old_dock=%s clean_dock=%s\n' "$POC_DOCK_PID" "${POC_NEW_DOCK:-missing}" > "$POC_RESULTS/cleanup.txt"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM
sh build.sh "$POC_RUNTIME"
{ date; sw_vers; uname -m; csrutil status; nvram boot-args; sysctl kern.boottime; } > "$POC_RESULTS/environment.txt"
sudo "$POC_RUNTIME/loader" "$POC_RUNTIME/payload.dylib"
POC_INJECTED=1
fresh_fixture() {
    if test -n "$POC_FIXTURE_PID"; then kill -TERM "$POC_FIXTURE_PID"; wait "$POC_FIXTURE_PID"; fi
    rm -f "$POC_RUNTIME/windows.json"
    "$POC_RUNTIME/fixture" "$POC_RUNTIME" > "$POC_RESULTS/fixture.log" 2>&1 &
    POC_FIXTURE_PID=$!
    for i in $(seq 1 100); do if test -f "$POC_RUNTIME/windows.json"; then return; fi; sleep .02; done
    echo 'Fixture did not start' >&2; exit 1
}
fresh_fixture
python3 operations.py "$POC_RUNTIME" "$POC_RESULTS/operations" > "$POC_RESULTS/operations.log"
cp "$POC_RUNTIME/windows.json" "$POC_RESULTS/operations/windows.json"
cp "$POC_RUNTIME/clicks.csv" "$POC_RESULTS/operations/clicks.csv"
python3 verify.py "$POC_RUNTIME" "$POC_RESULTS/operations/restore-verification.json"
python3 supplemental.py "$POC_RUNTIME" "$POC_RESULTS/supplemental"
fresh_fixture
python3 validate-methods.py "$POC_RUNTIME" "$POC_RESULTS/method-validation"
python3 benchmark.py "$POC_RUNTIME" "$POC_RESULTS/benchmark" > "$POC_RESULTS/benchmark.log"
python3 summarize.py "$POC_RESULTS/benchmark"
python3 disconnect-test.py "$POC_RUNTIME" "$POC_RESULTS/disconnect-restoration.json"
python3 verify.py "$POC_RUNTIME" "$POC_RESULTS/final-restore-verification.json"
echo "Results: $POC_RESULTS"
