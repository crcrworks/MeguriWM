// PoC 2: AX write latency by app type.
//
// For each target app (label:pid), find its first standard window, then measure:
//   * cold first AX contact (create app element + copy windows)
//   * AX size write  -> time until SkyLight notification 807 (resized) for that window
//   * AX position write -> time until notification 806 (moved)
//   * both with AXEnhancedUserInterface forced off and on
//   * a 30-frame 144 Hz "animation" of size+position through AX, and whether the app
//     ends at the requested frame or pulls back
// Original frame and EUI value are restored. Only use on windows the PoC launched itself.
// usage: axlat <out.csv> <label:pid> [label:pid ...]
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#include <mach/mach_time.h>
#include <pthread.h>

extern int SLSMainConnectionID(void);
typedef void (*ConnCallback)(uint32_t type, void *data, size_t len, void *ctx, int cid);
extern int SLSRegisterConnectionNotifyProc(int cid, ConnCallback cb, uint32_t type, void *ctx);
extern int SLSRequestNotificationsForWindows(int cid, uint32_t *wids, int count);
extern int SLSGetWindowBounds(int cid, uint32_t wid, CGRect *r);
extern AXError _AXUIElementGetWindow(AXUIElementRef, uint32_t *);

#define MAX_EVENTS 65536
static struct { uint64_t t; uint32_t type, wid; } events[MAX_EVENTS];
static volatile int nevents;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static double tick_ns;
static FILE *out;

static void on_notify(uint32_t type, void *data, size_t len, void *ctx, int cid) {
    uint32_t wid = 0;
    if (data && len >= 4) memcpy(&wid, data, 4);
    pthread_mutex_lock(&lock);
    if (nevents < MAX_EVENTS) { events[nevents].t = mach_absolute_time(); events[nevents].type = type; events[nevents].wid = wid; ++nevents; }
    pthread_mutex_unlock(&lock);
}

// First notification of `type` for `wid` at or after t0; waits up to timeout_ms. Returns ns or -1.
static double wait_event(uint32_t wid, uint32_t type, uint64_t t0, double timeout_ms) {
    uint64_t deadline = t0 + (uint64_t)(timeout_ms * 1e6 / tick_ns);
    int scanned = 0;
    for (;;) {
        pthread_mutex_lock(&lock);
        int n = nevents;
        for (int i = scanned; i < n; ++i)
            if (events[i].wid == wid && events[i].type == type && events[i].t >= t0) { uint64_t t = events[i].t; pthread_mutex_unlock(&lock); return (t - t0) * tick_ns; }
        pthread_mutex_unlock(&lock);
        // Events are appended in time order; only rescan the tail on the next poll.
        scanned = n;
        if (mach_absolute_time() > deadline) return -1;
        usleep(100);
    }
}

static AXError set_frame_part(AXUIElementRef w, CFStringRef attr, double a, double b, double *ns) {
    AXValueRef v;
    if (CFEqual(attr, kAXSizeAttribute)) { CGSize s = {a, b}; v = AXValueCreate(kAXValueTypeCGSize, &s); }
    else { CGPoint p = {a, b}; v = AXValueCreate(kAXValueTypeCGPoint, &p); }
    uint64_t t0 = mach_absolute_time();
    AXError e = AXUIElementSetAttributeValue(w, attr, v);
    *ns = (mach_absolute_time() - t0) * tick_ns;
    CFRelease(v);
    return e;
}

static void row(const char *app, int eui, const char *kind, int i, double ax_ns, double notify_ns, const char *extra) {
    fprintf(out, "%s,%d,%s,%d,%.0f,%.0f,%s\n", app, eui, kind, i, ax_ns, notify_ns, extra ? extra : "");
    fflush(out);
}

static CGRect ws_bounds(uint32_t wid) { CGRect r = CGRectZero; SLSGetWindowBounds(SLSMainConnectionID(), wid, &r); return r; }

static void measure(const char *label, pid_t pid) {
    // Cold first contact from this process.
    uint64_t c0 = mach_absolute_time();
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    AXUIElementSetMessagingTimeout(app, 1.0);
    CFArrayRef ws = NULL;
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, (CFTypeRef *)&ws);
    double cold_ns = (mach_absolute_time() - c0) * tick_ns;
    AXUIElementRef win = NULL; uint32_t wid = 0;
    for (int attempt = 0; attempt < 150 && !win; ++attempt) {
        for (CFIndex i = 0; ws && i < CFArrayGetCount(ws); ++i) {
            AXUIElementRef w = (AXUIElementRef)CFArrayGetValueAtIndex(ws, i);
            CFTypeRef sub = NULL; AXUIElementCopyAttributeValue(w, kAXSubroleAttribute, &sub);
            uint32_t id = 0; _AXUIElementGetWindow(w, &id);
            bool standard = sub && CFEqual(sub, kAXStandardWindowSubrole);
            if (sub) CFRelease(sub);
            if (standard && id) { win = (AXUIElementRef)CFRetain(w); wid = id; break; }
        }
        if (!win) { if (ws) CFRelease(ws); ws = NULL; usleep(100 * 1000); AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, (CFTypeRef *)&ws); }
    }
    if (ws) CFRelease(ws);
    if (!win) { row(label, -1, "no-window", 0, cold_ns, -1, ""); CFRelease(app); return; }
    row(label, -1, "cold-contact", 0, cold_ns, -1, "");
    SLSRequestNotificationsForWindows(SLSMainConnectionID(), &wid, 1);

    CFTypeRef eui0 = NULL;
    AXUIElementCopyAttributeValue(app, CFSTR("AXEnhancedUserInterface"), &eui0);
    bool eui_orig = eui0 && CFBooleanGetValue(eui0);
    if (eui0) CFRelease(eui0);
    CGRect orig = ws_bounds(wid);
    char info[160];
    snprintf(info, sizeof info, "wid=%u eui_orig=%d orig=%.0fx%.0f@%.0f+%.0f", wid, eui_orig, orig.size.width, orig.size.height, orig.origin.x, orig.origin.y);
    row(label, -1, "window", 0, 0, -1, info);
    fprintf(stderr, "%s pid=%d %s\n", label, pid, info);

    // Working area well inside the 3440x1440 display, away from the menu bar.
    const double X = 300, Y = 200, W = 1000, H = 700;
    double ns;
    for (int eui = 0; eui <= 1; ++eui) {
        AXUIElementSetAttributeValue(app, CFSTR("AXEnhancedUserInterface"), eui ? kCFBooleanTrue : kCFBooleanFalse);
        usleep(300 * 1000);
        set_frame_part(win, kAXSizeAttribute, W, H, &ns); set_frame_part(win, kAXPositionAttribute, X, Y, &ns);
        usleep(400 * 1000);
        for (int i = 0; i < 20; ++i) {
            double w = W + ((i & 1) ? 60 : -60), h = H + ((i & 1) ? 40 : -40);
            uint64_t t0 = mach_absolute_time();
            AXError e = set_frame_part(win, kAXSizeAttribute, w, h, &ns);
            double nt = wait_event(wid, 807, t0, 1000);
            CGRect b = ws_bounds(wid);
            snprintf(info, sizeof info, "err=%d got=%.0fx%.0f", e, b.size.width, b.size.height);
            row(label, eui, "resize", i, ns, nt, info);
            usleep(60 * 1000);
            double x = X + ((i & 1) ? 50 : 0), y = Y + ((i & 1) ? 30 : 0);
            t0 = mach_absolute_time();
            e = set_frame_part(win, kAXPositionAttribute, x, y, &ns);
            nt = wait_event(wid, 806, t0, 1000);
            b = ws_bounds(wid);
            snprintf(info, sizeof info, "err=%d got=%.0f+%.0f", e, b.origin.x, b.origin.y);
            row(label, eui, "move", i, ns, nt, info);
            usleep(60 * 1000);
        }
        // 30-frame animation at a 144 Hz cadence: size then position per frame via AX.
        set_frame_part(win, kAXSizeAttribute, W, H, &ns); set_frame_part(win, kAXPositionAttribute, X, Y, &ns);
        usleep(400 * 1000);
        const double TW = W + 300, TH = H + 200, TX = X + 400, TY = Y + 150;
        uint64_t a0 = mach_absolute_time();
        int late = 0;
        for (int f = 1; f <= 30; ++f) {
            uint64_t slot = a0 + (uint64_t)(f * (1e9 / 144) / tick_ns);
            while (mach_absolute_time() < slot) usleep(50);
            double k = f / 30.0, e2 = k < .5 ? 2 * k * k : 1 - pow(-2 * k + 2, 2) / 2;
            double sz_ns, pos_ns;
            uint64_t f0 = mach_absolute_time();
            set_frame_part(win, kAXSizeAttribute, W + (TW - W) * e2, H + (TH - H) * e2, &sz_ns);
            set_frame_part(win, kAXPositionAttribute, X + (TX - X) * e2, Y + (TY - Y) * e2, &pos_ns);
            double frame_ns = (mach_absolute_time() - f0) * tick_ns;
            if (frame_ns > 1e9 / 144) ++late;
            snprintf(info, sizeof info, "size_ns=%.0f pos_ns=%.0f", sz_ns, pos_ns);
            row(label, eui, "anim-frame", f, frame_ns, -1, info);
        }
        double anim_ns = (mach_absolute_time() - a0) * tick_ns;
        CGRect b0 = ws_bounds(wid);
        usleep(500 * 1000);
        CGRect b1 = ws_bounds(wid);
        snprintf(info, sizeof info, "late=%d target=%.0fx%.0f@%.0f+%.0f end=%.0fx%.0f@%.0f+%.0f after500ms=%.0fx%.0f@%.0f+%.0f", late,
                 TW, TH, TX, TY, b0.size.width, b0.size.height, b0.origin.x, b0.origin.y, b1.size.width, b1.size.height, b1.origin.x, b1.origin.y);
        row(label, eui, "anim-summary", 30, anim_ns, -1, info);
        fprintf(stderr, "  eui=%d %s\n", eui, info);
    }
    // Restore EUI and the original frame.
    AXUIElementSetAttributeValue(app, CFSTR("AXEnhancedUserInterface"), eui_orig ? kCFBooleanTrue : kCFBooleanFalse);
    set_frame_part(win, kAXSizeAttribute, orig.size.width, orig.size.height, &ns);
    set_frame_part(win, kAXPositionAttribute, orig.origin.x, orig.origin.y, &ns);
    usleep(300 * 1000);
    CGRect r = ws_bounds(wid);
    snprintf(info, sizeof info, "restored=%d %.0fx%.0f@%.0f+%.0f", CGRectEqualToRect(r, orig), r.size.width, r.size.height, r.origin.x, r.origin.y);
    row(label, -1, "restore", 0, 0, -1, info);
    CFRelease(win);
    CFRelease(app);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 3) { fprintf(stderr, "usage: axlat <out.csv> <label:pid>...\n"); return 2; }
        mach_timebase_info_data_t tb; mach_timebase_info(&tb); tick_ns = (double)tb.numer / tb.denom;
        if (!AXIsProcessTrusted()) { fprintf(stderr, "not AX trusted\n"); return 1; }
        out = fopen(argv[1], "w");
        fprintf(out, "app,eui,kind,i,ax_ns,notify_ns,extra\n");
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        int cid = SLSMainConnectionID();
        SLSRegisterConnectionNotifyProc(cid, on_notify, 806, NULL);
        SLSRegisterConnectionNotifyProc(cid, on_notify, 807, NULL);
        int n = argc - 2;
        char **targets = argv + 2;
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
            for (int i = 0; i < n; ++i) {
                char label[64]; const char *colon = strchr(targets[i], ':');
                if (!colon) continue;
                snprintf(label, sizeof label, "%.*s", (int)(colon - targets[i]), targets[i]);
                @autoreleasepool { measure(label, atoi(colon + 1)); }
            }
            dispatch_async(dispatch_get_main_queue(), ^{ [NSApp stop:nil]; [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint modifierFlags:0 timestamp:0 windowNumber:0 context:nil subtype:0 data1:0 data2:0] atStart:YES]; });
        });
        [NSApp run];
        fclose(out);
    }
    return 0;
}
