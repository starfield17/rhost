#include "state.h"
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <sys/wait.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
static int write_all(int fd, const unsigned char *data, size_t size) {
    size_t at = 0;
    while (at < size) {
        ssize_t n = write(fd, data + at, size - at);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            return 0;
        at += (size_t)n;
    }
    return 1;
}

static int handshake(int directory, const char *expected_image, const char **detail, int *err) {
    int input[2], output[2];
    if (pipe(input) < 0) {
        *detail = "handshake pipe";
        *err = errno;
        return 0;
    }
    if (pipe(output) < 0) {
        *detail = "handshake pipe";
        *err = errno;
        close(input[0]);
        close(input[1]);
        return 0;
    }
    pid_t child = fork();
    if (child == 0) {
        close(input[1]);
        close(output[0]);
        if (dup2(input[0], 0) < 0 || dup2(output[1], 1) < 0 || fchdir(directory) < 0)
            _exit(126);
        close(input[0]);
        close(output[1]);
        execl("./candidate", "./candidate", (char *)NULL);
        _exit(126);
    }
    close(input[0]);
    close(output[1]);
    if (child < 0) {
        *detail = "handshake fork";
        *err = errno;
        close(input[1]);
        close(output[0]);
        return 0;
    }
    unsigned char request[16] = {'R', 'H', '0', '1', 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0};
    errno = 0;
    int ok = write_all(input[1], request, 16);
    if (!ok) {
        *detail = "handshake write";
        *err = errno;
    }
    close(input[1]);
    unsigned char response[512];
    size_t size = 0;
    while (size < sizeof response) {
        errno = 0;
        ssize_t n = read(output[0], response + size, sizeof response - size);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) {
            if (ok) {
                *detail = "handshake read";
                *err = errno;
            }
            ok = 0;
            break;
        }
        if (!n)
            break;
        size += (size_t)n;
    }
    close(output[0]);
    if (size == sizeof response) {
        (void)kill(child, SIGKILL);
        if (ok)
            *detail = "handshake response oversized";
        ok = 0;
    }
    int status = 0;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    if (waited != child) {
        if (ok) {
            *detail = "handshake waitpid";
            *err = errno;
        }
        ok = 0;
    } else if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        if (ok)
            *detail = WIFSIGNALED(status) ? "candidate terminated by signal" : "candidate exited nonzero";
        ok = 0;
    }
    if (!ok)
        return 0;
    if (size < 17 || memcmp(response, "RH01", 4) || rh_u32(response + 4) != UINT32_C(0x80000001) || rh_u64(response + 8) != size - 16) {
        *detail = "invalid candidate probe frame";
        return 0;
    }
    rh_reader r = {response, size, 16, 0};
    if (rh_read_byte(&r) != 0) {
        *detail = "candidate refused probe";
        return 0;
    }
    char *digest = rh_read_text(&r), *os = rh_read_text(&r), *arch = rh_read_text(&r);
    uint32_t capabilities = rh_read_int(&r);
    char *boot = rh_read_text(&r), *image = rh_read_text(&r);
    const uint32_t limits[] = {8388608, 12582912, 8388608, 67108864, 1048576};
    for (size_t i = 0; i < sizeof limits / sizeof limits[0]; i++)
        if (rh_read_int(&r) != limits[i])
            ok = 0;
    if (!ok || !rh_done(&r)) {
        *detail = "invalid candidate probe limits";
        ok = 0;
    } else if (!digest || strcmp(digest, RHOST_SOURCE_DIGEST)) {
        *detail = "candidate source digest mismatch";
        ok = 0;
    } else if (!os || !*os || !arch || !*arch || (capabilities & 7) != 7 || !boot || (*boot && strlen(boot) != 36)) {
        *detail = "invalid candidate probe fields";
        ok = 0;
    } else if (!image || strcmp(image, expected_image)) {
        *detail = "candidate image digest mismatch";
        ok = 0;
    }
    free(digest);
    free(os);
    free(arch);
    free(boot);
    free(image);
    return ok;
}

int rh_install(const char *path, const char *executable, const char *expected_hash) {
    errno = 0;
    int directory = rh_directory(path, 1);
    struct stat info;
    int result = 1, lock = -1, fd = -1, err = 0;
    unsigned phase = 1;
    const char *detail = "cache directory";
    unsigned char *bytes = NULL;
    if (directory < 0 || fstat(directory, &info) < 0) {
        err = errno;
        goto done;
    }
    if (info.st_uid != geteuid() || (info.st_mode & 0077)) {
        detail = "unsafe cache directory permissions";
        goto done;
    }
    phase = 2;
    detail = "install lock";
    for (int attempt = 0; attempt < 8; attempt++) {
        errno = 0;
        lock = openat(directory, "install.lock", O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600);
        if (lock >= 0 || (errno != EINTR && errno != ENOENT))
            break;
    }
    if (lock < 0 || fstat(lock, &info) < 0) {
        err = errno;
        goto done;
    }
    if (!S_ISREG(info.st_mode) || info.st_uid != geteuid() || (info.st_mode & 0077)) {
        detail = "unsafe install lock";
        goto done;
    }
    while (flock(lock, LOCK_EX) < 0) {
        if (errno != EINTR) {
            err = errno;
            goto done;
        }
    }
    phase = 3;
    detail = "candidate read";
    errno = 0;
    fd = open(executable, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0 || fstat(fd, &info) < 0) {
        err = errno;
        goto done;
    }
    if (!S_ISREG(info.st_mode) || info.st_size <= 0 || info.st_size > RH_LIMIT) {
        detail = "invalid candidate file";
        goto done;
    }
    size_t size = (size_t)info.st_size, at = 0;
    bytes = malloc(size);
    if (!bytes) {
        detail = "candidate allocation";
        err = errno;
        goto done;
    }
    while (at < size) {
        ssize_t n = read(fd, bytes + at, size - at);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0) {
            if (n < 0)
                err = errno;
            goto done;
        }
        at += (size_t)n;
    }
    close(fd);
    fd = -1;
    unsigned char digest[32];
    char hash[65];
    rh_sha256(bytes, size, digest);
    rh_hex(digest, 32, hash);
    if (expected_hash && strcmp(hash, expected_hash)) {
        detail = "expected digest mismatch";
        goto done;
    }
    phase = 4;
    detail = "stage candidate";
    errno = 0;
    if (!rh_atomic(directory, "candidate", bytes, size)) {
        err = errno;
        goto done;
    }
    fd = openat(directory, "candidate", O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0 || fchmod(fd, 0700) < 0 || fsync(fd) < 0) {
        err = errno;
        goto done;
    }
    close(fd);
    fd = -1;
    phase = 5;
    detail = "candidate handshake";
    errno = 0;
    if (!handshake(directory, hash, &detail, &err))
        goto done;
    phase = 6;
    detail = "promote candidate";
    errno = 0;
    if (renameat(directory, "candidate", directory, "rhost-helper") < 0 || fsync(directory) < 0) {
        err = errno;
        goto done;
    }
    result = 0;
done:
    if (result != 0) {
        if (err)
            fprintf(stderr, "rhost helper installation failed at stage %u (%s: %s)\n", phase, detail, strerror(err));
        else
            fprintf(stderr, "rhost helper installation failed at stage %u (%s)\n", phase, detail);
    }
    free(bytes);
    if (fd >= 0)
        close(fd);
    if (lock >= 0)
        close(lock);
    if (directory >= 0)
        close(directory);
    return result;
}
