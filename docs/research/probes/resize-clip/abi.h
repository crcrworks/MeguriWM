#pragma once
// Every SkyLight / CGS entry point the payload calls, resolved with
// dlsym(RTLD_DEFAULT, ...) at server start. A missing one makes only the ops that
// need it fail with MGC_E_NO_SYMBOL.
//
// Signatures: the old ones follow docs/research/probes/poc1/sky.h and
// crates/meguri-sys. The new ones were first guessed from register use, then
// confirmed on macOS 26.2 (25C56) by disassembling the client encoders and the
// WindowServer handlers (PKGTransaction*) and by Dock / WindowManager call sites
// (docs/research/resize-clip-probe.md). Only the Copy pair is still a guess:
//   SLSTransactionSetWindowGlobalClipShape   x0 tx, w1 wid, x2 region (NULL releases;
//                                            an empty region hides the whole window)
//   SLSTransactionSetWindowShape             x0 tx, w1 wid, x2 region, window-local.
//                                            NULL crashes (CFRetain(NULL)); not tracked
//                                            as an override, so it outlives the caller
//   SLSTransactionSetWindowLockedBoundsAtPlace x0 tx, w1 wid, d0-d3 rect, w2 place.
//                                            Scales the content into rect; place 0
//                                            resets other transform layers: never pass 0
//   SLSTransactionSetWindowLockedBounds      = ...AtPlace with place 0x7ffffeff (tail call)
//   SLSTransactionClearWindowLockedBoundsAtPlace x0 tx, w1 wid, w2 place
//   SLSTransactionClearWindowLockedBounds    = ...AtPlace with place 0x7ffffeff (tail call)
//   SLSTransactionSetWindowCreatesOverlayCompositingGroup x0 tx, w1 wid, w2 bool
//   SLSTransactionSetWindowOverlayContext    x0 tx, w1 wid, w2 context id (uint32). What
//                                            0 does to another app's window is untested,
//                                            so it stays experimental-only
//   SLSCopyWindowClipShape / SLSCopyWindowShape x0 cid, w1 wid, x2 out        GUESS (CGS Copy pattern)
//   SLSTransactionCommit                     returns nothing (x0 is garbage): void here
// SLSTransactionResetWindow is not used: it resets the window's Spaces, not its looks.
#include <CoreGraphics/CoreGraphics.h>
#include <stdbool.h>
#include <stdint.h>

typedef CFTypeRef MgcTx;
typedef CFTypeRef MgcRegion;

#define MGC_SYMBOLS(X) \
    X(0,  main_connection, int, (void), "SLSMainConnectionID") \
    X(1,  get_bounds, int, (int, uint32_t, CGRect *), "SLSGetWindowBounds") \
    X(2,  get_transform, int, (int, uint32_t, CGAffineTransform *), "SLSGetWindowTransform") \
    X(3,  get_alpha, int, (int, uint32_t, float *), "SLSGetWindowAlpha") \
    X(4,  get_owner, int, (int, uint32_t, int *), "SLSGetWindowOwner") \
    X(5,  connection_pid, int, (int, pid_t *), "SLSConnectionGetPID") \
    X(6,  move, int, (int, uint32_t, CGPoint *), "SLSMoveWindowWithGroup") \
    X(7,  tx_create, MgcTx, (int), "SLSTransactionCreate") \
    X(8,  tx_commit, void, (MgcTx, int), "SLSTransactionCommit") \
    X(9,  tx_transform, void, (MgcTx, uint32_t, int, int, CGAffineTransform), "SLSTransactionSetWindowTransform") \
    X(10, tx_alpha, void, (MgcTx, uint32_t, float), "SLSTransactionSetWindowAlpha") \
    X(11, tx_move, void, (MgcTx, uint32_t, CGPoint), "SLSTransactionMoveWindowWithGroup") \
    X(12, tx_corner_radius, void, (MgcTx, uint32_t, double), "SLSTransactionSetWindowCornerRadius") \
    X(13, tx_system_corner_radius, void, (MgcTx, uint32_t, double), "SLSTransactionSetWindowSystemCornerRadius") \
    X(14, region_rect, int, (const CGRect *, MgcRegion *), "CGSNewRegionWithRect") \
    X(15, region_rects, int, (const CGRect *, uint32_t, MgcRegion *), "CGSNewRegionWithRectList") \
    X(16, region_empty, int, (MgcRegion *), "CGSNewEmptyRegion") \
    X(17, tx_global_clip, void, (MgcTx, uint32_t, MgcRegion), "SLSTransactionSetWindowGlobalClipShape") \
    X(18, tx_shape, void, (MgcTx, uint32_t, MgcRegion), "SLSTransactionSetWindowShape") \
    X(19, tx_locked_at, void, (MgcTx, uint32_t, CGRect, int32_t), "SLSTransactionSetWindowLockedBoundsAtPlace") \
    X(20, tx_locked, void, (MgcTx, uint32_t, CGRect), "SLSTransactionSetWindowLockedBounds") \
    X(21, tx_clear_locked_at, void, (MgcTx, uint32_t, int32_t), "SLSTransactionClearWindowLockedBoundsAtPlace") \
    X(22, tx_clear_locked, void, (MgcTx, uint32_t), "SLSTransactionClearWindowLockedBounds") \
    X(23, copy_clip, int, (int, uint32_t, MgcRegion *), "SLSCopyWindowClipShape") \
    X(24, copy_shape, int, (int, uint32_t, MgcRegion *), "SLSCopyWindowShape") \
    X(25, tx_overlay_group, void, (MgcTx, uint32_t, bool), "SLSTransactionSetWindowCreatesOverlayCompositingGroup") \
    X(26, tx_overlay_context, void, (MgcTx, uint32_t, uint32_t), "SLSTransactionSetWindowOverlayContext") \
    X(27, region_bounds, int, (MgcRegion, CGRect *), "CGSGetRegionBounds") \
    X(28, region_is_empty, bool, (MgcRegion), "CGSRegionIsEmpty")

/* Place SkyLight itself passes for the plain LockedBounds / ClearLockedBounds. */
#define MGC_DEFAULT_PLACE 0x7ffffeff
