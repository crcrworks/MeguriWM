#pragma once
#include <arpa/inet.h>
#include <stdint.h>
#include <string.h>
#define MG_MAGIC 0x4d475244u
#define MG_PROTOCOL_VERSION 1u
#define MG_HEADER_SIZE 24u
#define MG_HELLO_SIZE 56u
#define MG_BUILD_ID_SIZE 32u
#define MG_RESPONSE 0x8000u
#define MG_HELLO 1u
#define MG_STOP 2u
#define MG_MANAGE 3u
#define MG_MOVE 4u
#define MG_UPDATE 5u
#define MG_OK 0u
#define MG_BAD_REQUEST 1u
#define MG_BAD_VERSION 2u
#define MG_BAD_OPCODE 3u
#define MG_FAILED 4u
#define MG_CAP_SKYLIGHT 1u
#define MG_CAP_MOVE 2u
#define MG_CAP_UPDATE 4u
#define MG_CAP_ALPHA 8u
#define MG_CAP_SUBLEVEL 16u
#define MG_CAP_GROUP 32u
#define MG_CAP_SHADOW 64u
#define MG_CAP_CLIP 128u
// MANAGE: count (4) + count pids (4 each). Replaces the managed set.
#define MG_MAX_MANAGED 64u
// MOVE: flags (4) + count (4) + count x {wid (4), x (8), y (8)}, f64 as IEEE 754 bits.
// Reply: count (4) + one status (4) per entry.
#define MG_MAX_MOVES 256u
#define MG_MOVE_ENTRY 20u
#define MG_MOVE_DIRECT 1u
#define MG_MOVE_REASSOCIATE 2u
// Reads the windows back; one off its new origin by more than MG_MOVE_TOLERANCE points
// reports MG_MOVE_NOT_APPLIED.
#define MG_MOVE_VERIFY 4u
// Statuses besides MG_OK and WindowServer's CGError (1000 up).
#define MG_MOVE_REFUSED 1u
#define MG_MOVE_NOT_APPLIED 2u
#define MG_MOVE_TOLERANCE 1.0
// UPDATE: flags (4, only MG_MOVE_VERIFY) + count (4, as MOVE) + count x {wid (4), ops (4),
// above (4), origin x, y and visual rect x, y, w, h (f64 each), alpha (f32), sublevel (i32),
// clip rect x, y, w, h (f64 each), radius (f32), scale (f32), anchor (u32, also the
// square corners of a CLIP)}.
// One transaction: moves, then transforms (a move shifts the transform), then clips, then
// sublevels, then orders (an order stays within its sublevel); orders go in entry order.
// Reply as MOVE.
#define MG_UPDATE_ENTRY 112u
#define MG_UPDATE_MOVE 1u
// Transform onto the visual rectangle; bounds stay.
#define MG_UPDATE_SHOW 2u
// Back to the transform of its own bounds. Not with MOVE or SHOW.
#define MG_UPDATE_RESET 4u
// Right above `above` (not 0) at its own level. Not with RESET; own-process windows only.
#define MG_UPDATE_ABOVE 8u
// Only as RESET | OUT (besides SUBLEVEL); own-process windows only.
#define MG_UPDATE_OUT 16u
// Front of its level and sublevel. Only alone (besides SUBLEVEL); a window not on screen
// is not ordered in and reports MG_MOVE_NOT_APPLIED.
#define MG_UPDATE_RAISE 32u
// System alpha (0 to 1, apart from the app's). With SHOW: a fade, back to the resting alpha
// on reset. Alone (besides SUBLEVEL): the resting alpha, applied now unless fading; at most
// MG_MAX_RESTED windows rest at other than 1. Managed-process windows only (or 1 for one
// resting at another). Every alpha set goes back to 1 when the client goes away.
// Needs MG_CAP_ALPHA.
#define MG_UPDATE_ALPHA 64u
#define MG_MAX_RESTED 512u
// SLSTransactionSetWindowSubLevel; entering a sublevel puts the window at its front. With
// any op or alone; not set when the entry's other ops report MG_MOVE_NOT_APPLIED.
// Managed-process windows only (0 also after leaving the set). Non-zero ones (at most
// MG_MAX_LAYERED) go back to 0 when the client goes away. Needs MG_CAP_SUBLEVEL.
#define MG_UPDATE_SUBLEVEL 128u
#define MG_MAX_LAYERED 512u
// Joins `above`'s ordering group right above it after commit
// (SLSAddWindowToWindowOrderingGroup, effective only on Dock's connection), so
// WindowServer's own click-to-front keeps it with that window instead of passing it over
// for a process with an app's connection (meguriwm's borders). Only alone; an own-process
// window into another managed process's window. Status is WindowServer's error.
// Needs MG_CAP_GROUP.
#define MG_UPDATE_GROUP 256u
// Shadow away (`above` = 1) or back (0) via MG_TAG_NO_SHADOW (SLSSetWindowTags /
// SLSClearWindowTags after commit; their error is the status). A window tagged by its app,
// or not shaded by this client, is left alone. Only alone; managed-process windows (or one
// shaded given back). Shaded ones (at most MG_MAX_SHADED) get it back when the client goes
// away. Needs MG_CAP_SHADOW.
#define MG_UPDATE_SHADOW 512u
#define MG_MAX_SHADED 512u
// GlobalClip (global top-left-origin screen points, cut after the transform) to the clip
// rect (w, h > 0) with corners of `radius` (0 or more, kept within min(w, h) / 2) in steps
// of 1 / `scale` points (1 to 4). Alone or with MOVE, SHOW, ALPHA (with SHOW), ABOVE, BELOW,
// TRANSLATE and SUBLEVEL; not with RESET, RAISE, GROUP or SHADOW. Managed-process windows or
// own-process ones. Clipped ones (at most MG_MAX_CLIPPED) are unclipped when the client goes
// away. Needs MG_CAP_CLIP, as do UNCLIP, TRANSLATE, FILL and BELOW.
#define MG_UPDATE_CLIP 1024u
// GlobalClip back to none (NULL: an empty region would hide the whole window). Not with
// CLIP; otherwise as CLIP. Also for a window this client clipped once it left the managed
// set. RESET (and RESET | OUT) also unclips a window this client clipped.
#define MG_UPDATE_UNCLIP 2048u
// SHOW by a translation alone (sx = sy = 1). With bounds b read by Dock and visual rect v:
//   x0 = (anchor & RIGHT)  ? v.x + v.w - b.w : v.x
//   y0 = (anchor & BOTTOM) ? v.y + v.h - b.h : v.y
// Only with SHOW. With a RIGHT or BOTTOM anchor, read again after commit and redone if the
// window's size changed in between.
#define MG_UPDATE_TRANSLATE 4096u
// With TRANSLATE: on each axis the anchor names (MG_FILL_X, MG_FILL_Y, at least one), b
// smaller than v is stretched to v (no anchor on it), never shrunk. Only with TRANSLATE.
// Per axis, as a shrinking axis must never be stretched: an app that resizes the window
// after Dock read it would have its new content stretched by the old factor.
#define MG_UPDATE_FILL 8192u
// Right below `above` (not 0) at its own level. Not with ABOVE, RESET, OUT, RAISE, GROUP or
// SHADOW; own-process windows only.
#define MG_UPDATE_BELOW 16384u
#define MG_ANCHOR_RIGHT 1u
#define MG_ANCHOR_BOTTOM 2u
// In the anchor word: the axes FILL stretches. Set only with FILL.
#define MG_FILL_X 4u
#define MG_FILL_Y 8u
// In the anchor word, only with CLIP: the corners of the clip rect left square (top-left,
// top-right, bottom-left, bottom-right in global top-left-origin points). 0 rounds all four,
// as before; all four is the rect alone, on whole pixels as a radius of 0.
#define MG_CLIP_SQUARE_TL 16u
#define MG_CLIP_SQUARE_TR 32u
#define MG_CLIP_SQUARE_BL 64u
#define MG_CLIP_SQUARE_BR 128u
#define MG_CLIP_SQUARE                                                                     \
    (MG_CLIP_SQUARE_TL | MG_CLIP_SQUARE_TR | MG_CLIP_SQUARE_BL | MG_CLIP_SQUARE_BR)
#define MG_MAX_CLIPPED 256u
// Steps per rounded corner: a clip region has at most 2 * MG_CLIP_MAX_ROWS + 1 rects.
#define MG_CLIP_MAX_ROWS 64u
#define MG_CLIP_MAX_RECTS (2u * MG_CLIP_MAX_ROWS + 1u)
// Tag bit 3: the window has no shadow.
#define MG_TAG_NO_SHADOW (1ull << 3)
// SLSWindowIteratorGetAttributes: set while the window is on screen.
#define MG_ATTRIBUTE_ON_SCREEN 2u
// Windows shown elsewhere and not yet reset; reset when the client goes away.
#define MG_MAX_SHOWN 256u
static inline uint16_t mg_u16(const uint8_t *p) {
    uint16_t v;
    memcpy(&v, p, 2);
    return ntohs(v);
}
static inline uint32_t mg_u32(const uint8_t *p) {
    uint32_t v;
    memcpy(&v, p, 4);
    return ntohl(v);
}
static inline uint64_t mg_u64(const uint8_t *p) {
    return (uint64_t)mg_u32(p) << 32 | mg_u32(p + 4);
}
static inline double mg_f64(const uint8_t *p) {
    uint64_t bits = mg_u64(p);
    double v;
    memcpy(&v, &bits, 8);
    return v;
}
static inline float mg_f32(const uint8_t *p) {
    uint32_t bits = mg_u32(p);
    float v;
    memcpy(&v, &bits, 4);
    return v;
}
static inline void mg_put16(uint8_t *p, uint16_t v) {
    v = htons(v);
    memcpy(p, &v, 2);
}
static inline void mg_put32(uint8_t *p, uint32_t v) {
    v = htonl(v);
    memcpy(p, &v, 4);
}
static inline void mg_put64(uint8_t *p, uint64_t v) {
    mg_put32(p, (uint32_t)(v >> 32));
    mg_put32(p + 4, (uint32_t)v);
}
