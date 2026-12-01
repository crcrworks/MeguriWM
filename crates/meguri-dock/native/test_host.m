#include "clip.h"
#include "remote_thread.h"
#import <Foundation/Foundation.h>
#include <dlfcn.h>
#include <ptrauth.h>
#include <signal.h>
#include <stdio.h>
#include <unistd.h>
int main(int argc, char **argv) {
    @autoreleasepool {
        @try {
            // --clip-rects x y w h radius scale [square]: the payload's clip rects, one per
            // line, with the corners MG_CLIP_SQUARE_* names in `square` left square.
            if ((argc == 8 || argc == 9) && !strcmp(argv[1], "--clip-rects")) {
                double v[6];
                for (int i = 0; i < 6; i++)
                    v[i] = strtod(argv[i + 2], NULL);
                CGRect rects[MG_CLIP_MAX_RECTS];
                uint32_t square = argc == 9 ? (uint32_t)strtoul(argv[8], NULL, 10) : 0;
                uint32_t n = argc == 9 ? mg_clip_rects_cornered(CGRectMake(v[0], v[1], v[2], v[3]),
                                                                v[4], v[5], square, rects)
                                       : mg_clip_rects(CGRectMake(v[0], v[1], v[2], v[3]), v[4],
                                                       v[5], rects);
                for (uint32_t i = 0; i < n; i++)
                    printf("%.17g %.17g %.17g %.17g\n", rects[i].origin.x, rects[i].origin.y,
                           rects[i].size.width, rects[i].size.height);
                return 0;
            }
            // --translate bw bh vx vy vw vh anchor fill: the payload's shifted transform,
            // as a b c d tx ty.
            if (argc == 10 && !strcmp(argv[1], "--translate")) {
                double v[6];
                for (int i = 0; i < 6; i++)
                    v[i] = strtod(argv[i + 2], NULL);
                CGAffineTransform t = mg_translated_transform(
                    CGRectMake(0, 0, v[0], v[1]), v + 2, (uint32_t)strtoul(argv[8], NULL, 10),
                    atoi(argv[9]) != 0);
                printf("%.17g %.17g %.17g %.17g %.17g %.17g\n", t.a, t.b, t.c, t.d, t.tx, t.ty);
                return 0;
            }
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
