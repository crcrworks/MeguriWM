#pragma once
#include <errno.h>
#include <libproc.h>
#include <stdint.h>
#include <string.h>
#include <sys/proc_info.h>
#include <sys/types.h>

typedef struct {
    int32_t pid;
    uint32_t uid;
    uint64_t start_us;
} MGDockIdentity;
static inline int mg_process_identity(pid_t pid, MGDockIdentity *out) {
    struct proc_bsdinfo info = {0};
    if (proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, sizeof(info)) != sizeof(info))
        return errno ? errno : ESRCH;
    *out = (MGDockIdentity){pid, info.pbi_uid,
                            info.pbi_start_tvsec * 1000000ull + info.pbi_start_tvusec};
    return 0;
}
#define MG_DOCK_EXECUTABLE "/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock"
