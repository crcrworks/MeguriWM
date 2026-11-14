#pragma once
#import <Cocoa/Cocoa.h>
extern int SLSMainConnectionID(void);
extern int SLSGetWindowBounds(int,uint32_t,CGRect*);
extern int SLSGetWindowTransform(int,uint32_t,CGAffineTransform*);
extern int SLSSetWindowTransform(int,uint32_t,CGAffineTransform);
extern int SLSGetWindowAlpha(int,uint32_t,float*);
extern int SLSSetWindowAlpha(int,uint32_t,float);
extern int SLSGetWindowLevel(int,uint32_t,int*);
extern int SLSGetWindowSubLevel(int,uint32_t);
extern int SLSSetWindowLevel(int,uint32_t,int);
extern int SLSSetWindowSubLevel(int,uint32_t,int);
extern int SLSGetWindowTags(int,uint32_t,uint64_t*,int);
extern int SLSSetWindowTags(int,uint32_t,uint64_t*,int);
extern int SLSClearWindowTags(int,uint32_t,uint64_t*,int);
extern int SLSMoveWindowWithGroup(int,uint32_t,CGPoint*);
extern void SLSReassociateWindowsSpacesByGeometry(int,CFArrayRef);
extern int SLSGetWindowOwner(int,uint32_t,int*);
extern int SLSConnectionGetPID(int,pid_t*);
extern int SLSOrderWindow(int,uint32_t,int,uint32_t);
extern CFTypeRef SLSTransactionCreate(int);
extern void SLSTransactionCommit(CFTypeRef,int);
extern void SLSTransactionCommitUsingMethod(CFTypeRef,int);
// Setters serialize requests and have no useful CGError return value.
extern void SLSTransactionSetWindowTransform(CFTypeRef,uint32_t,int,int,CGAffineTransform);
extern void SLSTransactionSetWindowAlpha(CFTypeRef,uint32_t,float);
extern void SLSTransactionSetWindowSystemAlpha(CFTypeRef,uint32_t,float);
extern void SLSTransactionOrderWindow(CFTypeRef,uint32_t,int,uint32_t);
extern void SLSTransactionOrderWindowGroup(CFTypeRef,uint32_t,int,uint32_t);
extern void SLSTransactionSetWindowCornerRadius(CFTypeRef,uint32_t,double);
extern void SLSTransactionSetWindowSystemCornerRadius(CFTypeRef,uint32_t,double);
extern void SLSTransactionSetWindowBrightness(CFTypeRef,uint32_t,float);
extern void SLSTransactionSetWindowWarp(CFTypeRef,uint32_t,int,int,const float*);
extern void SLSTransactionSetWindowShadowProperties(CFTypeRef,uint32_t,CFDictionaryRef);
