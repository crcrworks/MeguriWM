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

// A row from `top` to `bottom` cut symmetrically by `inset` on both sides; nothing if it
// has no area. Snaps the non-negative offset so negative origins stay symmetric.
static inline uint32_t mg_clip_row(CGRect clip, double scale, double inset, double top,
                                   double bottom, CGRect *out) {
    double ins = fmin(fmax(mg_clip_snap(inset, scale), 0.0), clip.size.width / 2.0);
    double left = clip.origin.x + ins;
    double right = clip.origin.x + clip.size.width - ins;
    if (!(right > left && bottom > top))
        return 0;
    *out = CGRectMake(left, top, right - left, bottom - top);
    return 1;
}

// The rects for `clip` (w, h > 0) with corners of `radius`, in steps of 1 / `scale` points:
// n rows per corner, n = min(ceil(r * scale), MG_CLIP_MAX_ROWS), then the middle, then the
// bottom rows mirrored. A radius of 0 or less is `clip` itself. Otherwise `clip` is first
// widened to whole pixels, as WindowServer would show it, and every edge is a whole pixel.
// Returns how many (0 should not happen, but leaves the caller to send `clip` itself).
static inline uint32_t mg_clip_rects(CGRect clip, double radius, double scale,
                                     CGRect out[MG_CLIP_MAX_RECTS]) {
    if (!(radius > 0)) {
        out[0] = clip;
        return 1;
    }
    // Off by a rounding error is still on the pixel.
    const double slack = 1e-6;
    double x = floor(clip.origin.x * scale + slack) / scale;
    double y = floor(clip.origin.y * scale + slack) / scale;
    double w = ceil((clip.origin.x + clip.size.width) * scale - slack) / scale - x;
    double h = ceil((clip.origin.y + clip.size.height) * scale - slack) / scale - y;
    clip = CGRectMake(x, y, w, h);
    double r = fmin(radius, fmin(w, h) / 2);
    uint32_t n = (uint32_t)fmin(ceil(r * scale), MG_CLIP_MAX_ROWS), count = 0;
    double row = r / n, top = y, bottom = y + h;
    // Mirror non-negative offsets from top and bottom so fractional radii and negative
    // origins stay vertically symmetric.
    double half_h = floor(h * scale / 2.0 + slack) / scale;
    double mid_off = mg_clip_edge(r, scale, 0.0, half_h);
    double middle_top = top + mid_off;
    double middle_bottom = bottom - mid_off;
    for (uint32_t i = 0; i < n; i++) {
        double from_off = i ? mg_clip_edge(i * row, scale, 0.0, mid_off) : 0.0;
        double to_off = i + 1 < n ? mg_clip_edge((i + 1) * row, scale, 0.0, mid_off) : mid_off;
        count += mg_clip_row(clip, scale, mg_clip_inset(r, n, i), top + from_off, top + to_off,
                             out + count);
    }
    count += mg_clip_row(clip, scale, 0.0, middle_top, middle_bottom, out + count);
    // Bottom up from the middle, so the rects stay in order from the top.
    for (uint32_t i = n; i-- > 0;) {
        double from_off = i ? mg_clip_edge(i * row, scale, 0.0, mid_off) : 0.0;
        double to_off = i + 1 < n ? mg_clip_edge((i + 1) * row, scale, 0.0, mid_off) : mid_off;
        count += mg_clip_row(clip, scale, mg_clip_inset(r, n, i), bottom - to_off,
                             bottom - from_off, out + count);
    }
    return count;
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
