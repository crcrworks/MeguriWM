#import "sky.h"
#import <QuartzCore/QuartzCore.h>
#import <ApplicationServices/ApplicationServices.h>
#include <libproc.h>
#include <sys/resource.h>
#include <pthread.h>
#include <mach/mach_time.h>
typedef void (*FrameCallback)(void*,double,double,double);
@interface FrameDriver : NSObject
@property FrameCallback callback;
@property void *context;
@property double start, seconds;
@property BOOL done;
@end
@implementation FrameDriver
- (void)tick:(CADisplayLink*)link {
    @try {
        if(!self.start)self.start=CACurrentMediaTime();
        if(CACurrentMediaTime()-self.start>=self.seconds){self.done=YES;return;}
        self.callback(self.context,link.timestamp,link.targetTimestamp,CACurrentMediaTime());
    } @catch(NSException *e){NSLog(@"displayLink: %@",e);self.done=YES;}
}
@end
int poc_run_displaylink(double seconds,FrameCallback callback,void *context) {
    @autoreleasepool { @try {
        [NSApplication sharedApplication];[NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];[NSApp finishLaunching];
        pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE,0);
        NSScreen *screen=NSScreen.mainScreen;FrameDriver *d=[FrameDriver new];d.callback=callback;d.context=context;d.seconds=seconds;
        CADisplayLink *link=[screen displayLinkWithTarget:d selector:@selector(tick:)];
        link.preferredFrameRateRange=CAFrameRateRangeMake(144,144,144);
        fprintf(stderr,"screenMaximumFPS=%ld AX=%d displayID=%u\n",screen.maximumFramesPerSecond,AXIsProcessTrusted(),[screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue]);
        [link addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
        while(!d.done)[NSRunLoop.mainRunLoop runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.05]];
        [link invalidate];return 0;
    } @catch(NSException *e){NSLog(@"displayLink main: %@",e);return -1;} }
}
double poc_cpu_ns(int pid) {
    struct rusage_info_v4 r={0};if(proc_pid_rusage(pid,RUSAGE_INFO_V4,(rusage_info_t*)&r))return -1;
    mach_timebase_info_data_t tb;mach_timebase_info(&tb);
    return ((double)r.ri_user_time+r.ri_system_time)*tb.numer/tb.denom;
}
