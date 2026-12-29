// SPDX-License-Identifier: MPL-2.0
// Linux disposable restore fixture only. Fail fsync on the destination
// parent after publication has appeared, including on retained retries.
#define _GNU_SOURCE
#include <errno.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

int fsync(int fd) {
    const char *parent = getenv("FIXTURE_SYNC_PARENT");
    const char *marker = getenv("FIXTURE_SYNC_MARKER");
    struct stat actual, wanted;
    if (parent && marker && !fstat(fd, &actual) && S_ISDIR(actual.st_mode)
        && !stat(parent, &wanted) && actual.st_dev == wanted.st_dev
        && actual.st_ino == wanted.st_ino && !access(marker, F_OK)) {
        errno = EIO;
        return -1;
    }
    return syscall(SYS_fsync, fd);
}
