"""Pixelate everything except the PoC fixture windows in the PoC 1 region captures.

The captures (`screencapture -R`, 450x360 or 470x370 points at scale 1) also show the
verifier's own windows around the fixture. Each image keeps only the rectangle of fixture
windows 0/1 (or the moved target window), slightly padded so window shadows stay visible;
the rest is pixelated into ~12 px blocks (text is not recoverable). Same file name and
format, so existing links keep working. Originals must be moved out of the repository first.
usage: python3 redact-screenshots.py <original dir root> <results dir root>
  e.g. python3 redact-screenshots.py ~/Pictures/MeguriWM-poc1-originals-20261114 results-20261114
"""
import pathlib, subprocess, sys

# Capture regions (global points) used by operations.py / supplemental.py / validate-methods.py.
DEFAULT = (140, 130)
MOVED = {'03-move-no-reassociate': (190, 570), '03-move-reassociate': (190, 570)}
SHADOW = {'06-shadow-baseline', '06-no-shadow', '10-shadow-baseline', '10-shadow-properties',
          'owner-stopped-move', 'shadow-baseline', 'shadow-active-inactive-keys'}
BASE_WINDOW = (160, 148, 500, 420)    # fixture windows 0 / 1 (340x272)
MOVED_WINDOW = (220, 600, 560, 872)   # target moved to (220, 600)
PAD = 10                              # shadow captures only: keep the near shadow / rim
# Per-image overrides found by inspecting the contact sheet: crop-local (x0, y0, x1, y1).
# In these supplemental captures the fixture windows were not at the PoC 1 layout position,
# so only the visible part of the fixture window is kept.
OVERRIDES = {
    'primary-baseline': (0, 0, 206, 192),
    'owner-resumed-restored': (0, 0, 206, 192),
    'owner-stopped-move': (0, 0, 224, 180),
    'shadow-baseline': (0, 0, 224, 180),
    'shadow-active-inactive-keys': (0, 0, 224, 180),
}


def keep_rect(stem):
    if stem in OVERRIDES:
        return OVERRIDES[stem]
    pad = 0
    if stem in MOVED:
        origin, win = MOVED[stem], MOVED_WINDOW
    elif stem in SHADOW:
        origin, win, pad = (180, 560), MOVED_WINDOW, PAD
    else:
        origin, win = DEFAULT, BASE_WINDOW
    x0, y0 = win[0] - origin[0] - pad, win[1] - origin[1] - pad
    x1, y1 = win[2] - origin[0] + pad, win[3] - origin[1] + pad
    return max(x0, 0), max(y0, 0), x1, y1


def main():
    src_root, dst_root = pathlib.Path(sys.argv[1]).expanduser(), pathlib.Path(sys.argv[2])
    for src in sorted(src_root.rglob('*.png')):
        rel = src.relative_to(src_root)
        if rel.parts[0].startswith('attempt'):
            continue  # failed attempts are not evidence; they stay outside the repository
        dst = dst_root / rel
        x0, y0, x1, y1 = keep_rect(src.stem)
        w, h = subprocess.check_output(['magick', 'identify', '-format', '%w %h', str(src)], text=True).split()
        x1, y1 = min(x1, int(w)), min(y1, int(h))
        dst.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(['magick', str(src), '(', '+clone', '-scale', '8%', '-scale', f'{w}x{h}!', ')',
                        '(', str(src), '-crop', f'{x1 - x0}x{y1 - y0}+{x0}+{y0}', '+repage', ')',
                        '-delete', '0', '-geometry', f'+{x0}+{y0}', '-composite', '-strip', str(dst)], check=True)
        print(rel, (x0, y0, x1, y1))


if __name__ == '__main__':
    main()
