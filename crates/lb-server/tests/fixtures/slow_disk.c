/* A disk that is slow or full, for one program.
 *
 *     cc -dynamiclib -O1 -o /tmp/disk.dylib slow_disk.c                       (macOS)
 *     DYLD_INSERT_LIBRARIES=/tmp/disk.dylib LB_DISK=/tmp/how ladybirdd ...
 *     cc -shared -fPIC -O1 -o /tmp/disk.so slow_disk.c -ldl                   (Linux)
 *     LD_PRELOAD=/tmp/disk.so LB_DISK=/tmp/how ladybirdd ...
 *
 * The file says how it is, and may change at any time: "full", or the milliseconds that one fsync takes longer.
 * Without it the disk is as it is. Used by `handover_load.rs`.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void how_it_is(char *text, size_t room) {
    text[0] = 0;
    const char *path = getenv("LB_DISK");
    int fd = path ? open(path, O_RDONLY | O_CLOEXEC) : -1;
    if (fd < 0) return;
    ssize_t n = read(fd, text, room - 1);
    close(fd);
    text[n > 0 ? n : 0] = 0;
}

/* Everything that has to be safe takes its time, or fails. */
static int cannot_sync(void) {
    char how[32];
    how_it_is(how, sizeof how);
    if (!strcmp(how, "full")) {
        errno = ENOSPC;
        return 1;
    }
    for (long ms = atol(how); ms > 0; ms -= 100) usleep(1000 * (ms < 100 ? ms : 100));
    return 0;
}

/* No file can grow. Terminals, sockets and pipes are no files. */
static int cannot_write(int fd) {
    struct stat s;
    char how[32];
    if (fstat(fd, &s) || !S_ISREG(s.st_mode)) return 0;
    how_it_is(how, sizeof how);
    if (strcmp(how, "full")) return 0;
    errno = ENOSPC;
    return 1;
}

#ifdef __APPLE__
static int my_fsync(int fd) { return cannot_sync() ? -1 : fsync(fd); }

static int my_fcntl(int fd, int what, ...) {
    va_list more;
    va_start(more, what);
    void *arg = va_arg(more, void *);
    va_end(more);
    if ((what == F_FULLFSYNC || what == F_BARRIERFSYNC) && cannot_sync()) return -1;
    return fcntl(fd, what, arg);
}

static ssize_t my_write(int fd, const void *b, size_t n) {
    return cannot_write(fd) ? -1 : write(fd, b, n);
}

static ssize_t my_pwrite(int fd, const void *b, size_t n, off_t at) {
    return cannot_write(fd) ? -1 : pwrite(fd, b, n, at);
}

#define REPLACE(name)                                                                  \
    __attribute__((used, section("__DATA,__interpose"))) static struct {               \
        const void *mine, *real;                                                       \
    } replace_##name = {(const void *)my_##name, (const void *)name}

REPLACE(fsync);
REPLACE(fcntl);
REPLACE(write);
REPLACE(pwrite);
#else
#define REAL(name) __typeof__(&name) real = (__typeof__(&name))dlsym(RTLD_NEXT, #name)

#define SYNC(name)                                                                     \
    int name(int fd) {                                                                 \
        REAL(name);                                                                    \
        return cannot_sync() ? -1 : real(fd);                                          \
    }

SYNC(fsync)
SYNC(fdatasync)

ssize_t write(int fd, const void *b, size_t n) {
    REAL(write);
    return cannot_write(fd) ? -1 : real(fd, b, n);
}

ssize_t pwrite(int fd, const void *b, size_t n, off_t at) {
    REAL(pwrite);
    return cannot_write(fd) ? -1 : real(fd, b, n, at);
}

ssize_t pwrite64(int fd, const void *b, size_t n, off64_t at) {
    REAL(pwrite64);
    return cannot_write(fd) ? -1 : real(fd, b, n, at);
}
#endif
