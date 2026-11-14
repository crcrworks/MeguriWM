// ARM64e Mach-thread -> pthread -> dlopen sequence follows yabai's loader.
// Copyright (c) 2019 Åsmund Vikane. MIT: third_party/yabai/LICENSE.txt.
// Original arm64e injection attribution: Jeremy Legendre (jslegendre).
// Rewritten as position-independent assembly with a separate PATH_MAX path.
#include "bootstrap.h"
.text
.p2align 2
.globl _mg_bootstrap_begin
.globl _mg_bootstrap_end
_mg_bootstrap_begin:
    sub sp, sp, #0x30
    mov x19, x0
    add x0, sp, #8
    mov x1, xzr
    adr x2, Lworker
    paciza x2
    mov x3, x19
    ldr x16, [x19, #MG_CREATE]
    blr x16
    str w0, [x19, #MG_CREATE_RESULT]
    mov w8, #1
    add x9, x19, #MG_MACH_READY
    stlr w8, [x9]
Lpark:
    b Lpark
Lworker:
    pacibsp
    sub sp, sp, #0x30
    stp x19, x20, [sp, #0x10]
    stp x29, x30, [sp, #0x20]
    add x29, sp, #0x20
    mov x19, x0
    ldr x16, [x19, #MG_PTHREAD_SELF]
    blr x16
    ldr x16, [x19, #MG_PTHREAD_DETACH]
    blr x16
    ldr x0, [x19, #MG_PATH]
    mov x1, #2 // RTLD_NOW
    ldr x16, [x19, #MG_DLOPEN]
    blr x16
    cbz x0, Ldlopen_failed
    adr x1, Lsymbol
    ldr x16, [x19, #MG_DLSYM]
    blr x16
    cbz x0, Ldlsym_failed
    mov x16, x0
    xpaci x16
    blr x16
    str w0, [x19, #MG_PAYLOAD_RESULT]
    b Ldone
Ldlopen_failed:
    mov w20, #-1
    b Lerror
Ldlsym_failed:
    mov w20, #-2
Lerror:
    str w20, [x19, #MG_PAYLOAD_RESULT]
    ldr x16, [x19, #MG_DLERROR]
    blr x16
    cbz x0, Ldone
    add x9, x19, #MG_ERROR_TEXT
    mov x10, #0
Lcopy_error:
    ldrb w8, [x0, x10]
    strb w8, [x9, x10]
    cbz w8, Ldone
    add x10, x10, #1
    cmp x10, #(MG_ERROR_CAPACITY-1)
    b.lo Lcopy_error
    strb wzr, [x9, x10]
Ldone:
    // Once published there are no more calls/returns into this bootstrap;
    // the injector can reclaim it after every thread's PC has left the range.
    mov w8, #1
    add x9, x19, #MG_WORKER_DONE
    stlr w8, [x9]
    mov x0, xzr
    ldp x29, x30, [sp, #0x20]
    ldp x19, x20, [sp, #0x10]
    add sp, sp, #0x30
    retab
Lsymbol:
    .asciz "meguri_dock_start"
.p2align 2
_mg_bootstrap_end:
