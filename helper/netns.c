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

#define BRIDGE_MAX 32
#define BRIDGE_BUF 16384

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
    *local_port = port;
    return 1;
}

static int recv_listener(int pair_fd) {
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

static int set_nonblock(int fd) {
    int flags = fcntl(fd, F_GETFL);
    return flags >= 0 && fcntl(fd, F_SETFL, flags | O_NONBLOCK) >= 0;
}

typedef struct {
    int a, b;
    int connecting;
    int a_eof, b_eof;
    int a_shut, b_shut;
    unsigned char ab[BRIDGE_BUF], ba[BRIDGE_BUF];
    size_t ab_off, ab_len, ba_off, ba_len;
} bridge_pair;

static void pair_close(bridge_pair *p) {
    if (p->a >= 0)
        close(p->a);
    if (p->b >= 0)
        close(p->b);
    memset(p, 0, sizeof *p);
    p->a = p->b = -1;
}

static void pump_read(int src, unsigned char *buf, size_t *off, size_t *len, int *eof, int *failed) {
    if (*off == *len)
        *off = *len = 0;
    size_t room = BRIDGE_BUF - *len;
    if (!room)
        return;
    ssize_t n = read(src, buf + *len, room);
    if (n > 0)
        *len += (size_t)n;
    else if (n == 0)
        *eof = 1;
    else if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR)
        *failed = 1;
}

static void pump_write(int dst, unsigned char *buf, size_t *off, size_t *len, int *failed) {
    if (*off == *len)
        return;
    ssize_t n = write(dst, buf + *off, *len - *off);
    if (n > 0) {
        *off += (size_t)n;
        if (*off == *len)
            *off = *len = 0;
    } else if (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
        *failed = 1;
    }
}

static void bridge_run(int srv_fd, int stop_fd, unsigned host_port) {
    signal(SIGPIPE, SIG_IGN);
    signal(SIGHUP, SIG_IGN);
    if (!set_nonblock(srv_fd))
        _exit(1);
    bridge_pair *pairs = calloc(BRIDGE_MAX, sizeof *pairs);
    if (!pairs)
        _exit(1);
    for (unsigned i = 0; i < BRIDGE_MAX; i++)
        pairs[i].a = pairs[i].b = -1;
    struct sockaddr_in dst;
    memset(&dst, 0, sizeof dst);
    dst.sin_family = AF_INET;
    dst.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    dst.sin_port = htons((uint16_t)host_port);
    for (;;) {
        struct pollfd fds[2 + 2 * BRIDGE_MAX];
        unsigned map[BRIDGE_MAX];
        unsigned active = 0;
        int has_free = 0;
        for (unsigned i = 0; i < BRIDGE_MAX; i++)
            if (pairs[i].a < 0)
                has_free = 1;
        fds[0] = (struct pollfd){stop_fd, POLLIN, 0};
        fds[1] = (struct pollfd){has_free ? srv_fd : -1, POLLIN, 0};
        for (unsigned i = 0; i < BRIDGE_MAX; i++) {
            bridge_pair *p = &pairs[i];
            if (p->a < 0 || p->b < 0)
                continue;
            short ev_a = 0, ev_b = 0;
            if (p->connecting) {
                ev_b = POLLOUT;
            } else {
                if (!p->a_eof && p->ab_len < BRIDGE_BUF)
                    ev_a |= POLLIN;
                if (p->ba_len > p->ba_off)
                    ev_a |= POLLOUT;
                if (!p->b_eof && p->ba_len < BRIDGE_BUF)
                    ev_b |= POLLIN;
                if (p->ab_len > p->ab_off)
                    ev_b |= POLLOUT;
            }
            map[active] = i;
            fds[2 + 2 * active] = (struct pollfd){p->a, ev_a, 0};
            fds[2 + 2 * active + 1] = (struct pollfd){p->b, ev_b, 0};
            active++;
        }
        if (poll(fds, 2 + 2 * active, -1) < 0) {
            if (errno == EINTR)
                continue;
            break;
        }
        if (fds[0].revents & (POLLIN | POLLHUP | POLLERR | POLLNVAL))
            break;
        if (fds[1].revents & POLLIN) {
            int net_fd = accept(srv_fd, NULL, NULL);
            if (net_fd >= 0) {
                unsigned slot = 0;
                while (slot < BRIDGE_MAX && pairs[slot].a >= 0)
                    slot++;
                int host_fd = slot < BRIDGE_MAX ? socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0) : -1;
                if (host_fd < 0 || !set_nonblock(net_fd) || !set_nonblock(host_fd)) {
                    close(net_fd);
                    if (host_fd >= 0)
                        close(host_fd);
                } else {
                    int rc = connect(host_fd, (struct sockaddr *)&dst, sizeof dst);
                    if (rc == 0 || errno == EINPROGRESS) {
                        pairs[slot].a = net_fd;
                        pairs[slot].b = host_fd;
                        pairs[slot].connecting = rc < 0;
                    } else {
                        close(net_fd);
                        close(host_fd);
                    }
                }
            }
        }
        for (unsigned k = 0; k < active; k++) {
            bridge_pair *p = &pairs[map[k]];
            short ra = fds[2 + 2 * k].revents;
            short rb = fds[2 + 2 * k + 1].revents;
            int failed = 0;
            if (p->connecting) {
                if (rb & (POLLOUT | POLLERR | POLLHUP)) {
                    int err = 0;
                    socklen_t elen = sizeof err;
                    if (getsockopt(p->b, SOL_SOCKET, SO_ERROR, &err, &elen) < 0 || err != 0)
                        failed = 1;
                    else
                        p->connecting = 0;
                }
            } else {
                if (ra & (POLLERR | POLLNVAL) || rb & (POLLERR | POLLNVAL))
                    failed = 1;
                if (!failed && (ra & (POLLIN | POLLHUP)) && !p->a_eof)
                    pump_read(p->a, p->ab, &p->ab_off, &p->ab_len, &p->a_eof, &failed);
                if (!failed && (rb & (POLLIN | POLLHUP)) && !p->b_eof)
                    pump_read(p->b, p->ba, &p->ba_off, &p->ba_len, &p->b_eof, &failed);
                if (!failed && (rb & POLLOUT))
                    pump_write(p->b, p->ab, &p->ab_off, &p->ab_len, &failed);
                if (!failed && (ra & POLLOUT))
                    pump_write(p->a, p->ba, &p->ba_off, &p->ba_len, &failed);
                if (!failed && p->a_eof && p->ab_off == p->ab_len && !p->b_shut) {
                    (void)shutdown(p->b, SHUT_WR);
                    p->b_shut = 1;
                }
                if (!failed && p->b_eof && p->ba_off == p->ba_len && !p->a_shut) {
                    (void)shutdown(p->a, SHUT_WR);
                    p->a_shut = 1;
                }
                if (!failed && p->a_shut && p->b_shut)
                    failed = 1;
            }
            if (failed)
                pair_close(p);
        }
    }
    for (unsigned i = 0; i < BRIDGE_MAX; i++)
        pair_close(&pairs[i]);
    free(pairs);
    close(srv_fd);
    close(stop_fd);
    _exit(0);
}

int rh_netns_bridge_start(int pair_fd, unsigned host_port, pid_t *bridge_pid, int *stop_fd) {
    *bridge_pid = -1;
    *stop_fd = -1;
    int srv_fd = recv_listener(pair_fd);
    if (srv_fd < 0)
        return 0;
    int stop[2];
    if (pipe(stop) < 0) {
        close(srv_fd);
        return 0;
    }
    pid_t pid = fork();
    if (pid < 0) {
        close(srv_fd);
        close(stop[0]);
        close(stop[1]);
        return 0;
    }
    if (pid == 0) {
        close(stop[1]);
        long limit = sysconf(_SC_OPEN_MAX);
        if (limit < 64 || limit > 4096)
            limit = 1024;
        for (int fd = 3; fd < (int)limit; fd++) {
            if (fd != srv_fd && fd != stop[0])
                close(fd);
        }
        bridge_run(srv_fd, stop[0], host_port);
    }
    close(srv_fd);
    close(stop[0]);
    *bridge_pid = pid;
    *stop_fd = stop[1];
    return 1;
}

void rh_netns_bridge_stop(pid_t bridge_pid, int stop_fd) {
    if (stop_fd >= 0)
        close(stop_fd);
    if (bridge_pid <= 0)
        return;
    for (int i = 0; i < 50; i++) {
        pid_t r = waitpid(bridge_pid, NULL, WNOHANG);
        if (r == bridge_pid || (r < 0 && errno != EINTR))
            return;
        (void)poll(NULL, 0, 10);
    }
    (void)kill(bridge_pid, SIGKILL);
    while (waitpid(bridge_pid, NULL, 0) < 0 && errno == EINTR) {
    }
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

int rh_netns_bridge_start(int pair_fd, unsigned host_port, pid_t *bridge_pid, int *stop_fd) {
    (void)pair_fd;
    (void)host_port;
    *bridge_pid = -1;
    *stop_fd = -1;
    return 0;
}

void rh_netns_bridge_stop(pid_t bridge_pid, int stop_fd) {
    (void)bridge_pid;
    (void)stop_fd;
}
#endif
