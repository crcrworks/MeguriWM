#pragma once
#include <stdint.h>
#define P3_MAGIC 0x4d475033u
#define P3_MAX 32
enum { P3_PING, P3_SNAPSHOT, P3_APPLY, P3_STATE, P3_RESTORE, P3_STOP };
enum { P3_MOVE=1, P3_SYSTEM_ALPHA=2, P3_ALPHA=4, P3_ORDER=8 };
typedef struct {
    uint32_t wid, pid, flags;
    int32_t order;
    double x, y, system_alpha, alpha;
} P3Entry;
typedef struct {
    uint32_t magic, command, count, direct_move;
    P3Entry entries[P3_MAX];
} P3Request;
typedef struct {
    uint32_t magic;
    int32_t status, dock_pid, count;
    double build_ns, commit_ns;
    // bounds, transform, alpha, ordered-in, level, sublevel
    double state[14];
} P3Response;
