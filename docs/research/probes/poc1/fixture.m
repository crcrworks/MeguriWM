#import "sky.h"
#import <ApplicationServices/ApplicationServices.h>
#include <signal.h>
#include <stdio.h>
static FILE *clicks;
static volatile sig_atomic_t quitting;
@interface PocPattern : NSView
@property int index;
@end
@implementation PocPattern
- (void)drawRect:(NSRect)r {
    @try {
        [[NSColor colorWithCalibratedHue:self.index/21.0 saturation:.65 brightness:.9 alpha:1] setFill]; NSRectFill(self.bounds);
        for(int y=0;y<self.bounds.size.height;y+=24) for(int x=0;x<self.bounds.size.width;x+=24) {
            if(((x/24+y/24)&1)==0) { [[NSColor colorWithWhite:1 alpha:.22] setFill]; NSRectFill(NSMakeRect(x,y,24,24)); }
        }
        NSString *s=[NSString stringWithFormat:@"Meguri PoC %02d\nPID %d / WID %ld",self.index,getpid(),self.window.windowNumber];
        [s drawAtPoint:NSMakePoint(30,50) withAttributes:@{NSFontAttributeName:[NSFont boldSystemFontOfSize:23],NSForegroundColorAttributeName:NSColor.blackColor}];
    } @catch(NSException *e) { NSLog(@"fixture draw: %@",e); }
}
- (BOOL)acceptsFirstMouse:(NSEvent*)e { return YES; }
- (void)mouseDown:(NSEvent*)e {
    @try { fprintf(clicks,"%d,%ld,%.3f,%.3f\n",self.index,self.window.windowNumber,e.locationInWindow.x,e.locationInWindow.y); fflush(clicks); }
    @catch(NSException *e) { NSLog(@"fixture click: %@",e); }
}
@end
static void sigquit(int s) { quitting=1; }
int main(int argc,char **argv) {
    @autoreleasepool { @try {
        if(argc!=2)return 2;
        NSString *dir=@(argv[1]);
        clicks=fopen([[dir stringByAppendingPathComponent:@"clicks.csv"] fileSystemRepresentation],"w");
        NSRunningApplication *front=NSWorkspace.sharedWorkspace.frontmostApplication;
        [NSApplication sharedApplication]; [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        NSMutableArray *windows=[NSMutableArray array], *manifest=[NSMutableArray array];
        CGFloat h=NSScreen.mainScreen.frame.size.height;
        for(int i=0;i<20;i++) {
            // Two overlapping windows for input/z-order; 18 small windows in a grid.
            double x=i<2?160:720+((i-2)%6)*390, y=i<2?180:180+((i-2)/6)*350;
            NSWindow *w=[[NSWindow alloc] initWithContentRect:NSMakeRect(x,h-y-240,340,240) styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskResizable backing:NSBackingStoreBuffered defer:NO];
#ifdef POC_BORDERLESS
            if(i==1)w.styleMask=NSWindowStyleMaskBorderless;
#endif
            w.title=[NSString stringWithFormat:@"Meguri PoC %02d",i]; w.releasedWhenClosed=NO; w.tabbingMode=NSWindowTabbingModeDisallowed;
            PocPattern *view=[[PocPattern alloc]initWithFrame:NSMakeRect(0,0,340,240)]; view.index=i; w.contentView=view;
            [w orderFrontRegardless]; [windows addObject:w];
        }
        [NSApp finishLaunching]; [NSApp updateWindows];
        [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.2]];
        for(int i=0;i<20;i++) {
            NSWindow *w=windows[i]; CGRect r; CGAffineTransform t; float a=0;int level=0;uint64_t tags=0;int c=SLSMainConnectionID();
            SLSGetWindowBounds(c,(uint32_t)w.windowNumber,&r);SLSGetWindowTransform(c,(uint32_t)w.windowNumber,&t);SLSGetWindowAlpha(c,(uint32_t)w.windowNumber,&a);SLSGetWindowLevel(c,(uint32_t)w.windowNumber,&level);SLSGetWindowTags(c,(uint32_t)w.windowNumber,&tags,64);
            [manifest addObject:@{@"index":@(i),@"pid":@(getpid()),@"wid":@(w.windowNumber),@"bounds":@[@(r.origin.x),@(r.origin.y),@(r.size.width),@(r.size.height)],@"alpha":@(a),@"level":@(level),@"sublevel":@(SLSGetWindowSubLevel(c,(uint32_t)w.windowNumber)),@"tags":@(tags),@"transform":@[@(t.a),@(t.b),@(t.c),@(t.d),@(t.tx),@(t.ty)]}];
        }
        [[NSJSONSerialization dataWithJSONObject:@{@"pid":@(getpid()),@"front_pid":@(front.processIdentifier),@"windows":manifest} options:NSJSONWritingPrettyPrinted error:nil] writeToFile:[dir stringByAppendingPathComponent:@"windows.json"] atomically:YES];
        signal(SIGTERM,sigquit);signal(SIGINT,sigquit);
        while(!quitting) { @autoreleasepool { NSEvent *e=[NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate dateWithTimeIntervalSinceNow:.05] inMode:NSDefaultRunLoopMode dequeue:YES]; if(e)[NSApp sendEvent:e]; [NSApp updateWindows]; } }
        for(NSWindow *w in windows)[w close];
        [front activateWithOptions:0]; fclose(clicks);
    } @catch(NSException *e) { NSLog(@"fixture: %@",e); return 1; } }
}
