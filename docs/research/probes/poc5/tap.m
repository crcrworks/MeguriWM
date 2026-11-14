// Fixed binds and bounded metadata only; no key codes, text, or flags are stored.
// Recovery policy informed by glide ce1593d src/sys/event_tap.rs.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#include <mach/mach_time.h>
#include <pthread.h>
#include <stdatomic.h>
#include <signal.h>
#define LIMIT 65536
#define COOKIE 0x4d475035
// IDs 1/2/3: Ctrl+Option+Command J/K/L; 1 and 3 consume, 2 passes.
static const CGKeyCode bindings[]={38,40,37};
static const CGEventFlags mods=kCGEventFlagMaskControl|kCGEventFlagMaskAlternate|kCGEventFlagMaskCommand;
typedef struct {uint64_t ticks,ns;unsigned binding,pass,repeat,synthetic,phase;} Sample;
static Sample samples[LIMIT];static unsigned n;
static _Atomic unsigned phase,foreground,request_timeout,timeouts,userinputs,branch_checks;
static _Atomic bool quitting,ready;
static pid_t fixture_pid;
static CFMachPortRef tap;
static CFRunLoopRef input_loop;
static double tick_ns;
static volatile sig_atomic_t signal_quit,signal_user;
static unsigned hotkeys[8];
static void stop(int s){if(s==SIGUSR1)signal_user=1;else signal_quit=1;}
static CGEventRef callback(CGEventTapProxy proxy,CGEventType type,CGEventRef event,void *ctx) {
    uint64_t begin=mach_absolute_time();
    if(type==kCGEventTapDisabledByTimeout || type==kCGEventTapDisabledByUserInput) {
        if(type==kCGEventTapDisabledByTimeout)atomic_fetch_add(&timeouts,1);
        else if(ctx)atomic_fetch_add(&branch_checks,1);else atomic_fetch_add(&userinputs,1);
        CGEventTapEnable(tap,true);return event;
    }
    if(atomic_load(&foreground)!=(unsigned)fixture_pid)return event;
    bool synthetic=CGEventGetIntegerValueField(event,kCGEventSourceUserData)==COOKIE;
    
    CGKeyCode key=(CGKeyCode)CGEventGetIntegerValueField(event,kCGKeyboardEventKeycode);
    CGEventFlags flags=CGEventGetFlags(event)&(kCGEventFlagMaskControl|kCGEventFlagMaskAlternate|kCGEventFlagMaskCommand|kCGEventFlagMaskShift);
    unsigned binding=0;
    if(flags==mods)for(unsigned i=0;i<3;i++)if(key==bindings[i])binding=i+1;
    bool pass=binding==0 || binding==2;
    bool repeat=CGEventGetIntegerValueField(event,kCGKeyboardEventAutorepeat)!=0;
    uint64_t end=mach_absolute_time();
    // No event content is retained, including for non-bind passthrough.
    if(type==kCGEventKeyDown && n<LIMIT)
        samples[n++]=(Sample){begin,(end-begin)*tick_ns,binding,pass,repeat,synthetic,atomic_load(&phase)};
    // One tagged event intentionally stalls; this sleep is outside the decision timing.
    if(synthetic && binding==3 && atomic_exchange(&request_timeout,0))usleep(1200000);
    return pass?event:NULL;
}
static void *input(void *unused) {@autoreleasepool {
    pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE,0);
    input_loop=CFRunLoopGetCurrent();CFRetain(input_loop);
    tap=CGEventTapCreate(kCGSessionEventTap,kCGHeadInsertEventTap,kCGEventTapOptionDefault,
        CGEventMaskBit(kCGEventKeyDown)|CGEventMaskBit(kCGEventKeyUp),callback,NULL);
    if(!tap){atomic_store(&ready,true);return NULL;}
    CFRunLoopSourceRef source=CFMachPortCreateRunLoopSource(NULL,tap,0);
    CFRunLoopAddSource(input_loop,source,kCFRunLoopCommonModes);CGEventTapEnable(tap,true);atomic_store(&ready,true);
    while(!atomic_load(&quitting))CFRunLoopRunInMode(kCFRunLoopDefaultMode,.05,false);
    CGEventTapEnable(tap,false);CFRunLoopRemoveSource(input_loop,source,kCFRunLoopCommonModes);CFRelease(source);CFMachPortInvalidate(tap);
    return NULL;
}}
static OSStatus hotkey(EventHandlerCallRef next,EventRef event,void *ctx) {unsigned p=atomic_load(&phase);if(p<8)hotkeys[p]++;return noErr;}
int main(int argc,char **argv) {@autoreleasepool {
    if(argc!=4)return 2;fixture_pid=atoi(argv[1]);NSString *dir=@(argv[2]);
    mach_timebase_info_data_t tb;mach_timebase_info(&tb);tick_ns=(double)tb.numer/tb.denom;
    [NSApplication sharedApplication];[NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
    atomic_store(&foreground,NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier);
    id token=[NSWorkspace.sharedWorkspace.notificationCenter addObserverForName:NSWorkspaceDidActivateApplicationNotification object:nil queue:nil usingBlock:^(NSNotification *notification){NSRunningApplication *a=notification.userInfo[NSWorkspaceApplicationKey];atomic_store(&foreground,a.processIdentifier);}];
    EventTypeSpec spec={kEventClassKeyboard,kEventHotKeyPressed};EventHandlerRef handler=NULL;InstallEventHandler(GetApplicationEventTarget(),hotkey,1,&spec,NULL,&handler);
    EventHotKeyRef ref=NULL;EventHotKeyID ident={COOKIE,1};OSStatus hk=RegisterEventHotKey(bindings[0],controlKey|optionKey|cmdKey,ident,GetApplicationEventTarget(),0,&ref);
    pthread_t thread;pthread_create(&thread,NULL,input,NULL);while(!atomic_load(&ready))usleep(1000);
    if(!tap){fprintf(stderr,"active tap creation failed; AX=%d listen=%d\n",AXIsProcessTrusted(),CGPreflightListenEventAccess());return 1;}
    FILE *status=fopen(argv[3],"w");fprintf(status,"ticks,phase,secure,tap_enabled,timeouts,userinputs,hotkeys\n");fflush(status);
    [[NSFileManager defaultManager] createFileAtPath:[dir stringByAppendingPathComponent:@"tap-ready"] contents:[NSData data] attributes:nil];
    signal(SIGTERM,stop);signal(SIGINT,stop);signal(SIGUSR1,stop);
    unsigned last_phase=999;double next=0;
    while(!signal_quit) {
        NSEvent *event=[NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate dateWithTimeIntervalSinceNow:.02] inMode:NSDefaultRunLoopMode dequeue:YES];if(event)[NSApp sendEvent:event];
        NSString *control=[NSString stringWithContentsOfFile:[dir stringByAppendingPathComponent:@"phase"] encoding:NSUTF8StringEncoding error:nil];
        unsigned p=control.intValue;atomic_store(&phase,p);
        atomic_store(&foreground,NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier);
        if(p==1 && last_phase!=1)atomic_store(&request_timeout,1);
        last_phase=p;
        if(signal_user){signal_user=0;
            // Controlled branch check; not an OS-generated ByUserInput notification.
            CFRunLoopPerformBlock(input_loop,kCFRunLoopDefaultMode,^{CGEventTapEnable(tap,false);});CFRunLoopWakeUp(input_loop);
        }
        double now=NSDate.timeIntervalSinceReferenceDate;
        if(now>=next){next=now+.1;fprintf(status,"%llu,%u,%u,%d,%u,%u,%u\n",mach_absolute_time(),p,IsSecureEventInputEnabled(),CGEventTapIsEnabled(tap),atomic_load(&timeouts),atomic_load(&userinputs),p<8?hotkeys[p]:0);fflush(status);}
    }
    atomic_store(&quitting,true);CFRunLoopStop(input_loop);pthread_join(thread,NULL);
    FILE *out=fopen([[dir stringByAppendingPathComponent:@"samples.csv"] fileSystemRepresentation],"w");
    fprintf(out,"ticks,processing_ns,binding_id,pass,repeat,synthetic,phase\n");
    for(unsigned i=0;i<n;i++){Sample s=samples[i];fprintf(out,"%llu,%llu,%u,%u,%u,%u,%u\n",s.ticks,s.ns,s.binding,s.pass,s.repeat,s.synthetic,s.phase);}fclose(out);fclose(status);
    NSDictionary *summary=@{@"pid":@(getpid()),@"fixture_pid":@(fixture_pid),@"timeouts":@(atomic_load(&timeouts)),@"userinput_notifications":@(atomic_load(&userinputs)),@"userinput_branch_checks":@(atomic_load(&branch_checks)),@"hotkey_registration":@(hk),@"sample_limit_reached":@(n==LIMIT),@"secure_at_exit":@(IsSecureEventInputEnabled()),@"AX":@(AXIsProcessTrusted()),@"listen":@(CGPreflightListenEventAccess())};
    [[NSJSONSerialization dataWithJSONObject:summary options:NSJSONWritingPrettyPrinted error:nil] writeToFile:[dir stringByAppendingPathComponent:@"tap-summary.json"] atomically:YES];
    if(ref)UnregisterEventHotKey(ref);if(handler)RemoveEventHandler(handler);[NSWorkspace.sharedWorkspace.notificationCenter removeObserver:token];CFRelease(tap);CFRelease(input_loop);
    return 0;
}}
