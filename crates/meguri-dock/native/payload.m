#include "clip.h"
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
// Room in every set of windows a client changed and gives back when it goes away.
#define MG_TRACKED 512
_Static_assert(MG_MAX_SHOWN <= MG_TRACKED && MG_MAX_RESTED <= MG_TRACKED &&
                   MG_MAX_LAYERED <= MG_TRACKED && MG_MAX_SHADED <= MG_TRACKED,
               "every tracked set fits");
_Static_assert(MG_MAX_MOVES <= MG_TRACKED, "an UPDATE's windows fit a read");
typedef struct {
    uint32_t wids[MG_TRACKED];
    uint32_t count, capacity;
} Tracked;
// The windows given an alpha to rest at other than 1, and that alpha, kept in step:
// changed only by `rest_at` and `forget_rests`.
typedef struct {
    Tracked set;
    float alpha[MG_MAX_RESTED];
} Rested;
_Static_assert(MG_MAX_RESTED <= MG_TRACKED, "rested windows fit");
_Static_assert(MG_MAX_CLIPPED <= MG_TRACKED, "clipped windows fit");
typedef struct {
    int fd;
    pid_t peer;
    size_t received, needed, sent, reply_size;
    double activity;
    bool close_after_send, stop_after_send;
    uint8_t in[MG_HEADER_SIZE + MG_MAX_BODY], reply[MG_HEADER_SIZE + MG_MAX_REPLY];
    pid_t managed[MG_MAX_MANAGED];
    uint32_t managed_count;
    uint32_t verified[MG_VERIFIED];
    uint32_t verified_count, verified_next;
    Tracked shown;
    // Kept apart from `shown`, which forgets a window that reads miss, though it may
    // still be there with its alpha.
    Tracked faded;
    Rested rested;
    Tracked layered;
    Tracked shaded;
    Tracked clipped;
} Client;
typedef struct {
    int fd, cid;
    MGDockIdentity identity;
    char path[104];
    dev_t device;
    ino_t inode;
    bool running;
} Server;
typedef struct {
    int (*window_owner)(int cid, uint32_t wid, int *owner);
    int (*connection_pid)(int cid, pid_t *pid);
    int (*move)(int cid, uint32_t wid, CGPoint *point);
    CFTypeRef (*transaction)(int cid);
    void (*transaction_move)(CFTypeRef tx, uint32_t wid, CGPoint point);
    // Returns no error code (a pointer-like value on macOS 26.2), so nothing is read.
    void (*commit)(CFTypeRef tx, int synchronous);
    void (*reassociate)(int cid, CFArrayRef wids);
    // SLSGetWindowBounds is no use for reading windows back: on the connection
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
    int (*get_tags)(int cid, uint32_t wid, uint64_t *tags, int size);
    int (*set_tags)(int cid, uint32_t wid, const uint64_t *tags, int size);
    int (*clear_tags)(int cid, uint32_t wid, const uint64_t *tags, int size);
    // Global top-left-origin screen points, cut after the transform; NULL unclips (an
    // empty region hides the whole window). The other shape calls break another app's
    // bounds or scale it (docs/design/non-stretch-resize.md, section 0).
    void (*global_clip)(CFTypeRef tx, uint32_t wid, CFTypeRef region);
    int (*region_rect)(const CGRect *rect, CFTypeRef *region);
    int (*region_rects)(const CGRect *rects, uint32_t count, CFTypeRef *region);
} Sky;
static Server server = {.fd = -1};
static Sky sky;
static bool can_move, can_update, can_fade, can_layer, can_group, can_shade, can_clip;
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
    c->shown.capacity = c->faded.capacity = MG_MAX_SHOWN;
    c->rested.set.capacity = MG_MAX_RESTED;
    c->layered.capacity = MG_MAX_LAYERED;
    c->shaded.capacity = MG_MAX_SHADED;
    c->clipped.capacity = MG_MAX_CLIPPED;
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
static int index_of(const uint32_t *wids, uint32_t n, uint32_t wid) {
    for (uint32_t i = 0; i < n; i++)
        if (wids[i] == wid)
            return (int)i;
    return -1;
}
static bool is_verified(const Client *c, uint32_t wid) {
    return index_of(c->verified, c->verified_count, wid) >= 0;
}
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
// On this connection, so the query sees anything it committed before.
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
// A window that is gone, or that the query cannot read, counts as not moved: the
// caller then does not act on a position the window may not have.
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
static NSMutableArray *window_array(const uint32_t *wids, uint32_t n) {
    NSMutableArray *array = [NSMutableArray arrayWithCapacity:n];
    for (uint32_t i = 0; i < n; i++)
        [array addObject:@(wids[i])];
    return array;
}
static int tracked_index(const Tracked *t, uint32_t wid) {
    return index_of(t->wids, t->count, wid);
}
static bool tracks(const Tracked *t, uint32_t wid) { return tracked_index(t, wid) >= 0; }
// Moves the last window into place `i` and returns where it was, for what is kept
// alongside.
static uint32_t untrack_at(Tracked *t, uint32_t i) {
    t->wids[i] = t->wids[--t->count];
    return t->count;
}
static bool untrack(Tracked *t, uint32_t wid) {
    int i = tracked_index(t, wid);
    if (i < 0)
        return false;
    untrack_at(t, (uint32_t)i);
    return true;
}
// Reads the `n` windows, marking in `seen` each the reads find. A window one query
// misses is read once more before it counts as gone: a reply can miss a window that is
// still there. False if a query failed, when `seen` tells nothing of what is gone.
static bool read_twice(const uint32_t *wids, uint32_t n, bool *seen,
                       void (^each)(uint32_t wid, CGRect bounds, uint64_t attributes)) {
    void (^take)(uint32_t, CGRect, uint64_t) = ^(uint32_t wid, CGRect r, uint64_t a) {
        for (uint32_t i = 0; i < n; i++)
            if (wids[i] == wid)
                seen[i] = true;
        if (each)
            each(wid, r, a);
    };
    if (!read_windows(window_array(wids, n), take))
        return false;
    NSMutableArray *missed = [NSMutableArray array];
    for (uint32_t i = 0; i < n; i++)
        if (!seen[i])
            [missed addObject:@(wids[i])];
    return !missed.count || read_windows(missed, take);
}
// Forgets the windows that are gone (forgotten while there, one would keep its alpha
// or sublevel, or go without its shadow, once the client went away). A failed query
// forgets none. `alongside`, if given, holds a value per window and is kept in step.
static void prune(Tracked *t, float *alongside) {
    bool seen[MG_TRACKED] = {false};
    if (!read_twice(t->wids, t->count, seen, nil))
        return;
    uint32_t n = t->count, kept = 0;
    for (uint32_t i = 0; i < n; i++)
        if (seen[i]) {
            if (alongside)
                alongside[kept] = alongside[i];
            t->wids[kept++] = t->wids[i];
        }
    t->count = kept;
}
// Whether there is room for one more. A full set is pruned first unless `pruned` is
// NULL or already set: at most once per request, as when none is gone, reading them
// all for each entry would only repeat.
static bool make_room(Tracked *t, bool *pruned, float *alongside) {
    if (t->count == t->capacity && pruned && !*pruned) {
        *pruned = true;
        prune(t, alongside);
    }
    return t->count < t->capacity;
}
static bool track(Tracked *t, uint32_t wid, bool *pruned) {
    if (tracks(t, wid))
        return true;
    if (!make_room(t, pruned, NULL))
        return false;
    t->wids[t->count++] = wid;
    return true;
}
static float rest_of(const Rested *r, uint32_t wid) {
    int i = tracked_index(&r->set, wid);
    return i < 0 ? 1 : r->alpha[i];
}
// Records that the window rests at `alpha`; 1 forgets it. False if there is no room.
static bool rest_at(Rested *r, uint32_t wid, float alpha, bool *pruned) {
    int i = tracked_index(&r->set, wid);
    if (i >= 0) {
        if (alpha == 1) {
            uint32_t last = untrack_at(&r->set, (uint32_t)i);
            r->alpha[i] = r->alpha[last];
        } else
            r->alpha[i] = alpha;
        return true;
    }
    if (alpha == 1)
        return true;
    if (!make_room(&r->set, pruned, r->alpha))
        return false;
    r->alpha[r->set.count] = alpha;
    r->set.wids[r->set.count++] = wid;
    return true;
}
static void forget_rests(Rested *r) { r->set.count = 0; }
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
    __block CFTypeRef tx = NULL;
    read_windows(window_array(wids, n), ^(uint32_t wid, CGRect r, uint64_t attributes) {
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
// Commits what `stage` puts into one transaction; false if there was none. Nothing is
// committed if `stage` raises.
static bool commit_staged(void (^stage)(CFTypeRef tx)) {
    CFTypeRef tx = sky.transaction(server.cid);
    if (!tx)
        return false;
    @try {
        stage(tx);
        sky.commit(tx, 0);
    } @finally {
        CFRelease(tx);
    }
    return true;
}
// For giving back what a client changed as it goes away: an exception is logged, not
// raised.
static void restoring(NSString *what, void (^restore)(void)) {
    @autoreleasepool {
        @try {
            restore();
        } @catch (NSException *e) {
            NSLog(@"Meguri Dock bridge restoring %@: %@", what, e);
        }
    }
}
static void restore_shown(Client *c) {
    if (can_update && (c->shown.count || c->faded.count || c->rested.set.count || c->clipped.count)) {
        uint32_t reset[MG_MAX_SHOWN], *rs = reset;
        CGRect before[MG_MAX_SHOWN], *bs = before;
        __block uint32_t n = 0;
        restoring(@"transforms", ^{
            commit_staged(^(CFTypeRef tx) {
                // Alphas need no size: every window recorded gets 1, without a read
                // that could miss one still there (one gone takes nothing), as
                // sublevels go back.
                if (can_fade) {
                    for (uint32_t i = 0; i < c->faded.count; i++)
                        sky.transaction_system_alpha(tx, c->faded.wids[i], 1);
                    for (uint32_t i = 0; i < c->rested.set.count; i++)
                        if (!tracks(&c->faded, c->rested.set.wids[i]))
                            sky.transaction_system_alpha(tx, c->rested.set.wids[i], 1);
                }
                // As alphas: a window gone takes nothing.
                if (can_clip)
                    for (uint32_t i = 0; i < c->clipped.count; i++)
                        sky.global_clip(tx, c->clipped.wids[i], NULL);
                read_windows(window_array(c->shown.wids, c->shown.count),
                             ^(uint32_t wid, CGRect bounds, uint64_t attributes) {
                                 (void)attributes;
                                 if (!tracks(&c->shown, wid) || n == MG_MAX_SHOWN)
                                     return;
                                 sky.transaction_transform(tx, wid, 0, 0, own_transform(bounds));
                                 rs[n] = wid;
                                 bs[n++] = bounds;
                             });
            });
            redo_moved_resets(rs, bs, n);
        });
    }
    c->shown.count = c->faded.count = c->clipped.count = 0;
    forget_rests(&c->rested);
}
static void restore_layered(Client *c) {
    if (c->layered.count && can_layer)
        restoring(@"sublevels", ^{
            commit_staged(^(CFTypeRef tx) {
                for (uint32_t i = 0; i < c->layered.count; i++)
                    sky.transaction_sublevel(tx, c->layered.wids[i], 0);
            });
        });
    c->layered.count = 0;
}
static void restore_shaded(Client *c) {
    if (can_shade)
        for (uint32_t i = 0; i < c->shaded.count; i++) {
            uint64_t tag = MG_TAG_NO_SHADOW;
            sky.clear_tags(server.cid, c->shaded.wids[i], &tag, 64);
        }
    c->shaded.count = 0;
}
// flags (4) + count (4) + count entries of `size` bytes, as MOVE and UPDATE have them;
// the entries, or NULL if malformed.
static const uint8_t *batch_entries(const Client *c, uint32_t length, uint32_t size,
                                    uint32_t known_flags, uint32_t *flags, uint32_t *count) {
    const uint8_t *b = c->in + MG_HEADER_SIZE;
    if (length < 8)
        return NULL;
    *flags = mg_u32(b);
    *count = mg_u32(b + 4);
    if (*count == 0 || *count > MG_MAX_MOVES || length != 8 + *count * size ||
        (*flags & ~known_flags))
        return NULL;
    return b + 8;
}
static void reply_statuses(Client *c, const uint32_t *status, uint32_t count) {
    uint8_t *out = c->reply + MG_HEADER_SIZE;
    mg_put32(out, count);
    for (uint32_t i = 0; i < count; i++)
        mg_put32(out + 4 + i * 4, status[i]);
    respond(c, MG_OK, 4 + count * 4);
}
// Offsets within an UPDATE entry (protocol.h).
enum {
    AT_OPS = 4,
    AT_ABOVE = 8,
    AT_ORIGIN = 12,
    AT_VISUAL = 28,
    AT_ALPHA = 60,
    AT_SUBLEVEL = 64,
    AT_CLIP = 68,
    AT_RADIUS = 100,
    AT_SCALE = 104,
    AT_ANCHOR = 108,
};
_Static_assert(AT_ANCHOR + 4 == MG_UPDATE_ENTRY, "an UPDATE entry ends with its anchor");
#define MG_UPDATE_CLIPS (MG_UPDATE_CLIP | MG_UPDATE_UNCLIP)
// What goes along with SHOW and changes only how it is shown.
#define MG_UPDATE_SHOW_WITH (MG_UPDATE_TRANSLATE | MG_UPDATE_FILL)
#define MG_UPDATE_READS (MG_UPDATE_SHOW | MG_UPDATE_RESET | MG_UPDATE_RAISE)
typedef struct {
    const uint8_t *entries;
    uint32_t count;
    uint32_t status[MG_MAX_MOVES];
    bool moving[MG_MAX_MOVES], shading[MG_MAX_MOVES];
    // Where the windows to show, reset or raise are, as read before the transaction.
    bool found[MG_MAX_MOVES];
    CGRect bounds[MG_MAX_MOVES];
    uint64_t attributes[MG_MAX_MOVES];
    bool pruned_faded, pruned_layered, pruned_rested, pruned_shaded, pruned_clipped;
    uint32_t resets, reset[MG_MAX_MOVES];
    CGRect reset_bounds[MG_MAX_MOVES];
    // The CLIP entries' regions, made before the transaction and released after it.
    CFTypeRef regions[MG_MAX_MOVES];
} Update;
static const uint8_t *update_entry(const Update *u, uint32_t i) {
    return u->entries + i * MG_UPDATE_ENTRY;
}
static uint32_t update_wid(const Update *u, uint32_t i) { return mg_u32(update_entry(u, i)); }
static uint32_t update_ops(const Update *u, uint32_t i) {
    return mg_u32(update_entry(u, i) + AT_OPS);
}
static uint32_t update_ops_supported(void) {
    return MG_UPDATE_MOVE | MG_UPDATE_SHOW | MG_UPDATE_RESET | MG_UPDATE_ABOVE | MG_UPDATE_OUT |
           MG_UPDATE_RAISE | (can_fade ? MG_UPDATE_ALPHA : 0) |
           (can_layer ? MG_UPDATE_SUBLEVEL : 0) | (can_group ? MG_UPDATE_GROUP : 0) |
           (can_shade ? MG_UPDATE_SHADOW : 0) |
           (can_clip ? MG_UPDATE_CLIPS | MG_UPDATE_SHOW_WITH | MG_UPDATE_BELOW : 0);
}
// Which ops go together (protocol.h); SUBLEVEL goes with any but GROUP and SHADOW.
static bool update_ops_valid(const uint8_t *e, uint32_t supported) {
    uint32_t op = mg_u32(e + AT_OPS), base = op & ~MG_UPDATE_SUBLEVEL, above = mg_u32(e + AT_ABOVE);
    if (!op || (op & ~supported))
        return false;
    if ((base & MG_UPDATE_RESET) &&
        (base & (MG_UPDATE_MOVE | MG_UPDATE_SHOW | MG_UPDATE_CLIPS | MG_UPDATE_BELOW)))
        return false;
    if ((base & MG_UPDATE_ABOVE) && ((base & (MG_UPDATE_RESET | MG_UPDATE_BELOW)) || !above))
        return false;
    if ((base & MG_UPDATE_BELOW) && !above)
        return false;
    if ((base & MG_UPDATE_OUT) && base != (MG_UPDATE_RESET | MG_UPDATE_OUT))
        return false;
    if ((base & MG_UPDATE_RAISE) && base != MG_UPDATE_RAISE)
        return false;
    // Alone, or as a fade: with SHOW and what may go with that, but no order.
    if ((base & MG_UPDATE_ALPHA) && base != MG_UPDATE_ALPHA &&
        (base & ~(MG_UPDATE_MOVE | MG_UPDATE_CLIPS | MG_UPDATE_SHOW_WITH)) !=
            (MG_UPDATE_SHOW | MG_UPDATE_ALPHA))
        return false;
    if ((base & MG_UPDATE_CLIPS) == MG_UPDATE_CLIPS)
        return false;
    if ((base & MG_UPDATE_TRANSLATE) && !(base & MG_UPDATE_SHOW))
        return false;
    if ((base & MG_UPDATE_FILL) && !(base & MG_UPDATE_TRANSLATE))
        return false;
    if ((op & MG_UPDATE_GROUP) && (op != MG_UPDATE_GROUP || !above))
        return false;
    return !(op & MG_UPDATE_SHADOW) || (op == MG_UPDATE_SHADOW && above <= 1);
}
static bool update_values_valid(const uint8_t *e, uint32_t op) {
    if ((op & MG_UPDATE_MOVE) &&
        !(isfinite(mg_f64(e + AT_ORIGIN)) && isfinite(mg_f64(e + AT_ORIGIN + 8))))
        return false;
    if (op & MG_UPDATE_SHOW) {
        double w = mg_f64(e + AT_VISUAL + 16), h = mg_f64(e + AT_VISUAL + 24);
        if (!(isfinite(mg_f64(e + AT_VISUAL)) && isfinite(mg_f64(e + AT_VISUAL + 8)) &&
              isfinite(w) && isfinite(h) && w > 0 && h > 0))
            return false;
    }
    if (op & MG_UPDATE_ALPHA) {
        float a = mg_f32(e + AT_ALPHA);
        if (!(isfinite(a) && a >= 0 && a <= 1))
            return false;
    }
    if (op & MG_UPDATE_CLIP) {
        double x = mg_f64(e + AT_CLIP), y = mg_f64(e + AT_CLIP + 8),
               w = mg_f64(e + AT_CLIP + 16), h = mg_f64(e + AT_CLIP + 24);
        float radius = mg_f32(e + AT_RADIUS), scale = mg_f32(e + AT_SCALE);
        if (!(isfinite(x) && isfinite(y) && isfinite(w) && isfinite(h) && isfinite(x + w) &&
              isfinite(y + h) && fabs(x) <= 1e7 && fabs(y) <= 1e7 && w > 0 && w <= 1e7 &&
              h > 0 && h <= 1e7 && isfinite(radius) && radius >= 0 && isfinite(scale) &&
              scale >= 1 && scale <= 4))
            return false;
    }
    return !(mg_u32(e + AT_ANCHOR) & ~(MG_ANCHOR_RIGHT | MG_ANCHOR_BOTTOM));
}
// Whether this client may apply the entry to its window: one of a managed process, or
// one it changed and gives back.
static bool update_allowed(Client *c, const uint8_t *e, uint32_t op) {
    uint32_t wid = mg_u32(e), base = op & ~(MG_UPDATE_SUBLEVEL | MG_UPDATE_CLIPS),
             above = mg_u32(e + AT_ABOVE);
    int32_t sublevel = (int32_t)mg_u32(e + AT_SUBLEVEL);
    bool allowed = true;
    if ((base & ~MG_UPDATE_OUT) == MG_UPDATE_RESET)
        allowed = tracks(&c->shown, wid) || tracks(&c->faded, wid) || may_move(c, wid);
    else if (base == MG_UPDATE_ALPHA && mg_f32(e + AT_ALPHA) == 1 && rest_of(&c->rested, wid) != 1)
        allowed = true;
    else if (base == MG_UPDATE_SHADOW && !above && tracks(&c->shaded, wid))
        allowed = true;
    else if (base)
        allowed = may_move(c, wid);
    if (op & MG_UPDATE_SUBLEVEL)
        allowed = allowed && (may_move(c, wid) || (sublevel == 0 && tracks(&c->layered, wid)));
    // A stand-in or a backdrop of the client's own is clipped too.
    if (op & MG_UPDATE_CLIP)
        allowed = allowed && (may_move(c, wid) || owned_by_peer(c, wid));
    if (op & MG_UPDATE_UNCLIP)
        allowed = allowed && (tracks(&c->clipped, wid) || may_move(c, wid));
    if (base & (MG_UPDATE_ABOVE | MG_UPDATE_BELOW | MG_UPDATE_OUT | MG_UPDATE_GROUP))
        allowed = allowed && owned_by_peer(c, wid);
    // With a window of another process: what WindowServer makes of a group of
    // one process's windows, or of a loop, was not seen.
    if (base & MG_UPDATE_GROUP)
        allowed = allowed && above != wid && !owned_by_peer(c, above) && may_move(c, above);
    return allowed;
}
// Recorded before it is taken, so that nothing taken goes unrecorded. A window its app
// draws without a shadow is left as it is.
static uint32_t admit_shading(Client *c, Update *u, uint32_t i) {
    uint32_t wid = update_wid(u, i);
    uint64_t tags = 0;
    int error = sky.get_tags(server.cid, wid, &tags, 64);
    if (error)
        return (uint32_t)error;
    if (!(tags & MG_TAG_NO_SHADOW) || tracks(&c->shaded, wid)) {
        if (!track(&c->shaded, wid, &u->pruned_shaded))
            return MG_MOVE_REFUSED;
        u->shading[i] = true;
    }
    return MG_OK;
}
// The entry's status before anything is applied. What it will set is recorded now, so
// that nothing set goes unrecorded; entries are admitted in order, so one sees what
// those before it recorded.
static uint32_t admit_update(Client *c, Update *u, uint32_t i) {
    const uint8_t *e = update_entry(u, i);
    uint32_t wid = mg_u32(e), op = mg_u32(e + AT_OPS), base = op & ~MG_UPDATE_SUBLEVEL;
    // Both checked, whatever the first finds: `may_move` remembers the windows it
    // verified.
    bool valid = update_values_valid(e, op);
    bool allowed = update_allowed(c, e, op);
    if (!valid || !allowed)
        return MG_MOVE_REFUSED;
    if ((op & MG_UPDATE_SUBLEVEL) && mg_u32(e + AT_SUBLEVEL) &&
        !track(&c->layered, wid, &u->pruned_layered))
        return MG_MOVE_REFUSED;
    if ((op & MG_UPDATE_SHOW) && !track(&c->shown, wid, NULL))
        return MG_MOVE_REFUSED;
    if ((op & MG_UPDATE_SHOW) && (op & MG_UPDATE_ALPHA) && !track(&c->faded, wid, &u->pruned_faded))
        return MG_MOVE_REFUSED;
    if ((op & MG_UPDATE_CLIP) && !track(&c->clipped, wid, &u->pruned_clipped))
        return MG_MOVE_REFUSED;
    // 1 is forgotten only once staged (`stage_looks`): forgotten now, a window left at
    // another alpha by a request that fails would not get 1 back with the client.
    float alpha = mg_f32(e + AT_ALPHA);
    if (base == MG_UPDATE_ALPHA && alpha != 1 &&
        !rest_at(&c->rested, wid, alpha, &u->pruned_rested))
        return MG_MOVE_REFUSED;
    if (base == MG_UPDATE_SHADOW && mg_u32(e + AT_ABOVE))
        return admit_shading(c, u, i);
    return MG_OK;
}
// Reads where WindowServer has the windows to show, reset or raise. One it does not
// have, or that is not there to change (no size, or not on screen to raise), is not
// applied.
// (Its owner is no test of a window being gone: a window another connection gave a
// transform still has one after its owner released it.)
static void read_update_windows(Client *c, Update *u) {
    uint32_t wids[MG_MAX_MOVES], n = 0;
    for (uint32_t i = 0; i < u->count; i++)
        if (u->status[i] == MG_OK && (update_ops(u, i) & MG_UPDATE_READS))
            wids[n++] = update_wid(u, i);
    bool seen[MG_MAX_MOVES] = {false};
    bool read = read_twice(wids, n, seen, ^(uint32_t wid, CGRect r, uint64_t a) {
        for (uint32_t i = 0; i < u->count; i++)
            if (update_wid(u, i) == wid) {
                u->found[i] = true;
                u->bounds[i] = r;
                u->attributes[i] = a;
            }
    });
    for (uint32_t i = 0; i < u->count; i++) {
        uint32_t op = update_ops(u, i);
        if (u->status[i] != MG_OK || !(op & MG_UPDATE_READS))
            continue;
        // Not where it is, so not applied. Forgotten only when both reads miss it, not
        // when a query failed (as `prune`); its system alpha stays recorded even then
        // (a window both reads miss may still be there): only a RESET applied to it,
        // or the client going away, sets it back.
        if (!u->found[i]) {
            u->status[i] = MG_MOVE_NOT_APPLIED;
            if (read)
                untrack(&c->shown, update_wid(u, i));
            continue;
        }
        bool applies = (op & ~MG_UPDATE_SUBLEVEL) == MG_UPDATE_RAISE
                           ? (u->attributes[i] & MG_ATTRIBUTE_ON_SCREEN) != 0
                           : u->bounds[i].size.width > 0 && u->bounds[i].size.height > 0;
        if (!applies)
            u->status[i] = MG_MOVE_NOT_APPLIED;
    }
}
static void stage_moves(const Update *u, CFTypeRef tx) {
    for (uint32_t i = 0; i < u->count; i++) {
        const uint8_t *e = update_entry(u, i);
        if (u->status[i] == MG_OK && (update_ops(u, i) & MG_UPDATE_MOVE))
            sky.transaction_move(tx, mg_u32(e),
                                 (CGPoint){mg_f64(e + AT_ORIGIN), mg_f64(e + AT_ORIGIN + 8)});
    }
}
// Screen point (x, y) of the visual rectangle maps to the window's (0, 0), and its far
// corner to the window's size.
static CGAffineTransform shown_transform(CGRect bounds, const uint8_t *visual) {
    double sx = bounds.size.width / mg_f64(visual + 16);
    double sy = bounds.size.height / mg_f64(visual + 24);
    return (CGAffineTransform){sx, 0, 0, sy, -mg_f64(visual) * sx, -mg_f64(visual + 8) * sy};
}
// The visual rectangle by a translation alone, the window at its own size against the
// anchored sides; with `fill`, an axis on which the window is smaller is stretched to the
// rectangle instead.
static CGAffineTransform translated_transform(CGRect bounds, const uint8_t *visual,
                                              uint32_t anchor, bool fill) {
    double vx = mg_f64(visual), vy = mg_f64(visual + 8), vw = mg_f64(visual + 16),
           vh = mg_f64(visual + 24), bw = bounds.size.width, bh = bounds.size.height;
    double sx = 1, sy = 1, x0, y0;
    if (fill && bw < vw) {
        sx = bw / vw;
        x0 = vx;
    } else
        x0 = (anchor & MG_ANCHOR_RIGHT) ? vx + vw - bw : vx;
    if (fill && bh < vh) {
        sy = bh / vh;
        y0 = vy;
    } else
        y0 = (anchor & MG_ANCHOR_BOTTOM) ? vy + vh - bh : vy;
    return (CGAffineTransform){sx, 0, 0, sy, -x0 * sx, -y0 * sy};
}
static CGAffineTransform entry_transform(const uint8_t *e, CGRect bounds) {
    uint32_t op = mg_u32(e + AT_OPS);
    return (op & MG_UPDATE_TRANSLATE)
               ? translated_transform(bounds, e + AT_VISUAL, mg_u32(e + AT_ANCHOR),
                                      op & MG_UPDATE_FILL)
               : shown_transform(bounds, e + AT_VISUAL);
}
// Transforms and system alphas, after the moves: a move shifts the transform.
static void stage_looks(Client *c, Update *u, CFTypeRef tx) {
    for (uint32_t i = 0; i < u->count; i++) {
        if (u->status[i] != MG_OK)
            continue;
        const uint8_t *e = update_entry(u, i);
        uint32_t wid = mg_u32(e), op = mg_u32(e + AT_OPS);
        if (op & MG_UPDATE_SHOW) {
            sky.transaction_transform(tx, wid, 0, 0, entry_transform(e, u->bounds[i]));
            if (op & MG_UPDATE_ALPHA)
                sky.transaction_system_alpha(tx, wid, mg_f32(e + AT_ALPHA));
        } else if (op & MG_UPDATE_RESET) {
            sky.transaction_transform(tx, wid, 0, 0, own_transform(u->bounds[i]));
            untrack(&c->shown, wid);
            if (untrack(&c->faded, wid) && can_fade)
                sky.transaction_system_alpha(tx, wid, rest_of(&c->rested, wid));
            u->reset[u->resets] = wid;
            u->reset_bounds[u->resets++] = u->bounds[i];
        } else if (op & MG_UPDATE_ALPHA) {
            float alpha = mg_f32(e + AT_ALPHA);
            // In the order of the entries, so that the last one for a window decides.
            // There is room: each window an entry other than 1 is for was taken in
            // when admitted, and one forgotten since left its own place free.
            rest_at(&c->rested, wid, alpha, &u->pruned_rested);
            // A window fading takes the alpha it rests at with the reset that ends
            // its fade: set now, it would show at it until the next frame.
            if (!tracks(&c->faded, wid))
                sky.transaction_system_alpha(tx, wid, alpha);
        }
    }
}
// The CLIP entries' regions, before the transaction: an entry whose region cannot be made
// is not applied at all, and reports the error.
static void make_clip_regions(Update *u) {
    for (uint32_t i = 0; i < u->count; i++) {
        const uint8_t *e = update_entry(u, i);
        if (u->status[i] != MG_OK || !(mg_u32(e + AT_OPS) & MG_UPDATE_CLIP))
            continue;
        CGRect clip = {{mg_f64(e + AT_CLIP), mg_f64(e + AT_CLIP + 8)},
                       {mg_f64(e + AT_CLIP + 16), mg_f64(e + AT_CLIP + 24)}};
        CGRect rects[MG_CLIP_MAX_RECTS];
        uint32_t n = mg_clip_rects(clip, mg_f32(e + AT_RADIUS), mg_f32(e + AT_SCALE), rects);
        CFTypeRef region = NULL;
        // None should not come; the plain rect then, which WindowServer widens to a pixel.
        int error = n > 1 ? sky.region_rects(rects, n, &region)
                          : sky.region_rect(n ? &rects[0] : &clip, &region);
        if (!error && !region)
            error = MG_FAILED;
        if (error) {
            if (region)
                CFRelease(region);
            u->status[i] = (uint32_t)error;
            continue;
        }
        u->regions[i] = region;
    }
}
static void release_clip_regions(Update *u) {
    for (uint32_t i = 0; i < u->count; i++)
        if (u->regions[i]) {
            CFRelease(u->regions[i]);
            u->regions[i] = NULL;
        }
}
// After the transforms, which they cut after (in the same commit, so either order shows
// the same), and in the order of the entries, so that the last one for a window decides.
// A RESET of a window this client clipped unclips it too, so that the frame that ends a
// resize is one entry.
static void stage_clips(Client *c, Update *u, CFTypeRef tx) {
    for (uint32_t i = 0; i < u->count; i++) {
        if (u->status[i] != MG_OK)
            continue;
        uint32_t wid = update_wid(u, i), op = update_ops(u, i);
        if (op & MG_UPDATE_CLIP) {
            sky.global_clip(tx, wid, u->regions[i]);
            // Recorded again: an entry before may have unclipped it, which left its own
            // place free. Cannot fail here because every CLIP entry already reserved a
            // slot in `admit_update`.
            track(&c->clipped, wid, &u->pruned_clipped);
        } else if ((op & (MG_UPDATE_UNCLIP | MG_UPDATE_RESET)) && tracks(&c->clipped, wid)) {
            sky.global_clip(tx, wid, NULL);
            untrack(&c->clipped, wid);
        }
    }
}
static void stage_sublevels(Client *c, Update *u, CFTypeRef tx) {
    for (uint32_t i = 0; i < u->count; i++) {
        if (u->status[i] != MG_OK || !(update_ops(u, i) & MG_UPDATE_SUBLEVEL))
            continue;
        uint32_t wid = update_wid(u, i);
        int32_t sublevel = (int32_t)mg_u32(update_entry(u, i) + AT_SUBLEVEL);
        sky.transaction_sublevel(tx, wid, sublevel);
        // In the order of the entries, so that the last one for a window decides.
        // There is room: each window an entry other than 0 is for was taken in
        // when admitted, and one forgotten since left its own place free.
        if (sublevel)
            track(&c->layered, wid, &u->pruned_layered);
        else
            untrack(&c->layered, wid);
    }
}
// After every transform and sublevel, so that a stand-in comes in or goes with the
// change it covers, and an order stays within its sublevel.
static void stage_orders(const Update *u, CFTypeRef tx) {
    for (uint32_t i = 0; i < u->count; i++) {
        if (u->status[i] != MG_OK)
            continue;
        uint32_t wid = update_wid(u, i), op = update_ops(u, i);
        if (op & MG_UPDATE_ABOVE)
            sky.transaction_order(tx, wid, 1, mg_u32(update_entry(u, i) + AT_ABOVE));
        else if (op & MG_UPDATE_BELOW)
            sky.transaction_order(tx, wid, -1, mg_u32(update_entry(u, i) + AT_ABOVE));
        else if (op & MG_UPDATE_OUT)
            sky.transaction_order(tx, wid, 0, 0);
        else if (op & MG_UPDATE_RAISE)
            sky.transaction_order(tx, wid, 1, 0);
    }
}
static bool entry_needs_shift_redo(const uint8_t *e, uint32_t op) {
    return (op & MG_UPDATE_SHOW) && (op & MG_UPDATE_TRANSLATE) &&
           ((mg_u32(e + AT_ANCHOR) & (MG_ANCHOR_RIGHT | MG_ANCHOR_BOTTOM)) ||
            (op & MG_UPDATE_FILL));
}
static bool is_last_transform_for_window(const Update *u, uint32_t i) {
    uint32_t wid = update_wid(u, i);
    for (uint32_t j = i + 1; j < u->count; j++)
        if (u->status[j] == MG_OK && update_wid(u, j) == wid &&
            (update_ops(u, j) & (MG_UPDATE_SHOW | MG_UPDATE_RESET)))
            return false;
    return true;
}
// A window whose final transform in the batch depends on its size (right/bottom anchor or
// FILL) that its app resized between the read and the commit is off by the change: read
// again and redo only that final entry if the size changed.
static void redo_shifted(const Update *u) {
    uint32_t wids[MG_MAX_MOVES], idx[MG_MAX_MOVES], n = 0;
    for (uint32_t i = 0; i < u->count; i++) {
        if (u->status[i] != MG_OK || !is_last_transform_for_window(u, i))
            continue;
        const uint8_t *e = update_entry(u, i);
        if (entry_needs_shift_redo(e, mg_u32(e + AT_OPS))) {
            wids[n] = mg_u32(e);
            idx[n++] = i;
        }
    }
    if (!n)
        return;
    __block CFTypeRef tx = NULL;
    const uint32_t *wids_p = wids, *idx_p = idx;
    read_windows(window_array(wids, n), ^(uint32_t wid, CGRect r, uint64_t attributes) {
        (void)attributes;
        if (!(r.size.width > 0 && r.size.height > 0))
            return;
        for (uint32_t k = 0; k < n; k++) {
            if (wids_p[k] != wid)
                continue;
            uint32_t i = idx_p[k];
            if (r.size.width == u->bounds[i].size.width &&
                r.size.height == u->bounds[i].size.height)
                return;
            if (!tx)
                tx = sky.transaction(server.cid);
            if (tx)
                sky.transaction_transform(tx, wid, 0, 0, entry_transform(update_entry(u, i), r));
            return;
        }
    });
    if (tx) {
        sky.commit(tx, 0);
        CFRelease(tx);
    }
}
static void apply_groups(Update *u) {
    for (uint32_t i = 0; i < u->count; i++)
        if (u->status[i] == MG_OK && (update_ops(u, i) & MG_UPDATE_GROUP))
            u->status[i] = (uint32_t)sky.group(server.cid, mg_u32(update_entry(u, i) + AT_ABOVE),
                                               update_wid(u, i), 1);
}
// In the order of the entries, so that the last one for a window decides.
static void apply_shadows(Client *c, Update *u) {
    for (uint32_t i = 0; i < u->count; i++) {
        if (u->status[i] != MG_OK || update_ops(u, i) != MG_UPDATE_SHADOW)
            continue;
        uint32_t wid = update_wid(u, i);
        uint64_t tag = MG_TAG_NO_SHADOW;
        if (mg_u32(update_entry(u, i) + AT_ABOVE)) {
            if (!u->shading[i])
                continue;
            // Recorded again: an entry before may have given it back.
            track(&c->shaded, wid, &u->pruned_shaded);
            u->status[i] = (uint32_t)sky.set_tags(server.cid, wid, &tag, 64);
        } else if (untrack(&c->shaded, wid))
            u->status[i] = (uint32_t)sky.clear_tags(server.cid, wid, &tag, 64);
    }
}
static uint32_t handle_update(Client *c, uint32_t length) {
    uint32_t flags, count;
    const uint8_t *entries =
        batch_entries(c, length, MG_UPDATE_ENTRY, MG_MOVE_VERIFY, &flags, &count);
    if (!entries)
        return MG_BAD_REQUEST;
    uint32_t supported = update_ops_supported();
    for (uint32_t i = 0; i < count; i++)
        if (!update_ops_valid(entries + i * MG_UPDATE_ENTRY, supported))
            return MG_BAD_REQUEST;
    Update u = {.entries = entries, .count = count}, *up = &u;
    for (uint32_t i = 0; i < count; i++) {
        u.moving[i] = update_ops(&u, i) & MG_UPDATE_MOVE;
        u.status[i] = admit_update(c, &u, i);
    }
    read_update_windows(c, &u);
    bool committed = false;
    @try {
        make_clip_regions(&u);
        committed = commit_staged(^(CFTypeRef tx) {
            stage_moves(up, tx);
            stage_looks(c, up, tx);
            stage_clips(c, up, tx);
            stage_sublevels(c, up, tx);
            stage_orders(up, tx);
        });
    } @finally {
        // Only once committed: WindowServer takes the region with the commit.
        release_clip_regions(&u);
    }
    if (!committed)
        return MG_FAILED;
    apply_groups(&u);
    apply_shadows(c, &u);
    redo_moved_resets(u.reset, u.reset_bounds, u.resets);
    redo_shifted(&u);
    if (flags & MG_MOVE_VERIFY)
        verify_moves(entries, count, MG_UPDATE_ENTRY, AT_ORIGIN, u.moving, u.status);
    reply_statuses(c, u.status, count);
    return MG_OK;
}
static uint32_t handle_move(Client *c, uint32_t length) {
    uint32_t flags, count;
    const uint8_t *entries =
        batch_entries(c, length, MG_MOVE_ENTRY,
                      MG_MOVE_DIRECT | MG_MOVE_REASSOCIATE | MG_MOVE_VERIFY, &flags, &count);
    if (!entries)
        return MG_BAD_REQUEST;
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
    if (flags & MG_MOVE_REASSOCIATE) {
        NSMutableArray *moved = [NSMutableArray array];
        for (uint32_t i = 0; i < count; i++)
            if (status[i] == MG_OK)
                [moved addObject:@(mg_u32(entries + i * MG_MOVE_ENTRY))];
        if (moved.count)
            sky.reassociate(server.cid, (__bridge CFArrayRef)moved);
    }
    reply_statuses(c, status, count);
    return MG_OK;
}
static void handle_hello(Client *c) {
    uint8_t *b = c->reply + MG_HEADER_SIZE;
    memset(b, 0, MG_HELLO_SIZE);
    mg_put32(b, (uint32_t)server.identity.pid);
    mg_put32(b + 4, server.identity.uid);
    mg_put32(b + 8, (uint32_t)server.cid);
    mg_put32(b + 12, MG_CAP_SKYLIGHT | (can_move ? MG_CAP_MOVE : 0) |
                         (can_update ? MG_CAP_UPDATE : 0) | (can_fade ? MG_CAP_ALPHA : 0) |
                         (can_layer ? MG_CAP_SUBLEVEL : 0) | (can_group ? MG_CAP_GROUP : 0) |
                         (can_shade ? MG_CAP_SHADOW : 0) | (can_clip ? MG_CAP_CLIP : 0));
    mg_put64(b + 16, server.identity.start_us);
    memcpy(b + 24, MG_BUILD_ID, strlen(MG_BUILD_ID));
    respond(c, MG_OK, MG_HELLO_SIZE);
}
static void handle(Client *c) {
    const uint8_t *h = c->in;
    uint16_t opcode = mg_u16(h + 6);
    uint32_t length = mg_u32(h + 16), status = MG_OK;
    @autoreleasepool {
        @try {
            switch (opcode) {
            case MG_HELLO:
                handle_hello(c);
                break;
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
        .global_clip = dlsym(RTLD_DEFAULT, "SLSTransactionSetWindowGlobalClipShape"),
        .region_rect = dlsym(RTLD_DEFAULT, "CGSNewRegionWithRect"),
        .region_rects = dlsym(RTLD_DEFAULT, "CGSNewRegionWithRectList"),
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
    can_clip = can_update && sky.global_clip && sky.region_rect && sky.region_rects;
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
