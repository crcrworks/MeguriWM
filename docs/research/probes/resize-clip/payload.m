// Resize-clip probe payload, loaded into Dock by loader.m (from PoC 1).
// SLS transform conventions informed by yabai b2dc8b4.
// Copyright (c) 2019 Åsmund Vikane; MIT notice in LICENSE.yabai.txt.
//
// Independent of MeguriWM.app's Dock bridge: its own socket
// (/tmp/meguri-clip-probe-<uid>.sock), its own magic, every symbol static, every
// SkyLight entry point resolved with dlsym. It only touches the windows SNAPSHOT
// names, and only if they belong to the given PID and that process is the probe
// fixture (meguri-clip-fixture). No Dock function patches, no Space operations.
//
// On EOF, error, IDLE_TIMEOUT_S without a request, RESTORE and STOP it undoes
// everything it applied: locked bounds, global clip, shape, corner radius, overlay
// group, alpha, position, then transform (position before transform, as in PoC 1).
// WindowServer itself also drops a global clip set from this (non-owner) connection
// when the connection dies (WSConnectionTrackOverrideImpl), so a Dock crash cannot
// leave the fixture cropped.
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>
#include "abi.h"
#include "protocol.h"
#include <dlfcn.h>
#include <errno.h>
#include <libproc.h>
#include <mach/mach_time.h>
#include <pthread.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#define FIXTURE_NAME "meguri-clip-fixture"
/* The runner analyses a burst of captures between requests and pings while it does
   (run.py keepalive). 5 s cut a run in the middle of Test 4; 30 s still restores a
   hung runner well before anyone would notice. */
#define IDLE_TIMEOUT_S 30

static struct {
#define MGC_FIELD(bit, name, ret, args, sym) ret (*name) args;
    MGC_SYMBOLS(MGC_FIELD)
#undef MGC_FIELD
} sls;
static uint64_t caps;

enum {
    T_CLIP = 1, T_SHAPE = 2, T_LOCKED = 4, T_CORNER = 8, T_SYS_CORNER = 16,
    T_OVERLAY = 32, T_ALPHA = 64, T_MOVE = 128, T_TRANSFORM = 256, T_OVERLAY_CTX = 512,
};

typedef struct {
    uint32_t wid;
    CGRect bounds;
    CGAffineTransform transform; /* tx/ty kept relative to the origin (see restore) */
    float alpha;
    MgcRegion clip, shape;       /* +1 copies, or NULL when not copied */
    int32_t places[4];
    unsigned place_count, touched;
} Saved;

static Saved saved[MGC_MAX_WINDOWS];
static unsigned saved_count;
static uint32_t session_flags;
static pid_t session_pid;
static int cid;
static double tick_ns;
static char socket_path[104];

static void resolve(void) {
#define MGC_RESOLVE(bit, name, ret, args, sym) \
    sls.name = (ret (*) args)dlsym(RTLD_DEFAULT, sym); \
    if (sls.name) caps |= 1ull << (bit);
    MGC_SYMBOLS(MGC_RESOLVE)
#undef MGC_RESOLVE
}

static int ioall(int fd, void *p, size_t n, bool writing) {
    while (n) {
        ssize_t k = writing ? send(fd, p, n, 0) : recv(fd, p, n, 0);
        if (k < 0 && errno == EINTR) continue;
        if (k <= 0) return -1;
        p = (char *)p + k;
        n -= (size_t)k;
    }
    return 0;
}

static Saved *find(uint32_t wid) {
    for (unsigned i = 0; i < saved_count; i++)
        if (saved[i].wid == wid) return &saved[i];
    return NULL;
}

static bool is_fixture(pid_t pid) {
    char path[PROC_PIDPATHINFO_MAXSIZE];
    if (pid <= 1 || pid == getpid()) return false;
    if (proc_pidpath(pid, path, sizeof(path)) <= 0) return false;
    const char *base = strrchr(path, '/');
    return base && !strcmp(base + 1, FIXTURE_NAME);
}

static bool owned_by(uint32_t wid, pid_t pid) {
    int owner = 0;
    pid_t owner_pid = 0;
    if (!sls.get_owner || !sls.connection_pid) return false;
    if (sls.get_owner(cid, wid, &owner) || sls.connection_pid(owner, &owner_pid)) return false;
    return owner_pid == pid;
}

static void release_region(MgcRegion *r) {
    if (*r) CFRelease(*r);
    *r = NULL;
}

static void forget(void) {
    for (unsigned i = 0; i < saved_count; i++) {
        release_region(&saved[i].clip);
        release_region(&saved[i].shape);
    }
    memset(saved, 0, sizeof(saved));
    saved_count = 0;
    session_pid = 0;
    session_flags = 0;
}

static MgcRegion huge_region(void) {
    MgcRegion r = NULL;
    CGRect all = CGRectMake(-32768, -32768, 65536, 65536);
    if (sls.region_rect && sls.region_rect(&all, &r)) r = NULL;
    return r;
}

static void remember_place(Saved *s, int32_t place) {
    for (unsigned i = 0; i < s->place_count; i++)
        if (s->places[i] == place) return;
    if (s->place_count < 4) s->places[s->place_count++] = place;
}

/* Undo in a fixed order. Every step is guarded on its own: one missing symbol or
   exception must not leave the other states applied. */
static void restore(void) {
    if (!saved_count || !sls.tx_create || !sls.tx_commit) return;
    for (unsigned i = 0; i < saved_count; i++) {
        Saved *s = &saved[i];
        if ((s->touched & T_MOVE) && sls.move) {
            @try {
                CGPoint p = s->bounds.origin;
                sls.move(cid, s->wid, &p);
            } @catch (NSException *e) { NSLog(@"Meguri clip probe restore move: %@", e); }
        }
    }
    MgcTx tx = sls.tx_create(cid);
    if (!tx) return;
    NSMutableArray *keep = [NSMutableArray array];
    @try {
        for (unsigned i = 0; i < saved_count; i++) {
            Saved *s = &saved[i];
            @try {
                if ((s->touched & T_LOCKED)) {
                    for (unsigned k = 0; k < s->place_count; k++)
                        if (sls.tx_clear_locked_at) sls.tx_clear_locked_at(tx, s->wid, s->places[k]);
                    if (sls.tx_clear_locked) sls.tx_clear_locked(tx, s->wid);
                }
                if ((s->touched & T_CLIP) && sls.tx_global_clip) {
                    MgcRegion r = (session_flags & MGC_S_RESTORE_COPIES) ? s->clip : NULL;
                    /* NULL releases the clip (confirmed on 26.2 by disassembly and Test 3). */
                    if (!r && (session_flags & MGC_S_RESTORE_HUGE)) {
                        r = huge_region();
                        if (r) [keep addObject:(__bridge_transfer id)r];
                    }
                    sls.tx_global_clip(tx, s->wid, r);
                }
                if ((s->touched & T_SHAPE) && sls.tx_shape) {
                    MgcRegion r = (session_flags & MGC_S_RESTORE_COPIES) ? s->shape : NULL;
                    if (!r && sls.region_rect && sls.get_bounds) {
                        CGRect b;
                        if (!sls.get_bounds(cid, s->wid, &b)) {
                            /* The shape moves the window's bounds to the shape (Test 7:
                               bounds became the shape rect and a shape of the *current*
                               size kept it there). Give back the SNAPSHOT rect, local to
                               where the window is now. Not yet verified on a real run. */
                            CGRect local = CGRectMake(s->bounds.origin.x - b.origin.x,
                                                      s->bounds.origin.y - b.origin.y,
                                                      s->bounds.size.width, s->bounds.size.height);
                            if (!sls.region_rect(&local, &r) && r) [keep addObject:(__bridge_transfer id)r];
                            else r = NULL;
                        }
                    }
                    if (r) sls.tx_shape(tx, s->wid, r);
                }
                if ((s->touched & T_CORNER) && sls.tx_corner_radius) sls.tx_corner_radius(tx, s->wid, 0);
                if ((s->touched & T_SYS_CORNER) && sls.tx_system_corner_radius) sls.tx_system_corner_radius(tx, s->wid, 0);
                if ((s->touched & T_OVERLAY) && sls.tx_overlay_group) sls.tx_overlay_group(tx, s->wid, false);
                if ((s->touched & T_OVERLAY_CTX) && sls.tx_overlay_context) sls.tx_overlay_context(tx, s->wid, 0);
                if ((s->touched & T_ALPHA) && sls.tx_alpha) sls.tx_alpha(tx, s->wid, s->alpha);
                if (sls.tx_transform && sls.get_bounds) {
                    /* The fixture may have been moved by AX since SNAPSHOT: keep the
                       saved transform relative to the window's current origin. */
                    CGRect b = s->bounds;
                    if (!(s->touched & T_MOVE)) sls.get_bounds(cid, s->wid, &b);
                    CGAffineTransform t = s->transform;
                    t.tx -= b.origin.x;
                    t.ty -= b.origin.y;
                    sls.tx_transform(tx, s->wid, 0, 0, t);
                }
            } @catch (NSException *e) { NSLog(@"Meguri clip probe restore %u: %@", s->wid, e); }
            s->touched = 0;
            s->place_count = 0;
        }
        sls.tx_commit(tx, 1);
    } @catch (NSException *e) {
        NSLog(@"Meguri clip probe restore: %@", e);
    } @finally {
        CFRelease(tx);
    }
}

static void state(uint32_t wid, MgcResponse *r) {
    CGRect b = {0}, clip = {0}, shape = {0};
    CGAffineTransform t = {0};
    float a = 0;
    double has_clip = -1, has_shape = -1;
    if (sls.get_bounds) r->status = sls.get_bounds(cid, wid, &b);
    if (sls.get_transform) sls.get_transform(cid, wid, &t);
    if (sls.get_alpha) sls.get_alpha(cid, wid, &a);
    if (sls.copy_clip && sls.region_bounds && (session_flags & MGC_S_COPY_SHAPES)) {
        MgcRegion region = NULL;
        if (!sls.copy_clip(cid, wid, &region) && region) {
            has_clip = sls.region_is_empty && sls.region_is_empty(region) ? 0 : 1;
            sls.region_bounds(region, &clip);
            CFRelease(region);
        } else has_clip = -2;
    }
    if (sls.copy_shape && sls.region_bounds && (session_flags & MGC_S_COPY_SHAPES)) {
        MgcRegion region = NULL;
        if (!sls.copy_shape(cid, wid, &region) && region) {
            has_shape = 1;
            sls.region_bounds(region, &shape);
            CFRelease(region);
        } else has_shape = -2;
    }
    double v[16] = {b.origin.x, b.origin.y, b.size.width, b.size.height,
                    t.a, t.b, t.c, t.d, t.tx, t.ty, a,
                    has_clip, clip.origin.x, clip.origin.y, clip.size.width, clip.size.height};
    memcpy(r->state, v, sizeof(v));
    r->op_status[0] = (int32_t)has_shape;
    r->op_status[1] = (int32_t)shape.origin.x;
    r->op_status[2] = (int32_t)shape.origin.y;
    r->op_status[3] = (int32_t)shape.size.width;
    r->op_status[4] = (int32_t)shape.size.height;
}

static int snapshot(const MgcRequest *q, MgcResponse *r) {
    if (saved_count) return MGC_E_ALREADY;
    if (!q->window_count || q->window_count > MGC_MAX_WINDOWS) return MGC_E_BAD_REQUEST;
    pid_t pid = (pid_t)q->owner_pid;
    if (!is_fixture(pid)) return MGC_E_NOT_FIXTURE;
    for (unsigned i = 0; i < q->window_count; i++)
        if (!q->wids[i] || !owned_by(q->wids[i], pid)) return MGC_E_NOT_FIXTURE;
    if (!sls.get_bounds || !sls.get_transform || !sls.get_alpha) return MGC_E_NO_SYMBOL;
    for (unsigned i = 0; i < q->window_count; i++) {
        Saved *s = &saved[i];
        memset(s, 0, sizeof(*s));
        s->wid = q->wids[i];
        if (sls.get_bounds(cid, s->wid, &s->bounds) || sls.get_transform(cid, s->wid, &s->transform)
            || sls.get_alpha(cid, s->wid, &s->alpha)) {
            for (unsigned k = 0; k <= i; k++) {
                release_region(&saved[k].clip);
                release_region(&saved[k].shape);
            }
            return MGC_E_READ;
        }
        s->transform.tx += s->bounds.origin.x;
        s->transform.ty += s->bounds.origin.y;
        if (q->flags & MGC_S_COPY_SHAPES) {
            if (sls.copy_clip && (sls.copy_clip(cid, s->wid, &s->clip) || !s->clip)) s->clip = NULL;
            if (sls.copy_shape && (sls.copy_shape(cid, s->wid, &s->shape) || !s->shape)) s->shape = NULL;
        }
        r->state[i * 2] = s->clip ? 1 : 0;
        r->state[i * 2 + 1] = s->shape ? 1 : 0;
    }
    saved_count = q->window_count;
    session_pid = pid;
    session_flags = q->flags;
    r->count = (int32_t)saved_count;
    return MGC_OK;
}

static int make_region(const MgcRequest *q, const MgcOp *op, NSMutableArray *keep, MgcRegion *out) {
    *out = NULL;
    if (op->flags & MGC_F_NULL_REGION) return MGC_OK;
    if (op->flags & MGC_F_EMPTY_REGION) {
        if (!sls.region_empty) return MGC_E_NO_SYMBOL;
        if (sls.region_empty(out) || !*out) return MGC_E_REGION;
    } else {
        if (!op->rect_count || op->rect_offset + op->rect_count > MGC_MAX_RECTS) return MGC_E_BAD_REQUEST;
        CGRect rects[MGC_MAX_RECTS];
        for (unsigned i = 0; i < op->rect_count; i++) {
            const double *v = q->rects[op->rect_offset + i];
            rects[i] = CGRectMake(v[0], v[1], v[2], v[3]);
        }
        if (op->rect_count == 1) {
            if (!sls.region_rect) return MGC_E_NO_SYMBOL;
            if (sls.region_rect(&rects[0], out) || !*out) return MGC_E_REGION;
        } else {
            if (!sls.region_rects) return MGC_E_NO_SYMBOL;
            if (sls.region_rects(rects, op->rect_count, out) || !*out) return MGC_E_REGION;
        }
    }
    [keep addObject:(__bridge_transfer id)*out];
    return MGC_OK;
}

#define NEED(f) do { if (!sls.f) return MGC_E_NO_SYMBOL; } while (0)

static int apply_op(const MgcRequest *q, const MgcOp *op, MgcTx tx, NSMutableArray *keep, uint64_t *region_ticks) {
    Saved *s = find(op->wid);
    if (!s) return MGC_E_NOT_ALLOWED;
    const double *v = op->v;
    switch (op->kind) {
    case MGC_OP_TRANSFORM: {
        NEED(tx_transform);
        CGAffineTransform t = {v[0], v[1], v[2], v[3], v[4], v[5]};
        s->touched |= T_TRANSFORM;
        sls.tx_transform(tx, s->wid, 0, 0, t);
        return MGC_OK;
    }
    case MGC_OP_GLOBAL_CLIP:
    case MGC_OP_SHAPE: {
        bool clip = op->kind == MGC_OP_GLOBAL_CLIP;
        if (clip) NEED(tx_global_clip); else NEED(tx_shape);
        /* SetWindowShape CFRetains the region on every path: NULL crashes Dock. */
        if (!clip && (op->flags & MGC_F_NULL_REGION)) return MGC_E_BAD_REQUEST;
        MgcRegion region;
        uint64_t t0 = mach_absolute_time();
        int err = make_region(q, op, keep, &region);
        *region_ticks += mach_absolute_time() - t0;
        if (err) return err;
        s->touched |= clip ? T_CLIP : T_SHAPE;
        if (clip) sls.tx_global_clip(tx, s->wid, region);
        else sls.tx_shape(tx, s->wid, region);
        return MGC_OK;
    }
    case MGC_OP_CORNER_RADIUS:
        NEED(tx_corner_radius);
        s->touched |= T_CORNER;
        sls.tx_corner_radius(tx, s->wid, v[0]);
        return MGC_OK;
    case MGC_OP_SYSTEM_CORNER_RADIUS:
        NEED(tx_system_corner_radius);
        s->touched |= T_SYS_CORNER;
        sls.tx_system_corner_radius(tx, s->wid, v[0]);
        return MGC_OK;
    case MGC_OP_LOCKED_BOUNDS: {
        CGRect rect = CGRectMake(v[0], v[1], v[2], v[3]);
        /* place 0 makes WindowServer reset the window's 0x1ffffffe / 0x1ffffffd
           transform layers to identity (disassembly): it breaks other transforms. */
        if ((op->flags & MGC_F_AT_PLACE) && (int32_t)v[4] == 0) return MGC_E_NOT_ALLOWED;
        s->touched |= T_LOCKED;
        if (op->flags & MGC_F_AT_PLACE) {
            NEED(tx_locked_at);
            remember_place(s, (int32_t)v[4]);
            sls.tx_locked_at(tx, s->wid, rect, (int32_t)v[4]);
        } else {
            NEED(tx_locked);
            remember_place(s, MGC_DEFAULT_PLACE);
            sls.tx_locked(tx, s->wid, rect);
        }
        return MGC_OK;
    }
    case MGC_OP_CLEAR_LOCKED:
        if ((op->flags & MGC_F_AT_PLACE) && (int32_t)v[4] == 0) return MGC_E_NOT_ALLOWED;
        if (op->flags & MGC_F_AT_PLACE) {
            NEED(tx_clear_locked_at);
            sls.tx_clear_locked_at(tx, s->wid, (int32_t)v[4]);
        } else {
            NEED(tx_clear_locked);
            sls.tx_clear_locked(tx, s->wid);
        }
        return MGC_OK;
    case MGC_OP_MOVE:
        NEED(tx_move);
        s->touched |= T_MOVE;
        sls.tx_move(tx, s->wid, CGPointMake(v[0], v[1]));
        return MGC_OK;
    case MGC_OP_ALPHA:
        NEED(tx_alpha);
        s->touched |= T_ALPHA;
        sls.tx_alpha(tx, s->wid, (float)v[0]);
        return MGC_OK;
    case MGC_OP_OVERLAY_GROUP:
        NEED(tx_overlay_group);
        s->touched |= T_OVERLAY;
        sls.tx_overlay_group(tx, s->wid, v[0] != 0);
        return MGC_OK;
    case MGC_OP_OVERLAY_CONTEXT:
        if (!(op->flags & MGC_F_EXPERIMENTAL)) return MGC_E_EXPERIMENTAL;
        NEED(tx_overlay_context);
        s->touched |= T_OVERLAY_CTX;
        sls.tx_overlay_context(tx, s->wid, (uint32_t)v[0]);
        return MGC_OK;
    default:
        return MGC_E_UNKNOWN_OP;
    }
}

static void apply(const MgcRequest *q, MgcResponse *r) {
    if (!saved_count) { r->status = MGC_E_NO_SESSION; return; }
    if (q->op_count > MGC_MAX_OPS) { r->status = MGC_E_BAD_REQUEST; return; }
    if (!sls.tx_create || !sls.tx_commit) { r->status = MGC_E_NO_SYMBOL; return; }
    /* All-or-nothing on permission: refuse before building anything. */
    for (unsigned i = 0; i < q->op_count; i++)
        if (!find(q->ops[i].wid)) { r->status = MGC_E_NOT_ALLOWED; return; }
    /* The owner must still be the session's fixture (a reused WID is refused). */
    for (unsigned i = 0; i < saved_count; i++)
        if (!owned_by(saved[i].wid, session_pid)) { r->status = MGC_E_NOT_FIXTURE; return; }
    uint64_t t0 = mach_absolute_time(), region_ticks = 0;
    MgcTx tx = sls.tx_create(cid);
    if (!tx) { r->status = MGC_E_UNKNOWN; return; }
    NSMutableArray *keep = [NSMutableArray array]; /* regions live until after commit */
    @try {
        bool any = false;
        for (unsigned i = 0; i < q->op_count; i++) {
            int err = MGC_E_EXCEPTION;
            @try { err = apply_op(q, &q->ops[i], tx, keep, &region_ticks); }
            @catch (NSException *e) { NSLog(@"Meguri clip probe op %u: %@", q->ops[i].kind, e); }
            r->op_status[i] = err;
            if (err) r->status = err; else any = true;
        }
        uint64_t t1 = mach_absolute_time();
        if (any) sls.tx_commit(tx, (int)q->method);
        if (q->flags & 1u) [CATransaction flush];
        uint64_t t2 = mach_absolute_time();
        r->build_ns = (double)(t1 - t0) * tick_ns;
        r->region_ns = (double)region_ticks * tick_ns;
        r->commit_ns = (double)(t2 - t1) * tick_ns;
    } @finally {
        CFRelease(tx);
        [keep removeAllObjects];
    }
}

static void handle(const MgcRequest *q, MgcResponse *r) {
    uint64_t begin = mach_absolute_time();
    r->magic = MGC_MAGIC;
    r->dock_pid = getpid();
    r->caps = caps;
    r->count = (int32_t)saved_count;
    if (q->magic != MGC_MAGIC) { r->status = MGC_E_BAD_REQUEST; return; }
    switch (q->command) {
    case MGC_PING: case MGC_CAPS: break;
    case MGC_SNAPSHOT: r->status = snapshot(q, r); break;
    case MGC_APPLY: apply(q, r); break;
    case MGC_RESTORE: case MGC_STOP: restore(); if (q->command == MGC_STOP) forget(); break;
    case MGC_STATE:
        if (!find(q->target)) r->status = MGC_E_NOT_ALLOWED;
        else state(q->target, r);
        break;
    default: r->status = MGC_E_UNKNOWN; break;
    }
    r->service_ns = (double)(mach_absolute_time() - begin) * tick_ns;
}

/* Another live instance (a second injection) keeps its socket. */
static bool socket_alive(const struct sockaddr_un *a) {
    int s = socket(AF_UNIX, SOCK_STREAM, 0);
    if (s < 0) return false;
    bool alive = connect(s, (const struct sockaddr *)a, sizeof(*a)) == 0;
    close(s);
    return alive;
}

static void *server(void *unused) {
    (void)unused;
    @autoreleasepool {
        @try {
            resolve();
            if (!sls.main_connection) { NSLog(@"Meguri clip probe: no SLSMainConnectionID"); return NULL; }
            cid = sls.main_connection();
            mach_timebase_info_data_t tb;
            mach_timebase_info(&tb);
            tick_ns = (double)tb.numer / tb.denom;
            pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
            snprintf(socket_path, sizeof(socket_path), "/tmp/meguri-clip-probe-%d.sock", getuid());
            struct sockaddr_un a = {.sun_family = AF_UNIX};
            strlcpy(a.sun_path, socket_path, sizeof(a.sun_path));
            if (socket_alive(&a)) { NSLog(@"Meguri clip probe: %s already served", socket_path); return NULL; }
            int s = socket(AF_UNIX, SOCK_STREAM, 0), yes = 1;
            if (s < 0) return NULL;
            setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes));
            unlink(socket_path);
            mode_t old = umask(0077);
            int b = bind(s, (struct sockaddr *)&a, sizeof(a));
            umask(old);
            if (b || listen(s, 1)) { close(s); return NULL; }
            NSLog(@"Meguri clip probe: serving %s, caps 0x%llx", socket_path, caps);
            bool stop = false;
            while (!stop) {
                int fd = accept(s, NULL, NULL);
                if (fd < 0) { if (errno == EINTR) continue; break; }
                setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes));
                uid_t uid; gid_t gid;
                if (getpeereid(fd, &uid, &gid) || uid != getuid()) { close(fd); continue; }
                struct timeval timeout = {IDLE_TIMEOUT_S, 0};
                setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout));
                setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof(timeout));
                @try {
                    MgcRequest q;
                    while (ioall(fd, &q, sizeof(q), false) == 0) {
                        @autoreleasepool {
                            MgcResponse r = {0};
                            @try { handle(&q, &r); }
                            @catch (NSException *e) {
                                r.magic = MGC_MAGIC; r.status = MGC_E_EXCEPTION;
                                NSLog(@"Meguri clip probe request: %@", e);
                            }
                            if (ioall(fd, &r, sizeof(r), true)) break;
                            if (q.magic == MGC_MAGIC && q.command == MGC_STOP) { stop = true; break; }
                        }
                    }
                } @catch (NSException *e) {
                    NSLog(@"Meguri clip probe session: %@", e);
                } @finally {
                    @try { restore(); forget(); }
                    @catch (NSException *e) { NSLog(@"Meguri clip probe restore: %@", e); }
                    close(fd);
                }
            }
            close(s);
            unlink(socket_path);
            NSLog(@"Meguri clip probe: stopped");
        } @catch (NSException *e) {
            NSLog(@"Meguri clip probe server: %@", e);
        }
    }
    return NULL;
}

__attribute__((constructor)) static void entry(void) {
    @autoreleasepool {
        @try {
            pthread_t t;
            if (!pthread_create(&t, NULL, server, NULL)) pthread_detach(t);
        } @catch (NSException *e) {
            NSLog(@"Meguri clip probe entry: %@", e);
        }
    }
}
