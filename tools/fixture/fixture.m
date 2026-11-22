// MeguriWM E2E fixture: a regular app that changes only its own windows on a fixed
// script, so observation can be checked without touching anyone else's windows.
// It never activates itself or takes focus.
//
// Usage: MeguriFixture.app/Contents/MacOS/MeguriFixture
//            [--scenario basic|kinds|tile|probe|commands] [--step-ms N] [--hold]
//            [--paint stripes|kitty|chromium] [--paint-delay-ms N]
//   --scenario  basic (default) or kinds (window kinds and visibility changes) are
//               checked by tools/fixture/e2e.py against `meguriwm debug watch`; kinds
//               also drives the SkyLight observation probe. tile opens and closes
//               windows for `meguriwm run` to lay out; probe opens one window for
//               the move-and-resize probe. commands runs no script and stays: it
//               takes one command per line on stdin, `open <name>` (a resizable
//               window), `destroy <name>` (as the tile script destroys one) and
//               `quit` (the app quits as Command-Q has it, its windows still open).
//               tile takes the same commands on stdin while its script runs and
//               after, and also `open-fixed <name> <x> <y> <w> <h>` (a fixed-size
//               window, which meguriwm floats, at that frame, top-left origin like
//               `frame` lines) and `open-at <name> <x> <y> <w> <h>` (a resizable one
//               there, on any display)
//   --hold      stay running after the script (for SIGSTOP / termination tests)
//   --paint     draw a pattern measured from each window's top-left (tools/fixture/
//               capture_e2e.py counts it on screen) in its resizable windows, which
//               then take the whole frame (full-size content, transparent title bar):
//               per window (A, B, C, D) two colours split at x = 256, white vertical
//               stripes at x % 32 in [8,12), black horizontal ones at y % 32 in
//               [8,12), a yellow 4 pt edge and magenta 12 pt corner squares. Without
//               it windows keep AppKit's own drawing. After a size change, for
//               --paint-delay-ms (default 100, as kitty's resize_debounce_time):
//                 stripes   draws the new size at once (the delay is ignored)
//                 kitty     fills the window with its blank colour only
//                 chromium  keeps the pattern of the size drawn last at the top-left,
//                           the rest in its empty colour
//               and then the pattern at the new size. Each draw prints
//               `paint <name> new|blank|old WxH`.
//
// Signals: SIGUSR1 prints every window's frame as AppKit knows it
// (`frame <name> wid=<n> x,y wxh`, top-left origin like WindowServer); SIGUSR2 blocks
// the main thread for 200 ms, like a busy app.
//
// Every line is `fixture +<since start>s @<uptime>s <step>`. The uptime clock
// (CLOCK_UPTIME_RAW) is the one `meguriwm debug watch` prints, so the two can be
// matched step by step.

#import <Cocoa/Cocoa.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static NSDate *started;
static NSMutableDictionary<NSString *, NSWindow *> *windows;
static NSScreen *test_screen;

typedef NS_ENUM(int, Paint) { PaintNone, PaintStripes, PaintKitty, PaintChromium };
static Paint paint_mode = PaintNone;
static double paint_delay = 0.1;
// Set while a multi-frame step runs; the script waits for it.
static BOOL busy;

static void say(NSString *format, ...) NS_FORMAT_FUNCTION(1, 2);
static void say(NSString *format, ...) {
    va_list args;
    va_start(args, format);
    NSString *line = [[NSString alloc] initWithFormat:format arguments:args];
    va_end(args);
    printf("fixture %+.3fs @%.6fs %s\n", -started.timeIntervalSinceNow,
           clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e9, line.UTF8String);
    fflush(stdout);
}

static const NSWindowStyleMask STANDARD = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                          NSWindowStyleMaskResizable |
                                          NSWindowStyleMaskMiniaturizable;

// The --paint colours, in sRGB (capture_e2e.py has the same table): per window the
// left and right fill, the blank fill (kitty) and the empty fill (chromium).
static const unsigned char PAINT_FILLS[4][4][3] = {
    {{220, 40, 40}, {140, 20, 60}, {60, 20, 20}, {255, 200, 200}},
    {{40, 90, 230}, {20, 40, 140}, {20, 20, 70}, {200, 215, 255}},
    {{40, 180, 70}, {20, 100, 40}, {20, 60, 25}, {200, 255, 210}},
    {{230, 130, 20}, {150, 80, 10}, {70, 45, 10}, {255, 230, 190}},
};
#define PAINT_SPLIT 256

static NSColor *srgb(const unsigned char c[3]) {
    return [NSColor colorWithSRGBRed:c[0] / 255.0 green:c[1] / 255.0 blue:c[2] / 255.0 alpha:1];
}

static double uptime_s(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e9; }

@interface PatternView : NSView
@property(copy) NSString *name;
@property int index;
// The size the pattern was drawn for last, and when the size last changed.
@property NSSize drawn;
@property double changed;
@end

@implementation PatternView
- (BOOL)isFlipped {
    return YES;
}

- (void)setFrameSize:(NSSize)size {
    BOOL changed = !NSEqualSizes(size, self.frame.size);
    [super setFrameSize:size];
    if (!changed) {
        return;
    }
    self.changed = uptime_s();
    if (paint_mode == PaintKitty || paint_mode == PaintChromium) {
        // Once the delay is over; a later change pushes the redraw back (drawRect
        // looks at the time), as kitty's debounce does.
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)((paint_delay + 0.001) * NSEC_PER_SEC)),
                       dispatch_get_main_queue(), ^{
                           [self setNeedsDisplay:YES];
                       });
    }
    [self setNeedsDisplay:YES];
}

- (void)pattern:(NSSize)size {
    const unsigned char(*fill)[3] = PAINT_FILLS[self.index % 4];
    CGFloat w = size.width, h = size.height, half = MIN(PAINT_SPLIT, w);
    [srgb(fill[0]) setFill];
    NSRectFill(NSMakeRect(0, 0, half, h));
    [srgb(fill[1]) setFill];
    NSRectFill(NSMakeRect(half, 0, w - half, h));
    [[NSColor colorWithSRGBRed:1 green:1 blue:1 alpha:1] setFill];
    for (CGFloat x = 8; x < w; x += 32) {
        NSRectFill(NSMakeRect(x, 0, 4, h));
    }
    [[NSColor colorWithSRGBRed:0 green:0 blue:0 alpha:1] setFill];
    for (CGFloat y = 8; y < h; y += 32) {
        NSRectFill(NSMakeRect(0, y, w, 4));
    }
    [[NSColor colorWithSRGBRed:1 green:235 / 255.0 blue:0 alpha:1] setFill];
    NSRectFill(NSMakeRect(0, 0, w, 4));
    NSRectFill(NSMakeRect(0, h - 4, w, 4));
    NSRectFill(NSMakeRect(0, 0, 4, h));
    NSRectFill(NSMakeRect(w - 4, 0, 4, h));
    [[NSColor colorWithSRGBRed:1 green:0 blue:1 alpha:1] setFill];
    NSRectFill(NSMakeRect(4, 4, 12, 12));
    NSRectFill(NSMakeRect(w - 16, 4, 12, 12));
    NSRectFill(NSMakeRect(4, h - 16, 12, 12));
    NSRectFill(NSMakeRect(w - 16, h - 16, 12, 12));
}

- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    NSSize size = self.bounds.size;
    BOOL waiting = uptime_s() - self.changed < paint_delay;
    const unsigned char(*fill)[3] = PAINT_FILLS[self.index % 4];
    if (waiting && paint_mode == PaintKitty) {
        [srgb(fill[2]) setFill];
        NSRectFill(self.bounds);
        say(@"paint %@ blank %gx%g", self.name, size.width, size.height);
        return;
    }
    if (waiting && paint_mode == PaintChromium) {
        [srgb(fill[3]) setFill];
        NSRectFill(self.bounds);
        [NSGraphicsContext saveGraphicsState];
        NSRectClip(NSMakeRect(0, 0, self.drawn.width, self.drawn.height));
        [self pattern:self.drawn];
        [NSGraphicsContext restoreGraphicsState];
        say(@"paint %@ old %gx%g", self.name, self.drawn.width, self.drawn.height);
        return;
    }
    [self pattern:size];
    self.drawn = size;
    say(@"paint %@ new %gx%g", self.name, size.width, size.height);
}
@end

// Gives a resizable window of `name` the --paint pattern over its whole frame.
static void decorate(NSString *name, NSWindow *w) {
    if (paint_mode == PaintNone || ![w isMemberOfClass:NSWindow.class] ||
        !(w.styleMask & NSWindowStyleMaskResizable)) {
        return;
    }
    w.styleMask |= NSWindowStyleMaskFullSizeContentView;
    w.titlebarAppearsTransparent = YES;
    w.titleVisibility = NSWindowTitleHidden;
    NSSize size = w.frame.size;
    PatternView *v = [[PatternView alloc] initWithFrame:NSMakeRect(0, 0, size.width, size.height)];
    v.name = name;
    unichar letter = name.length ? [name characterAtIndex:0] : 'A';
    v.index = letter >= 'A' && letter <= 'Z' ? (letter - 'A') : 0;
    v.drawn = size;
    v.wantsLayer = YES;
    // Until it draws again, the layer keeps its picture at the top-left, unscaled.
    v.layerContentsRedrawPolicy = NSViewLayerContentsRedrawOnSetNeedsDisplay;
    v.layerContentsPlacement = NSViewLayerContentsPlacementTopLeft;
    v.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    w.contentView = v;
}

static NSWindow *record(NSString *name, NSWindow *w) {
    w.title = [NSString stringWithFormat:@"Meguri Fixture %@", name];
    w.releasedWhenClosed = NO;
    if (w.tabbingMode == NSWindowTabbingModeAutomatic) {
        w.tabbingMode = NSWindowTabbingModeDisallowed;
    }
    windows[name] = w;
    // The frame as created, top-left origin like `frame` lines.
    NSRect f = w.frame;
    CGFloat top = NSScreen.screens.firstObject.frame.size.height;
    say(@"create %@ wid=%ld %g,%g %gx%g", name, (long)w.windowNumber, f.origin.x, top - NSMaxY(f),
        f.size.width, f.size.height);
    return w;
}

// Shows `w` without activating the app and records it under `name`.
static NSWindow *show(NSString *name, NSWindow *w) {
    decorate(name, w);
    record(name, w);
    [w orderFrontRegardless];
    return w;
}

static NSWindow *new_window(Class type, NSRect content, NSWindowStyleMask style) {
    if (test_screen) {
        // AppKit's screen-specific initializer takes coordinates local to that screen.
        content = NSOffsetRect(content, -NSMinX(test_screen.frame), -NSMinY(test_screen.frame));
        return [[type alloc] initWithContentRect:content
                                       styleMask:style
                                         backing:NSBackingStoreBuffered
                                           defer:NO
                                          screen:test_screen];
    }
    return [[type alloc] initWithContentRect:content
                                   styleMask:style
                                     backing:NSBackingStoreBuffered
                                       defer:NO];
}

static NSWindow *make_styled(NSString *name, NSRect frame, NSWindowStyleMask style) {
    return show(name, new_window(NSWindow.class, frame, style));
}

static NSWindow *make_window(NSString *name, NSRect frame) {
    return make_styled(name, frame, STANDARD);
}

static NSPanel *make_panel(NSString *name, NSRect frame, NSWindowStyleMask style, BOOL floating) {
    NSPanel *p = (NSPanel *)new_window(NSPanel.class, frame, style);
    p.floatingPanel = floating;
    p.hidesOnDeactivate = NO;
    p.becomesKeyOnlyIfNeeded = YES;
    show(name, p);
    return p;
}

// Closes `name`. The window stays alive in WindowServer, ordered out: AppKit keeps a
// closed window while its close animation holds it.
static void close_window(NSString *name) {
    [windows[name] close];
    [windows removeObjectForKey:name];
    say(@"close %@", name);
}

// Closes `name` and has AppKit free it, which destroys the WindowServer window (804).
// That takes both: no close animation, and an event through AppKit's loop afterwards
// (macOS 26.2; either alone leaves the window alive).
static void destroy_window(NSString *name) {
    windows[name].animationBehavior = NSWindowAnimationBehaviorNone;
    [windows[name] close];
    [windows removeObjectForKey:name];
    [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                        location:NSZeroPoint
                                   modifierFlags:0
                                       timestamp:0
                                    windowNumber:0
                                         context:nil
                                         subtype:0
                                           data1:0
                                           data2:0]
             atStart:NO];
    say(@"destroy %@", name);
}

static NSArray<void (^)(void)> *basic_script(CGFloat x, CGFloat y) {
    return @[
        ^{
            make_window(@"A", NSMakeRect(x, y, 300, 200));
            make_window(@"B", NSMakeRect(x + 340, y, 300, 200));
        },
        ^{
            NSWindow *a = windows[@"A"];
            [a setFrameOrigin:NSMakePoint(a.frame.origin.x - 40, a.frame.origin.y + 40)];
            say(@"move A");
        },
        ^{
            NSWindow *a = windows[@"A"];
            NSRect f = a.frame;
            [a setFrame:NSMakeRect(f.origin.x, f.origin.y, 360, 240) display:YES];
            say(@"resize A");
        },
        ^{
            windows[@"A"].title = @"Meguri Fixture A (renamed)";
            say(@"retitle A");
        },
        ^{
            [windows[@"B"] miniaturize:nil];
            say(@"minimize B");
        },
        ^{
            [windows[@"B"] deminiaturize:nil];
            say(@"restore B");
        },
        ^{
            make_window(@"C", NSMakeRect(x + 170, y + 120, 260, 160));
        },
        ^{
            // Move once per display frame on the test screen, up to 144 Hz.
            NSInteger refresh = test_screen ? test_screen.maximumFramesPerSecond : 144;
            double rate = refresh > 0 ? MIN(refresh, 144) : 60;
            NSWindow *c = windows[@"C"];
            __block int n = 0;
            busy = YES;
            say(@"burst C start");
            [NSTimer scheduledTimerWithTimeInterval:1.0 / rate
                                            repeats:YES
                                              block:^(NSTimer *t) {
                                                  NSPoint o = c.frame.origin;
                                                  [c setFrameOrigin:NSMakePoint(o.x - 2, o.y)];
                                                  if (++n == 60) {
                                                      [t invalidate];
                                                      busy = NO;
                                                      say(@"burst C end");
                                                  }
                                              }];
        },
        ^{
            destroy_window(@"C");
        },
    ];
}

// Window kinds and visibility changes, one per step, for the SkyLight probe
// (docs/research/probes/m15). Nothing here changes Spaces or goes fullscreen.
static NSArray<void (^)(void)> *kinds_script(CGFloat x, CGFloat y) {
    return @[
        ^{
            make_window(@"A", NSMakeRect(x, y, 300, 200));
            NSWindowStyleMask fixed = STANDARD & ~NSWindowStyleMaskResizable;
            make_styled(@"F", NSMakeRect(x + 340, y, 240, 160), fixed);
        },
        ^{
            NSWindowStyleMask utility = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                        NSWindowStyleMaskUtilityWindow |
                                        NSWindowStyleMaskNonactivatingPanel;
            make_panel(@"P", NSMakeRect(x + 340, y + 200, 200, 120), utility, YES);
        },
        ^{
            NSWindowStyleMask plain =
                NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable;
            make_panel(@"Q", NSMakeRect(x + 560, y + 200, 200, 120), plain, NO);
        },
        ^{
            NSWindow *a = windows[@"A"];
            NSRect f = a.frame;
            NSWindow *k = [[NSWindow alloc]
                initWithContentRect:NSMakeRect(NSMaxX(f) - 130, NSMinY(f) + 10, 120, 60)
                          styleMask:NSWindowStyleMaskBorderless
                            backing:NSBackingStoreBuffered
                              defer:NO];
            k.backgroundColor = NSColor.systemTealColor;
            // Shown by attaching it, so it is never a top-level window on screen.
            record(@"K", k);
            [a addChildWindow:k ordered:NSWindowAbove];
            say(@"attach K to A");
        },
        ^{
            NSWindow *s = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 220, 90)
                                                      styleMask:NSWindowStyleMaskTitled
                                                        backing:NSBackingStoreBuffered
                                                          defer:NO];
            s.releasedWhenClosed = NO;
            windows[@"S"] = s;
            // Said first: beginSheet returns only after the opening animation.
            say(@"sheet S wid=%ld on A", (long)s.windowNumber);
            [windows[@"A"] beginSheet:s completionHandler:nil];
        },
        ^{
            [windows[@"A"] endSheet:windows[@"S"]];
            [windows removeObjectForKey:@"S"];
            say(@"end sheet S");
        },
        ^{
            windows[@"A"].level = NSFloatingWindowLevel;
            say(@"level A floating");
        },
        ^{
            windows[@"A"].level = NSNormalWindowLevel;
            say(@"level A normal");
        },
        ^{
            windows[@"A"].alphaValue = 0;
            say(@"alpha A 0");
        },
        ^{
            windows[@"A"].alphaValue = 1;
            say(@"alpha A 1");
        },
        ^{
            [windows[@"Q"] orderOut:nil];
            say(@"order out Q");
        },
        ^{
            [windows[@"Q"] orderFrontRegardless];
            say(@"order in Q");
        },
        ^{
            [windows[@"F"] miniaturize:nil];
            say(@"minimize F");
        },
        ^{
            [windows[@"F"] deminiaturize:nil];
            say(@"restore F");
        },
        ^{
            [NSApp hide:nil];
            say(@"hide app");
        },
        ^{
            [NSApp unhideWithoutActivation];
            say(@"unhide app");
        },
        ^{
            windows[@"A"].title = @"Meguri Fixture A (renamed)";
            say(@"retitle A");
        },
        ^{
            // Native tabs: T joins A's tab group in the background. Selecting T orders A
            // out, and selecting A again orders T out.
            NSWindow *a = windows[@"A"];
            a.tabbingMode = NSWindowTabbingModePreferred;
            NSWindow *t = new_window(NSWindow.class, NSMakeRect(x, y, 300, 200), STANDARD);
            t.tabbingMode = NSWindowTabbingModePreferred;
            t.title = @"Meguri Fixture T";
            t.releasedWhenClosed = NO;
            windows[@"T"] = t;
            [a addTabbedWindow:t ordered:NSWindowAbove];
            say(@"tab T wid=%ld into A", (long)t.windowNumber);
        },
        ^{
            windows[@"A"].tabGroup.selectedWindow = windows[@"T"];
            say(@"select tab T");
        },
        ^{
            windows[@"A"].tabGroup.selectedWindow = windows[@"A"];
            say(@"select tab A");
        },
        ^{
            close_window(@"T");
        },
        ^{
            close_window(@"K");
        },
        ^{
            close_window(@"P");
        },
        ^{
            close_window(@"Q");
        },
    ];
}

static NSArray<void (^)(void)> *tile_script(CGFloat x, CGFloat y) {
    return @[
        ^{
            make_window(@"A", NSMakeRect(x, y, 300, 200));
        },
        ^{
            make_window(@"B", NSMakeRect(x + 60, y + 40, 300, 200));
        },
        ^{
            make_window(@"C", NSMakeRect(x + 120, y + 80, 300, 200));
        },
        ^{
            NSWindowStyleMask fixed = STANDARD & ~NSWindowStyleMaskResizable;
            make_styled(@"F", NSMakeRect(x + 180, y + 120, 200, 120), fixed);
        },
        ^{
            [windows[@"B"] miniaturize:nil];
            say(@"minimize B");
        },
        ^{
            [windows[@"B"] deminiaturize:nil];
            say(@"restore B");
        },
        ^{
            destroy_window(@"C");
        },
    ];
}

static NSArray<void (^)(void)> *probe_script(CGFloat x, CGFloat y) {
    return @[
        ^{
            make_window(@"A", NSMakeRect(x, y, 300, 200));
        },
    ];
}

static void run_command(NSString *line, CGFloat x, CGFloat y) {
    NSArray<NSString *> *words = [line componentsSeparatedByString:@" "];
    NSString *name = words.count == 2 ? words[1] : nil;
    if ([words[0] isEqualToString:@"open"] && name && !windows[name]) {
        CGFloat shift = 20 * (CGFloat)windows.count;
        make_window(name, NSMakeRect(x + shift, y + shift, 300, 200));
    } else if (([words[0] isEqualToString:@"open-fixed"] || [words[0] isEqualToString:@"open-at"]) &&
               words.count == 6 && !windows[words[1]]) {
        BOOL fixed = [words[0] isEqualToString:@"open-fixed"];
        CGFloat top = NSScreen.screens.firstObject.frame.size.height;
        CGFloat fx = words[2].doubleValue, fy = words[3].doubleValue;
        CGFloat fw = words[4].doubleValue, fh = words[5].doubleValue;
        NSWindow *w = [[NSWindow alloc] initWithContentRect:NSMakeRect(fx, top - fy - fh, fw, fh)
                                                  styleMask:fixed ? STANDARD & ~NSWindowStyleMaskResizable
                                                                  : STANDARD
                                                    backing:NSBackingStoreBuffered
                                                      defer:NO];
        [w setFrame:NSMakeRect(fx, top - fy - fh, fw, fh) display:NO];
        show(words[1], w);
    } else if ([words[0] isEqualToString:@"destroy"] && name && windows[name]) {
        destroy_window(name);
    } else if ([line isEqualToString:@"quit"]) {
        say(@"quit");
        [NSApp terminate:nil];
    } else {
        say(@"unknown command %@", line);
    }
}

static dispatch_source_t on_lines(void (^handler)(NSString *line)) {
    NSMutableData *pending = [NSMutableData data];
    dispatch_source_t source = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ, STDIN_FILENO, 0,
                                                      dispatch_get_main_queue());
    dispatch_source_set_event_handler(source, ^{
        char buffer[4096];
        ssize_t n = read(STDIN_FILENO, buffer, sizeof buffer);
        if (n <= 0) {
            dispatch_source_cancel(source);
            return;
        }
        [pending appendBytes:buffer length:(NSUInteger)n];
        for (;;) {
            const char *bytes = pending.bytes;
            const char *end = memchr(bytes, '\n', pending.length);
            if (!end) {
                break;
            }
            NSUInteger length = (NSUInteger)(end - bytes);
            NSString *line = [[NSString alloc] initWithBytes:bytes
                                                      length:length
                                                    encoding:NSUTF8StringEncoding];
            [pending replaceBytesInRange:NSMakeRange(0, length + 1) withBytes:NULL length:0];
            if (line.length) {
                handler(line);
            }
        }
    });
    dispatch_resume(source);
    return source;
}

static void print_frames(void) {
    CGFloat top = NSScreen.screens.firstObject.frame.size.height;
    for (NSString *name in [windows.allKeys sortedArrayUsingSelector:@selector(compare:)]) {
        NSRect f = windows[name].frame;
        say(@"frame %@ wid=%ld %g,%g %gx%g", name, (long)windows[name].windowNumber, f.origin.x,
            top - NSMaxY(f), f.size.width, f.size.height);
    }
}

static dispatch_source_t on_signal(int number, void (^handler)(void)) {
    signal(number, SIG_IGN);
    dispatch_source_t source =
        dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, number, 0, dispatch_get_main_queue());
    dispatch_source_set_event_handler(source, handler);
    dispatch_resume(source);
    return source;
}

static NSScreen *fixture_screen(const char *target) {
    for (NSScreen *screen in NSScreen.screens) {
        NSNumber *number = screen.deviceDescription[@"NSScreenNumber"];
        if ([number.stringValue isEqualToString:@(target)]) {
            return screen;
        }
    }
    fprintf(stderr, "fixture display %s is not available in AppKit\n", target);
    return nil;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        started = [NSDate date];
        windows = [NSMutableDictionary dictionary];
        double step = 0.3;
        BOOL hold = NO;
        NSString *scenario = @"basic";
        for (int i = 1; i < argc; i++) {
            if (!strcmp(argv[i], "--hold")) {
                hold = YES;
            } else if (!strcmp(argv[i], "--step-ms") && i + 1 < argc) {
                step = atof(argv[++i]) / 1000.0;
            } else if (!strcmp(argv[i], "--scenario") && i + 1 < argc) {
                scenario = @(argv[++i]);
            } else if (!strcmp(argv[i], "--paint") && i + 1 < argc) {
                const char *mode = argv[++i];
                paint_mode = !strcmp(mode, "stripes")    ? PaintStripes
                             : !strcmp(mode, "kitty")    ? PaintKitty
                             : !strcmp(mode, "chromium") ? PaintChromium
                                                         : PaintNone;
                if (paint_mode == PaintNone) {
                    fprintf(stderr, "unknown --paint %s\n", mode);
                    return 2;
                }
            } else if (!strcmp(argv[i], "--paint-delay-ms") && i + 1 < argc) {
                paint_delay = atof(argv[++i]) / 1000.0;
            } else {
                fprintf(stderr,
                        "usage: %s [--scenario basic|kinds|tile|probe|commands] [--step-ms N] "
                        "[--hold] [--paint stripes|kitty|chromium] [--paint-delay-ms N]\n",
                        argv[0]);
                return 2;
            }
        }
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        const char *target = getenv("MEGURIWM_TEST_DISPLAY_ID");
        if (target) {
            test_screen = fixture_screen(target);
            if (!test_screen) {
                return 1;
            }
        }
        NSScreen *screen = test_screen ?: NSScreen.mainScreen;
        if (!screen) {
            fputs("fixture requires an active screen\n", stderr);
            return 1;
        }
        say(@"pid=%d", getpid());

        NSRect area = screen.visibleFrame;
        CGFloat offset = test_screen ? 800 : 700;
        CGFloat x = NSMaxX(area) - offset, y = NSMinY(area) + 40;

        NSDictionary<NSString *, NSArray<void (^)(void)> *> *scripts = @{
            @"basic" : basic_script(x, y),
            @"kinds" : kinds_script(x, y),
            @"tile" : tile_script(x, y),
            @"probe" : probe_script(x, y),
            @"commands" : @[],
        };
        NSArray<void (^)(void)> *script = scripts[scenario];
        if (!script) {
            fprintf(stderr, "unknown scenario %s\n", scenario.UTF8String);
            return 2;
        }
        dispatch_source_t frames = on_signal(SIGUSR1, ^{
            print_frames();
        });
        dispatch_source_t stall = on_signal(SIGUSR2, ^{
            say(@"stall start");
            usleep(200000);
            say(@"stall end");
        });
        dispatch_source_t commands = nil;
        if ([scenario isEqualToString:@"commands"] || [scenario isEqualToString:@"tile"]) {
            hold = hold || [scenario isEqualToString:@"commands"];
            commands = on_lines(^(NSString *line) {
                run_command(line, x, y);
            });
        }
        (void)frames;
        (void)stall;
        (void)commands;

        __block NSUInteger next = 0;
        [NSTimer scheduledTimerWithTimeInterval:step
                                        repeats:YES
                                          block:^(NSTimer *t) {
                                              if (busy) {
                                                  return;
                                              }
                                              if (next < script.count) {
                                                  script[next++]();
                                                  return;
                                              }
                                              [t invalidate];
                                              say(@"script done");
                                              if (!hold) {
                                                  for (NSWindow *w in windows.allValues) {
                                                      [w close];
                                                  }
                                                  say(@"exit");
                                                  exit(0);
                                              }
                                          }];
        [NSApp run];
    }
    return 0;
}
