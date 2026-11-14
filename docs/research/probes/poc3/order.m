// Read-only order of the explicitly named PoC app processes; no titles.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
int main(int argc,char **argv){@autoreleasepool {
    NSMutableSet *pids=[NSMutableSet set];
    for(int i=1;i<argc;i++){NSRunningApplication *a=[NSRunningApplication runningApplicationWithProcessIdentifier:atoi(argv[i])];if(![a.bundleIdentifier hasPrefix:@"dev.meguri.poc3."])return 2;[pids addObject:@(a.processIdentifier)];}
    NSArray *all=CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly,0));NSMutableArray *ids=[NSMutableArray array];
    for(NSDictionary *w in all)if([pids containsObject:w[(id)kCGWindowOwnerPID]])[ids addObject:w[(id)kCGWindowNumber]];
    NSData *d=[NSJSONSerialization dataWithJSONObject:ids options:0 error:nil];fwrite(d.bytes,1,d.length,stdout);return 0;
}}
