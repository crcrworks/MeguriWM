#include "remote_thread.h"
#import <Foundation/Foundation.h>
#include <dlfcn.h>
#include <ptrauth.h>
#include <signal.h>
#include <stdio.h>
#include <unistd.h>
// Test-only arm64e host: no windows and no Dock privileges.
int main(int argc, char **argv) {
    @autoreleasepool {
        @try {
            if (argc != 2)
                return 2;
            if (!strcmp(argv[1], "--check-remote-pc")) {
                arm_thread_state64_t state = {0};
                uintptr_t address = 0x123456000;
                // Deliberately not signed with the SDK accessor's PC discriminator.
                state.__opaque_pc = ptrauth_sign_unauthenticated(
                    (void *)address, ptrauth_key_process_independent_code, 0x1234);
                return mg_remote_pc(state) == address ? 0 : 1;
            }
            if (!dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight",
                        RTLD_NOW | RTLD_GLOBAL))
                return 1;
            sigset_t signals;
            sigemptyset(&signals);
            sigaddset(&signals, SIGUSR1);
            pthread_sigmask(SIG_BLOCK, &signals, NULL);
            void *h = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
            if (!h) {
                fprintf(stderr, "%s\n", dlerror());
                return 1;
            }
            int (*start)(void) = dlsym(h, "meguri_dock_start");
            if (!start || start())
                return 1;
            printf("%d\n", getpid());
            fflush(stdout);
            for (;;) {
                int received;
                sigwait(&signals, &received);
                if (start())
                    return 1;
            }
        } @catch (NSException *e) {
            NSLog(@"test host: %@", e);
            return 1;
        }
    }
}
