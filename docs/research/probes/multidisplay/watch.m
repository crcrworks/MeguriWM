#import <Cocoa/Cocoa.h>
#include <time.h>
extern int SLSMainConnectionID(void);
extern CFArrayRef SLSCopyManagedDisplaySpaces(int cid);
extern CFArrayRef SLSCopySpacesForWindows(int cid, int mask, CFArrayRef wids);
extern CFUUIDRef CGDisplayCreateUUIDFromDisplayID(uint32_t);
static double up(){return clock_gettime_nsec_np(CLOCK_UPTIME_RAW)/1e9;}
static NSString*state(int cid,uint32_t w){ NSMutableString*s=[NSMutableString string];
  uint32_t ids[16],n=0; CGGetOnlineDisplayList(16,ids,&n);
  for(uint32_t i=0;i<n;i++){uint32_t d=ids[i]; CFUUIDRef u=CGDisplayCreateUUIDFromDisplayID(d); NSString*us=u?(__bridge_transfer NSString*)CFUUIDCreateString(NULL,u):@"-"; if(u)CFRelease(u);
    CGRect b=CGDisplayBounds(d); [s appendFormat:@"  display id=%u uuid=%@ builtin=%d active=%d bounds=(%.0f,%.0f %.0fx%.0f)\n",d,us,CGDisplayIsBuiltin(d),CGDisplayIsActive(d),b.origin.x,b.origin.y,b.size.width,b.size.height];}
  for(NSDictionary*d in (__bridge_transfer NSArray*)SLSCopyManagedDisplaySpaces(cid)){ NSMutableArray*ids=[NSMutableArray array]; for(NSDictionary*x in d[@"Spaces"])[ids addObject:x[@"ManagedSpaceID"]];
    [s appendFormat:@"  managed %@ current=%@ spaces=%@\n",d[@"Display Identifier"],d[@"Current Space"][@"ManagedSpaceID"],[ids componentsJoinedByString:@","]];}
  NSDictionary*wi=((__bridge_transfer NSArray*)CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow,w)).firstObject; NSDictionary*b=wi[@"kCGWindowBounds"];
  NSArray*sp=(__bridge_transfer NSArray*)SLSCopySpacesForWindows(cid,7,(__bridge CFArrayRef)@[@(w)]);
  [s appendFormat:@"  window %u at %@,%@ onscreen=%@ spaces=%@\n",w,b[@"X"],b[@"Y"],wi[@"kCGWindowIsOnscreen"],[sp componentsJoinedByString:@","]]; return s;}
int main(int c,char**v){@autoreleasepool{ int cid=SLSMainConnectionID(); uint32_t w=atoi(v[1]); NSString*last=nil; double end=up()+atof(v[2]);
  while(up()<end){ NSString*s=state(cid,w); if(![s isEqual:last]){printf("@%.3f\n%s",up(),s.UTF8String);fflush(stdout);last=s;} usleep(100000);} }}
