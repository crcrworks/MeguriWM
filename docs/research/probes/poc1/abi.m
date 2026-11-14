#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#include <dlfcn.h>
#include <stdio.h>
#include <sys/stat.h>
#include <mach/mach_time.h>
int main(int argc, char **argv) {
    @autoreleasepool {
        printf("AXIsProcessTrusted=%d screenCapture=%d\n", AXIsProcessTrusted(), CGPreflightScreenCaptureAccess());
        mach_timebase_info_data_t tb;mach_timebase_info(&tb);printf("mach_timebase=%u/%u ns/tick\n",tb.numer,tb.denom);
        dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW);
        for (int i=2; i<argc; ++i) {
            void *p=dlsym(RTLD_DEFAULT, argv[i]);
            printf("%s=%p\n", argv[i], p);
            if (p) { char path[2048]; snprintf(path,sizeof(path),"%s/%s.bin",argv[1],argv[i]); FILE *f=fopen(path,"wb"); if(f){fwrite(p,1,2048,f);fclose(f);} }
        }
    }
}
