// Holds a CGVirtualDisplay until the test runner closes stdin.
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

// CoreGraphics exposes these Objective-C classes without SDK declarations.
// https://chromium.googlesource.com/chromium/src/+/HEAD/ui/display/mac/test/virtual_display_util_mac.mm
@interface CGVirtualDisplayDescriptor : NSObject
@property(nonatomic) unsigned int vendorID;
@property(nonatomic) unsigned int productID;
@property(nonatomic) unsigned int serialNum;
@property(nonatomic) unsigned int serialNumber;
@property(nonatomic) unsigned int maxPixelsWide;
@property(nonatomic) unsigned int maxPixelsHigh;
@property(nonatomic) CGSize sizeInMillimeters;
@property(nonatomic) CGPoint redPrimary;
@property(nonatomic) CGPoint greenPrimary;
@property(nonatomic) CGPoint bluePrimary;
@property(nonatomic) CGPoint whitePoint;
@property(nonatomic, copy) NSString *name;
@property(nonatomic, strong) dispatch_queue_t queue;
@end

@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)width
                       height:(unsigned int)height
                  refreshRate:(double)refreshRate;
@end

@interface CGVirtualDisplaySettings : NSObject
@property(nonatomic, copy) NSArray<CGVirtualDisplayMode *> *modes;
@end

@interface CGVirtualDisplay : NSObject
@property(nonatomic, readonly) CGDirectDisplayID displayID;
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)descriptor;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)settings;
@end

static CGVirtualDisplay *create_display(unsigned int width, unsigned int height) {
    CGVirtualDisplayDescriptor *descriptor = [NSClassFromString(@"CGVirtualDisplayDescriptor") new];
    Class display_class = NSClassFromString(@"CGVirtualDisplay");
    Class mode_class = NSClassFromString(@"CGVirtualDisplayMode");
    CGVirtualDisplaySettings *settings = [NSClassFromString(@"CGVirtualDisplaySettings") new];
    if (!descriptor || !display_class || !mode_class || !settings) {
        fputs("CGVirtualDisplay classes are unavailable on this macOS version\n", stderr);
        return nil;
    }

    descriptor.name = @"MeguriWM Test Display";
    descriptor.queue = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
    descriptor.vendorID = 0x4d57;
    descriptor.productID = 1;
    descriptor.serialNumber = (unsigned int)getpid();
    descriptor.serialNum = descriptor.serialNumber;
    descriptor.maxPixelsWide = width;
    descriptor.maxPixelsHigh = height;
    descriptor.sizeInMillimeters = CGSizeMake(width * 0.264, height * 0.264);
    descriptor.redPrimary = CGPointMake(0.64, 0.33);
    descriptor.greenPrimary = CGPointMake(0.30, 0.60);
    descriptor.bluePrimary = CGPointMake(0.15, 0.06);
    descriptor.whitePoint = CGPointMake(0.3127, 0.3290);

    CGVirtualDisplay *display = [[display_class alloc] initWithDescriptor:descriptor];
    if (!display) {
        fputs("CGVirtualDisplay creation failed; run in a logged-in macOS GUI session\n", stderr);
        return nil;
    }
    CGVirtualDisplayMode *mode = [[mode_class alloc] initWithWidth:width
                                                            height:height
                                                       refreshRate:60.0];
    if (!mode) {
        fputs("CGVirtualDisplayMode creation failed\n", stderr);
        return nil;
    }
    settings.modes = @[ mode ];
    if (![display applySettings:settings]) {
        fputs("CGVirtualDisplay could not apply its display mode\n", stderr);
        return nil;
    }
    return display;
}

int main(int argc, char **argv) {
    // Verify removal against the online list from a fresh process.
    if (argc == 2) {
        CGDirectDisplayID display_id = (CGDirectDisplayID)strtoul(argv[1], NULL, 10);
        CGDirectDisplayID ids[32];
        uint32_t count;
        if (CGGetOnlineDisplayList(32, ids, &count) != kCGErrorSuccess) {
            return 2;
        }
        for (uint32_t i = 0; i < count; i++) {
            if (ids[i] == display_id) {
                return 1;
            }
        }
        return 0;
    }
    @autoreleasepool {
        NSDictionary *session = CFBridgingRelease(CGSessionCopyCurrentDictionary());
        if (![session[@"kCGSessionLoginDoneKey"] boolValue] ||
            [session[@"CGSSessionScreenIsLocked"] boolValue]) {
            fputs("CGVirtualDisplay requires a logged-in, unlocked macOS GUI session\n", stderr);
            return 1;
        }
        const unsigned int width = 1920, height = 1080;
        __attribute__((objc_precise_lifetime)) CGVirtualDisplay *display;
        @autoreleasepool {
            display = create_display(width, height);
        }
        if (!display) {
            return 1;
        }
        CGDirectDisplayID display_id = display.displayID;
        __block BOOL done = NO;
        dispatch_source_t input = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ, STDIN_FILENO, 0,
                                                         dispatch_get_main_queue());
        dispatch_source_set_event_handler(input, ^{
            char buffer[32];
            if (read(STDIN_FILENO, buffer, sizeof(buffer)) <= 0) {
                done = YES;
            }
        });
        dispatch_activate(input);

        double deadline = NSProcessInfo.processInfo.systemUptime + 10;
        BOOL ready = NO;
        while (!done) {
            @autoreleasepool {
                if (!ready) {
                    CGRect bounds = CGDisplayBounds(display_id);
                    if (CGDisplayIsActive(display_id) && !CGDisplayMirrorsDisplay(display_id) &&
                        bounds.size.width == width && bounds.size.height == height) {
                        ready = YES;
                        printf("%u\n", display_id);
                        fflush(stdout);
                    }
                    if (!ready && NSProcessInfo.processInfo.systemUptime >= deadline) {
                        fputs("CGVirtualDisplay did not become an active 1920x1080 screen\n",
                              stderr);
                        break;
                    }
                }
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, ready ? 1.0 : 0.05, false);
            }
        }
        dispatch_source_cancel(input);
        display = nil;
        return ready && done ? 0 : 1;
    }
}
