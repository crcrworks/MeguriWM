// Read-only probe: checks private symbol availability on this macOS build and
// measures the cost of a few read-only window queries. Makes no changes.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#include <dlfcn.h>
#include <mach-o/dyld.h>
#include <mach-o/nlist.h>
#include <mach/mach_time.h>
#include <objc/runtime.h>

extern int SLSMainConnectionID(void);
extern int SLSGetSpaceManagementMode(int cid);
extern CFArrayRef SLSCopyManagedDisplaySpaces(int cid);
extern CFArrayRef SLSCopyWindowsWithOptionsAndTags(int cid, uint32_t owner, CFArrayRef spaces, uint32_t options, uint64_t *set_tags, uint64_t *clear_tags);
extern CFTypeRef SLSWindowQueryWindows(int cid, CFArrayRef windows, int count);
extern CFTypeRef SLSWindowQueryResultCopyWindows(CFTypeRef q);
extern bool SLSWindowIteratorAdvance(CFTypeRef it);
extern uint32_t SLSWindowIteratorGetWindowID(CFTypeRef it);
extern CGError SLSGetWindowBounds(int cid, uint32_t wid, CGRect *frame);

static const char *SKY = "/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/SkyLight";

static void *macho_find_symbol(const char *image, const char *sym) {
    for (uint32_t i = 0; i < _dyld_image_count(); ++i) {
        const char *name = _dyld_get_image_name(i);
        if (!name || strcmp(name, image)) continue;
        intptr_t slide = _dyld_get_image_vmaddr_slide(i);
        const struct mach_header_64 *h = (const void *)_dyld_get_image_header(i);
        const struct segment_command_64 *le = NULL; const struct symtab_command *st = NULL;
        const uint8_t *p = (const uint8_t *)(h + 1);
        for (uint32_t c = 0; c < h->ncmds; ++c) {
            const struct load_command *lc = (const void *)p;
            if (lc->cmd == LC_SEGMENT_64 && !strcmp(((const struct segment_command_64 *)lc)->segname, SEG_LINKEDIT)) le = (const void *)lc;
            if (lc->cmd == LC_SYMTAB) st = (const void *)lc;
            p += lc->cmdsize;
        }
        if (!le || !st) return NULL;
        uintptr_t base = le->vmaddr - le->fileoff + slide;
        const char *strs = (const char *)(base + st->stroff);
        const struct nlist_64 *syms = (const void *)(base + st->symoff);
        for (uint32_t s = 0; s < st->nsyms; ++s)
            if (!strcmp(strs + syms[s].n_un.n_strx, sym)) return (void *)(syms[s].n_value + slide);
        return NULL;
    }
    return NULL;
}

static double ms(uint64_t t) { static mach_timebase_info_data_t tb; if (!tb.denom) mach_timebase_info(&tb); return (double)t * tb.numer / tb.denom / 1e6; }

int main(int argc, char **argv) {
    @autoreleasepool {
        NSOperatingSystemVersion v = [[NSProcessInfo processInfo] operatingSystemVersion];
        printf("macOS %ld.%ld.%ld\n", v.majorVersion, v.minorVersion, v.patchVersion);
        dlopen(SKY, RTLD_LAZY);
        int missing = 0;
        for (int i = 1; i < argc; ++i) {
            if (!dlsym(RTLD_DEFAULT, argv[i])) { printf("MISSING(dlsym) %s\n", argv[i]); ++missing; }
        }
        printf("dlsym checked %d, missing %d\n", argc - 1, missing);
        printf("internal SLSPerformAsynchronousBridgedWindowManagementOperation: %s\n",
               macho_find_symbol(SKY, "__ZL54SLSPerformAsynchronousBridgedWindowManagementOperationP47SLSAsynchronousBridgedWindowManagementOperation") ? "found" : "NOT FOUND");
        printf("internal CGSGetConnectionPortById: %s\n", macho_find_symbol(SKY, "_CGSGetConnectionPortById") ? "found" : "NOT FOUND");
        printf("objc class SLSBridgedMoveWindowsToManagedSpaceOperation: %s\n", objc_getClass("SLSBridgedMoveWindowsToManagedSpaceOperation") ? "found" : "NOT FOUND");

        int cid = SLSMainConnectionID();
        printf("space management mode (1 = displays have separate spaces): %d\n", SLSGetSpaceManagementMode(cid));
        CFArrayRef ds = SLSCopyManagedDisplaySpaces(cid);
        for (CFIndex i = 0; ds && i < CFArrayGetCount(ds); ++i) {
            NSDictionary *d = (__bridge NSDictionary *)CFArrayGetValueAtIndex(ds, i);
            printf("display %ld: %lu spaces\n", (long)i, (unsigned long)[d[@"Spaces"] count]);
        }
        if (ds) CFRelease(ds);

        // Benchmark: public CGWindowList vs SkyLight query (read-only)
        const int N = 200; uint64_t t0; CFIndex n = 0;
        t0 = mach_absolute_time();
        for (int i = 0; i < N; ++i) { CFArrayRef l = CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID); n = CFArrayGetCount(l); CFRelease(l); }
        printf("CGWindowListCopyWindowInfo(onscreen): %ld windows, %.3f ms/call\n", (long)n, ms(mach_absolute_time() - t0) / N);

        CFArrayRef l = CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID);
        NSMutableArray *ids = [NSMutableArray array];
        for (NSDictionary *w in (__bridge NSArray *)l) [ids addObject:w[(id)kCGWindowNumber]];
        CFRelease(l);
        t0 = mach_absolute_time();
        for (int i = 0; i < N; ++i) {
            CFTypeRef q = SLSWindowQueryWindows(cid, (__bridge CFArrayRef)ids, (int)ids.count);
            CFTypeRef it = SLSWindowQueryResultCopyWindows(q); int c = 0;
            while (SLSWindowIteratorAdvance(it)) { SLSWindowIteratorGetWindowID(it); ++c; }
            CFRelease(it); CFRelease(q); n = c;
        }
        printf("SLSWindowQueryWindows(same ids): %ld windows, %.3f ms/call\n", (long)n, ms(mach_absolute_time() - t0) / N);

        t0 = mach_absolute_time();
        for (int i = 0; i < N; ++i) for (NSNumber *w in ids) { CGRect r; SLSGetWindowBounds(cid, w.unsignedIntValue, &r); }
        printf("SLSGetWindowBounds: %.4f ms/window\n", ms(mach_absolute_time() - t0) / N / (ids.count ? ids.count : 1));

        printf("AXIsProcessTrusted (probe itself): %d\n", AXIsProcessTrusted());
    }
    return 0;
}
