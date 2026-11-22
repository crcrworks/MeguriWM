// Runner-side helper for the resize-clip probe. Runs in the runner's own process,
// never in Dock, and only reads the screen, sends AX requests to the fixture, and
// posts mouse events at points the runner chooses on the test display.
//
//   tool display ID                         JSON: bounds (points), pixels, scale
//   tool capture ID X Y W H OUT             one shot of a global-point rect: OUT.bgra/.json/.png
//   tool burst ID X Y W H SECONDS OUTDIR    every frame ScreenCaptureKit delivers for the rect,
//                                           OUTDIR/frame-NNN.bgra + index.json. Prints
//                                           "started" on stdout once streaming.
//   tool capture-window WID OUT             SLSHWCaptureWindowList, options (1<<11)|(1<<8)
//   tool hit X Y                            SLSFindWindowAndOwner at a global point (JSON)
//   tool click X Y                          left click there, pointer put back afterwards
//   tool ax-frame PID WID X Y W H [ORDER]   AX frame of the fixture's window. ORDER:
//                                           pos,size (default) | size,pos | size | pos
//   tool ax-trusted                         exit 0 if this process may use AX
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreMedia/CoreMedia.h>
#import <ImageIO/ImageIO.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <dlfcn.h>
#include <mach/mach_time.h>

extern int SLSMainConnectionID(void);
extern int SLSConnectionGetPID(int, pid_t *);
extern AXError _AXUIElementGetWindow(AXUIElementRef, uint32_t *);

typedef int (*FindWindowFn)(int, int, int, int, CGPoint *, CGPoint *, uint32_t *, int *);
typedef CFArrayRef (*CaptureListFn)(int, const uint32_t *, int, uint32_t);
typedef CGImageRef (*DisplayRectFn)(CGDirectDisplayID, CGRect);

static void *sky(const char *name) { return dlsym(RTLD_DEFAULT, name); }

static double now_ms(void) { return (double)clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e6; }

static void print_json(id obj) {
    NSData *d = [NSJSONSerialization dataWithJSONObject:obj options:0 error:nil];
    fwrite(d.bytes, 1, d.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
}

/* Normalize any CGImage to tightly packed BGRA (premultiplied first, little-endian)
   in sRGB, then write raw + JSON + PNG. */
static BOOL write_image(CGImageRef image, NSString *out, NSDictionary *extra) {
    size_t w = CGImageGetWidth(image), h = CGImageGetHeight(image), row = w * 4;
    NSMutableData *pixels = [NSMutableData dataWithLength:row * h];
    CGColorSpaceRef cs = CGImageGetColorSpace(image);
    if (!cs) cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB); else CGColorSpaceRetain(cs);
    CGContextRef ctx = CGBitmapContextCreate(pixels.mutableBytes, w, h, 8, row, cs,
                                             kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(cs);
    if (!ctx) return NO;
    CGContextSetBlendMode(ctx, kCGBlendModeCopy);
    CGContextDrawImage(ctx, CGRectMake(0, 0, w, h), image);
    CGContextRelease(ctx);
    [pixels writeToFile:[out stringByAppendingString:@".bgra"] atomically:NO];
    NSMutableDictionary *meta = [@{@"width": @(w), @"height": @(h), @"bytes_per_row": @(row), @"format": @"BGRA"} mutableCopy];
    [meta addEntriesFromDictionary:extra ?: @{}];
    [[NSJSONSerialization dataWithJSONObject:meta options:NSJSONWritingPrettyPrinted error:nil]
        writeToFile:[out stringByAppendingString:@".json"] atomically:NO];
    NSURL *png = [NSURL fileURLWithPath:[out stringByAppendingString:@".png"]];
    CGImageDestinationRef dest = CGImageDestinationCreateWithURL((__bridge CFURLRef)png, (__bridge CFStringRef)UTTypePNG.identifier, 1, NULL);
    if (dest) { CGImageDestinationAddImage(dest, image, NULL); CGImageDestinationFinalize(dest); CFRelease(dest); }
    return YES;
}

static SCDisplay *find_display(CGDirectDisplayID id) {
    __block SCShareableContent *content = nil;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *c, NSError *e) {
        if (e) fprintf(stderr, "ScreenCaptureKit: %s\n", e.localizedDescription.UTF8String);
        content = c;
        dispatch_semaphore_signal(done);
    }];
    dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    for (SCDisplay *d in content.displays)
        if (d.displayID == id) return d;
    return nil;
}

static CGFloat display_scale(CGDirectDisplayID id) {
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(id);
    if (!mode) return 1;
    CGFloat s = (CGFloat)CGDisplayModeGetPixelWidth(mode) / CGDisplayModeGetWidth(mode);
    CGDisplayModeRelease(mode);
    return s > 0 ? s : 1;
}

static SCStreamConfiguration *config_for(CGDirectDisplayID id, CGRect global) {
    CGRect d = CGDisplayBounds(id);
    CGFloat s = display_scale(id);
    SCStreamConfiguration *c = [SCStreamConfiguration new];
    c.sourceRect = CGRectOffset(global, -d.origin.x, -d.origin.y);
    c.width = (size_t)(global.size.width * s);
    c.height = (size_t)(global.size.height * s);
    c.pixelFormat = kCVPixelFormatType_32BGRA;
    c.showsCursor = NO;
    c.scalesToFit = NO;
    c.colorSpaceName = kCGColorSpaceSRGB;
    return c;
}

static int capture(CGDirectDisplayID id, CGRect global, NSString *out) {
    CGRect d = CGDisplayBounds(id);
    NSDictionary *extra = @{@"rect": @[@(global.origin.x), @(global.origin.y), @(global.size.width), @(global.size.height)],
                            @"scale": @(display_scale(id)), @"uptime_ms": @(now_ms())};
    DisplayRectFn legacy = (DisplayRectFn)dlsym(RTLD_DEFAULT, "CGDisplayCreateImageForRect");
    if (legacy) {
        CGImageRef image = legacy(id, CGRectOffset(global, -d.origin.x, -d.origin.y));
        if (image) {
            NSMutableDictionary *e = [extra mutableCopy];
            e[@"via"] = @"CGDisplayCreateImageForRect";
            BOOL ok = write_image(image, out, e);
            CGImageRelease(image);
            return ok ? 0 : 1;
        }
    }
    SCDisplay *display = find_display(id);
    if (!display) { fprintf(stderr, "display %u not shareable (screen recording permission?)\n", id); return 1; }
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:@[]];
    __block CGImageRef image = NULL;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [SCScreenshotManager captureImageWithFilter:filter configuration:config_for(id, global)
                              completionHandler:^(CGImageRef img, NSError *e) {
        if (e) fprintf(stderr, "screenshot: %s\n", e.localizedDescription.UTF8String);
        if (img) image = CGImageRetain(img);
        dispatch_semaphore_signal(done);
    }];
    dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    if (!image) return 1;
    NSMutableDictionary *e = [extra mutableCopy];
    e[@"via"] = @"SCScreenshotManager";
    BOOL ok = write_image(image, out, e);
    CGImageRelease(image);
    return ok ? 0 : 1;
}

@interface Burst : NSObject <SCStreamOutput>
@property(copy) NSString *dir;
@property NSMutableArray *frames;
@property int count;
@property BOOL announced;
@end

@implementation Burst
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    (void)stream;
    @try {
        if (type != SCStreamOutputTypeScreen || !CMSampleBufferIsValid(sample)) return;
        CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sample, NO);
        if (!attachments || !CFArrayGetCount(attachments)) return;
        NSDictionary *a = (__bridge NSDictionary *)CFArrayGetValueAtIndex(attachments, 0);
        if ([a[SCStreamFrameInfoStatus] integerValue] != SCFrameStatusComplete) return;
        CVPixelBufferRef px = CMSampleBufferGetImageBuffer(sample);
        if (!px) return;
        CVPixelBufferLockBaseAddress(px, kCVPixelBufferLock_ReadOnly);
        size_t w = CVPixelBufferGetWidth(px), h = CVPixelBufferGetHeight(px), row = CVPixelBufferGetBytesPerRow(px);
        NSMutableData *packed = [NSMutableData dataWithLength:w * 4 * h];
        const uint8_t *src = CVPixelBufferGetBaseAddress(px);
        for (size_t y = 0; y < h; y++) memcpy((uint8_t *)packed.mutableBytes + y * w * 4, src + y * row, w * 4);
        CVPixelBufferUnlockBaseAddress(px, kCVPixelBufferLock_ReadOnly);
        NSString *name = [NSString stringWithFormat:@"frame-%03d.bgra", self.count++];
        [packed writeToFile:[self.dir stringByAppendingPathComponent:name] atomically:NO];
        double display_ms = [a[SCStreamFrameInfoDisplayTime] unsignedLongLongValue];
        mach_timebase_info_data_t tb;
        mach_timebase_info(&tb);
        display_ms = display_ms * tb.numer / tb.denom / 1e6;
        [self.frames addObject:@{@"file": name, @"width": @(w), @"height": @(h), @"bytes_per_row": @(w * 4),
                                 @"display_ms": @(display_ms), @"received_ms": @(now_ms())}];
        if (!self.announced) { self.announced = YES; printf("started\n"); fflush(stdout); }
    } @catch (NSException *e) { NSLog(@"burst: %@", e); }
}
@end

static int burst(CGDirectDisplayID id, CGRect global, double seconds, NSString *dir) {
    SCDisplay *display = find_display(id);
    if (!display) { fprintf(stderr, "display %u not shareable (screen recording permission?)\n", id); return 1; }
    [NSFileManager.defaultManager createDirectoryAtPath:dir withIntermediateDirectories:YES attributes:nil error:nil];
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:@[]];
    SCStreamConfiguration *c = config_for(id, global);
    c.minimumFrameInterval = CMTimeMake(1, 240);
    c.queueDepth = 8;
    Burst *sink = [Burst new];
    sink.dir = dir;
    sink.frames = [NSMutableArray array];
    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:c delegate:nil];
    dispatch_queue_t q = dispatch_queue_create("burst", DISPATCH_QUEUE_SERIAL);
    NSError *err = nil;
    if (![stream addStreamOutput:sink type:SCStreamOutputTypeScreen sampleHandlerQueue:q error:&err]) {
        fprintf(stderr, "stream output: %s\n", err.localizedDescription.UTF8String);
        return 1;
    }
    dispatch_semaphore_t started = dispatch_semaphore_create(0);
    __block NSError *start_err = nil;
    [stream startCaptureWithCompletionHandler:^(NSError *e) { start_err = e; dispatch_semaphore_signal(started); }];
    dispatch_semaphore_wait(started, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    if (start_err) { fprintf(stderr, "start: %s\n", start_err.localizedDescription.UTF8String); return 1; }
    double begin = now_ms();
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]];
    dispatch_semaphore_t stopped = dispatch_semaphore_create(0);
    [stream stopCaptureWithCompletionHandler:^(NSError *e) { (void)e; dispatch_semaphore_signal(stopped); }];
    dispatch_semaphore_wait(stopped, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    __block NSArray *frames;
    dispatch_sync(q, ^{ frames = [sink.frames copy]; });
    if (!sink.announced) { printf("started\n"); fflush(stdout); }
    NSDictionary *index = @{@"rect": @[@(global.origin.x), @(global.origin.y), @(global.size.width), @(global.size.height)],
                            @"scale": @(display_scale(id)), @"begin_ms": @(begin), @"frames": frames, @"format": @"BGRA"};
    [[NSJSONSerialization dataWithJSONObject:index options:NSJSONWritingPrettyPrinted error:nil]
        writeToFile:[dir stringByAppendingPathComponent:@"index.json"] atomically:NO];
    return 0;
}

static int capture_window(uint32_t wid, NSString *out) {
    CaptureListFn fn = (CaptureListFn)sky("SLSHWCaptureWindowList");
    if (!fn) { fprintf(stderr, "no SLSHWCaptureWindowList\n"); return 1; }
    double t0 = now_ms();
    CFArrayRef images = fn(SLSMainConnectionID(), &wid, 1, (1u << 11) | (1u << 8));
    double t1 = now_ms();
    if (!images) { fprintf(stderr, "capture returned NULL\n"); return 1; }
    int status = 1;
    if (CFArrayGetCount(images) > 0) {
        CGImageRef image = (CGImageRef)CFArrayGetValueAtIndex(images, 0);
        if (CFGetTypeID(image) == CGImageGetTypeID()) status = write_image(image, out, @{@"wid": @(wid), @"capture_ms": @(t1 - t0)}) ? 0 : 1;
    }
    CFRelease(images);
    return status;
}

static int hit(CGPoint p) {
    FindWindowFn fn = (FindWindowFn)sky("SLSFindWindowAndOwner");
    if (!fn) { fprintf(stderr, "no SLSFindWindowAndOwner\n"); return 1; }
    CGPoint at = p, local = {0};
    uint32_t wid = 0;
    int owner = 0;
    pid_t pid = 0;
    int err = fn(SLSMainConnectionID(), 0, 1, 0, &at, &local, &wid, &owner);
    if (!err && owner) SLSConnectionGetPID(owner, &pid);
    print_json(@{@"error": @(err), @"wid": @(wid), @"pid": @(pid), @"local": @[@(local.x), @(local.y)]});
    return 0;
}

static int click(CGPoint p) {
    CGEventRef initial = CGEventCreate(NULL);
    CGPoint orig = CGEventGetLocation(initial);
    CFRelease(initial);
    CGEventRef d = CGEventCreateMouseEvent(NULL, kCGEventLeftMouseDown, p, kCGMouseButtonLeft);
    CGEventRef u = CGEventCreateMouseEvent(NULL, kCGEventLeftMouseUp, p, kCGMouseButtonLeft);
    CGEventPost(kCGHIDEventTap, d);
    usleep(30000);
    CGEventPost(kCGHIDEventTap, u);
    CFRelease(d);
    CFRelease(u);
    usleep(30000);
    CGWarpMouseCursorPosition(orig);
    return 0;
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
    return found;
}

static AXError ax_set(AXUIElementRef w, CFStringRef attr, AXValueType type, const void *v) {
    AXValueRef value = AXValueCreate(type, v);
    AXError e = AXUIElementSetAttributeValue(w, attr, value);
    CFRelease(value);
    return e;
}

static int ax_frame(pid_t pid, uint32_t wid, CGRect r, NSString *order) {
    if (!AXIsProcessTrusted()) { fprintf(stderr, "this process is not trusted for accessibility\n"); return 3; }
    AXUIElementRef w = ax_window(pid, wid);
    if (!w) { fprintf(stderr, "no AX window %u in pid %d\n", wid, pid); return 1; }
    NSMutableArray *steps = [NSMutableArray array];
    double t0 = now_ms();
    for (NSString *step in [order componentsSeparatedByString:@","]) {
        double s0 = now_ms();
        AXError e = [step isEqualToString:@"pos"] ? ax_set(w, kAXPositionAttribute, kAXValueTypeCGPoint, &r.origin)
                  : [step isEqualToString:@"size"] ? ax_set(w, kAXSizeAttribute, kAXValueTypeCGSize, &r.size)
                  : kAXErrorIllegalArgument;
        [steps addObject:@{@"step": step, @"error": @(e), @"start_ms": @(s0), @"ms": @(now_ms() - s0)}];
    }
    CGPoint p = {0};
    CGSize s = {0};
    AXValueRef v = NULL;
    if (AXUIElementCopyAttributeValue(w, kAXPositionAttribute, (CFTypeRef *)&v) == kAXErrorSuccess && v) { AXValueGetValue(v, kAXValueTypeCGPoint, &p); CFRelease(v); }
    if (AXUIElementCopyAttributeValue(w, kAXSizeAttribute, (CFTypeRef *)&v) == kAXErrorSuccess && v) { AXValueGetValue(v, kAXValueTypeCGSize, &s); CFRelease(v); }
    CFRelease(w);
    print_json(@{@"start_ms": @(t0), @"total_ms": @(now_ms() - t0), @"steps": steps,
                 @"frame": @[@(p.x), @(p.y), @(s.width), @(s.height)]});
    return 0;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        @try {
            NSString *cmd = argc >= 2 ? @(argv[1]) : @"";
            if ([cmd isEqualToString:@"display"] && argc == 3) {
                CGDirectDisplayID id = (CGDirectDisplayID)strtoul(argv[2], NULL, 10);
                CGRect b = CGDisplayBounds(id);
                print_json(@{@"bounds": @[@(b.origin.x), @(b.origin.y), @(b.size.width), @(b.size.height)],
                             @"scale": @(display_scale(id)), @"online": @(!CGRectIsEmpty(b))});
                return CGRectIsEmpty(b) ? 1 : 0;
            }
            if ([cmd isEqualToString:@"capture"] && argc == 8)
                return capture((CGDirectDisplayID)strtoul(argv[2], NULL, 10), CGRectMake(atof(argv[3]), atof(argv[4]), atof(argv[5]), atof(argv[6])), @(argv[7]));
            if ([cmd isEqualToString:@"burst"] && argc == 9)
                return burst((CGDirectDisplayID)strtoul(argv[2], NULL, 10), CGRectMake(atof(argv[3]), atof(argv[4]), atof(argv[5]), atof(argv[6])), atof(argv[7]), @(argv[8]));
            if ([cmd isEqualToString:@"capture-window"] && argc == 4)
                return capture_window((uint32_t)strtoul(argv[2], NULL, 10), @(argv[3]));
            if ([cmd isEqualToString:@"hit"] && argc == 4) return hit(CGPointMake(atof(argv[2]), atof(argv[3])));
            if ([cmd isEqualToString:@"click"] && argc == 4) return click(CGPointMake(atof(argv[2]), atof(argv[3])));
            if ([cmd isEqualToString:@"ax-frame"] && (argc == 8 || argc == 9))
                return ax_frame((pid_t)atoi(argv[2]), (uint32_t)strtoul(argv[3], NULL, 10),
                                CGRectMake(atof(argv[4]), atof(argv[5]), atof(argv[6]), atof(argv[7])),
                                argc == 9 ? @(argv[8]) : @"pos,size");
            if ([cmd isEqualToString:@"ax-trusted"]) return AXIsProcessTrusted() ? 0 : 1;
        } @catch (NSException *e) {
            NSLog(@"tool: %@", e);
            return 1;
        }
    }
    fprintf(stderr, "usage: see the header of tool.m\n");
    return 2;
}
