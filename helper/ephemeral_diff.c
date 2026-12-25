#define _GNU_SOURCE
#include "state.h"
#include "ephemeral_diff.h"
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <stdio.h>
#include <fcntl.h>
#include <errno.h>
#include <dirent.h>
#include <sys/stat.h>
#include <sys/file.h>

#ifdef __linux__
#include <sys/xattr.h>

#define DIFF_DIR (O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW)
#define DIFF_REG (O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
#define DIFF_MAX_DEPTH 48u
#define DIFF_MAX_ENTRIES 4096u
#define DIFF_MAX_CHANGES 256u

typedef struct {
    rh_diff_entry *items;
    size_t count;
    size_t cap;
    unsigned visited;
    uint64_t remaining;
    int incomplete;
    int failed;
    const char *filter;
} diff_list;

static int path_matches(const char *rel, const char *filter) {
    if (!filter || !*filter) {
        return 1;
    }
    size_t flen = strlen(filter);
    return strcmp(rel, filter) == 0 || (strncmp(rel, filter, flen) == 0 && rel[flen] == '/');
}

static int dir_could_match(const char *rel, const char *filter) {
    if (!filter || !*filter || !rel || !*rel) {
        return 1;
    }
    if (path_matches(rel, filter)) {
        return 1;
    }
    size_t rlen = strlen(rel);
    return strncmp(filter, rel, rlen) == 0 && filter[rlen] == '/';
}

static void list_free(diff_list *list) {
    for (size_t i = 0; i < list->count; i++) {
        free(list->items[i].path);
    }
    free(list->items);
    list->items = NULL;
    list->count = 0;
    list->cap = 0;
}

static void list_add(diff_list *list, const char *rel, unsigned op, unsigned kind, unsigned flags,
                     uint64_t before_bytes, uint64_t after_bytes, unsigned before_mode,
                     unsigned after_mode) {
    if (list->failed || !path_matches(rel, list->filter)) {
        return;
    }
    if (list->count >= DIFF_MAX_ENTRIES) {
        list->incomplete = 1;
        return;
    }
    if (list->count == list->cap) {
        size_t next_cap = list->cap ? list->cap * 2 : 32;
        if (next_cap > DIFF_MAX_ENTRIES) {
            next_cap = DIFF_MAX_ENTRIES;
        }
        rh_diff_entry *next = realloc(list->items, next_cap * sizeof(rh_diff_entry));
        if (!next) {
            list->failed = 1;
            return;
        }
        list->items = next;
        list->cap = next_cap;
    }
    char *copy = strdup(rel);
    if (!copy) {
        list->failed = 1;
        return;
    }
    rh_diff_entry *e = &list->items[list->count++];
    e->path = copy;
    e->op = op;
    e->kind = kind;
    e->flags = flags;
    e->before_bytes = before_bytes;
    e->after_bytes = after_bytes;
    e->before_mode = before_mode;
    e->after_mode = after_mode;
    e->lower_regular = op != D_OP_ADDED;
}

static int by_entry_path(const void *a, const void *b) {
    return strcmp(((const rh_diff_entry *)a)->path, ((const rh_diff_entry *)b)->path);
}

static unsigned stat_kind(mode_t mode) {
    if (S_ISREG(mode)) {
        return D_KIND_REGULAR;
    }
    if (S_ISDIR(mode)) {
        return D_KIND_DIRECTORY;
    }
    if (S_ISLNK(mode)) {
        return D_KIND_SYMLINK;
    }
    return D_KIND_NON_REGULAR;
}

static int is_whiteout(int upper_fd, const char *name, const struct stat *st) {
    if (S_ISCHR(st->st_mode) && st->st_rdev == 0) {
        return 1;
    }
    if (!S_ISREG(st->st_mode)) {
        return 0;
    }
    int fd = openat(upper_fd, name, DIFF_REG);
    if (fd < 0) {
        return 0;
    }
    char val[16];
    ssize_t n = fgetxattr(fd, "user.overlay.whiteout", val, sizeof val);
    if (n < 0) {
        n = fgetxattr(fd, "trusted.overlay.whiteout", val, sizeof val);
    }
    close(fd);
    return n >= 0;
}

static int is_opaque_dir(int dir_fd) {
    char val[16];
    ssize_t n = fgetxattr(dir_fd, "user.overlay.opaque", val, sizeof val);
    if (n == 1 && val[0] == 'y') {
        return 1;
    }
    n = fgetxattr(dir_fd, "trusted.overlay.opaque", val, sizeof val);
    return n == 1 && val[0] == 'y';
}

static int files_equal(int lower_fd, int upper_fd, const char *name, uint64_t size) {
    int lfd = openat(lower_fd, name, DIFF_REG);
    if (lfd < 0) {
        return -1;
    }
    int ufd = openat(upper_fd, name, DIFF_REG);
    if (ufd < 0) {
        close(lfd);
        return -1;
    }
    struct stat lst, ust;
    if (fstat(lfd, &lst) < 0 || !S_ISREG(lst.st_mode) || fstat(ufd, &ust) < 0 ||
        !S_ISREG(ust.st_mode)) {
        close(lfd);
        close(ufd);
        return -1;
    }
    unsigned char a[16384], b[16384];
    uint64_t left = size;
    int equal = 1;
    while (left) {
        size_t want = left < sizeof a ? (size_t)left : sizeof a;
        size_t ra = 0, rb = 0;
        while (ra < want) {
            ssize_t n = read(lfd, a + ra, want - ra);
            if (n < 0 && errno == EINTR) {
                continue;
            }
            if (n <= 0) {
                equal = -1;
                break;
            }
            ra += (size_t)n;
        }
        while (equal == 1 && rb < want) {
            ssize_t n = read(ufd, b + rb, want - rb);
            if (n < 0 && errno == EINTR) {
                continue;
            }
            if (n <= 0) {
                equal = -1;
                break;
            }
            rb += (size_t)n;
        }
        if (equal != 1) {
            break;
        }
        if (memcmp(a, b, want) != 0) {
            equal = 0;
            break;
        }
        left -= want;
    }
    close(lfd);
    close(ufd);
    return equal;
}

static void walk_deleted_lower(diff_list *list, int lower_fd, const char *prefix, unsigned depth) {
    if (list->failed) {
        return;
    }
    if (depth > DIFF_MAX_DEPTH) {
        list->incomplete = 1;
        return;
    }
    int dup_fd = openat(lower_fd, ".", DIFF_DIR);
    if (dup_fd < 0) {
        list->incomplete = 1;
        return;
    }
    DIR *dir = fdopendir(dup_fd);
    if (!dir) {
        close(dup_fd);
        list->incomplete = 1;
        return;
    }
    struct dirent *p;
    while (!list->failed && (errno = 0, p = readdir(dir))) {
        const char *name = p->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) {
            continue;
        }
        if (list->visited >= DIFF_MAX_ENTRIES) {
            list->incomplete = 1;
            break;
        }
        list->visited++;
        char rel[4096];
        if (snprintf(rel, sizeof rel, "%s%s%s", prefix, *prefix ? "/" : "", name) >=
                (int)sizeof rel ||
            !rh_utf8((const unsigned char *)name, strlen(name), 0)) {
            list->incomplete = 1;
            continue;
        }
        struct stat lst;
        if (fstatat(lower_fd, name, &lst, AT_SYMLINK_NOFOLLOW) < 0) {
            list->incomplete = 1;
            continue;
        }
        unsigned kind = stat_kind(lst.st_mode);
        uint64_t bytes = (kind == D_KIND_REGULAR && lst.st_size >= 0) ? (uint64_t)lst.st_size : 0;
        list_add(list, rel, D_OP_DELETED, kind, D_FLAG_WHITEOUT, bytes, 0,
                 (unsigned)(lst.st_mode & 0777), 0);
        if (kind == D_KIND_DIRECTORY && dir_could_match(rel, list->filter)) {
            int child = openat(lower_fd, name, DIFF_DIR);
            if (child >= 0) {
                walk_deleted_lower(list, child, rel, depth + 1);
                close(child);
            } else {
                list->incomplete = 1;
            }
        }
    }
    if (errno) {
        list->incomplete = 1;
    }
    closedir(dir);
}

static void walk_opaque_missing(diff_list *list, int upper_fd, int lower_fd, const char *prefix,
                                unsigned depth) {
    if (list->failed || lower_fd < 0) {
        return;
    }
    if (depth > DIFF_MAX_DEPTH) {
        list->incomplete = 1;
        return;
    }
    int dup_fd = openat(lower_fd, ".", DIFF_DIR);
    if (dup_fd < 0) {
        list->incomplete = 1;
        return;
    }
    DIR *dir = fdopendir(dup_fd);
    if (!dir) {
        close(dup_fd);
        list->incomplete = 1;
        return;
    }
    struct dirent *p;
    while (!list->failed && (errno = 0, p = readdir(dir))) {
        const char *name = p->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) {
            continue;
        }
        if (list->visited >= DIFF_MAX_ENTRIES) {
            list->incomplete = 1;
            break;
        }
        list->visited++;
        struct stat ust;
        if (fstatat(upper_fd, name, &ust, AT_SYMLINK_NOFOLLOW) == 0) {
            continue;
        }
        if (errno != ENOENT) {
            list->incomplete = 1;
            continue;
        }
        char rel[4096];
        if (snprintf(rel, sizeof rel, "%s%s%s", prefix, *prefix ? "/" : "", name) >=
                (int)sizeof rel ||
            !rh_utf8((const unsigned char *)name, strlen(name), 0)) {
            list->incomplete = 1;
            continue;
        }
        struct stat lst;
        if (fstatat(lower_fd, name, &lst, AT_SYMLINK_NOFOLLOW) < 0) {
            list->incomplete = 1;
            continue;
        }
        unsigned kind = stat_kind(lst.st_mode);
        uint64_t bytes = (kind == D_KIND_REGULAR && lst.st_size >= 0) ? (uint64_t)lst.st_size : 0;
        list_add(list, rel, D_OP_DELETED, kind, D_FLAG_WHITEOUT, bytes, 0,
                 (unsigned)(lst.st_mode & 0777), 0);
        if (kind == D_KIND_DIRECTORY && dir_could_match(rel, list->filter)) {
            int child = openat(lower_fd, name, DIFF_DIR);
            if (child >= 0) {
                walk_deleted_lower(list, child, rel, depth + 1);
                close(child);
            } else {
                list->incomplete = 1;
            }
        }
    }
    if (errno) {
        list->incomplete = 1;
    }
    closedir(dir);
}

static void walk_overlay(diff_list *list, int upper_fd, int lower_fd, const char *prefix,
                         unsigned depth, int parent_opaque) {
    if (list->failed) {
        return;
    }
    if (depth > DIFF_MAX_DEPTH) {
        list->incomplete = 1;
        return;
    }
    int opaque = parent_opaque || is_opaque_dir(upper_fd);
    if (opaque && lower_fd >= 0) {
        walk_opaque_missing(list, upper_fd, lower_fd, prefix, depth);
    }
    int dup_fd = openat(upper_fd, ".", DIFF_DIR);
    if (dup_fd < 0) {
        list->incomplete = 1;
        return;
    }
    DIR *dir = fdopendir(dup_fd);
    if (!dir) {
        close(dup_fd);
        list->incomplete = 1;
        return;
    }
    struct dirent *p;
    while (!list->failed && (errno = 0, p = readdir(dir))) {
        const char *name = p->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) {
            continue;
        }
        if (list->visited >= DIFF_MAX_ENTRIES) {
            list->incomplete = 1;
            break;
        }
        list->visited++;
        char rel[4096];
        if (snprintf(rel, sizeof rel, "%s%s%s", prefix, *prefix ? "/" : "", name) >=
                (int)sizeof rel ||
            !rh_utf8((const unsigned char *)name, strlen(name), 0)) {
            list->incomplete = 1;
            continue;
        }
        if (!dir_could_match(rel, list->filter))
            continue;
        struct stat ust, lst;
        if (fstatat(upper_fd, name, &ust, AT_SYMLINK_NOFOLLOW) < 0) {
            list->incomplete = 1;
            continue;
        }
        int has_lower = lower_fd >= 0 && fstatat(lower_fd, name, &lst, AT_SYMLINK_NOFOLLOW) == 0;
        if (lower_fd >= 0 && !has_lower && errno != ENOENT) {
            list->incomplete = 1;
            continue;
        }
        if (is_whiteout(upper_fd, name, &ust)) {
            if (!has_lower) {
                continue;
            }
            unsigned lkind = stat_kind(lst.st_mode);
            uint64_t lbytes =
                (lkind == D_KIND_REGULAR && lst.st_size >= 0) ? (uint64_t)lst.st_size : 0;
            list_add(list, rel, D_OP_DELETED, lkind, D_FLAG_WHITEOUT, lbytes, 0,
                     (unsigned)(lst.st_mode & 0777), 0);
            if (lkind == D_KIND_DIRECTORY && dir_could_match(rel, list->filter)) {
                int lchild = openat(lower_fd, name, DIFF_DIR);
                if (lchild >= 0) {
                    walk_deleted_lower(list, lchild, rel, depth + 1);
                    close(lchild);
                } else {
                    list->incomplete = 1;
                }
            }
            continue;
        }
        if (S_ISDIR(ust.st_mode)) {
            if (!has_lower) {
                list_add(list, rel, D_OP_ADDED, D_KIND_DIRECTORY, 0, 0, 0, 0,
                         (unsigned)(ust.st_mode & 0777));
                if (dir_could_match(rel, list->filter)) {
                    int uchild = openat(upper_fd, name, DIFF_DIR);
                    if (uchild >= 0) {
                        walk_overlay(list, uchild, -1, rel, depth + 1, 0);
                        close(uchild);
                    } else {
                        list->incomplete = 1;
                    }
                }
            } else if (!S_ISDIR(lst.st_mode)) {
                uint64_t lbytes =
                    (S_ISREG(lst.st_mode) && lst.st_size >= 0) ? (uint64_t)lst.st_size : 0;
                list_add(list, rel, D_OP_MODIFIED, D_KIND_DIRECTORY, 0, lbytes, 0,
                         (unsigned)(lst.st_mode & 0777), (unsigned)(ust.st_mode & 0777));
                if (dir_could_match(rel, list->filter)) {
                    int uchild = openat(upper_fd, name, DIFF_DIR);
                    if (uchild >= 0) {
                        walk_overlay(list, uchild, -1, rel, depth + 1, 0);
                        close(uchild);
                    } else {
                        list->incomplete = 1;
                    }
                }
            } else {
                if ((ust.st_mode & 0777) != (lst.st_mode & 0777)) {
                    list_add(list, rel, D_OP_MODIFIED, D_KIND_DIRECTORY, 0, 0, 0,
                             (unsigned)(lst.st_mode & 0777), (unsigned)(ust.st_mode & 0777));
                }
                if (dir_could_match(rel, list->filter)) {
                    int uchild = openat(upper_fd, name, DIFF_DIR);
                    int lchild = openat(lower_fd, name, DIFF_DIR);
                    if (uchild >= 0 && lchild >= 0) {
                        walk_overlay(list, uchild, lchild, rel, depth + 1, opaque);
                    } else {
                        list->incomplete = 1;
                    }
                    if (uchild >= 0) {
                        close(uchild);
                    }
                    if (lchild >= 0) {
                        close(lchild);
                    }
                }
            }
            continue;
        }
        if (S_ISREG(ust.st_mode)) {
            uint64_t ubytes = ust.st_size >= 0 ? (uint64_t)ust.st_size : 0;
            if (!has_lower) {
                list_add(list, rel, D_OP_ADDED, D_KIND_REGULAR, 0, 0, ubytes, 0,
                         (unsigned)(ust.st_mode & 0777));
            } else if (S_ISREG(lst.st_mode)) {
                uint64_t lbytes = lst.st_size >= 0 ? (uint64_t)lst.st_size : 0;
                if (!path_matches(rel, list->filter))
                    continue;
                int same = 0;
                if (lbytes == ubytes && (ust.st_mode & 0777) == (lst.st_mode & 0777)) {
                    if (ubytes > DIFF_MAX_FILE_BYTES || ubytes > list->remaining / 2) {
                        list->incomplete = 1;
                        continue;
                    }
                    list->remaining -= 2 * ubytes;
                    same = files_equal(lower_fd, upper_fd, name, ubytes);
                    if (same < 0) {
                        list->incomplete = 1;
                        continue;
                    }
                }
                if (!same) {
                    list_add(list, rel, D_OP_MODIFIED, D_KIND_REGULAR, 0, lbytes, ubytes,
                             (unsigned)(lst.st_mode & 0777), (unsigned)(ust.st_mode & 0777));
                }
            } else {
                size_t before = list->count;
                list_add(list, rel, D_OP_MODIFIED, D_KIND_REGULAR, 0, 0, ubytes,
                         (unsigned)(lst.st_mode & 0777), (unsigned)(ust.st_mode & 0777));
                if (list->count > before)
                    list->items[before].lower_regular = 0;
                if (S_ISDIR(lst.st_mode) && dir_could_match(rel, list->filter)) {
                    int lchild = openat(lower_fd, name, DIFF_DIR);
                    if (lchild >= 0) {
                        walk_deleted_lower(list, lchild, rel, depth + 1);
                        close(lchild);
                    } else {
                        list->incomplete = 1;
                    }
                }
            }
            continue;
        }
        unsigned ukind = stat_kind(ust.st_mode);
        if (!has_lower) {
            list_add(list, rel, D_OP_ADDED, ukind, 0, 0, 0, 0, (unsigned)(ust.st_mode & 0777));
        } else {
            uint64_t lbytes =
                (S_ISREG(lst.st_mode) && lst.st_size >= 0) ? (uint64_t)lst.st_size : 0;
            list_add(list, rel, D_OP_MODIFIED, ukind, 0, lbytes, 0, (unsigned)(lst.st_mode & 0777),
                     (unsigned)(ust.st_mode & 0777));
            if (S_ISDIR(lst.st_mode) && dir_could_match(rel, list->filter)) {
                int lchild = openat(lower_fd, name, DIFF_DIR);
                if (lchild >= 0) {
                    walk_deleted_lower(list, lchild, rel, depth + 1);
                    close(lchild);
                } else {
                    list->incomplete = 1;
                }
            }
        }
    }
    if (errno) {
        list->incomplete = 1;
    }
    closedir(dir);
}

/* Anchor every component of the canonical registration path. */
static int open_lower(int directory, char *cwd) {
    int fd = open("/", O_PATH | O_DIRECTORY | O_CLOEXEC);
    char *part = cwd + 1;
    while (fd >= 0) {
        char *slash = strchr(part, '/');
        if (slash)
            *slash = 0;
        int next = -1;
        if (*part && strcmp(part, ".") && strcmp(part, ".."))
            next = openat(fd, part, slash ? O_PATH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC : DIFF_DIR);
        close(fd);
        fd = next;
        if (!slash)
            break;
        part = slash + 1;
    }
    if (fd < 0)
        return -1;
    struct stat st;
    char identity[64];
    unsigned char *saved = NULL;
    size_t len = 0;
    int n = fstat(fd, &st) < 0 ? -1 : snprintf(identity, sizeof identity, "%ju:%ju",
                                               (uintmax_t)st.st_dev, (uintmax_t)st.st_ino);
    int ok = n > 0 && (size_t)n < sizeof identity &&
             rh_file(directory, "lower.id", &saved, &len, sizeof identity) &&
             len == (size_t)n && !memcmp(saved, identity, len);
    free(saved);
    if (!ok) {
        close(fd);
        return -1;
    }
    return fd;
}

static const char *decision_message(int dir) {
    unsigned char *dec = NULL;
    size_t n = 0;
    const char *msg = "ephemeral Run is already finalized; stage is no longer retained";
    if (rh_file(dir, "decision", &dec, &n, 1) && n == 1) {
        if (*dec == 1) {
            msg = "ephemeral Run is already applied; stage is no longer retained";
        } else if (*dec == 2) {
            msg = "ephemeral Run is already discarded; stage is no longer retained";
        }
    }
    free(dec);
    return msg;
}

int rh_diff(uint32_t kind, rh_state *s, const char *key, int dir, const char *filter_path,
            uint64_t offset, uint32_t max_bytes) {
    if (faccessat(dir, "baseline", F_OK, 0) != 0) {
        return rh_refuse(kind, "UNSUPPORTED", "Run is not an ephemeral overlay Run");
    }
    rh_status status;
    struct stat info;
    int lock = openat(dir, "owner.lock", DIFF_REG);
    if (lock < 0 || fstat(lock, &info) < 0 || !S_ISREG(info.st_mode) ||
        info.st_uid != geteuid() || info.st_nlink != 1 || (info.st_mode & 0077)) {
        if (lock >= 0)
            close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "ephemeral Run lock is unavailable");
    }
    if (flock(lock, LOCK_SH | LOCK_NB) < 0) {
        int busy = (errno == EWOULDBLOCK || errno == EAGAIN);
        close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE",
                         busy ? "ephemeral Run is still running" : "cannot lock ephemeral Run");
    }
    if (fstatat(dir, "decision", &info, AT_SYMLINK_NOFOLLOW) == 0 || errno != ENOENT) {
        const char *msg = decision_message(dir);
        close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE", msg);
    }
    if (fstatat(dir, "exchange", &info, AT_SYMLINK_NOFOLLOW) == 0 || errno != ENOENT) {
        close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "ephemeral exchange is unresolved");
    }
    if (!rh_status_read(dir, &status) || status.state != 4) {
        close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE",
                         "ephemeral Run has not exited; stage is not ready");
    }
    unsigned char *cwd_raw = NULL;
    size_t cwd_len = 0;
    if (!rh_file(dir, "cwd", &cwd_raw, &cwd_len, 4095) || !cwd_len || cwd_raw[0] != '/' ||
        memchr(cwd_raw, 0, cwd_len)) {
        free(cwd_raw);
        close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE",
                         "ephemeral Run working directory is unavailable");
    }
    int lower_root = open_lower(dir, (char *)cwd_raw);
    free(cwd_raw);
    int upper_root = openat(dir, "upper", DIFF_DIR);
    if (lower_root < 0 || upper_root < 0) {
        if (lower_root >= 0) {
            close(lower_root);
        }
        if (upper_root >= 0) {
            close(upper_root);
        }
        close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "ephemeral overlay stage is unavailable");
    }

    diff_list list = {0};
    list.filter = filter_path;
    list.remaining = 64u * 1024u * 1024u;
    struct stat lower, upper;
    if (fstat(lower_root, &lower) < 0 || fstat(upper_root, &upper) < 0)
        list.failed = 1;
    else if ((upper.st_mode & 0777) != (lower.st_mode & 0777))
        list_add(&list, ".", D_OP_MODIFIED, D_KIND_DIRECTORY, 0, 0, 0,
                 lower.st_mode & 0777, upper.st_mode & 0777);
    walk_overlay(&list, upper_root, lower_root, "", 0, 0);
    if (list.failed) {
        list_free(&list);
        close(lower_root);
        close(upper_root);
        close(lock);
        return rh_refuse(kind, "STATE_UNAVAILABLE", "allocation failed while scanning overlay");
    }
    if (list.count > 1) {
        qsort(list.items, list.count, sizeof(rh_diff_entry), by_entry_path);
    }

    rh_diff_window win = {0};
    win.remaining = list.remaining;
    win.offset = offset;
    win.cap = max_bytes;
    int incomplete = list.incomplete;
    for (size_t i = 0; i < list.count; i++) {
        if (!rh_diff_entry_hunks(&win, &list.items[i], lower_root, upper_root, &incomplete) ||
            win.slice.failed) {
            free(win.slice.data);
            list_free(&list);
            close(lower_root);
            close(upper_root);
            close(lock);
            return rh_refuse(kind, "STATE_UNAVAILABLE", "failed to compute ephemeral diff");
        }
    }
    close(lower_root);
    close(upper_root);
    close(lock);

    if (offset > win.total) {
        free(win.slice.data);
        list_free(&list);
        return rh_refuse(kind, "OUTPUT_RANGE_UNAVAILABLE",
                         "requested diff byte offset exceeds total diff bytes");
    }
    size_t delivered = win.slice.size;
    if (offset + delivered < win.total) {
        for (unsigned cut = 0; cut < 3 && delivered && !rh_utf8(win.slice.data, delivered, 0);
             cut++) {
            delivered--;
        }
    }
    if ((delivered && !rh_utf8(win.slice.data, delivered, 0)) || (win.slice.size && !delivered)) {
        free(win.slice.data);
        list_free(&list);
        return rh_refuse(kind, "CONFIG_INVALID",
                         "requested diff boundary splits a UTF-8 character");
    }

    int changes_truncated = list.count > DIFF_MAX_CHANGES;
    uint32_t emit_count = changes_truncated ? DIFF_MAX_CHANGES : (uint32_t)list.count;
    rh_buf body = {0};
    rh_byte(&body, 0);
    rh_text(&body, s->generation);
    rh_text(&body, key);
    rh_text(&body, filter_path ? filter_path : "");
    rh_byte(&body, (unsigned)changes_truncated);
    rh_byte(&body, (unsigned)incomplete);
    rh_int(&body, emit_count);
    for (uint32_t i = 0; i < emit_count; i++) {
        const rh_diff_entry *e = &list.items[i];
        rh_text(&body, e->path);
        rh_byte(&body, e->op);
        rh_byte(&body, e->kind);
        rh_byte(&body, e->flags);
        rh_long(&body, e->before_bytes);
        rh_long(&body, e->after_bytes);
    }
    rh_long(&body, offset);
    rh_long(&body, offset + delivered);
    rh_long(&body, win.total);
    rh_bytes(&body, win.slice.data ? win.slice.data : (const unsigned char *)"", delivered);

    int result = body.failed
                     ? rh_refuse(kind, "STATE_UNAVAILABLE", "cannot serialize ephemeral diff")
                     : rh_emit(kind, &body);
    free(body.data);
    free(win.slice.data);
    list_free(&list);
    return result;
}
#else
int rh_diff(uint32_t kind, rh_state *s, const char *key, int dir, const char *filter_path,
            uint64_t offset, uint32_t max_bytes) {
    (void)s;
    (void)key;
    (void)dir;
    (void)filter_path;
    (void)offset;
    (void)max_bytes;
    return rh_refuse(kind, "UNSUPPORTED", "ephemeral diff requires Linux");
}
#endif
