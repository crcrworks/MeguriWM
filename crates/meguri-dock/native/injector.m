// The arm64e thread conversion/bootstrap sequence is derived from yabai.
// Copyright (c) 2019 Åsmund Vikane. MIT: third_party/yabai/LICENSE.txt.
// Original arm64e injection attribution: Jeremy Legendre (jslegendre).
#include "bootstrap.h"
#include "process.h"
#include "remote_thread.h"
#import <Foundation/Foundation.h>
#include <dlfcn.h>
#include <limits.h>
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <ptrauth.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

extern const uint8_t mg_bootstrap_begin[], mg_bootstrap_end[];
typedef kern_return_t (*ConvertState)(thread_act_t, int, thread_state_flavor_t, thread_state_t,
                                      mach_msg_type_number_t, thread_state_t,
                                      mach_msg_type_number_t *);
typedef struct {
    mach_port_t task, thread;
    mach_vm_address_t code, data, stack;
    mach_vm_size_t code_size, data_size, stack_size;
} Remote;
static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static int mach_failure(const char *stage, kern_return_t kr) {
    fprintf(stderr, "%s: %s (%d)\n", stage, mach_error_string(kr), kr);
    return 1;
}
static uint64_t function_address(const char *symbol) {
    return (uint64_t)ptrauth_strip(dlsym(RTLD_DEFAULT, symbol), ptrauth_key_function_pointer);
}
static int read_context(Remote *r, MGBootstrapContext *ctx) {
    mach_vm_size_t size = 0;
    return mach_vm_read_overwrite(r->task, r->data, sizeof(*ctx), (mach_vm_address_t)ctx, &size) ==
               KERN_SUCCESS &&
           size == sizeof(*ctx);
}
// Once worker_done is set, this bootstrap makes no further external calls.
// A PC outside the copied code therefore cannot return into freed bootstrap.
static bool code_is_idle(Remote *r) {
    thread_act_array_t threads = NULL;
    mach_msg_type_number_t count = 0;
    if (task_threads(r->task, &threads, &count) != KERN_SUCCESS)
        return false;
    bool idle = true;
    for (mach_msg_type_number_t i = 0; i < count; i++) {
        arm_thread_state64_t state = {0};
        mach_msg_type_number_t n = ARM_THREAD_STATE64_COUNT;
        kern_return_t kr =
            thread_get_state(threads[i], ARM_THREAD_STATE64, (thread_state_t)&state, &n);
        if (kr == KERN_SUCCESS) {
            uint64_t pc = mg_remote_pc(state);
            if (pc >= r->code && pc < r->code + r->code_size)
                idle = false;
        } else if (kr != KERN_TERMINATED)
            idle = false;
        mach_port_deallocate(mach_task_self(), threads[i]);
    }
    vm_deallocate(mach_task_self(), (vm_address_t)threads, sizeof(thread_t) * count);
    return idle;
}
static void cleanup(Remote *r, bool safe_to_free) {
    bool stopped = true;
    if (r->thread) {
        kern_return_t kr = thread_terminate(r->thread);
        stopped = kr == KERN_SUCCESS || kr == KERN_TERMINATED;
        mach_port_deallocate(mach_task_self(), r->thread);
    }
    if (safe_to_free && stopped) {
        if (r->code)
            mach_vm_deallocate(r->task, r->code, r->code_size);
        if (r->data)
            mach_vm_deallocate(r->task, r->data, r->data_size);
    } else if (r->code || r->data) {
        fprintf(stderr, "bootstrap scratch retained because remote completion is uncertain; "
                        "reclaimed when Dock exits\n");
    }
    if (stopped && r->stack)
        mach_vm_deallocate(r->task, r->stack, r->stack_size);
    if (r->task)
        mach_port_deallocate(mach_task_self(), r->task);
}
static bool number(const char *text, uint64_t *out) {
    char *end = NULL;
    errno = 0;
    if (!text[0] || text[0] == '-')
        return false;
    unsigned long long value = strtoull(text, &end, 10);
    if (errno || *end)
        return false;
    *out = value;
    return true;
}
static int inject(int argc, char **argv) {
    uint64_t pid = 0, uid = UINT64_MAX, start = 0;
    const char *path = NULL;
    if (argc != 9) {
        fprintf(stderr, "usage: injector --pid PID --uid UID --start-us TIME --payload DYLIB\n");
        return 2;
    }
    for (int i = 1; i < argc; i += 2) {
        if (!strcmp(argv[i], "--pid")) {
            if (!number(argv[i + 1], &pid))
                return 2;
        } else if (!strcmp(argv[i], "--uid")) {
            if (!number(argv[i + 1], &uid))
                return 2;
        } else if (!strcmp(argv[i], "--start-us")) {
            if (!number(argv[i + 1], &start))
                return 2;
        } else if (!strcmp(argv[i], "--payload"))
            path = argv[i + 1];
        else
            return 2;
    }
    if (!pid || pid > INT_MAX || uid > UINT_MAX || !start || !path || path[0] != '/')
        return 2;
    MGDockIdentity identity = {0};
    char executable[PROC_PIDPATHINFO_MAXSIZE] = {0};
    if (mg_process_identity((pid_t)pid, &identity) ||
        proc_pidpath((int)pid, executable, sizeof(executable)) <= 0) {
        fprintf(stderr, "Dock process disappeared\n");
        return 1;
    }
    if (strcmp(executable, MG_DOCK_EXECUTABLE) || identity.uid != uid ||
        identity.start_us != start) {
        fprintf(stderr, "target identity is not the expected Dock process\n");
        return 1;
    }
    if (geteuid() != 0) {
        fprintf(stderr, "root is required only for this injector helper\n");
        return 1;
    }
    char resolved[PATH_MAX];
    struct stat st;
    if (!realpath(path, resolved) || lstat(resolved, &st) || !S_ISREG(st.st_mode) ||
        st.st_uid != uid || (st.st_mode & 022) != 0) {
        fprintf(stderr, "payload must be an existing, owner-controlled regular file\n");
        return 1;
    }
    size_t path_size = strlen(resolved) + 1,
           blob_size = (size_t)(mg_bootstrap_end - mg_bootstrap_begin);
    Remote r = {.code_size = (blob_size + vm_page_size - 1) & ~(vm_page_size - 1),
                .data_size = sizeof(MGBootstrapContext) + path_size,
                .stack_size = 16 * 1024};
    bool worker_may_run = false, worker_done = false;
    int result = 1;
    kern_return_t kr;
    MGBootstrapContext ctx = {.create = function_address("pthread_create_from_mach_thread"),
                              .dlopen = function_address("dlopen"),
                              .dlsym = function_address("dlsym"),
                              .dlerror = function_address("dlerror"),
                              .pthread_self = function_address("pthread_self"),
                              .pthread_detach = function_address("pthread_detach")};
    if (!ctx.create || !ctx.dlopen || !ctx.dlsym || !ctx.dlerror || !ctx.pthread_self ||
        !ctx.pthread_detach) {
        fprintf(stderr, "missing bootstrap entry point\n");
        return 1;
    }
    ConvertState convert = dlsym(RTLD_DEFAULT, "thread_convert_thread_state");
    if (!convert) {
        fprintf(stderr, "missing thread_convert_thread_state\n");
        return 1;
    }
#define CHECK(stage, call)                                                                         \
    do {                                                                                           \
        kr = (call);                                                                               \
        if (kr != KERN_SUCCESS) {                                                                  \
            mach_failure(stage, kr);                                                               \
            goto done;                                                                             \
        }                                                                                          \
    } while (0)
    CHECK("task_for_pid", task_for_pid(mach_task_self(), (pid_t)pid, &r.task));
    CHECK("allocate code", mach_vm_allocate(r.task, &r.code, r.code_size, VM_FLAGS_ANYWHERE));
    CHECK("allocate context", mach_vm_allocate(r.task, &r.data, r.data_size, VM_FLAGS_ANYWHERE));
    CHECK("allocate Mach stack",
          mach_vm_allocate(r.task, &r.stack, r.stack_size, VM_FLAGS_ANYWHERE));
    ctx.path = r.data + sizeof(ctx);
    CHECK("write context",
          mach_vm_write(r.task, r.data, (vm_offset_t)&ctx, (mach_msg_type_number_t)sizeof(ctx)));
    CHECK("write path", mach_vm_write(r.task, ctx.path, (vm_offset_t)resolved,
                                      (mach_msg_type_number_t)path_size));
    CHECK("write code", mach_vm_write(r.task, r.code, (vm_offset_t)mg_bootstrap_begin,
                                      (mach_msg_type_number_t)blob_size));
    CHECK("protect code",
          mach_vm_protect(r.task, r.code, r.code_size, false, VM_PROT_READ | VM_PROT_EXECUTE));
    arm_thread_state64_t state = {0}, converted = {0};
    mach_msg_type_number_t converted_count = ARM_THREAD_STATE64_COUNT;
    __darwin_arm_thread_state64_set_pc_fptr(
        state, ptrauth_sign_unauthenticated((void *)r.code, ptrauth_key_asia, 0));
    __darwin_arm_thread_state64_set_sp(state, r.stack + r.stack_size / 2);
    state.__x[0] = r.data;
    CHECK("create conversion thread", thread_create(r.task, &r.thread));
    CHECK("convert arm64e state",
          convert(r.thread, 2, ARM_THREAD_STATE64, (thread_state_t)&state, ARM_THREAD_STATE64_COUNT,
                  (thread_state_t)&converted, &converted_count));
    CHECK("terminate conversion thread", thread_terminate(r.thread));
    mach_port_deallocate(mach_task_self(), r.thread);
    r.thread = 0;
    CHECK("start bootstrap",
          thread_create_running(r.task, ARM_THREAD_STATE64, (thread_state_t)&converted,
                                converted_count, &r.thread));
    worker_may_run = true;
    double deadline = now() + 10;
    do {
        if (!read_context(&r, &ctx)) {
            fprintf(stderr, "unable to read remote bootstrap state\n");
            goto done;
        }
        if (ctx.mach_ready && ctx.create_result) {
            worker_may_run = false;
            fprintf(stderr, "pthread_create_from_mach_thread: %u\n", ctx.create_result);
            goto done;
        }
        if (ctx.mach_ready && ctx.worker_done) {
            worker_done = true;
            break;
        }
        usleep(2000);
    } while (now() < deadline);
    if (!worker_done) {
        fprintf(stderr, "remote bootstrap timed out; payload may still finish starting, check "
                        "status before retrying\n");
        goto done;
    }
    if (ctx.payload_result) {
        ctx.error_text[MG_ERROR_CAPACITY - 1] = 0;
        fprintf(stderr, "payload startup failed (%d): %s\n", ctx.payload_result, ctx.error_text);
        goto done;
    }
    printf("loaded pid=%llu build-entry=meguri_dock_start\n", pid);
    result = 0;
done:
    // Stop the parked Mach thread before checking the pthread's final PC.
    if (r.thread) {
        kern_return_t stopped = thread_terminate(r.thread);
        if (stopped == KERN_SUCCESS || stopped == KERN_TERMINATED) {
            mach_port_deallocate(mach_task_self(), r.thread);
            r.thread = 0;
        }
    }
    bool safe = !worker_may_run;
    if (worker_done) {
        double until = now() + .2;
        do {
            safe = code_is_idle(&r);
            if (safe)
                break;
            usleep(1000);
        } while (now() < until);
    }
    cleanup(&r, safe);
    return result;
#undef CHECK
}
int main(int argc, char **argv) {
    @autoreleasepool {
        @try {
            return inject(argc, argv);
        } @catch (NSException *e) {
            NSLog(@"Meguri injector exception: %@", e);
            return 1;
        }
    }
}
