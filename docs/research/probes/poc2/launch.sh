#!/bin/sh
# PoC 2: launch one fresh, isolated instance per app type (temporary profiles; no user
# windows are touched). Prints "label:pid" for axlat and writes pids to $1/pids.txt.
# usage: launch.sh <tmpdir>
set -eu
T=$1; mkdir -p "$T"
: > "$T/pids.txt"
main_pid() { # newest process whose command line contains $1, excluding helpers / content processes
    for i in $(seq 1 150); do
        p=$(/usr/bin/pgrep -n -f -- "$1" 2>/dev/null | while read -r q; do c=$(/bin/ps -o command= -p "$q"); case "$c" in *--type=*|*-contentproc*|*Helper*) ;; *) echo "$q";; esac; done | head -1)
        if test -n "$p"; then echo "$p"; return; fi; sleep .1
    done
    echo 0
}
: > "$T/empty.txt"
/usr/bin/open -na TextEdit "$T/empty.txt"
echo "cocoa-textedit:$(main_pid 'TextEdit.app/Contents/MacOS/TextEdit')" >> "$T/pids.txt"
/usr/bin/open -na "Visual Studio Code - Insiders" --args --user-data-dir "$T/vsc" --extensions-dir "$T/vsce" --disable-extensions --new-window --skip-welcome --skip-release-notes
echo "electron-vscode:$(main_pid "user-data-dir $T/vsc")" >> "$T/pids.txt"
/usr/bin/open -na "Google Chrome" --args --user-data-dir="$T/chrome" --no-first-run --no-default-browser-check about:blank
echo "chromium-chrome:$(main_pid "user-data-dir=$T/chrome")" >> "$T/pids.txt"
mkdir -p "$T/ff"
/usr/bin/open -na "Firefox Developer Edition" --args -no-remote -new-instance -profile "$T/ff" about:blank
echo "firefox-devedition:$(main_pid "profile $T/ff")" >> "$T/pids.txt"
/usr/bin/java "$(dirname "$0")/AxTest.java" > "$T/java.log" 2>&1 &
echo "java-swing:$!" >> "$T/pids.txt"
/usr/bin/open -na Alacritty --args --title "Meguri PoC2 Alacritty"
echo "gpu-alacritty:$(main_pid 'Alacritty.app/Contents/MacOS/alacritty')" >> "$T/pids.txt"
cat "$T/pids.txt"
