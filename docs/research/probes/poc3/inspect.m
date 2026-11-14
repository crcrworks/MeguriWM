#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
static id attr(AXUIElementRef e,CFStringRef a){CFTypeRef v=NULL;AXUIElementCopyAttributeValue(e,a,&v);return CFBridgingRelease(v);}
static void walk(AXUIElementRef e,int depth){
    if(!depth)return;
    NSString *title=attr(e,kAXTitleAttribute);
    if([title isKindOfClass:NSString.class] && [title containsString:@"MeguriP3"]){
        CFArrayRef names=NULL;AXUIElementCopyActionNames(e,&names);
        NSLog(@"fixture item title=%@ role=%@ URL=%@ actions=%@",title,attr(e,kAXRoleAttribute),attr(e,kAXURLAttribute),CFBridgingRelease(names));
    }
    for(id child in attr(e,kAXChildrenAttribute))walk((__bridge AXUIElementRef)child,depth-1);
}
int main(){@autoreleasepool {for(NSRunningApplication *a in NSWorkspace.sharedWorkspace.runningApplications)if([a.bundleIdentifier isEqual:@"com.apple.dock"]){AXUIElementRef e=AXUIElementCreateApplication(a.processIdentifier);walk(e,8);CFRelease(e);}}}
