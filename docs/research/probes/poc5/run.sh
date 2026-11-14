#!/bin/sh
set -eu
P5_OUT=${1:-/tmp/mg-p5}
P5_RESULTS=${2:-"$(dirname "$0")/results-$(date +%Y%m%d-%H%M%S)"}
sh "$(dirname "$0")/build.sh" "$P5_OUT"
python3 "$(dirname "$0")/run.py" "$P5_OUT" "$P5_RESULTS" ${3:+"$3"}
python3 "$(dirname "$0")/summarize.py" "$P5_RESULTS"
