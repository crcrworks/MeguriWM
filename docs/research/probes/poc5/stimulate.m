// Three fixed binds and one fixed non-bind; refuses other foreground apps.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#define COOKIE 0x4d475035
int main(int argc,char **argv){@autoreleasepool {
    if(argc!=3)return 2;
    pid_t pid=atoi(argv[1]);int count=atoi(argv[2]);
    NSRunningApplication *app=NSWorkspace.sharedWorkspace.frontmostApplication;
    if(app.processIdentifier!=pid || ![app.bundleIdentifier isEqual:@"dev.meguri.poc5.fixture"])return 3;
    if(IsSecureEventInputEnabled())return 4;
    CGKeyCode codes[]={38,40,37,0};
    CGEventFlags mods=kCGEventFlagMaskControl|kCGEventFlagMaskAlternate|kCGEventFlagMaskCommand;
    for(int i=0;i<count;i++) {
        if(IsSecureEventInputEnabled() || NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier!=pid)return 5;
        CGKeyCode code=codes[i%4];
        for(int down=1;down>=0;down--) {
            CGEventRef e=CGEventCreateKeyboardEvent(NULL,code,down);CGEventSetFlags(e,mods);
            CGEventSetIntegerValueField(e,kCGEventSourceUserData,COOKIE);
            CGEventSetIntegerValueField(e,kCGKeyboardEventAutorepeat,(i%5)==0);
            CGEventPost(kCGSessionEventTap,e);CFRelease(e);
        }
        usleep(4000);
    }
    return 0;
}}
