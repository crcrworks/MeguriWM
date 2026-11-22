#pragma once
// Fixed-size request/response for the resize-clip probe. Shared by payload.m and
// run.py (ctypes mirror, sizes asserted there). Little-endian, natural alignment.
#include <stdint.h>

#define MGC_MAGIC 0x4d474331u /* "MGC1": distinct from the PoC 1 and meguri-dock magics */
#define MGC_MAX_WINDOWS 4
#define MGC_MAX_OPS 8
#define MGC_MAX_RECTS 64

enum {
    MGC_PING = 0,
    MGC_SNAPSHOT = 1, /* owner_pid + wids: the only windows any later request may touch */
    MGC_APPLY = 2,    /* ops[0..op_count) in ONE transaction, in array order, one commit;
                         flags bit 0: [CATransaction flush] after the commit */
    MGC_RESTORE = 3,  /* undo every op applied since SNAPSHOT; keep the session */
    MGC_STOP = 4,     /* RESTORE, forget the session, close the socket, end the thread */
    MGC_STATE = 5,    /* read-back of target (bounds, transform, alpha, clip/shape bboxes) */
    MGC_CAPS = 6,     /* which symbols dlsym resolved (bit per MGC_SYM_*) */
};

/* Ops. Each names its window; rects come from the request's rect pool. */
enum {
    MGC_OP_TRANSFORM = 1,       /* v[0..5] = a b c d tx ty */
    MGC_OP_GLOBAL_CLIP = 2,     /* rects (global or whatever the client chose); flags below */
    MGC_OP_SHAPE = 3,           /* SLSTransactionSetWindowShape(tx, wid, region), rects */
    MGC_OP_CORNER_RADIUS = 4,   /* v[0] */
    MGC_OP_LOCKED_BOUNDS = 5,   /* v[0..3] rect; flags & MGC_F_AT_PLACE: v[4] = place */
    MGC_OP_CLEAR_LOCKED = 6,    /* flags & MGC_F_AT_PLACE: v[4] = place */
    MGC_OP_MOVE = 7,            /* v[0..1]: SLSTransactionMoveWindowWithGroup */
    MGC_OP_ALPHA = 8,           /* v[0] */
    MGC_OP_OVERLAY_GROUP = 9,   /* v[0] != 0: SetWindowCreatesOverlayCompositingGroup */
    MGC_OP_OVERLAY_CONTEXT = 10,/* v[0] as uint32: experimental, needs MGC_F_EXPERIMENTAL */
    MGC_OP_SYSTEM_CORNER_RADIUS = 11, /* v[0] */
};

/* Op flags. */
#define MGC_F_NULL_REGION 1u   /* pass NULL instead of a region */
#define MGC_F_EMPTY_REGION 2u  /* CGSNewEmptyRegion */
#define MGC_F_AT_PLACE 4u      /* the ...AtPlace variant with v[4] */
#define MGC_F_EXPERIMENTAL 8u  /* required for ops whose ABI is only guessed */

/* SNAPSHOT flags (request.flags). */
#define MGC_S_COPY_SHAPES 1u   /* save SLSCopyWindowClipShape / SLSCopyWindowShape */
#define MGC_S_RESTORE_HUGE 2u  /* restore the clip with a 65536 pt rect instead of NULL (NULL is
                                 the release Dock and WindowManager use, safe on 26.2) */
#define MGC_S_RESTORE_COPIES 4u /* restore the copies from MGC_S_COPY_SHAPES (semantics of an
                                 "unclipped" copy are unverified, so off by default) */

typedef struct {
    uint32_t kind, wid, flags, rect_offset, rect_count, reserved;
    double v[8];
} MgcOp; /* 88 bytes */

typedef struct {
    uint32_t magic, command, method, owner_pid;
    uint32_t window_count, op_count, flags, target;
    uint32_t wids[MGC_MAX_WINDOWS];
    MgcOp ops[MGC_MAX_OPS];
    double rects[MGC_MAX_RECTS][4]; /* x y w h */
} MgcRequest;

typedef struct {
    uint32_t magic;
    int32_t status, dock_pid, count;
    double build_ns, region_ns, commit_ns, service_ns;
    int32_t op_status[MGC_MAX_OPS];
    double state[16];
    uint64_t caps;
} MgcResponse;

/* Status codes. */
enum {
    MGC_OK = 0,
    MGC_E_BAD_REQUEST = -10,
    MGC_E_ALREADY = -11,
    MGC_E_NOT_FIXTURE = -12,
    MGC_E_READ = -13,
    MGC_E_NOT_ALLOWED = -14,
    MGC_E_UNKNOWN = -15,
    MGC_E_UNKNOWN_OP = -16,
    MGC_E_NO_SYMBOL = -20,
    MGC_E_REGION = -21,
    MGC_E_EXPERIMENTAL = -22,
    MGC_E_NO_SESSION = -23,
    MGC_E_EXCEPTION = -99,
};
