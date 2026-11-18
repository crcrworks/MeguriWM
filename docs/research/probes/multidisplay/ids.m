#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
extern int SLSMainConnectionID(void);
extern CFArrayRef SLSCopyManagedDisplaySpaces(int cid);
extern CFStringRef SLSCopyActiveMenuBarDisplayIdentifier(int cid);
extern CFUUIDRef CGDisplayCreateUUIDFromDisplayID(uint32_t);
int main(void){@autoreleasepool{
  [NSApplication sharedApplication];
  uint32_t ids[16],n=0; CGGetActiveDisplayList(16,ids,&n);
  printf("main display id=%u\n", CGMainDisplayID());
  for(uint32_t i=0;i<n;i++){ uint32_t d=ids[i]; CGRect b=CGDisplayBounds(d);
    CFUUIDRef u=CGDisplayCreateUUIDFromDisplayID(d); CFStringRef us=u?CFUUIDCreateString(NULL,u):NULL;
    CGDisplayModeRef m=CGDisplayCopyDisplayMode(d);
    printf("display id=%u uuid=%s builtin=%d unit=%u vendor=%u model=%u serial=%u bounds=(%.0f,%.0f %.0fx%.0f) hz=%.2f\n",d,
      us?[(__bridge NSString*)us UTF8String]:"-",CGDisplayIsBuiltin(d),CGDisplayUnitNumber(d),CGDisplayVendorNumber(d),CGDisplayModelNumber(d),CGDisplaySerialNumber(d),
      b.origin.x,b.origin.y,b.size.width,b.size.height,m?CGDisplayModeGetRefreshRate(m):0);
  }
  for(NSScreen*s in NSScreen.screens) printf("NSScreen %s frame=%s visible=%s id=%s\n",[s.localizedName UTF8String],[NSStringFromRect(s.frame) UTF8String],[NSStringFromRect(s.visibleFrame) UTF8String],[[s.deviceDescription[@"NSScreenNumber"] description] UTF8String]);
  int cid=SLSMainConnectionID();
  printf("menubar display=%s\n",[(__bridge_transfer NSString*)SLSCopyActiveMenuBarDisplayIdentifier(cid) UTF8String]);
  NSArray*a=(__bridge_transfer NSArray*)SLSCopyManagedDisplaySpaces(cid);
  for(NSDictionary*d in a){ printf("managed display=%s current=%s\n",[d[@"Display Identifier"] UTF8String],[[d[@"Current Space"][@"ManagedSpaceID"] description] UTF8String]);
    for(NSDictionary*s in d[@"Spaces"]) printf("   space id=%s type=%s uuid=%s\n",[[s[@"ManagedSpaceID"] description] UTF8String],[[s[@"type"] description] UTF8String],[[s[@"uuid"] description] UTF8String]);}
}}
