#pragma once
#include <stdint.h>
#define POC_MAGIC 0x4d475031u
#define POC_MAX 20
enum { PING, SNAPSHOT, FRAME, OPERATE, RESTORE, STOP, STATE };
typedef struct { uint32_t wid, reserved; double t[6]; } PEntry;
typedef struct {
    uint32_t magic, command, count, method;
    uint32_t operation, target, relative, owner_pid;
    double value[8];
    PEntry entries[POC_MAX];
} PRequest;
typedef struct {
    uint32_t magic; int32_t status, dock_pid, count;
    double build_ns, commit_ns, service_ns;
    double state[16];
    uint64_t tags;
} PResponse;
