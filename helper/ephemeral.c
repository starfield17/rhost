#define _GNU_SOURCE
#include "state.h"
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <stdio.h>
#include <fcntl.h>
#include <errno.h>
#include <dirent.h>
#include <sys/stat.h>
#include <sys/file.h>
#define DIRECTORY (O_RDONLY|O_DIRECTORY|O_CLOEXEC|O_NOFOLLOW)
#ifdef __linux__
#include <sched.h>
#include <sys/mount.h>
#include <sys/xattr.h>
#include <sys/syscall.h>
#ifndef RENAME_EXCHANGE
#define RENAME_EXCHANGE 2
#endif
/* A private start worker becomes the mount owner before forking its monitor.
 * Only regular, singly linked, account-owned trees are exchangeable. */
#define ITEMS 4096
#define PAGE 256
#define TOTAL (64u*1024u*1024u)
typedef struct {
    char *path;
    uint64_t size;
    mode_t mode;
    unsigned char content[32], version[32];
} entry;
typedef struct {
    entry items[ITEMS];
    unsigned count;
    size_t bytes;
} tree;
static tree original, merged;
static int overlay_fd = -1;
int rh_overlay_enter(void) {return overlay_fd >= 0 && !fchdir(overlay_fd);
} static int by_path(const void *a, const void *b) {
    return strcmp(((const entry * ) a)->path, ((const entry * ) b)->path);
}

static void release(tree * t) {
    while (t->count)
        free(t->items[--t->count].path);
    t->bytes = 0;
}

static int copy_bytes(int src, int dst, entry * e) {
    rh_hash hash;
    rh_hash_init(&hash);
    unsigned char block[32768];
    uint64_t left = e->size;
    while (left) {
        ssize_t n = read(src, block, left < sizeof block ? (size_t)left : sizeof block);
        if (n <= 0)
            return 0;
        rh_hash_update(&hash, block, (size_t)n);
        if (dst >= 0 && write(dst, block, (size_t)n) != n)
            return 0;
        left -= (size_t)n;
    }
    rh_hash_finish(&hash, e->content);
    return read(src, block, 1) == 0;
}

static int visit(tree * t, int fd, int dst, const char *path, unsigned depth) {
    struct stat st;
    char attrs[4096];
    if (depth > 48 || t->count == ITEMS || fstat(fd, &st) < 0 || st.st_uid != geteuid() || st.st_gid != getegid() || (st.st_mode & 07000) || flistxattr(fd, attrs, sizeof attrs) != 0)
        return 0;
    entry * e = &t->items[t->count++];
    memset(e, 0, sizeof *e);
    if (!(e->path = strdup(path)))
        return 0;
    e->mode = st.st_mode;
    uint64_t identity[] = {
        st.st_dev,
        st.st_ino,
        st.st_mode,
        st.st_ctim.tv_sec,
        st.st_ctim.tv_nsec,
        st.st_mtim.tv_sec,
        st.st_mtim.tv_nsec,
        st.st_size
    };
    rh_sha256(identity, sizeof identity, e->version);
    if (S_ISREG(st.st_mode)) {
        if (st.st_nlink != 1 || st.st_size < 0 || (uint64_t)st.st_size > TOTAL - t->bytes)
            return 0;
        e->size = (uint64_t)st.st_size;
        t->bytes += e->size;
        if (!copy_bytes(fd, dst, e))
            return 0;
    } else if (S_ISDIR(st.st_mode)) {
        DIR *dir = fdopendir(openat(fd, ".", DIRECTORY));
        if (!dir)
            return 0;
        struct dirent *p;
        int ok = 1;
        while ((errno = 0, p = readdir(dir))) {
            const char *name = p->d_name;
            if (!strcmp(name, ".") || !strcmp(name, ".."))
                continue;
            char child[4096];
            struct stat info;
            if (snprintf(child, sizeof child, "%s%s%s", path, *path ? "/" : "", name) >= (int)sizeof child || !rh_utf8((const unsigned char *)name, strlen(name), 0) || fstatat(fd, name, &info, AT_SYMLINK_NOFOLLOW) < 0 || (dst < 0 && info.st_dev != st.st_dev) || (!S_ISREG(info.st_mode) && !S_ISDIR(info.st_mode))) {
                ok = 0;
                break;
            }
            int in = openat(fd, name, O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW), out = -1;
            if (in >= 0 && dst >= 0) {
                if (S_ISDIR(info.st_mode)) {
                    if (!mkdirat(dst, name, 0700))
                        out = openat(dst, name, DIRECTORY);
                } else
                    out = openat(dst, name, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
            }
            ok = in >= 0 && (dst < 0 || out >= 0) && visit(t, in, out, child, depth + 1);
            if (in >= 0)
                close(in);
            if (out >= 0 && close(out) < 0)
                ok = 0;
            if (!ok)
                break;
        }
        if (errno)
            ok = 0;
        closedir(dir);
        if (!ok)
            return 0;
    } else
        return 0;
    struct timespec times[2] = {st.st_atim, st.st_mtim};
    return dst < 0 || (fchmod(dst, st.st_mode & 0777) == 0 && futimens(dst, times) == 0 && fsync(dst) == 0);
}

static int snapshot(tree * t, int fd, int dst, unsigned char digest[32]) {
    release(t);
    if (!visit(t, fd, dst, "", 0))
        return 0;
    qsort(t->items, t->count, sizeof(entry), by_path);
    rh_hash hash;
    rh_hash_init(&hash);
    for (unsigned i = 0; i < t->count; i++) {
        entry * e = &t->items[i];
        rh_hash_update(&hash, e->path, strlen(e->path) + 1);
        rh_hash_update(&hash, e->version, 32);
        rh_hash_update(&hash, e->content, 32);
    }
    rh_hash_finish(&hash, digest);
    return 1;
}

static int proc_write(const char *name, const char *data) {
    int fd = open(name, O_WRONLY | O_CLOEXEC);
    if (fd < 0)
        return 0;
    int ok = write(fd, data, strlen(data)) == (ssize_t)strlen(data);
    close(fd);
    return ok;
}

int rh_overlay(int directory, const char *cwd) {
    char uid[64], gid[64], options[8192], path[64];
    snprintf(uid, sizeof uid, "%u %u 1", geteuid(), geteuid());
    snprintf(gid, sizeof gid, "%u %u 1", getegid(), getegid());
    int lower = open(cwd, DIRECTORY);
    unsigned char hash[32];
    snprintf(path, sizeof path, "/proc/self/fd/%d", directory);
    char *state = realpath(path, NULL);
    int valid = state && strcmp(cwd, "/") && (strncmp(state, cwd, strlen(cwd)) || state[strlen(cwd)] != '/');
    /* Resolve again inside the new mount namespace. */
    char location[4096];
    if (valid && strlen(state) < sizeof location)
        strcpy(location, state);
    else
        valid = 0;
    free(state);
    if (!valid || lower < 0 || unshare(CLONE_NEWUSER) < 0 || !proc_write("/proc/self/setgroups", "deny") || !proc_write("/proc/self/uid_map", uid) || !proc_write("/proc/self/gid_map", gid) || unshare(CLONE_NEWNS) < 0 || mount(NULL, "/", NULL, MS_REC | MS_PRIVATE, NULL) < 0 || !snapshot(&original, lower, -1, hash) || !rh_atomic(directory, "baseline", hash, 32) || mkdirat(directory, "upper", 0700) < 0 || mkdirat(directory, "work", 0700) < 0)
        return 0;
    if (strpbrk(cwd, ",:\\") || chdir(location) < 0 || snprintf(options, sizeof options, "lowerdir=%s,upperdir=upper,workdir=work,userxattr", cwd) >= (int)sizeof options)
        return 0;
    struct stat root;
    if (fstat(lower, &root) < 0 || fchmodat(directory, "upper", root.st_mode & 0777, 0) < 0)
        return 0;
    char identity[64];
    int n = snprintf(identity, sizeof identity, "%ju:%ju", (uintmax_t)root.st_dev, (uintmax_t)root.st_ino);
    if (n <= 0 || (size_t)n >= sizeof identity || !rh_atomic(directory, "lower.id", identity, (size_t)n))
        return 0;
    int ok = mount("overlay", cwd, "overlay", MS_NOSUID | MS_NODEV, options) == 0;
    close(lower);
    if (ok)
        overlay_fd = open(cwd, DIRECTORY);
    return ok && overlay_fd >= 0;
}

/* Check upper entries independently of the merged snapshot. A device
 * whiteout is deletion evidence only, never an object to open or install.
 * Overlayfs also resolves xattr whiteouts and opaque subtrees in the view. */
static int upper_scan(int upper, int view, unsigned depth, unsigned *budget) {
    DIR *dir = fdopendir(upper);
    if (!dir) {
        close(upper);
        return 0;
    }
    struct dirent *p;
    int ok = 1;
    while ((errno = 0, p = readdir(dir))) {
        const char *name = p->d_name;
        if (!strcmp(name, ".") || !strcmp(name, ".."))
            continue;
        struct stat st;
        if (depth > 48 || !*budget || fstatat(upper, name, &st, AT_SYMLINK_NOFOLLOW) < 0) {
            ok = 0;
            break;
        }
        (*budget)--;
        if (S_ISCHR(st.st_mode) && !st.st_rdev) {
            if (fstatat(view, name, &st, AT_SYMLINK_NOFOLLOW) == 0 || errno != ENOENT) {
                ok = 0;
                break;
            }
        } else if (S_ISDIR(st.st_mode)) {
            int child = openat(view, name, DIRECTORY);
            if (child < 0) {
                ok = 0;
                break;
            }
            ok = upper_scan(openat(upper, name, DIRECTORY), child, depth + 1, budget);
            close(child);
            if (!ok)
                break;
        } else if (!S_ISREG(st.st_mode)) {
            ok = 0;
            break;
        }
    }
    if (errno)
        ok = 0;
    closedir(dir);
    return ok;
}

/* Read the upper layer through overlayfs's merged view. The kernel resolves
 * whiteouts and opaque directories, including deletions of entire subtrees. */
int rh_receipt(int directory, const char *cwd) {
    unsigned char hash[32];
    int src = openat(overlay_fd, ".", DIRECTORY);
    (void)cwd;
    int dst = mkdirat(directory, "staged", 0700) == 0 ? openat(directory, "staged", DIRECTORY) : -1;
    unsigned budget = 2 * ITEMS;
    int complete = src >= 0 && dst >= 0 && upper_scan(openat(directory, "upper", DIRECTORY), src, 0, &budget) && snapshot(&merged, src, dst, hash);
    if (src >= 0)
        close(src);
    unsigned i = 0, j = 0, n = 0;
    rh_buf rows = {0}, body = {0};
    while (complete && (i < original.count || j < merged.count)) {
        entry * a = i < original.count ? &original.items[i] : NULL;
        entry * b = j < merged.count ? &merged.items[j] : NULL;
        int order = !a ? 1 : !b ? -1 : by_path(a, b);
        if (order <= 0)
            i++;
        if (order >= 0)
            j++;
        if (!order && a->mode == b->mode && !memcmp(a->content, b->content, 32))
            continue;
        if (n++ == PAGE)
            break;
        const char *path = order <= 0 ? a->path : b->path;
        rh_text(&rows, *path ? path : ".");
        rh_byte(&rows, order < 0 ? 3 : order > 0 ? 1 : 2);
        rh_long(&rows, order > 0 ? 0 : a->size);
        rh_long(&rows, order < 0 ? 0 : b->size);
    }
    if (complete && n <= PAGE)
        complete = snapshot(&merged, dst, -1, hash) && rh_atomic(directory, "seal", hash, 32);
    if (dst >= 0)
        close(dst);
    rh_byte(&body, n > PAGE);
    rh_byte(&body, !complete || n > PAGE);
    rh_int(&body, n > PAGE ? PAGE : n);
    rh_raw(&body, rows.data, rows.size);
    int ok = !rows.failed && !body.failed && rh_atomic(directory, "receipt", body.data, body.size);
    free(rows.data);
    free(body.data);
    release(&merged);
    release(&original);
    return ok;
}

static int matches(int dir, const char *name, int fd) {
    unsigned char *expected = NULL, hash[32];
    size_t n;
    int ok = rh_file(dir, name, &expected, &n, 32) && n == 32 && snapshot(&merged, fd, -1, hash) && !memcmp(expected, hash, 32);
    release(&merged);
    free(expected);
    return ok;
}

/* Record the exchange endpoints before publication. If the helper dies
 * between rename and the decision marker, only the same apply can finish
 * an already exchanged pair. Never guess which tree is disposable. */
static const char *publish(int directory, int apply) {
    unsigned char *cwd = NULL;
    size_t size;
    if (!rh_file(directory, "cwd", &cwd, &size, 4095) || !size || *cwd != '/' || memchr(cwd, 0, size)) {
        free(cwd);
        return "STATE_UNAVAILABLE";
    }
    char *name = strrchr((char *)cwd, '/');
    *name++ = 0;
    int parent = open(*cwd ? (char *)cwd : "/", DIRECTORY);
    int lower = openat(parent, name, DIRECTORY), stage = openat(directory, "staged", DIRECTORY);
    const char *error = "FILE_CONFLICT";
    struct stat a, b, current;
    unsigned char *saved = NULL;
    size_t length;
    if (fstat(lower, &a) < 0 || fstat(stage, &b) < 0)
        goto done;
    char pair[128], swapped[128];
    snprintf(pair, sizeof pair, "%ju:%ju/%ju:%ju", (uintmax_t)a.st_dev, (uintmax_t)a.st_ino, (uintmax_t)b.st_dev, (uintmax_t)b.st_ino);
    snprintf(swapped, sizeof swapped, "%ju:%ju/%ju:%ju", (uintmax_t)b.st_dev, (uintmax_t)b.st_ino, (uintmax_t)a.st_dev, (uintmax_t)a.st_ino);
    if (rh_file(directory, "exchange", &saved, &length, sizeof pair)) {
        if (length == strlen(swapped) && !memcmp(saved, swapped, length)) {
            if (apply)
                error = NULL;
            goto done;
        }
        if (length != strlen(pair) || memcmp(saved, pair, length))
            goto done;
    } else if (errno != ENOENT)
        goto done;
    if (!apply) {
        error = NULL;
        goto done;
    }
    if (!matches(directory, "seal", stage) || !matches(directory, "baseline", lower))
        goto done;
    if (!rh_atomic(directory, "exchange", pair, strlen(pair))) {
        error = "STATE_UNAVAILABLE";
        goto done;
    }
    if (fstatat(parent, name, &current, AT_SYMLINK_NOFOLLOW) < 0 || a.st_ino != current.st_ino || a.st_dev != current.st_dev || fstatat(directory, "staged", &current, AT_SYMLINK_NOFOLLOW) < 0 || b.st_ino != current.st_ino || b.st_dev != current.st_dev)
        goto done;
    if (syscall(SYS_renameat2, directory, "staged", parent, name, RENAME_EXCHANGE) < 0) {
        error = "UNSUPPORTED";
        goto done;
    }
    error = fsync(parent) == 0 && fsync(directory) == 0 ? NULL : "STATE_UNAVAILABLE";
done:
    free(saved);
    if (parent >= 0)
        close(parent);
    if (lower >= 0)
        close(lower);
    if (stage >= 0)
        close(stage);
    free(cwd);
    return error;
}
#else
int rh_overlay_enter(void) {return 0;
} int rh_overlay(int directory, const char *cwd) {
    (void)directory;
    (void)cwd;
    return 0;
}

int rh_receipt(int directory, const char *cwd) {
    (void)directory;
    (void)cwd;
    return 0;
}

static const char *publish(int directory, int apply) {
    (void)directory;
    (void)apply;
    return "UNSUPPORTED";
}
#endif
static int remove_tree(int parent, const char *name, unsigned depth) {
    if (depth > 64)
        return 0;
    int fd = openat(parent, name, DIRECTORY);
    if (fd < 0 && errno == ENOENT)
        return 1;
    if (fd < 0 && errno == EACCES && !fchmodat(parent, name, 0700, AT_SYMLINK_NOFOLLOW))
        fd = openat(parent, name, DIRECTORY);
    if (fd < 0)
        return unlinkat(parent, name, 0) == 0;
    if (fchmod(fd, 0700) < 0) {
        close(fd);
        return 0;
    }
    DIR *dir = fdopendir(fd);
    if (!dir) {
        close(fd);
        return 0;
    }
    struct dirent *p;
    int ok = 1;
    while ((errno = 0, p = readdir(dir))) {
        if (!strcmp(p->d_name, ".") || !strcmp(p->d_name, ".."))
            continue;
        if (!remove_tree(fd, p->d_name, depth + 1)) {
            ok = 0;
            break;
        }
    }
    if (errno)
        ok = 0;
    closedir(dir);
    return ok && unlinkat(parent, name, AT_REMOVEDIR) == 0;
}

int rh_overlay_clear(int dir) {
    return remove_tree(dir, "upper", 0) && remove_tree(dir, "work", 0) && remove_tree(dir, "staged", 0);
}

int rh_decide(uint32_t kind, int dir, const char *key) {
    unsigned char *receipt = NULL;
    size_t n;
    const char *error = "STATE_UNAVAILABLE";
    int lock = openat(dir, "owner.lock", O_RDWR | O_NOFOLLOW | O_CLOEXEC);
    if (lock < 0 || flock(lock, LOCK_EX | LOCK_NB) < 0 || !rh_file(dir, "receipt", &receipt, &n, RH_LIMIT) || n < 6)
        goto end;
    unsigned action = kind == 21 ? 1 : 2;
    if (faccessat(dir, "decision", F_OK, 0) == 0) {
        unsigned char *old = NULL;
        int same = rh_file(dir, "decision", &old, &n, 1) && n == 1 && *old == action;
        free(old);
        if (!same) {
            error = "FILE_CONFLICT";
            goto end;
        }
    } else {
        if (action == 1) {
            if (receipt[0] || receipt[1]) {
                error = "UNSUPPORTED";
                goto end;
            }
            error = publish(dir, 1);
            if (error)
                goto end;
        } else if (!faccessat(dir, "exchange", F_OK, 0)) {
            error = publish(dir, 0);
            if (error)
                goto end;
        }
        unsigned char value = (unsigned char)action;
        if (!rh_atomic(dir, "decision", &value, 1)) {
            error = "STATE_UNAVAILABLE";
            goto end;
        }
    }
    error = rh_overlay_clear(dir) ? NULL : "STATE_UNAVAILABLE";
end:
    if (lock >= 0)
        close(lock);
    free(receipt);
    if (error)
        return rh_refuse(kind, error, "cannot finalize ephemeral tree, inspect stage and working directory");
    rh_buf b = {0};
    rh_byte(&b, 0);
    rh_text(&b, key);
    int result = rh_emit(kind, &b);
    free(b.data);
    return result;
}
