/* Unprivileged Linux network namespace isolation and egress loopback bridge. */
#define _GNU_SOURCE
#include "netns.h"
#include "protocol.h"
#include <stdlib.h>
#include <unistd.h>
#ifdef __linux__
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <net/if.h>
#include <netinet/in.h>
#include <poll.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/wait.h>


static int proc_write(const char *name, const char *data) {
    int fd = open(name, O_WRONLY | O_CLOEXEC);
    if (fd < 0)
        return 0;
    int ok = write(fd, data, strlen(data)) == (ssize_t)strlen(data);
    close(fd);
    return ok;
}

static int loopback_up(void) {
    int fd = socket(AF_INET, SOCK_DGRAM | SOCK_CLOEXEC, 0);
    if (fd < 0)
        return 0;
    struct ifreq ifr;
    memset(&ifr, 0, sizeof ifr);
    strcpy(ifr.ifr_name, "lo");
    int ok = ioctl(fd, SIOCGIFFLAGS, &ifr) == 0;
    if (ok) {
        ifr.ifr_flags |= IFF_UP;
        ok = ioctl(fd, SIOCSIFFLAGS, &ifr) == 0;
    }
    close(fd);
    return ok;
}

int rh_netns_enter(int in_userns) {
    if (!in_userns) {
        char uid[64], gid[64];
        snprintf(uid, sizeof uid, "%u %u 1", geteuid(), geteuid());
        snprintf(gid, sizeof gid, "%u %u 1", getegid(), getegid());
        if (unshare(CLONE_NEWUSER | CLONE_NEWNET) < 0)
            return 0;
        if (!proc_write("/proc/self/setgroups", "deny") || !proc_write("/proc/self/uid_map", uid) || !proc_write("/proc/self/gid_map", gid))
            return 0;
    } else if (unshare(CLONE_NEWNET) < 0) {
        return 0;
    }
    return loopback_up();
}

int rh_netns_probe(void) {
    pid_t pid = fork();
    if (pid < 0)
        return 0;
    if (pid == 0)
        _exit(rh_netns_enter(0) ? 0 : 1);
    int status = 0;
    while (waitpid(pid, &status, 0) < 0) {
        if (errno != EINTR)
            return 0;
    }
    return WIFEXITED(status) && WEXITSTATUS(status) == 0;
}

int rh_netns_send_listener(int pair_fd, unsigned *local_port) {
    int fd = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0)
        return 0;
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof addr);
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    socklen_t len = sizeof addr;
    if (bind(fd, (struct sockaddr *)&addr, len) < 0 || getsockname(fd, (struct sockaddr *)&addr, &len) < 0 || listen(fd, 16) < 0) {
        close(fd);
        return 0;
    }
    unsigned port = ntohs(addr.sin_port);
    unsigned char payload[4];
    rh_put32(payload, port);
    struct iovec io = {payload, sizeof payload};
    union {
        struct cmsghdr align;
        char bytes[CMSG_SPACE(sizeof(int))];
    } ctrl;
    memset(&ctrl, 0, sizeof ctrl);
    struct msghdr msg;
    memset(&msg, 0, sizeof msg);
    msg.msg_iov = &io;
    msg.msg_iovlen = 1;
    msg.msg_control = ctrl.bytes;
    msg.msg_controllen = sizeof ctrl.bytes;
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), &fd, sizeof fd);
    ssize_t sent;
    do {
        sent = sendmsg(pair_fd, &msg, MSG_NOSIGNAL);
    } while (sent < 0 && errno == EINTR);
    close(fd);
    if (sent != (ssize_t)sizeof payload)
        return 0;
    /* No execution until the RH02 owner has installed this exact socket. */
    struct pollfd p = {pair_fd, POLLIN, 0};
    int ready;
    do {
        ready = poll(&p, 1, 5000);
    } while (ready < 0 && errno == EINTR);
    unsigned char ack;
    if (ready <= 0 || read(pair_fd, &ack, 1) != 1 || ack != 1)
        return 0;
    *local_port = port;
    return 1;
}

int rh_netns_recv_listener(int pair_fd) {
    unsigned char payload[4];
    struct iovec io = {payload, sizeof payload};
    union {
        struct cmsghdr align;
        char bytes[CMSG_SPACE(sizeof(int))];
    } ctrl;
    memset(&ctrl, 0, sizeof ctrl);
    struct msghdr msg;
    memset(&msg, 0, sizeof msg);
    msg.msg_iov = &io;
    msg.msg_iovlen = 1;
    msg.msg_control = ctrl.bytes;
    msg.msg_controllen = sizeof ctrl.bytes;
    struct pollfd p = {pair_fd, POLLIN, 0};
    int ready;
    do {
        ready = poll(&p, 1, 5000);
    } while (ready < 0 && errno == EINTR);
    if (ready <= 0)
        return -1;
    ssize_t n;
    do {
        n = recvmsg(pair_fd, &msg, MSG_CMSG_CLOEXEC);
    } while (n < 0 && errno == EINTR);
    if (n != (ssize_t)sizeof payload || (msg.msg_flags & MSG_CTRUNC))
        return -1;
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    if (!c || c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS || c->cmsg_len != CMSG_LEN(sizeof(int)))
        return -1;
    int fd = -1;
    memcpy(&fd, CMSG_DATA(c), sizeof fd);
    return fd;
}

#else
int rh_netns_probe(void) {
    return 0;
}

int rh_netns_enter(int in_userns) {
    (void)in_userns;
    return 0;
}

int rh_netns_send_listener(int pair_fd, unsigned *local_port) {
    (void)pair_fd;
    (void)local_port;
    return 0;
}

int rh_netns_recv_listener(int pair_fd) {
    (void)pair_fd;
    return -1;
}
#endif
