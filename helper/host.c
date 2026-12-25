#include "protocol.h"
#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#if defined(__FreeBSD__) || defined(__APPLE__)
#include <sys/types.h>
#include <sys/sysctl.h>
#endif
int rh_boot_id(char out[37]) {
    out[0] = 0;
#ifdef __linux__
    int fd = open("/proc/sys/kernel/random/boot_id", O_RDONLY | O_CLOEXEC);
    if (fd < 0)
        return 0;
    char bytes[38];
    size_t used = 0;
    int valid = 1;
    while (used < sizeof bytes) {
        ssize_t n = read(fd, bytes + used, sizeof bytes - used);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) {
            valid = 0;
            break;
        }
        if (!n)
            break;
        used += (size_t)n;
    }
    close(fd);
    if (!valid || (used != 36 && !(used == 37 && bytes[36] == '\n')))
        return 0;
    for (size_t i = 0; i < 36; i++) {
        if (i == 8 || i == 13 || i == 18 || i == 23) {
            if (bytes[i] != '-')
                return 0;
        } else if (!((bytes[i] >= '0' && bytes[i] <= '9') || (bytes[i] >= 'a' && bytes[i] <= 'f')))
            return 0;
    }
    memcpy(out, bytes, 36);
    out[36] = 0;
    return 1;
#elif defined(__FreeBSD__)
    /* kern.boottime can move on clock corrections. Use the per-boot random bytes. */
    unsigned char id[16] = {0}, zero[16] = {0};
    size_t size = sizeof id;
    if (sysctlbyname("kern.boot_id", id, &size, NULL, 0) < 0 || size != sizeof id || !memcmp(id, zero, sizeof id))
        return 0;
    char hex[33];
    rh_hex(id, sizeof id, hex);
    for (size_t i = 0, j = 0; i < 36; i++)
        out[i] = (i == 8 || i == 13 || i == 18 || i == 23) ? '-' : hex[j++];
    out[36] = 0;
    return 1;
#elif defined(__APPLE__)
    char bytes[64];
    size_t size = sizeof bytes;
    if (sysctlbyname("kern.bootsessionuuid", bytes, &size, NULL, 0) < 0)
        return 0;
    if (size != 36 && !(size == 37 && bytes[36] == '\0'))
        return 0;
    int nonzero = 0;
    for (size_t i = 0; i < 36; i++) {
        char c = bytes[i];
        if (i == 8 || i == 13 || i == 18 || i == 23) {
            if (c != '-') {
                out[0] = 0;
                return 0;
            }
            out[i] = '-';
        } else {
            if (c >= 'A' && c <= 'F')
                c = (char)(c - 'A' + 'a');
            if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) {
                out[0] = 0;
                return 0;
            }
            if (c != '0')
                nonzero = 1;
            out[i] = c;
        }
    }
    if (!nonzero) {
        out[0] = 0;
        return 0;
    }
    out[36] = 0;
    return 1;
#else
    return 0;
#endif
}

const char *rh_context_error(void) {
    const char *expected = getenv("RHOST_EXPECT_BOOT_ID");
    if (!expected || !*expected)
        return NULL;
    char actual[37];
    if (!rh_boot_id(actual))
        return "CONTEXT_UNAVAILABLE";
    return strcmp(expected, actual) ? "CONTEXT_CHANGED" : NULL;
}
