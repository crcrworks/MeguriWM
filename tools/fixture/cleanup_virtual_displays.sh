#!/bin/sh
# Removes the display records macOS kept for old "MeguriWM Test Display" runs.
# Run with sudo, then reboot: WindowServer rebuilds its display plist on login.
set -eu

if [ "$(id -u)" -ne 0 ]; then
    echo "run with sudo" >&2
    exit 1
fi

profiles=/Library/ColorSync/Profiles/Displays
plist=/Library/Preferences/com.apple.windowserver.displays.plist
backup="${SUDO_HOME:-/Users/${SUDO_USER:-root}}/meguriwm-display-backup-$(date +%Y%m%d-%H%M%S)"

mkdir -p "$backup/icc"
find "$profiles" -maxdepth 1 -name 'MeguriWM Test Display*.icc' -exec mv {} "$backup/icc/" \;
echo "moved $(find "$backup/icc" -type f | wc -l | tr -d ' ') test display profiles to $backup/icc"

if [ -f "$plist" ]; then
    mv "$plist" "$backup/"
    echo "moved $plist to $backup/"
fi

# WindowServer restores the system plist from this per-user copy on login.
if [ -n "${SUDO_USER:-}" ]; then
    for user_plist in "/Users/$SUDO_USER"/Library/Preferences/ByHost/com.apple.windowserver.displays.*.plist; do
        [ -f "$user_plist" ] || continue
        mv "$user_plist" "$backup/"
        echo "moved $user_plist to $backup/"
    done
fi

# ColorSync's device registry keeps every test display too. Left in place it grows past 1MB and
# colorsync.displayservices re-parses it about every 1.3s, stalling frames on that period.
devices=/Library/Caches/ColorSync/com.apple.colorsync.devices
if [ -f "$devices" ]; then
    mv "$devices" "$backup/"
    echo "moved $devices to $backup/"
fi

[ -n "${SUDO_USER:-}" ] && chown -R "$SUDO_USER" "$backup"
killall colorsyncd colorsync.displayservices 2>/dev/null || true
echo "done; reboot now so WindowServer does not write the old display list back"
