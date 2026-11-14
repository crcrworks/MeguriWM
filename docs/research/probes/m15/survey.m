// M1.5 survey: SkyLight tags of every window of the regular apps on the current Space,
// next to the AX role / subrole and whether AX can set the size. Used to check that a
// classification from tags agrees with AX on real apps, not only on the fixture.
//
// Read-only: it neither moves nor focuses anything. Titles are reported only as present
// or absent. Keep the output out of the repository; it names the running apps.
//
// usage: survey [--all]   (--all also lists windows that are not on screen)
#import <ApplicationServices/ApplicationServices.h>
#import <Cocoa/Cocoa.h>

typedef int Cid;
extern Cid SLSMainConnectionID(void);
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
extern CFArrayRef SLSCopyWindowsWithOptionsAndTags(Cid cid, uint32_t owner, CFArrayRef spaces,
                                                   uint32_t options, uint64_t *set,
                                                   uint64_t *clear);
extern uint64_t SLSGetActiveSpace(Cid cid);
extern CGError SLSGetConnectionIDForPSN(Cid cid, const ProcessSerialNumber *psn, Cid *out);
extern AXError _AXUIElementGetWindow(AXUIElementRef element, uint32_t *wid);
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
static OSStatus psn_for_pid(pid_t pid, ProcessSerialNumber *psn) {
    return GetProcessForPID(pid, psn);
}
#pragma clang diagnostic pop

// Bits worth naming for classification; see observe.m for the full list.
static const struct {
    int bit;
    const char *name;
} TAGS[] = {
    {0, "DOC"},         {1, "FLOAT"},       {7, "ATTACHED"},       {9, "IGNORE_EVENTS"},
    {11, "ALL_SPACES"}, {13, "KIT_VIS"},    {14, "HIDE_ON_DEACT"}, {16, "NO_ACTIVATE"},
    {18, "NO_CYCLE"},   {31, "MODAL"},      {39, "HIDDEN"},        {42, "FULLSCREEN"},
    {45, "FRIEND_FS"},  {56, "FS_CAPABLE"}, {57, "TILE_CAPABLE"},  {60, "MINI"},
};

static NSString *tag_names(uint64_t tags) {
    NSMutableArray *out = [NSMutableArray array];
    for (size_t i = 0; i < sizeof TAGS / sizeof TAGS[0]; i++) {
        if (tags & (1ull << TAGS[i].bit))
            [out addObject:@(TAGS[i].name)];
    }
    return [out componentsJoinedByString:@","];
}

static NSString *ax_string(AXUIElementRef e, CFStringRef attr) {
    CFTypeRef v = NULL;
    if (AXUIElementCopyAttributeValue(e, attr, &v) != kAXErrorSuccess || !v)
        return @"-";
    NSString *s = CFGetTypeID(v) == CFStringGetTypeID() ? [(__bridge NSString *)v copy] : @"?";
    CFRelease(v);
    return s;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        BOOL all = argc > 1 && !strcmp(argv[1], "--all");
        Cid cid = SLSMainConnectionID();
        uint64_t space = SLSGetActiveSpace(cid);
        NSArray *spaces = @[ @(space) ];
        printf("bundle\twid\tlevel\tparent\tonscreen\ttitle\tsize\ttags\tax\n");
        for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
            if (app.activationPolicy != NSApplicationActivationPolicyRegular)
                continue;
            pid_t pid = app.processIdentifier;
            ProcessSerialNumber psn;
            Cid owner = 0;
            if (psn_for_pid(pid, &psn) != noErr ||
                SLSGetConnectionIDForPSN(cid, &psn, &owner) != kCGErrorSuccess || !owner)
                continue;

            // AX: wid -> role/subrole and whether the size is settable.
            NSMutableDictionary<NSNumber *, NSString *> *ax = [NSMutableDictionary dictionary];
            AXUIElementRef ae = AXUIElementCreateApplication(pid);
            AXUIElementSetMessagingTimeout(ae, 0.5);
            CFArrayRef list = NULL;
            if (AXUIElementCopyAttributeValue(ae, kAXWindowsAttribute, (CFTypeRef *)&list) ==
                    kAXErrorSuccess &&
                list) {
                for (CFIndex i = 0; i < CFArrayGetCount(list); i++) {
                    AXUIElementRef w = (AXUIElementRef)CFArrayGetValueAtIndex(list, i);
                    uint32_t wid = 0;
                    if (_AXUIElementGetWindow(w, &wid) != kAXErrorSuccess)
                        continue;
                    Boolean settable = false;
                    AXUIElementIsAttributeSettable(w, kAXSizeAttribute, &settable);
                    ax[@(wid)] =
                        [NSString stringWithFormat:@"%@/%@ size=%s", ax_string(w, kAXRoleAttribute),
                                                   ax_string(w, kAXSubroleAttribute),
                                                   settable ? "settable" : "fixed"];
                }
                CFRelease(list);
            }
            CFRelease(ae);

            uint64_t set = 0, clear = 0;
            CFArrayRef wids = SLSCopyWindowsWithOptionsAndTags(
                cid, owner, (__bridge CFArrayRef)spaces, all ? 0x7 : 0x2, &set, &clear);
            if (!wids)
                continue;
            CFTypeRef q = SLSWindowQueryWindows(cid, wids, 1);
            CFRelease(wids);
            CFTypeRef it = q ? SLSWindowQueryResultCopyWindows(q) : NULL;
            if (q)
                CFRelease(q);
            if (!it)
                continue;
            SLSWindowIteratorGetCount(it);
            while (SLSWindowIteratorAdvance(it)) {
                if (SLSWindowIteratorGetPID(it) != pid)
                    continue;
                uint32_t wid = SLSWindowIteratorGetWindowID(it);
                CFStringRef title = SLSWindowIteratorCopyTitle(it);
                BOOL has_title = title && CFStringGetLength(title) > 0;
                if (title)
                    CFRelease(title);
                CGRect b = SLSWindowIteratorGetBounds(it);
                printf("%s\t%u\t%d\t%u\t%s\t%s\t%.0fx%.0f\t%s\t%s\n",
                       app.bundleIdentifier.UTF8String ?: "?", wid, SLSWindowIteratorGetLevel(it),
                       SLSWindowIteratorGetParentID(it),
                       (SLSWindowIteratorGetAttributes(it) & 2) ? "yes" : "no",
                       has_title ? "yes" : "no", b.size.width, b.size.height,
                       tag_names(SLSWindowIteratorGetTags(it)).UTF8String,
                       [ax[@(wid)] ?: @"none" UTF8String]);
            }
            CFRelease(it);
        }
    }
    return 0;
}
