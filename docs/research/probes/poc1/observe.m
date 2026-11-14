#import "sky.h"
#import <ApplicationServices/ApplicationServices.h>
extern CFArrayRef SLSCopySpacesForWindows(int,int,CFArrayRef);
extern CFArrayRef SLSCopyManagedDisplaySpaces(int);
int main(int argc,char **argv) {
    @autoreleasepool { @try {
        if(argc>=4 && !strcmp(argv[1],"click")) {
            CGEventRef initial=CGEventCreate(NULL);CGPoint orig=CGEventGetLocation(initial);CFRelease(initial);
            CGPoint p={atof(argv[2]),atof(argv[3])};
            CGEventRef d=CGEventCreateMouseEvent(NULL,kCGEventLeftMouseDown,p,kCGMouseButtonLeft),u=CGEventCreateMouseEvent(NULL,kCGEventLeftMouseUp,p,kCGMouseButtonLeft);
            CGEventPost(kCGHIDEventTap,d);usleep(30000);CGEventPost(kCGHIDEventTap,u);CFRelease(d);CFRelease(u);CGWarpMouseCursorPosition(orig);return 0;
        }
        int pid=argc>1?atoi(argv[1]):0;
        NSArray *all=CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly|kCGWindowListExcludeDesktopElements,kCGNullWindowID));
        NSMutableArray *out=[NSMutableArray array];int z=0;
        for(NSDictionary *w in all) {
            if([w[(id)kCGWindowOwnerPID] intValue]==pid) {
                NSNumber *wid=w[(id)kCGWindowNumber];NSArray *spaces=CFBridgingRelease(SLSCopySpacesForWindows(SLSMainConnectionID(),7,(__bridge CFArrayRef)@[wid]));
                [out addObject:@{@"wid":wid,@"z":@(z),@"alpha":w[(id)kCGWindowAlpha],@"level":w[(id)kCGWindowLayer],@"bounds":w[(id)kCGWindowBounds],@"spaces":spaces?:@[]}];
            } z++;
        }
        id managed=CFBridgingRelease(SLSCopyManagedDisplaySpaces(SLSMainConnectionID()));
        NSData *json=[NSJSONSerialization dataWithJSONObject:@{@"windows":out,@"managed":managed?:@[]} options:NSJSONWritingPrettyPrinted error:nil];fwrite(json.bytes,1,json.length,stdout);
    } @catch(NSException *e){NSLog(@"observe: %@",e);return 1;} }
}
