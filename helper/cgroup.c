/* Opt-in Linux cgroup v2 containment under an operator-selected delegation. */
#include "state.h"
#include "cgroup.h"
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/vfs.h>
#endif
void rh_cgroup_close(rh_cgroup *group, int remove_leaf) {
    if (group->kill >= 0)
        close(group->kill);
    if (group->events >= 0)
        close(group->events);
    if (group->procs >= 0)
        close(group->procs);
    if (group->leaf >= 0)
        close(group->leaf);
    if (group->parent >= 0) {
        if (remove_leaf && group->name[0])
            (void) unlinkat(group->parent, group->name, AT_REMOVEDIR);
        close(group->parent);
    }
    *group = (rh_cgroup)RH_CGROUP_INIT;
}

int rh_cgroup_parent(rh_cgroup *group) {
#ifdef __linux__
    group->parent = rh_directory(getenv("RHOST_CGROUP_ROOT"), 0);
    struct statfs info;
    return group->parent >= 0 && fstatfs(group->parent, &info) == 0 && info.f_type == 0x63677270 && faccessat(group->parent, ".", W_OK, 0) == 0;
#else
    (void)group;
    return 0;
#endif
}

static int write_once(int fd, const char *value, size_t count) {
    ssize_t n;
    do {
        n = write(fd, value, count);
    } while (n < 0 && errno == EINTR);
    return n == (ssize_t)count;
}

#ifdef __linux__
static void enable_controller(int parent, const char *controller) {
    int fd = openat(parent, "cgroup.subtree_control", O_WRONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0)
        return;
    char text[32];
    int n = snprintf(text, sizeof text, "+%s", controller);
    if (n > 0 && (size_t)n < sizeof text)
        (void)write_once(fd, text, (size_t)n);
    close(fd);
}

static int apply_limit(const rh_cgroup *group, const char *controller, const char *file, const char *value) {
    int fd = openat(group->leaf, file, O_WRONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0 && errno == ENOENT) {
        enable_controller(group->parent, controller);
        fd = openat(group->leaf, file, O_WRONLY | O_NOFOLLOW | O_CLOEXEC);
    }
    if (fd < 0)
        return 0;
    int ok = write_once(fd, value, strlen(value));
    close(fd);
    return ok;
}
#endif

int rh_cgroup_prepare(rh_cgroup *group, const rh_cgroup_limits *limits) {
#ifdef __linux__
    char name[40] = "rhost-";
    if (!rh_random(name + 6, 16) || mkdirat(group->parent, name, 0700) < 0)
        goto fail;
    strcpy(group->name, name);
    group->leaf = openat(group->parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (group->leaf < 0)
        goto fail;
    group->procs = openat(group->leaf, "cgroup.procs", O_WRONLY | O_NOFOLLOW | O_CLOEXEC);
    group->events = openat(group->leaf, "cgroup.events", O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    group->kill = openat(group->leaf, "cgroup.kill", O_WRONLY | O_NOFOLLOW | O_CLOEXEC);
    if (group->procs < 0 || group->events < 0 || group->kill < 0 || rh_cgroup_population(group) != 1)
        goto fail;
    if (limits) {
        char buf[64];
        if (limits->memory_max) {
            int n = snprintf(buf, sizeof buf, "%llu", (unsigned long long)limits->memory_max);
            if (n <= 0 || (size_t)n >= sizeof buf || !apply_limit(group, "memory", "memory.max", buf))
                goto fail;
            int swap = openat(group->leaf, "memory.swap.max", O_WRONLY | O_NOFOLLOW | O_CLOEXEC);
            if (swap < 0 && errno != ENOENT)
                goto fail;
            if (swap >= 0) {
                int ok = write_once(swap, "0", 1);
                if (close(swap) < 0 || !ok)
                    goto fail;
            }
        }
        if (limits->cpu_max_percent) {
            unsigned long long quota = (unsigned long long)limits->cpu_max_percent * 1000ULL;
            int n = snprintf(buf, sizeof buf, "%llu 100000", quota);
            if (n <= 0 || (size_t)n >= sizeof buf || !apply_limit(group, "cpu", "cpu.max", buf))
                goto fail;
        }
        if (limits->pids_max) {
            int n = snprintf(buf, sizeof buf, "%llu", (unsigned long long)limits->pids_max);
            if (n <= 0 || (size_t)n >= sizeof buf || !apply_limit(group, "pids", "pids.max", buf))
                goto fail;
        }
    }
    return 1;
fail:
    rh_cgroup_close(group, 1);
#else
    (void)group;
    (void)limits;
#endif
    return 0;
}

int rh_cgroup_attach(rh_cgroup *group, pid_t child) {
    char pid[32];
    int n = snprintf(pid, sizeof pid, "%ld", (long)child);
    return n > 0 && (size_t)n < sizeof pid && write_once(group->procs, pid, (size_t)n) && rh_cgroup_population(group) == 2;
}

int rh_cgroup_population(const rh_cgroup *group) {
    char text[256];
    ssize_t n;
    do {
        n = pread(group->events, text, sizeof text - 1, 0);
    } while (n < 0 && errno == EINTR);
    if (n <= 0)
        return 0;
    text[n] = '\0';
    for (char *line = text; line; ) {
        if (!strncmp(line, "populated 0\n", 12))
            return 1;
        if (!strncmp(line, "populated 1\n", 12))
            return 2;
        line = strchr(line, '\n');
        if (line)
            line++;
    }
    return 0;
}

int rh_cgroup_kill(const rh_cgroup *group) {
    return group->kill >= 0 && write_once(group->kill, "1", 1);
}

/* Missing controllers and kernels without peak accounting leave fields absent. */
static void metric_file(const rh_cgroup *group, rh_status *s, const char *name) {
    int fd = openat(group->leaf, name, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0)
        return;
    FILE *file = fdopen(fd, "r");
    if (!file) {
        close(fd);
        return;
    }
    char line[256], key[64];
    unsigned long long value;
    while (fgets(line, sizeof line, file)) {
        unsigned index;
        if (!strcmp(name, "memory.peak")) {
            if (sscanf(line, "%llu", &value) != 1)
                continue;
            index = RH_PEAK;
        } else if (!strcmp(name, "memory.events")) {
            if (sscanf(line, "%63s %llu", key, &value) != 2)
                continue;
            if (!strcmp(key, "oom"))
                index = RH_OOM_EVENT;
            else if (!strcmp(key, "oom_kill"))
                index = RH_OOM;
            else if (!strcmp(key, "high"))
                index = RH_HIGH;
            else
                continue;
        } else {
            if (sscanf(line, "%63s %llu", key, &value) != 2)
                continue;
            if (!strcmp(key, "usage_usec"))
                index = RH_CPU;
            else if (!strcmp(key, "user_usec"))
                index = RH_CPU_USER;
            else if (!strcmp(key, "system_usec"))
                index = RH_CPU_SYSTEM;
            else if (!strcmp(key, "nr_throttled"))
                index = RH_CPU_THROTTLED;
            else if (!strcmp(key, "throttled_usec"))
                index = RH_CPU_THROTTLED_USEC;
            else
                continue;
        }
        s->measured |= 1u << index;
        s->metrics[index] = value;
    }
    fclose(file);
}

void rh_cgroup_metrics(const rh_cgroup *group, rh_status *s) {
    metric_file(group, s, "memory.peak");
    metric_file(group, s, "memory.events");
    metric_file(group, s, "cpu.stat");
}
