// M2 probe: which reads of a window's bounds tell whether a move took effect?
//
// Creates a 1x1 window of its own (never ordered in), has a second process (not Dock,
// so WindowServer does not apply its moves) move it directly, by an async and by a
// sync transaction, then moves it as the owner. After each move it reads the window
// on the mover's connection and on the owner's: SLSGetWindowBounds, a
// SLSWindowQueryWindows query and CGWindowListCreateDescriptionFromArray. It also
// prints what SLSTransactionCommit returns.
//
// Result (2026-11-15, macOS 26.2): on the mover's connection SLSGetWindowBounds
// returns the requested origin although the window did not move; the query and
// CGWindowList return where it is. SLSTransactionCommit returns a pointer-like
// value, not a CGError.
//
// clang -fobjc-arc -O2 -o readback readback.m -framework Foundation \
//   -framework CoreGraphics -F/System/Library/PrivateFrameworks -framework SkyLight
#include <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#include <spawn.h>
#include <sys/wait.h>
extern char **environ;
extern int SLSMainConnectionID(void);
extern int SLSNewWindow(int cid, int kind, float x, float y, CFTypeRef region, uint32_t *wid);
extern int SLSReleaseWindow(int cid, uint32_t wid);
extern int CGSNewRegionWithRect(const CGRect *r, CFTypeRef *region);
extern int SLSGetWindowBounds(int cid, uint32_t wid, CGRect *frame);
extern int SLSMoveWindowWithGroup(int cid, uint32_t wid, CGPoint *p);
extern CFTypeRef SLSTransactionCreate(int cid);
extern void SLSTransactionMoveWindowWithGroup(CFTypeRef tx, uint32_t wid, CGPoint p);
extern long SLSTransactionCommit(CFTypeRef tx, int sync);
extern CFTypeRef SLSWindowQueryWindows(int cid, CFArrayRef wids, int flags);
extern CFTypeRef SLSWindowQueryResultCopyWindows(CFTypeRef q);
extern int SLSWindowIteratorGetCount(CFTypeRef it);
extern bool SLSWindowIteratorAdvance(CFTypeRef it);
extern CGRect SLSWindowIteratorGetBounds(CFTypeRef it);

static void report(const char *who, uint32_t wid) {
    int cid = SLSMainConnectionID();
    CGRect g = {0};
    int e = SLSGetWindowBounds(cid, wid, &g);
    CGRect q = {{NAN, NAN}, {0, 0}};
    CFTypeRef query = SLSWindowQueryWindows(cid, (__bridge CFArrayRef) @[ @(wid) ], 0);
    if (query) {
        CFTypeRef it = SLSWindowQueryResultCopyWindows(query);
        if (it) {
            SLSWindowIteratorGetCount(it);
            if (SLSWindowIteratorAdvance(it))
                q = SLSWindowIteratorGetBounds(it);
            CFRelease(it);
        }
        CFRelease(query);
    }
    CGRect l = {{NAN, NAN}, {0, 0}};
    uint32_t w = wid;
    CFArrayRef ids = CFArrayCreate(NULL, (const void **)&w, 1, NULL);
    CFArrayRef d = CGWindowListCreateDescriptionFromArray(ids);
    if (d && CFArrayGetCount(d)) {
        CFDictionaryRef b = CFDictionaryGetValue(CFArrayGetValueAtIndex(d, 0), kCGWindowBounds);
        if (b)
            CGRectMakeWithDictionaryRepresentation(b, &l);
    }
    if (d)
        CFRelease(d);
    CFRelease(ids);
    printf("  %-6s GetWindowBounds(%d) %g,%g | Query %g,%g | CGWindowList %g,%g\n", who, e,
           g.origin.x, g.origin.y, q.origin.x, q.origin.y, l.origin.x, l.origin.y);
}
static void move(const char *mode, uint32_t wid, double to) {
    int cid = SLSMainConnectionID();
    CGPoint p = {to, to};
    if (!strcmp(mode, "direct")) {
        printf("  move   direct -> %d\n", SLSMoveWindowWithGroup(cid, wid, &p));
    } else {
        CFTypeRef tx = SLSTransactionCreate(cid);
        SLSTransactionMoveWindowWithGroup(tx, wid, p);
        long r = SLSTransactionCommit(tx, !strcmp(mode, "sync"));
        printf("  move   %s commit -> 0x%lx\n", mode, r);
        CFRelease(tx);
    }
}
int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc == 5) { // child: <self> wid mode to
            uint32_t wid = (uint32_t)atoi(argv[2]);
            move(argv[3], wid, atof(argv[4]));
            report("mover", wid);
            return 0;
        }
        int cid = SLSMainConnectionID();
        CFTypeRef region;
        CGRect r = {{0, 0}, {1, 1}};
        CGSNewRegionWithRect(&r, &region);
        uint32_t wid;
        SLSNewWindow(cid, 2, -100, -100, region, &wid);
        CFRelease(region);
        printf("created\n");
        report("owner", wid);
        double to = -120;
        const char *modes[] = {"direct", "async", "sync"};
        for (int i = 0; i < 3; i++, to -= 20) {
            printf("another process, %s, to %g\n", modes[i], to);
            char w[16], t[16];
            snprintf(w, sizeof w, "%u", wid);
            snprintf(t, sizeof t, "%g", to);
            char *args[] = {argv[0], "child", w, (char *)modes[i], t, NULL};
            pid_t pid;
            fflush(stdout);
            posix_spawn(&pid, argv[0], NULL, NULL, args, environ);
            int st;
            waitpid(pid, &st, 0);
            report("owner", wid);
        }
        for (int i = 0; i < 3; i++, to -= 20) {
            printf("owner, %s, to %g\n", modes[i], to);
            move(modes[i], wid, to);
            report("owner", wid);
        }
        SLSReleaseWindow(cid, wid);
    }
}
