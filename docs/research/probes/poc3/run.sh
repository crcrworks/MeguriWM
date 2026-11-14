#!/bin/sh
set -eu
P3_OUT=${1:-/tmp/mg-p3}
P3_RESULTS=${2:-"$(dirname "$0")/results-$(date +%Y%m%d-%H%M%S)"}
sh "$(dirname "$0")/build.sh" "$P3_OUT"
sudo "$P3_OUT/loader" "$P3_OUT/payload.dylib"
python3 "$(dirname "$0")/run.py" "$P3_OUT" "$P3_RESULTS"
python3 "$(dirname "$0")/summarize.py" "$P3_RESULTS"
