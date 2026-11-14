#pragma once
// Shared offsets for the position-independent arm64e bootstrap.
#define MG_CREATE 0
#define MG_DLOPEN 8
#define MG_DLSYM 16
#define MG_DLERROR 24
#define MG_PTHREAD_SELF 32
#define MG_PTHREAD_DETACH 40
#define MG_PATH 48
#define MG_CREATE_RESULT 56
#define MG_MACH_READY 60
#define MG_WORKER_DONE 64
#define MG_PAYLOAD_RESULT 68
#define MG_ERROR_TEXT 72
#define MG_ERROR_CAPACITY 256
#ifndef __ASSEMBLER__
#include <stddef.h>
#include <stdint.h>
typedef struct {
    uint64_t create, dlopen, dlsym, dlerror, pthread_self, pthread_detach, path;
    uint32_t create_result, mach_ready, worker_done;
    int32_t payload_result;
    char error_text[MG_ERROR_CAPACITY];
} MGBootstrapContext;
_Static_assert(offsetof(MGBootstrapContext, worker_done) == MG_WORKER_DONE, "bootstrap layout");
_Static_assert(offsetof(MGBootstrapContext, error_text) == MG_ERROR_TEXT, "bootstrap layout");
#endif
