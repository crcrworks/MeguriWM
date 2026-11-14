#!/bin/sh
# Make the 3-3 evidence screenshots safe to keep in the repository.
# The originals are full-screen captures (3440x1440) that also show the user's own windows,
# menu bar and desktop. Everything is pixelated (blocks of about 67 px, not recoverable)
# except the rectangles that carry the evidence: the PoC fixture windows / their Mission
# Control thumbnails, the PoC icons in the cmd+tab switcher, and App Expose above the Dock.
# Rectangles are measured on a 1400 px wide preview and scaled to 3440 px here.
# usage: redact-screenshots.sh <dir with the ui-final PNGs> <output dir>
set -eu
SRC=$1
OUT=$2
mkdir -p "$OUT"
redact() { # name rect...   rect = x0,y0,x1,y1 in 1400x586 preview coordinates
    name=$1; shift
    tmp=$(mktemp -d)
    magick "$SRC/$name.png" -scale 1.5% -scale 3440x1440! "$tmp/base.png"
    for r in "$@"; do
        set -- $(echo "$r" | tr ',' ' ')
        x=$(( $1 * 3440 / 1400 )); y=$(( $2 * 3440 / 1400 ))
        w=$(( ($3 - $1) * 3440 / 1400 )); h=$(( ($4 - $2) * 3440 / 1400 ))
        magick "$tmp/base.png" \( "$SRC/$name.png" -crop "${w}x${h}+${x}+${y}" +repage \) -geometry "+${x}+${y}" -composite "$tmp/base.png"
    done
    magick "$tmp/base.png" -resize 1720x -strip -quality 78 "$OUT/$name.jpg"
    rm -r "$tmp"
}
# cmd+tab: returned PoC windows (if any) and the two PoC icons of the switcher.
redact offscreen-cmdtab 63,12,206,172 292,12,432,125 451,12,591,125 609,12,750,125 768,12,908,125 927,12,1067,125 1086,12,1226,125 450,258,577,330
redact system-alpha-cmdtab 60,58,207,172 450,258,577,330
redact order-out-cmdtab 60,58,207,172 450,258,577,330
redact combined-cmdtab 60,58,207,172 450,258,577,330
# Mission Control: the MeguriP3A / MeguriP3B window groups at the top left.
redact offscreen-mc 10,35,130,135 270,30,385,152
redact system-alpha-mc 10,40,130,150 270,110,385,152
redact order-out-mc 2,32,115,124
redact combined-mc 2,32,115,124
# App Expose shows only the PoC app over the wallpaper; only the Dock is pixelated.
redact offscreen-expose 0,0,1400,550
redact system-alpha-expose 0,0,1400,550
redact order-out-expose 0,0,1400,550
redact combined-expose 0,0,1400,550
