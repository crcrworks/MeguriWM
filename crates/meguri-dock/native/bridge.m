#include "process.h"
#import <AppKit/AppKit.h>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

uint32_t mg_user_id(void) { return getuid(); }
int mg_current_dock(MGDockIdentity *out) {
    @autoreleasepool {
        @try {
            NSArray<NSRunningApplication *> *apps =
                [NSRunningApplication runningApplicationsWithBundleIdentifier:@"com.apple.dock"];
            if (apps.count != 1)
                return ENOENT;
            if (!apps[0].finishedLaunching)
                return EAGAIN;
            return mg_process_identity(apps[0].processIdentifier, out);
        } @catch (NSException *e) {
            (void)e;
            return EIO;
        }
    }
}
int mg_peer_identity(int fd, MGDockIdentity *out) {
    uid_t uid;
    gid_t gid;
    pid_t pid = 0;
    socklen_t len = sizeof(pid);
    if (getpeereid(fd, &uid, &gid) || getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &len))
        return errno;
    int error = mg_process_identity(pid, out);
    if (!error && out->uid != uid)
        return EACCES;
    return error;
}
int mg_lock_file(const char *path) {
    int fd = open(path, O_RDWR | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (fd < 0)
        return -errno;
    struct stat st;
    int error = 0;
    if (fstat(fd, &st))
        error = errno;
    else if (!S_ISREG(st.st_mode) || st.st_uid != getuid() || (st.st_mode & 077) != 0 ||
             st.st_nlink != 1)
        error = EACCES;
    else if (flock(fd, LOCK_EX | LOCK_NB))
        error = errno;
    if (error) {
        close(fd);
        return -error;
    }
    return fd;
}
