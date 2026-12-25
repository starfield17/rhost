#if !defined(__FreeBSD__) && !defined(__APPLE__)
#define _XOPEN_SOURCE 700
#endif
#include "state.h"
#include "mux.h"
#include "lazy.h"
#include "netns.h"
#include "registry.h"
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
int rh_valid_run_directory(int fd) {
    struct stat info;
    return fd >= 0 && fstat(fd, &info) == 0 && info.st_uid == geteuid() && !(info.st_mode & 0077);
}

int rh_current_status(int directory, rh_status *status) {
    if (!rh_status_read(directory, status))
        return 0;
    int lock = openat(directory, "owner.lock", O_RDWR | O_NOFOLLOW | O_CLOEXEC);
    if (lock < 0)
        return 0;
    if (flock(lock, LOCK_EX | LOCK_NB) == 0) {
        /* Re-read after obtaining liveness ownership to retain a just-published exit. */
        if (!rh_status_read(directory, status)) {
            close(lock);
            return 0;
        }
        if ((status->state != 4 && status->state != 5) || status->out_open || status->err_open || status->population == 2) {
            if (status->state != 4) {
                status->state = 5;
                status->completion = status->value = 0;
            }
            if (status->population == 2)
                status->population = 0;
            status->out_open = status->err_open = 0;
            status->incomplete = 1;
            if (!rh_status_write(directory, status)) {
                close(lock);
                return 0;
            }
        }
    } else if (errno != EWOULDBLOCK && errno != EAGAIN) {
        close(lock);
        return 0;
    }
    close(lock);
    return 1;
}

static int stream(rh_buf *b, int directory, const char *name, uint64_t from, uint32_t cap, uint64_t observed, uint64_t kept, unsigned open, unsigned incomplete) {
    if (from > kept)
        return 0;
    uint64_t available = kept - from;
    if (available > cap)
        available = cap;
    unsigned char *bytes = malloc((size_t)available + 1);
    if (!bytes)
        return 0;
    size_t used = 0;
    if (available) {
        int fd = openat(directory, name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
        struct stat info;
        if (fd < 0 || fstat(fd, &info) < 0 || !S_ISREG(info.st_mode) || (uint64_t)info.st_size < kept) {
            if (fd >= 0)
                close(fd);
            free(bytes);
            return 0;
        }
        while (used < (size_t)available) {
            ssize_t n = pread(fd, bytes + used, (size_t)available - used, (off_t)(from + used));
            if (n < 0 && errno == EINTR)
                continue;
            if (n <= 0) {
                close(fd);
                free(bytes);
                return 0;
            }
            used += (size_t)n;
        }
        close(fd);
    }
    rh_long(b, from);
    rh_long(b, from + used);
    rh_long(b, observed);
    rh_bytes(b, bytes, used);
    rh_byte(b, open);
    rh_byte(b, incomplete || observed > kept);
    free(bytes);
    return !b->failed;
}

static int observation(uint32_t kind, rh_state *s, const char *key, int directory, uint32_t wait, uint64_t out, uint64_t err, uint32_t cap, int start) {
    uint64_t until = rh_millis() + wait;
    rh_status status;
    for (; ; ) {
        if (start && rh_mux_cancelled())
            return 0;
        if (!rh_current_status(directory, &status))
            return rh_refuse(kind, "STATE_UNAVAILABLE", "cannot establish Run evidence");
        if (!wait || status.state >= 4 || (!start && (status.out_kept > out || status.err_kept > err)) || rh_millis() >= until)
            break;
        struct timespec pause = {0, 25000000};
        nanosleep(&pause, NULL);
    }
    if (out > status.out_kept || err > status.err_kept)
        return rh_refuse(kind, "OUTPUT_RANGE_UNAVAILABLE", "requested output is not retained");
    rh_buf b = {0};
    rh_byte(&b, 0);
    rh_record(&b, s, key, &status);
    if (!stream(&b, directory, "stdout", out, cap, status.out_bytes, status.out_kept, status.out_open, status.incomplete) || !stream(&b, directory, "stderr", err, cap, status.err_bytes, status.err_kept, status.err_open, status.incomplete)) {
        free(b.data);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "cannot read retained output");
    }
    if (status.state == 4 && faccessat(directory, "baseline", F_OK, 0) == 0) {
        unsigned char *receipt = NULL;
        size_t n;
        if (!rh_file(directory, "receipt", &receipt, &n, RH_LIMIT)) {
            free(b.data);
            return rh_refuse(kind, "STATE_UNAVAILABLE", "missing ephemeral receipt");
        }
        rh_raw(&b, receipt, n);
        free(receipt);
    }
    if (status.state == 4 && faccessat(directory, "lazy", F_OK, 0) == 0) {
        unsigned char *receipt = NULL;
        size_t n;
        if (!rh_file(directory, "lazy", &receipt, &n, RH_LIMIT) || n < 39 || receipt[0] != 2) {
            free(receipt);
            free(b.data);
            return rh_refuse(kind, "STATE_UNAVAILABLE", "missing workspace receipt");
        }
        rh_raw(&b, receipt, n);
        free(receipt);
    }
    int code = rh_emit(kind, &b);
    free(b.data);
    return code;
}

static int save_cwd(int directory, const rh_start *q) {
    if (q->lazy)
        return rh_atomic(directory, "lazy", "", 0);
    /* Bind ~ to the launch environment, never the inspecting client's HOME. */
    const char *home = getenv("HOME");
    char *resolved = home && *home == '/' ? realpath(home, NULL) : NULL;
    int ok = rh_atomic(directory, "cwd", q->cwd, strlen(q->cwd)) &&
             (!resolved || rh_atomic(directory, "home", resolved, strlen(resolved)));
    free(resolved);
    return ok;
}

static int submit(uint32_t kind, rh_reader *r) {
    rh_start q;
    if (!rh_parse_start(r, &q) || q.lazy != (kind == RH_LAZY)) {
        rh_start_free(&q);
        return rh_refuse(kind, "PROTOCOL_ERROR", "invalid start request");
    }
    const char *context = rh_context_error();
    if (context) {
        rh_start_free(&q);
        return rh_refuse(kind, context, "boot guard refused Run submission");
    }
    rh_state s;
    if (!rh_state_open(&s, 0)) {
        rh_start_free(&q);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "prepare the remote namespace first");
    }
    const char *error = NULL;
    rh_cgroup group = RH_CGROUP_INIT;
    int startup[2] = { -1, -1};
    if (strcmp(q.generation, s.generation)) {
        error = "NAMESPACE_MISMATCH";
        goto refused;
    }
#ifndef __linux__
    if (q.cgroup || q.lazy || q.ephemeral || q.network_none) {
        const char *reason = q.network_none ? "network isolation requires Linux user and network namespaces" :
                             q.cgroup ? "cgroup containment requires Linux cgroup v2" :
                             q.lazy ? "lazy requires the Linux FUSE ABI" :
                                      "ephemeral requires Linux namespaces and overlayfs";
        rh_state_close(&s);
        rh_start_free(&q);
        return rh_refuse(kind, "UNSUPPORTED", reason);
    }
#endif
    uint64_t now;
    if (!rh_clock(&s, &now)) {
        error = "STATE_UNAVAILABLE";
        goto refused;
    }
    if (q.expiry <= now || q.expiry - now > 604800) {
        error = "REQUEST_EXPIRED";
        goto refused;
    }
    /* Observation wait is never part of the immutable key binding. */
    rh_buf canonical = {0};
    rh_raw(&canonical, r->data, q.wait_at);
    rh_raw(&canonical, r->data + q.wait_at + 4, r->size - q.wait_at - 4 - q.tail_ephemeral);
    if (canonical.failed) {
        free(canonical.data);
        error = "STATE_UNAVAILABLE";
        goto refused;
    }
    unsigned char hash[32];
    rh_sha256(canonical.data, canonical.size, hash);
    free(canonical.data);
    int directory = openat(s.runs, q.key, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (directory >= 0) {
        unsigned char *previous = NULL;
        size_t size = 0;
        int match = rh_valid_run_directory(directory) && rh_file(directory, "fingerprint", &previous, &size, 32) && size == 32 && !memcmp(previous, hash, 32);
        free(previous);
        if (!match) {
            close(directory);
            error = "IDEMPOTENCY_CONFLICT";
            goto refused;
        }
    } else {
        if (errno != ENOENT) {
            error = "STATE_UNAVAILABLE";
            goto refused;
        }
        char *expanded = NULL;
        const char *context = q.cwd;
        if (q.cwd[0] == '~' && (q.cwd[1] == '/' || q.cwd[1] == 0)) {
            const char *home = getenv("HOME");
            if (!home) {
                error = "CONFIG_INVALID";
                goto refused;
            }
            expanded = malloc(strlen(home) + strlen(q.cwd) + 1);
            if (!expanded) {
                error = "STATE_UNAVAILABLE";
                goto refused;
            }
            strcpy(expanded, home);
            strcat(expanded, q.cwd + 1);
            context = expanded;
        }
        char *resolved = realpath(context, NULL);
        free(expanded);
        if (!resolved) {
            error = "CONFIG_INVALID";
            goto refused;
        }
        free(q.cwd);
        q.cwd = resolved;
        error = rg_capacity(&s, 0);
        if (error)
            goto refused;
        if (q.network_none && ((q.port && rh_mux_listener() < 0) || !rh_netns_probe())) {
            error = "UNSUPPORTED";
            goto refused;
        }
        if ((q.cgroup && !rh_cgroup_parent(&group)) || ((q.network_none || q.cgroup) && pipe(startup) < 0)) {
            error = q.cgroup ? "CONTAINMENT_UNAVAILABLE" : "UNSUPPORTED";
            goto refused;
        }
        char staging[96];
        snprintf(staging, sizeof staging, ".pending-%s", q.key);
        if (mkdirat(s.runs, staging, 0700) < 0) {
            error = "STATE_UNAVAILABLE";
            goto refused;
        }
        directory = openat(s.runs, staging, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (directory < 0) {
            error = "STATE_UNAVAILABLE";
            goto refused;
        }
        if (q.lazy && !lazy_mount(&q)) {
            close(directory);
            unlinkat(s.runs, staging, AT_REMOVEDIR);
            error = "UNSUPPORTED";
            goto refused;
        }
        if (q.ephemeral && !rh_overlay(directory, q.cwd)) {
            (void)rh_overlay_clear(directory);
            unlinkat(directory, "lower.id", 0);
            unlinkat(directory, "baseline", 0);
            close(directory);
            unlinkat(s.runs, staging, AT_REMOVEDIR);
            error = "UNSUPPORTED";
            goto refused;
        }
        int lock = openat(directory, "owner.lock", O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
        rh_status initial = {0};
        initial.state = 1;
        initial.cgroup = q.cgroup;
        if (lock < 0 || flock(lock, LOCK_EX) < 0 ||
            !rh_atomic(directory, "request", r->data, r->size) || !save_cwd(directory, &q) ||
            !rh_atomic(directory, "fingerprint", hash, 32) ||
            !rh_atomic(directory, "stdin", q.input, q.input_size) ||
            !rh_status_write(directory, &initial) || renameat(s.runs, staging, s.runs, q.key) < 0 ||
            fsync(s.runs) < 0) {
            if (lock >= 0)
                close(lock);
            close(directory);
            error = "STATE_UNAVAILABLE";
            goto refused;
        }
        pid_t child = fork();
        if (child == 0) {
            /* No inherited registry lock or SSH pipe may hold a submission open. */
            if (q.lazy)
                lazy_monitor();
            rh_state_close(&s);
            if (startup[0] >= 0)
                close(startup[0]);
            if (setsid() < 0) {
                rh_cgroup_close(&group, 1);
                _exit(255);
            }
            pid_t monitor = fork();
            if (monitor < 0) {
                rh_cgroup_close(&group, 1);
                _exit(255);
            }
            if (monitor > 0)
                _exit(0);
            rh_monitor(directory, lock, &q, &group, startup[1]);
        }
        if (startup[1] >= 0) {
            close(startup[1]);
            startup[1] = -1;
        }
        rh_cgroup_close(&group, child < 0);
        close(lock);
        /* A failed fork leaves accepted evidence; never submit the work again. */
        if (child > 0) {
            int code;
            while (waitpid(child, &code, 0) < 0 && errno == EINTR) {
            }
        }
    }
    if (flock(s.registry, LOCK_UN) < 0) {
        close(directory);
        error = "STATE_UNAVAILABLE";
        goto refused;
    }
    if (q.lazy && lazy_active())
        q.wait = lazy_serve(&q, directory) ? 3000 : 0;
    int startup_failed = 0;
    if (startup[0] >= 0) {
        unsigned char answer = 0;
        ssize_t received = 0;
        if (!rh_mux_cancelled()) {
            do {
                received = read(startup[0], &answer, 1);
            } while (received < 0 && errno == EINTR && !rh_mux_cancelled());
        }
        startup_failed = received != 1 || answer != 1;
        close(startup[0]);
        startup[0] = -1;
    }
    rh_status observed;
    int result;
    int observed_setup = (q.cgroup || q.network_none) && rh_current_status(directory, &observed);
    if (observed_setup && observed.network_refused)
        result = rh_refuse(kind, "UNSUPPORTED", "network setup failed before exec");
    else if (observed_setup && observed.containment_refused)
        result = rh_refuse(kind, "CONTAINMENT_UNAVAILABLE", "cgroup v2 containment failed before exec");
    else if (startup_failed)
        result = rh_refuse(kind, "REMOTE_EXECUTION_UNKNOWN", "startup acknowledgement unavailable");
    else
        result = observation(kind, &s, q.key, directory, q.wait, 0, 0, 4096, 1);
    close(directory);
    rh_state_close(&s);
    rh_start_free(&q);
    return result;
refused:
    if (q.lazy)
        lazy_close();
    if (startup[0] >= 0)
        close(startup[0]);
    if (startup[1] >= 0)
        close(startup[1]);
    rh_cgroup_close(&group, 1);
    const char *message = "Run submission refused";
    if (!strcmp(error, "UNSUPPORTED"))
        message = q.lazy ? "lazy requires usable /dev/fuse and fusermount3" : q.ephemeral ? "ephemeral requires unprivileged Linux user and mount namespaces, overlayfs and a supported cwd" : "network isolation requires unprivileged Linux user and network namespaces";
    rh_state_close(&s);
    rh_start_free(&q);
    return rh_refuse(kind, error, message);
}

/* Only the diff policy lookup needs the original cwd from the immutable start prefix. */
static int policy_paths(rh_buf *b, int directory, const char *generation, const char *key) {
    unsigned char *request = NULL, *home = NULL;
    size_t size;
    if (!rh_file(directory, "request", &request, &size, RH_LIMIT))
        return 0;
    rh_reader r = {request, size, 0, 0};
    char *g = rh_read_text(&r), *id = rh_read_text(&r);
    (void)rh_read_long(&r);
    char *cwd = rh_read_text(&r);
    int ok = g && !strcmp(g, generation) && id && !strcmp(id, key) && cwd && *cwd;
    if (ok) {
        rh_text(b, cwd);
        /* Older records have no launch home. The client must refuse unresolved rules. */
        if (rh_file(directory, "home", &home, &size, 1048576))
            rh_bytes(b, home, size);
        else
            rh_text(b, "");
    }
    free(home);
    free(cwd);
    free(id);
    free(g);
    free(request);
    return ok && !b->failed;
}

static int run_cwd(uint32_t kind, int directory, const char *generation, const char *key,
                   int policy) {
    if (!faccessat(directory, "lazy", F_OK, 0))
        return rh_refuse(kind, "UNSUPPORTED", "temporary workspace has no durable cwd");
    unsigned char *path = NULL;
    size_t size = 0;
    if (!rh_file(directory, "cwd", &path, &size, 1048576) || !size || path[0] != '/' || memchr(path, 0, size)) {
        free(path);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "Run has no authoritative working directory");
    }
    rh_buf b = {0};
    rh_byte(&b, 0);
    rh_bytes(&b, path, size);
    free(path);
    if (policy && !policy_paths(&b, directory, generation, key)) {
        free(b.data);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "Run has no authoritative launch paths");
    }
    int result = rh_emit(kind, &b);
    free(b.data);
    return result;
}

static int signal_run(uint32_t kind, int directory, unsigned tag, const char *key) {
    unsigned char delivered = 0, message = (unsigned char)tag;
    int fd = rh_control_open(directory);
    if (fd >= 0) {
        if (write(fd, &message, 1) != 1 || read(fd, &delivered, 1) != 1)
            delivered = 0;
        close(fd);
    }
    if (!delivered)
        return rh_refuse(kind, "RUN_CONTROL_UNAVAILABLE", "monitor did not confirm signal delivery");
    rh_buf b = {0};
    rh_byte(&b, 0);
    rh_text(&b, key);
    rh_byte(&b, 1);
    int result = rh_emit(kind, &b);
    free(b.data);
    return result;
}

static int read_run(uint32_t kind, rh_state *s, const char *key, int directory, unsigned which, unsigned selection, uint64_t from, uint64_t tail, uint64_t until, uint32_t cap) {
    rh_status status;
    if (!rh_current_status(directory, &status))
        return rh_refuse(kind, "STATE_UNAVAILABLE", "cannot establish Run evidence");
    uint64_t kept = which == 1 ? status.out_kept : status.err_kept, observed = which == 1 ? status.out_bytes : status.err_bytes;
    if (selection & 2)
        until = kept;
    if (until > kept)
        return rh_refuse(kind, "OUTPUT_RANGE_UNAVAILABLE", "requested output is not retained");
    if (selection & 1)
        from = until > tail ? until - tail : 0;
    if (from > until)
        return rh_refuse(kind, "OUTPUT_RANGE_UNAVAILABLE", "requested output range is unavailable");
    uint64_t available = until - from;
    if (available < cap)
        cap = (uint32_t)available;
    rh_buf b = {0};
    rh_byte(&b, 0);
    rh_record(&b, s, key, &status);
    rh_byte(&b, which);
    rh_long(&b, kept);
    rh_long(&b, until);
    int ok = stream(&b, directory, which == 1 ? "stdout" : "stderr", from, cap, observed, kept, which == 1 ? status.out_open : status.err_open, status.incomplete);
    int result = ok ? rh_emit(kind, &b) : rh_refuse(kind, "STATE_UNAVAILABLE", "cannot read retained output");
    free(b.data);
    return result;
}

static int valid_relpath(const char *path) {
    size_t len = strlen(path);
    if (!len)
        return 1;
    if (len > 4095 || path[0] == '/' || path[len - 1] == '/')
        return 0;
    const char *p = path;
    while (*p) {
        const char *slash = strchr(p, '/');
        size_t seg = slash ? (size_t)(slash - p) : strlen(p);
        if (!seg || (seg == 1 && p[0] == '.') || (seg == 2 && p[0] == '.' && p[1] == '.'))
            return 0;
        p = slash ? slash + 1 : p + seg;
    }
    return 1;
}

int rh_runs(uint32_t kind, rh_reader *r) {
    if (kind == 2 || kind == RH_LAZY)
        return submit(kind, r);
    char *generation = NULL, *key = NULL, *diff_path = NULL;
    uint32_t wait = 0, cap = 4096;
    uint64_t out = 0, err = 0, expiry;
    unsigned signal_tag = 0, which = 0, selection = 0;
    uint64_t tail = 0, until = UINT64_MAX;
    if (kind != 7 && kind != 8)
        generation = rh_read_text(r);
    int keyed = kind == 3 || kind == 5 || kind == 9 || kind == 10 || (kind >= 19 && kind <= 22) ||
                kind == RH_DIFF;
    if (keyed)
        key = rh_read_text(r);
    int policy = kind == 19 && r->at < r->size;
    if (policy && rh_read_byte(r) != 1)
        r->failed = 1;
    if (kind == 3) {
        wait = rh_read_int(r);
        out = rh_read_long(r);
        err = rh_read_long(r);
        cap = rh_read_int(r);
    }
    if (kind == 9)
        wait = rh_read_int(r);
    if (kind == 10) {
        which = rh_read_byte(r);
        selection = rh_read_byte(r);
        out = rh_read_long(r);
        tail = rh_read_long(r);
        until = rh_read_long(r);
        cap = rh_read_int(r);
    }
    if (kind == 5)
        signal_tag = rh_read_byte(r);
    if (kind == RH_DIFF) {
        diff_path = rh_read_text(r);
        out = rh_read_long(r);
        cap = rh_read_int(r);
    }
    if (!rh_done(r) || ((kind != 7 && kind != 8) && !rh_generation(generation)) ||
        (keyed && !rh_key(key, &expiry)) || wait > 300000 ||
        (kind == 10 && (which < 1 || which > 2 || selection > 3 || cap < 4)) ||
        (kind == RH_DIFF && (cap < 4 || !diff_path || !valid_relpath(diff_path))) || !cap || cap > 1048576 ||
        (kind == 5 && (signal_tag < 1 || signal_tag > 3))) {
        free(generation);
        free(key);
        free(diff_path);
        return rh_refuse(kind, "PROTOCOL_ERROR", "invalid Run request");
    }
    const char *context = rh_context_error();
    if (context) {
        free(generation);
        free(key);
        free(diff_path);
        return rh_refuse(kind, context, "boot guard refused operation");
    }
    rh_state s;
    if (!rh_state_open(&s, kind == 7)) {
        free(generation);
        free(key);
        free(diff_path);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "remote namespace is unavailable");
    }
    int result = 255;
    if (generation && strcmp(generation, s.generation)) {
        result = rh_refuse(kind, "NAMESPACE_MISMATCH", "remote namespace changed");
        goto done;
    }
    if (kind == 7 || kind == 8) {
        rh_buf b = {0};
        rh_byte(&b, 0);
        rh_text(&b, s.generation);
        uint64_t now = 0;
        if (!(kind == 7 ? rh_clock(&s, &now) : rh_clock_read(&s, &now))) {
            free(b.data);
            result = rh_refuse(kind, "STATE_UNAVAILABLE", "cannot establish effective clock");
            goto done;
        }
        rh_long(&b, now);
        char boot[37];
        (void)rh_boot_id(boot);
        rh_text(&b, boot);
        result = rh_emit(kind, &b);
        free(b.data);
        goto done;
    }
    if (keyed) {
        int directory = openat(s.runs, key, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (!rh_valid_run_directory(directory)) {
            if (directory >= 0)
                close(directory);
            result = rh_refuse(kind, "RUN_NOT_FOUND", "Run is not available");
            goto done;
        }
        (void)flock(s.registry, LOCK_UN);
        if (kind == 3)
            result = observation(kind, &s, key, directory, wait, out, err, cap, 0);
        else if (kind == 10)
            result = read_run(kind, &s, key, directory, which, selection, out, tail, until, cap);
        else if (kind == 21 || kind == 22)
            result = rh_decide(kind, directory, key);
        else if (kind == RH_DIFF)
            result = rh_diff(kind, &s, key, directory, diff_path, out, cap);
        else if (kind == 20)
            result = rh_autopsy(kind, &s, key, directory);
        else if (kind == 19)
            result = run_cwd(kind, directory, generation, key, policy);
        else if (kind == 9)
            result = rh_watch(kind, &s, key, directory, wait);
        else
            result = signal_run(kind, directory, signal_tag, key);
        close(directory);
        goto done;
    }
    /* Listing and pruning are bounded, serialized operations, never partial success. */
    int duplicate = dup(s.runs);
    DIR *entries = duplicate < 0 ? NULL : fdopendir(duplicate);
    if (!entries) {
        if (duplicate >= 0)
            close(duplicate);
        result = rh_refuse(kind, "STATE_UNAVAILABLE", "cannot list Runs");
        goto done;
    }
    rh_buf records = {0};
    uint32_t count = 0;
    struct dirent *entry;
    int failed = 0;
    uint64_t now = 0;
    if (kind == 6 && !rh_clock(&s, &now))
        failed = 1;
    while (!failed && (entry = readdir(entries))) {
        if (!rh_key(entry->d_name, &expiry))
            continue;
        int directory = openat(s.runs, entry->d_name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        rh_status status;
        if (!rh_valid_run_directory(directory) || !rh_current_status(directory, &status)) {
            if (directory >= 0)
                close(directory);
            failed = 1;
            break;
        }
        if (kind == 4) {
            if (count >= 4096) {
                failed = 1;
                close(directory);
                break;
            }
            rh_record(&records, &s, entry->d_name, &status);
            count++;
        } else if (kind == 6 && expiry <= now && rg_run_terminal(&status)) {
            int lock = openat(directory, "owner.lock", O_RDWR | O_NOFOLLOW | O_CLOEXEC);
            if (lock >= 0 && flock(lock, LOCK_EX | LOCK_NB) == 0) {
                f_error deletion = {NULL, NULL, "not_applied"};
                if (!rg_remove(&s, 0, entry->d_name, directory, &deletion))
                    failed = 1;
                else {
                    rh_text(&records, entry->d_name);
                    count++;
                }
            }
            if (lock >= 0)
                close(lock);
        }
        close(directory);
        if (records.failed || count > 4096)
            failed = 1;
    }
    closedir(entries);
    if (failed)
        result = rh_refuse(kind, "STATE_UNAVAILABLE", "cannot complete bounded Run operation");
    else {
        rh_buf b = {0};
        rh_byte(&b, 0);
        rh_int(&b, count);
        rh_raw(&b, records.data, records.size);
        result = rh_emit(kind, &b);
        free(b.data);
    }
    free(records.data);
done:
    rh_state_close(&s);
    free(generation);
    free(key);
    free(diff_path);
    return result;
}
