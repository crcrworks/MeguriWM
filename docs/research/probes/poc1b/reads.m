// PoC 1b: bounds read strategies (read-only helpers, linked into the Rust client).
#import <Cocoa/Cocoa.h>

extern CFTypeRef SLSWindowQueryWindows(int cid, CFArrayRef windows, int count);
extern CFTypeRef SLSWindowQueryResultCopyWindows(CFTypeRef query);
extern bool SLSWindowIteratorAdvance(CFTypeRef iterator);
extern uint32_t SLSWindowIteratorGetWindowID(CFTypeRef iterator);
extern CGRect SLSWindowIteratorGetBounds(CFTypeRef iterator);

// Returns a retained CFArray of CFNumber window IDs; built once and reused every frame.
void *poc_make_ids(const uint32_t *ids, int n) {
    @autoreleasepool {
        NSMutableArray *a = [NSMutableArray arrayWithCapacity:n];
        for (int i = 0; i < n; ++i) [a addObject:@(ids[i])];
        return (void *)CFBridgingRetain([a copy]);
    }
}

// One WindowServer query for all windows. Results are mapped back to the
// caller's order by window ID. Returns the number of windows resolved.
int poc_read_batch(int cid, void *ids_ref, const uint32_t *ids, int n, CGRect *out) {
    CFTypeRef q = SLSWindowQueryWindows(cid, (CFArrayRef)ids_ref, n);
    if (!q) return -1;
    CFTypeRef it = SLSWindowQueryResultCopyWindows(q);
    if (!it) { CFRelease(q); return -2; }
    int found = 0;
    while (SLSWindowIteratorAdvance(it)) {
        uint32_t wid = SLSWindowIteratorGetWindowID(it);
        for (int i = 0; i < n; ++i) {
            if (ids[i] == wid) { out[i] = SLSWindowIteratorGetBounds(it); ++found; break; }
        }
    }
    CFRelease(it);
    CFRelease(q);
    return found;
}
