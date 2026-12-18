#define _GNU_SOURCE
#include "lazy.h"
#include "mux.h"
#include <stdlib.h>
#include <unistd.h>
#ifdef __linux__
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/wait.h>
static char path[] = "/tmp/rhost-lazy-XXXXXX";
static int device = -1, comm = -1, root = -1, control[2] = { -1, -1}, mounted;
static pid_t mounter = -1;
static uint64_t until;
static int receive_fd(int socket_fd) {
    char byte;
    struct iovec io = { &byte, 1};
    union {
        struct cmsghdr align;
        char bytes[CMSG_SPACE(sizeof(int))];
    } data;
    struct msghdr msg = {0};
    msg.msg_iov = &io;
    msg.msg_iovlen = 1;
    msg.msg_control = data.bytes;
    msg.msg_controllen = sizeof data.bytes;
    struct pollfd p = {socket_fd, POLLIN, 0};
    if (poll(&p, 1, 5000) <= 0 || recvmsg(socket_fd, &msg, MSG_CMSG_CLOEXEC) != 1)
        return -1;
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    if (!c || c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS || c->cmsg_len != CMSG_LEN(sizeof(int)) || (msg.msg_flags & MSG_CTRUNC))
        return -1;
    int fd;
    memcpy(&fd, CMSG_DATA(c), sizeof fd);
    return fd;
}

static void detach_stdio(void) {
    int fd = open("/dev/null", O_RDWR);
    if (fd < 0 || dup2(fd, 0) < 0 || dup2(fd, 1) < 0)
        _exit(127);
    close(fd);
}
static int mount_device(void) {
    int probe = open("/dev/fuse", O_RDWR | O_CLOEXEC);
    if (probe < 0)
        return 0;
    struct stat expected,
    actual;
    int valid = fstat(probe, &expected) == 0 && S_ISCHR(expected.st_mode);
    close(probe);
    if (!valid)
        return 0;
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair) < 0)
        return 0;
    comm = pair[0];
    mounter = fork();
    if (!mounter) {
        close(comm);
        detach_stdio();
        char number[32];
        snprintf(number, sizeof number, "%d", pair[1]);
        if (setenv("_FUSE_COMMFD", number, 1) < 0)
            _exit(127);
        execlp("fusermount3", "fusermount3", "-o", "fsname=rhost,max_read=131072,default_permissions,nosuid,nodev,auto_unmount", "--", path, (char *)NULL);
        _exit(127);
    }
    close(pair[1]);
    if (mounter < 0)
        return 0;
    device = receive_fd(comm);
    if (device < 0 || fstat(device, &actual) < 0 || !S_ISCHR(actual.st_mode) || actual.st_rdev != expected.st_rdev)
        return 0;
    struct pollfd init = {device, POLLIN, 0};
    return poll(&init, 1, 5000) > 0 && lazy_request(device, 1);
}
static void drop(int *fd) {
    if (*fd >= 0)
        close(*fd);
    *fd = -1;
}

static void reap(pid_t pid) {
    if (pid <= 0)
        return;
    uint64_t end = rh_millis() + 2000;
    while (rh_millis() < end) {
        pid_t result = waitpid(pid, NULL, WNOHANG);
        if (result == pid || (result < 0 && errno != EINTR))
            return;
        (void)poll(NULL, 0, 10);
    }
    (void)kill(pid, SIGKILL);
    while (waitpid(pid, NULL, 0) < 0 && errno == EINTR) {
    }
}

static int cleanup_failed;
void lazy_close(void) {
    drop(&root);
    drop(&device);
    /* auto_unmount holds the communication socket until its last owner
     * disappears, including abrupt helper death. Verify removal explicitly. */
    drop(&comm);
    reap(mounter);
    mounter = -1;
    if (mounted && rmdir(path) < 0 && errno != ENOENT) {
        cleanup_failed = 1;
        if (errno != EBUSY)
            return;
        pid_t pid = fork();
        if (!pid) {
            detach_stdio();
            execlp("fusermount3", "fusermount3", "-uz", "--", path, (char *)NULL);
            _exit(127);
        }
        reap(pid);
        cleanup_failed = rmdir(path) < 0 && errno != ENOENT;
    }
    mounted = 0;
}
int lazy_mount(rh_start *q) {
    if (!mkdtemp(path))
        return 0;
    mounted = 1;
    if (!mount_device() || (root = open(path, O_PATH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)) < 0 || socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, control) < 0)
        return 0;
    if (!lazy_store())
        return 0;
    q->lease = control[1];
    return 1;
}

int lazy_active(void) {return mounted;
} void lazy_monitor(void) {
    drop(&device);
    drop(&comm);
    drop(&control[0]);
    lazy_free();
}
int lazy_enter(void) {return fchdir(root) == 0;
} static int exact(unsigned char *to, size_t n) {
    while (n) {
        uint64_t now = rh_millis();
        struct pollfd p[2] = {
            {0, POLLIN, 0},
            {control[0], POLLIN, 0}
        };
        if (now >= until || poll(p, 2, (int)(until - now)) <= 0 || p[1].revents)
            return 0;
        ssize_t got = read(0, to, n);
        if (got <= 0)
            return 0;
        to += got;
        n -= (size_t)got;
    }
    return 1;
}

static int broken;
int lazy_fetch(unsigned op, uint32_t source, uint64_t offset, rh_reader *reply) {
    static unsigned char data[BLOCK + 1];
    rh_buf b = {0};
    rh_byte(&b, op);
    rh_int(&b, source);
    rh_long(&b, offset);
    int sent = !rh_emit(RH_FETCH, &b);
    free(b.data);
    unsigned char h[RH_MUX_HEADER];
    if (!sent || !exact(h, sizeof h) || memcmp(h, "RH02", 4) || rh_u64(h + 4) != rh_mux_reply_id() || rh_u32(h + 12) != RH_FETCH)
        goto fail;
    size_t n = rh_u32(h + 16);
    if (!n || n > sizeof data || !exact(data, n))
        goto fail;
    if (data[0])
        return 0;
    *reply = (rh_reader) {data, n, 1, 0};
    return 1;
fail:
    broken = 1;
    return 0;
}

int lazy_serve(rh_start *q, int directory) {
    drop(&control[1]);
    drop(&root);
    until = rh_millis() + q->wait;
    unsigned char done = 0;
    while (!broken) {
        struct pollfd p[3] = {
            {0, POLLIN, 0},
            {control[0], POLLIN, 0},
            {device, POLLIN, 0}
        };
        uint64_t now = rh_millis();
        if (now >= until || poll(p, 3, (int)(until - now)) <= 0 || p[0].revents)
            break;
        if (p[1].revents) {
            if (read(control[0], &done, 1) != 1)
                done = 0;
            break;
        }
        if (!lazy_request(device, 0))
            break;
    }
    lazy_close();
    if (lazy_receipt(directory, q, !done || cleanup_failed) && done) {
        ssize_t acknowledged = write(control[0], &done, 1);
        (void)acknowledged;
    }
    drop(&control[0]);
    lazy_free();
    return done;
}
#else
int lazy_mount(rh_start *q) {
    (void)q;
    return 0;
}

void lazy_monitor(void) {} int lazy_enter(void) {return 0;
} int lazy_active(void) {return 0;
} int lazy_serve(rh_start *q, int directory) {
    (void)q;
    (void)directory;
    return 0;
}

void lazy_close(void) {}
#endif
