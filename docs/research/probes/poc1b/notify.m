// PoC 1b: which SkyLight connection notifications fire for window changes, and how fast.
//
// Registers SLSRegisterConnectionNotifyProc for a range of event types, subscribes to
// window-scoped notifications for the PoC fixture windows, then triggers changes on ONE
// fixture window: AX size/position writes (from this process) and WindowServer-side ops
// through the PoC 1 Dock payload (move / transform / alpha / order). Every trigger and every
// notification is timestamped with mach_absolute_time and written to a CSV.
//
// Only touches PoC fixture windows; the payload restores them on RESTORE / disconnect.
// usage: notify <socket> <windows.json> <out.csv> [first_type last_type]
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#include <mach/mach_time.h>
#include <pthread.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include "../poc1/protocol.h"

extern int SLSMainConnectionID(void);
typedef void (*ConnCallback)(uint32_t type, void *data, size_t len, void *ctx, int cid);
extern int SLSRegisterConnectionNotifyProc(int cid, ConnCallback cb, uint32_t type, void *ctx);
extern int SLSRequestNotificationsForWindows(int cid, uint32_t *wids, int count);
extern AXError _AXUIElementGetWindow(AXUIElementRef, uint32_t *);

static FILE *out;
static uint32_t watched[POC_MAX];
static int watched_n;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;

static void log_line(const char *kind, uint32_t type, uint32_t wid, const char *label, size_t len) {
    pthread_mutex_lock(&lock);
    fprintf(out, "%llu,%s,%u,%u,%s,%zu\n", mach_absolute_time(), kind, type, wid, label, len);
    fflush(out);
    pthread_mutex_unlock(&lock);
}

static void on_notify(uint32_t type, void *data, size_t len, void *ctx, int cid) {
    uint32_t wid = 0;
    if (data && len >= 4) memcpy(&wid, data, 4);
    // Keep window-scoped events for fixture windows, and everything small and unscoped.
    bool ours = false;
    for (int i = 0; i < watched_n; ++i) if (watched[i] == wid) ours = true;
    log_line(ours ? "notify" : "other", type, wid, "", len);
}

static int sock_fd = -1;
static int exchange(PRequest *q, PResponse *r) {
    q->magic = POC_MAGIC;
    if (write(sock_fd, q, sizeof *q) != sizeof *q) return -1;
    size_t got = 0;
    while (got < sizeof *r) { ssize_t n = read(sock_fd, (char *)r + got, sizeof *r - got); if (n <= 0) return -2; got += n; }
    return (r->magic == POC_MAGIC) ? r->status : -3;
}

static AXUIElementRef ax_window_for(pid_t pid, uint32_t wid) {
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    CFArrayRef ws = NULL;
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, (CFTypeRef *)&ws);
    AXUIElementRef found = NULL;
    for (CFIndex i = 0; ws && i < CFArrayGetCount(ws); ++i) {
        AXUIElementRef w = (AXUIElementRef)CFArrayGetValueAtIndex(ws, i);
        uint32_t id = 0; _AXUIElementGetWindow(w, &id);
        if (id == wid) { found = (AXUIElementRef)CFRetain(w); break; }
    }
    if (ws) CFRelease(ws);
    CFRelease(app);
    return found;
}

static void ax_set(AXUIElementRef w, double x, double y, double wdt, double hgt, const char *label) {
    CGSize s = {wdt, hgt}; CGPoint p = {x, y};
    AXValueRef sv = AXValueCreate(kAXValueTypeCGSize, &s), pv = AXValueCreate(kAXValueTypeCGPoint, &p);
    log_line("trigger", 0, watched[1], label, 0);
    uint64_t t0 = mach_absolute_time();
    AXError e1 = AXUIElementSetAttributeValue(w, kAXSizeAttribute, sv);
    AXError e2 = AXUIElementSetAttributeValue(w, kAXPositionAttribute, pv);
    uint64_t t1 = mach_absolute_time();
    char buf[96]; snprintf(buf, sizeof buf, "%s-ax-returned(e=%d/%d,ticks=%llu)", label, e1, e2, t1 - t0);
    log_line("trigger", 0, watched[1], buf, 0);
    CFRelease(sv); CFRelease(pv);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 4) { fprintf(stderr, "usage: notify <socket> <windows.json> <out.csv> [first last]\n"); return 2; }
        uint32_t first = argc > 5 ? (uint32_t)atoi(argv[4]) : 700, last = argc > 5 ? (uint32_t)atoi(argv[5]) : 1700;
        NSDictionary *m = [NSJSONSerialization JSONObjectWithData:[NSData dataWithContentsOfFile:@(argv[2])] options:0 error:nil];
        pid_t pid = [m[@"pid"] intValue];
        for (NSDictionary *w in m[@"windows"]) watched[watched_n++] = [w[@"wid"] unsignedIntValue];
        NSDictionary *target = m[@"windows"][1];
        NSArray *b = target[@"bounds"];
        double bx = [b[0] doubleValue], by = [b[1] doubleValue], bw = [b[2] doubleValue], bh = [b[3] doubleValue];

        out = fopen(argv[3], "w");
        fprintf(out, "ticks,kind,type,wid,label,len\n");
        mach_timebase_info_data_t tb; mach_timebase_info(&tb);
        fprintf(stderr, "timebase %u/%u target wid %u\n", tb.numer, tb.denom, watched[1]);

        signal(SIGPIPE, SIG_IGN);
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        int cid = SLSMainConnectionID();
        int registered = 0;
        for (uint32_t t = first; t <= last; ++t) if (SLSRegisterConnectionNotifyProc(cid, on_notify, t, NULL) == 0) ++registered;
        int rq = SLSRequestNotificationsForWindows(cid, watched, watched_n);
        fprintf(stderr, "registered %d types (%u..%u), request-for-windows=%d\n", registered, first, last, rq);

        sock_fd = socket(AF_UNIX, SOCK_STREAM, 0);
        struct sockaddr_un a = {.sun_family = AF_UNIX};
        strlcpy(a.sun_path, argv[1], sizeof a.sun_path);
        if (connect(sock_fd, (struct sockaddr *)&a, sizeof a)) { perror("connect"); return 1; }
        PRequest q = {0}; PResponse r = {0};
        q.command = SNAPSHOT; q.owner_pid = pid; q.count = watched_n;
        for (int i = 0; i < watched_n; ++i) q.entries[i].wid = watched[i];
        if (exchange(&q, &r)) { fprintf(stderr, "snapshot failed\n"); return 1; }

        AXUIElementRef axw = ax_window_for(pid, watched[1]);
        fprintf(stderr, "ax window %s\n", axw ? "found" : "MISSING");

        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
            // The PoC 1 payload drops a session after 3 s without a request: keep it alive.
            void (^pause)(void) = ^{
                for (int k = 0; k < 3; ++k) { usleep(200 * 1000); PRequest qp = {0}; PResponse rp = {0}; qp.command = PING; exchange(&qp, &rp); }
            };
            void (^dock)(uint32_t, double, double, double, const char *) = ^(uint32_t op, double v0, double v1, double v2, const char *label) {
                PRequest q2 = {0}; PResponse r2 = {0};
                q2.command = OPERATE; q2.operation = op; q2.target = watched[1]; q2.relative = watched[0]; q2.method = 0;
                q2.value[0] = v0; q2.value[1] = v1; q2.value[2] = v2;
                log_line("trigger", 0, watched[1], label, 0);
                int st = exchange(&q2, &r2);
                char buf[64]; snprintf(buf, sizeof buf, "%s-dock-returned(%d)", label, st);
                log_line("trigger", 0, watched[1], buf, 0);
            };
            void (^restore)(const char *) = ^(const char *label) {
                PRequest q3 = {0}; PResponse r3 = {0}; q3.command = RESTORE;
                log_line("trigger", 0, watched[1], label, 0); exchange(&q3, &r3);
            };
            pause();
            log_line("phase", 0, 0, "idle-baseline-start", 0); pause(); pause();
            if (axw) {
                ax_set(axw, bx, by, bw + 60, bh + 40, "ax-resize"); pause();
                ax_set(axw, bx + 80, by + 50, bw + 60, bh + 40, "ax-move"); pause();
                ax_set(axw, bx, by, bw, bh, "ax-restore"); pause();
            }
            dock(3, bx + 120, by + 90, 0, "ws-move"); pause();
            restore("ws-move-restore"); pause();
            CGAffineTransform t = CGAffineTransformMakeTranslation(-(bx + 30), -(by + 20));
            {
                PRequest q4 = {0}; PResponse r4 = {0};
                q4.command = OPERATE; q4.operation = 1; q4.target = watched[1]; q4.method = 0;
                double v[6] = {t.a, t.b, t.c, t.d, t.tx, t.ty}; memcpy(q4.value, v, sizeof v);
                log_line("trigger", 0, watched[1], "ws-transform", 0); exchange(&q4, &r4);
                log_line("trigger", 0, watched[1], "ws-transform-dock-returned", 0);
            }
            pause(); restore("ws-transform-restore"); pause();
            dock(2, 0.5, 0, 0, "ws-alpha"); pause(); restore("ws-alpha-restore"); pause();
            dock(4, -1, 0, 0, "ws-order-below"); pause(); restore("ws-order-restore"); pause();
            log_line("phase", 0, 0, "done", 0);
            close(sock_fd);
            dispatch_async(dispatch_get_main_queue(), ^{ [NSApp stop:nil]; [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint modifierFlags:0 timestamp:0 windowNumber:0 context:nil subtype:0 data1:0 data2:0] atStart:YES]; });
        });
        [NSApp run];
        fclose(out);
    }
    return 0;
}
