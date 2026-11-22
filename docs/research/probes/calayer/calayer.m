// CALayer overlay probe. Runs in its own process only: it makes its own SkyLight
// windows (overlays and a "subject" window with a known pattern), and in the stall
// mode and with capture --fixture spawns the E2E fixture app and resizes / pictures
// that fixture's window. It never looks up, moves, or captures any other window.
//
//   calayer show    [options]   first finds what a CPU-drawn overlay needs to reach the
//                               screen in this process (cpu_fix), then how many display
//                               frames after ordering in an overlay is on screen: CPU vs
//                               CA layer (colour, IOSurface picture, captured picture);
//                               then whether transform / alpha / global clip of the
//                               window apply to the CA content
//   calayer capture [options]   pictures the subject window under transforms with
//                               SLSHWCaptureWindowList (with / without bit 19), the
//                               IOSurface variants, the seeded variant and
//                               SLSCaptureWindowsContentsToRectWithOptions
//   calayer stall   --fixture PATH [options]
//                               while the fixture's window is resized repeatedly by AX,
//                               a border-painter thread and a stand-in thread update
//                               overlays the CPU way, then the CA way; records the
//                               longest blocking of each call and of a concurrent
//                               SLSWindowQueryWindows
//
// Options (all modes):
//   --display ID       test display (default: $MEGURIWM_TEST_DISPLAY_ID; required)
//   --timeout S        hard stop; overlays and the fixture are cleaned up (default per mode)
//   --out DIR          write PNGs of captures / screen samples there
//   --ca-conn own|main CA context (and its window) on a new connection (default) or
//                      on SLSMainConnectionID()
//   --cpu-fix auto|none|region|caflush|runloop|all|appkit|appkit-all
//                      what the CPU path does beyond crates/meguri-sys/src/overlay.rs
//                      (default auto: tried in that order until an overlay shows)
//   --appkit           start NSApplication (activation policy prohibited) first, as
//                      meguriwm does
// show:    --reps N (5)
// capture: --reps N (15) --subject ca|cpu (ca)  [--fixture PATH: also the fixture's window]
// stall:   --seconds S (8; 60 for a long run) --rounds R (2) --borders N (4)
//          --painter-ms MS (16) --cover-ms MS (50) --recreate-every N (5)
//          --resize-ms MS (16) --query-ms MS (4) --serialize --bridge-conn --no-picture
//
// Output: one JSON object per line on stdout; the fixture's own lines go to stderr.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <IOSurface/IOSurface.h>
#import <ImageIO/ImageIO.h>
#import <QuartzCore/QuartzCore.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <dlfcn.h>
#include <mach/mach.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdatomic.h>
#include <sys/wait.h>

extern char **environ;

// ---------------------------------------------------------------------------
// SkyLight. The calls MeguriWM already makes (crates/meguri-sys/src/overlay.rs) are
// linked; everything new is dlsym'd so a missing symbol only skips that step.

typedef int Cid;
extern Cid SLSMainConnectionID(void);
extern CGError SLSNewConnection(int zero, Cid *cid);
extern CGError SLSReleaseConnection(Cid cid);
extern CGError SLSNewWindow(Cid cid, int kind, float x, float y, CFTypeRef region, uint32_t *wid);
extern CGError SLSReleaseWindow(Cid cid, uint32_t wid);
extern CGError CGSNewRegionWithRect(const CGRect *rect, CFTypeRef *region);
extern CGError SLSSetWindowResolution(Cid cid, uint32_t wid, double resolution);
extern CGError SLSSetWindowOpacity(Cid cid, uint32_t wid, bool opaque);
extern CGError SLSSetWindowTags(Cid cid, uint32_t wid, const uint64_t *tags, int size);
extern CGError SLSWindowSetShadowProperties(uint32_t wid, CFDictionaryRef properties);
extern CGContextRef SLWindowContextCreate(Cid cid, uint32_t wid, CFDictionaryRef options);
extern CGError SLSFlushWindowContentRegion(Cid cid, uint32_t wid, CFTypeRef dirty);
extern CFTypeRef SLSTransactionCreate(Cid cid);
extern CGError SLSTransactionOrderWindow(CFTypeRef tx, uint32_t wid, int order, uint32_t relative);
extern CGError SLSTransactionSetWindowLevel(CFTypeRef tx, uint32_t wid, int level);
extern CGError SLSTransactionSetWindowAlpha(CFTypeRef tx, uint32_t wid, float alpha);
extern CGError SLSTransactionMoveWindowWithGroup(CFTypeRef tx, uint32_t wid, CGPoint origin);
extern CGError SLSTransactionSetWindowTransform(CFTypeRef tx, uint32_t wid, int zero, int also_zero,
                                                CGAffineTransform t);
// Returns nothing usable (docs/research/probes/resize-clip/abi.h): never read.
extern void SLSTransactionCommit(CFTypeRef tx, int synchronous);
extern CGError SLSConnectionGetPID(Cid cid, pid_t *pid);
extern CGError SLSGetWindowOwner(Cid cid, uint32_t wid, Cid *owner);
extern AXError _AXUIElementGetWindow(AXUIElementRef, uint32_t *);
extern CGError SLSWindowThaw(Cid cid, uint32_t wid);
extern CGError SLSGetWindowTransform(Cid cid, uint32_t wid, CGAffineTransform *t);

// Surfaces, as the cgs crate 0.5.3 (rift's compositor) binds a CAContext to a window.
typedef CGError (*AddSurfaceFn)(Cid, uint32_t, uint32_t *);
typedef CGError (*RemoveSurfaceFn)(Cid, uint32_t, uint32_t);
// options 4 = a CA context (contextId in the last argument); 1 = another window.
typedef CGError (*BindSurfaceFn)(Cid, uint32_t, uint32_t, int, int, uint32_t);
typedef CGError (*SurfaceBoundsFn)(Cid, uint32_t, uint32_t, CGRect);
typedef CGError (*SurfaceResolutionFn)(Cid, uint32_t, uint32_t, double);
typedef CGError (*SurfaceOpacityFn)(Cid, uint32_t, uint32_t, bool);
typedef CGError (*OrderSurfaceFn)(Cid, uint32_t, uint32_t, int, uint32_t);
// Capture. Signatures from the disassembly of macOS 26.2 (25C56), see
// docs/research/calayer-overlays.md.
// In ScreenCaptureKit: what SLSHWCaptureWindowList uses for windows that are not
// "default screen capturable" (other apps' windows), through replayd and TCC.
typedef CGError (*SCKProxyFn)(Cid, CFArrayRef, uint32_t, uint32_t, mach_port_t *, bool *, CGRect);
typedef CFArrayRef (*HWCaptureFn)(Cid, const uint32_t *, int, uint32_t);
// The fifth argument, when non-zero, skips the client-side
// SLSConnectionSynchronizeSLSCATransaction and is sent to the server as is.
typedef CFArrayRef (*HWCaptureSeedFn)(Cid, const uint32_t *, int, uint32_t, uint32_t, CGRect);
// token: all 0xff = the caller, as hw_capture_window_list_common passes it. The array
// holds raw window ids (CGSFillListFromCFArray truncates each value to 32 bits).
typedef CGError (*HWToIOSurfaceFn)(const audit_token_t *, Cid, CFArrayRef, uint32_t, uint32_t,
                                   mach_port_t *, bool *, CGRect);
typedef CGError (*ContentsToRectFn)(Cid, const uint32_t *, uint32_t, uint32_t, CGImageRef *, CGRect);
typedef void (*GlobalClipFn)(CFTypeRef, uint32_t, CFTypeRef);
typedef CFTypeRef (*QueryWindowsFn)(Cid, CFArrayRef, uint32_t);
typedef CFTypeRef (*QueryCopyWindowsFn)(CFTypeRef);
typedef int (*IteratorCountFn)(CFTypeRef);
typedef CGImageRef (*DisplayRectFn)(CGDirectDisplayID, CGRect);

static void *sym(const char *name) { return dlsym(RTLD_DEFAULT, name); }

// CAContext is private; its class methods are declared here and sent to the class
// looked up at run time. Method list checked on 26.2 with the ObjC runtime.
@interface NSObject (MGCAContextClass)
+ (id)contextWithCGSConnection:(uint32_t)cid options:(NSDictionary *)options;
+ (BOOL)allowsCGSConnections;
@end
@protocol MGCAContext <NSObject>
@property(retain) CALayer *layer;
@property(readonly) uint32_t contextId;
- (void)invalidate;
@end

// ---------------------------------------------------------------------------
// Utilities.

static double now_ms(void) { return (double)clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e6; }

static void emit(NSDictionary *obj) {
    NSData *d = [NSJSONSerialization dataWithJSONObject:obj options:NSJSONWritingSortedKeys error:nil];
    fwrite(d.bytes, 1, d.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
}

static void sleep_ms(double ms) { usleep((useconds_t)(ms * 1000)); }

static CGDirectDisplayID g_display;
static CGRect g_bounds;
static double g_scale = 1, g_frame_ms = 1000.0 / 60;
static NSString *g_out;
static BOOL g_ca_main;
static atomic_int g_child = 0;

// Windows this process made, for the cleanup. Released at exit; WindowServer would
// drop them with the connection anyway.
#define MAX_OWN 64
static struct { Cid cid; uint32_t wid; } g_own[MAX_OWN];
static int g_own_count;
static pthread_mutex_t g_own_lock = PTHREAD_MUTEX_INITIALIZER;

static void own_add(Cid cid, uint32_t wid) {
    pthread_mutex_lock(&g_own_lock);
    if (g_own_count < MAX_OWN) g_own[g_own_count++] = (typeof(g_own[0])){cid, wid};
    pthread_mutex_unlock(&g_own_lock);
}

static void own_release(Cid cid, uint32_t wid) {
    pthread_mutex_lock(&g_own_lock);
    for (int i = 0; i < g_own_count; i++)
        if (g_own[i].cid == cid && g_own[i].wid == wid) { g_own[i] = g_own[--g_own_count]; break; }
    pthread_mutex_unlock(&g_own_lock);
    SLSReleaseWindow(cid, wid);
}

static void kill_child(void) {
    int pid = atomic_exchange(&g_child, 0);
    if (pid > 0) { kill(pid, SIGTERM); usleep(200000); kill(pid, SIGKILL); waitpid(pid, NULL, WNOHANG); }
}

static void cleanup(void) {
    kill_child();
    pthread_mutex_lock(&g_own_lock);
    for (int i = 0; i < g_own_count; i++) SLSReleaseWindow(g_own[i].cid, g_own[i].wid);
    g_own_count = 0;
    pthread_mutex_unlock(&g_own_lock);
}

static void on_signal(int sig) {
    int pid = atomic_exchange(&g_child, 0);
    if (pid > 0) kill(pid, SIGKILL);
    _exit(128 + sig);
}

static void *watchdog(void *arg) {
    double seconds = *(double *)arg;
    sleep_ms(seconds * 1000);
    emit(@{@"event": @"timeout", @"seconds": @(seconds)});
    cleanup();
    _exit(3);
}

typedef struct {
    double *v, *t; // value and when it ended (uptime ms)
    int n, cap;
} Series;

static void series_add(Series *s, double x) {
    if (s->n == s->cap) {
        s->cap = s->cap ? s->cap * 2 : 256;
        s->v = realloc(s->v, sizeof(double) * s->cap);
        s->t = realloc(s->t, sizeof(double) * s->cap);
    }
    s->t[s->n] = now_ms();
    s->v[s->n++] = x;
}

static void series_free(Series *s) { free(s->v); free(s->t); *s = (Series){0}; }

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return x < y ? -1 : x > y;
}

static NSDictionary *series_stats(Series *s) {
    if (!s->n) return @{@"n": @0};
    double *c = malloc(sizeof(double) * s->n);
    memcpy(c, s->v, sizeof(double) * s->n);
    qsort(c, s->n, sizeof(double), cmp_double);
    int over100 = 0, over400 = 0;
    for (int i = 0; i < s->n; i++) { over100 += c[i] > 100; over400 += c[i] > 400; }
    // The three longest, with when they ended, to line them up across threads.
    NSMutableArray *worst = [NSMutableArray array];
    BOOL *used = calloc(s->n, 1);
    for (int k = 0; k < 3 && k < s->n; k++) {
        int best = -1;
        for (int i = 0; i < s->n; i++) if (!used[i] && (best < 0 || s->v[i] > s->v[best])) best = i;
        used[best] = YES;
        [worst addObject:@[@(s->v[best]), @(s->t[best])]];
    }
    free(used);
    NSDictionary *d = @{@"n": @(s->n), @"p50": @(c[s->n / 2]), @"p99": @(c[(int)((s->n - 1) * 0.99)]),
                        @"max": @(c[s->n - 1]), @"over100": @(over100), @"over400": @(over400),
                        @"worst_ms_at": worst};
    free(c);
    return d;
}

static double median(double *v, int n) {
    if (!n) return 0;
    qsort(v, n, sizeof(double), cmp_double);
    return v[n / 2];
}

static CFDictionaryRef no_shadow(void) {
    return (__bridge_retained CFDictionaryRef) @{@"com.apple.WindowShadowDensity": @0};
}

// ---------------------------------------------------------------------------
// Screen reads (the test display only).

typedef struct {
    size_t w, h;
    uint8_t *px; // BGRA, sRGB
} Bitmap;

static void bitmap_free(Bitmap *b) { free(b->px); b->px = NULL; }

static BOOL bitmap_of(CGImageRef image, Bitmap *out) {
    size_t w = CGImageGetWidth(image), h = CGImageGetHeight(image);
    if (!w || !h) return NO;
    uint8_t *px = calloc(w * h, 4);
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate(px, w, h, 8, w * 4, cs,
                                             kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(cs);
    if (!ctx) { free(px); return NO; }
    CGContextSetBlendMode(ctx, kCGBlendModeCopy);
    CGContextDrawImage(ctx, CGRectMake(0, 0, w, h), image);
    CGContextRelease(ctx);
    *out = (Bitmap){w, h, px};
    return YES;
}

static void write_png(CGImageRef image, NSString *name) {
    if (!g_out || !image) return;
    [NSFileManager.defaultManager createDirectoryAtPath:g_out withIntermediateDirectories:YES attributes:nil error:nil];
    NSURL *url = [NSURL fileURLWithPath:[g_out stringByAppendingPathComponent:[name stringByAppendingString:@".png"]]];
    CGImageDestinationRef dest = CGImageDestinationCreateWithURL((__bridge CFURLRef)url,
                                                                 (__bridge CFStringRef)UTTypePNG.identifier, 1, NULL);
    if (dest) { CGImageDestinationAddImage(dest, image, NULL); CGImageDestinationFinalize(dest); CFRelease(dest); }
}

// A global-point rect of the test display, as pixels.
static BOOL screen_read(CGRect global, Bitmap *out, NSString *png) {
    static DisplayRectFn fn;
    if (!fn) fn = (DisplayRectFn)sym("CGDisplayCreateImageForRect");
    if (!fn) return NO;
    CGImageRef image = fn(g_display, CGRectOffset(global, -g_bounds.origin.x, -g_bounds.origin.y));
    if (!image) return NO;
    if (png) write_png(image, png);
    BOOL ok = bitmap_of(image, out);
    CGImageRelease(image);
    return ok;
}

typedef struct { int r, g, b; } RGB;

static RGB at(const Bitmap *b, size_t x, size_t y) {
    if (x >= b->w) x = b->w - 1;
    if (y >= b->h) y = b->h - 1;
    const uint8_t *p = b->px + (y * b->w + x) * 4;
    return (RGB){p[2], p[1], p[0]};
}

static RGB center_of(const Bitmap *b) { return at(b, b->w / 2, b->h / 2); }

static int diff(RGB a, RGB b) { return abs(a.r - b.r) + abs(a.g - b.g) + abs(a.b - b.b); }

static NSArray *rgb_json(RGB c) { return @[@(c.r), @(c.g), @(c.b)]; }

// Overlay colours, sRGB.
static const double ORANGE[4] = {1.0, 0.5, 0.0, 1.0};
static const double TEAL[4] = {0.0, 0.6, 0.6, 1.0};
static const double NAVY[4] = {0.0, 0.0, 0.45, 1.0};
static BOOL is_orange(RGB c) { return c.r > 200 && c.g > 80 && c.g < 190 && c.b < 90; }
static BOOL is_teal(RGB c) { return c.r < 80 && c.g > 110 && c.b > 110 && abs(c.g - c.b) < 50; }

// Waits until the pixel at the centre of `probe` satisfies `seen` (or, with NULL,
// differs from `baseline` by more than 60). Returns ms from `since` to the first
// read that showed it, and the read before it in `*before_ms` (the change happened
// between the two); -1 on timeout.
static double wait_visible(CGRect probe, RGB baseline, BOOL (*seen)(RGB), double since, double timeout_ms,
                           double *before_ms, RGB *got) {
    double last = since;
    while (now_ms() - since < timeout_ms) {
        Bitmap b = {0};
        double t = now_ms();
        if (!screen_read(probe, &b, nil)) return -2;
        RGB c = center_of(&b);
        bitmap_free(&b);
        if (got) *got = c;
        if (seen ? seen(c) : diff(c, baseline) > 60) {
            if (before_ms) *before_ms = last - since;
            return t - since;
        }
        last = t;
    }
    return -1;
}

// ---------------------------------------------------------------------------
// Overlays.

static const uint64_t TAGS = (1 << 1) | (1 << 9);
static const int LEVEL = 25; // kCGStatusWindowLevel: above the fixture's windows

typedef struct {
    Cid cid;
    uint32_t wid;
    CGRect frame;
    // CPU
    CGContextRef ctx;
    // CA
    id<MGCAContext> context;
    CALayer *root, *content;
    uint32_t sid;
    NSMutableDictionary *timing;
} Overlay;

static uint32_t new_window(Cid cid, CGRect frame, NSMutableDictionary *timing) {
    CFTypeRef region = NULL;
    CGRect local = {CGPointZero, frame.size};
    CGSNewRegionWithRect(&local, &region);
    uint32_t wid = 0;
    double t0 = now_ms();
    CGError e = SLSNewWindow(cid, 2, (float)frame.origin.x, (float)frame.origin.y, region, &wid);
    timing[@"new_window_ms"] = @(now_ms() - t0);
    if (region) CFRelease(region);
    if (e || !wid) { timing[@"new_window_error"] = @(e); return 0; }
    own_add(cid, wid);
    double t1 = now_ms();
    SLSSetWindowResolution(cid, wid, g_scale);
    SLSSetWindowOpacity(cid, wid, false);
    SLSSetWindowTags(cid, wid, &TAGS, 64);
    CFDictionaryRef shadow = no_shadow();
    SLSWindowSetShadowProperties(wid, shadow);
    CFRelease(shadow);
    timing[@"setup_ms"] = @(now_ms() - t1);
    return wid;
}

// What the CPU path does beyond overlay.rs (which flushes with a NULL region and
// thaws). Found by show (or --cpu-fix).
enum { FIX_REGION = 1, FIX_CAFLUSH = 2, FIX_RUNLOOP = 4, FIX_APPKIT = 8 };
static int g_cpu_fix;
static BOOL g_cpu_fix_known;

static void start_appkit(void) {
    if (!NSThread.isMainThread) return;
    NSApplication *app = [NSApplication sharedApplication];
    [app setActivationPolicy:NSApplicationActivationPolicyProhibited];
    (void)NSScreen.mainScreen;
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, false);
}

// overlay.rs `Overlay::flush`: SLSFlushWindowContentRegion (NULL = all of it), then
// SLSWindowThaw.
static void cpu_flush(Overlay *o) {
    CFTypeRef region = NULL;
    if (g_cpu_fix & FIX_REGION) {
        CGRect all = {CGPointZero, o->frame.size};
        CGSNewRegionWithRect(&all, &region);
    }
    SLSFlushWindowContentRegion(o->cid, o->wid, region);
    SLSWindowThaw(o->cid, o->wid);
    if (region) CFRelease(region);
    if (g_cpu_fix & FIX_CAFLUSH) [CATransaction flush];
    if (g_cpu_fix & FIX_RUNLOOP) CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0, true);
}

// overlay.rs `Overlay::fill`.
static void cpu_fill(Overlay *o, const double c[4]) {
    CGRect all = {CGPointZero, o->frame.size};
    CGContextSaveGState(o->ctx);
    CGContextClearRect(o->ctx, all);
    CGContextSetRGBFillColor(o->ctx, c[0], c[1], c[2], c[3]);
    CGContextFillRect(o->ctx, all);
    CGContextFlush(o->ctx);
    CGContextRestoreGState(o->ctx);
    cpu_flush(o);
}

// overlay.rs `Overlay::draw` (a ring: clear, stroke a rounded rect, flush).
static void cpu_ring(Overlay *o, const double c[4], double width, double radius) {
    CGRect all = {CGPointZero, o->frame.size};
    CGContextSaveGState(o->ctx);
    CGContextClearRect(o->ctx, all);
    CGRect r = CGRectInset(all, width / 2, width / 2);
    CGPathRef path = CGPathCreateWithRoundedRect(r, radius, radius, NULL);
    CGContextAddPath(o->ctx, path);
    CGPathRelease(path);
    CGContextSetRGBStrokeColor(o->ctx, c[0], c[1], c[2], c[3]);
    CGContextSetLineWidth(o->ctx, width);
    CGContextStrokePath(o->ctx);
    CGContextFlush(o->ctx);
    CGContextRestoreGState(o->ctx);
    cpu_flush(o);
}

// overlay.rs `Overlay::draw_image`.
static void cpu_image(Overlay *o, CGImageRef image) {
    CGRect all = {CGPointZero, o->frame.size};
    CGContextClearRect(o->ctx, all);
    CGContextDrawImage(o->ctx, all, image);
    CGContextFlush(o->ctx);
    cpu_flush(o);
}

static BOOL cpu_create(Cid cid, CGRect frame, Overlay *o) {
    *o = (Overlay){.cid = cid, .frame = frame, .timing = [NSMutableDictionary dictionary]};
    o->wid = new_window(cid, frame, o->timing);
    if (!o->wid) return NO;
    double t0 = now_ms();
    o->ctx = SLWindowContextCreate(cid, o->wid, NULL);
    o->timing[@"context_ms"] = @(now_ms() - t0);
    return o->ctx != NULL;
}

static CGColorRef srgb(const double c[4]) {
    return CGColorCreateSRGB(c[0], c[1], c[2], c[3]);
}

// The CA window: a plain SkyLight window of kind 2 with one surface bound to a
// CAContext whose root layer fills it. `content` is a sublayer for pictures.
static BOOL ca_create(Cid cid, CGRect frame, Overlay *o) {
    static Class context_class;
    static AddSurfaceFn add;
    static BindSurfaceFn bind;
    static SurfaceBoundsFn bounds;
    static SurfaceResolutionFn resolution;
    static SurfaceOpacityFn opacity;
    static OrderSurfaceFn order;
    if (!context_class) {
        context_class = NSClassFromString(@"CAContext");
        add = (AddSurfaceFn)sym("SLSAddSurface");
        bind = (BindSurfaceFn)sym("SLSBindSurface");
        bounds = (SurfaceBoundsFn)sym("SLSSetSurfaceBounds");
        resolution = (SurfaceResolutionFn)sym("SLSSetSurfaceResolution");
        opacity = (SurfaceOpacityFn)sym("SLSSetSurfaceOpacity");
        order = (OrderSurfaceFn)sym("SLSOrderSurface");
    }
    *o = (Overlay){.cid = cid, .frame = frame, .timing = [NSMutableDictionary dictionary]};
    if (!context_class || !add || !bind || !bounds || !resolution || !opacity || !order) {
        o->timing[@"error"] = @"symbol missing";
        return NO;
    }
    o->wid = new_window(cid, frame, o->timing);
    if (!o->wid) return NO;
    double t0 = now_ms();
    o->context = [context_class contextWithCGSConnection:(uint32_t)cid options:nil];
    o->timing[@"context_ms"] = @(now_ms() - t0);
    if (!o->context) { o->timing[@"error"] = @"contextWithCGSConnection returned nil"; return NO; }
    o->timing[@"context_id"] = @(o->context.contextId);
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    o->root = [CALayer layer];
    o->root.frame = CGRectMake(0, 0, frame.size.width, frame.size.height);
    o->root.contentsScale = g_scale;
    o->content = [CALayer layer];
    o->content.frame = o->root.bounds;
    o->content.contentsScale = g_scale;
    o->content.contentsGravity = kCAGravityTopLeft;
    o->content.masksToBounds = YES;
    [o->root addSublayer:o->content];
    o->context.layer = o->root;
    [CATransaction commit];
    double t1 = now_ms();
    CGError e1 = add(cid, o->wid, &o->sid);
    CGError e2 = o->sid ? bind(cid, o->wid, o->sid, 4, 0, o->context.contextId) : -1;
    CGError e3 = bounds(cid, o->wid, o->sid, o->root.bounds);
    CGError e4 = resolution(cid, o->wid, o->sid, g_scale);
    CGError e5 = opacity(cid, o->wid, o->sid, false);
    CGError e6 = order(cid, o->wid, o->sid, 1, 0);
    o->timing[@"surface_ms"] = @(now_ms() - t1);
    o->timing[@"surface_errors"] = @[@(e1), @(e2), @(e3), @(e4), @(e5), @(e6)];
    double t2 = now_ms();
    [CATransaction flush];
    o->timing[@"first_flush_ms"] = @(now_ms() - t2);
    return !e1 && !e2 && o->sid;
}

// Changes layer properties in an explicit transaction and pushes it out: the probe's
// threads have no run loop, so nothing is committed implicitly.
static double ca_update(void (^change)(void)) {
    double t0 = now_ms();
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    change();
    [CATransaction commit];
    [CATransaction flush];
    return now_ms() - t0;
}

static void overlay_destroy(Overlay *o) {
    static RemoveSurfaceFn remove;
    if (!remove) remove = (RemoveSurfaceFn)sym("SLSRemoveSurface");
    if (o->context) {
        if (o->sid && remove) remove(o->cid, o->wid, o->sid);
        ca_update(^{ o->context.layer = nil; });
        [o->context invalidate];
        o->context = nil;
        o->root = o->content = nil;
    }
    if (o->ctx) { CGContextRelease(o->ctx); o->ctx = NULL; }
    if (o->wid) own_release(o->cid, o->wid);
    o->wid = 0;
}

static double order_in(Overlay *o) {
    double t0 = now_ms();
    CFTypeRef tx = SLSTransactionCreate(o->cid);
    SLSTransactionSetWindowLevel(tx, o->wid, LEVEL);
    SLSTransactionSetWindowAlpha(tx, o->wid, 1);
    SLSTransactionOrderWindow(tx, o->wid, 1, 0);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
    return now_ms() - t0;
}

static void order_out(Overlay *o) {
    CFTypeRef tx = SLSTransactionCreate(o->cid);
    SLSTransactionOrderWindow(tx, o->wid, 0, 0);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
}

// The fixture's pattern (tools/fixture/fixture.m --paint, docs/research/probes/
// resize-clip/README.md), measured from the top-left in points: red left of x = 256,
// blue right of it, white vertical stripes at x % 32 in [8,12), black horizontal
// stripes at y % 32 in [8,12), a yellow 4 pt edge, magenta 12 pt corner squares.
static void pattern_pixel(double x, double y, double w, double h, uint8_t *bgra) {
    uint8_t r, g, b;
    BOOL corner = (x < 16 || x >= w - 16) && (y < 16 || y >= h - 16) &&
                  !(x < 4 || x >= w - 4 || y < 4 || y >= h - 4);
    if (x < 4 || x >= w - 4 || y < 4 || y >= h - 4) { r = 255; g = 255; b = 0; }
    else if (corner) { r = 255; g = 0; b = 255; }
    else if (fmod(x, 32) >= 8 && fmod(x, 32) < 12) { r = g = b = 255; }
    else if (fmod(y, 32) >= 8 && fmod(y, 32) < 12) { r = g = b = 0; }
    else if (x < 256) { r = 220; g = 30; b = 30; }
    else { r = 30; g = 30; b = 220; }
    bgra[0] = b; bgra[1] = g; bgra[2] = r; bgra[3] = 255;
}

static CGImageRef pattern_image(CGSize pt, BOOL orange_body) {
    size_t w = (size_t)(pt.width * g_scale), h = (size_t)(pt.height * g_scale);
    uint8_t *px = malloc(w * h * 4);
    for (size_t y = 0; y < h; y++)
        for (size_t x = 0; x < w; x++) {
            uint8_t *p = px + (y * w + x) * 4;
            double X = x / g_scale, Y = y / g_scale;
            if (orange_body) {
                // Orange body, yellow 4 pt edge, a magenta 24 pt square at the top-left.
                BOOL edge = X < 4 || X >= pt.width - 4 || Y < 4 || Y >= pt.height - 4;
                BOOL mark = X < 28 && Y < 28 && !edge;
                p[0] = edge || mark ? (mark ? 255 : 0) : 0;
                p[1] = edge ? 255 : mark ? 0 : 128;
                p[2] = 255;
                p[3] = 255;
            } else {
                pattern_pixel(X, Y, pt.width, pt.height, p);
            }
        }
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate(px, w, h, 8, w * 4, cs, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    CGImageRef image = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    CGColorSpaceRelease(cs);
    free(px);
    return image;
}

// An IOSurface the probe fills itself (pixels, BGRA), as a picture would arrive.
static IOSurfaceRef surface_of(CGImageRef image) {
    size_t w = CGImageGetWidth(image), h = CGImageGetHeight(image);
    NSDictionary *props = @{(id)kIOSurfaceWidth: @(w), (id)kIOSurfaceHeight: @(h),
                            (id)kIOSurfaceBytesPerElement: @4, (id)kIOSurfacePixelFormat: @((uint32_t)'BGRA')};
    IOSurfaceRef s = IOSurfaceCreate((__bridge CFDictionaryRef)props);
    if (!s) return NULL;
    IOSurfaceLock(s, 0, NULL);
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate(IOSurfaceGetBaseAddress(s), w, h, 8, IOSurfaceGetBytesPerRow(s), cs,
                                             kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    CGContextDrawImage(ctx, CGRectMake(0, 0, w, h), image);
    CGContextRelease(ctx);
    CGColorSpaceRelease(cs);
    IOSurfaceUnlock(s, 0, NULL);
    return s;
}

static Cid new_connection(void) {
    Cid cid = 0;
    if (SLSNewConnection(0, &cid) || !cid) return 0;
    return cid;
}

static Cid ca_connection(Cid own) { return g_ca_main ? SLSMainConnectionID() : own; }

// ---------------------------------------------------------------------------
// Capture.

static const uint32_t CAPTURE_OPTIONS = (1u << 11) | (1u << 8); // MeguriWM's
static const uint32_t IGNORE_DEFORMING = 1u << 19;                // kSLSCaptureIgnoreDeformingTransforms

typedef struct {
    CGImageRef image;     // when the method returns one
    IOSurfaceRef surface; // when it returns a surface
    CGError error;
    double ms;
} Shot;

static void shot_free(Shot *p) {
    if (p->image) CGImageRelease(p->image);
    if (p->surface) CFRelease(p->surface);
    *p = (Shot){0};
}

static Shot capture(NSString *method, Cid cid, uint32_t wid, CGRect frame) {
    Shot p = {0};
    double t0 = now_ms();
    if ([method hasPrefix:@"hw"]) {
        static HWCaptureFn fn;
        if (!fn) fn = (HWCaptureFn)sym("SLSHWCaptureWindowList");
        uint32_t opts = CAPTURE_OPTIONS | ([method isEqualToString:@"hw19"] ? IGNORE_DEFORMING : 0);
        CFArrayRef a = fn ? fn(cid, &wid, 1, opts) : NULL;
        if (a && CFArrayGetCount(a) > 0) p.image = CGImageRetain((CGImageRef)CFArrayGetValueAtIndex(a, 0));
        if (a) CFRelease(a);
    } else if ([method hasPrefix:@"seed"]) {
        static HWCaptureSeedFn fn;
        if (!fn) fn = (HWCaptureSeedFn)sym("SLSHWCaptureWindowListInRectWithSeed");
        CFArrayRef a = fn ? fn(cid, &wid, 1, CAPTURE_OPTIONS, 1, CGRectNull) : NULL;
        if (a && CFArrayGetCount(a) > 0) p.image = CGImageRetain((CGImageRef)CFArrayGetValueAtIndex(a, 0));
        if (a) CFRelease(a);
    } else if ([method hasPrefix:@"iossck"]) {
        static SCKProxyFn fn;
        if (!fn) {
            dlopen("/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit", RTLD_LAZY);
            fn = (SCKProxyFn)sym("SLSHWCaptureWindowListToIOSurfaceProxying");
        }
        uint32_t opts = CAPTURE_OPTIONS | ([method hasSuffix:@"19"] ? IGNORE_DEFORMING : 0);
        const void *ids[1] = {(const void *)(uintptr_t)wid};
        CFArrayRef a = CFArrayCreate(NULL, ids, 1, NULL);
        mach_port_t port = MACH_PORT_NULL;
        bool flag = false;
        p.error = fn ? fn(cid, a, opts, 0, &port, &flag, CGRectNull) : -20;
        CFRelease(a);
        if (!p.error && port) {
            p.surface = IOSurfaceLookupFromMachPort(port);
            mach_port_deallocate(mach_task_self(), port);
        }
    } else if ([method hasPrefix:@"ios"]) {
        static HWToIOSurfaceFn fn;
        if (!fn) fn = (HWToIOSurfaceFn)sym("SLSHWCaptureWindowListToIOSurfaceProxied");
        uint32_t opts = CAPTURE_OPTIONS | ([method hasSuffix:@"19"] ? IGNORE_DEFORMING : 0);
        audit_token_t token;
        memset(&token, 0xff, sizeof token);
        if ([method hasPrefix:@"iostoken"]) {
            // This process's own audit token instead of "all 0xff".
            mach_msg_type_number_t n = TASK_AUDIT_TOKEN_COUNT;
            task_info(mach_task_self(), TASK_AUDIT_TOKEN, (task_info_t)&token, &n);
        }
        const void *ids[1] = {(const void *)(uintptr_t)wid};
        CFArrayRef a = CFArrayCreate(NULL, ids, 1, NULL);
        mach_port_t port = MACH_PORT_NULL;
        bool flag = false;
        p.error = fn ? fn(&token, cid, a, opts, 0, &port, &flag, CGRectNull) : -20;
        CFRelease(a);
        if (!p.error && port) {
            p.surface = IOSurfaceLookupFromMachPort(port);
            mach_port_deallocate(mach_task_self(), port);
        }
    } else if ([method hasPrefix:@"ctr"]) {
        static ContentsToRectFn fn;
        if (!fn) fn = (ContentsToRectFn)sym("SLSCaptureWindowsContentsToRectWithOptions");
        // CGWindowImageOption bits here: 1 = ignore framing, 8 = best resolution.
        uint32_t opts = 1 | 8 | ([method hasSuffix:@"19"] ? IGNORE_DEFORMING : 0);
        CGRect rect = [method hasPrefix:@"ctrframe"] ? frame : CGRectNull;
        CGImageRef image = NULL;
        p.error = fn ? fn(cid, &wid, 1, opts, &image, rect) : -20;
        p.image = image;
    }
    p.ms = now_ms() - t0;
    return p;
}

// The pattern's geometry in a picture, in its pixels: along the middle row, the first
// yellow column, the red-to-blue edge and the period of the white stripes; along a
// column in the red part, the first yellow row and the period of the black stripes.
typedef struct {
    int (*get)(void *, size_t, size_t, RGB *);
    void *ctx;
    size_t w, h;
} Reader;

static int read_bitmap(void *ctx, size_t x, size_t y, RGB *out) { *out = at(ctx, x, y); return 1; }

static char classify(RGB c) {
    if (c.r > 180 && c.g > 180 && c.b < 90) return 'Y';
    if (c.r > 180 && c.b > 180 && c.g < 90) return 'M';
    if (c.r > 190 && c.g > 190 && c.b > 190) return 'W';
    if (c.r < 60 && c.g < 60 && c.b < 60) return 'K';
    if (c.r > 150 && c.g < 90 && c.b < 90) return 'R';
    if (c.b > 150 && c.r < 90 && c.g < 90) return 'B';
    return '.';
}

static NSDictionary *geometry(Reader r) {
    if (!r.w || !r.h) return @{};
    size_t y = r.h / 2;
    long first_yellow = -1, red_blue = -1, last_yellow = -1;
    NSMutableArray *white_starts = [NSMutableArray array];
    char prev = 0;
    for (size_t x = 0; x < r.w; x++) {
        RGB c; r.get(r.ctx, x, y, &c);
        char k = classify(c);
        if (k == 'Y') { if (first_yellow < 0) first_yellow = (long)x; last_yellow = (long)x; }
        if (k == 'B' && red_blue < 0 && prev == 'R') red_blue = (long)x;
        if (k == 'B' && red_blue < 0) {
            // The edge can fall in a white stripe: the first blue after any red.
            for (long back = (long)x - 1; back >= 0 && back > (long)x - 40 * (long)g_scale; back--) {
                RGB d; r.get(r.ctx, (size_t)back, y, &d);
                if (classify(d) == 'R') { red_blue = (long)x; break; }
            }
        }
        if (k == 'W' && prev != 'W') [white_starts addObject:@(x)];
        if (k == 'R' || k == 'B' || k == 'W' || k == 'Y') prev = k;
    }
    double period_x = 0;
    if (white_starts.count >= 3)
        period_x = ([white_starts[white_starts.count - 2] doubleValue] - [white_starts[1] doubleValue]) /
                   (double)(white_starts.count - 3 ?: 1);
    size_t x = (size_t)(100 * g_scale) < r.w ? (size_t)(100 * g_scale) : r.w / 4;
    long first_yellow_row = -1, last_yellow_row = -1;
    NSMutableArray *black_starts = [NSMutableArray array];
    prev = 0;
    for (size_t yy = 0; yy < r.h; yy++) {
        RGB c; r.get(r.ctx, x, yy, &c);
        char k = classify(c);
        if (k == 'Y') { if (first_yellow_row < 0) first_yellow_row = (long)yy; last_yellow_row = (long)yy; }
        if (k == 'K' && prev != 'K') [black_starts addObject:@(yy)];
        prev = k;
    }
    double period_y = 0;
    if (black_starts.count >= 3)
        period_y = ([black_starts[black_starts.count - 2] doubleValue] - [black_starts[1] doubleValue]) /
                   (double)(black_starts.count - 3 ?: 1);
    return @{@"first_yellow_x": @(first_yellow), @"last_yellow_x": @(last_yellow), @"red_blue_x": @(red_blue),
             @"white_period_x": @(period_x), @"first_yellow_y": @(first_yellow_row),
             @"last_yellow_y": @(last_yellow_row), @"black_period_y": @(period_y),
             @"expected_unstretched": @{@"first_yellow_x": @0, @"red_blue_x": @(256 * g_scale),
                                        @"white_period_x": @(32 * g_scale), @"black_period_y": @(32 * g_scale)}};
}

typedef struct {
    const uint8_t *base;
    size_t row;
} SurfaceRead;

static int read_surface(void *ctx, size_t x, size_t y, RGB *out) {
    SurfaceRead *s = ctx;
    const uint8_t *p = s->base + y * s->row + x * 4;
    *out = (RGB){p[2], p[1], p[0]};
    return 1;
}

static NSString *fourcc(uint32_t f) {
    char c[5] = {(char)(f >> 24), (char)(f >> 16), (char)(f >> 8), (char)f, 0};
    for (int i = 0; i < 4; i++) if (c[i] < 32 || c[i] > 126) return [NSString stringWithFormat:@"0x%08x", f];
    return @(c);
}

// The cost of reading a picture as cover.rs does: every 8th pixel of every row in
// steps of 8, FNV-hashed (Blocks), after either copying the CGImage's bytes
// (Pixels::of) or locking the IOSurface.
static NSDictionary *read_cost(Shot *p) {
    double t0 = now_ms();
    uint64_t hash = 0xcbf29ce484222325ull;
    size_t w = 0, h = 0, row = 0;
    const uint8_t *base = NULL;
    CFDataRef data = NULL;
    if (p->surface) {
        IOSurfaceLock(p->surface, kIOSurfaceLockReadOnly, NULL);
        base = IOSurfaceGetBaseAddress(p->surface);
        w = IOSurfaceGetWidth(p->surface); h = IOSurfaceGetHeight(p->surface); row = IOSurfaceGetBytesPerRow(p->surface);
    } else if (p->image) {
        data = CGDataProviderCopyData(CGImageGetDataProvider(p->image));
        base = data ? CFDataGetBytePtr(data) : NULL;
        w = CGImageGetWidth(p->image); h = CGImageGetHeight(p->image); row = CGImageGetBytesPerRow(p->image);
    }
    double t1 = now_ms();
    if (base)
        for (size_t y = 4; y < h; y += 8)
            for (size_t x = 4; x < w; x += 8) hash = (hash ^ *(const uint32_t *)(base + y * row + x * 4)) * 0x100000001b3ull;
    double t2 = now_ms();
    if (p->surface) IOSurfaceUnlock(p->surface, kIOSurfaceLockReadOnly, NULL);
    if (data) CFRelease(data);
    return @{@"open_ms": @(t1 - t0), @"hash_ms": @(t2 - t1), @"hash": [NSString stringWithFormat:@"%016llx", hash]};
}

static NSDictionary *describe(Shot *p, NSString *png) {
    NSMutableDictionary *d = [NSMutableDictionary dictionary];
    if (p->surface) {
        uint32_t f = IOSurfaceGetPixelFormat(p->surface);
        d[@"kind"] = @"IOSurface";
        d[@"width"] = @(IOSurfaceGetWidth(p->surface));
        d[@"height"] = @(IOSurfaceGetHeight(p->surface));
        d[@"bytes_per_row"] = @(IOSurfaceGetBytesPerRow(p->surface));
        d[@"pixel_format"] = fourcc(f);
        d[@"alloc_size"] = @(IOSurfaceGetAllocSize(p->surface));
        d[@"id"] = @(IOSurfaceGetID(p->surface));
        CFTypeRef cs = IOSurfaceCopyValue(p->surface, kIOSurfaceColorSpace);
        if (cs) { d[@"colorspace"] = [(__bridge id)cs description]; CFRelease(cs); }
        if (f == 'BGRA') {
            IOSurfaceLock(p->surface, kIOSurfaceLockReadOnly, NULL);
            SurfaceRead s = {IOSurfaceGetBaseAddress(p->surface), IOSurfaceGetBytesPerRow(p->surface)};
            d[@"geometry"] = geometry((Reader){read_surface, &s, IOSurfaceGetWidth(p->surface), IOSurfaceGetHeight(p->surface)});
            if (png && g_out) {
                CGColorSpaceRef rgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
                CGContextRef ctx = CGBitmapContextCreate((void *)s.base, IOSurfaceGetWidth(p->surface),
                                                         IOSurfaceGetHeight(p->surface), 8, s.row, rgb,
                                                         kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
                CGImageRef image = ctx ? CGBitmapContextCreateImage(ctx) : NULL;
                write_png(image, png);
                if (image) CGImageRelease(image);
                if (ctx) CGContextRelease(ctx);
                CGColorSpaceRelease(rgb);
            }
            IOSurfaceUnlock(p->surface, kIOSurfaceLockReadOnly, NULL);
        }
    } else if (p->image) {
        d[@"kind"] = @"CGImage";
        d[@"width"] = @(CGImageGetWidth(p->image));
        d[@"height"] = @(CGImageGetHeight(p->image));
        d[@"bits_per_pixel"] = @(CGImageGetBitsPerPixel(p->image));
        d[@"bitmap_info"] = @(CGImageGetBitmapInfo(p->image));
        Bitmap b = {0};
        if (bitmap_of(p->image, &b)) { d[@"geometry"] = geometry((Reader){read_bitmap, &b, b.w, b.h}); bitmap_free(&b); }
        if (png) write_png(p->image, png);
    } else {
        d[@"kind"] = @"none";
    }
    d[@"error"] = @(p->error);
    d[@"read_cost"] = read_cost(p);
    return d;
}

// The subject: a window of the probe's own with the fixture's pattern. A CA window by
// default (its contents an IOSurface of the pattern, shown 1:1 from the top-left):
// the CPU path did not reach the screen in this process on 2026-11-23.
static BOOL g_subject_cpu;
static Overlay g_subject;

static uint32_t subject_create(Cid cid, CGRect frame) {
    Overlay *o = &g_subject;
    CGImageRef image = pattern_image(frame.size, NO);
    BOOL ok;
    if (g_subject_cpu) {
        ok = cpu_create(cid, frame, o);
        if (ok) { SLSSetWindowOpacity(cid, o->wid, true); cpu_image(o, image); }
    } else {
        ok = ca_create(ca_connection(cid), frame, o);
        if (ok) {
            IOSurfaceRef surface = surface_of(image);
            ca_update(^{ o->content.contents = (__bridge id)surface; });
            if (surface) CFRelease(surface); // the layer holds it
        }
    }
    CGImageRelease(image);
    if (!ok) { emit(@{@"event": @"no_subject", @"timing": o->timing ?: @{}}); overlay_destroy(o); return 0; }
    order_in(o);
    return o->wid;
}

// Is the pattern on screen, 1:1 from the top-left? Captures are only meaningful if so.
static BOOL subject_check(CGRect frame, NSString *png) {
    sleep_ms(250);
    Bitmap b = {0};
    if (!screen_read(frame, &b, g_out ? png : nil)) { emit(@{@"event": @"subject_check", @"ok": @NO, @"why": @"no screen read"}); return NO; }
    NSDictionary *g = geometry((Reader){read_bitmap, &b, b.w, b.h});
    bitmap_free(&b);
    BOOL ok = [g[@"first_yellow_x"] intValue] == 0 && fabs([g[@"white_period_x"] doubleValue] - 32 * g_scale) < 1.5;
    emit(@{@"event": @"subject_check", @"ok": @(ok), @"subject": g_subject_cpu ? @"cpu" : @"ca", @"geometry": g});
    return ok;
}

static void subject_destroy(void) {
    if (!g_subject.wid) return;
    order_out(&g_subject);
    overlay_destroy(&g_subject);
}

// SLSTransactionSetWindowTransform maps screen points to window points (MeguriWM's
// reset is a translation by -origin). Shown at origin + shift, stretched by sx, sy
// about its top-left: local = (screen - origin - shift) / s.
static void set_transform(Cid cid, uint32_t wid, CGRect frame, double sx, double sy, double dx, double dy) {
    CGAffineTransform t = {1 / sx, 0, 0, 1 / sy, -(frame.origin.x + dx) / sx, -(frame.origin.y + dy) / sy};
    CFTypeRef tx = SLSTransactionCreate(cid);
    SLSTransactionSetWindowTransform(tx, wid, 0, 0, t);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
}

// ---------------------------------------------------------------------------
// The fixture (stall mode, and capture --fixture).

typedef struct {
    pid_t pid;
    FILE *in;
    uint32_t wid;
    AXUIElementRef ax;
} Fixture;

static uint32_t fixture_window(pid_t pid) {
    uint32_t found = 0;
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionAll, kCGNullWindowID);
    for (NSDictionary *w in (__bridge NSArray *)list) {
        if ([w[(id)kCGWindowOwnerPID] intValue] != pid || [w[(id)kCGWindowLayer] intValue] != 0) continue;
        NSDictionary *b = w[(id)kCGWindowBounds];
        if ([b[@"Width"] doubleValue] < 100) continue;
        found = [w[(id)kCGWindowNumber] unsignedIntValue];
        break;
    }
    if (list) CFRelease(list);
    return found;
}

// The window's owner must still be the fixture's pid before every use.
static BOOL owned_by(uint32_t wid, pid_t pid) {
    Cid owner = 0;
    pid_t p = 0;
    return !SLSGetWindowOwner(SLSMainConnectionID(), wid, &owner) && owner && !SLSConnectionGetPID(owner, &p) && p == pid;
}

static AXUIElementRef ax_window(pid_t pid, uint32_t wid) {
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    AXUIElementSetMessagingTimeout(app, 2.0);
    CFArrayRef windows = NULL;
    AXUIElementRef found = NULL;
    if (AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, (CFTypeRef *)&windows) == kAXErrorSuccess && windows) {
        for (CFIndex i = 0; i < CFArrayGetCount(windows); i++) {
            AXUIElementRef w = (AXUIElementRef)CFArrayGetValueAtIndex(windows, i);
            uint32_t id = 0;
            if (_AXUIElementGetWindow(w, &id) == kAXErrorSuccess && id == wid) { found = (AXUIElementRef)CFRetain(w); break; }
        }
        CFRelease(windows);
    }
    CFRelease(app);
    if (found) AXUIElementSetMessagingTimeout(found, 2.0);
    return found;
}

static AXError ax_set(AXUIElementRef w, CFStringRef attr, AXValueType type, const void *v) {
    AXValueRef value = AXValueCreate(type, v);
    AXError e = AXUIElementSetAttributeValue(w, attr, value);
    CFRelease(value);
    return e;
}

static BOOL fixture_start(NSString *path, Fixture *f, CGRect frame) {
    *f = (Fixture){0};
    int fds[2];
    if (pipe(fds)) return NO;
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, fds[0], 0);
    posix_spawn_file_actions_adddup2(&fa, 2, 1);
    posix_spawn_file_actions_addclose(&fa, fds[1]);
    char *argv[] = {(char *)path.fileSystemRepresentation, "--scenario", "commands", "--paint", "stripes", NULL};
    pid_t pid = 0;
    int e = posix_spawn(&pid, argv[0], &fa, NULL, argv, environ);
    posix_spawn_file_actions_destroy(&fa);
    close(fds[0]);
    if (e) { close(fds[1]); emit(@{@"event": @"fixture_spawn_failed", @"errno": @(e)}); return NO; }
    atomic_store(&g_child, pid);
    f->pid = pid;
    f->in = fdopen(fds[1], "w");
    fputs("open A\n", f->in);
    fflush(f->in);
    for (int i = 0; i < 100 && !f->wid; i++) { sleep_ms(100); f->wid = fixture_window(pid); }
    if (!f->wid || !owned_by(f->wid, pid)) { emit(@{@"event": @"fixture_window_missing"}); return NO; }
    if (!AXIsProcessTrusted()) { emit(@{@"event": @"ax_not_trusted"}); return NO; }
    for (int i = 0; i < 20 && !f->ax; i++) { f->ax = ax_window(pid, f->wid); if (!f->ax) sleep_ms(100); }
    if (!f->ax) { emit(@{@"event": @"fixture_ax_missing"}); return NO; }
    ax_set(f->ax, kAXPositionAttribute, kAXValueTypeCGPoint, &frame.origin);
    ax_set(f->ax, kAXSizeAttribute, kAXValueTypeCGSize, &frame.size);
    sleep_ms(300);
    emit(@{@"event": @"fixture", @"pid": @(pid), @"wid": @(f->wid)});
    return YES;
}

static void fixture_stop(Fixture *f) {
    if (f->ax) { CFRelease(f->ax); f->ax = NULL; }
    if (f->in) { fputs("quit\n", f->in); fclose(f->in); f->in = NULL; }
    for (int i = 0; i < 20 && f->pid; i++) {
        if (waitpid(f->pid, NULL, WNOHANG) == f->pid) { atomic_store(&g_child, 0); f->pid = 0; break; }
        sleep_ms(100);
    }
    kill_child();
}

// ---------------------------------------------------------------------------
// show

static CGRect slot(int i) {
    // 300 x 200 pt overlays in a row near the display's top-left, clear of the menu bar.
    return CGRectMake(g_bounds.origin.x + 60 + i * 340, g_bounds.origin.y + 120, 300, 200);
}

static CGRect probe_rect(CGRect frame, double fx, double fy) {
    return CGRectMake(frame.origin.x + frame.size.width * fx - 2, frame.origin.y + frame.size.height * fy - 2, 4, 4);
}

static RGB sample(CGRect r) {
    Bitmap b = {0};
    RGB c = {-1, -1, -1};
    if (screen_read(r, &b, nil)) { c = center_of(&b); bitmap_free(&b); }
    return c;
}

// One overlay of `variant`, ordered in; ms until it is on screen.
static NSDictionary *show_once(NSString *variant, Cid cid, int rep, uint32_t subject, Overlay *keep) {
    CGRect frame = slot(0);
    CGRect probe = probe_rect(frame, 0.5, 0.5);
    RGB baseline = sample(probe);
    Overlay o;
    Overlay *op = &o;
    double t0 = now_ms();
    BOOL ok;
    BOOL (*seen)(RGB) = is_orange;
    __block IOSurfaceRef surface = NULL;
    Shot captured = {0};
    if ([variant isEqualToString:@"cpu"]) {
        ok = cpu_create(cid, frame, &o);
        if (ok) { double t = now_ms(); cpu_fill(&o, ORANGE); o.timing[@"draw_ms"] = @(now_ms() - t); }
    } else {
        ok = ca_create(ca_connection(cid), frame, &o);
        if (ok && [variant isEqualToString:@"ca-color"]) {
            o.timing[@"draw_ms"] = @(ca_update(^{
                CGColorRef c = srgb(ORANGE);
                op->root.backgroundColor = c;
                CGColorRelease(c);
            }));
        } else if (ok && [variant isEqualToString:@"ca-surface"]) {
            // A 200 x 120 pt picture in the 300 x 200 pt layer, top-left gravity,
            // rounded and masked; the rest shows the navy background.
            CGImageRef image = pattern_image(CGSizeMake(200, 120), YES);
            surface = surface_of(image);
            CGImageRelease(image);
            o.timing[@"draw_ms"] = @(ca_update(^{
                CGColorRef bg = srgb(NAVY);
                op->content.backgroundColor = bg;
                CGColorRelease(bg);
                op->content.cornerRadius = 24;
                op->content.contents = (__bridge id)surface;
            }));
        } else if (ok && [variant hasPrefix:@"ca-capture"]) {
            // A picture of the subject window (made by the caller at slot 1).
            captured = capture([variant isEqualToString:@"ca-capture-cgimage"] ? @"hw" : @"ios", cid, subject, CGRectNull);
            seen = NULL;
            id contents = captured.surface ? (__bridge id)captured.surface : (__bridge id)captured.image;
            o.timing[@"capture_ms"] = @(captured.ms);
            o.timing[@"draw_ms"] = @(ca_update(^{ op->content.contents = contents; }));
        }
    }
    NSMutableDictionary *r = [NSMutableDictionary dictionaryWithDictionary:@{@"mode": @"show", @"variant": variant}];
    if (!ok) {
        r[@"ok"] = @NO;
        r[@"timing"] = o.timing ?: @{};
        overlay_destroy(&o);
        shot_free(&captured);
        if (surface) CFRelease(surface);
        return r;
    }
    double t_order = now_ms();
    o.timing[@"order_ms"] = @(order_in(&o));
    double before = 0;
    RGB got = {0};
    double visible = wait_visible(probe, baseline, seen, t_order, 2000, &before, &got);
    r[@"ok"] = @YES;
    r[@"create_to_order_ms"] = @(t_order - t0);
    r[@"visible_after_order_ms"] = @(visible);
    r[@"previous_read_ms"] = @(before);
    r[@"visible_frames"] = @(visible >= 0 ? ceil(visible / g_frame_ms) : -1);
    r[@"pixel"] = rgb_json(got);
    r[@"baseline"] = rgb_json(baseline);
    r[@"timing"] = o.timing;
    if ([variant isEqualToString:@"ca-surface"] || [variant hasPrefix:@"ca-capture"]) {
        // Where the picture landed: the top-left marker, the corner (rounded away?),
        // the bottom-left (a flipped gravity puts the marker there) and the empty part.
        sleep_ms(100);
        Bitmap b = {0};
        NSString *png = [NSString stringWithFormat:@"show-%@-%d", variant, rep];
        if (screen_read(frame, &b, g_out ? png : nil)) {
            double s = (double)b.w / frame.size.width;
            r[@"layout"] = @{@"corner_1pt": rgb_json(at(&b, (size_t)(1 * s), (size_t)(1 * s))),
                             @"top_left_mark": rgb_json(at(&b, (size_t)(14 * s), (size_t)(14 * s))),
                             @"bottom_left_mark": rgb_json(at(&b, (size_t)(14 * s), (size_t)(186 * s))),
                             @"picture_body": rgb_json(at(&b, (size_t)(100 * s), (size_t)(60 * s))),
                             @"outside_picture": rgb_json(at(&b, (size_t)(260 * s), (size_t)(170 * s)))};
            bitmap_free(&b);
        }
    }
    if (keep) {
        *keep = o;
    } else {
        order_out(&o);
        overlay_destroy(&o);
    }
    shot_free(&captured);
    if (surface) CFRelease(surface);
    return r;
}

// Window-level changes on a CA-backed window: does WindowServer apply them to the
// layer content as to drawn content?
static NSDictionary *window_ops(Overlay *o) {
    NSMutableDictionary *r = [NSMutableDictionary dictionaryWithDictionary:@{@"mode": @"show", @"variant": @"ca-window-ops"}];
    CGRect right = probe_rect(o->frame, 0.75, 0.5), left = probe_rect(o->frame, 0.25, 0.5);
    RGB full = sample(right);
    r[@"before"] = rgb_json(full);
    // Half the width, from the left: the right half must show what is behind.
    CGAffineTransform half = {2, 0, 0, 1, -2 * o->frame.origin.x, -o->frame.origin.y};
    double t0 = now_ms();
    CFTypeRef tx = SLSTransactionCreate(o->cid);
    SLSTransactionSetWindowTransform(tx, o->wid, 0, 0, half);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
    RGB got = {0};
    double ms = wait_visible(right, full, NULL, t0, 1000, NULL, &got);
    r[@"transform_half"] = @{@"ms": @(ms), @"right": rgb_json(got), @"left": rgb_json(sample(left))};
    tx = SLSTransactionCreate(o->cid);
    CGAffineTransform id_ = {1, 0, 0, 1, -o->frame.origin.x, -o->frame.origin.y};
    SLSTransactionSetWindowTransform(tx, o->wid, 0, 0, id_);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
    sleep_ms(150);
    t0 = now_ms();
    tx = SLSTransactionCreate(o->cid);
    SLSTransactionSetWindowAlpha(tx, o->wid, 0.4f);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
    ms = wait_visible(right, full, NULL, t0, 1000, NULL, &got);
    r[@"alpha_0_4"] = @{@"ms": @(ms), @"right": rgb_json(got)};
    tx = SLSTransactionCreate(o->cid);
    SLSTransactionSetWindowAlpha(tx, o->wid, 1);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
    sleep_ms(150);
    GlobalClipFn clip = (GlobalClipFn)sym("SLSTransactionSetWindowGlobalClipShape");
    if (clip) {
        // Global coordinates (resize-clip Test 1): keep the left half.
        CGRect keep = CGRectMake(o->frame.origin.x, o->frame.origin.y, o->frame.size.width / 2, o->frame.size.height);
        CFTypeRef region = NULL;
        CGSNewRegionWithRect(&keep, &region);
        t0 = now_ms();
        tx = SLSTransactionCreate(o->cid);
        clip(tx, o->wid, region);
        SLSTransactionCommit(tx, 0);
        CFRelease(tx);
        if (region) CFRelease(region);
        ms = wait_visible(right, full, NULL, t0, 1000, NULL, &got);
        r[@"global_clip_left_half"] = @{@"ms": @(ms), @"right": rgb_json(got), @"left": rgb_json(sample(left))};
        tx = SLSTransactionCreate(o->cid);
        clip(tx, o->wid, NULL);
        SLSTransactionCommit(tx, 0);
        CFRelease(tx);
        sleep_ms(150);
    }
    // A colour change while ordered in, the way a border changes its colour.
    t0 = now_ms();
    double call = ca_update(^{
        CGColorRef c = srgb(TEAL);
        o->root.backgroundColor = c;
        CGColorRelease(c);
    });
    ms = wait_visible(right, full, is_teal, t0, 1000, NULL, &got);
    r[@"recolour"] = @{@"call_ms": @(call), @"ms": @(ms), @"right": rgb_json(got)};
    // A ring: the border as borderWidth / borderColor / cornerRadius, no fill.
    t0 = now_ms();
    call = ca_update(^{
        o->root.backgroundColor = NULL;
        CGColorRef c = srgb(ORANGE);
        o->root.borderColor = c;
        CGColorRelease(c);
        o->root.borderWidth = 6;
        o->root.cornerRadius = 16;
    });
    sleep_ms(150);
    Bitmap b = {0};
    if (screen_read(o->frame, &b, g_out ? @"show-ca-ring" : nil)) {
        double s = (double)b.w / o->frame.size.width;
        r[@"ring"] = @{@"call_ms": @(call), @"edge_mid_top": rgb_json(at(&b, (size_t)(150 * s), (size_t)(3 * s))),
                       @"inside": rgb_json(at(&b, (size_t)(150 * s), (size_t)(100 * s))),
                       @"corner_1pt": rgb_json(at(&b, (size_t)(1 * s), (size_t)(1 * s)))};
        bitmap_free(&b);
    }
    return r;
}

// Which CPU path reaches the screen in this process: overlay.rs's own, then each
// extra step, then the same after starting AppKit. Each try also pictures the window
// before ordering it in, to tell "never reached WindowServer" from "not composited".
static void pick_cpu_fix(Cid cid) {
    if (g_cpu_fix_known) { emit(@{@"event": @"cpu_fix", @"fix": @(g_cpu_fix), @"how": @"given"}); return; }
    struct { const char *name; int fix; } tries[] = {
        {"none", 0}, {"region", FIX_REGION}, {"caflush", FIX_CAFLUSH}, {"runloop", FIX_RUNLOOP},
        {"all", FIX_REGION | FIX_CAFLUSH | FIX_RUNLOOP}, {"appkit", FIX_APPKIT},
        {"appkit-all", FIX_APPKIT | FIX_REGION | FIX_CAFLUSH | FIX_RUNLOOP},
    };
    for (size_t i = 0; i < sizeof tries / sizeof tries[0]; i++) {
        if (tries[i].fix & FIX_APPKIT) start_appkit();
        g_cpu_fix = tries[i].fix;
        CGRect frame = slot(2);
        CGRect probe = probe_rect(frame, 0.5, 0.5);
        RGB baseline = sample(probe);
        Overlay o;
        if (!cpu_create(cid, frame, &o)) { emit(@{@"event": @"cpu_fix_try", @"fix": @(tries[i].name), @"ok": @NO}); continue; }
        cpu_fill(&o, ORANGE);
        sleep_ms(30);
        Shot shot = capture(@"hw", cid, o.wid, CGRectNull);
        RGB server = {-1, -1, -1};
        Bitmap b = {0};
        if (shot.image && bitmap_of(shot.image, &b)) { server = center_of(&b); bitmap_free(&b); }
        shot_free(&shot);
        double t0 = now_ms();
        order_in(&o);
        RGB got = {0};
        double ms = wait_visible(probe, baseline, is_orange, t0, 600, NULL, &got);
        emit(@{@"event": @"cpu_fix_try", @"fix": @(tries[i].name), @"visible_after_order_ms": @(ms),
               @"pixel": rgb_json(got), @"baseline": rgb_json(baseline), @"pictured_before_order": rgb_json(server)});
        order_out(&o);
        overlay_destroy(&o);
        sleep_ms(100);
        if (ms >= 0) {
            g_cpu_fix_known = YES;
            emit(@{@"event": @"cpu_fix", @"fix": @(tries[i].name), @"how": @"auto"});
            return;
        }
    }
    g_cpu_fix = 0;
    g_cpu_fix_known = YES;
    emit(@{@"event": @"cpu_fix", @"fix": @"none_works", @"how": @"auto"});
}

static int run_show(int reps) {
    Cid cid = new_connection();
    if (!cid) { emit(@{@"event": @"no_connection"}); return 1; }
    Class cac = NSClassFromString(@"CAContext");
    BOOL allows = [cac respondsToSelector:@selector(allowsCGSConnections)] && [cac allowsCGSConnections];
    emit(@{@"event": @"start", @"mode": @"show", @"display": @(g_display), @"scale": @(g_scale),
           @"allows_cgs_connections": @(allows), @"frame_ms": @(g_frame_ms), @"connection": @(cid),
           @"ca_connection": @(ca_connection(cid))});
    pick_cpu_fix(cid);
    // The subject for the captured variants, at slot 1 (it must be on screen).
    CGRect sframe = slot(1);
    sframe.size = CGSizeMake(300, 200);
    uint32_t subject = subject_create(cid, sframe);
    subject_check(sframe, @"show-subject");
    NSArray *variants = @[@"cpu", @"ca-color", @"ca-surface", @"ca-capture", @"ca-capture-cgimage"];
    NSMutableDictionary *visible = [NSMutableDictionary dictionary];
    for (int rep = 0; rep < reps; rep++)
        for (NSString *v in variants) {
            NSDictionary *r = show_once(v, cid, rep, subject, NULL);
            emit(r);
            if (!visible[v]) visible[v] = [NSMutableArray array];
            [visible[v] addObject:r[@"visible_after_order_ms"] ?: @(-3)];
            sleep_ms(200);
        }
    NSMutableDictionary *summary = [NSMutableDictionary dictionary];
    for (NSString *v in visible) {
        NSArray *list = visible[v];
        double vals[64];
        int n = 0;
        for (NSNumber *x in list) if (n < 64) vals[n++] = x.doubleValue;
        summary[v] = @{@"median_visible_ms": @(median(vals, n)), @"all": list};
    }
    emit(@{@"mode": @"show", @"summary": summary, @"cpu_fix": @(g_cpu_fix)});
    Overlay o;
    NSDictionary *r = show_once(@"ca-color", cid, 0, subject, &o);
    if ([r[@"ok"] boolValue]) {
        emit(window_ops(&o));
        order_out(&o);
        overlay_destroy(&o);
    }
    subject_destroy();
    return 0;
}

// ---------------------------------------------------------------------------
// capture

static CGRect window_bounds(uint32_t wid) {
    CGRect r = CGRectNull;
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, wid);
    for (NSDictionary *w in (__bridge NSArray *)list)
        if ([w[(id)kCGWindowNumber] unsignedIntValue] == wid)
            CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)w[(id)kCGWindowBounds], &r);
    if (list) CFRelease(list);
    return r;
}

static int run_capture(int reps, NSString *fixture_path) {
    Cid cid = new_connection();
    if (!cid) { emit(@{@"event": @"no_connection"}); return 1; }
    emit(@{@"event": @"start", @"mode": @"capture", @"display": @(g_display), @"scale": @(g_scale)});
    if (g_subject_cpu) pick_cpu_fix(cid);
    CGRect frame = CGRectMake(g_bounds.origin.x + 60, g_bounds.origin.y + 120, 640, 420);
    uint32_t subject = subject_create(cid, frame);
    if (!subject) return 1;
    Cid owner = g_subject.cid;
    subject_check(frame, @"capture-subject");
    struct { const char *name; double sx, sy, dx, dy; } cases[] = {
        {"identity", 1, 1, 0, 0},
        {"translate_120_60", 1, 1, 120, 60},
        {"stretch_x1_5", 1.5, 1, 0, 0},
        {"stretch_x1_5_y1_25_translate_40_30", 1.5, 1.25, 40, 30},
        {"shrink_x0_6", 0.6, 1, 0, 0},
        {"shrink_x0_6_translate_40_30", 0.6, 1, 40, 30},
    };
    NSArray *methods = @[@"hw", @"hw19", @"seed", @"ios", @"ios19", @"iostoken", @"iossck", @"iossck19",
                         @"ctr", @"ctrframe", @"ctrframe19"];
    for (size_t c = 0; c < sizeof cases / sizeof cases[0]; c++) {
        set_transform(owner, subject, frame, cases[c].sx, cases[c].sy, cases[c].dx, cases[c].dy);
        sleep_ms(200);
        CGRect shown = CGRectMake(frame.origin.x + cases[c].dx, frame.origin.y + cases[c].dy,
                                  frame.size.width * cases[c].sx, frame.size.height * cases[c].sy);
        Bitmap b = {0};
        if (screen_read(shown, &b, g_out ? [NSString stringWithFormat:@"capture-%s-screen", cases[c].name] : nil)) {
            emit(@{@"mode": @"capture", @"case": @(cases[c].name), @"method": @"screen", @"width": @(b.w), @"height": @(b.h),
                   @"geometry": geometry((Reader){read_bitmap, &b, b.w, b.h})});
            bitmap_free(&b);
        }
        for (NSString *m in methods) {
            double ms[64];
            int n = 0;
            Shot last = {0};
            for (int i = 0; i < reps && i < 64; i++) {
                shot_free(&last);
                last = capture(m, cid, subject, shown);
                ms[n++] = last.ms;
            }
            double max = 0;
            for (int i = 0; i < n; i++) max = ms[i] > max ? ms[i] : max;
            NSString *png = [NSString stringWithFormat:@"capture-%s-%@", cases[c].name, m];
            emit(@{@"mode": @"capture", @"case": @(cases[c].name), @"method": m, @"median_ms": @(median(ms, n)),
                   @"max_ms": @(max), @"picture": describe(&last, png)});
            shot_free(&last);
        }
    }
    set_transform(owner, subject, frame, 1, 1, 0, 0);
    subject_destroy();
    if (fixture_path) {
        Fixture f;
        CGRect fframe = CGRectMake(g_bounds.origin.x + 80, g_bounds.origin.y + 160, 640, 420);
        if (fixture_start(fixture_path, &f, fframe)) {
            CGRect fb = window_bounds(f.wid);
            for (NSString *m in @[@"hw", @"seed", @"ios", @"iostoken", @"iossck", @"ctr", @"ctrframe"]) {
                double ms[64];
                int n = 0;
                Shot last = {0};
                for (int i = 0; i < reps && i < 64; i++) {
                    if (!owned_by(f.wid, f.pid)) break;
                    shot_free(&last);
                    last = capture(m, SLSMainConnectionID(), f.wid, fb);
                    ms[n++] = last.ms;
                }
                emit(@{@"mode": @"capture", @"case": @"fixture_window", @"method": m, @"median_ms": @(median(ms, n)),
                       @"bounds": @[@(fb.origin.x), @(fb.origin.y), @(fb.size.width), @(fb.size.height)],
                       @"picture": describe(&last, [NSString stringWithFormat:@"capture-fixture-%@", m])});
                shot_free(&last);
            }
        }
        fixture_stop(&f);
    }
    return 0;
}

// ---------------------------------------------------------------------------
// stall
//
// Two threads do overlay work at once, as MeguriWM's border painter and stand-in
// thread do, each on a SkyLight connection of its own:
//   painter  N borders. Every --painter-ms each one gets its own async transaction
//            (move, transform, order) and is redrawn right after the commit. Every
//            --recreate-every cycles one border is released and made again.
//   cover    every --cover-ms: pictures the fixture's window (SLSHWCaptureWindowList,
//            outside the lock), makes a stand-in of that picture and a 1x1 pt plate,
//            orders both in and transforms them (the plate scaled up, as the Dock
//            bridge does), and releases those older than the last three.
// With --bridge-conn the stand-ins' and plates' transforms come from a third
// connection, as the Dock bridge's come from Dock's (not the same: Dock is another
// process). With --serialize both threads take one mutex around overlay work, as
// lock_overlays does (the capture stays outside it).

static atomic_bool g_stop_threads;

typedef struct {
    Fixture *f;
    double period_ms;
    Series calls;
    pthread_mutex_t lock;
} Worker;

static void *resizer(void *arg) {
    Worker *w = arg;
    CGSize sizes[2] = {{800, 500}, {600, 380}};
    int i = 0;
    while (!atomic_load(&g_stop_threads)) {
        if (!owned_by(w->f->wid, w->f->pid)) break;
        double t0 = now_ms();
        ax_set(w->f->ax, kAXSizeAttribute, kAXValueTypeCGSize, &sizes[i++ & 1]);
        double ms = now_ms() - t0;
        pthread_mutex_lock(&w->lock);
        series_add(&w->calls, ms);
        pthread_mutex_unlock(&w->lock);
        if (ms < w->period_ms) sleep_ms(w->period_ms - ms);
    }
    return NULL;
}

static void *querier(void *arg) {
    Worker *w = arg;
    QueryWindowsFn query = (QueryWindowsFn)sym("SLSWindowQueryWindows");
    QueryCopyWindowsFn copy = (QueryCopyWindowsFn)sym("SLSWindowQueryResultCopyWindows");
    IteratorCountFn count = (IteratorCountFn)sym("SLSWindowIteratorGetCount");
    if (!query || !copy || !count) return NULL;
    Cid cid = SLSMainConnectionID();
    NSArray *ids = @[@(w->f->wid)];
    while (!atomic_load(&g_stop_threads)) {
        double t0 = now_ms();
        @autoreleasepool {
            CFTypeRef q = query(cid, (__bridge CFArrayRef)ids, 0);
            if (q) {
                CFTypeRef it = copy(q);
                if (it) { (void)count(it); CFRelease(it); }
                CFRelease(q);
            }
        }
        double ms = now_ms() - t0;
        pthread_mutex_lock(&w->lock);
        series_add(&w->calls, ms);
        pthread_mutex_unlock(&w->lock);
        if (ms < w->period_ms) sleep_ms(w->period_ms - ms);
    }
    return NULL;
}

typedef struct {
    BOOL ca;
    Cid cid, bridge;
    Fixture *f;
    pthread_mutex_t *serialize;
    int borders, recreate_every;
    double period_ms;
    BOOL picture;
    // painter: commit = the move/transform/order commit, draw = the first draw after it
    // cover: capture, create (window + first draw), commit, release
    Series commit, draw, create, capture, release, cycle;
    int cycles;
    NSString *error;
} Role;

static void lock_role(Role *r) { if (r->serialize) pthread_mutex_lock(r->serialize); }
static void unlock_role(Role *r) { if (r->serialize) pthread_mutex_unlock(r->serialize); }

static BOOL role_create(Role *r, CGRect frame, Overlay *o) {
    return r->ca ? ca_create(r->cid, frame, o) : cpu_create(r->cid, frame, o);
}

static void border_draw(Role *r, Overlay *o, const double colour[4], double radius) {
    if (r->ca) {
        ca_update(^{
            CGColorRef c = srgb(colour);
            o->root.borderColor = c;
            CGColorRelease(c);
            o->root.borderWidth = 4;
            o->root.cornerRadius = radius;
        });
    } else {
        cpu_ring(o, colour, 4, radius);
    }
}

static void *painter(void *arg) {
    Role *r = arg;
    Overlay b[16];
    int n = r->borders > 16 ? 16 : r->borders;
    CGRect base = CGRectMake(g_bounds.origin.x + 100, g_bounds.origin.y + 140, 260, 160);
    for (int i = 0; i < n; i++) {
        @autoreleasepool {
            CGRect fr = CGRectOffset(base, (i % 4) * 280, (i / 4) * 180);
            lock_role(r);
            double t0 = now_ms();
            BOOL ok = role_create(r, fr, &b[i]);
            if (ok) { border_draw(r, &b[i], ORANGE, 10); order_in(&b[i]); }
            series_add(&r->create, now_ms() - t0);
            unlock_role(r);
            if (!ok) { r->error = @"border create failed"; n = i; break; }
        }
    }
    while (!atomic_load(&g_stop_threads) && !r->error) {
        @autoreleasepool {
            double c0 = now_ms();
            for (int i = 0; i < n; i++) {
                double wiggle = (r->cycles & 1) ? 6 : 0;
                CGRect fr = CGRectOffset(base, (i % 4) * 280 + wiggle, (i / 4) * 180);
                // Every other cycle a slight scale: the overlay is "transformed".
                double sc = (r->cycles & 2) ? 1.02 : 1;
                CGAffineTransform t = {1 / sc, 0, 0, 1 / sc, -fr.origin.x / sc, -fr.origin.y / sc};
                lock_role(r);
                double t0 = now_ms();
                CFTypeRef tx = SLSTransactionCreate(b[i].cid);
                SLSTransactionMoveWindowWithGroup(tx, b[i].wid, fr.origin);
                SLSTransactionSetWindowTransform(tx, b[i].wid, 0, 0, t);
                SLSTransactionOrderWindow(tx, b[i].wid, 1, 0);
                SLSTransactionCommit(tx, 0);
                CFRelease(tx);
                double t1 = now_ms();
                b[i].frame = fr;
                border_draw(r, &b[i], (r->cycles + i) & 1 ? ORANGE : TEAL, (r->cycles & 4) ? 10 : 14);
                double t2 = now_ms();
                unlock_role(r);
                series_add(&r->commit, t1 - t0);
                series_add(&r->draw, t2 - t1);
            }
            if (r->recreate_every > 0 && n > 0 && ++r->cycles % r->recreate_every == 0) {
                int i = (r->cycles / r->recreate_every) % n;
                CGRect fr = b[i].frame;
                lock_role(r);
                order_out(&b[i]);
                overlay_destroy(&b[i]);
                double t0 = now_ms();
                BOOL ok = role_create(r, fr, &b[i]);
                if (ok) { border_draw(r, &b[i], ORANGE, 10); order_in(&b[i]); }
                series_add(&r->create, now_ms() - t0);
                unlock_role(r);
                if (!ok) { r->error = @"border recreate failed"; n = i; }
            } else if (r->recreate_every <= 0) {
                r->cycles++;
            }
            double took = now_ms() - c0;
            series_add(&r->cycle, took);
            if (took < r->period_ms) sleep_ms(r->period_ms - took);
        }
    }
    lock_role(r);
    for (int i = 0; i < n; i++) { order_out(&b[i]); overlay_destroy(&b[i]); }
    unlock_role(r);
    return NULL;
}

#define KEEP 3
static void *coverer(void *arg) {
    Role *r = arg;
    Overlay stand[KEEP] = {0}, plate[KEEP] = {0};
    int next = 0;
    CGRect fb = window_bounds(r->f->wid);
    while (!atomic_load(&g_stop_threads) && !r->error) {
        @autoreleasepool {
            double c0 = now_ms();
            if (!owned_by(r->f->wid, r->f->pid)) { r->error = @"fixture window gone"; break; }
            CGImageRef image = NULL;
            if (r->picture) {
                double t0 = now_ms();
                Shot shot = capture(@"hw", SLSMainConnectionID(), r->f->wid, CGRectNull);
                series_add(&r->capture, now_ms() - t0);
                image = shot.image ? CGImageRetain(shot.image) : NULL;
                shot_free(&shot);
            }
            int k = next++ % KEEP;
            lock_role(r);
            double t0 = now_ms();
            if (stand[k].wid) { order_out(&stand[k]); overlay_destroy(&stand[k]); }
            if (plate[k].wid) { order_out(&plate[k]); overlay_destroy(&plate[k]); }
            double t1 = now_ms();
            // The stand-in: half the fixture's size, at its top-left.
            CGRect sf = CGRectMake(fb.origin.x, fb.origin.y, 400, 250);
            BOOL ok = role_create(r, sf, &stand[k]);
            if (ok) {
                Overlay *o = &stand[k];
                if (r->ca) {
                    id contents = (__bridge id)image;
                    ca_update(^{
                        CGColorRef c = srgb(NAVY);
                        o->root.backgroundColor = c;
                        CGColorRelease(c);
                        o->content.contents = contents;
                    });
                } else if (image) {
                    cpu_image(o, image);
                } else {
                    cpu_fill(o, NAVY);
                }
            }
            // The plate: a 1x1 pt window of one colour, scaled up by the transform.
            CGRect pf = CGRectMake(fb.origin.x + 420, fb.origin.y, 1, 1);
            BOOL pok = ok && role_create(r, pf, &plate[k]);
            if (pok) {
                Overlay *o = &plate[k];
                if (r->ca) {
                    ca_update(^{
                        CGColorRef c = srgb(TEAL);
                        o->root.backgroundColor = c;
                        CGColorRelease(c);
                    });
                } else {
                    cpu_fill(o, TEAL);
                }
            }
            double t2 = now_ms();
            if (ok && pok) {
                CFTypeRef tx = SLSTransactionCreate(r->cid);
                SLSTransactionSetWindowLevel(tx, stand[k].wid, LEVEL);
                SLSTransactionSetWindowLevel(tx, plate[k].wid, LEVEL);
                SLSTransactionOrderWindow(tx, stand[k].wid, 1, 0);
                SLSTransactionOrderWindow(tx, plate[k].wid, 1, 0);
                CFTypeRef btx = r->bridge != r->cid ? SLSTransactionCreate(r->bridge) : tx;
                double sc = 1.1, w = 300, h = 80;
                CGAffineTransform ts = {1 / sc, 0, 0, 1 / sc, -sf.origin.x / sc, -sf.origin.y / sc};
                CGAffineTransform tp = {1 / w, 0, 0, 1 / h, -pf.origin.x / w, -pf.origin.y / h};
                SLSTransactionSetWindowTransform(btx, stand[k].wid, 0, 0, ts);
                SLSTransactionSetWindowTransform(btx, plate[k].wid, 0, 0, tp);
                SLSTransactionCommit(tx, 0);
                if (btx != tx) { SLSTransactionCommit(btx, 0); CFRelease(btx); }
                CFRelease(tx);
            }
            double t3 = now_ms();
            unlock_role(r);
            if (image) CGImageRelease(image);
            series_add(&r->release, t1 - t0);
            series_add(&r->create, t2 - t1);
            series_add(&r->commit, t3 - t2);
            if (!ok || !pok) r->error = @"stand-in create failed";
            r->cycles++;
            double took = now_ms() - c0;
            series_add(&r->cycle, took);
            if (took < r->period_ms) sleep_ms(r->period_ms - took);
        }
    }
    lock_role(r);
    for (int k = 0; k < KEEP; k++) {
        if (stand[k].wid) { order_out(&stand[k]); overlay_destroy(&stand[k]); }
        if (plate[k].wid) { order_out(&plate[k]); overlay_destroy(&plate[k]); }
    }
    unlock_role(r);
    return NULL;
}

static NSDictionary *role_stats(Role *r) {
    NSDictionary *d = @{@"commit": series_stats(&r->commit), @"draw": series_stats(&r->draw),
                        @"create": series_stats(&r->create), @"capture": series_stats(&r->capture),
                        @"release": series_stats(&r->release), @"cycle": series_stats(&r->cycle),
                        @"cycles": @(r->cycles), @"error": r->error ?: [NSNull null]};
    series_free(&r->commit); series_free(&r->draw); series_free(&r->create);
    series_free(&r->capture); series_free(&r->release); series_free(&r->cycle);
    return d;
}

// Does a transform committed from another connection of this process take effect on
// an overlay? Read back from the owner's connection.
static NSDictionary *bridge_check(Cid owner, Cid bridge) {
    Overlay o;
    CGRect fr = slot(2);
    if (!cpu_create(owner, fr, &o)) return @{@"ok": @NO};
    cpu_fill(&o, ORANGE);
    order_in(&o);
    CGAffineTransform want = {2, 0, 0, 2, -2 * fr.origin.x, -2 * fr.origin.y};
    CFTypeRef tx = SLSTransactionCreate(bridge);
    SLSTransactionSetWindowTransform(tx, o.wid, 0, 0, want);
    SLSTransactionCommit(tx, 0);
    CFRelease(tx);
    sleep_ms(150);
    CGAffineTransform got = {0};
    CGError e = SLSGetWindowTransform(owner, o.wid, &got);
    order_out(&o);
    overlay_destroy(&o);
    BOOL ok = !e && fabs(got.a - 2) < 1e-3 && fabs(got.d - 2) < 1e-3;
    return @{@"effective": @(ok), @"error": @(e), @"read": @[@(got.a), @(got.b), @(got.c), @(got.d), @(got.tx), @(got.ty)]};
}

typedef struct {
    double seconds, resize_ms, query_ms, painter_ms, cover_ms;
    int rounds, borders, recreate_every;
    BOOL picture, serialize, bridge;
} StallOptions;

static int run_stall(NSString *fixture_path, StallOptions opt) {
    if (!fixture_path) { emit(@{@"event": @"stall needs --fixture"}); return 2; }
    Cid pc = new_connection(), cc = new_connection(), bc = opt.bridge ? new_connection() : 0;
    if (!pc || !cc || (opt.bridge && !bc)) { emit(@{@"event": @"no_connection"}); return 1; }
    pick_cpu_fix(pc);
    NSDictionary *bridge = opt.bridge ? bridge_check(cc, bc) : @{};
    Fixture f;
    CGRect fframe = CGRectMake(g_bounds.origin.x + 80, g_bounds.origin.y + 100, 800, 500);
    if (!fixture_start(fixture_path, &f, fframe)) { fixture_stop(&f); return 1; }
    emit(@{@"event": @"start", @"mode": @"stall", @"display": @(g_display), @"borders": @(opt.borders),
           @"seconds": @(opt.seconds), @"rounds": @(opt.rounds), @"picture": @(opt.picture),
           @"serialize": @(opt.serialize), @"bridge_conn": @(opt.bridge), @"bridge_check": bridge,
           @"cpu_fix": @(g_cpu_fix), @"painter_ms": @(opt.painter_ms), @"cover_ms": @(opt.cover_ms),
           @"recreate_every": @(opt.recreate_every)});
    static pthread_mutex_t serial = PTHREAD_MUTEX_INITIALIZER;
    for (int round = 0; round < opt.rounds; round++) {
        // Alternate the order (cpu, ca, ca, cpu, ...) so neither always goes first.
        NSArray *order = round % 2 ? @[@"ca", @"cpu"] : @[@"cpu", @"ca"];
        for (NSString *kind in order) {
            BOOL ca = [kind isEqualToString:@"ca"];
            Worker resize = {.f = &f, .period_ms = opt.resize_ms, .lock = PTHREAD_MUTEX_INITIALIZER};
            Worker query = {.f = &f, .period_ms = opt.query_ms, .lock = PTHREAD_MUTEX_INITIALIZER};
            Role paint = {.ca = ca, .cid = ca ? ca_connection(pc) : pc, .f = &f, .borders = opt.borders,
                          .recreate_every = opt.recreate_every, .period_ms = opt.painter_ms,
                          .serialize = opt.serialize ? &serial : NULL};
            paint.bridge = paint.cid;
            Role cover = {.ca = ca, .cid = ca ? ca_connection(cc) : cc, .f = &f, .period_ms = opt.cover_ms,
                          .picture = opt.picture, .serialize = opt.serialize ? &serial : NULL};
            cover.bridge = opt.bridge ? bc : cover.cid;
            atomic_store(&g_stop_threads, false);
            double begin = now_ms();
            pthread_t rt, qt, pt, ct;
            pthread_create(&rt, NULL, resizer, &resize);
            pthread_create(&qt, NULL, querier, &query);
            sleep_ms(300);
            pthread_create(&pt, NULL, painter, &paint);
            pthread_create(&ct, NULL, coverer, &cover);
            double end = now_ms() + opt.seconds * 1000;
            while (now_ms() < end && owned_by(f.wid, f.pid)) sleep_ms(100);
            atomic_store(&g_stop_threads, true);
            pthread_join(pt, NULL);
            pthread_join(ct, NULL);
            pthread_join(rt, NULL);
            pthread_join(qt, NULL);
            emit(@{@"mode": @"stall", @"round": @(round), @"kind": kind, @"begin_ms": @(begin),
                   @"painter": role_stats(&paint), @"cover": role_stats(&cover),
                   @"ax_resize": series_stats(&resize.calls), @"query_windows": series_stats(&query.calls)});
            series_free(&resize.calls);
            series_free(&query.calls);
            sleep_ms(1000);
        }
    }
    fixture_stop(&f);
    return 0;
}

// ---------------------------------------------------------------------------

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 2) { fprintf(stderr, "usage: see the header of calayer.m\n"); return 2; }
        NSString *mode = @(argv[1]);
        NSString *display = NSProcessInfo.processInfo.environment[@"MEGURIWM_TEST_DISPLAY_ID"];
        NSString *fixture = nil;
        double timeout = 0;
        int reps = 0;
        BOOL appkit = NO;
        StallOptions so = {.seconds = 8, .resize_ms = 16, .query_ms = 4, .painter_ms = 16, .cover_ms = 50,
                           .rounds = 2, .borders = 4, .recreate_every = 5, .picture = YES};
        NSDictionary *fixes = @{@"none": @0, @"region": @(FIX_REGION), @"caflush": @(FIX_CAFLUSH),
                                @"runloop": @(FIX_RUNLOOP), @"all": @(FIX_REGION | FIX_CAFLUSH | FIX_RUNLOOP),
                                @"appkit": @(FIX_APPKIT), @"appkit-all": @(FIX_APPKIT | FIX_REGION | FIX_CAFLUSH | FIX_RUNLOOP)};
        for (int i = 2; i < argc; i++) {
            NSString *a = @(argv[i]);
            NSString *v = i + 1 < argc ? @(argv[i + 1]) : nil;
            if ([a isEqualToString:@"--display"] && v) { display = v; i++; }
            else if ([a isEqualToString:@"--timeout"] && v) { timeout = v.doubleValue; i++; }
            else if ([a isEqualToString:@"--out"] && v) { g_out = v; i++; }
            else if ([a isEqualToString:@"--ca-conn"] && v) { g_ca_main = [v isEqualToString:@"main"]; i++; }
            else if ([a isEqualToString:@"--cpu-fix"] && v) {
                if (![v isEqualToString:@"auto"]) {
                    if (!fixes[v]) { fprintf(stderr, "unknown --cpu-fix %s\n", v.UTF8String); return 2; }
                    g_cpu_fix = [fixes[v] intValue];
                    g_cpu_fix_known = YES;
                }
                i++;
            }
            else if ([a isEqualToString:@"--appkit"]) appkit = YES;
            else if ([a isEqualToString:@"--subject"] && v) { g_subject_cpu = [v isEqualToString:@"cpu"]; i++; }
            else if ([a isEqualToString:@"--reps"] && v) { reps = v.intValue; i++; }
            else if ([a isEqualToString:@"--fixture"] && v) { fixture = v; i++; }
            else if ([a isEqualToString:@"--seconds"] && v) { so.seconds = v.doubleValue; i++; }
            else if ([a isEqualToString:@"--rounds"] && v) { so.rounds = v.intValue; i++; }
            else if (([a isEqualToString:@"--borders"] || [a isEqualToString:@"--overlays"]) && v) { so.borders = v.intValue; i++; }
            else if ([a isEqualToString:@"--painter-ms"] && v) { so.painter_ms = v.doubleValue; i++; }
            else if ([a isEqualToString:@"--cover-ms"] && v) { so.cover_ms = v.doubleValue; i++; }
            else if ([a isEqualToString:@"--recreate-every"] && v) { so.recreate_every = v.intValue; i++; }
            else if ([a isEqualToString:@"--resize-ms"] && v) { so.resize_ms = v.doubleValue; i++; }
            else if ([a isEqualToString:@"--query-ms"] && v) { so.query_ms = v.doubleValue; i++; }
            else if ([a isEqualToString:@"--serialize"]) so.serialize = YES;
            else if ([a isEqualToString:@"--bridge-conn"]) so.bridge = YES;
            else if ([a isEqualToString:@"--no-picture"]) so.picture = NO;
            else { fprintf(stderr, "unknown option %s\n", argv[i]); return 2; }
        }
        if (!display.length) { fprintf(stderr, "no test display: set MEGURIWM_TEST_DISPLAY_ID or --display\n"); return 2; }
        g_display = (CGDirectDisplayID)strtoul(display.UTF8String, NULL, 10);
        g_bounds = CGDisplayBounds(g_display);
        if (CGRectIsEmpty(g_bounds)) { fprintf(stderr, "display %u is not online\n", g_display); return 2; }
        CGDisplayModeRef dm = CGDisplayCopyDisplayMode(g_display);
        if (dm) {
            g_scale = (double)CGDisplayModeGetPixelWidth(dm) / CGDisplayModeGetWidth(dm);
            double hz = CGDisplayModeGetRefreshRate(dm);
            if (hz > 0) g_frame_ms = 1000 / hz;
            CGDisplayModeRelease(dm);
        }
        if (!sym("CGDisplayCreateImageForRect")) { fprintf(stderr, "CGDisplayCreateImageForRect is missing\n"); return 2; }
        if (!CGPreflightScreenCaptureAccess()) { fprintf(stderr, "no screen recording permission\n"); return 2; }
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
        signal(SIGPIPE, SIG_IGN);
        atexit(cleanup);
        if (appkit || (g_cpu_fix & FIX_APPKIT)) start_appkit();
        // The auto cpu_fix search takes up to 7 x ~1 s.
        if ([mode isEqualToString:@"show"]) { if (!timeout) timeout = 120; }
        else if ([mode isEqualToString:@"capture"]) { if (!timeout) timeout = 180; }
        else if ([mode isEqualToString:@"stall"]) { if (!timeout) timeout = so.rounds * 2 * (so.seconds + 3) + 60; }
        else { fprintf(stderr, "unknown mode %s\n", argv[1]); return 2; }
        static double watchdog_seconds;
        watchdog_seconds = timeout;
        pthread_t wd;
        pthread_create(&wd, NULL, watchdog, &watchdog_seconds);
        pthread_detach(wd);
        int status;
        @try {
            if ([mode isEqualToString:@"show"]) status = run_show(reps ?: 5);
            else if ([mode isEqualToString:@"capture"]) status = run_capture(reps ?: 15, fixture);
            else status = run_stall(fixture, so);
        } @catch (NSException *e) {
            emit(@{@"event": @"exception", @"reason": e.reason ?: @""});
            status = 1;
        }
        cleanup();
        emit(@{@"event": @"done", @"status": @(status)});
        return status;
    }
}
