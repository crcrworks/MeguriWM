#pragma once
// The rects of a clip region with rounded corners and the translation of a shifted window,
// shared by the payload and the test host (which checks them without SkyLight).
#include "protocol.h"
#include <CoreGraphics/CGAffineTransform.h>
#include <CoreGraphics/CGGeometry.h>
#include <stdbool.h>
#include <math.h>

// To the nearest device pixel: WindowServer widens a fractional rect to the pixels it
// touches, so a step left fractional would come out a pixel wider.
static inline double mg_clip_snap(double v, double scale) { return round(v * scale) / scale; }

// `v` to the nearest pixel, kept within `low` and `high` whatever the rounding.
static inline double mg_clip_edge(double v, double scale, double low, double high) {
    return fmin(fmax(mg_clip_snap(v, scale), low), high);
}

// How far from the side the corner cuts row `i` of `n` (rows of r / n from the corner's
// flat edge), measured at the row's middle.
static inline double mg_clip_inset(double r, uint32_t n, uint32_t i) {
    double d = r - (i + 0.5) * (r / n);
    return r - sqrt(fmax(r * r - d * d, 0));
}

// A row from `top` to `bottom` cut by `left` and `right` from the sides; nothing if it has
// no area. Snaps the non-negative offsets so negative origins stay symmetric.
static inline uint32_t mg_clip_row(CGRect clip, double scale, double left, double right,
                                   double top, double bottom, CGRect *out) {
    double half = clip.size.width / 2.0;
    double l = clip.origin.x + fmin(fmax(mg_clip_snap(left, scale), 0.0), half);
    double r = clip.origin.x + clip.size.width - fmin(fmax(mg_clip_snap(right, scale), 0.0), half);
    if (!(r > l && bottom > top))
        return 0;
    *out = CGRectMake(l, top, r - l, bottom - top);
    return 1;
}

// The rects for `clip` (w, h > 0) with corners of `radius`, in steps of 1 / `scale` points.
// `clip` is first widened to whole pixels, as WindowServer would show it, so every edge is
// a whole pixel, rounded corners or not. A radius of 0 or less, or every corner in `square`
// (MG_CLIP_SQUARE_*), is that rect alone. Otherwise n rows per rounded side,
// n = min(ceil(r * scale), MG_CLIP_MAX_ROWS), with a square corner leaving its side of the
// row uncut, then the middle, then the bottom rows mirrored; a side with both corners square
// has no rows of its own. Returns how many (0 should not happen, but leaves the caller to
// send `clip` itself).
static inline uint32_t mg_clip_rects_cornered(CGRect clip, double radius, double scale,
                                              uint32_t square,
                                              CGRect out[MG_CLIP_MAX_RECTS]) {
    // Off by a rounding error is still on the pixel.
    const double slack = 1e-6;
    double x = floor(clip.origin.x * scale + slack) / scale;
    double y = floor(clip.origin.y * scale + slack) / scale;
    double w = ceil((clip.origin.x + clip.size.width) * scale - slack) / scale - x;
    double h = ceil((clip.origin.y + clip.size.height) * scale - slack) / scale - y;
    clip = CGRectMake(x, y, w, h);
    square &= MG_CLIP_SQUARE;
    if (!(radius > 0) || square == MG_CLIP_SQUARE) {
        out[0] = clip;
        return 1;
    }
    double r = fmin(radius, fmin(w, h) / 2);
    uint32_t n = (uint32_t)fmin(ceil(r * scale), MG_CLIP_MAX_ROWS), count = 0;
    double row = r / n, top = y, bottom = y + h;
    bool tl = !(square & MG_CLIP_SQUARE_TL), tr = !(square & MG_CLIP_SQUARE_TR),
         bl = !(square & MG_CLIP_SQUARE_BL), br = !(square & MG_CLIP_SQUARE_BR);
    // Mirror non-negative offsets from top and bottom so fractional radii and negative
    // origins stay vertically symmetric.
    double half_h = floor(h * scale / 2.0 + slack) / scale;
    double mid_off = mg_clip_edge(r, scale, 0.0, half_h);
    double middle_top = (tl || tr) ? top + mid_off : top;
    double middle_bottom = (bl || br) ? bottom - mid_off : bottom;
    for (uint32_t i = 0; (tl || tr) && i < n; i++) {
        double from_off = i ? mg_clip_edge(i * row, scale, 0.0, mid_off) : 0.0;
        double to_off = i + 1 < n ? mg_clip_edge((i + 1) * row, scale, 0.0, mid_off) : mid_off;
        double inset = mg_clip_inset(r, n, i);
        count += mg_clip_row(clip, scale, tl ? inset : 0.0, tr ? inset : 0.0, top + from_off,
                             top + to_off, out + count);
    }
    count += mg_clip_row(clip, scale, 0.0, 0.0, middle_top, middle_bottom, out + count);
    // Bottom up from the middle, so the rects stay in order from the top.
    for (uint32_t i = n; (bl || br) && i-- > 0;) {
        double from_off = i ? mg_clip_edge(i * row, scale, 0.0, mid_off) : 0.0;
        double to_off = i + 1 < n ? mg_clip_edge((i + 1) * row, scale, 0.0, mid_off) : mid_off;
        double inset = mg_clip_inset(r, n, i);
        count += mg_clip_row(clip, scale, bl ? inset : 0.0, br ? inset : 0.0, bottom - to_off,
                             bottom - from_off, out + count);
    }
    return count;
}

// As mg_clip_rects_cornered with every corner rounded.
static inline uint32_t mg_clip_rects(CGRect clip, double radius, double scale,
                                     CGRect out[MG_CLIP_MAX_RECTS]) {
    return mg_clip_rects_cornered(clip, radius, scale, 0, out);
}

// The visual rect `v` (x, y, w, h) shown by a translation alone, the window (bounds `b`) at
// its own size against the anchored sides. On an axis `anchor` names with MG_FILL_X or
// MG_FILL_Y (only when `fill`), a window smaller than `v` is stretched to it instead.
static inline CGAffineTransform mg_translated_transform(CGRect b, const double v[4],
                                                        uint32_t anchor, bool fill) {
    double bw = b.size.width, bh = b.size.height, sx = 1, sy = 1, x0, y0;
    if (fill && (anchor & MG_FILL_X) && bw < v[2]) {
        sx = bw / v[2];
        x0 = v[0];
    } else
        x0 = (anchor & MG_ANCHOR_RIGHT) ? v[0] + v[2] - bw : v[0];
    if (fill && (anchor & MG_FILL_Y) && bh < v[3]) {
        sy = bh / v[3];
        y0 = v[1];
    } else
        y0 = (anchor & MG_ANCHOR_BOTTOM) ? v[1] + v[3] - bh : v[1];
    return (CGAffineTransform){sx, 0, 0, sy, -x0 * sx, -y0 * sy};
}
