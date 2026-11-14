// Dedicated input sink: aggregate counts only, no text/key/flag logging.
#import <Cocoa/Cocoa.h>
#import <Carbon/Carbon.h>
#include <signal.h>
static volatile sig_atomic_t quitting;
static unsigned delivered[8],repeated[8],current;
static void stop(int s){quitting=1;}
@interface InputWindow:NSWindow
@end
@implementation InputWindow
- (void)sendEvent:(NSEvent *)event {
    if(event.type==NSEventTypeKeyDown && current<8){delivered[current]++;if(event.isARepeat)repeated[current]++;}
    [super sendEvent:event];
}
@end
@interface Sink:NSView
@end
@implementation Sink
- (BOOL)acceptsFirstResponder{return YES;}
- (void)keyDown:(NSEvent *)event{}
- (void)keyUp:(NSEvent *)event{}
@end
int main(int argc,char **argv) {@autoreleasepool {
    if(argc!=2)return 2;NSString *dir=@(argv[1]);[NSApplication sharedApplication];[NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    NSRunningApplication *previous=NSWorkspace.sharedWorkspace.frontmostApplication;
    InputWindow *window=[[InputWindow alloc]initWithContentRect:NSMakeRect(400,450,760,260) styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];window.title=@"Meguri PoC 5 — 固定キーの入力試験";window.releasedWhenClosed=NO;
    Sink *view=[[Sink alloc]initWithFrame:NSMakeRect(0,0,760,260)];window.contentView=view;
    NSTextField *label=[NSTextField labelWithString:@"自動計測中です。入力はまだ不要です。"];
    label.frame=NSMakeRect(25,95,710,130);label.font=[NSFont systemFontOfSize:23];[view addSubview:label];
    NSSecureTextField *field=[[NSSecureTextField alloc]initWithFrame:NSMakeRect(25,35,710,35)];field.placeholderString=@"実際のパスワードは入力しないでください";field.hidden=YES;[view addSubview:field];
    [NSApp finishLaunching];[window makeKeyAndOrderFront:nil];[window makeFirstResponder:view];[NSApp activateIgnoringOtherApps:YES];
    [[@(getpid()) stringValue] writeToFile:[dir stringByAppendingPathComponent:@"fixture-pid"] atomically:YES encoding:NSUTF8StringEncoding error:nil];
    signal(SIGTERM,stop);signal(SIGINT,stop);bool owned_secure=false;unsigned last=999;
    while(!quitting) {
        NSEvent *event=[NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate dateWithTimeIntervalSinceNow:.03] inMode:NSDefaultRunLoopMode dequeue:YES];if(event)[NSApp sendEvent:event];
        current=[[NSString stringWithContentsOfFile:[dir stringByAppendingPathComponent:@"phase"] encoding:NSUTF8StringEncoding error:nil]intValue];
        if(current!=last){
            last=current;
            if(current==3)label.stringValue=@"通常入力の観察（約25秒）\nControl＋Option＋Command＋J を数回、\n最後は約2秒押し続けてください。";
            else if(current==4)label.stringValue=@"Secure Input の観察（約25秒）\n同じキーを数回、最後は約2秒長押し。\nパスワードの入力は不要です。";
            else if(current==5)label.stringValue=@"通常入力へ戻りました（約15秒）\n同じキーを数回押してください。";
            else label.stringValue=@"自動計測中です。入力はまだ不要です。";
            field.hidden=current!=4;
            [window makeFirstResponder:current==4?(NSResponder*)field:(NSResponder*)view];
        }
        bool want=current==4 && NSApp.active;
        if(want && !owned_secure){EnableSecureEventInput();owned_secure=true;}
        if(!want && owned_secure){DisableSecureEventInput();owned_secure=false;}
        field.stringValue=@"";
        NSMutableArray *d=[NSMutableArray array],*r=[NSMutableArray array];for(unsigned i=0;i<8;i++){[d addObject:@(delivered[i])];[r addObject:@(repeated[i])];}
        NSDictionary *state=@{@"pid":@(getpid()),@"phase":@(current),@"active":@(NSApp.active),@"secure":@(IsSecureEventInputEnabled()),@"delivered":d,@"repeated":r};
        [[NSJSONSerialization dataWithJSONObject:state options:0 error:nil] writeToFile:[dir stringByAppendingPathComponent:@"fixture-state.json"] atomically:YES];
        [NSApp updateWindows];
    }
    [window makeFirstResponder:view];if(owned_secure)DisableSecureEventInput();[window close];[previous activateWithOptions:0];return 0;
}}
