/* macOS: moves the computer's clock for one program, without touching the real one.
 *
 *     cc -dynamiclib -O1 -o /tmp/clock.dylib clock.c
 *     DYLD_INSERT_LIBRARIES=/tmp/clock.dylib LB_CLOCK_FILE=/tmp/clock ladybirdd ...
 *
 * The file holds the seconds to add (it may be negative, and may change at any time). The clocks
 * that count from the start of the computer stay as they are, as when a real clock is set. Programs
 * of the system (/bin/sh, /usr/bin/nice) do not load it, and do not pass it on either: start the
 * test's own binary directly. Used by hand and by `soak.rs`.
 */
#include <fcntl.h>
#include <stdlib.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

static long moved(void) {
    const char *path = getenv("LB_CLOCK_FILE");
    if (!path) return 0;
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return 0;
    char text[32];
    ssize_t n = read(fd, text, sizeof text - 1);
    close(fd);
    if (n <= 0) return 0;
    text[n] = 0;
    return atol(text);
}

static int my_clock_gettime(clockid_t id, struct timespec *t) {
    int r = clock_gettime(id, t);
    if (r == 0 && id == CLOCK_REALTIME) t->tv_sec += moved();
    return r;
}

static int my_gettimeofday(struct timeval *t, void *zone) {
    int r = gettimeofday(t, zone);
    if (r == 0) t->tv_sec += moved();
    return r;
}

static time_t my_time(time_t *out) {
    time_t t = time(0) + moved();
    if (out) *out = t;
    return t;
}

#define REPLACE(name)                                                                  \
    __attribute__((used, section("__DATA,__interpose"))) static struct {               \
        const void *mine, *real;                                                       \
    } replace_##name = {(const void *)my_##name, (const void *)name}

REPLACE(clock_gettime);
REPLACE(gettimeofday);
REPLACE(time);
