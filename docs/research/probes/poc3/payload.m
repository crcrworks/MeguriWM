// Restricted PoC; SLS declarations/conventions from PoC 1 and yabai b2dc8b4.
// Copyright (c) 2019 Åsmund Vikane; MIT notice in ../poc1/LICENSE.yabai.txt.
#import "../poc1/sky.h"
#include "protocol.h"
#include <mach/mach_time.h>
#include <pthread.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/stat.h>
#include <errno.h>
extern int SLSWindowIsOrderedIn(int, uint32_t, uint8_t *);
extern void SLSTransactionMoveWindowWithGroup(CFTypeRef, uint32_t, CGPoint);
typedef struct {
    uint32_t wid, pid, below;
    CGRect bounds;
    CGAffineTransform transform;
    float alpha;
    uint8_t ordered;
} Saved;
static Saved saved[P3_MAX];
static unsigned count;
static int cid;
static double tick_ns;
static int io_all(int fd, void *buf, size_t n, bool writing) {
    while (n) {
        ssize_t k = writing ? send(fd, buf, n, 0) : recv(fd, buf, n, 0);
        if (k < 0 && errno == EINTR) continue;
        if (k <= 0) return -1;
        buf = (char *)buf + k; n -= k;
    }
    return 0;
}
static bool owner_matches(uint32_t wid, uint32_t pid) {
    int owner = 0; pid_t actual = 0;
    return !SLSGetWindowOwner(cid, wid, &owner) &&
        !SLSConnectionGetPID(owner, &actual) && actual == pid && actual != getpid();
}
static Saved *find(uint32_t wid) {
    for (unsigned i = 0; i < count; i++) if (saved[i].wid == wid) return &saved[i];
    return NULL;
}
static int restore(void) {
    // Snapshot contains only fresh fixtures; their initial system alpha is 1.
    for (unsigned i = 0; i < count; i++) if (owner_matches(saved[i].wid, saved[i].pid)) {
        CGPoint p = saved[i].bounds.origin;
        SLSMoveWindowWithGroup(cid, saved[i].wid, &p);
    }
    CFTypeRef tx = SLSTransactionCreate(cid);
    if (!tx) return -20;
    @try {
        for (unsigned i = 0; i < count; i++) if (owner_matches(saved[i].wid, saved[i].pid)) {
            SLSTransactionSetWindowTransform(tx, saved[i].wid, 0, 0, saved[i].transform);
            SLSTransactionSetWindowAlpha(tx, saved[i].wid, saved[i].alpha);
            SLSTransactionSetWindowSystemAlpha(tx, saved[i].wid, 1);
            SLSTransactionOrderWindow(tx, saved[i].wid, saved[i].ordered ? (i || saved[0].below ? 1 : -1) : 0, i ? saved[i-1].wid : saved[0].below);
        }
        SLSTransactionCommit(tx, 1);
    } @finally { CFRelease(tx); }
    return 0;
}
static void handle(P3Request *q, P3Response *r) {
    r->magic = P3_MAGIC; r->dock_pid = getpid(); r->count = count;
    if (q->magic != P3_MAGIC || q->count > P3_MAX) { r->status = -1; return; }
    if (q->command == P3_PING) return;
    if (q->command == P3_SNAPSHOT) {
        if (count || !q->count) { r->status = -2; return; }
        Saved pending[P3_MAX] = {0};
        NSArray *z = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionAll, 0));
        for (unsigned i = 0; i < q->count; i++) {
            P3Entry *e = &q->entries[i]; Saved *s = &pending[i];
            // Only PoC app-bundle processes are accepted, never arbitrary user apps.
            NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:e->pid];
            if (!owner_matches(e->wid, e->pid) || ![app.bundleIdentifier hasPrefix:@"dev.meguri.poc3."]) { r->status = -3; return; }
            for (unsigned j = 0; j < i; j++) if (pending[j].wid == e->wid) { r->status = -3; return; }
            s->wid = e->wid; s->pid = e->pid;
            if (SLSGetWindowBounds(cid, s->wid, &s->bounds) || SLSGetWindowTransform(cid, s->wid, &s->transform) ||
                SLSGetWindowAlpha(cid, s->wid, &s->alpha) || SLSWindowIsOrderedIn(cid, s->wid, &s->ordered)) { r->status = -4; return; }
        }
        // Sort using the captured WindowServer order, independent of manifest order.
        unsigned n = 0;
        for (NSInteger k = (NSInteger)z.count - 1; k >= 0; k--) {
            uint32_t w = [z[k][(id)kCGWindowNumber] unsignedIntValue];
            for (unsigned i = 0; i < q->count; i++) if (pending[i].wid == w) {
                pending[i].below = k + 1 < (NSInteger)z.count ? [z[k+1][(id)kCGWindowNumber] unsignedIntValue] : 0;
                saved[n++] = pending[i];
            }
        }
        if (n != q->count) { r->status = -5; return; }
        count = n; r->count = n; return;
    }
    if (q->command == P3_RESTORE || q->command == P3_STOP) { r->status = restore(); return; }
    if (q->command != P3_STATE && q->command != P3_APPLY) { r->status = -6; return; }
    for (unsigned i = 0; i < q->count; i++) {
        Saved *s = find(q->entries[i].wid);
        if (!s || !owner_matches(s->wid, s->pid)) { r->status = -7; return; }
    }
    if (q->command == P3_STATE) {
        if (q->count != 1) { r->status = -8; return; }
        uint32_t w = q->entries[0].wid; CGRect b = {0}; CGAffineTransform t = {0};
        float a = 0; uint8_t ordered = 0; int level = 0;
        r->status = SLSGetWindowBounds(cid, w, &b);
        SLSGetWindowTransform(cid,w,&t); SLSGetWindowAlpha(cid,w,&a);
        SLSWindowIsOrderedIn(cid,w,&ordered); SLSGetWindowLevel(cid,w,&level);
        double v[] = {b.origin.x,b.origin.y,b.size.width,b.size.height,t.a,t.b,t.c,t.d,t.tx,t.ty,a,ordered,level,SLSGetWindowSubLevel(cid,w)};
        memcpy(r->state,v,sizeof(v)); return;
    }
    uint64_t t0 = mach_absolute_time(); CFTypeRef tx = SLSTransactionCreate(cid);
    if (!tx) { r->status = -20; return; }
    @try {
        for (unsigned i = 0; i < q->count; i++) {
            P3Entry *e = &q->entries[i];
            if (e->flags & P3_SYSTEM_ALPHA) SLSTransactionSetWindowSystemAlpha(tx,e->wid,e->system_alpha);
            if (e->flags & P3_ALPHA) SLSTransactionSetWindowAlpha(tx,e->wid,e->alpha);
            if (e->flags & P3_MOVE) {
                CGPoint p = {e->x,e->y};
                if (q->direct_move) SLSMoveWindowWithGroup(cid,e->wid,&p);
                else SLSTransactionMoveWindowWithGroup(tx,e->wid,p);
            }
            if (e->flags & P3_ORDER) SLSTransactionOrderWindow(tx,e->wid,e->order,0);
        }
        uint64_t t1 = mach_absolute_time(); SLSTransactionCommit(tx,0);
        r->build_ns = (t1-t0)*tick_ns; r->commit_ns = (mach_absolute_time()-t1)*tick_ns;
    } @finally { CFRelease(tx); }
}
static void *server(void *unused) {
    @autoreleasepool { @try {
        cid=SLSMainConnectionID(); mach_timebase_info_data_t tb; mach_timebase_info(&tb); tick_ns=(double)tb.numer/tb.denom;
        pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE,0);
        char name[104]; snprintf(name,sizeof(name),"/tmp/meguri-poc3-%d.sock",getuid());
        int listener=socket(AF_UNIX,SOCK_STREAM,0),yes=1;
        setsockopt(listener,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof(yes));
        struct sockaddr_un addr={.sun_family=AF_UNIX}; strlcpy(addr.sun_path,name,sizeof(addr.sun_path));
        unlink(name); mode_t old=umask(0077); int b=bind(listener,(struct sockaddr*)&addr,sizeof(addr)); umask(old);
        if (b || listen(listener,1)) { close(listener); return NULL; }
        bool stopping=false;
        while (!stopping) {
            int fd=accept(listener,NULL,NULL); if (fd<0) continue;
            setsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof(yes));
            uid_t uid; gid_t gid; if (getpeereid(fd,&uid,&gid) || uid!=getuid()) {close(fd);continue;}
            struct timeval timeout={3,0}; setsockopt(fd,SOL_SOCKET,SO_RCVTIMEO,&timeout,sizeof(timeout)); setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&timeout,sizeof(timeout));
            @try {
                P3Request q;
                while (!io_all(fd,&q,sizeof(q),false)) {
                    @autoreleasepool {
                        P3Response r={0};
                        @try { handle(&q,&r); } @catch(NSException *e) {r.magic=P3_MAGIC;r.status=-99;NSLog(@"PoC3 request: %@",e);}
                        if (io_all(fd,&r,sizeof(r),true)) break;
                        if (q.command==P3_STOP) {stopping=true;break;}
                    }
                }
            } @catch(NSException *e) {NSLog(@"PoC3 session: %@",e);}
            @finally { @try {restore();count=0;} @catch(NSException *e){NSLog(@"PoC3 restore: %@",e);} close(fd); }
        }
        close(listener);unlink(name);
    } @catch(NSException *e) {NSLog(@"PoC3 server: %@",e);} }
    return NULL;
}
__attribute__((constructor)) static void entry(void) {
    @autoreleasepool { @try {pthread_t thread;if(!pthread_create(&thread,NULL,server,NULL))pthread_detach(thread);} @catch(NSException *e){NSLog(@"PoC3 entry: %@",e);} }
}
