// meguribar Phase 0 AppKit probe (docs/design/bar.md §9.2). Public frameworks only.
//
// Usage: probe <command> [--fixture PATH] [--out DIR]
//   screens    every NSScreen: ids, UUID, frame, visibleFrame, scale, safe area, the
//              auxiliary (notch) areas, CGDisplayBounds, and the AppKit -> global
//              top-left conversion checked against CGDisplayBounds
//   behavior   collectionBehavior combinations: accepted or thrown, read back
//   occlusion  NSWindowDidChangeOcclusionStateNotification on order in/out, cover,
//              app hide/unhide
//   glass      the bar.md §5.1 hierarchy: runtime classes and selectors, layer tree
//              order, frame sync, and (with Screen Recording) pixels of a capture that
//              holds only this probe's windows (saved as DIR/glass-*.png)
//   click      CGEvent clicks on the panel while the fixture app is frontmost: which
//              view is hit, whether mouseDown reaches BarRootView, whether focus moves;
//              also transparent pixels, hover, right click and scroll. Needs the
//              fixture (tools/fixture/build.sh) and Accessibility (event posting).
//   all        everything above
//
// Safety: before every synthetic click the probe asks CGWindowList for the frontmost
// window under the point and refuses to click unless it belongs to this probe or the
// fixture. Behind every panel it puts its own opaque "catcher" panel, so a click that
// passes through a transparent pixel lands on the catcher, never on another app. The
// cursor is put back afterwards and the fixture it started is quit (killed on timeout).
// Every line is `bar <topic> ...`; checks are `bar check PASS|FAIL <name> <detail>`.

#import <Cocoa/Cocoa.h>
#import <CoreText/CoreText.h>
#import <QuartzCore/QuartzCore.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <objc/runtime.h>
#include <signal.h>

static int failures;
static NSString *out_dir = @"/tmp/mg-bar";
static NSString *fixture_path;

static void say(NSString *format, ...) NS_FORMAT_FUNCTION(1, 2);
static void say(NSString *format, ...) {
    va_list args;
    va_start(args, format);
    NSString *line = [[NSString alloc] initWithFormat:format arguments:args];
    va_end(args);
    printf("bar %s\n", line.UTF8String);
    fflush(stdout);
}

static void check(BOOL ok, NSString *name, NSString *detail) {
    if (!ok) failures++;
    say(@"check %s %@ %@", ok ? "PASS" : "FAIL", name, detail ?: @"");
}

// Runs the app's event loop (so NSEvents reach windows) for `seconds`.
static void spin(double seconds) {
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (until.timeIntervalSinceNow > 0) {
        @autoreleasepool {
            NSEvent *e = [NSApp nextEventMatchingMask:NSEventMaskAny
                                            untilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]
                                               inMode:NSDefaultRunLoopMode
                                              dequeue:YES];
            if (e) [NSApp sendEvent:e];
        }
    }
}

static NSString *rect_str(NSRect r) {
    return [NSString stringWithFormat:@"(%g,%g %gx%g)", r.origin.x, r.origin.y, r.size.width, r.size.height];
}

static CGFloat primary_height(void) { return NSScreen.screens.firstObject.frame.size.height; }

// AppKit global (bottom-left of the primary screen, y up) -> CG global (top-left, y down).
static CGRect to_cg(NSRect r) {
    return CGRectMake(r.origin.x, primary_height() - (r.origin.y + r.size.height), r.size.width, r.size.height);
}

// ---------------------------------------------------------------------------------
// The bar.md §3.1 / §5.1 classes.

@interface MeguriBarPanel : NSPanel
@property(copy) NSString *tag;
@end
@implementation MeguriBarPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

@interface FlippedView : NSView
@end
@implementation FlippedView
- (BOOL)isFlipped { return YES; }
@end

@interface BarRootView : FlippedView
@property BOOL hitSelf;                         // hitTest: returns self inside bounds
@property BOOL refuseFirstMouse;                // acceptsFirstMouse: returns NO
@property(strong) NSMutableArray<NSString *> *log; // "down x,y" etc. in view coordinates
@property NSUInteger moved;
@property NSUInteger firstMouseAsked;
@end
@implementation BarRootView
- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        _log = [NSMutableArray array];
        NSTrackingArea *t = [[NSTrackingArea alloc]
            initWithRect:NSZeroRect
                 options:NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved | NSTrackingActiveAlways |
                         NSTrackingInVisibleRect
                   owner:self
                userInfo:nil];
        [self addTrackingArea:t];
    }
    return self;
}
- (BOOL)acceptsFirstMouse:(NSEvent *)e {
    (void)e;
    _firstMouseAsked++;
    return !_refuseFirstMouse;
}
- (NSView *)hitTest:(NSPoint)p {
    if (_hitSelf) {
        // p is in the superview's coordinates.
        return NSPointInRect([self convertPoint:p fromView:self.superview], self.bounds) ? self : nil;
    }
    return [super hitTest:p];
}
- (void)note:(NSString *)kind event:(NSEvent *)e {
    NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
    [_log addObject:[NSString stringWithFormat:@"%@ %g,%g", kind, p.x, p.y]];
}
- (void)mouseDown:(NSEvent *)e { [self note:@"down" event:e]; }
- (void)mouseUp:(NSEvent *)e { [self note:@"up" event:e]; }
- (void)rightMouseDown:(NSEvent *)e { [self note:@"rdown" event:e]; }
- (void)otherMouseDown:(NSEvent *)e { [self note:@"odown" event:e]; }
- (void)mouseEntered:(NSEvent *)e { [self note:@"enter" event:e]; }
- (void)mouseExited:(NSEvent *)e { [self note:@"exit" event:e]; }
- (void)mouseMoved:(NSEvent *)e {
    (void)e;
    _moved++;
}
- (void)scrollWheel:(NSEvent *)e {
    [_log addObject:[NSString stringWithFormat:@"scroll dy=%g precise=%d phase=%lu momentum=%lu inverted=%d",
                                               e.scrollingDeltaY, e.hasPreciseScrollingDeltas,
                                               (unsigned long)e.phase, (unsigned long)e.momentumPhase,
                                               e.isDirectionInvertedFromDevice]];
}
@end

// Layer-hosting: the layer is set before wantsLayer, no subviews.
@interface ContentHostView : NSView
@property NSUInteger firstMouseAsked;
@property NSUInteger downs;
@end
@implementation ContentHostView
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)e {
    (void)e;
    _firstMouseAsked++;
    return [super acceptsFirstMouse:e];
}
- (void)mouseDown:(NSEvent *)e {
    _downs++;
    [super mouseDown:e]; // NSView forwards to nextResponder (BarRootView)
}
@end

// The opaque panel behind each probe panel: catches whatever passes through.
@interface CatcherView : NSView
@property NSUInteger downs;
@end
@implementation CatcherView
- (BOOL)acceptsFirstMouse:(NSEvent *)e {
    (void)e;
    return YES;
}
- (void)mouseDown:(NSEvent *)e {
    (void)e;
    _downs++;
}
- (void)drawRect:(NSRect)r {
    [[NSColor colorWithSRGBRed:0 green:1 blue:0 alpha:1] setFill];
    NSRectFill(r);
}
@end

typedef struct {
    BOOL mask_at_init;    // NonactivatingPanel passed to init (else set afterwards)
    BOOL set_ignores;     // ignoresMouseEvents = NO set explicitly
    BOOL hit_self;        // BarRootView.hitTest returns self
    BOOL fullscreen_aux;  // + FullScreenAuxiliary
    BOOL no_first_mouse;  // BarRootView.acceptsFirstMouse returns NO
} PanelOpts;

@interface Bar : NSObject
@property(strong) MeguriBarPanel *panel;
@property(strong) MeguriBarPanel *catcher;
@property(strong) CatcherView *catcherView;
@property(strong) BarRootView *root;
@property(strong) FlippedView *backdrop;
@property(strong) NSGlassEffectContainerView *glassContainer;
@property(strong) NSGlassEffectView *glass;
@property(strong) NSVisualEffectView *blurActive;
@property(strong) NSVisualEffectView *blurFollow;
@property(strong) ContentHostView *content;
@property(strong) CALayer *contentRoot;
@property(strong) CALayer *redTop;
@property(strong) CALayer *redGlass;
@property(strong) CALayer *text;
@end
@implementation Bar
@end

static const CGFloat BAR_W = 800, BAR_H = 40;

// The panel frame in AppKit coordinates: 100 pt below the top of the main screen's
// visibleFrame, 200 pt from its left edge.
static NSRect bar_frame(void) {
    NSRect v = NSScreen.mainScreen.visibleFrame;
    return NSMakeRect(v.origin.x + 200, NSMaxY(v) - 100 - BAR_H, BAR_W, BAR_H);
}

static MeguriBarPanel *new_panel(NSRect frame, BOOL mask_at_init) {
    NSWindowStyleMask mask = NSWindowStyleMaskBorderless | (mask_at_init ? NSWindowStyleMaskNonactivatingPanel : 0);
    MeguriBarPanel *p = [[MeguriBarPanel alloc] initWithContentRect:frame
                                                          styleMask:mask
                                                            backing:NSBackingStoreBuffered
                                                              defer:NO];
    if (!mask_at_init) p.styleMask = NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel;
    p.releasedWhenClosed = NO;
    p.hasShadow = NO;
    p.hidesOnDeactivate = NO;
    return p;
}

// CoreText line -> alpha-only (A8) CGImage at `scale`.
static CGImageRef text_mask(NSString *s, CGFloat size, CGFloat scale, CGSize *pt_size) {
    CTFontRef font = CTFontCreateUIFontForLanguage(kCTFontUIFontSystem, size, NULL);
    NSDictionary *attrs = @{(id)kCTFontAttributeName : (__bridge id)font,
                            (id)kCTForegroundColorFromContextAttributeName : @YES};
    NSAttributedString *as = [[NSAttributedString alloc] initWithString:s attributes:attrs];
    CTLineRef line = CTLineCreateWithAttributedString((CFAttributedStringRef)as);
    CGFloat ascent, descent, leading;
    double w = CTLineGetTypographicBounds(line, &ascent, &descent, &leading);
    CGSize pts = CGSizeMake(ceil(w), ceil(ascent + descent));
    size_t pw = (size_t)(pts.width * scale), ph = (size_t)(pts.height * scale);
    CGContextRef cx = CGBitmapContextCreate(NULL, pw, ph, 8, pw, NULL, (CGBitmapInfo)kCGImageAlphaOnly);
    CGContextScaleCTM(cx, scale, scale);
    CGContextSetGrayFillColor(cx, 1, 1);
    CGContextSetTextPosition(cx, 0, descent);
    CTLineDraw(line, cx);
    CGImageRef img = CGBitmapContextCreateImage(cx);
    CGContextRelease(cx);
    CFRelease(line);
    CFRelease(font);
    *pt_size = pts;
    return img;
}

static CALayer *solid(CGRect frame, CGFloat r, CGFloat g, CGFloat b) {
    CALayer *l = [CALayer layer];
    l.frame = frame;
    CGColorRef c = CGColorCreateSRGB(r, g, b, 1);
    l.backgroundColor = c;
    CGColorRelease(c);
    return l;
}

// Panel regions (panel-local, top-left, x ranges):
//   0..100    red content layer, 10 pt tall at the top (geometryFlipped check), the rest
//             of the column transparent
//   120..320  NSGlassEffectView (container), a red content square 150..190 over it, and
//             white A8-masked CoreText text 200..310
//   340..540  NSVisualEffectView behindWindow, state active
//   560..660  NSVisualEffectView behindWindow, state followsWindowActiveState
//   680..800  nothing (transparent)
static Bar *make_bar(PanelOpts o) {
    Bar *b = [Bar new];
    NSRect f = bar_frame();

    b.catcher = new_panel(f, YES);
    b.catcher.level = NSStatusWindowLevel - 5;
    b.catcher.opaque = YES;
    b.catcherView = [[CatcherView alloc] initWithFrame:NSMakeRect(0, 0, f.size.width, f.size.height)];
    b.catcher.contentView = b.catcherView;
    b.catcher.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                   NSWindowCollectionBehaviorStationary | NSWindowCollectionBehaviorIgnoresCycle;

    MeguriBarPanel *p = new_panel(f, o.mask_at_init);
    p.tag = @"bar";
    p.opaque = NO;
    p.backgroundColor = NSColor.clearColor;
    if (o.set_ignores) p.ignoresMouseEvents = NO;
    p.level = NSStatusWindowLevel;
    p.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorStationary |
                           NSWindowCollectionBehaviorIgnoresCycle |
                           (o.fullscreen_aux ? NSWindowCollectionBehaviorFullScreenAuxiliary : 0);
    b.panel = p;

    NSRect bounds = NSMakeRect(0, 0, f.size.width, f.size.height);
    b.root = [[BarRootView alloc] initWithFrame:bounds];
    b.root.hitSelf = o.hit_self;
    b.root.refuseFirstMouse = o.no_first_mouse;
    p.contentView = b.root;

    b.backdrop = [[FlippedView alloc] initWithFrame:bounds];
    [b.root addSubview:b.backdrop];

    // Glass views go inside the container's contentView, not as its direct subviews
    // (NSGlassEffectView.h: the container merges descendants of contentView).
    b.glassContainer = [[NSGlassEffectContainerView alloc] initWithFrame:bounds];
    b.glassContainer.spacing = 0;
    FlippedView *gcontent = [[FlippedView alloc] initWithFrame:bounds];
    b.glassContainer.contentView = gcontent;
    b.glass = [[NSGlassEffectView alloc] initWithFrame:NSMakeRect(120, 4, 200, 32)];
    b.glass.style = NSGlassEffectViewStyleRegular;
    b.glass.cornerRadius = 12;
    b.glass.tintColor = [NSColor colorWithSRGBRed:0.2 green:0.3 blue:0.9 alpha:0.35];
    [gcontent addSubview:b.glass];
    [b.backdrop addSubview:b.glassContainer];

    b.blurActive = [[NSVisualEffectView alloc] initWithFrame:NSMakeRect(340, 4, 200, 32)];
    b.blurActive.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    b.blurActive.material = NSVisualEffectMaterialHUDWindow;
    b.blurActive.state = NSVisualEffectStateActive;
    [b.backdrop addSubview:b.blurActive];
    b.blurFollow = [[NSVisualEffectView alloc] initWithFrame:NSMakeRect(560, 4, 100, 32)];
    b.blurFollow.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    b.blurFollow.material = NSVisualEffectMaterialHUDWindow;
    b.blurFollow.state = NSVisualEffectStateFollowsWindowActiveState;
    [b.backdrop addSubview:b.blurFollow];

    b.content = [[ContentHostView alloc] initWithFrame:bounds];
    CALayer *croot = [CALayer layer];
    croot.geometryFlipped = YES;
    b.content.layer = croot;   // layer-hosting: setLayer first ...
    b.content.wantsLayer = YES; // ... then wantsLayer
    b.contentRoot = croot;
    [b.root addSubview:b.content];

    CGFloat scale = NSScreen.mainScreen.backingScaleFactor;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    b.redTop = solid(CGRectMake(0, 0, 100, 10), 1, 0, 0);
    b.redTop.contentsScale = scale;
    [croot addSublayer:b.redTop];
    b.redGlass = solid(CGRectMake(150, 8, 40, 24), 1, 0, 0);
    [croot addSublayer:b.redGlass];
    CGSize ts;
    CGImageRef mask = text_mask(@"Glass 漢字", 13, scale, &ts);
    CALayer *text = solid(CGRectMake(200, (BAR_H - ts.height) / 2, ts.width, ts.height), 1, 1, 1);
    CALayer *m = [CALayer layer];
    m.frame = CGRectMake(0, 0, ts.width, ts.height);
    m.contents = (__bridge id)mask;
    m.contentsScale = scale;
    text.mask = m;
    CGImageRelease(mask);
    b.text = text;
    [croot addSublayer:text];
    [CATransaction commit];
    return b;
}

static void show_bar(Bar *b) {
    [b.catcher orderFrontRegardless];
    [b.panel orderFrontRegardless];
    spin(0.4);
}

static void close_bar(Bar *b) {
    [b.panel orderOut:nil];
    [b.catcher orderOut:nil];
    [b.panel close];
    [b.catcher close];
}

// ---------------------------------------------------------------------------------
// screens

static void cmd_screens(void) {
    CGFloat ph = primary_height();
    say(@"screens count=%lu primary_height=%g main=%@", (unsigned long)NSScreen.screens.count, ph,
        NSScreen.mainScreen.localizedName);
    say(@"statusbar thickness=%g", NSStatusBar.systemStatusBar.thickness);
    NSDictionary *g = [NSUserDefaults.standardUserDefaults persistentDomainForName:NSGlobalDomain];
    NSDictionary *cc = [NSUserDefaults.standardUserDefaults persistentDomainForName:@"com.apple.controlcenter"];
    NSDictionary *dock = [NSUserDefaults.standardUserDefaults persistentDomainForName:@"com.apple.dock"];
    say(@"defaults _HIHideMenuBar=%@ AppleMenuBarVisibleInFullscreen=%@ controlcenter.AutoHideMenuBarOption=%@ "
        @"dock.autohide=%@ dock.orientation=%@",
        g[@"_HIHideMenuBar"], g[@"AppleMenuBarVisibleInFullscreen"], cc[@"AutoHideMenuBarOption"], dock[@"autohide"],
        dock[@"orientation"]);
    for (NSScreen *s in NSScreen.screens) {
        CGDirectDisplayID did = [s.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
        CFUUIDRef u = CGDisplayCreateUUIDFromDisplayID(did);
        NSString *uuid = u ? CFBridgingRelease(CFUUIDCreateString(NULL, u)) : @"-";
        if (u) CFRelease(u);
        NSEdgeInsets sa = s.safeAreaInsets;
        CGRect cg = CGDisplayBounds(did);
        say(@"screen id=%u uuid=%@ name=\"%@\" main=%d builtin=%d", did, uuid, s.localizedName,
            s == NSScreen.mainScreen, CGDisplayIsBuiltin(did));
        say(@"screen id=%u frame=%@ visible=%@ scale=%g fps=%ld", did, rect_str(s.frame), rect_str(s.visibleFrame),
            s.backingScaleFactor, (long)s.maximumFramesPerSecond);
        say(@"screen id=%u menubar_band=%g dock_band_bottom=%g left=%g right=%g", did,
            NSMaxY(s.frame) - NSMaxY(s.visibleFrame), NSMinY(s.visibleFrame) - NSMinY(s.frame),
            NSMinX(s.visibleFrame) - NSMinX(s.frame), NSMaxX(s.frame) - NSMaxX(s.visibleFrame));
        say(@"screen id=%u safe_area top=%g left=%g bottom=%g right=%g aux_left=%@ aux_right=%@", did, sa.top, sa.left,
            sa.bottom, sa.right, rect_str(s.auxiliaryTopLeftArea), rect_str(s.auxiliaryTopRightArea));
        say(@"screen id=%u cg_bounds=%@ pixels=%zux%zu", did, rect_str(cg), CGDisplayPixelsWide(did),
            CGDisplayPixelsHigh(did));
        CGRect conv = to_cg(s.frame);
        check(CGRectEqualToRect(conv, cg), [NSString stringWithFormat:@"screens.convert.%u", did],
              [NSString stringWithFormat:@"to_cg(frame)=%@ CGDisplayBounds=%@", rect_str(conv), rect_str(cg)]);
        if (sa.top > 0) {
            CGFloat x0 = NSMinX(s.frame) + s.auxiliaryTopLeftArea.size.width;
            CGFloat x1 = NSMaxX(s.frame) - s.auxiliaryTopRightArea.size.width;
            say(@"screen id=%u notch x0=%g x1=%g width=%g (screen-global AppKit x)", did, x0, x1, x1 - x0);
        }
    }
}

// ---------------------------------------------------------------------------------
// behavior

static void cmd_behavior(void) {
    struct { const char *name; NSWindowCollectionBehavior b; } cases[] = {
        {"design", NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorStationary |
                       NSWindowCollectionBehaviorIgnoresCycle},
        {"design+FullScreenAuxiliary", NSWindowCollectionBehaviorCanJoinAllSpaces |
                                           NSWindowCollectionBehaviorStationary |
                                           NSWindowCollectionBehaviorIgnoresCycle |
                                           NSWindowCollectionBehaviorFullScreenAuxiliary},
        {"design+FullScreenNone", NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorStationary |
                                      NSWindowCollectionBehaviorIgnoresCycle |
                                      NSWindowCollectionBehaviorFullScreenNone},
        {"design+Auxiliary", NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorStationary |
                                 NSWindowCollectionBehaviorIgnoresCycle | NSWindowCollectionBehaviorAuxiliary},
        {"design+CanJoinAllApplications", NSWindowCollectionBehaviorCanJoinAllSpaces |
                                              NSWindowCollectionBehaviorStationary |
                                              NSWindowCollectionBehaviorIgnoresCycle |
                                              NSWindowCollectionBehaviorCanJoinAllApplications},
        {"CanJoinAllSpaces|MoveToActiveSpace", NSWindowCollectionBehaviorCanJoinAllSpaces |
                                                   NSWindowCollectionBehaviorMoveToActiveSpace},
        {"FullScreenPrimary|FullScreenAuxiliary", NSWindowCollectionBehaviorFullScreenPrimary |
                                                      NSWindowCollectionBehaviorFullScreenAuxiliary},
    };
    for (size_t i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        MeguriBarPanel *p = new_panel(NSMakeRect(0, 0, 10, 10), YES);
        NSString *res;
        @try {
            p.collectionBehavior = cases[i].b;
            res = [NSString stringWithFormat:@"accepted readback=0x%lx (set 0x%lx)",
                                             (unsigned long)p.collectionBehavior, (unsigned long)cases[i].b];
        } @catch (NSException *e) {
            res = [NSString stringWithFormat:@"threw %@: %@", e.name, e.reason];
        }
        say(@"behavior %s %@", cases[i].name, res);
        [p close];
    }
}

// ---------------------------------------------------------------------------------
// occlusion

static NSMutableArray<NSString *> *occ_log;

static void occ_expect(MeguriBarPanel *p, NSString *step, BOOL visible) {
    spin(0.5);
    BOOL v = (p.occlusionState & NSWindowOcclusionStateVisible) != 0;
    NSString *seen = [occ_log componentsJoinedByString:@","];
    check(v == visible, [NSString stringWithFormat:@"occlusion.%@", step],
          [NSString stringWithFormat:@"visible=%d notifications=[%@] onActiveSpace=%d", v, seen, p.isOnActiveSpace]);
    [occ_log removeAllObjects];
}

static void cmd_occlusion(void) {
    occ_log = [NSMutableArray array];
    PanelOpts o = {YES, YES, YES, NO, NO};
    Bar *b = make_bar(o);
    id tok = [NSNotificationCenter.defaultCenter
        addObserverForName:NSWindowDidChangeOcclusionStateNotification
                    object:b.panel
                     queue:nil
                usingBlock:^(NSNotification *n) {
                    NSWindow *w = n.object;
                    [occ_log addObject:(w.occlusionState & NSWindowOcclusionStateVisible) ? @"visible" : @"hidden"];
                }];
    show_bar(b);
    occ_expect(b.panel, @"order_front", YES);
    [b.panel orderOut:nil];
    occ_expect(b.panel, @"order_out", NO);
    [b.panel orderFrontRegardless];
    occ_expect(b.panel, @"order_front_again", YES);

    // Cover it with an opaque panel of this probe one level higher.
    MeguriBarPanel *cover = new_panel(b.panel.frame, YES);
    cover.level = NSStatusWindowLevel + 1;
    cover.opaque = YES;
    cover.backgroundColor = NSColor.blackColor;
    [cover orderFrontRegardless];
    occ_expect(b.panel, @"covered_opaque", NO);
    cover.opaque = NO;
    cover.backgroundColor = [NSColor colorWithWhite:0 alpha:0.5];
    [cover display];
    occ_expect(b.panel, @"covered_translucent", YES);
    [cover orderOut:nil];
    [cover close];
    occ_expect(b.panel, @"uncovered", YES);

    // Covered by 1 pt less than the full frame: still visible.
    MeguriBarPanel *partial = new_panel(NSInsetRect(b.panel.frame, 1, 0), YES);
    partial.level = NSStatusWindowLevel + 1;
    partial.opaque = YES;
    partial.backgroundColor = NSColor.blackColor;
    [partial orderFrontRegardless];
    occ_expect(b.panel, @"covered_partially", YES);
    [partial orderOut:nil];
    [partial close];
    occ_expect(b.panel, @"partial_removed", YES);

    [NSApp hide:nil];
    occ_expect(b.panel, @"app_hidden", NO);
    [NSApp unhideWithoutActivation];
    occ_expect(b.panel, @"app_unhidden", YES);
    check(!NSApp.isActive, @"occlusion.unhide_did_not_activate", [NSString stringWithFormat:@"isActive=%d", NSApp.isActive]);

    b.panel.alphaValue = 0;
    occ_expect(b.panel, @"alpha_0", YES);
    b.panel.alphaValue = 1;
    [NSNotificationCenter.defaultCenter removeObserver:tok];
    close_bar(b);
}

// ---------------------------------------------------------------------------------
// glass

static void dump_layers(CALayer *l, int depth, NSString *label) {
    say(@"layers %*s%@ %@ frame=%@ z=%g sublayers=%lu", depth * 2, "", label, NSStringFromClass(l.class),
        rect_str(l.frame), l.zPosition, (unsigned long)l.sublayers.count);
    if (depth >= 3) return;
    int i = 0;
    for (CALayer *s in l.sublayers) dump_layers(s, depth + 1, [NSString stringWithFormat:@"[%d]", i++]);
}

static void dump_class(NSString *name, NSArray<NSString *> *sels) {
    Class c = NSClassFromString(name);
    say(@"class %@ present=%d super=%@", name, c != nil, c ? NSStringFromClass(class_getSuperclass(c)) : @"-");
    if (!c) return;
    for (NSString *s in sels) say(@"class %@ responds %@=%d", name, s, [c instancesRespondToSelector:NSSelectorFromString(s)]);
    unsigned n = 0;
    objc_property_t *props = class_copyPropertyList(c, &n);
    NSMutableArray *names = [NSMutableArray array];
    for (unsigned i = 0; i < n; i++) [names addObject:@(property_getName(props[i]))];
    free(props);
    say(@"class %@ declared_properties=[%@]", name, [names componentsJoinedByString:@","]);
}

typedef struct { uint8_t r, g, b; } RGB;

// Captures `rect` (CG global points) holding only `windows` (nil: everything on the
// display, as composited; the rect is covered by this probe's opaque catcher, so only
// a window above the bar could show up), at pixel scale.
static CGImageRef capture(NSArray<NSWindow *> *windows, CGRect rect) {
    __block CGImageRef img = NULL;
    __block BOOL done = NO;
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                               onScreenWindowsOnly:YES
                                                 completionHandler:^(SCShareableContent *sc, NSError *err) {
        if (err) {
            say(@"capture shareable error %@", err.localizedDescription);
            done = YES;
            return;
        }
        NSMutableArray *ws = [NSMutableArray array];
        for (SCWindow *w in sc.windows)
            for (NSWindow *mine in windows)
                if (w.windowID == (CGWindowID)mine.windowNumber) [ws addObject:w];
        SCDisplay *disp = nil;
        CGDirectDisplayID did = [NSScreen.mainScreen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
        for (SCDisplay *d in sc.displays)
            if (d.displayID == did) disp = d;
        SCContentFilter *f = windows ? [[SCContentFilter alloc] initWithDisplay:disp includingWindows:ws]
                                     : [[SCContentFilter alloc] initWithDisplay:disp excludingWindows:@[]];
        SCStreamConfiguration *c = [SCStreamConfiguration new];
        CGRect db = CGDisplayBounds(did);
        CGFloat scale = NSScreen.mainScreen.backingScaleFactor;
        c.sourceRect = CGRectOffset(rect, -db.origin.x, -db.origin.y);
        c.width = (size_t)(rect.size.width * scale);
        c.height = (size_t)(rect.size.height * scale);
        c.showsCursor = NO;
        [SCScreenshotManager captureImageWithFilter:f
                                      configuration:c
                                  completionHandler:^(CGImageRef image, NSError *e2) {
            if (e2) say(@"capture error %@", e2.localizedDescription);
            if (image) img = CGImageRetain(image);
            done = YES;
        }];
    }];
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:5];
    while (!done && until.timeIntervalSinceNow > 0) spin(0.05);
    return img;
}

static RGB pixel(CGImageRef img, CGFloat x_pt, CGFloat y_pt, CGFloat scale) {
    size_t w = CGImageGetWidth(img), h = CGImageGetHeight(img);
    uint8_t px[4] = {0};
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef cx = CGBitmapContextCreate(px, 1, 1, 8, 4, cs, (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
    CGColorSpaceRelease(cs);
    size_t xp = (size_t)(x_pt * scale), yp = (size_t)(y_pt * scale);
    // Draw so that pixel (xp, yp) from the top lands on the 1x1 context.
    CGContextDrawImage(cx, CGRectMake(-(CGFloat)xp, -(CGFloat)(h - 1 - yp), w, h), img);
    CGContextRelease(cx);
    return (RGB){px[0], px[1], px[2]};
}

static void save_png(CGImageRef img, NSString *name) {
    NSString *path = [out_dir stringByAppendingPathComponent:name];
    NSURL *u = [NSURL fileURLWithPath:path];
    CGImageDestinationRef d =
        CGImageDestinationCreateWithURL((CFURLRef)u, (CFStringRef)UTTypePNG.identifier, 1, NULL);
    CGImageDestinationAddImage(d, img, NULL);
    CGImageDestinationFinalize(d);
    CFRelease(d);
    say(@"glass saved %@", path);
}

static BOOL near(RGB p, int r, int g, int b, int tol) {
    return abs(p.r - r) <= tol && abs(p.g - g) <= tol && abs(p.b - b) <= tol;
}

static NSString *rgb_str(RGB p) { return [NSString stringWithFormat:@"rgb(%d,%d,%d)", p.r, p.g, p.b]; }

static void sample_bar(Bar *b, NSString *tag, BOOL after_resize) {
    if (!CGPreflightScreenCaptureAccess()) {
        say(@"glass capture skipped: no Screen Recording permission (not requested)");
        return;
    }
    CGImageRef img = capture(@[ b.catcher, b.panel ], to_cg(b.panel.frame));
    if (!img) {
        check(NO, @"glass.capture", @"no image");
        return;
    }
    CGFloat s = (CGFloat)CGImageGetWidth(img) / BAR_W;
    save_png(img, [NSString stringWithFormat:@"glass-%@.png", tag]);
    RGB top = pixel(img, 50, 5, s), below = pixel(img, 50, 30, s);
    check(near(top, 255, 0, 0, 40) && near(below, 0, 255, 0, 40), [NSString stringWithFormat:@"glass.%@.geometry_flipped", tag],
          [NSString stringWithFormat:@"y=5 %@ (red expected) y=30 %@ (catcher green expected)", rgb_str(top), rgb_str(below)]);
    RGB over = pixel(img, 170, 20, s);
    check(near(over, 255, 0, 0, 40), [NSString stringWithFormat:@"glass.%@.content_above_glass", tag], rgb_str(over));
    RGB glass = pixel(img, 135, 20, s);
    check(!near(glass, 0, 255, 0, 8), [NSString stringWithFormat:@"glass.%@.glass_drawn", tag], rgb_str(glass));
    RGB blur = pixel(img, 440, 20, s), follow = pixel(img, 610, 20, s);
    check(!near(blur, 0, 255, 0, 8), [NSString stringWithFormat:@"glass.%@.blur_active_drawn", tag], rgb_str(blur));
    say(@"glass %@ blur_follows_window_state(inactive) %@ (vs active %@)", tag, rgb_str(follow), rgb_str(blur));
    RGB clear = pixel(img, 740, 20, s);
    check(near(clear, 0, 255, 0, 4), [NSString stringWithFormat:@"glass.%@.transparent_shows_behind", tag], rgb_str(clear));
    CGImageRef all = capture(nil, to_cg(b.panel.frame));
    if (all) {
        say(@"glass %@ unfiltered_capture glass=%@ blur_active=%@ blur_follow=%@ content=%@ clear=%@", tag,
            rgb_str(pixel(all, 135, 20, s)), rgb_str(pixel(all, 440, 20, s)), rgb_str(pixel(all, 610, 20, s)),
            rgb_str(pixel(all, 170, 20, s)), rgb_str(pixel(all, 740, 20, s)));
        save_png(all, [NSString stringWithFormat:@"glass-%@-unfiltered.png", tag]);
        CGImageRelease(all);
    }
    RGB gap = pixel(img, 325, 20, s);
    if (after_resize)
        check(!near(gap, 0, 255, 0, 8), [NSString stringWithFormat:@"glass.%@.resized_glass_covers_x325", tag], rgb_str(gap));
    else
        check(near(gap, 0, 255, 0, 8), [NSString stringWithFormat:@"glass.%@.gap_x325_clear", tag], rgb_str(gap));
    CGImageRelease(img);
}

static void cmd_glass(void) {
    dump_class(@"NSGlassEffectView", @[ @"contentView", @"setContentView:", @"cornerRadius", @"setCornerRadius:",
                                        @"tintColor", @"setTintColor:", @"style", @"setStyle:" ]);
    dump_class(@"NSGlassEffectContainerView", @[ @"contentView", @"setContentView:", @"spacing", @"setSpacing:" ]);
    PanelOpts o = {YES, YES, YES, NO, NO};
    Bar *b = make_bar(o);
    show_bar(b);
    say(@"glass panel frame=%@ cg=%@ isKey=%d isActive=%d", rect_str(b.panel.frame), rect_str(to_cg(b.panel.frame)),
        b.panel.isKeyWindow, NSApp.isActive);
    say(@"glass glass.superview=%@ container.subviews=%lu container.contentView=%@",
        NSStringFromClass(b.glass.superview.class), (unsigned long)b.glassContainer.subviews.count,
        NSStringFromClass(b.glassContainer.contentView.class));
    say(@"glass glass.subviews=[%@] wantsLayer=%d layer=%@", [[b.glass.subviews valueForKey:@"className"] componentsJoinedByString:@","],
        b.glass.wantsLayer, NSStringFromClass(b.glass.layer.class));
    say(@"glass content layer=%p hosted=%p wantsLayer=%d subviews=%lu translatesAutoresizing=%d",
        (__bridge void *)b.content.layer, (__bridge void *)b.contentRoot, b.content.wantsLayer,
        (unsigned long)b.content.subviews.count, b.glass.translatesAutoresizingMaskIntoConstraints);
    check(b.content.layer == b.contentRoot, @"glass.layer_hosting_kept", @"view.layer is the layer set before wantsLayer");
    check(b.root.subviews.count == 2 && b.root.subviews[0] == b.backdrop && b.root.subviews[1] == b.content,
          @"glass.sibling_order", @"root.subviews = [backdrop, content]");
    CALayer *rl = b.root.layer;
    NSUInteger bi = [rl.sublayers indexOfObject:b.backdrop.layer], ci = [rl.sublayers indexOfObject:b.content.layer];
    check(rl && bi != NSNotFound && ci != NSNotFound && bi < ci, @"glass.layer_order",
          [NSString stringWithFormat:@"root.layer=%@ backdrop_index=%ld content_index=%ld", NSStringFromClass(rl.class),
                                     (long)bi, (long)ci]);
    say(@"glass constraints root=%lu backdrop=%lu glass=%lu container=%lu", (unsigned long)b.root.constraints.count,
        (unsigned long)b.backdrop.constraints.count, (unsigned long)b.glass.constraints.count,
        (unsigned long)b.glassContainer.constraints.count);
    dump_layers(b.panel.contentView.superview.layer ?: b.root.layer, 0, @"frame-view");
    sample_bar(b, @"initial", NO);

    // Frame sync without Auto Layout: widen the glass by 10 pt, move the red square.
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    b.glass.frame = NSMakeRect(120, 4, 210, 32);
    b.redGlass.frame = CGRectMake(160, 8, 40, 24);
    [CATransaction commit];
    spin(0.3);
    check(NSEqualRects(b.glass.frame, NSMakeRect(120, 4, 210, 32)), @"glass.set_frame_kept", rect_str(b.glass.frame));
    sample_bar(b, @"resized", YES);

    // Reduce Transparency is read here only; it is not changed.
    say(@"glass reduce_transparency=%d low_power=%d", NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency,
        NSProcessInfo.processInfo.isLowPowerModeEnabled);
    close_bar(b);
}

// ---------------------------------------------------------------------------------
// click

static pid_t fixture_pid;
static NSTask *fixture_task;
static NSFileHandle *fixture_in;
static CGPoint saved_cursor;

// The owner pid of the frontmost on-screen window containing `p` (CG global).
static pid_t owner_at(CGPoint p, NSString **name) {
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
                                                 kCGNullWindowID);
    pid_t pid = -1;
    for (NSDictionary *w in (__bridge NSArray *)list) {
        CGRect r;
        if (!CGRectMakeWithDictionaryRepresentation((CFDictionaryRef)w[(id)kCGWindowBounds], &r)) continue;
        if ([w[(id)kCGWindowAlpha] doubleValue] <= 0) continue;
        if (!CGRectContainsPoint(r, p)) continue;
        pid = [w[(id)kCGWindowOwnerPID] intValue];
        if (name) *name = [NSString stringWithFormat:@"%@ layer=%@", w[(id)kCGWindowOwnerName], w[(id)kCGWindowLayer]];
        break;
    }
    CFRelease(list);
    return pid;
}

static BOOL safe_to_click(CGPoint p) {
    NSString *name = @"-";
    pid_t pid = owner_at(p, &name);
    BOOL ok = pid == getpid() || (fixture_pid > 0 && pid == fixture_pid);
    if (!ok) say(@"click REFUSED at %g,%g: frontmost window there is pid %d (%@)", p.x, p.y, pid, name);
    return ok;
}

static void post_mouse(CGEventType type, CGPoint p, CGMouseButton btn) {
    CGEventRef e = CGEventCreateMouseEvent(NULL, type, p, btn);
    CGEventPost(kCGHIDEventTap, e);
    CFRelease(e);
}

static BOOL click(CGPoint p, BOOL right) {
    if (!safe_to_click(p)) return NO;
    post_mouse(kCGEventMouseMoved, p, kCGMouseButtonLeft);
    spin(0.05);
    post_mouse(right ? kCGEventRightMouseDown : kCGEventLeftMouseDown, p, right ? kCGMouseButtonRight : kCGMouseButtonLeft);
    spin(0.05);
    post_mouse(right ? kCGEventRightMouseUp : kCGEventLeftMouseUp, p, right ? kCGMouseButtonRight : kCGMouseButtonLeft);
    spin(0.3);
    return YES;
}

static pid_t frontmost(void) { return NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier; }

static void stop_fixture(void) {
    if (!fixture_task) return;
    @try {
        [fixture_in writeData:[@"quit\n" dataUsingEncoding:NSUTF8StringEncoding]];
    } @catch (NSException *e) {
        (void)e;
    }
    for (int i = 0; i < 30 && fixture_task.running; i++) spin(0.1);
    if (fixture_task.running) {
        kill(fixture_task.processIdentifier, SIGKILL);
        say(@"fixture killed");
    }
    say(@"fixture stopped running=%d", fixture_task.running);
    fixture_task = nil;
    fixture_pid = 0;
}

static void restore_cursor(void) {
    CGWarpMouseCursorPosition(saved_cursor);
    CGAssociateMouseAndMouseCursorPosition(true);
}

// Fixture window bounds (CG global) of its first on-screen window, or CGRectNull.
static CGRect fixture_window(void) {
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    CGRect out = CGRectNull;
    for (NSDictionary *w in (__bridge NSArray *)list) {
        if ([w[(id)kCGWindowOwnerPID] intValue] != fixture_pid || [w[(id)kCGWindowLayer] intValue] != 0) continue;
        CGRectMakeWithDictionaryRepresentation((CFDictionaryRef)w[(id)kCGWindowBounds], &out);
        break;
    }
    CFRelease(list);
    return out;
}

static BOOL start_fixture(void) {
    if (!fixture_path || ![NSFileManager.defaultManager isExecutableFileAtPath:fixture_path]) {
        say(@"click skipped: fixture binary not found (%@); build it with tools/fixture/build.sh", fixture_path);
        return NO;
    }
    fixture_task = [NSTask new];
    fixture_task.executableURL = [NSURL fileURLWithPath:fixture_path];
    fixture_task.arguments = @[ @"--scenario", @"commands" ];
    NSPipe *in = [NSPipe pipe];
    fixture_task.standardInput = in;
    fixture_task.standardOutput = [NSFileHandle fileHandleWithNullDevice];
    fixture_in = in.fileHandleForWriting;
    NSError *err;
    if (![fixture_task launchAndReturnError:&err]) {
        say(@"fixture launch failed %@", err);
        return NO;
    }
    fixture_pid = fixture_task.processIdentifier;
    spin(1.0);
    // A fixed-size window (meguriwm floats those) 160 pt below the bar.
    CGRect bar = to_cg(bar_frame());
    NSString *cmd = [NSString stringWithFormat:@"open-fixed probe %g %g 400 200\n", bar.origin.x + 100,
                                               CGRectGetMaxY(bar) + 160];
    [fixture_in writeData:[cmd dataUsingEncoding:NSUTF8StringEncoding]];
    for (int i = 0; i < 30 && CGRectIsNull(fixture_window()); i++) spin(0.1);
    CGRect fw = fixture_window();
    say(@"fixture pid=%d window=%@", fixture_pid, rect_str(fw));
    if (CGRectIsNull(fw)) return NO;
    spin(0.5);
    fw = fixture_window();
    NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:fixture_pid];
    [app activateWithOptions:NSApplicationActivateAllWindows];
    spin(0.5);
    if (frontmost() != fixture_pid) {
        // Cooperative activation refused it; click the fixture's own window instead.
        CGPoint c = CGPointMake(CGRectGetMidX(fw), CGRectGetMidY(fw));
        say(@"fixture activate refused (frontmost=%d); clicking its window at %g,%g", frontmost(), c.x, c.y);
        click(c, NO);
        spin(0.3);
    }
    say(@"fixture frontmost=%d (fixture %d)", frontmost(), fixture_pid);
    return frontmost() == fixture_pid;
}

static CGPoint bar_point(Bar *b, CGFloat lx, CGFloat ly) {
    CGRect r = to_cg(b.panel.frame);
    return CGPointMake(r.origin.x + lx, r.origin.y + ly);
}

// A control variant departs from the design on purpose: its results are printed as
// `observe` lines, not checks.
static void verdict(BOOL control, BOOL ok, NSString *name) {
    if (control) say(@"observe %@ %s", name, ok ? "yes" : "no");
    else check(ok, name, nil);
}

static void click_variant(NSString *name, PanelOpts o, BOOL control) {
    Bar *b = make_bar(o);
    show_bar(b);
    say(@"click %@ mask_at_init=%d set_ignores=%d hit_self=%d styleMask=0x%lx ignoresMouseEvents=%d", name,
        o.mask_at_init, o.set_ignores, o.hit_self, (unsigned long)b.panel.styleMask, b.panel.ignoresMouseEvents);
    struct { const char *what; CGFloat x, y; } pts[] = {
        {"opaque_content", 50, 5}, {"transparent_under_content_col", 50, 30}, {"glass", 135, 20},
        {"blur", 440, 20}, {"transparent", 740, 20},
    };
    for (size_t i = 0; i < sizeof pts / sizeof pts[0]; i++) {
        if (frontmost() != fixture_pid) {
            verdict(control, NO, [NSString stringWithFormat:@"click.%@.precondition_fixture_frontmost", name]);
            break;
        }
        [b.root.log removeAllObjects];
        b.catcherView.downs = 0;
        b.content.downs = 0;
        NSUInteger fm_root = b.root.firstMouseAsked, fm_content = b.content.firstMouseAsked;
        NSPoint local = NSMakePoint(pts[i].x, BAR_H - pts[i].y); // frame view coords, y up
        NSView *hit = [b.panel.contentView.superview hitTest:local];
        CGPoint p = bar_point(b, pts[i].x, pts[i].y);
        if (!click(p, NO)) {
            check(NO, [NSString stringWithFormat:@"click.%@.%s", name, pts[i].what], @"refused (not our window)");
            continue;
        }
        BOOL down = NO;
        for (NSString *l in b.root.log) down |= [l hasPrefix:@"down"];
        BOOL focus_kept = frontmost() == fixture_pid && !NSApp.isActive && !b.panel.isKeyWindow;
        NSString *detail = [NSString stringWithFormat:
            @"hit=%@ root_log=[%@] content_down=%lu catcher_down=%lu firstMouse(root+%lu content+%lu) frontmost=%d "
            @"probe_active=%d panel_key=%d",
            NSStringFromClass(hit.class), [b.root.log componentsJoinedByString:@"; "], (unsigned long)b.content.downs,
            (unsigned long)b.catcherView.downs, (unsigned long)(b.root.firstMouseAsked - fm_root),
            (unsigned long)(b.content.firstMouseAsked - fm_content), frontmost(), NSApp.isActive, b.panel.isKeyWindow];
        say(@"click %@ %s %@", name, pts[i].what, detail);
        verdict(control, down, [NSString stringWithFormat:@"click.%@.%s.root_mouse_down", name, pts[i].what]);
        verdict(control, focus_kept, [NSString stringWithFormat:@"click.%@.%s.focus_kept", name, pts[i].what]);
    }
    if ([name isEqualToString:@"design"] && frontmost() == fixture_pid) {
        // Hover, right click and scroll on the non-key panel.
        [b.root.log removeAllObjects];
        b.root.moved = 0;
        for (CGFloat x = 20; x <= 780; x += 40) {
            CGPoint p = bar_point(b, x, 20);
            if (!safe_to_click(p)) break;
            post_mouse(kCGEventMouseMoved, p, kCGMouseButtonLeft);
            spin(0.03);
        }
        // Out of the bar (onto the fixture window, which is ours to touch).
        CGRect fw = fixture_window();
        post_mouse(kCGEventMouseMoved, CGPointMake(CGRectGetMidX(fw), CGRectGetMidY(fw)), kCGMouseButtonLeft);
        spin(0.3);
        check(b.root.moved > 5, @"click.design.hover_moved", [NSString stringWithFormat:@"mouseMoved=%lu log=[%@]",
                                                                                         (unsigned long)b.root.moved,
                                                                                         [b.root.log componentsJoinedByString:@"; "]]);
        [b.root.log removeAllObjects];
        click(bar_point(b, 440, 20), YES);
        BOOL rdown = NO;
        for (NSString *l in b.root.log) rdown |= [l hasPrefix:@"rdown"];
        check(rdown, @"click.design.right_mouse_down", [b.root.log componentsJoinedByString:@"; "]);
        [b.root.log removeAllObjects];
        CGPoint sp = bar_point(b, 440, 20);
        if (safe_to_click(sp)) {
            post_mouse(kCGEventMouseMoved, sp, kCGMouseButtonLeft);
            spin(0.05);
            CGEventRef s = CGEventCreateScrollWheelEvent(NULL, kCGScrollEventUnitPixel, 1, -30);
            CGEventSetLocation(s, sp);
            CGEventPost(kCGHIDEventTap, s);
            CFRelease(s);
            spin(0.3);
        }
        BOOL got = NO;
        for (NSString *l in b.root.log) got |= [l hasPrefix:@"scroll"];
        check(got, @"click.design.scroll", [b.root.log componentsJoinedByString:@"; "]);
        check(frontmost() == fixture_pid && !NSApp.isActive, @"click.design.extras_focus_kept",
              [NSString stringWithFormat:@"frontmost=%d", frontmost()]);
    }
    close_bar(b);
    spin(0.2);
}

static void cmd_click(void) {
    say(@"click permissions post_event=%d screen_capture=%d", CGPreflightPostEventAccess(), CGPreflightScreenCaptureAccess());
    if (!CGPreflightPostEventAccess()) {
        say(@"click skipped: no permission to post events (not requested)");
        return;
    }
    CGEventRef now = CGEventCreate(NULL);
    saved_cursor = CGEventGetLocation(now);
    CFRelease(now);
    if (!start_fixture()) {
        check(NO, @"click.fixture_frontmost", @"could not make the fixture frontmost");
        stop_fixture();
        restore_cursor();
        return;
    }
    click_variant(@"design", (PanelOpts){YES, YES, YES, NO, NO}, NO);
    click_variant(@"design_fullscreen_aux", (PanelOpts){YES, YES, YES, YES, NO}, NO);
    click_variant(@"default_hittest", (PanelOpts){YES, YES, NO, NO, NO}, NO);
    click_variant(@"no_first_mouse", (PanelOpts){YES, YES, YES, NO, YES}, YES);
    click_variant(@"ignores_not_set", (PanelOpts){YES, NO, YES, NO, NO}, YES);
    // Last: it activates the probe, so the fixture is no longer frontmost.
    click_variant(@"mask_after_init", (PanelOpts){NO, YES, YES, NO, NO}, YES);
    stop_fixture();
    restore_cursor();
}

// ---------------------------------------------------------------------------------

static void on_signal(int sig) {
    (void)sig;
    if (fixture_pid > 0) kill(fixture_pid, SIGKILL);
    _exit(130);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 2) {
            fprintf(stderr, "usage: %s screens|behavior|occlusion|glass|click|all [--fixture PATH] [--out DIR]\n", argv[0]);
            return 2;
        }
        NSString *cmd = @(argv[1]);
        for (int i = 2; i + 1 < argc; i += 2) {
            if (!strcmp(argv[i], "--fixture")) fixture_path = @(argv[i + 1]);
            else if (!strcmp(argv[i], "--out")) out_dir = @(argv[i + 1]);
        }
        [NSFileManager.defaultManager createDirectoryAtPath:out_dir withIntermediateDirectories:YES attributes:nil error:nil];
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        spin(0.2);
        say(@"start os=%@ pid=%d active=%d", NSProcessInfo.processInfo.operatingSystemVersionString, getpid(), NSApp.isActive);
        BOOL all = [cmd isEqualToString:@"all"];
        @try {
            if (all || [cmd isEqualToString:@"screens"]) cmd_screens();
            if (all || [cmd isEqualToString:@"behavior"]) cmd_behavior();
            if (all || [cmd isEqualToString:@"occlusion"]) cmd_occlusion();
            if (all || [cmd isEqualToString:@"glass"]) cmd_glass();
            if (all || [cmd isEqualToString:@"click"]) cmd_click();
        } @catch (NSException *e) {
            check(NO, @"exception", [NSString stringWithFormat:@"%@: %@", e.name, e.reason]);
            stop_fixture();
        }
        say(@"done failures=%d", failures);
        return failures ? 1 : 0;
    }
}
