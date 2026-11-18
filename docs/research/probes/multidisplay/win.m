// win info <wid>            : frame, onscreen, spaces, display under centre
// win wids <pid>            : window ids of pid
// win ax <pid> <x> <y>      : AX set position of pid's first window, time it
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#include <time.h>
extern int SLSMainConnectionID(void);
extern CFArrayRef SLSCopySpacesForWindows(int cid, int mask, CFArrayRef wids);
extern CFStringRef SLSCopyManagedDisplayForWindow(int cid, uint32_t wid);
static double now(){return clock_gettime_nsec_np(CLOCK_UPTIME_RAW)/1e6;}
int main(int c,char**v){@autoreleasepool{
  int cid=SLSMainConnectionID(); NSString*cmd=@(v[1]);
  if([cmd isEqual:@"wids"]){ NSArray*l=(__bridge_transfer NSArray*)CGWindowListCopyWindowInfo(kCGWindowListOptionAll,0);
    for(NSDictionary*d in l) if([d[@"kCGWindowOwnerPID"] intValue]==atoi(v[2]) && [d[@"kCGWindowLayer"] intValue]==0) printf("%d\n",[d[@"kCGWindowNumber"] intValue]); return 0;}
  if([cmd isEqual:@"info"]){ uint32_t w=atoi(v[2]);
    NSArray*l=(__bridge_transfer NSArray*)CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow,w);
    NSDictionary*d=l.firstObject; NSDictionary*b=d[@"kCGWindowBounds"];
    NSArray*sp=(__bridge_transfer NSArray*)SLSCopySpacesForWindows(cid,7,(__bridge CFArrayRef)@[@(w)]);
    NSString*md=(__bridge_transfer NSString*)SLSCopyManagedDisplayForWindow(cid,w);
    printf("wid=%u frame=(%s,%s %sx%s) onscreen=%d spaces=%s display=%s\n",w,[[b[@"X"] description]UTF8String],[[b[@"Y"] description]UTF8String],[[b[@"Width"] description]UTF8String],[[b[@"Height"] description]UTF8String],[d[@"kCGWindowIsOnscreen"] intValue],[[sp componentsJoinedByString:@","] UTF8String],md?[md UTF8String]:"-"); return 0;}
  if([cmd isEqual:@"ax"]){ AXUIElementRef app=AXUIElementCreateApplication(atoi(v[2])); CFArrayRef ws=NULL;
    AXUIElementCopyAttributeValue(app,kAXWindowsAttribute,(CFTypeRef*)&ws);
    AXUIElementRef w=(AXUIElementRef)CFArrayGetValueAtIndex(ws,0); CGPoint p=CGPointMake(atof(v[3]),atof(v[4]));
    AXValueRef val=AXValueCreate(kAXValueCGPointType,&p); double t=now();
    AXError e=AXUIElementSetAttributeValue(w,kAXPositionAttribute,val); printf("ax set err=%d took=%.3fms\n",e,now()-t); return 0;}
}}
