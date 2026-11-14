// SLS signatures/transform conventions informed by yabai b2dc8b4.
// Copyright (c) 2019 Åsmund Vikane; MIT notice in LICENSE.yabai.txt.
// This is an independent, restricted PoC payload; no Dock function patches.
#import "sky.h"
#import <QuartzCore/QuartzCore.h>
#include "protocol.h"
#include <mach/mach_time.h>
#include <pthread.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/stat.h>
#include <unistd.h>
#include <errno.h>
typedef struct { uint32_t wid; CGRect rect; CGAffineTransform transform; float alpha; int level,sub; uint64_t tags; unsigned touched; } Saved;
static Saved saved[POC_MAX]; static unsigned saved_count;
static uint32_t below_anchor;
static int cid; static double tick_ns; static char socket_path[104];
static int ioall(int fd,void *p,size_t n,bool writing) {
    while(n) { ssize_t k=writing?send(fd,p,n,0):recv(fd,p,n,0); if(k<0 && errno==EINTR)continue; if(k<=0)return -1; p=(char*)p+k;n-=k; } return 0;
}
static bool allowed(uint32_t w) { for(unsigned i=0;i<saved_count;i++)if(saved[i].wid==w)return true;return false; }
static void state(uint32_t w,PResponse *r) {
    CGRect b={0};CGAffineTransform t={0};float a=0;int level=0;uint64_t tags=0;
    r->status=SLSGetWindowBounds(cid,w,&b); SLSGetWindowTransform(cid,w,&t);SLSGetWindowAlpha(cid,w,&a);SLSGetWindowLevel(cid,w,&level);SLSGetWindowTags(cid,w,&tags,64);
    double v[]={b.origin.x,b.origin.y,b.size.width,b.size.height,t.a,t.b,t.c,t.d,t.tx,t.ty,a,level,SLSGetWindowSubLevel(cid,w),0,0,0};
    memcpy(r->state,v,sizeof(v));r->tags=tags;
}
static int restore(void) {
    if(!saved_count)return 0;
    int err=0;
    for(unsigned i=0;i<saved_count;i++) {CGPoint p=saved[i].rect.origin;SLSMoveWindowWithGroup(cid,saved[i].wid,&p);}
    CFTypeRef tx=SLSTransactionCreate(cid);
    for(unsigned i=0;i<saved_count;i++) {
        Saved *s=&saved[i];
        if(s->touched & 1)SLSTransactionSetWindowWarp(tx,s->wid,0,0,NULL);
        SLSTransactionSetWindowTransform(tx,s->wid,0,0,s->transform);
        SLSTransactionSetWindowAlpha(tx,s->wid,s->alpha);
        SLSTransactionSetWindowSystemAlpha(tx,s->wid,1);
        if(s->touched & 2)SLSTransactionSetWindowBrightness(tx,s->wid,0);
        if(s->touched & 4)SLSTransactionSetWindowCornerRadius(tx,s->wid,0);
        if(s->touched & 16)SLSTransactionSetWindowSystemCornerRadius(tx,s->wid,0);
        if(s->touched & 8)SLSTransactionSetWindowShadowProperties(tx,s->wid,(__bridge CFDictionaryRef)@{});
        s->touched=0;
    }
    SLSTransactionCommit(tx,1);CFRelease(tx);
    for(unsigned i=0;i<saved_count;i++) {
        Saved *s=&saved[i];
        SLSSetWindowLevel(cid,s->wid,s->level);SLSSetWindowSubLevel(cid,s->wid,s->sub);
        uint64_t mask=(1ull<<11)|(1ull<<3),clear=mask&~s->tags,set=mask&s->tags;
        SLSClearWindowTags(cid,s->wid,&clear,64);SLSSetWindowTags(cid,s->wid,&set,64);
        // Fixture created/front-ordered in manifest order. Restore that exact order.
        SLSOrderWindow(cid,s->wid,i||below_anchor?1:-1,i?saved[i-1].wid:below_anchor);
    }
    return err;
}
static void touch(uint32_t w,unsigned bit) {for(unsigned i=0;i<saved_count;i++)if(saved[i].wid==w)saved[i].touched|=bit;}
static void handle(PRequest *q,PResponse *r) {
    uint64_t begin=mach_absolute_time();r->magic=POC_MAGIC;r->dock_pid=getpid();r->count=saved_count;
    if(q->magic!=POC_MAGIC || q->count>POC_MAX) {r->status=-10;return;}
    if(q->command==PING)return;
    if(q->command==SNAPSHOT) {
        if(saved_count){r->status=-11;return;}
        // Accept only the explicitly supplied fixture PID, never Dock or the client.
        for(unsigned i=0;i<q->count;i++) {
            int owner=0;pid_t pid=0;
            if(SLSGetWindowOwner(cid,q->entries[i].wid,&owner) || SLSConnectionGetPID(owner,&pid) || pid!=(pid_t)q->owner_pid || pid==getpid()) {r->status=-12;return;}
        }
        for(unsigned i=0;i<q->count;i++) {
            Saved *s=&saved[i];s->touched=0;s->wid=q->entries[i].wid;
            if(SLSGetWindowBounds(cid,s->wid,&s->rect) || SLSGetWindowTransform(cid,s->wid,&s->transform) || SLSGetWindowAlpha(cid,s->wid,&s->alpha) || SLSGetWindowLevel(cid,s->wid,&s->level) || SLSGetWindowTags(cid,s->wid,&s->tags,64)) {r->status=-13;return;}
            s->sub=SLSGetWindowSubLevel(cid,s->wid);
        }
        saved_count=q->count;r->count=saved_count;
        NSArray *ordered=CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly|kCGWindowListExcludeDesktopElements,kCGNullWindowID));
        NSInteger last=-1;
        for(NSUInteger i=0;i<ordered.count;i++)if(allowed([ordered[i][(id)kCGWindowNumber] unsignedIntValue]))last=(NSInteger)i;
        below_anchor=last>=0 && (NSUInteger)(last+1)<ordered.count?[ordered[last+1][(id)kCGWindowNumber] unsignedIntValue]:0;
        return;
    }
    if(q->command==RESTORE || q->command==STOP) {r->status=restore();if(q->command==STOP)saved_count=0;return;}
    if(q->command==STATE) {if(!allowed(q->target)){r->status=-14;return;}state(q->target,r);return;}
    if(q->command!=FRAME && q->command!=OPERATE){r->status=-15;return;}
    for(unsigned i=0;i<q->count;i++)if(!allowed(q->entries[i].wid)){r->status=-14;return;}
    if(q->command==OPERATE && (!allowed(q->target) || (q->relative && !allowed(q->relative)))){r->status=-14;return;}
    uint64_t t0=mach_absolute_time();CFTypeRef tx=SLSTransactionCreate(cid);
    @try {
        if(q->command==FRAME) {
            for(unsigned i=0;i<q->count;i++) { PEntry *e=&q->entries[i];CGAffineTransform t={e->t[0],e->t[1],e->t[2],e->t[3],e->t[4],e->t[5]};SLSTransactionSetWindowTransform(tx,e->wid,0,0,t); }
        } else {
            uint32_t w=q->target;double *v=q->value;
            switch(q->operation) {
                case 1: { CGAffineTransform t={v[0],v[1],v[2],v[3],v[4],v[5]};SLSTransactionSetWindowTransform(tx,w,0,0,t);break; }
                case 2: SLSTransactionSetWindowAlpha(tx,w,(float)v[0]);break;
                case 12: SLSTransactionSetWindowSystemAlpha(tx,w,(float)v[0]);break;
                case 3: { CGPoint p={v[0],v[1]};r->status=SLSMoveWindowWithGroup(cid,w,&p); if(v[2])SLSReassociateWindowsSpacesByGeometry(cid,(__bridge CFArrayRef)@[@(w)]);break; }
                case 4: SLSTransactionOrderWindow(tx,w,(int)v[0],q->relative);break;
                case 14: SLSTransactionOrderWindowGroup(tx,w,(int)v[0],q->relative);break;
                case 5: r->status=SLSSetWindowLevel(cid,w,(int)v[0]);break;
                case 15: r->status=SLSSetWindowSubLevel(cid,w,(int)v[0]);break;
                case 6: { uint64_t tags=(uint64_t)v[0];r->status=v[1]?SLSSetWindowTags(cid,w,&tags,64):SLSClearWindowTags(cid,w,&tags,64);break; }
                case 17: touch(w,16);SLSTransactionSetWindowSystemCornerRadius(tx,w,v[0]);break;
                case 7: touch(w,4);SLSTransactionSetWindowCornerRadius(tx,w,v[0]);break;
                case 8: touch(w,2);SLSTransactionSetWindowBrightness(tx,w,(float)v[0]);break;
                case 9: { touch(w,1);
                    CGRect b;SLSGetWindowBounds(cid,w,&b);
                    float x=b.origin.x,y=b.origin.y,a=b.size.width,h=b.size.height,d=v[0];
                    float mesh[]={0,0,x+d,y, a,0,x+a-d,y, 0,h,x,y+h, a,h,x+a,y+h};
                    SLSTransactionSetWindowWarp(tx,w,v[1]?0:2,v[1]?0:2,v[1]?NULL:mesh);break;
                }
                case 10: { touch(w,8);
                    NSDictionary *dict=v[0]?@{@"com.apple.WindowShadowDensityActive":@1.0,@"com.apple.WindowShadowDensityInactive":@1.0,@"com.apple.WindowShadowRadiusActive":@40.0,@"com.apple.WindowShadowRadiusInactive":@40.0,@"com.apple.WindowShadowVerticalOffsetActive":@35,@"com.apple.WindowShadowVerticalOffsetInactive":@35,@"com.apple.WindowShadowRimDensityActive":@1.0,@"com.apple.WindowShadowRimDensityInactive":@1.0,@"com.apple.WindowShadowRimRadiusActive":@12,@"com.apple.WindowShadowRimRadiusInactive":@12,@"com.apple.WindowShadowRimStyleWhiteActive":@YES,@"com.apple.WindowShadowRimStyleWhiteInactive":@YES}:@{};
                    SLSTransactionSetWindowShadowProperties(tx,w,(__bridge CFDictionaryRef)dict);break;
                }
                default:r->status=-16;break;
            }
        }
        uint64_t t1=mach_absolute_time();
        if(q->method>=2)SLSTransactionCommitUsingMethod(tx,q->method>=6?(int)q->method-3:(int)q->method-1);else SLSTransactionCommit(tx,(int)q->method);
        if(q->method>=6)[CATransaction flush];
        uint64_t t2=mach_absolute_time();
        r->build_ns=(t1-t0)*tick_ns;r->commit_ns=(t2-t1)*tick_ns;
    } @finally { CFRelease(tx); }
    r->service_ns=(mach_absolute_time()-begin)*tick_ns;
}
static void *server(void *unused) {
    @autoreleasepool { @try {
        cid=SLSMainConnectionID();mach_timebase_info_data_t tb;mach_timebase_info(&tb);tick_ns=(double)tb.numer/tb.denom;
        pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE,0);
        snprintf(socket_path,sizeof(socket_path),"/tmp/meguri-poc1-%d.sock",getuid());
        int s=socket(AF_UNIX,SOCK_STREAM,0),yes=1;setsockopt(s,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof(yes));
        struct sockaddr_un a={.sun_family=AF_UNIX};strlcpy(a.sun_path,socket_path,sizeof(a.sun_path));
        unlink(socket_path);mode_t old=umask(0077);int b=bind(s,(struct sockaddr*)&a,sizeof(a));umask(old);
        if(b || listen(s,1)){close(s);return NULL;}
        bool stop=false;
        while(!stop) {
            int fd=accept(s,NULL,NULL);if(fd<0)continue;setsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof(yes));
            uid_t uid;gid_t gid;if(getpeereid(fd,&uid,&gid) || uid!=getuid()){close(fd);continue;}
            struct timeval timeout={3,0};setsockopt(fd,SOL_SOCKET,SO_RCVTIMEO,&timeout,sizeof(timeout));setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&timeout,sizeof(timeout));
            @try {
                PRequest q;
                while(ioall(fd,&q,sizeof(q),false)==0) {
                    @autoreleasepool {
                        PResponse r={0};
                        @try { handle(&q,&r); } @catch(NSException *e){r.magic=POC_MAGIC;r.status=-99;NSLog(@"Meguri PoC request: %@",e);}
                        if(ioall(fd,&r,sizeof(r),true))break;
                        if(q.command==STOP){stop=true;break;}
                    }
                }
            } @catch(NSException *e){NSLog(@"Meguri PoC session: %@",e);}
            @finally { @try {restore();saved_count=0;} @catch(NSException *e){NSLog(@"Meguri PoC restore: %@",e);}close(fd); }
        }
        close(s);unlink(socket_path);
    } @catch(NSException *e){NSLog(@"Meguri PoC server: %@",e);} }
    return NULL;
}
__attribute__((constructor)) static void entry(void) {
    @autoreleasepool { @try { pthread_t t;if(!pthread_create(&t,NULL,server,NULL))pthread_detach(t); } @catch(NSException *e){NSLog(@"Meguri PoC entry: %@",e);} }
}
