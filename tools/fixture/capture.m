// Screen capture helper for tools/fixture/capture_e2e.py: it only reads the screen.
// Taken from the resize-clip probe's tool.m (docs/research/probes/resize-clip/), which
// stored every frame raw; this one stores each frame as a map of colour classes.
//
//   capture info ID
//       JSON: the display's bounds (points), scale and refresh rate.
//   capture stream ID X Y W H OUTDIR PALETTE
//       Streams every frame ScreenCaptureKit delivers for the global-point rect and
//       writes, per frame, one byte per pixel: the class of the nearest PALETTE colour
//       (within its tolerance), else 1 where the pixel is the baseline's (the
//       wallpaper), else 0. OUTDIR/frames.bin holds the zlib-compressed maps one after
//       another; OUTDIR/frames.tsv one line per frame:
//           index display_ms received_ms offset length width height
//       (display_ms on CLOCK_UPTIME_RAW, as the fixture and the driver use).
//       PALETTE: lines `class r g b tolerance` (sRGB, class 1..255).
//       Behind everything in the rect it shows its own backdrop window (BACKDROP_RGB,
//       at the desktop icons' level + 1, mouse events pass through), so that what
//       shows through the windows is told apart from them whatever the wallpaper.
//       stdin, one command per line:
//           baseline     the next frame is the wallpaper (the first one is, too;
//                        prints `baseline <ms>`)
//           snap NAME    the next frame is also saved as OUTDIR/NAME.png
//           quit         stop (also on end of input)
//       Prints `started` once the first frame came.
#import <Cocoa/Cocoa.h>
#import <CoreMedia/CoreMedia.h>
#import <ImageIO/ImageIO.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <mach/mach_time.h>
#include <zlib.h>

static double now_ms(void) { return (double)clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e6; }

static void print_json(id obj) {
    NSData *d = [NSJSONSerialization dataWithJSONObject:obj options:0 error:nil];
    fwrite(d.bytes, 1, d.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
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

static double display_refresh(CGDirectDisplayID id) {
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(id);
    if (!mode) return 0;
    double r = CGDisplayModeGetRefreshRate(mode);
    CGDisplayModeRelease(mode);
    return r;
}

// 6 bits per channel.
#define LUT_BITS 6
#define LUT_SIZE (1 << (3 * LUT_BITS))

@interface Sink : NSObject <SCStreamOutput>
@property(copy) NSString *dir;
@property FILE *bin;
@property FILE *tsv;
@property long long offset;
@property int count;
@property BOOL announced;
@property(atomic) BOOL wantBaseline;
@property(atomic, copy) NSString *snapName;
@end

@implementation Sink {
  @public
    uint8_t *lut;
    uint8_t *baseline;
    size_t baselineSize;
    uint8_t *classes;
    size_t classesSize;
    uint8_t *packed;
    size_t packedSize;
}

static void save_png(const uint8_t *bgra, size_t w, size_t h, size_t row, NSString *path) {
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate((void *)bgra, w, h, 8, row, cs,
                                             kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(cs);
    if (!ctx) return;
    CGImageRef image = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    if (!image) return;
    NSURL *url = [NSURL fileURLWithPath:path];
    CGImageDestinationRef dest = CGImageDestinationCreateWithURL((__bridge CFURLRef)url, (__bridge CFStringRef)UTTypePNG.identifier, 1, NULL);
    if (dest) { CGImageDestinationAddImage(dest, image, NULL); CGImageDestinationFinalize(dest); CFRelease(dest); }
    CGImageRelease(image);
}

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
        double received = now_ms();
        CVPixelBufferLockBaseAddress(px, kCVPixelBufferLock_ReadOnly);
        size_t w = CVPixelBufferGetWidth(px), h = CVPixelBufferGetHeight(px), row = CVPixelBufferGetBytesPerRow(px);
        const uint8_t *src = CVPixelBufferGetBaseAddress(px);
        size_t n = w * h;
        if (self.wantBaseline) {
            free(baseline);
            baseline = malloc(n * 4);
            baselineSize = n;
            for (size_t y = 0; y < h; y++) memcpy(baseline + y * w * 4, src + y * row, w * 4);
            self.wantBaseline = NO;
            printf("baseline %.3f\n", received);
            fflush(stdout);
        }
        NSString *snap = self.snapName;
        if (snap) {
            self.snapName = nil;
            save_png(src, w, h, row, [self.dir stringByAppendingPathComponent:[snap stringByAppendingString:@".png"]]);
        }
        if (classesSize < n) { free(classes); classes = malloc(n); classesSize = n; }
        BOOL base = baseline && baselineSize == n;
        for (size_t y = 0; y < h; y++) {
            const uint8_t *p = src + y * row;
            const uint8_t *b = base ? baseline + y * w * 4 : NULL;
            uint8_t *c = classes + y * w;
            for (size_t x = 0; x < w; x++, p += 4) {
                uint8_t k = lut[((p[2] >> (8 - LUT_BITS)) << (2 * LUT_BITS)) | ((p[1] >> (8 - LUT_BITS)) << LUT_BITS) | (p[0] >> (8 - LUT_BITS))];
                if (!k && b) {
                    const uint8_t *q = b + x * 4;
                    if (abs(p[0] - q[0]) <= 10 && abs(p[1] - q[1]) <= 10 && abs(p[2] - q[2]) <= 10) k = 1;
                }
                c[x] = k;
            }
        }
        CVPixelBufferUnlockBaseAddress(px, kCVPixelBufferLock_ReadOnly);
        uLongf len = compressBound(n);
        if (packedSize < len) { free(packed); packed = malloc(len); packedSize = len; }
        if (compress2(packed, &len, classes, n, 1) != Z_OK) return;
        fwrite(packed, 1, len, self.bin);
        fflush(self.bin);
        double display_ms = [a[SCStreamFrameInfoDisplayTime] unsignedLongLongValue];
        mach_timebase_info_data_t tb;
        mach_timebase_info(&tb);
        display_ms = display_ms * tb.numer / tb.denom / 1e6;
        fprintf(self.tsv, "%d\t%.3f\t%.3f\t%lld\t%lu\t%zu\t%zu\n", self.count++, display_ms, received,
                self.offset, (unsigned long)len, w, h);
        fflush(self.tsv);
        self.offset += len;
        if (!self.announced) { self.announced = YES; printf("started\n"); fflush(stdout); }
    } @catch (NSException *e) { NSLog(@"capture: %@", e); }
}
@end

static uint8_t *build_lut(NSString *path) {
    NSString *text = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:nil];
    if (!text) return NULL;
    int classes[256], rgb[256][3], tol[256], count = 0;
    for (NSString *line in [text componentsSeparatedByString:@"\n"]) {
        int k, r, g, b, t;
        if (count < 256 && sscanf(line.UTF8String, "%d %d %d %d %d", &k, &r, &g, &b, &t) == 5 && k >= 1 && k <= 255) {
            classes[count] = k; rgb[count][0] = r; rgb[count][1] = g; rgb[count][2] = b; tol[count] = t;
            count++;
        }
    }
    uint8_t *lut = calloc(LUT_SIZE, 1);
    int half = 1 << (7 - LUT_BITS);
    for (int i = 0; i < LUT_SIZE; i++) {
        int r = ((i >> (2 * LUT_BITS)) & 63) << (8 - LUT_BITS), g = ((i >> LUT_BITS) & 63) << (8 - LUT_BITS), b = (i & 63) << (8 - LUT_BITS);
        r += half; g += half; b += half;
        int best = -1, bestd = 1 << 30;
        for (int j = 0; j < count; j++) {
            int dr = r - rgb[j][0], dg = g - rgb[j][1], db = b - rgb[j][2];
            int d = dr * dr + dg * dg + db * db;
            if (d <= tol[j] * tol[j] && d < bestd) { best = j; bestd = d; }
        }
        lut[i] = best < 0 ? 0 : (uint8_t)classes[best];
    }
    return lut;
}

static const double BACKDROP_RGB[3] = {0, 1, 0};

static NSWindow *backdrop_over(CGRect global) {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    CGFloat top = NSScreen.screens.firstObject.frame.size.height;
    NSRect frame = NSMakeRect(global.origin.x, top - global.origin.y - global.size.height,
                              global.size.width, global.size.height);
    NSWindow *w = [[NSWindow alloc] initWithContentRect:frame styleMask:NSWindowStyleMaskBorderless
                                                backing:NSBackingStoreBuffered defer:NO];
    w.backgroundColor = [NSColor colorWithSRGBRed:BACKDROP_RGB[0] green:BACKDROP_RGB[1] blue:BACKDROP_RGB[2] alpha:1];
    w.opaque = YES;
    w.hasShadow = NO;
    w.ignoresMouseEvents = YES;
    w.releasedWhenClosed = NO;
    w.level = CGWindowLevelForKey(kCGDesktopIconWindowLevelKey) + 1;
    w.collectionBehavior = NSWindowCollectionBehaviorStationary | NSWindowCollectionBehaviorIgnoresCycle;
    [w setFrame:frame display:YES];
    [w orderFrontRegardless];
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.3]];
    return w;
}

static int stream_rect(CGDirectDisplayID id, CGRect global, NSString *dir, NSString *palette) {
    NSWindow *backdrop = backdrop_over(global);
    SCDisplay *display = find_display(id);
    if (!display) { fprintf(stderr, "display %u not shareable (screen recording permission?)\n", id); return 1; }
    [NSFileManager.defaultManager createDirectoryAtPath:dir withIntermediateDirectories:YES attributes:nil error:nil];
    Sink *sink = [Sink new];
    sink->lut = build_lut(palette);
    if (!sink->lut) { fprintf(stderr, "cannot read palette %s\n", palette.UTF8String); return 1; }
    sink.dir = dir;
    // The first frame is the screen before the run: the wallpaper.
    sink.wantBaseline = YES;
    sink.bin = fopen([dir stringByAppendingPathComponent:@"frames.bin"].fileSystemRepresentation, "wb");
    sink.tsv = fopen([dir stringByAppendingPathComponent:@"frames.tsv"].fileSystemRepresentation, "w");
    if (!sink.bin || !sink.tsv) { perror("open output"); return 1; }

    CGRect d = CGDisplayBounds(id);
    CGFloat s = display_scale(id);
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:@[]];
    SCStreamConfiguration *c = [SCStreamConfiguration new];
    c.sourceRect = CGRectOffset(global, -d.origin.x, -d.origin.y);
    c.width = (size_t)(global.size.width * s);
    c.height = (size_t)(global.size.height * s);
    c.pixelFormat = kCVPixelFormatType_32BGRA;
    c.showsCursor = NO;
    c.scalesToFit = NO;
    c.colorSpaceName = kCGColorSpaceSRGB;
    c.minimumFrameInterval = CMTimeMake(1, 240);
    c.queueDepth = 8;
    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:c delegate:nil];
    dispatch_queue_t q = dispatch_queue_create("capture", DISPATCH_QUEUE_SERIAL);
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

    __block BOOL done = NO;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        char line[512];
        while (fgets(line, sizeof line, stdin)) {
            line[strcspn(line, "\n")] = 0;
            if (!strcmp(line, "quit")) break;
            if (!strcmp(line, "baseline")) sink.wantBaseline = YES;
            else if (!strncmp(line, "snap ", 5)) sink.snapName = @(line + 5);
        }
        done = YES;
    });
    while (!done) [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
    dispatch_semaphore_t stopped = dispatch_semaphore_create(0);
    [stream stopCaptureWithCompletionHandler:^(NSError *e) { (void)e; dispatch_semaphore_signal(stopped); }];
    dispatch_semaphore_wait(stopped, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    dispatch_sync(q, ^{ fclose(sink.bin); fclose(sink.tsv); });
    [backdrop orderOut:nil];
    if (!sink.announced) { printf("started\n"); fflush(stdout); }
    return 0;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        @try {
            NSString *cmd = argc >= 2 ? @(argv[1]) : @"";
            if ([cmd isEqualToString:@"info"] && argc == 3) {
                CGDirectDisplayID id = (CGDirectDisplayID)strtoul(argv[2], NULL, 10);
                CGRect b = CGDisplayBounds(id);
                print_json(@{@"bounds": @[@(b.origin.x), @(b.origin.y), @(b.size.width), @(b.size.height)],
                             @"scale": @(display_scale(id)), @"refresh_hz": @(display_refresh(id)),
                             @"online": @(!CGRectIsEmpty(b))});
                return CGRectIsEmpty(b) ? 1 : 0;
            }
            if ([cmd isEqualToString:@"stream"] && argc == 9)
                return stream_rect((CGDirectDisplayID)strtoul(argv[2], NULL, 10),
                                   CGRectMake(atof(argv[3]), atof(argv[4]), atof(argv[5]), atof(argv[6])),
                                   @(argv[7]), @(argv[8]));
        } @catch (NSException *e) {
            NSLog(@"capture: %@", e);
            return 1;
        }
    }
    fprintf(stderr, "usage: see the header of capture.m\n");
    return 2;
}
