// PoC 4: drive the frame callback from NSScreen's CADisplayLink on a dedicated
// (non-main) thread's run loop, at a chosen QoS class. The main thread only runs
// the NSApplication run loop, as MeguriWM's main thread would.
#import <Cocoa/Cocoa.h>
#import <QuartzCore/QuartzCore.h>
#include <pthread.h>

typedef void (*FrameCallback)(void *, double, double, double);

@interface ThreadFrameDriver : NSObject
@property FrameCallback callback;
@property void *context;
@property double start, seconds;
@property volatile BOOL done;
@end
@implementation ThreadFrameDriver
- (void)tick:(CADisplayLink *)link {
    @try {
        if (!self.start) self.start = CACurrentMediaTime();
        if (CACurrentMediaTime() - self.start >= self.seconds) { self.done = YES; [link invalidate]; CFRunLoopStop(CFRunLoopGetCurrent()); return; }
        self.callback(self.context, link.timestamp, link.targetTimestamp, CACurrentMediaTime());
    } @catch (NSException *e) { NSLog(@"displayLink thread: %@", e); self.done = YES; }
}
@end

int poc_run_displaylink_thread(double seconds, FrameCallback callback, void *context, int qos) {
    @autoreleasepool { @try {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        [NSApp finishLaunching];
        ThreadFrameDriver *d = [ThreadFrameDriver new];
        d.callback = callback; d.context = context; d.seconds = seconds;
        NSScreen *screen = NSScreen.mainScreen;
        __block int result = 0;
        NSThread *t = [[NSThread alloc] initWithBlock:^{
            @autoreleasepool {
                pthread_set_qos_class_self_np((qos_class_t)qos, 0);
                CADisplayLink *link = [screen displayLinkWithTarget:d selector:@selector(tick:)];
                link.preferredFrameRateRange = CAFrameRateRangeMake(144, 144, 144);
                [link addToRunLoop:NSRunLoop.currentRunLoop forMode:NSRunLoopCommonModes];
                while (!d.done) [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.05]];
                [link invalidate];
            }
        }];
        t.name = @"meguri-core";
        [t start];
        fprintf(stderr, "displaylink on thread qos=0x%x screenMaximumFPS=%ld\n", qos, (long)screen.maximumFramesPerSecond);
        while (!d.done) [NSRunLoop.mainRunLoop runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.05]];
        while (!t.finished) usleep(1000);
        return result;
    } @catch (NSException *e) { NSLog(@"displayLink thread main: %@", e); return -1; } }
}
