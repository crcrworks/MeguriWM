// Fixture for the resize-clip probe: one patterned target window over a solid green
// backdrop window, both owned by this process (the payload refuses any other). It
// never activates itself.
//
// Usage: meguri-clip-fixture <out-dir> --display <CGDirectDisplayID>
//            [--origin X,Y] [--size WxH] [--borderless]
//   --origin  target's top-left, in points from the display's top-left (default 400,220)
//   --size    target's size in points (default 640x420)
//
// Target pattern, drawn in device RGB from the window's top-left so that a resize
// keeps every left-anchored pixel where it was:
//   red (255,0,0) left of x = 256, blue (0,0,255) right of it: a fixed split, so that
//   resizing never changes a pixel measured from the left edge
//   white vertical stripes: x % 32 in [8,12); black horizontal stripes: y % 32 in [8,12)
//   yellow (255,255,0) 4 pt frame on all four edges; magenta (255,0,255) 12 pt squares
//   inside each corner. The backdrop is pure green (0,255,0), with no shadow, and
//   extends 320 pt beyond the target on every side.
//
// Writes <out-dir>/windows.json (pid, wids, frames in global top-left points, scale)
// and appends every click to <out-dir>/clicks.csv (`window,wid,x,y,uptime`).
// stdin: `frame X Y W H` (global top-left points, setFrame:display:YES; prints
// `frame-done X Y W H`), `quit`. SIGTERM / SIGINT quit.
#import <Cocoa/Cocoa.h>
#include <stdio.h>
#include <time.h>

#define SPLIT 256

static FILE *clicks;
static NSString *out_dir;

static NSColor *rgb(double r, double g, double b) {
    return [NSColor colorWithDeviceRed:r green:g blue:b alpha:1];
}

static double uptime(void) {
    return (double)clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e9;
}

static CGFloat primary_height(void) {
    return NSScreen.screens.firstObject.frame.size.height;
}

/* Global top-left (CG) rect <-> Cocoa bottom-left frame. */
static NSRect cocoa_frame(CGRect r) {
    return NSMakeRect(r.origin.x, primary_height() - r.origin.y - r.size.height, r.size.width, r.size.height);
}

static CGRect cg_frame(NSRect f) {
    return CGRectMake(f.origin.x, primary_height() - f.origin.y - f.size.height, f.size.width, f.size.height);
}

@interface ClipView : NSView
@property(copy) NSString *name;
@property BOOL pattern;
@end

@implementation ClipView
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)e { (void)e; return YES; }
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    @try {
        NSRect b = self.bounds;
        if (!self.pattern) { [rgb(0, 1, 0) setFill]; NSRectFill(b); return; }
        CGFloat w = b.size.width, h = b.size.height, half = MIN(SPLIT, w);
        [rgb(1, 0, 0) setFill]; NSRectFill(NSMakeRect(0, 0, half, h));
        [rgb(0, 0, 1) setFill]; NSRectFill(NSMakeRect(half, 0, w - half, h));
        [rgb(1, 1, 1) setFill];
        for (CGFloat x = 8; x < w; x += 32) NSRectFill(NSMakeRect(x, 0, 4, h));
        [rgb(0, 0, 0) setFill];
        for (CGFloat y = 8; y < h; y += 32) NSRectFill(NSMakeRect(0, y, w, 4));
        [rgb(1, 1, 0) setFill];
        NSRectFill(NSMakeRect(0, 0, w, 4)); NSRectFill(NSMakeRect(0, h - 4, w, 4));
        NSRectFill(NSMakeRect(0, 0, 4, h)); NSRectFill(NSMakeRect(w - 4, 0, 4, h));
        [rgb(1, 0, 1) setFill];
        NSRectFill(NSMakeRect(4, 4, 12, 12)); NSRectFill(NSMakeRect(w - 16, 4, 12, 12));
        NSRectFill(NSMakeRect(4, h - 16, 12, 12)); NSRectFill(NSMakeRect(w - 16, h - 16, 12, 12));
    } @catch (NSException *e) { NSLog(@"clip fixture draw: %@", e); }
}
- (void)mouseDown:(NSEvent *)e {
    @try {
        NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
        fprintf(clicks, "%s,%ld,%.1f,%.1f,%.6f\n", self.name.UTF8String, (long)self.window.windowNumber, p.x, p.y, uptime());
        fflush(clicks);
    } @catch (NSException *x) { NSLog(@"clip fixture click: %@", x); }
}
@end

static NSWindow *target, *backdrop;
static CGFloat scale = 1;

static void write_manifest(void) {
    CGRect t = cg_frame(target.frame), b = cg_frame(backdrop.frame);
    NSDictionary *m = @{
        @"pid": @(getpid()), @"scale": @(scale),
        @"target": @{@"wid": @(target.windowNumber), @"frame": @[@(t.origin.x), @(t.origin.y), @(t.size.width), @(t.size.height)]},
        @"backdrop": @{@"wid": @(backdrop.windowNumber), @"frame": @[@(b.origin.x), @(b.origin.y), @(b.size.width), @(b.size.height)]},
    };
    NSData *json = [NSJSONSerialization dataWithJSONObject:m options:NSJSONWritingPrettyPrinted error:nil];
    [json writeToFile:[out_dir stringByAppendingPathComponent:@"windows.json"] atomically:YES];
}

static void command(NSString *line) {
    NSArray<NSString *> *f = [line componentsSeparatedByCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
    if ([f.firstObject isEqualToString:@"quit"]) { [NSApp terminate:nil]; return; }
    if ([f.firstObject isEqualToString:@"frame"] && f.count == 5) {
        CGRect r = CGRectMake(f[1].doubleValue, f[2].doubleValue, f[3].doubleValue, f[4].doubleValue);
        [target setFrame:cocoa_frame(r) display:YES];
        CGRect now = cg_frame(target.frame);
        printf("frame-done %.0f %.0f %.0f %.0f @%.6f\n", now.origin.x, now.origin.y, now.size.width, now.size.height, uptime());
        fflush(stdout);
        return;
    }
    if (f.firstObject.length) { printf("unknown %s\n", line.UTF8String); fflush(stdout); }
}

int main(int argc, char **argv) {
    @autoreleasepool {
        @try {
            if (argc < 2) { fprintf(stderr, "usage: meguri-clip-fixture <out-dir> --display ID [--origin X,Y] [--size WxH] [--borderless]\n"); return 2; }
            out_dir = @(argv[1]);
            CGDirectDisplayID display = CGMainDisplayID();
            double ox = 400, oy = 220, w = 640, h = 420;
            BOOL borderless = NO;
            for (int i = 2; i < argc; i++) {
                if (!strcmp(argv[i], "--display") && i + 1 < argc) display = (CGDirectDisplayID)strtoul(argv[++i], NULL, 10);
                else if (!strcmp(argv[i], "--origin") && i + 1 < argc) sscanf(argv[++i], "%lf,%lf", &ox, &oy);
                else if (!strcmp(argv[i], "--size") && i + 1 < argc) sscanf(argv[++i], "%lfx%lf", &w, &h);
                else if (!strcmp(argv[i], "--borderless")) borderless = YES;
                else { fprintf(stderr, "unknown argument %s\n", argv[i]); return 2; }
            }
            clicks = fopen([[out_dir stringByAppendingPathComponent:@"clicks.csv"] fileSystemRepresentation], "a");
            if (!clicks) { perror("clicks.csv"); return 1; }
            [NSApplication sharedApplication];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
            CGRect d = CGDisplayBounds(display);
            if (CGRectIsEmpty(d)) { fprintf(stderr, "display %u is not online\n", display); return 1; }
            for (NSScreen *s in NSScreen.screens)
                if ([s.deviceDescription[@"NSScreenNumber"] unsignedIntValue] == display) scale = s.backingScaleFactor;
            CGRect tr = CGRectMake(d.origin.x + ox, d.origin.y + oy, w, h);
            CGRect br = CGRectInset(tr, -320, -320);

            backdrop = [[NSWindow alloc] initWithContentRect:cocoa_frame(br) styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
            backdrop.hasShadow = NO;
            backdrop.releasedWhenClosed = NO;
            ClipView *bv = [[ClipView alloc] initWithFrame:NSMakeRect(0, 0, br.size.width, br.size.height)];
            bv.name = @"backdrop";
            backdrop.contentView = bv;

            NSWindowStyleMask style = borderless ? NSWindowStyleMaskBorderless | NSWindowStyleMaskResizable
                : NSWindowStyleMaskTitled | NSWindowStyleMaskResizable | NSWindowStyleMaskFullSizeContentView;
            target = [[NSWindow alloc] initWithContentRect:cocoa_frame(tr) styleMask:style backing:NSBackingStoreBuffered defer:NO];
            target.title = @"Meguri clip probe";
            target.titleVisibility = NSWindowTitleHidden;
            target.titlebarAppearsTransparent = YES;
            target.hasShadow = YES;
            target.releasedWhenClosed = NO;
            target.tabbingMode = NSWindowTabbingModeDisallowed;
            target.minSize = NSMakeSize(64, 64);
            [target setFrame:cocoa_frame(tr) display:NO];
            ClipView *tv = [[ClipView alloc] initWithFrame:NSMakeRect(0, 0, w, h)];
            tv.name = @"target";
            tv.pattern = YES;
            tv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
            target.contentView = tv;

            [backdrop orderFrontRegardless];
            [target orderFrontRegardless];
            [NSApp finishLaunching];
            [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.3]];
            write_manifest();
            printf("ready pid=%d target=%ld backdrop=%ld\n", getpid(), (long)target.windowNumber, (long)backdrop.windowNumber);
            fflush(stdout);

            signal(SIGTERM, SIG_IGN);
            signal(SIGINT, SIG_IGN);
            dispatch_source_t sources[2];
            int sigs[2] = {SIGTERM, SIGINT};
            for (int i = 0; i < 2; i++) {
                sources[i] = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, (uintptr_t)sigs[i], 0, dispatch_get_main_queue());
                dispatch_source_set_event_handler(sources[i], ^{ [NSApp terminate:nil]; });
                dispatch_resume(sources[i]);
            }
            NSFileHandle *in = NSFileHandle.fileHandleWithStandardInput;
            __block NSMutableString *pending = [NSMutableString string];
            in.readabilityHandler = ^(NSFileHandle *fh) {
                NSData *data = fh.availableData;
                dispatch_async(dispatch_get_main_queue(), ^{
                    @try {
                        if (!data.length) { [NSApp terminate:nil]; return; }
                        [pending appendString:[[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] ?: @""];
                        NSRange nl;
                        while ((nl = [pending rangeOfString:@"\n"]).location != NSNotFound) {
                            NSString *line = [pending substringToIndex:nl.location];
                            [pending deleteCharactersInRange:NSMakeRange(0, nl.location + 1)];
                            command([line stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet]);
                        }
                    } @catch (NSException *e) { NSLog(@"clip fixture command: %@", e); }
                });
            };
            [NSApp run];
        } @catch (NSException *e) {
            NSLog(@"clip fixture: %@", e);
            return 1;
        }
    }
    return 0;
}
