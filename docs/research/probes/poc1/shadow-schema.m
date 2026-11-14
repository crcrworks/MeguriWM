// Observe dictionaries AppKit sends for our own disposable test windows.
// Schema-only: intentionally suppress these setters; never inject this into Dock.
#import "sky.h"
#include <dlfcn.h>
static void own_shadow(uint32_t w,CFDictionaryRef d) {
    @try { fprintf(stderr,"SLSWindowSetShadowProperties wid=%u\n",w);CFShow(d); }
    @catch(NSException *e){NSLog(@"shadow schema: %@",e);}
}
static void tx_shadow(CFTypeRef t,uint32_t w,CFDictionaryRef d) {
    @try { fprintf(stderr,"SLSTransactionSetWindowShadowProperties wid=%u\n",w);CFShow(d); }
    @catch(NSException *e){NSLog(@"shadow schema: %@",e);}
}
extern void SLSWindowSetShadowProperties(uint32_t,CFDictionaryRef);
__attribute__((used,section("__DATA,__interpose"))) static struct {const void *replacement,*original;} pairs[]={
    {(const void*)own_shadow,(const void*)SLSWindowSetShadowProperties},
    {(const void*)tx_shadow,(const void*)SLSTransactionSetWindowShadowProperties}
};
