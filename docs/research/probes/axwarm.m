// Read-only: warm AX latency (reuse element refs, repeat reads). No writes.
#import <Cocoa/Cocoa.h>
#include <mach/mach_time.h>
static double ms(uint64_t t){static mach_timebase_info_data_t tb; if(!tb.denom) mach_timebase_info(&tb); return (double)t*tb.numer/tb.denom/1e6;}
int main(void){ @autoreleasepool {
  for (NSRunningApplication *a in [[NSWorkspace sharedWorkspace] runningApplications]) {
    if (a.activationPolicy != NSApplicationActivationPolicyRegular) continue;
    AXUIElementRef app = AXUIElementCreateApplication(a.processIdentifier);
    AXUIElementSetMessagingTimeout(app, 0.5);
    CFArrayRef ws = NULL; uint64_t t0 = mach_absolute_time();
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, (CFTypeRef*)&ws);
    double cold = ms(mach_absolute_time()-t0);
    CFIndex n = ws ? CFArrayGetCount(ws) : 0;
    double warm_list=0, warm_pos=0; const int R=20;
    for (int r=0;r<R;++r){ CFArrayRef w2=NULL; t0=mach_absolute_time(); AXUIElementCopyAttributeValue(app, kAXWindowsAttribute,(CFTypeRef*)&w2); warm_list+=ms(mach_absolute_time()-t0); if(w2) CFRelease(w2);
      for (CFIndex i=0;i<n;++i){ CFTypeRef p=NULL; t0=mach_absolute_time(); AXUIElementCopyAttributeValue((AXUIElementRef)CFArrayGetValueAtIndex(ws,i), kAXPositionAttribute,&p); warm_pos+=ms(mach_absolute_time()-t0); if(p) CFRelease(p);} }
    printf("%-22s wins=%ld cold_list=%.2fms warm_list=%.3fms warm_pos=%.3fms/win\n", a.localizedName.UTF8String, (long)n, cold, warm_list/R, n? warm_pos/R/n : 0);
    if (ws) CFRelease(ws); CFRelease(app);
  }
}}
