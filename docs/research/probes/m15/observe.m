// M1.5 probe: what WindowServer reports about another app's windows, next to AX.
//
// Launches the fixture (tools/fixture, `--scenario kinds` unless other arguments are
// given), registers connection notify procs for codes 700..1799 on this process's main
// connection, and logs:
//   - every notification whose payload names a fixture window (the wid at any 4-byte
//     offset in the first 64 bytes) or the fixture's pid / connection id at offset 0,
//     with the payload in hex, and for 1325 the window's state at that moment;
//   - after every fixture step, one snapshot per fixture window from
//     SLSWindowQueryWindows (tags, attributes, level, alpha, parent, bounds,
//     constraints, title length, spaces), AX role / subrole / minimized for comparison,
//     and the SLSCopyWindowsWithOptionsAndTags lists for the fixture's connection
//     (other owners' windows in them are counted, not named);
//   - every other notification as its code, length and time only (no payload), and at
//     the end how many arrived per code.
//
// Read-only. Only the fixture changes its own windows; other windows are looked up only
// to learn their owner pid, and nothing about them is printed. Titles are printed as a
// length.
//
// usage: observe [--no-subscribe] [--snap-ms N] <fixture-binary> [fixture args...]
//   --no-subscribe  do not call SLSRequestNotificationsForWindows for fixture windows
//   --snap-ms       delay from a step line to its snapshot (default 350, so that the
//                   ordering animations of the 500 ms default steps have finished)
#import <ApplicationServices/ApplicationServices.h>
#import <Cocoa/Cocoa.h>
#include <mach/mach_time.h>
#include <pthread.h>

typedef int Cid;
extern Cid SLSMainConnectionID(void);
typedef void (*NotifyProc)(uint32_t type, void *data, size_t len, void *ctx, Cid cid);
extern CGError SLSRegisterConnectionNotifyProc(Cid cid, NotifyProc proc, uint32_t type, void *ctx);
extern CGError SLSRequestNotificationsForWindows(Cid cid, const uint32_t *wids, int count);
extern CFTypeRef SLSWindowQueryWindows(Cid cid, CFArrayRef wids, uint32_t flags);
extern CFTypeRef SLSWindowQueryResultCopyWindows(CFTypeRef query);
extern int SLSWindowIteratorGetCount(CFTypeRef it);
extern bool SLSWindowIteratorAdvance(CFTypeRef it);
extern uint32_t SLSWindowIteratorGetWindowID(CFTypeRef it);
extern uint32_t SLSWindowIteratorGetParentID(CFTypeRef it);
extern uint64_t SLSWindowIteratorGetTags(CFTypeRef it);
extern uint64_t SLSWindowIteratorGetAttributes(CFTypeRef it);
extern int SLSWindowIteratorGetLevel(CFTypeRef it);
extern int SLSWindowIteratorGetPID(CFTypeRef it);
extern CGRect SLSWindowIteratorGetBounds(CFTypeRef it);
extern float SLSWindowIteratorGetAlpha(CFTypeRef it);
extern CFStringRef SLSWindowIteratorCopyTitle(CFTypeRef it);
extern int SLSWindowIteratorGetAttachedWindowCount(CFTypeRef it);
extern CGError SLSWindowIteratorGetConstraints(CFTypeRef it, CGSize *min, CGSize *max, CGSize *cur);
extern CGError SLSPackagesGetWindowConstraints(Cid cid, uint32_t wid, CGSize *min, CGSize *max,
                                               CGSize *cur);
extern CFArrayRef SLSCopySpacesForWindows(Cid cid, uint32_t selector, CFArrayRef wids);
extern CFArrayRef SLSCopyWindowsWithOptionsAndTags(Cid cid, uint32_t owner, CFArrayRef spaces,
                                                   uint32_t options, uint64_t *set,
                                                   uint64_t *clear);
extern uint64_t SLSGetActiveSpace(Cid cid);
extern CGError SLSGetConnectionIDForPSN(Cid cid, const ProcessSerialNumber *psn, Cid *out);
extern CGError _SLPSGetFrontProcess(ProcessSerialNumber *psn);
extern AXError _AXUIElementGetWindow(AXUIElementRef element, uint32_t *wid);
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
static OSStatus psn_for_pid(pid_t pid, ProcessSerialNumber *psn) {
    return GetProcessForPID(pid, psn);
}
#pragma clang diagnostic pop

enum { FIRST_CODE = 700, LAST_CODE = 1800, SCAN_BYTES = 64, QUERY_TITLES = 1 };

// SLSWindowTags bit names, from rift src/sys/skylight.rs (b571fe7).
static const char *TAG_NAMES[64] = {
    "DOCUMENT",
    "FLOATING",
    "NO_DOCK_BADGE",
    "DISABLE_SHADOW",
    "HQ_RESAMPLING",
    "CURSOR_IN_BG",
    "WORKS_WHEN_MODAL",
    "ATTACHED",
    "IGNORE_ALPHA_DRAG",
    "IGNORE_FOR_EVENTS",
    "OPAQUE_FOR_EVENTS",
    "ON_ALL_WORKSPACES",
    "PTR_AVOID_CPS",
    "KIT_VISIBLE",
    "HIDE_ON_DEACTIVATE",
    "AVOIDS_ACTIVATION",
    "PREVENTS_ACTIVATION",
    "IGNORES_OPTION",
    "IGNORES_CYCLE",
    "DEFERS_ORDERING",
    "DEFERS_ACTIVATION",
    "IGNORE_AS_FRONT",
    "SERVER_SIDE_DRAG",
    "MOUSE_DOWN_GRABBED",
    "DONT_HIDE",
    "DONT_DIM",
    "INSTANT_MOUSER",
    "OWNER_FOLLOWS_FG",
    "ACTIVATION_LEVEL",
    "BRING_OWNER_FWD",
    "BEFORE_LOGIN",
    "MODAL",
    "WM_AWARE",
    "FOLLOWS_DOC_SPACE",
    "NO_MIRROR_REFLECTION",
    "MESHED",
    "CORE_DRAGGING",
    "AVOIDS_CAPTURE",
    "IGNORE_FOR_EXPOSE",
    "HIDDEN",
    "INCLUDE_IN_CYCLE",
    "GESTURES_IN_BG",
    "FULL_SCREEN",
    "MAGIC_ZOOM",
    "SUPER_STICKY",
    "FRIEND_OF_FULLSCREEN",
    "MENU_BAR",
    "DESKTOP_AFFINITY",
    "NEVER_STICKY",
    "DESKTOP_PICTURE",
    "IGNORES_WS_HEURISTICS",
    "ORDERS_FWD_ON_FLUSH",
    "USER_INPUT_ACCESSORY",
    "NON_COMPOSITING",
    "DRAGS_GROUP_PARENT",
    "NEVER_FLATTEN",
    "FULL_SCREEN_CAPABLE",
    "TILE_CAPABLE",
    "IGNORE_SCREEN_SHARING",
    "SHARE_WITH_PARENT",
    "MINIATURIZED",
    "SHARING_INDICATOR",
    "IGNORE_TRANSIENT_ORDER",
    "TRIVIAL_LAYER_TREE",
};

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static uint64_t t0;
static mach_timebase_info_data_t timebase;
static Cid cid;
static pid_t fx_pid;
static Cid fx_cid;
static ProcessSerialNumber fx_psn;
static BOOL subscribe = YES;
static BOOL off_main_noted;
static NSMutableSet<NSNumber *> *fx_wids;
static NSMutableDictionary<NSNumber *, NSNumber *> *owner_of;   // wid -> pid (successful reads)
static NSMutableDictionary<NSNumber *, NSString *> *names;      // wid -> fixture name
static NSMutableDictionary<NSNumber *, NSNumber *> *last_tags;  // wid -> tags
static NSMutableDictionary<NSNumber *, NSNumber *> *last_attrs; // wid -> attributes
static NSCountedSet<NSNumber *> *other_codes;
static NSCountedSet<NSNumber *> *fx_codes;

static double now_ms(void) {
    return (double)(mach_absolute_time() - t0) * timebase.numer / timebase.denom / 1e6;
}

static NSString *name_of(uint32_t wid) {
    NSString *n = names[@(wid)];
    return n ? [NSString stringWithFormat:@"%u(%@)", wid, n]
             : [NSString stringWithFormat:@"%u", wid];
}

static NSString *tag_list(uint64_t tags) {
    NSMutableArray *out = [NSMutableArray array];
    for (int bit = 0; bit < 64; bit++) {
        if (tags & (1ull << bit))
            [out addObject:@(TAG_NAMES[bit])];
    }
    return [out componentsJoinedByString:@","];
}

static NSString *tag_diff(uint64_t before, uint64_t after) {
    NSMutableArray *out = [NSMutableArray array];
    for (int bit = 0; bit < 64; bit++) {
        uint64_t m = 1ull << bit;
        if ((after & m) && !(before & m))
            [out addObject:[NSString stringWithFormat:@"+%s", TAG_NAMES[bit]]];
        if (!(after & m) && (before & m))
            [out addObject:[NSString stringWithFormat:@"-%s", TAG_NAMES[bit]]];
    }
    return out.count ? [out componentsJoinedByString:@","] : @"=";
}

static NSString *bit_diff(uint64_t before, uint64_t after) {
    NSMutableArray *out = [NSMutableArray array];
    for (int bit = 0; bit < 64; bit++) {
        uint64_t m = 1ull << bit;
        if ((after & m) && !(before & m))
            [out addObject:[NSString stringWithFormat:@"+%d", bit]];
        if (!(after & m) && (before & m))
            [out addObject:[NSString stringWithFormat:@"-%d", bit]];
    }
    return out.count ? [out componentsJoinedByString:@","] : @"=";
}

static CFArrayRef wid_array(NSArray<NSNumber *> *wids) {
    return (__bridge_retained CFArrayRef)wids;
}

// Owner pid of `wid` from WindowServer, or -1 when the query returns nothing.
static int query_pid(uint32_t wid) {
    CFArrayRef ids = wid_array(@[ @(wid) ]);
    CFTypeRef q = SLSWindowQueryWindows(cid, ids, 0);
    CFRelease(ids);
    if (!q)
        return -1;
    CFTypeRef it = SLSWindowQueryResultCopyWindows(q);
    CFRelease(q);
    if (!it)
        return -1;
    int pid = -1;
    if (SLSWindowIteratorGetCount(it) > 0 && SLSWindowIteratorAdvance(it))
        pid = SLSWindowIteratorGetPID(it);
    CFRelease(it);
    return pid;
}

static void request_notifications(void) {
    if (!subscribe)
        return;
    NSArray<NSNumber *> *all = fx_wids.allObjects;
    uint32_t ids[256];
    int n = 0;
    for (NSNumber *w in all) {
        if (n < 256)
            ids[n++] = w.unsignedIntValue;
    }
    CGError e = SLSRequestNotificationsForWindows(cid, ids, n);
    printf("%9.3f sub  %d windows err=%d\n", now_ms(), n, e);
}

static void add_fixture_window(uint32_t wid) {
    if ([fx_wids containsObject:@(wid)])
        return;
    [fx_wids addObject:@(wid)];
    owner_of[@(wid)] = @(fx_pid);
    request_notifications();
}

static BOOL is_fixture_window(uint32_t wid) {
    if (wid == 0)
        return NO;
    if ([fx_wids containsObject:@(wid)])
        return YES;
    NSNumber *known = owner_of[@(wid)];
    if (known)
        return NO;
    int pid = query_pid(wid);
    if (pid < 0)
        return NO;
    owner_of[@(wid)] = @(pid);
    if (pid != fx_pid)
        return NO;
    add_fixture_window(wid);
    return YES;
}

static void resolve_fixture_cid(void) {
    if (fx_cid || !fx_pid)
        return;
    if (psn_for_pid(fx_pid, &fx_psn) != noErr)
        return;
    Cid out = 0;
    if (SLSGetConnectionIDForPSN(cid, &fx_psn, &out) == kCGErrorSuccess)
        fx_cid = out;
}

// The window's state at the moment a notification about it arrives, as a reader that
// queries in response would see it.
static void print_now(uint32_t wid) {
    CFArrayRef ids = wid_array(@[ @(wid) ]);
    CFTypeRef q = SLSWindowQueryWindows(cid, ids, 0);
    CFRelease(ids);
    CFTypeRef it = q ? SLSWindowQueryResultCopyWindows(q) : NULL;
    if (q)
        CFRelease(q);
    if (it && SLSWindowIteratorGetCount(it) > 0 && SLSWindowIteratorAdvance(it)) {
        CGRect b = SLSWindowIteratorGetBounds(it);
        printf("               now parent=%u level=%d attrs=0x%llx bounds=(%.0fx%.0f) tags=%s\n",
               SLSWindowIteratorGetParentID(it), SLSWindowIteratorGetLevel(it),
               SLSWindowIteratorGetAttributes(it), b.size.width, b.size.height,
               tag_list(SLSWindowIteratorGetTags(it)).UTF8String);
    } else {
        printf("               now not returned\n");
    }
    if (it)
        CFRelease(it);
}

static void on_notify(uint32_t type, void *data, size_t len, void *ctx, Cid conn) {
    double t = now_ms();
    pthread_mutex_lock(&lock);
    if (!pthread_main_np() && !off_main_noted) {
        off_main_noted = YES;
        printf("%9.3f note notify procs run off the main thread\n", t);
    }
    const uint8_t *bytes = data;
    NSMutableArray *hits = [NSMutableArray array];
    if (bytes && fx_pid) {
        // Look the first two candidates up in WindowServer; elsewhere match known wids.
        if (len >= 4) {
            uint32_t w;
            memcpy(&w, bytes, 4);
            if (is_fixture_window(w))
                [hits addObject:[NSString stringWithFormat:@"wid@0=%@", name_of(w)]];
            else if (w == (uint32_t)fx_pid)
                [hits addObject:@"pid@0"];
            else if (fx_cid && w == (uint32_t)fx_cid)
                [hits addObject:@"cid@0"];
        }
        if (len >= 12) {
            uint32_t w;
            memcpy(&w, bytes + 8, 4);
            if (is_fixture_window(w))
                [hits addObject:[NSString stringWithFormat:@"wid@8=%@", name_of(w)]];
        }
        for (size_t off = 4; off + 4 <= len && off < SCAN_BYTES; off += 4) {
            if (off == 8)
                continue;
            uint32_t w;
            memcpy(&w, bytes + off, 4);
            if ([fx_wids containsObject:@(w)])
                [hits addObject:[NSString stringWithFormat:@"wid@%zu=%@", off, name_of(w)]];
        }
    }
    if (hits.count) {
        [fx_codes addObject:@(type)];
        NSMutableString *hex = [NSMutableString string];
        for (size_t i = 0; i < len && i < SCAN_BYTES; i++) {
            [hex appendFormat:@"%02x%s", bytes[i], (i % 4 == 3 && i + 1 < len) ? " " : ""];
        }
        printf("%9.3f ev   %u len=%zu %s hex=%s%s\n", t, type, len,
               [hits componentsJoinedByString:@" "].UTF8String, hex.UTF8String,
               len > SCAN_BYTES ? "..." : "");
        if (type == 1325 && len >= 12) {
            uint32_t w;
            memcpy(&w, bytes + 8, 4);
            print_now(w);
        }
    } else {
        [other_codes addObject:@(type)];
        printf("%9.3f oth  %u len=%zu\n", t, type, len);
    }
    pthread_mutex_unlock(&lock);
}

static NSString *ax_string(AXUIElementRef e, CFStringRef attr) {
    CFTypeRef v = NULL;
    if (AXUIElementCopyAttributeValue(e, attr, &v) != kAXErrorSuccess || !v)
        return @"-";
    NSString *s = CFGetTypeID(v) == CFStringGetTypeID() ? [(__bridge NSString *)v copy] : @"?";
    CFRelease(v);
    return s;
}

static NSString *ax_bool(AXUIElementRef e, CFStringRef attr) {
    CFTypeRef v = NULL;
    if (AXUIElementCopyAttributeValue(e, attr, &v) != kAXErrorSuccess || !v)
        return @"-";
    NSString *s =
        CFGetTypeID(v) == CFBooleanGetTypeID() ? (CFBooleanGetValue(v) ? @"1" : @"0") : @"?";
    CFRelease(v);
    return s;
}

// wid -> "role/subrole min=0|1" for the fixture's AX windows and their sheets.
static NSDictionary<NSNumber *, NSString *> *ax_windows(void) {
    NSMutableDictionary *out = [NSMutableDictionary dictionary];
    AXUIElementRef app = AXUIElementCreateApplication(fx_pid);
    AXUIElementSetMessagingTimeout(app, 0.5);
    CFArrayRef list = NULL;
    if (AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, (CFTypeRef *)&list) ==
            kAXErrorSuccess &&
        list) {
        for (CFIndex i = 0; i < CFArrayGetCount(list); i++) {
            AXUIElementRef w = (AXUIElementRef)CFArrayGetValueAtIndex(list, i);
            NSMutableArray *elements = [NSMutableArray arrayWithObject:(__bridge id)w];
            CFArrayRef kids = NULL;
            if (AXUIElementCopyAttributeValue(w, kAXChildrenAttribute, (CFTypeRef *)&kids) ==
                    kAXErrorSuccess &&
                kids) {
                for (CFIndex k = 0; k < CFArrayGetCount(kids); k++) {
                    AXUIElementRef c = (AXUIElementRef)CFArrayGetValueAtIndex(kids, k);
                    if ([ax_string(c, kAXRoleAttribute) isEqualToString:@"AXSheet"])
                        [elements addObject:(__bridge id)c];
                }
                CFRelease(kids);
            }
            for (id el in elements) {
                AXUIElementRef e = (__bridge AXUIElementRef)el;
                uint32_t wid = 0;
                if (_AXUIElementGetWindow(e, &wid) != kAXErrorSuccess)
                    continue;
                out[@(wid)] =
                    [NSString stringWithFormat:@"%@/%@ min=%@", ax_string(e, kAXRoleAttribute),
                                               ax_string(e, kAXSubroleAttribute),
                                               ax_bool(e, kAXMinimizedAttribute)];
            }
        }
        CFRelease(list);
    }
    CFRelease(app);
    return out;
}

static NSString *enum_list(uint32_t options, uint64_t space) {
    if (!fx_cid)
        return @"(no cid)";
    CFArrayRef spaces = wid_array(@[ @(space) ]);
    uint64_t set = 0, clear = 0;
    CFArrayRef list = SLSCopyWindowsWithOptionsAndTags(cid, fx_cid, spaces, options, &set, &clear);
    CFRelease(spaces);
    if (!list)
        return @"NULL";
    NSMutableArray *out = [NSMutableArray array];
    for (NSNumber *w in (__bridge NSArray *)list) {
        // The list also has windows of other owners (the menu bar's, pid 0): name only
        // the fixture's, and count the rest.
        if (is_fixture_window(w.unsignedIntValue))
            [out addObject:name_of(w.unsignedIntValue)];
        else
            [out addObject:@"other"];
    }
    CFRelease(list);
    return [NSString stringWithFormat:@"[%@]", [out componentsJoinedByString:@" "]];
}

static void snapshot(NSString *step) {
    pthread_mutex_lock(&lock);
    resolve_fixture_cid();
    double t = now_ms();
    ProcessSerialNumber front = {0};
    _SLPSGetFrontProcess(&front);
    BOOL fx_front = fx_cid && front.highLongOfPSN == fx_psn.highLongOfPSN &&
                    front.lowLongOfPSN == fx_psn.lowLongOfPSN;
    uint64_t space = SLSGetActiveSpace(cid);
    printf("%9.3f snap after \"%s\" front=%s\n", t, step.UTF8String,
           fx_front ? "FIXTURE" : "other");
    printf("          enum 0x2 %s\n", enum_list(0x2, space).UTF8String);
    printf("          enum 0x7 %s\n", enum_list(0x7, space).UTF8String);

    NSArray<NSNumber *> *wids = [fx_wids.allObjects sortedArrayUsingSelector:@selector(compare:)];
    NSDictionary *ax = ax_windows();
    NSMutableSet *missing = [NSMutableSet setWithArray:wids];
    CFArrayRef ids = wid_array(wids);
    CFTypeRef q = SLSWindowQueryWindows(cid, ids, QUERY_TITLES);
    CFTypeRef it = q ? SLSWindowQueryResultCopyWindows(q) : NULL;
    if (q)
        CFRelease(q);
    if (it && SLSWindowIteratorGetCount(it) >= 0) {
        while (SLSWindowIteratorAdvance(it)) {
            uint32_t wid = SLSWindowIteratorGetWindowID(it);
            [missing removeObject:@(wid)];
            uint64_t tags = SLSWindowIteratorGetTags(it),
                     attrs = SLSWindowIteratorGetAttributes(it);
            CGRect b = SLSWindowIteratorGetBounds(it);
            CGSize mn = {0}, mx = {0}, cur = {0};
            SLSWindowIteratorGetConstraints(it, &mn, &mx, &cur);
            const char *csrc = "iter";
            if (!mn.width && !mn.height && !mx.width && !mx.height) {
                CGError pe = SLSPackagesGetWindowConstraints(cid, wid, &mn, &mx, &cur);
                csrc = pe == kCGErrorSuccess ? "pkg" : "pkg-err";
            }
            CFStringRef title = SLSWindowIteratorCopyTitle(it);
            long title_len = title ? (long)CFStringGetLength(title) : -1;
            if (title)
                CFRelease(title);
            CFArrayRef one = wid_array(@[ @(wid) ]);
            CFArrayRef sp = SLSCopySpacesForWindows(cid, 0x7, one);
            CFRelease(one);
            NSString *spaces =
                sp ? [NSString stringWithFormat:@"%lu", (unsigned long)CFArrayGetCount(sp)]
                   : @"NULL";
            BOOL on_current = sp && [(__bridge NSArray *)sp containsObject:@(space)];
            if (sp)
                CFRelease(sp);
            NSNumber *pt = last_tags[@(wid)], *pa = last_attrs[@(wid)];
            NSString *tag_text = pt ? tag_diff(pt.unsignedLongLongValue, tags) : tag_list(tags);
            NSString *attr_text = pa ? bit_diff(pa.unsignedLongLongValue, attrs) : @"";
            last_tags[@(wid)] = @(tags);
            last_attrs[@(wid)] = @(attrs);
            printf("          %-12s pid=%d level=%d alpha=%.2f parent=%s attached=%d "
                   "bounds=(%.0f,%.0f %.0fx%.0f)\n",
                   name_of(wid).UTF8String, SLSWindowIteratorGetPID(it),
                   SLSWindowIteratorGetLevel(it), SLSWindowIteratorGetAlpha(it),
                   name_of(SLSWindowIteratorGetParentID(it)).UTF8String,
                   SLSWindowIteratorGetAttachedWindowCount(it), b.origin.x, b.origin.y,
                   b.size.width, b.size.height);
            printf(
                "                       constraints(%s) min=%.0fx%.0f max=%.0fx%.0f cur=%.0fx%.0f "
                "title=%ld spaces=%s%s ax=%s\n",
                csrc, mn.width, mn.height, mx.width, mx.height, cur.width, cur.height, title_len,
                spaces.UTF8String, on_current ? "(current)" : "",
                [ax[@(wid)] ?: @"none" UTF8String]);
            printf("                       tags=0x%016llx %s\n", tags, tag_text.UTF8String);
            printf("                       attrs=0x%016llx %s\n", attrs, attr_text.UTF8String);
        }
    } else {
        printf("          query failed\n");
    }
    if (it)
        CFRelease(it);
    CFRelease(ids);
    for (NSNumber *w in [missing.allObjects sortedArrayUsingSelector:@selector(compare:)]) {
        printf("          %-12s not returned ax=%s\n", name_of(w.unsignedIntValue).UTF8String,
               [ax[w] ?: @"none" UTF8String]);
    }
    fflush(stdout);
    pthread_mutex_unlock(&lock);
}

static void on_fixture_line(NSString *line) {
    pthread_mutex_lock(&lock);
    printf("%9.3f step %s\n", now_ms(), line.UTF8String);
    NSRegularExpression *re = [NSRegularExpression regularExpressionWithPattern:@"(\\w+) wid=(\\d+)"
                                                                        options:0
                                                                          error:nil];
    for (NSTextCheckingResult *m in [re matchesInString:line
                                                options:0
                                                  range:NSMakeRange(0, line.length)]) {
        uint32_t wid = (uint32_t)[[line substringWithRange:[m rangeAtIndex:2]] longLongValue];
        names[@(wid)] = [line substringWithRange:[m rangeAtIndex:1]];
        add_fixture_window(wid);
    }
    NSRegularExpression *pid_re = [NSRegularExpression regularExpressionWithPattern:@"pid=(\\d+)"
                                                                            options:0
                                                                              error:nil];
    NSTextCheckingResult *pm = [pid_re firstMatchInString:line
                                                  options:0
                                                    range:NSMakeRange(0, line.length)];
    if (pm && !fx_pid)
        fx_pid = (pid_t)[[line substringWithRange:[pm rangeAtIndex:1]] intValue];
    fflush(stdout);
    pthread_mutex_unlock(&lock);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        int i = 1;
        double snap_ms = 350;
        for (; i < argc && argv[i][0] == '-'; i++) {
            if (!strcmp(argv[i], "--no-subscribe"))
                subscribe = NO;
            else if (!strcmp(argv[i], "--snap-ms") && i + 1 < argc)
                snap_ms = atof(argv[++i]);
            else
                break;
        }
        if (i >= argc) {
            fprintf(stderr, "usage: %s [--no-subscribe] [--snap-ms N] <fixture> [args...]\n",
                    argv[0]);
            return 2;
        }
        NSString *fixture = @(argv[i++]);
        NSMutableArray *fixture_args = [NSMutableArray array];
        for (; i < argc; i++)
            [fixture_args addObject:@(argv[i])];
        if (!fixture_args.count)
            [fixture_args addObjectsFromArray:@[ @"--scenario", @"kinds", @"--step-ms", @"500" ]];

        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        mach_timebase_info(&timebase);
        t0 = mach_absolute_time();
        cid = SLSMainConnectionID();
        fx_wids = [NSMutableSet set];
        owner_of = [NSMutableDictionary dictionary];
        names = [NSMutableDictionary dictionary];
        last_tags = [NSMutableDictionary dictionary];
        last_attrs = [NSMutableDictionary dictionary];
        other_codes = [NSCountedSet set];
        fx_codes = [NSCountedSet set];
        int failed = 0;
        for (uint32_t code = FIRST_CODE; code < LAST_CODE; code++) {
            if (SLSRegisterConnectionNotifyProc(cid, on_notify, code, NULL) != kCGErrorSuccess)
                failed++;
        }
        printf("%9.3f registered %d..%d (%d failed) subscribe=%s screen-capture=%s\n", now_ms(),
               FIRST_CODE, LAST_CODE - 1, failed, subscribe ? "yes" : "no",
               CGPreflightScreenCaptureAccess() ? "granted" : "not granted");

        NSTask *task = [[NSTask alloc] init];
        task.executableURL = [NSURL fileURLWithPath:fixture];
        task.arguments = fixture_args;
        NSPipe *pipe = [NSPipe pipe];
        task.standardOutput = pipe;
        NSMutableString *pending = [NSMutableString string];
        pipe.fileHandleForReading.readabilityHandler = ^(NSFileHandle *h) {
            NSData *d = h.availableData;
            if (!d.length) {
                h.readabilityHandler = nil;
                return;
            }
            NSString *chunk = [[NSString alloc] initWithData:d encoding:NSUTF8StringEncoding];
            dispatch_async(dispatch_get_main_queue(), ^{
                [pending appendString:chunk];
                NSRange nl;
                while ((nl = [pending rangeOfString:@"\n"]).location != NSNotFound) {
                    NSString *line = [pending substringToIndex:nl.location];
                    [pending deleteCharactersInRange:NSMakeRange(0, nl.location + 1)];
                    on_fixture_line(line);
                    if ([line containsString:@" exit"] || [line containsString:@"pid="])
                        continue;
                    dispatch_after(
                        dispatch_time(DISPATCH_TIME_NOW, (int64_t)(snap_ms * NSEC_PER_MSEC)),
                        dispatch_get_main_queue(), ^{
                            snapshot(line);
                        });
                }
            });
        };
        task.terminationHandler = ^(NSTask *t) {
            dispatch_after(
                dispatch_time(DISPATCH_TIME_NOW, 500 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
                    pthread_mutex_lock(&lock);
                    printf("%9.3f fixture exited status=%d\n", now_ms(), t.terminationStatus);
                    printf("fixture-scoped codes:");
                    for (NSNumber *c in
                         [fx_codes.allObjects sortedArrayUsingSelector:@selector(compare:)])
                        printf(" %u×%lu", c.unsignedIntValue,
                               (unsigned long)[fx_codes countForObject:c]);
                    printf("\nother codes (not about the fixture):");
                    for (NSNumber *c in
                         [other_codes.allObjects sortedArrayUsingSelector:@selector(compare:)])
                        printf(" %u×%lu", c.unsignedIntValue,
                               (unsigned long)[other_codes countForObject:c]);
                    printf("\nlegend:");
                    for (NSNumber *w in
                         [names.allKeys sortedArrayUsingSelector:@selector(compare:)])
                        printf(" %u=%s", w.unsignedIntValue, names[w].UTF8String);
                    printf("\n");
                    fflush(stdout);
                    exit(0);
                });
        };
        NSError *err = nil;
        if (![task launchAndReturnError:&err]) {
            fprintf(stderr, "launch %s: %s\n", fixture.UTF8String,
                    err.localizedDescription.UTF8String);
            return 1;
        }
        fx_pid = task.processIdentifier;
        printf("%9.3f launched fixture pid=%d\n", now_ms(), fx_pid);
        [NSApp run];
    }
    return 0;
}
