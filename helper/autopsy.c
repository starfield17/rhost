/* Read-only, bounded Linux live evidence. Only the monitor knows the group.
 * The observer does all procfs walking, outside the monitor's drain loop. */
#include "state.h"
#include <dirent.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#define PIDS 128
#define LINKS 512
void rh_members(int fd, pid_t child, const rh_cgroup *group) {
    unsigned char reply[8 + 4 * PIDS];
    rh_put32(reply, (uint32_t)child);
    unsigned count = 0;
    if (group) {
        int list = openat(group->leaf, "cgroup.procs", O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
        if (list < 0)
            return;
        FILE *file = fdopen(list, "r");
        if (!file) {
            close(list);
            return;
        }
        unsigned pid;
        while (count < PIDS && fscanf(file, "%u", &pid) == 1) {
            rh_put32(reply + 8 + 4 * count, pid);
            count++;
        }
        fclose(file);
        if (!count)
            return;
    }
    rh_put32(reply + 4, count);
    ssize_t sent = write(fd, reply, 8 + 4 * count);
    (void)sent;
}
#ifdef __linux__
typedef struct {
    unsigned pid, fd, socket, mode;
    unsigned long long inode;
    char local[48], remote[48], state[4];
} endpoint;
typedef struct {
    unsigned leader, count, nlinks, partial;
    endpoint links[LINKS];
    rh_buf processes;
} snapshot;
static int members(int directory, unsigned *leader, unsigned ids[PIDS]) {
    int fd = rh_control_open(directory);
    if (fd < 0)
        return -1;
    unsigned char tag = 5, reply[8 + 4 * PIDS];
    size_t used = 0;
    if (write(fd, &tag, 1) == 1)
        while (used < sizeof reply) {
            ssize_t n = read(fd, reply + used, sizeof reply - used);
        if (n <= 0)
            break;
        used += (size_t)n;
    }
    close(fd);
    if (used < 8 || !rh_u32(reply))
        return -1;
    unsigned count = rh_u32(reply + 4);
    if (count > PIDS || used != 8 + 4 * count)
        return -1;
    *leader = rh_u32(reply);
    for (unsigned i = 0; i < count; i++)
        ids[i] = rh_u32(reply + 8 + 4 * i);
    return (int)count;
}

static FILE *proc(unsigned pid, const char *name) {
    char path[96];
    snprintf(path, sizeof path, "/proc/%u/%s", pid, name);
    return fopen(path, "r");
}

static void descriptors(snapshot * s, unsigned pid) {
    char path[96], target[80], line[128];
    snprintf(path, sizeof path, "/proc/%u/fd", pid);
    DIR *d = opendir(path);
    if (!d) {
        s->partial = 1;
        return;
    }
    struct dirent *de;
    unsigned scanned = 0;
    while ((de = readdir(d))) {
        if (de->d_name[0] == '.')
            continue;
        if (++scanned > 1024 || s->nlinks >= LINKS) {
            s->partial = 1;
            break;
        }
        ssize_t n = readlinkat(dirfd(d), de->d_name, target, sizeof target - 1);
        if (n < 0) {
            s->partial = 1;
            continue;
        }
        target[n] = 0;
        unsigned long long inode;
        int socket = sscanf(target, "socket:[%llu]", &inode) == 1;
        if (!socket && sscanf(target, "pipe:[%llu]", &inode) != 1)
            continue;
        unsigned fd = (unsigned)strtoul(de->d_name, NULL, 10);
        snprintf(path, sizeof path, "fdinfo/%u", fd);
        FILE *info = proc(pid, path);
        unsigned mode = 3;
        if (info) {
            unsigned flags;
            while (fgets(line, sizeof line, info))
                if (sscanf(line, "flags: %o", &flags) == 1) {
                    mode = flags & O_ACCMODE;
                break;
            }
            fclose(info);
        }
        if (mode == 3)
            s->partial = 1;
        s->links[s->nlinks++] = (endpoint) {
            .pid = pid, .fd = fd, .socket = socket, .mode = mode, .inode = inode
        };
    }
    closedir(d);
}

static void process(snapshot * s, unsigned pid, int grouped) {
    FILE *f = proc(pid, "stat");
    if (!f) {
        if (grouped)
            s->partial = 1;
        return;
    }
    char line[4096], state, comm[64] = {0}, wait[128] = {0};
    size_t n = fread(line, 1, sizeof line - 1, f);
    line[n] = 0;
    fclose(f);
    char *end = strrchr(line, ')'), *start = strchr(line, '(');
    unsigned parent, pgid;
    if (!start || !end || end <= start || sscanf(end + 1, " %c %u %u", &state, &parent, &pgid) != 3) {
        s->partial = 1;
        return;
    }
    if (!grouped && pgid != s->leader)
        return;
    if (s->count == PIDS) {
        s->partial = 1;
        return;
    }
    *end = 0;
    for (size_t i = 0; i < sizeof comm - 1 && start[i + 1]; i++) {
        unsigned char c = (unsigned char)start[i + 1];
        comm[i] = c >= 32 && c < 127 ? (char)c : '?';
    }
    f = proc(pid, "wchan");
    if (f) {
        if (fscanf(f, "%127s", wait) != 1 || !strcmp(wait, "0"))
            wait[0] = 0;
        fclose(f);
    }
    unsigned long long rss = UINT64_MAX;
    f = proc(pid, "status");
    if (f) {
        while (fgets(line, sizeof line, f))
            if (sscanf(line, "VmRSS: %llu", &rss) == 1)
                break;
        fclose(f);
    }
    rh_buf *b = &s->processes;
    rh_int(b, pid);
    rh_int(b, parent);
    rh_int(b, pgid);
    rh_text(b, comm);
    rh_byte(b, state);
    rh_text(b, wait);
    rh_long(b, rss);
    s->count++;
    descriptors(s, pid);
}

static void tcp(snapshot * s, const char *name) {
    FILE *file = fopen(name, "r");
    if (!file) {
        s->partial = 1;
        return;
    }
    char line[1024], local[48], remote[48], state[4];
    unsigned rows = 0;
    while (fgets(line, sizeof line, file)) {
        if (++rows > 16384) {
            s->partial = 1;
            break;
        }
        unsigned long long inode;
        if (sscanf(line, "%*s %47s %47s %3s %*s %*s %*s %*s %*s %llu", local, remote, state, &inode) != 4 || !inode)
            continue;
        for (unsigned i = 0; i < s->nlinks; i++) {
            endpoint * e = s->links + i;
            if (e->socket && e->inode == inode) {
                strcpy(e->local, local);
                strcpy(e->remote, remote);
                strcpy(e->state, state);
            }
        }
    }
    fclose(file);
}

static int collect(snapshot * s, int directory) {
    unsigned ids[PIDS];
    int count = members(directory, &s->leader, ids);
    if (count < 0)
        return 0;
    if (count) {
        if (count == PIDS)
            s->partial = 1;
        for (int i = 0; i < count; i++)
            process(s, ids[i], 1);
    } else {
        DIR *dir = opendir("/proc");
        if (!dir)
            return 0;
        struct dirent *de;
        unsigned scanned = 0;
        process(s, s->leader, 0);
        while ((de = readdir(dir))) {
            unsigned pid = (unsigned)strtoul(de->d_name, NULL, 10);
            if (!pid || pid == s->leader)
                continue;
            if (++scanned > 32768 || s->count == PIDS) {
                s->partial = 1;
                break;
            }
            process(s, pid, 0);
        }
        closedir(dir);
    }
    for (unsigned i = 0; i < s->nlinks; i++)
        if (s->links[i].socket) {
            tcp(s, "/proc/net/tcp");
        tcp(s, "/proc/net/tcp6");
        break;
    }
    unsigned leader = 0;
    return s->count && !s->processes.failed && members(directory, &leader, ids) >= 0 && leader == s->leader;
}

/* An open descriptor is evidence of a possible peer, not proof of a
 * particular blocked syscall. Match complementary pipe ends or reverse TCP tuples. */
static int peer(const endpoint * a, const endpoint * b) {
    if (a == b || a->socket != b->socket)
        return 0;
    if (a->socket)
        return a->local[0] && !strcmp(a->local, b->remote) && !strcmp(a->remote, b->local);
    return a->inode == b->inode && a->mode < 3 && b->mode < 3 && (a->mode != b->mode || a->mode == 2);
}
#endif
int rh_autopsy(uint32_t kind, rh_state *state, const char *key, int directory) {
    rh_status status;
    if (!rh_current_status(directory, &status))
        return rh_refuse(kind, "STATE_UNAVAILABLE", "cannot read Run status");
    rh_buf b = {0};
    rh_byte(&b, 0);
    rh_record(&b, state, key, &status);
    rh_byte(&b, status.cgroup);
    rh_byte(&b, status.population);
    if (status.state == 4) {
        rh_byte(&b, 0);
    } else {
#ifdef __linux__
        snapshot * s = calloc(1, sizeof *s);
        if (!s || status.state != 3 || !collect(s, directory)) {
            if (s)
                free(s->processes.data);
            free(s);
            free(b.data);
            return rh_refuse(kind, "RUN_CONTROL_UNAVAILABLE", "live monitor or process evidence unavailable");
        }
        rh_byte(&b, 1);
        rh_int(&b, s->leader);
        rh_byte(&b, s->partial);
        rh_int(&b, s->count);
        rh_raw(&b, s->processes.data, s->processes.size);
        rh_int(&b, s->nlinks);
        for (unsigned i = 0; i < s->nlinks; i++) {
            endpoint * e = s->links + i;
            rh_int(&b, e->pid);
            rh_int(&b, e->fd);
            rh_byte(&b, e->socket);
            rh_byte(&b, e->mode);
            rh_long(&b, e->inode);
            rh_text(&b, e->local);
            rh_text(&b, e->remote);
            rh_text(&b, e->state);
            unsigned count = 0;
            for (unsigned j = 0; j < s->nlinks; j++)
                if (peer(e, s->links + j))
                    count++;
            rh_int(&b, count);
            for (unsigned j = 0; j < s->nlinks; j++)
                if (peer(e, s->links + j))
                    rh_int(&b, j);
        }
        free(s->processes.data);
        free(s);
#else
        free(b.data);
        return rh_refuse(kind, "UNSUPPORTED_REMOTE_OS", "live autopsy requires Linux procfs");
#endif
    }
    int result = rh_emit(kind, &b);
    free(b.data);
    return result;
}
