// Read-only notification recorder, restricted to manifest PIDs/WIDs.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#include <mach/mach_time.h>
#include <pthread.h>
#include <signal.h>
extern int SLSMainConnectionID(void);
typedef void (*Notify)(uint32_t,void*,size_t,void*,int);
extern int SLSRegisterConnectionNotifyProc(int,Notify,uint32_t,void*);
extern int SLSRequestNotificationsForWindows(int,uint32_t*,int);
static FILE *output;
static uint32_t windows[32];static unsigned count;
static NSMutableSet *pids;
static pthread_mutex_t lock=PTHREAD_MUTEX_INITIALIZER;
static volatile sig_atomic_t quitting;
static void stop(int s){quitting=1;}
static void log_event(const char *kind,uint32_t type,uint32_t wid,pid_t pid) {
    uint64_t ticks=mach_absolute_time();
    pthread_mutex_lock(&lock);fprintf(output,"%llu,%s,%u,%u,%d\n",ticks,kind,type,wid,pid);fflush(output);pthread_mutex_unlock(&lock);
}
static void sls(uint32_t type,void *data,size_t length,void *ctx,int cid) {
    uint32_t wid=0;if(length>=4 && data)memcpy(&wid,data,4);
    if(type<1000) {bool ours=false;for(unsigned i=0;i<count;i++)if(windows[i]==wid)ours=true;if(!ours)return;}
    log_event("sls",type,type<1000?wid:0,0);
}
static OSStatus carbon(EventHandlerCallRef next,EventRef event,void *ctx) {
    ProcessSerialNumber psn;pid_t pid=0;
    if(GetEventParameter(event,kEventParamProcessID,typeProcessSerialNumber,NULL,sizeof(psn),NULL,&psn)==noErr) GetProcessPID(&psn,&pid);
    if([pids containsObject:@(pid)])log_event("carbon",0,0,pid);
    return noErr;
}
static void expose(AXObserverRef observer,AXUIElementRef element,CFStringRef notification,void *ctx) {
    if(CFEqual(notification,CFSTR("AXExposeExit")))log_event("expose",0,0,0);
    else if(CFEqual(notification,CFSTR("AXExposeShowAllWindows")))log_event("expose",1,0,0);
    else if(CFEqual(notification,CFSTR("AXExposeShowFrontWindows")))log_event("expose",2,0,0);
}
int main(int argc,char **argv) {@autoreleasepool {
    if(argc<4)return 2;
    output=fopen(argv[1],"w");if(!output)return 1;fprintf(output,"ticks,kind,type,wid,pid\n");
    [NSApplication sharedApplication];[NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
    pids=[NSMutableSet set];
    for(int i=2;i<argc;i++) {
        NSDictionary *manifest=[NSJSONSerialization JSONObjectWithData:[NSData dataWithContentsOfFile:@(argv[i])] options:0 error:nil];
        [pids addObject:manifest[@"pid"]];
        for(NSDictionary *w in manifest[@"windows"]) {if(count>=32)return 2;windows[count++]=[w[@"wid"] unsignedIntValue];}
    }
    int cid=SLSMainConnectionID();int types[]={804,806,807,808,815,1202,1204,1327,1328};
    for(unsigned i=0;i<sizeof(types)/sizeof(*types);i++)SLSRegisterConnectionNotifyProc(cid,sls,types[i],NULL);
    int status=SLSRequestNotificationsForWindows(cid,windows,count);
    id token=[NSWorkspace.sharedWorkspace.notificationCenter addObserverForName:NSWorkspaceDidActivateApplicationNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
        NSRunningApplication *app=n.userInfo[NSWorkspaceApplicationKey];
        if([pids containsObject:@(app.processIdentifier)])log_event("workspace",0,0,app.processIdentifier);
    }];
    EventTypeSpec spec={kEventClassApplication,kEventAppFrontSwitched};EventHandlerRef handler;
    OSStatus cs=InstallEventHandler(GetApplicationEventTarget(),carbon,1,&spec,NULL,&handler);
    pid_t dock=0;for(NSRunningApplication *a in NSWorkspace.sharedWorkspace.runningApplications)if([a.bundleIdentifier isEqual:@"com.apple.dock"])dock=a.processIdentifier;
    AXObserverRef observer=NULL;AXUIElementRef dockax=AXUIElementCreateApplication(dock);
    AXError ae=AXObserverCreate(dock,expose,&observer);
    if(observer) {
        for(NSString *n in @[@"AXExposeShowAllWindows",@"AXExposeShowFrontWindows",@"AXExposeExit"])AXObserverAddNotification(observer,dockax,(__bridge CFStringRef)n,NULL);
        CFRunLoopAddSource(CFRunLoopGetMain(),AXObserverGetRunLoopSource(observer),kCFRunLoopCommonModes);
    }
    fprintf(stderr,"sls=%d carbon=%d expose=%d AX=%d screen=%d\n",status,(int)cs,ae,AXIsProcessTrusted(),CGPreflightScreenCaptureAccess());
    signal(SIGTERM,stop);signal(SIGINT,stop);log_event("ready",0,0,0);
    while(!quitting) {
        NSEvent *event=[NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate dateWithTimeIntervalSinceNow:.02] inMode:NSDefaultRunLoopMode dequeue:YES];
        if(event)[NSApp sendEvent:event];
    }
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:token];
    if(!cs)RemoveEventHandler(handler);
    if(observer){CFRunLoopRemoveSource(CFRunLoopGetMain(),AXObserverGetRunLoopSource(observer),kCFRunLoopCommonModes);CFRelease(observer);}CFRelease(dockax);
    pthread_mutex_lock(&lock);fflush(output);pthread_mutex_unlock(&lock);
    // Process exit tears down SLS callbacks; do not close output while they can run.
    _exit(0);
}}
