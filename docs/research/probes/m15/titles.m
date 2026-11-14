// M1.5 probe: does WindowServer give another app's window titles without
// screen-recording access?
//
// Reads the windows of one pid on the active Space with SLSWindowQueryWindows and
// flags QUERY_TITLES, and for comparison kCGWindowName from CGWindowListCopyWindowInfo.
// Prints whether each title came back and its length, never the title itself, and
// CGPreflightScreenCaptureAccess (which never prompts).
//
// Read-only. Point it at the fixture (`MeguriFixture --hold`), not at other apps.
// Run it twice: from the terminal (which has screen-recording access), and as its own
// app bundle launched with `open`, which has no access of its own. See
// docs/research/probes/README.md for the bundle.
//
// usage: titles <pid>
#import <Cocoa/Cocoa.h>

typedef int Cid;
extern Cid SLSMainConnectionID(void);
extern CFTypeRef SLSWindowQueryWindows(Cid cid, CFArrayRef wids, uint32_t flags);
extern CFTypeRef SLSWindowQueryResultCopyWindows(CFTypeRef query);
extern int SLSWindowIteratorGetCount(CFTypeRef it);
extern bool SLSWindowIteratorAdvance(CFTypeRef it);
extern uint32_t SLSWindowIteratorGetWindowID(CFTypeRef it);
extern int SLSWindowIteratorGetPID(CFTypeRef it);
extern CFStringRef SLSWindowIteratorCopyTitle(CFTypeRef it);
extern CFArrayRef SLSCopyWindowsWithOptionsAndTags(Cid cid, uint32_t owner, CFArrayRef spaces,
                                                   uint32_t options, uint64_t *set,
                                                   uint64_t *clear);
extern uint64_t SLSGetActiveSpace(Cid cid);

enum { QUERY_TITLES = 1, LIST_INCLUDING_HIDDEN = 0x7 };

int main(int argc, char **argv) {
    @autoreleasepool {
        setvbuf(stdout, NULL, _IONBF, 0);
        if (argc != 2) {
            fprintf(stderr, "usage: %s <pid>\n", argv[0]);
            return 2;
        }
        int pid = atoi(argv[1]);
        printf("screen-capture preflight=%d\n", CGPreflightScreenCaptureAccess());

        Cid cid = SLSMainConnectionID();
        uint64_t set = 0, clear = 0;
        NSArray *spaces = @[ @(SLSGetActiveSpace(cid)) ];
        NSArray *all = CFBridgingRelease(SLSCopyWindowsWithOptionsAndTags(
            cid, 0, (__bridge CFArrayRef)spaces, LIST_INCLUDING_HIDDEN, &set, &clear));
        CFTypeRef q =
            all ? SLSWindowQueryWindows(cid, (__bridge CFArrayRef)all, QUERY_TITLES) : NULL;
        CFTypeRef it = q ? SLSWindowQueryResultCopyWindows(q) : NULL;
        if (q)
            CFRelease(q);
        if (!it) {
            printf("query failed\n");
            return 1;
        }
        SLSWindowIteratorGetCount(it);
        while (SLSWindowIteratorAdvance(it)) {
            if (SLSWindowIteratorGetPID(it) != pid)
                continue;
            CFStringRef t = SLSWindowIteratorCopyTitle(it);
            printf("skylight wid=%u title=%s len=%ld\n", SLSWindowIteratorGetWindowID(it),
                   t ? "yes" : "null", t ? (long)CFStringGetLength(t) : -1L);
            if (t)
                CFRelease(t);
        }
        CFRelease(it);

        NSArray *info =
            CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionAll, kCGNullWindowID));
        for (NSDictionary *d in info) {
            if ([d[(id)kCGWindowOwnerPID] intValue] != pid)
                continue;
            NSString *name = d[(id)kCGWindowName];
            printf("cgwindowlist wid=%d name=%s len=%ld\n", [d[(id)kCGWindowNumber] intValue],
                   name ? "yes" : "absent", name ? (long)name.length : -1L);
        }
    }
    return 0;
}
