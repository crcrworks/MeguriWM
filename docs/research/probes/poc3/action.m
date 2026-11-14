// Fixed test gestures only. No arbitrary key API or input logging.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#include <mach/mach_time.h>
static BOOL ours(NSRunningApplication *app) {return [app.bundleIdentifier hasPrefix:@"dev.meguri.poc3."];}
static void key(CGKeyCode code,BOOL down,CGEventFlags flags) {
    CGEventRef e=CGEventCreateKeyboardEvent(NULL,code,down);CGEventSetFlags(e,flags);CGEventPost(kCGHIDEventTap,e);CFRelease(e);
}
static void stamp(void){printf("%llu\n",mach_absolute_time());fflush(stdout);}
static id attr(AXUIElementRef element,CFStringRef name) {CFTypeRef value=NULL;AXUIElementCopyAttributeValue(element,name,&value);return CFBridgingRelease(value);}
static AXUIElementRef dock_item(AXUIElementRef root,NSURL *url,int depth) {
    if(!depth)return NULL;
    id u=attr(root,kAXURLAttribute);NSString *title=attr(root,kAXTitleAttribute);
    BOOL matchesURL=[u isKindOfClass:NSURL.class] && [[[u path] stringByResolvingSymlinksInPath] isEqual:[url.path stringByResolvingSymlinksInPath]];
    BOOL matchesName=[attr(root,kAXRoleAttribute) isEqual:@"AXDockItem"] && [title isEqual:url.lastPathComponent.stringByDeletingPathExtension];
    if(matchesURL || matchesName)return (AXUIElementRef)CFRetain(root);
    NSArray *children=attr(root,kAXChildrenAttribute);
    for(id child in children){AXUIElementRef found=dock_item((__bridge AXUIElementRef)child,url,depth-1);if(found)return found;}
    return NULL;
}
int main(int argc,char **argv) {@autoreleasepool {
    if(argc<2)return 2;NSString *mode=@(argv[1]);
    if([mode isEqual:@"front"]) {printf("%d\n",NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier);return 0;}
    if([mode isEqual:@"activate"] || [mode isEqual:@"dock"] || [mode isEqual:@"expose"]) {
        if(argc!=3)return 2;
        NSRunningApplication *app=[NSRunningApplication runningApplicationWithProcessIdentifier:atoi(argv[2])];if(!ours(app))return 3;
        if([mode isEqual:@"activate"]){stamp();BOOL ok=[app activateWithOptions:NSApplicationActivateAllWindows];
            for(int i=0;i<20 && NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier!=app.processIdentifier;i++)[NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.025]];
            return ok && NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier==app.processIdentifier?0:4;}
        pid_t pid=0;for(NSRunningApplication *a in NSWorkspace.sharedWorkspace.runningApplications)if([a.bundleIdentifier isEqual:@"com.apple.dock"])pid=a.processIdentifier;
        AXUIElementRef root=AXUIElementCreateApplication(pid),item=dock_item(root,app.bundleURL,5);CFRelease(root);if(!item)return 5;
        if([mode isEqual:@"expose"]){stamp();AXError error=AXUIElementPerformAction(item,CFSTR("AXShowExpose"));CFRelease(item);return error==kAXErrorSuccess?0:6;}
        CGPoint point;CGSize size;
        // Keep bridged values alive while extracting them.
        id pv=attr(item,kAXPositionAttribute),sv=attr(item,kAXSizeAttribute);
        if(!pv || !sv || !AXValueGetValue((__bridge AXValueRef)pv,kAXValueTypeCGPoint,&point) || !AXValueGetValue((__bridge AXValueRef)sv,kAXValueTypeCGSize,&size)){CFRelease(item);return 6;}
        point.x+=size.width/2;point.y+=size.height/2;
        CGEventRef initial=CGEventCreate(NULL);CGPoint original=CGEventGetLocation(initial);CFRelease(initial);
        CGRect display=CGDisplayBounds(CGMainDisplayID());CGPoint reveal={fmin(fmax(point.x,CGRectGetMinX(display)+1),CGRectGetMaxX(display)-1),fmin(fmax(point.y,CGRectGetMinY(display)+1),CGRectGetMaxY(display)-1)};
        CGEventRef hover=CGEventCreateMouseEvent(NULL,kCGEventMouseMoved,reveal,kCGMouseButtonLeft);CGEventPost(kCGHIDEventTap,hover);CFRelease(hover);usleep(650000);
        pv=attr(item,kAXPositionAttribute);sv=attr(item,kAXSizeAttribute);
        BOOL valid=pv && sv && AXValueGetValue((__bridge AXValueRef)pv,kAXValueTypeCGPoint,&point) && AXValueGetValue((__bridge AXValueRef)sv,kAXValueTypeCGSize,&size);CFRelease(item);
        if(!valid)return 6;point.x+=size.width/2;point.y+=size.height/2;
        if(!CGRectContainsPoint(display,point))return 8;
        stamp();CGEventRef d=CGEventCreateMouseEvent(NULL,kCGEventLeftMouseDown,point,kCGMouseButtonLeft),u=CGEventCreateMouseEvent(NULL,kCGEventLeftMouseUp,point,kCGMouseButtonLeft);
        CGEventPost(kCGHIDEventTap,d);usleep(20000);CGEventPost(kCGHIDEventTap,u);CFRelease(d);CFRelease(u);usleep(100000);CGWarpMouseCursorPosition(original);return 0;
    }
    if(!ours(NSWorkspace.sharedWorkspace.frontmostApplication))return 7;
    if([mode isEqual:@"cmdtab"] || [mode isEqual:@"chooser"]) {
        stamp();key(55,YES,kCGEventFlagMaskCommand);key(48,YES,kCGEventFlagMaskCommand);key(48,NO,kCGEventFlagMaskCommand);
        if([mode isEqual:@"chooser"] && argc==3) {
            usleep(350000);NSTask *task=[NSTask new];task.executableURL=[NSURL fileURLWithPath:@"/usr/sbin/screencapture"];task.arguments=@[@"-x",@(argv[2])];[task launchAndReturnError:nil];[task waitUntilExit];
        }
        key(55,NO,0);return 0;
    }
    if([mode isEqual:@"mc"]) {
        stamp();NSTask *task=[NSTask new];task.executableURL=[NSURL fileURLWithPath:@"/usr/bin/open"];task.arguments=@[@"-a",@"/System/Applications/Mission Control.app"];[task launchAndReturnError:nil];[task waitUntilExit];return task.terminationStatus;
    }
    if([mode isEqual:@"click-fixture"]) {
        CGPoint point={280,280};stamp();CGEventRef initial=CGEventCreate(NULL);CGPoint original=CGEventGetLocation(initial);CFRelease(initial);
        CGEventRef d=CGEventCreateMouseEvent(NULL,kCGEventLeftMouseDown,point,kCGMouseButtonLeft),u=CGEventCreateMouseEvent(NULL,kCGEventLeftMouseUp,point,kCGMouseButtonLeft);CGEventPost(kCGHIDEventTap,d);usleep(20000);CGEventPost(kCGHIDEventTap,u);CFRelease(d);CFRelease(u);usleep(100000);CGWarpMouseCursorPosition(original);return 0;
    }
    return 2;
}}
