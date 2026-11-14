#pragma once
#include <mach/arm/thread_status.h>
#include <stdint.h>

// Remote thread-state signatures belong to the target process. We only inspect
// the address, never call it. Authenticating with this process's key can trap.
static inline uintptr_t mg_remote_pc(arm_thread_state64_t state) {
    __darwin_arm_thread_state64_ptrauth_strip(state);
    return __darwin_arm_thread_state64_get_pc(state);
}
