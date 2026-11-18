#include "process.h"
#include "protocol.h"
#include <CoreGraphics/CGGeometry.h>
#import <Foundation/Foundation.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <math.h>
#include <poll.h>
#include <pthread.h>
#include <stdio.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

enum {
    MG_START_DIRECTORY = 10,
    MG_START_SKYLIGHT,
    MG_START_SOCKET,
    MG_START_THREAD,
    MG_START_EXCEPTION
};
#define MG_CLIENTS 8
#define MG_MAX_MOVE_BODY (8u + MG_MAX_MOVES * MG_MOVE_ENTRY)
#define MG_MAX_UPDATE_BODY (8u + MG_MAX_MOVES * MG_UPDATE_ENTRY)
#define MG_MAX_BODY MG_MAX_UPDATE_BODY
#define MG_MAX_REPLY (4u + MG_MAX_MOVES * 4u)
// Windows whose owner was checked, per client. Window ids are not reused while
// WindowServer runs, so an entry stays valid until the managed set changes.
#define MG_VERIFIED 512
_Static_assert(sizeof(MG_BUILD_ID) <= MG_BUILD_ID_SIZE + 1, "build ID fits protocol");
_Static_assert(MG_MAX_REPLY >= MG_HELLO_SIZE, "reply buffer fits HELLO");
typedef struct {
    int fd;
    // The process that connected. Only its own windows are ordered above others or
    // out (UPDATE ABOVE, OUT).
    pid_t peer;
    // Bytes of `in` received so far, and how many the current request needs: the
    // header, then the header plus the body it announces.
    size_t received, needed, sent, reply_size;
    double activity;
    bool close_after_send, stop_after_send;
    uint8_t in[MG_HEADER_SIZE + MG_MAX_BODY], reply[MG_HEADER_SIZE + MG_MAX_REPLY];
    // Processes whose windows this client may move (MANAGE). Empty until set, so a
    // client moves nothing by default. Never contains Dock itself.
    pid_t managed[MG_MAX_MANAGED];
    uint32_t managed_count;
    uint32_t verified[MG_VERIFIED];
    uint32_t verified_count, verified_next;
    // Windows this client showed elsewhere (UPDATE SHOW) and has not reset.
    uint32_t shown[MG_MAX_SHOWN];
    uint32_t shown_count;
    // Windows whose system alpha this client set (UPDATE ALPHA) and no applied RESET
    // set back. Kept apart from `shown`, which forgets a window that reads miss,
    // though it may still be there with its alpha.
    uint32_t faded[MG_MAX_SHOWN];
    uint32_t faded_count;
    // Windows this client gave an alpha to rest at other than 1 (UPDATE ALPHA alone),
    // with that alpha: a RESET of a window faded gives it this alpha back instead of 1.
    uint32_t rested[MG_MAX_RESTED];
    float rest_alpha[MG_MAX_RESTED];
    uint32_t rested_count;
    // Windows this client gave a sublevel other than 0 (UPDATE SUBLEVEL).
    uint32_t layered[MG_MAX_LAYERED];
    uint32_t layered_count;
    // Windows whose shadow this client took away (UPDATE SHADOW) and did not give back.
    uint32_t shaded[MG_MAX_SHADED];
    uint32_t shaded_count;
} Client;
typedef struct {
    int fd, cid;
    MGDockIdentity identity;
    char path[104];
    dev_t device;
    ino_t inode;
    bool running;
} Server;
// SkyLight entry points, resolved at start. Window moves are offered only when all
// but `iterator_attributes`, `transaction_transform`, `transaction_order`,
// `transaction_system_alpha`, `transaction_sublevel`, `group` and the tags resolve
// (MG_CAP_MOVE); UPDATE needs all but the last four too (MG_CAP_UPDATE), its ALPHA the
// first of them as well (MG_CAP_ALPHA), its SUBLEVEL the second (MG_CAP_SUBLEVEL), its
// GROUP the third (MG_CAP_GROUP), and its SHADOW the tags (MG_CAP_SHADOW).
typedef struct {
    int (*window_owner)(int cid, uint32_t wid, int *owner);
    int (*connection_pid)(int cid, pid_t *pid);
    int (*move)(int cid, uint32_t wid, CGPoint *point);
    CFTypeRef (*transaction)(int cid);
    void (*transaction_move)(CFTypeRef tx, uint32_t wid, CGPoint point);
    // Returns no error code (a pointer-like value on macOS 26.2), so nothing is read.
    void (*commit)(CFTypeRef tx, int synchronous);
    void (*reassociate)(int cid, CFArrayRef wids);
    // Reading windows back. SLSGetWindowBounds is no use for that: on the connection
    // that moved a window, it returns the requested origin even when WindowServer did
    // not move the window. A query returns where WindowServer has it.
    CFTypeRef (*query)(int cid, CFArrayRef wids, uint32_t flags);
    CFTypeRef (*query_windows)(CFTypeRef query);
    int (*iterator_count)(CFTypeRef iterator);
    bool (*iterator_advance)(CFTypeRef iterator);
    uint32_t (*iterator_wid)(CFTypeRef iterator);
    CGRect (*iterator_bounds)(CFTypeRef iterator);
    uint64_t (*iterator_attributes)(CFTypeRef iterator);
    // The window's transform maps screen points to its own: translate(-x, -y) for a
    // window shown at its bounds.
    void (*transaction_transform)(CFTypeRef tx, uint32_t wid, int, int, CGAffineTransform t);
    void (*transaction_order)(CFTypeRef tx, uint32_t wid, int order, uint32_t relative);
    // WindowServer's own alpha of the window, apart from the one its app sets
    // (`docs/research/poc-results.md`, 1-2).
    void (*transaction_system_alpha)(CFTypeRef tx, uint32_t wid, float alpha);
    void (*transaction_sublevel)(CFTypeRef tx, uint32_t wid, int sublevel);
    // Puts `child` into the ordering group of `parent`, above it (order 1). Not a
    // transaction's: SLSTransactionAddWindowToWindowOrderingGroup is untried.
    int (*group)(int cid, uint32_t parent, uint32_t child, int order);
    // A window's tags, 64 bits of them: read, and bits set or cleared.
    int (*get_tags)(int cid, uint32_t wid, uint64_t *tags, int size);
    int (*set_tags)(int cid, uint32_t wid, const uint64_t *tags, int size);
    int (*clear_tags)(int cid, uint32_t wid, const uint64_t *tags, int size);
} Sky;
static Server server = {.fd = -1};
static Sky sky;
static bool can_move, can_update, can_fade, can_layer, can_group, can_shade;
static Client clients[MG_CLIENTS];
static pthread_mutex_t lifecycle = PTHREAD_MUTEX_INITIALIZER;
static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static void reset_client(Client *c) {
    memset(c, 0, sizeof(*c));
    c->fd = -1;
    c->needed = MG_HEADER_SIZE;
}
static void restore_shown(Client *c);
static void restore_layered(Client *c);
static void restore_shaded(Client *c);
static void close_client(Client *c) {
    restore_shown(c);
    restore_layered(c);
    restore_shaded(c);
    if (c->fd >= 0)
        close(c->fd);
    reset_client(c);
}
static void remove_own_socket(void) {
    struct stat st;
    if (!lstat(server.path, &st) && S_ISSOCK(st.st_mode) && st.st_dev == server.device &&
        st.st_ino == server.inode)
        unlink(server.path);
}
// Largest body each opcode accepts; 0 for opcodes without a body. -1 for unknown.
static long body_limit(uint16_t opcode) {
    switch (opcode) {
    case MG_HELLO:
    case MG_STOP:
        return 0;
    case MG_MANAGE:
        return 4 + MG_MAX_MANAGED * 4;
    case MG_MOVE:
        return can_move ? (long)MG_MAX_MOVE_BODY : 0;
    case MG_UPDATE:
        return can_update ? (long)MG_MAX_UPDATE_BODY : 0;
    default:
        return -1;
    }
}
static void respond(Client *c, uint32_t status, uint32_t size) {
    const uint8_t *h = c->in;
    mg_put32(c->reply, MG_MAGIC);
    mg_put16(c->reply + 4, MG_PROTOCOL_VERSION);
    mg_put16(c->reply + 6, mg_u16(h + 6) | MG_RESPONSE);
    memcpy(c->reply + 8, h + 8, 8);
    mg_put32(c->reply + 16, status == MG_OK ? size : 0);
    mg_put32(c->reply + 20, status);
    c->reply_size = MG_HEADER_SIZE + (status == MG_OK ? size : 0);
    c->sent = 0;
    c->close_after_send = status != MG_OK;
    c->stop_after_send = status == MG_OK && mg_u16(h + 6) == MG_STOP;
}
// Checks a complete header. Returns MG_OK and sets `needed` to the full request size
// when its body still has to be read.
static uint32_t check_header(Client *c) {
    const uint8_t *h = c->in;
    uint16_t opcode = mg_u16(h + 6);
    if (mg_u32(h) != MG_MAGIC || mg_u32(h + 20) != 0 || (opcode & MG_RESPONSE))
        return MG_BAD_REQUEST;
    if (mg_u16(h + 4) != MG_PROTOCOL_VERSION)
        return MG_BAD_VERSION;
    long limit = body_limit(opcode);
    if (limit < 0)
        return MG_BAD_OPCODE;
    if (mg_u32(h + 16) > (uint32_t)limit)
        return MG_BAD_REQUEST;
    c->needed = MG_HEADER_SIZE + mg_u32(h + 16);
    return MG_OK;
}
static bool is_verified(const Client *c, uint32_t wid) {
    for (uint32_t i = 0; i < c->verified_count; i++)
        if (c->verified[i] == wid)
            return true;
    return false;
}
// Whether the client may move the window: WindowServer says a managed process owns it.
static bool may_move(Client *c, uint32_t wid) {
    if (is_verified(c, wid))
        return true;
    int owner = 0;
    pid_t pid = 0;
    if (sky.window_owner(server.cid, wid, &owner) || sky.connection_pid(owner, &pid) || pid <= 0 ||
        pid == getpid())
        return false;
    bool managed = false;
    for (uint32_t i = 0; i < c->managed_count && !managed; i++)
        managed = c->managed[i] == pid;
    if (!managed)
        return false;
    c->verified[c->verified_next] = wid;
    c->verified_next = (c->verified_next + 1) % MG_VERIFIED;
    if (c->verified_count < MG_VERIFIED)
        c->verified_count++;
    return true;
}
// Whether the client's own process owns the window: a client orders its stand-ins in
// and out, never another app's windows.
static bool owned_by_peer(const Client *c, uint32_t wid) {
    int owner = 0;
    pid_t pid = 0;
    return !sky.window_owner(server.cid, wid, &owner) && !sky.connection_pid(owner, &pid) &&
           pid > 0 && pid == c->peer;
}
static uint32_t handle_manage(Client *c, uint32_t length) {
    const uint8_t *b = c->in + MG_HEADER_SIZE;
    if (length < 4)
        return MG_BAD_REQUEST;
    uint32_t count = mg_u32(b);
    if (count > MG_MAX_MANAGED || length != 4 + count * 4)
        return MG_BAD_REQUEST;
    for (uint32_t i = 0; i < count; i++) {
        int32_t pid = (int32_t)mg_u32(b + 4 + i * 4);
        if (pid <= 0 || pid == getpid())
            return MG_BAD_REQUEST;
    }
    for (uint32_t i = 0; i < count; i++)
        c->managed[i] = (pid_t)mg_u32(b + 4 + i * 4);
    c->managed_count = count;
    c->verified_count = c->verified_next = 0;
    respond(c, MG_OK, 0);
    return MG_OK;
}
// Reads windows in one query, on this connection (so after anything it committed
// before), and calls `each` for every window WindowServer returns, with its
// attributes when they resolved (else 0). A window that is gone is not returned.
// Returns false when the query itself failed.
static bool read_windows(NSArray *wids,
                         void (^each)(uint32_t wid, CGRect bounds, uint64_t attributes)) {
    if (!wids.count)
        return true;
    CFTypeRef query = sky.query(server.cid, (__bridge CFArrayRef)wids, 0);
    CFTypeRef iterator = query ? sky.query_windows(query) : NULL;
    if (iterator) {
        // Read before the first advance, as rift does: some replies look empty otherwise.
        sky.iterator_count(iterator);
        while (sky.iterator_advance(iterator))
            each(sky.iterator_wid(iterator), sky.iterator_bounds(iterator),
                 sky.iterator_attributes ? sky.iterator_attributes(iterator) : 0);
        CFRelease(iterator);
    }
    if (query)
        CFRelease(query);
    return iterator != NULL;
}
// Marks every move in `status` that did not take effect: reads the moved windows
// back in one query, after the moves. Entries are `stride` bytes, the new origin at
// `at`; `moving` picks the entries that move (NULL: all). A window that is gone, or
// that the query cannot read, counts as not moved: the caller then does not act on a
// position the window may not have.
static void verify_moves(const uint8_t *entries, uint32_t count, uint32_t stride, uint32_t at,
                         const bool *moving, uint32_t *status) {
    NSMutableArray *wids = [NSMutableArray arrayWithCapacity:count];
    for (uint32_t i = 0; i < count; i++)
        if (status[i] == MG_OK && (!moving || moving[i]))
            [wids addObject:@(mg_u32(entries + i * stride))];
    if (!wids.count)
        return;
    bool found[MG_MAX_MOVES] = {false}, *f = found;
    read_windows(wids, ^(uint32_t wid, CGRect bounds, uint64_t attributes) {
        (void)attributes;
        for (uint32_t i = 0; i < count; i++) {
            const uint8_t *e = entries + i * stride;
            if (status[i] == MG_OK && (!moving || moving[i]) && mg_u32(e) == wid &&
                fabs(bounds.origin.x - mg_f64(e + at)) <= MG_MOVE_TOLERANCE &&
                fabs(bounds.origin.y - mg_f64(e + at + 8)) <= MG_MOVE_TOLERANCE)
                f[i] = true;
        }
    });
    for (uint32_t i = 0; i < count; i++)
        if (status[i] == MG_OK && (!moving || moving[i]) && !found[i])
            status[i] = MG_MOVE_NOT_APPLIED;
}
static bool listed(const uint32_t *list, uint32_t n, uint32_t wid) {
    for (uint32_t i = 0; i < n; i++)
        if (list[i] == wid)
            return true;
    return false;
}
// Adds `wid` to a list of MG_MAX_SHOWN; false when it is full.
static bool list_add(uint32_t *list, uint32_t *n, uint32_t wid) {
    if (listed(list, *n, wid))
        return true;
    if (*n == MG_MAX_SHOWN)
        return false;
    list[(*n)++] = wid;
    return true;
}
// Removes `wid` from a list; returns whether it was there.
static bool list_remove(uint32_t *list, uint32_t *n, uint32_t wid) {
    for (uint32_t i = 0; i < *n; i++)
        if (list[i] == wid) {
            list[i] = list[--(*n)];
            return true;
        }
    return false;
}
static bool is_shown(const Client *c, uint32_t wid) {
    return listed(c->shown, c->shown_count, wid);
}
// Records that `wid` is shown elsewhere; false when the client has too many.
static bool add_shown(Client *c, uint32_t wid) { return list_add(c->shown, &c->shown_count, wid); }
static void forget_shown(Client *c, uint32_t wid) { list_remove(c->shown, &c->shown_count, wid); }
static bool is_faded(const Client *c, uint32_t wid) {
    return listed(c->faded, c->faded_count, wid);
}
// Drops the faded windows that two reads in a row do not return: they are gone.
static void prune_faded(Client *c) {
    bool seen[MG_MAX_SHOWN] = {false}, *s = seen;
    const uint32_t *faded = c->faded;
    uint32_t n = c->faded_count;
    void (^take)(uint32_t, CGRect, uint64_t) = ^(uint32_t wid, CGRect r, uint64_t a) {
        (void)r;
        (void)a;
        for (uint32_t i = 0; i < n; i++)
            if (faded[i] == wid)
                s[i] = true;
    };
    NSMutableArray *wids = [NSMutableArray arrayWithCapacity:n];
    for (uint32_t i = 0; i < n; i++)
        [wids addObject:@(faded[i])];
    read_windows(wids, take);
    NSMutableArray *missed = [NSMutableArray array];
    for (uint32_t i = 0; i < n; i++)
        if (!seen[i])
            [missed addObject:@(faded[i])];
    if (missed.count)
        read_windows(missed, take);
    uint32_t kept = 0;
    for (uint32_t i = 0; i < n; i++)
        if (seen[i])
            c->faded[kept++] = c->faded[i];
    c->faded_count = kept;
}
// The alpha `wid` rests at for the client: the one it gave it alone, else 1.
static float rest_of(const Client *c, uint32_t wid) {
    for (uint32_t i = 0; i < c->rested_count; i++)
        if (c->rested[i] == wid)
            return c->rest_alpha[i];
    return 1;
}
// Forgets the rested windows that two reads in a row do not return: they are gone.
static void prune_rested(Client *c) {
    bool seen[MG_MAX_RESTED] = {false}, *s = seen;
    const uint32_t *rested = c->rested;
    uint32_t n = c->rested_count;
    void (^take)(uint32_t, CGRect, uint64_t) = ^(uint32_t wid, CGRect r, uint64_t a) {
        (void)r;
        (void)a;
        for (uint32_t i = 0; i < n; i++)
            if (rested[i] == wid)
                s[i] = true;
    };
    NSMutableArray *wids = [NSMutableArray arrayWithCapacity:n];
    for (uint32_t i = 0; i < n; i++)
        [wids addObject:@(rested[i])];
    if (!read_windows(wids, take))
        return;
    NSMutableArray *missed = [NSMutableArray array];
    for (uint32_t i = 0; i < n; i++)
        if (!seen[i])
            [missed addObject:@(rested[i])];
    if (missed.count && !read_windows(missed, take))
        return;
    uint32_t kept = 0;
    for (uint32_t i = 0; i < n; i++)
        if (seen[i]) {
            c->rested[kept] = c->rested[i];
            c->rest_alpha[kept++] = c->rest_alpha[i];
        }
    c->rested_count = kept;
}
// Records that `wid` rests at `alpha` (1 forgets it); false when the client has too
// many windows resting at another alpha that are still there. The windows are pruned
// at most once per request (`pruned`), as for sublevels.
static bool set_rest(Client *c, uint32_t wid, float alpha, bool *pruned) {
    for (uint32_t i = 0; i < c->rested_count; i++)
        if (c->rested[i] == wid) {
            if (alpha == 1) {
                c->rested[i] = c->rested[--c->rested_count];
                c->rest_alpha[i] = c->rest_alpha[c->rested_count];
            } else
                c->rest_alpha[i] = alpha;
            return true;
        }
    if (alpha == 1)
        return true;
    if (c->rested_count == MG_MAX_RESTED && !*pruned) {
        *pruned = true;
        prune_rested(c);
    }
    if (c->rested_count == MG_MAX_RESTED)
        return false;
    c->rested[c->rested_count] = wid;
    c->rest_alpha[c->rested_count++] = alpha;
    return true;
}
// Records that the client sets the system alpha of `wid`; false when it has too
// many, even without the ones gone.
static bool add_faded(Client *c, uint32_t wid) {
    if (!is_faded(c, wid) && c->faded_count == MG_MAX_SHOWN)
        prune_faded(c);
    return list_add(c->faded, &c->faded_count, wid);
}
// Forgets `wid` as faded; returns whether it was.
static bool forget_faded(Client *c, uint32_t wid) {
    return list_remove(c->faded, &c->faded_count, wid);
}
static CGAffineTransform own_transform(CGRect bounds) {
    // Built by hand: the payload links only Foundation.
    return (CGAffineTransform){1, 0, 0, 1, -bounds.origin.x, -bounds.origin.y};
}
// The `n` windows were just given the transforms of their bounds `before`, read
// before the commit. A move shifts a window's transform along with it, so one that
// moved between that read and the commit keeps showing at its old origin: read them
// again and redo the ones that moved.
static void redo_moved_resets(const uint32_t *wids, const CGRect *before, uint32_t n) {
    if (!n)
        return;
    NSMutableArray *read = [NSMutableArray arrayWithCapacity:n];
    for (uint32_t i = 0; i < n; i++)
        [read addObject:@(wids[i])];
    __block CFTypeRef tx = NULL;
    read_windows(read, ^(uint32_t wid, CGRect r, uint64_t attributes) {
        (void)attributes;
        for (uint32_t i = 0; i < n; i++) {
            if (wids[i] != wid)
                continue;
            if (fabs(r.origin.x - before[i].origin.x) > MG_MOVE_TOLERANCE ||
                fabs(r.origin.y - before[i].origin.y) > MG_MOVE_TOLERANCE) {
                if (!tx)
                    tx = sky.transaction(server.cid);
                if (tx)
                    sky.transaction_transform(tx, wid, 0, 0, own_transform(r));
            }
            break;
        }
    });
    if (tx) {
        sky.commit(tx, 0);
        CFRelease(tx);
    }
}
// Gives every window the client still shows elsewhere its own transform back, at
// the origin read now, and every window whose system alpha it set (in a fade, or to
// rest at) an alpha of 1: the client went away (closed, failed, timed out, or STOP).
static void restore_shown(Client *c) {
    if ((!c->shown_count && !c->faded_count && !c->rested_count) || !can_update) {
        c->shown_count = c->faded_count = c->rested_count = 0;
        return;
    }
    @autoreleasepool {
        @try {
            NSMutableArray *wids = [NSMutableArray arrayWithCapacity:c->shown_count];
            for (uint32_t i = 0; i < c->shown_count; i++)
                [wids addObject:@(c->shown[i])];
            CFTypeRef tx = sky.transaction(server.cid);
            if (tx) {
                // Alphas need no size: every window recorded gets 1, without a read
                // that could miss one still there (one gone takes nothing), as
                // sublevels go back.
                if (can_fade) {
                    for (uint32_t i = 0; i < c->faded_count; i++)
                        sky.transaction_system_alpha(tx, c->faded[i], 1);
                    for (uint32_t i = 0; i < c->rested_count; i++)
                        if (!is_faded(c, c->rested[i]))
                            sky.transaction_system_alpha(tx, c->rested[i], 1);
                }
                uint32_t reset[MG_MAX_SHOWN], *rs = reset;
                CGRect before[MG_MAX_SHOWN], *bs = before;
                __block uint32_t n = 0;
                read_windows(wids, ^(uint32_t wid, CGRect bounds, uint64_t attributes) {
                    (void)attributes;
                    if (!is_shown(c, wid) || n == MG_MAX_SHOWN)
                        return;
                    sky.transaction_transform(tx, wid, 0, 0, own_transform(bounds));
                    rs[n] = wid;
                    bs[n++] = bounds;
                });
                sky.commit(tx, 0);
                CFRelease(tx);
                redo_moved_resets(reset, before, n);
            }
        } @catch (NSException *e) {
            NSLog(@"Meguri Dock bridge restoring transforms: %@", e);
        }
    }
    c->shown_count = c->faded_count = c->rested_count = 0;
}
static bool is_layered(const Client *c, uint32_t wid) {
    for (uint32_t i = 0; i < c->layered_count; i++)
        if (c->layered[i] == wid)
            return true;
    return false;
}
_Static_assert(MG_MAX_SHADED == MG_MAX_LAYERED, "prune_list fits both lists");
// Forgets the windows of a list (of at most MG_MAX_LAYERED) that are gone. A window
// one query misses is read once more before it counts as gone, as in handle_update:
// a reply can miss a window that is still there (forgotten, it would keep its
// sublevel, or go without its shadow, once the client went away).
static void prune_list(uint32_t *list, uint32_t *count) {
    NSMutableArray *wids = [NSMutableArray arrayWithCapacity:*count];
    for (uint32_t i = 0; i < *count; i++)
        [wids addObject:@(list[i])];
    bool alive[MG_MAX_LAYERED] = {false}, *a = alive;
    uint32_t n = *count;
    void (^seen)(uint32_t, CGRect, uint64_t) = ^(uint32_t wid, CGRect bounds, uint64_t attributes) {
        (void)bounds;
        (void)attributes;
        for (uint32_t i = 0; i < n; i++)
            if (list[i] == wid)
                a[i] = true;
    };
    if (!read_windows(wids, seen))
        return;
    NSMutableArray *missed = [NSMutableArray array];
    for (uint32_t i = 0; i < n; i++)
        if (!alive[i])
            [missed addObject:@(list[i])];
    if (missed.count && !read_windows(missed, seen))
        return;
    uint32_t kept = 0;
    for (uint32_t i = 0; i < n; i++)
        if (alive[i])
            list[kept++] = list[i];
    *count = kept;
}
// Records that `wid` has a sublevel other than 0; false when the client has too many
// windows that are still there. The windows are pruned at most once per request
// (`pruned`): when none is gone, reading them all for each entry would only repeat.
static bool add_layered(Client *c, uint32_t wid, bool *pruned) {
    if (is_layered(c, wid))
        return true;
    if (c->layered_count == MG_MAX_LAYERED && !*pruned) {
        *pruned = true;
        prune_list(c->layered, &c->layered_count);
    }
    if (c->layered_count == MG_MAX_LAYERED)
        return false;
    c->layered[c->layered_count++] = wid;
    return true;
}
static void forget_layered(Client *c, uint32_t wid) {
    for (uint32_t i = 0; i < c->layered_count; i++)
        if (c->layered[i] == wid) {
            c->layered[i] = c->layered[--c->layered_count];
            return;
        }
}
// Gives every window the client gave a sublevel 0 back, in one transaction: the
// client went away. A window that is gone takes nothing.
static void restore_layered(Client *c) {
    if (!c->layered_count || !can_layer) {
        c->layered_count = 0;
        return;
    }
    @autoreleasepool {
        @try {
            CFTypeRef tx = sky.transaction(server.cid);
            if (tx) {
                for (uint32_t i = 0; i < c->layered_count; i++)
                    sky.transaction_sublevel(tx, c->layered[i], 0);
                sky.commit(tx, 0);
                CFRelease(tx);
            }
        } @catch (NSException *e) {
            NSLog(@"Meguri Dock bridge restoring sublevels: %@", e);
        }
    }
    c->layered_count = 0;
}
static bool is_shaded(const Client *c, uint32_t wid) {
    return listed(c->shaded, c->shaded_count, wid);
}
// Records that the client takes the shadow of `wid` away; false when it has too
// many windows without their shadow that are still there. Pruned at most once per
// request (`pruned`), as for sublevels.
static bool add_shaded(Client *c, uint32_t wid, bool *pruned) {
    if (is_shaded(c, wid))
        return true;
    if (c->shaded_count == MG_MAX_SHADED && !*pruned) {
        *pruned = true;
        prune_list(c->shaded, &c->shaded_count);
    }
    if (c->shaded_count == MG_MAX_SHADED)
        return false;
    c->shaded[c->shaded_count++] = wid;
    return true;
}
static bool forget_shaded(Client *c, uint32_t wid) {
    return list_remove(c->shaded, &c->shaded_count, wid);
}
// Gives every window whose shadow the client took its shadow back: the client went
// away. A window that is gone takes nothing.
static void restore_shaded(Client *c) {
    if (can_shade)
        for (uint32_t i = 0; i < c->shaded_count; i++) {
            uint64_t tag = MG_TAG_NO_SHADOW;
            sky.clear_tags(server.cid, c->shaded[i], &tag, 64);
        }
    c->shaded_count = 0;
}
// Moves windows and sets what they look like, in one transaction (see protocol.h).
// SHOW scales the window's current size to the visual rectangle; RESET restores the
// transform of its current origin. Both read the windows first, in one query, and
// read the ones it missed once more; a window neither query returns, or one returned
// without a size, is not applied (MG_MOVE_NOT_APPLIED). One neither returns is gone
// and no longer counts as shown. A client may always reset what it showed, also
// after its owner left the managed set. ABOVE and OUT order windows after every
// transform, so that a stand-in comes in or goes with the change it covers; only
// windows of the client's own process are ordered so. RAISE brings a managed window
// to the front, read as for SHOW, and only if that read finds it on screen. ALPHA
// sets the system alpha of a window shown (in the transform's pass); a reset puts
// it back to the alpha it rests at. ALPHA alone sets that alpha, and the window's
// alpha now unless it is fading (its reset sets it then). SUBLEVEL sets the sublevel of a managed window (or gives one this
// client layered 0 back), after every transform and before every order. GROUP puts a
// window of the client into the ordering group of a managed window of another
// process, after the transaction. SHADOW takes a managed window's shadow away or
// gives it back, after the transaction too.
static uint32_t handle_update(Client *c, uint32_t length) {
    const uint8_t *b = c->in + MG_HEADER_SIZE;
    if (length < 8)
        return MG_BAD_REQUEST;
    uint32_t flags = mg_u32(b), count = mg_u32(b + 4);
    if (count == 0 || count > MG_MAX_MOVES || length != 8 + count * MG_UPDATE_ENTRY ||
        (flags & ~MG_MOVE_VERIFY))
        return MG_BAD_REQUEST;
    const uint8_t *entries = b + 8;
    uint32_t all = MG_UPDATE_MOVE | MG_UPDATE_SHOW | MG_UPDATE_RESET | MG_UPDATE_ABOVE |
                   MG_UPDATE_OUT | MG_UPDATE_RAISE | (can_fade ? MG_UPDATE_ALPHA : 0) |
                   (can_layer ? MG_UPDATE_SUBLEVEL : 0) | (can_group ? MG_UPDATE_GROUP : 0) |
                   (can_shade ? MG_UPDATE_SHADOW : 0);
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        uint32_t op = mg_u32(e + 4), base = op & ~MG_UPDATE_SUBLEVEL;
        if (!op || (op & ~all) ||
            ((base & MG_UPDATE_RESET) && (base & (MG_UPDATE_MOVE | MG_UPDATE_SHOW))) ||
            ((base & MG_UPDATE_ABOVE) && ((base & MG_UPDATE_RESET) || !mg_u32(e + 8))) ||
            ((base & MG_UPDATE_OUT) && base != (MG_UPDATE_RESET | MG_UPDATE_OUT)) ||
            ((base & MG_UPDATE_RAISE) && base != MG_UPDATE_RAISE) ||
            ((base & MG_UPDATE_ALPHA) && base != MG_UPDATE_ALPHA &&
             (base & ~MG_UPDATE_MOVE) != (MG_UPDATE_SHOW | MG_UPDATE_ALPHA)) ||
            ((op & MG_UPDATE_GROUP) && (op != MG_UPDATE_GROUP || !mg_u32(e + 8))) ||
            ((op & MG_UPDATE_SHADOW) && (op != MG_UPDATE_SHADOW || mg_u32(e + 8) > 1)))
            return MG_BAD_REQUEST;
    }
    uint32_t status[MG_MAX_MOVES], ops[MG_MAX_MOVES];
    bool moving[MG_MAX_MOVES], found[MG_MAX_MOVES] = {false}, *f = found;
    CGRect bounds[MG_MAX_MOVES], *bs = bounds;
    uint64_t attributes[MG_MAX_MOVES] = {0}, *as = attributes;
    const uint32_t reads = MG_UPDATE_SHOW | MG_UPDATE_RESET | MG_UPDATE_RAISE;
    NSMutableArray *read = [NSMutableArray array];
    // Whether the layered, the rested and the shaded windows were pruned in this
    // request, each.
    bool pruned = false, pruned_rested = false, pruned_shaded = false;
    // The entries that take a shadow away, once the transaction is committed.
    bool shading[MG_MAX_MOVES] = {false};
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        uint32_t wid = mg_u32(e), op = ops[i] = mg_u32(e + 4);
        moving[i] = op & MG_UPDATE_MOVE;
        bool valid = true;
        if (op & MG_UPDATE_MOVE)
            valid = isfinite(mg_f64(e + 12)) && isfinite(mg_f64(e + 20));
        if (op & MG_UPDATE_SHOW) {
            double w = mg_f64(e + 44), h = mg_f64(e + 52);
            valid = valid && isfinite(mg_f64(e + 28)) && isfinite(mg_f64(e + 36)) && isfinite(w) &&
                    isfinite(h) && w > 0 && h > 0;
        }
        if (op & MG_UPDATE_ALPHA) {
            float a = mg_f32(e + 60);
            valid = valid && isfinite(a) && a >= 0 && a <= 1;
        }
        uint32_t base = op & ~MG_UPDATE_SUBLEVEL;
        int32_t sublevel = (int32_t)mg_u32(e + 64);
        bool allowed = true;
        if ((base & ~MG_UPDATE_OUT) == MG_UPDATE_RESET)
            allowed = is_shown(c, wid) || is_faded(c, wid) || may_move(c, wid);
        // An alpha of 1 given back to a window resting at another, also after its
        // owner left the managed set.
        else if (base == MG_UPDATE_ALPHA && mg_f32(e + 60) == 1 && rest_of(c, wid) != 1)
            allowed = true;
        // A shadow given back to a window whose shadow the client took, also after its
        // owner left the managed set.
        else if (base == MG_UPDATE_SHADOW && !mg_u32(e + 8) && is_shaded(c, wid))
            allowed = true;
        else if (base)
            allowed = may_move(c, wid);
        // Whatever else goes with it: a reset is allowed for a window shown that left
        // the managed set, a sublevel other than 0 is not.
        if (op & MG_UPDATE_SUBLEVEL)
            allowed = allowed && (may_move(c, wid) || (sublevel == 0 && is_layered(c, wid)));
        if (base & (MG_UPDATE_ABOVE | MG_UPDATE_OUT | MG_UPDATE_GROUP))
            allowed = allowed && owned_by_peer(c, wid);
        // With a window of another process: what WindowServer makes of a group of
        // one process's windows, or of a loop, was not seen.
        if (base & MG_UPDATE_GROUP) {
            uint32_t parent = mg_u32(e + 8);
            allowed = allowed && parent != wid && !owned_by_peer(c, parent) && may_move(c, parent);
        }
        status[i] = valid && allowed ? MG_OK : MG_MOVE_REFUSED;
        if (status[i] == MG_OK && (op & MG_UPDATE_SUBLEVEL) && sublevel != 0 &&
            !add_layered(c, wid, &pruned))
            status[i] = MG_MOVE_REFUSED;
        if (status[i] == MG_OK && (op & MG_UPDATE_SHOW) && !add_shown(c, wid))
            status[i] = MG_MOVE_REFUSED;
        // Recorded before it is set, so that nothing set goes unrecorded.
        if (status[i] == MG_OK && (op & MG_UPDATE_SHOW) && (op & MG_UPDATE_ALPHA) &&
            !add_faded(c, wid))
            status[i] = MG_MOVE_REFUSED;
        if (status[i] == MG_OK && base == MG_UPDATE_ALPHA &&
            !set_rest(c, wid, mg_f32(e + 60), &pruned_rested))
            status[i] = MG_MOVE_REFUSED;
        // Recorded before it is taken, so that nothing taken goes unrecorded. A window
        // its app draws without a shadow is left as it is.
        if (status[i] == MG_OK && base == MG_UPDATE_SHADOW && mg_u32(e + 8)) {
            uint64_t tags = 0;
            int error = sky.get_tags(server.cid, wid, &tags, 64);
            if (error)
                status[i] = (uint32_t)error;
            else if (!(tags & MG_TAG_NO_SHADOW) || is_shaded(c, wid)) {
                if (add_shaded(c, wid, &pruned_shaded))
                    shading[i] = true;
                else
                    status[i] = MG_MOVE_REFUSED;
            }
        }
        if (status[i] == MG_OK && (op & reads))
            [read addObject:@(wid)];
    }
    void (^take)(uint32_t, CGRect, uint64_t) = ^(uint32_t wid, CGRect r, uint64_t a) {
        for (uint32_t i = 0; i < count; i++)
            if (mg_u32(entries + i * MG_UPDATE_ENTRY) == wid) {
                f[i] = true;
                bs[i] = r;
                as[i] = a;
            }
    };
    read_windows(read, take);
    // A window one query misses is read once more before it counts as gone: a reply
    // can miss a window that is still there. (Its owner is no test: a window another
    // connection gave a transform still has one after its owner released it.)
    NSMutableArray *missed = [NSMutableArray array];
    for (uint32_t i = 0; i < count; i++)
        if (status[i] == MG_OK && (ops[i] & reads) && !found[i])
            [missed addObject:@(mg_u32(entries + i * MG_UPDATE_ENTRY))];
    if (missed.count)
        read_windows(missed, take);
    for (uint32_t i = 0; i < count; i++) {
        if (status[i] != MG_OK || !(ops[i] & reads))
            continue;
        // Gone: what was read for it is not there. Its system alpha stays recorded
        // (a window both reads miss may still be there): only a RESET applied to it,
        // or the client going away, sets it back.
        if (!found[i]) {
            status[i] = MG_MOVE_NOT_APPLIED;
            forget_shown(c, mg_u32(entries + i * MG_UPDATE_ENTRY));
            continue;
        }
        // A raise needs the window on screen; a show or reset needs its size.
        bool applies = (ops[i] & ~MG_UPDATE_SUBLEVEL) == MG_UPDATE_RAISE
                           ? (attributes[i] & MG_ATTRIBUTE_ON_SCREEN) != 0
                           : bounds[i].size.width > 0 && bounds[i].size.height > 0;
        if (!applies)
            status[i] = MG_MOVE_NOT_APPLIED;
    }
    CFTypeRef tx = sky.transaction(server.cid);
    if (!tx)
        return MG_FAILED;
    uint32_t reset[MG_MAX_MOVES], resets = 0;
    CGRect reset_bounds[MG_MAX_MOVES];
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        if (status[i] == MG_OK && (ops[i] & MG_UPDATE_MOVE))
            sky.transaction_move(tx, mg_u32(e), (CGPoint){mg_f64(e + 12), mg_f64(e + 20)});
    }
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        uint32_t wid = mg_u32(e);
        if (status[i] != MG_OK)
            continue;
        if (ops[i] & MG_UPDATE_SHOW) {
            // Screen point (x, y) of the visual rectangle maps to the window's (0, 0),
            // and its far corner to the window's size.
            double sx = bounds[i].size.width / mg_f64(e + 44);
            double sy = bounds[i].size.height / mg_f64(e + 52);
            CGAffineTransform t = {sx, 0, 0, sy, -mg_f64(e + 28) * sx, -mg_f64(e + 36) * sy};
            sky.transaction_transform(tx, wid, 0, 0, t);
            if (ops[i] & MG_UPDATE_ALPHA)
                sky.transaction_system_alpha(tx, wid, mg_f32(e + 60));
        } else if (ops[i] & MG_UPDATE_RESET) {
            sky.transaction_transform(tx, wid, 0, 0, own_transform(bounds[i]));
            forget_shown(c, wid);
            if (forget_faded(c, wid) && can_fade)
                sky.transaction_system_alpha(tx, wid, rest_of(c, wid));
            reset[resets] = wid;
            reset_bounds[resets++] = bounds[i];
        } else if ((ops[i] & MG_UPDATE_ALPHA) && !is_faded(c, wid))
            // A window fading takes the alpha it rests at with the reset that ends
            // its fade: set now, it would show at it until the next frame.
            sky.transaction_system_alpha(tx, wid, mg_f32(e + 60));
    }
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        if (status[i] != MG_OK || !(ops[i] & MG_UPDATE_SUBLEVEL))
            continue;
        int32_t sublevel = (int32_t)mg_u32(e + 64);
        sky.transaction_sublevel(tx, mg_u32(e), sublevel);
        // In the order of the entries, so that the last one for a window decides.
        // There is room: each window an entry other than 0 is for was taken in
        // above, and one forgotten since left its own place free.
        if (sublevel)
            add_layered(c, mg_u32(e), &pruned);
        else
            forget_layered(c, mg_u32(e));
    }
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        if (status[i] != MG_OK)
            continue;
        if (ops[i] & MG_UPDATE_ABOVE)
            sky.transaction_order(tx, mg_u32(e), 1, mg_u32(e + 8));
        else if (ops[i] & MG_UPDATE_OUT)
            sky.transaction_order(tx, mg_u32(e), 0, 0);
        else if (ops[i] & MG_UPDATE_RAISE)
            sky.transaction_order(tx, mg_u32(e), 1, 0);
    }
    sky.commit(tx, 0);
    CFRelease(tx);
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        if (status[i] == MG_OK && (ops[i] & MG_UPDATE_GROUP))
            status[i] = (uint32_t)sky.group(server.cid, mg_u32(e + 8), mg_u32(e), 1);
    }
    // In the order of the entries, so that the last one for a window decides.
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_UPDATE_ENTRY;
        uint32_t wid = mg_u32(e);
        uint64_t tag = MG_TAG_NO_SHADOW;
        if (status[i] != MG_OK || ops[i] != MG_UPDATE_SHADOW)
            continue;
        if (mg_u32(e + 8)) {
            if (!shading[i])
                continue;
            // Recorded again: an entry before may have given it back.
            add_shaded(c, wid, &pruned_shaded);
            status[i] = (uint32_t)sky.set_tags(server.cid, wid, &tag, 64);
        } else if (forget_shaded(c, wid))
            status[i] = (uint32_t)sky.clear_tags(server.cid, wid, &tag, 64);
    }
    redo_moved_resets(reset, reset_bounds, resets);
    if (flags & MG_MOVE_VERIFY)
        verify_moves(entries, count, MG_UPDATE_ENTRY, 12, moving, status);
    uint8_t *out = c->reply + MG_HEADER_SIZE;
    mg_put32(out, count);
    for (uint32_t i = 0; i < count; i++)
        mg_put32(out + 4 + i * 4, status[i]);
    respond(c, MG_OK, 4 + count * 4);
    return MG_OK;
}
// Moves windows of managed processes. By default all moves go into one transaction,
// so they appear together; MG_MOVE_DIRECT moves each window on its own and reports
// WindowServer's error for it. A transaction reports nothing, so a window it did not
// move still counts as moved, unless MG_MOVE_VERIFY reads it back.
static uint32_t handle_move(Client *c, uint32_t length) {
    const uint8_t *b = c->in + MG_HEADER_SIZE;
    if (length < 8)
        return MG_BAD_REQUEST;
    uint32_t flags = mg_u32(b), count = mg_u32(b + 4);
    if (count == 0 || count > MG_MAX_MOVES || length != 8 + count * MG_MOVE_ENTRY ||
        (flags & ~(MG_MOVE_DIRECT | MG_MOVE_REASSOCIATE | MG_MOVE_VERIFY)))
        return MG_BAD_REQUEST;
    const uint8_t *entries = b + 8;
    CFTypeRef tx = (flags & MG_MOVE_DIRECT) ? NULL : sky.transaction(server.cid);
    if (!(flags & MG_MOVE_DIRECT) && !tx)
        return MG_FAILED;
    uint32_t status[MG_MAX_MOVES];
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = entries + i * MG_MOVE_ENTRY;
        uint32_t wid = mg_u32(e);
        CGPoint p = {mg_f64(e + 4), mg_f64(e + 12)};
        status[i] = MG_OK;
        if (!isfinite(p.x) || !isfinite(p.y) || !may_move(c, wid))
            status[i] = MG_MOVE_REFUSED;
        else if (tx)
            sky.transaction_move(tx, wid, p);
        else
            status[i] = (uint32_t)sky.move(server.cid, wid, &p);
    }
    if (tx) {
        sky.commit(tx, 0);
        CFRelease(tx);
    }
    if (flags & MG_MOVE_VERIFY)
        verify_moves(entries, count, MG_MOVE_ENTRY, 4, NULL, status);
    NSMutableArray *moved = (flags & MG_MOVE_REASSOCIATE) ? [NSMutableArray array] : nil;
    uint8_t *out = c->reply + MG_HEADER_SIZE;
    mg_put32(out, count);
    for (uint32_t i = 0; i < count; i++) {
        if (status[i] == MG_OK)
            [moved addObject:@(mg_u32(entries + i * MG_MOVE_ENTRY))];
        mg_put32(out + 4 + i * 4, status[i]);
    }
    // Lets a window moved to another display join that display's Space.
    if (moved.count)
        sky.reassociate(server.cid, (__bridge CFArrayRef)moved);
    respond(c, MG_OK, 4 + count * 4);
    return MG_OK;
}
static void handle(Client *c) {
    const uint8_t *h = c->in;
    uint16_t opcode = mg_u16(h + 6);
    uint32_t length = mg_u32(h + 16), status = MG_OK;
    @autoreleasepool {
        @try {
            switch (opcode) {
            case MG_HELLO: {
                uint8_t *b = c->reply + MG_HEADER_SIZE;
                memset(b, 0, MG_HELLO_SIZE);
                mg_put32(b, (uint32_t)server.identity.pid);
                mg_put32(b + 4, server.identity.uid);
                mg_put32(b + 8, (uint32_t)server.cid);
                mg_put32(b + 12,
                         MG_CAP_SKYLIGHT | (can_move ? MG_CAP_MOVE : 0) |
                             (can_update ? MG_CAP_UPDATE : 0) | (can_fade ? MG_CAP_ALPHA : 0) |
                             (can_layer ? MG_CAP_SUBLEVEL : 0) | (can_group ? MG_CAP_GROUP : 0) |
                             (can_shade ? MG_CAP_SHADOW : 0));
                mg_put64(b + 16, server.identity.start_us);
                memcpy(b + 24, MG_BUILD_ID, strlen(MG_BUILD_ID));
                respond(c, MG_OK, MG_HELLO_SIZE);
                break;
            }
            case MG_STOP:
                respond(c, MG_OK, 0);
                break;
            case MG_MANAGE:
                status = handle_manage(c, length);
                break;
            case MG_MOVE:
                status = handle_move(c, length);
                break;
            case MG_UPDATE:
                status = handle_update(c, length);
                break;
            default:
                status = MG_BAD_OPCODE;
                break;
            }
        } @catch (NSException *e) {
            NSLog(@"Meguri Dock bridge request %u: %@", opcode, e);
            status = MG_FAILED;
        }
    }
    if (status != MG_OK)
        respond(c, status, 0);
}
static void accept_clients(void) {
    // Bound accept work so reconnecting clients cannot starve existing requests.
    for (int accepted = 0; accepted < MG_CLIENTS; accepted++) {
        int fd = accept(server.fd, NULL, NULL);
        if (fd < 0)
            return;
        uid_t uid;
        gid_t gid;
        pid_t peer = 0;
        socklen_t peer_size = sizeof(peer);
        int slot = -1;
        for (int i = 0; i < MG_CLIENTS; i++)
            if (clients[i].fd < 0) {
                slot = i;
                break;
            }
        if (slot < 0 || getpeereid(fd, &uid, &gid) || uid != server.identity.uid ||
            getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &peer, &peer_size) || peer <= 0) {
            close(fd);
            continue;
        }
        int one = 1;
        if (fcntl(fd, F_SETFL, O_NONBLOCK) || fcntl(fd, F_SETFD, FD_CLOEXEC) ||
            setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one))) {
            close(fd);
            continue;
        }
        reset_client(&clients[slot]);
        clients[slot].fd = fd;
        clients[slot].peer = peer;
        clients[slot].activity = now();
    }
}
// Reads what is available of the current request; handles it once complete.
static bool receive(Client *c) {
    ssize_t n = recv(c->fd, c->in + c->received, c->needed - c->received, 0);
    if (n == 0 || (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR))
        return false;
    if (n < 0)
        return true;
    c->received += (size_t)n;
    c->activity = now();
    if (c->received == MG_HEADER_SIZE && c->needed == MG_HEADER_SIZE) {
        uint32_t status = check_header(c);
        if (status != MG_OK) {
            respond(c, status, 0);
            return true;
        }
    }
    if (c->received == c->needed)
        handle(c);
    return true;
}
static void serve(void) {
    for (int i = 0; i < MG_CLIENTS; i++)
        reset_client(&clients[i]);
    bool quitting = false;
    while (!quitting) {
        struct pollfd fds[MG_CLIENTS + 1] = {{.fd = server.fd, .events = POLLIN}};
        for (int i = 0; i < MG_CLIENTS; i++) {
            fds[i + 1].fd = clients[i].fd;
            fds[i + 1].events = clients[i].reply_size ? POLLOUT : POLLIN;
        }
        int ready = poll(fds, MG_CLIENTS + 1, 250);
        if (ready < 0) {
            if (errno == EINTR)
                continue;
            break;
        }
        if (fds[0].revents & (POLLERR | POLLHUP | POLLNVAL))
            break;
        if (fds[0].revents & POLLIN)
            accept_clients();
        for (int i = 0; i < MG_CLIENTS && !quitting; i++) {
            Client *c = &clients[i];
            short events = fds[i + 1].revents;
            if (c->fd < 0)
                continue;
            // Only a client stuck inside a request times out (a partial request, or a
            // reply it does not read). An idle client between requests keeps its
            // connection: the window manager holds one for its whole session.
            bool stuck = (c->received > 0 || c->reply_size) && now() - c->activity > 3;
            if ((events & (POLLERR | POLLNVAL | POLLHUP)) || stuck) {
                quitting = c->stop_after_send;
                close_client(c);
                continue;
            }
            if ((events & POLLIN) && !c->reply_size && !receive(c)) {
                close_client(c);
                continue;
            }
            if ((events & POLLOUT) && c->reply_size) {
                ssize_t n = send(c->fd, c->reply + c->sent, c->reply_size - c->sent, 0);
                if (n > 0) {
                    c->sent += (size_t)n;
                    c->activity = now();
                    if (c->sent == c->reply_size) {
                        if (c->stop_after_send) {
                            quitting = true;
                            break;
                        }
                        if (c->close_after_send)
                            close_client(c);
                        else {
                            c->received = 0;
                            c->needed = MG_HEADER_SIZE;
                            c->reply_size = 0;
                        }
                    }
                } else if (n == 0 || (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR)) {
                    quitting = c->stop_after_send;
                    close_client(c);
                }
            }
        }
    }
    for (int i = 0; i < MG_CLIENTS; i++)
        close_client(&clients[i]);
}
static void *server_main(void *unused) {
    (void)unused;
    @autoreleasepool {
        @try {
            pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
            serve();
        } @catch (NSException *e) {
            NSLog(@"Meguri Dock bridge: %@", e);
        } @finally {
            pthread_mutex_lock(&lifecycle);
            close(server.fd);
            server.fd = -1;
            remove_own_socket();
            server.running = false;
            pthread_mutex_unlock(&lifecycle);
        }
    }
    return NULL;
}
static void resolve_skylight(void) {
    sky = (Sky){
        .window_owner = dlsym(RTLD_DEFAULT, "SLSGetWindowOwner"),
        .connection_pid = dlsym(RTLD_DEFAULT, "SLSConnectionGetPID"),
        .move = dlsym(RTLD_DEFAULT, "SLSMoveWindowWithGroup"),
        .transaction = dlsym(RTLD_DEFAULT, "SLSTransactionCreate"),
        .transaction_move = dlsym(RTLD_DEFAULT, "SLSTransactionMoveWindowWithGroup"),
        .commit = dlsym(RTLD_DEFAULT, "SLSTransactionCommit"),
        .reassociate = dlsym(RTLD_DEFAULT, "SLSReassociateWindowsSpacesByGeometry"),
        .query = dlsym(RTLD_DEFAULT, "SLSWindowQueryWindows"),
        .query_windows = dlsym(RTLD_DEFAULT, "SLSWindowQueryResultCopyWindows"),
        .iterator_count = dlsym(RTLD_DEFAULT, "SLSWindowIteratorGetCount"),
        .iterator_advance = dlsym(RTLD_DEFAULT, "SLSWindowIteratorAdvance"),
        .iterator_wid = dlsym(RTLD_DEFAULT, "SLSWindowIteratorGetWindowID"),
        .iterator_bounds = dlsym(RTLD_DEFAULT, "SLSWindowIteratorGetBounds"),
        .iterator_attributes = dlsym(RTLD_DEFAULT, "SLSWindowIteratorGetAttributes"),
        .transaction_transform = dlsym(RTLD_DEFAULT, "SLSTransactionSetWindowTransform"),
        .transaction_order = dlsym(RTLD_DEFAULT, "SLSTransactionOrderWindow"),
        .transaction_system_alpha = dlsym(RTLD_DEFAULT, "SLSTransactionSetWindowSystemAlpha"),
        .transaction_sublevel = dlsym(RTLD_DEFAULT, "SLSTransactionSetWindowSubLevel"),
        .group = dlsym(RTLD_DEFAULT, "SLSAddWindowToWindowOrderingGroup"),
        .get_tags = dlsym(RTLD_DEFAULT, "SLSGetWindowTags"),
        .set_tags = dlsym(RTLD_DEFAULT, "SLSSetWindowTags"),
        .clear_tags = dlsym(RTLD_DEFAULT, "SLSClearWindowTags"),
    };
    can_move = sky.window_owner && sky.connection_pid && sky.move && sky.transaction &&
               sky.transaction_move && sky.commit && sky.reassociate && sky.query &&
               sky.query_windows && sky.iterator_count && sky.iterator_advance &&
               sky.iterator_wid && sky.iterator_bounds;
    can_update =
        can_move && sky.iterator_attributes && sky.transaction_transform && sky.transaction_order;
    can_fade = can_update && sky.transaction_system_alpha;
    can_layer = can_update && sky.transaction_sublevel;
    can_group = can_update && sky.group;
    can_shade = can_update && sky.get_tags && sky.set_tags && sky.clear_tags;
}
static int start_locked(void) {
    if (server.running)
        return 0;
    char directory[80];
    snprintf(directory, sizeof(directory), "/tmp/meguriwm-%u", getuid());
    struct stat st;
    if (lstat(directory, &st) || !S_ISDIR(st.st_mode) || st.st_uid != getuid() ||
        (st.st_mode & 077) != 0)
        return MG_START_DIRECTORY;
    if (mg_process_identity(getpid(), &server.identity))
        return MG_START_DIRECTORY;
    int (*connection)(void) = dlsym(RTLD_DEFAULT, "SLSMainConnectionID");
    if (!connection)
        return MG_START_SKYLIGHT;
    server.cid = connection();
    resolve_skylight();
    snprintf(server.path, sizeof(server.path), "%s/dock-%d.sock", directory, getpid());
    // Bound and listening under a staging name first, then renamed: the endpoint
    // appears only once it accepts connections, so a client never sees a path that
    // refuses them.
    char staging[sizeof(server.path)];
    if (snprintf(staging, sizeof(staging), "%s.new", server.path) >= (int)sizeof(staging))
        return MG_START_SOCKET;
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0)
        return MG_START_SOCKET;
    struct sockaddr_un address = {.sun_family = AF_UNIX};
    strlcpy(address.sun_path, staging, sizeof(address.sun_path));
    const char *bound = NULL;
    int result = MG_START_SOCKET;
    if (fcntl(fd, F_SETFL, O_NONBLOCK) || fcntl(fd, F_SETFD, FD_CLOEXEC))
        goto fail;
    // A leftover of an interrupted start of this same process, in our 0700 directory.
    unlink(staging);
    if (bind(fd, (struct sockaddr *)&address, sizeof(address)))
        goto fail;
    bound = staging;
    if (chmod(staging, 0600) || lstat(staging, &st))
        goto fail;
    server.device = st.st_dev;
    server.inode = st.st_ino;
    if (listen(fd, MG_CLIENTS))
        goto fail;
    if (renamex_np(staging, server.path, RENAME_EXCL))
        goto fail;
    bound = server.path;
    server.fd = fd;
    server.running = true;
    pthread_t thread;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    int error = pthread_create(&thread, &attr, server_main, NULL);
    pthread_attr_destroy(&attr);
    if (!error)
        return 0;
    result = MG_START_THREAD;
    server.running = false;
    server.fd = -1;
fail:
    close(fd);
    if (bound)
        unlink(bound);
    return result;
}
__attribute__((visibility("default"))) int meguri_dock_start(void) {
    @autoreleasepool {
        pthread_mutex_lock(&lifecycle);
        @try {
            return start_locked();
        } @catch (NSException *e) {
            NSLog(@"Meguri Dock bridge startup: %@", e);
            return MG_START_EXCEPTION;
        } @finally {
            pthread_mutex_unlock(&lifecycle);
        }
    }
}
