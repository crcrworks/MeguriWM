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
#define MG_MAX_BODY (8u + MG_MAX_MOVES * MG_MOVE_ENTRY)
#define MG_MAX_REPLY (4u + MG_MAX_MOVES * 4u)
// Windows whose owner was checked, per client. Window ids are not reused while
// WindowServer runs, so an entry stays valid until the managed set changes.
#define MG_VERIFIED 512
_Static_assert(sizeof(MG_BUILD_ID) <= MG_BUILD_ID_SIZE + 1, "build ID fits protocol");
_Static_assert(MG_MAX_REPLY >= MG_HELLO_SIZE, "reply buffer fits HELLO");
typedef struct {
    int fd;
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
// of them resolve (MG_CAP_MOVE).
typedef struct {
    int (*window_owner)(int cid, uint32_t wid, int *owner);
    int (*connection_pid)(int cid, pid_t *pid);
    int (*move)(int cid, uint32_t wid, CGPoint *point);
    CFTypeRef (*transaction)(int cid);
    void (*transaction_move)(CFTypeRef tx, uint32_t wid, CGPoint point);
    int (*commit)(CFTypeRef tx, int synchronous);
    void (*reassociate)(int cid, CFArrayRef wids);
} Sky;
static Server server = {.fd = -1};
static Sky sky;
static bool can_move;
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
static void close_client(Client *c) {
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
        return can_move ? (long)MG_MAX_BODY : 0;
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
// Moves windows of managed processes. By default all moves go into one transaction,
// so they appear together; MG_MOVE_DIRECT moves each window on its own and reports
// WindowServer's error for it.
static uint32_t handle_move(Client *c, uint32_t length) {
    const uint8_t *b = c->in + MG_HEADER_SIZE;
    if (length < 8)
        return MG_BAD_REQUEST;
    uint32_t flags = mg_u32(b), count = mg_u32(b + 4);
    if (count == 0 || count > MG_MAX_MOVES || length != 8 + count * MG_MOVE_ENTRY ||
        (flags & ~(MG_MOVE_DIRECT | MG_MOVE_REASSOCIATE)))
        return MG_BAD_REQUEST;
    uint8_t *out = c->reply + MG_HEADER_SIZE;
    mg_put32(out, count);
    CFTypeRef tx = (flags & MG_MOVE_DIRECT) ? NULL : sky.transaction(server.cid);
    if (!(flags & MG_MOVE_DIRECT) && !tx)
        return MG_FAILED;
    NSMutableArray *moved = (flags & MG_MOVE_REASSOCIATE) ? [NSMutableArray array] : nil;
    for (uint32_t i = 0; i < count; i++) {
        const uint8_t *e = b + 8 + i * MG_MOVE_ENTRY;
        uint32_t wid = mg_u32(e);
        CGPoint p = {mg_f64(e + 4), mg_f64(e + 12)};
        uint32_t status = MG_OK;
        if (!isfinite(p.x) || !isfinite(p.y) || !may_move(c, wid))
            status = MG_MOVE_REFUSED;
        else if (tx)
            sky.transaction_move(tx, wid, p);
        else
            status = (uint32_t)sky.move(server.cid, wid, &p);
        if (status == MG_OK)
            [moved addObject:@(wid)];
        mg_put32(out + 4 + i * 4, status);
    }
    if (tx) {
        sky.commit(tx, 0);
        CFRelease(tx);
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
                mg_put32(b + 12, MG_CAP_SKYLIGHT | (can_move ? MG_CAP_MOVE : 0));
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
        int slot = -1;
        for (int i = 0; i < MG_CLIENTS; i++)
            if (clients[i].fd < 0) {
                slot = i;
                break;
            }
        if (slot < 0 || getpeereid(fd, &uid, &gid) || uid != server.identity.uid) {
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
    };
    can_move = sky.window_owner && sky.connection_pid && sky.move && sky.transaction &&
               sky.transaction_move && sky.commit && sky.reassociate;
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
