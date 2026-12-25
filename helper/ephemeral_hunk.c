#define _GNU_SOURCE
#include "ephemeral_diff.h"
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <stdio.h>
#include <fcntl.h>
#include <errno.h>
#include <sys/stat.h>

#ifdef __linux__
#define DIFF_DIR (O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW)
#define DIFF_REG (O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
#define DIFF_MAX_MYERS 512u
#define DIFF_CONTEXT 3u

enum { E_EQ = 0, E_DEL = 1, E_ADD = 2 };

typedef struct {
    const char *ptr;
    size_t len;
    uint64_t hash;
    int has_nl;
} diff_line;

static void win_write(rh_diff_window *w, const char *p, size_t n) {
    if (!n || w->slice.failed) {
        return;
    }
    uint64_t start = w->total;
    uint64_t end = start + n;
    uint64_t win_end = (w->offset > UINT64_MAX - w->cap) ? UINT64_MAX : w->offset + w->cap;
    if (end > w->offset && start < win_end) {
        size_t skip = start < w->offset ? (size_t)(w->offset - start) : 0;
        size_t take = n - skip;
        if (start + skip + take > win_end) {
            take = (size_t)(win_end - (start + skip));
        }
        rh_raw(&w->slice, p + skip, take);
    }
    w->total = end;
}

static void win_str(rh_diff_window *w, const char *s) {
    win_write(w, s, strlen(s));
}

static void win_fmt(rh_diff_window *w, const char *fmt, const char *a, const char *b) {
    char buf[4200];
    int n = b ? snprintf(buf, sizeof buf, fmt, a, b) : snprintf(buf, sizeof buf, fmt, a);
    if (n > 0 && (size_t)n < sizeof buf) {
        win_write(w, buf, (size_t)n);
    }
}

static int open_rel_regular(int root_fd, const char *rel) {
    int cur = openat(root_fd, ".", DIFF_DIR);
    if (cur < 0) {
        return -1;
    }
    const char *p = rel;
    while (*p) {
        const char *slash = strchr(p, '/');
        if (!slash) {
            int fd = openat(cur, p, DIFF_REG);
            close(cur);
            if (fd < 0) {
                return -1;
            }
            struct stat st;
            if (fstat(fd, &st) < 0 || !S_ISREG(st.st_mode)) {
                close(fd);
                return -1;
            }
            return fd;
        }
        size_t len = (size_t)(slash - p);
        char part[512];
        if (!len || len >= sizeof part) {
            close(cur);
            return -1;
        }
        memcpy(part, p, len);
        part[len] = 0;
        int next = openat(cur, part, DIFF_DIR);
        close(cur);
        if (next < 0) {
            return -1;
        }
        cur = next;
        p = slash + 1;
    }
    close(cur);
    return -1;
}

static int read_file_bounded(int root_fd, const char *rel, uint64_t expected, rh_diff_window *w,
                             unsigned char **out, size_t *out_len,
                             int *oversized, int *binary) {
    *out = NULL;
    *out_len = 0;
    *oversized = expected > DIFF_MAX_FILE_BYTES;
    size_t size = *oversized ? DIFF_SAMPLE : (size_t)expected;
    if (size > w->remaining)
        return 0;
    w->remaining -= size;
    *binary = 0;
    int fd = open_rel_regular(root_fd, rel);
    if (fd < 0) {
        return 0;
    }
    struct stat st;
    if (fstat(fd, &st) < 0 || st.st_size < 0 || (uint64_t)st.st_size != expected) {
        close(fd);
        return 0;
    }
    unsigned char *buf = malloc(size ? size : 1);
    if (!buf) {
        close(fd);
        return -1;
    }
    size_t used = 0;
    while (used < size) {
        ssize_t n = read(fd, buf + used, size - used);
        if (n < 0 && errno == EINTR) {
            continue;
        }
        if (n <= 0) {
            break;
        }
        used += (size_t)n;
    }
    int complete = used == size && fstat(fd, &st) == 0 && (uint64_t)st.st_size == expected;
    close(fd);
    if (!complete) {
        free(buf);
        return 0;
    }
    if (*oversized) {
        /* A sample can end in the middle of a valid UTF-8 scalar. */
        size_t start = used - 1;
        while (used - start < 4 && (buf[start] & 0xc0) == 0x80)
            start--;
        unsigned lead = buf[start];
        size_t width = lead >= 0xf0 && lead <= 0xf4 ? 4 :
                       lead >= 0xe0 && lead < 0xf0 ? 3 : lead >= 0xc2 && lead < 0xe0 ? 2 : 1;
        if (used - start < width)
            used = start;
    }
    if (!rh_utf8(buf, used, 0)) {
        *binary = 1;
    }
    *out = buf;
    *out_len = used;
    return 1;
}

static uint64_t fnv1a(const char *p, size_t n) {
    uint64_t h = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < n; i++) {
        h ^= (unsigned char)p[i];
        h *= UINT64_C(1099511628211);
    }
    return h;
}

static int split_lines(const unsigned char *buf, size_t len, diff_line **out, size_t *count) {
    *out = NULL;
    *count = 0;
    if (!len) {
        return 1;
    }
    size_t lines = 0;
    for (size_t i = 0; i < len; i++) {
        if (buf[i] == '\n') {
            lines++;
        }
    }
    if (buf[len - 1] != '\n') {
        lines++;
    }
    diff_line *arr = malloc(lines * sizeof(diff_line));
    if (!arr) {
        return 0;
    }
    size_t idx = 0, start = 0;
    for (size_t i = 0; i < len; i++) {
        if (buf[i] == '\n') {
            arr[idx].ptr = (const char *)(buf + start);
            arr[idx].len = i - start;
            arr[idx].hash = fnv1a(arr[idx].ptr, arr[idx].len);
            arr[idx].has_nl = 1;
            idx++;
            start = i + 1;
        }
    }
    if (start < len) {
        arr[idx].ptr = (const char *)(buf + start);
        arr[idx].len = len - start;
        arr[idx].hash = fnv1a(arr[idx].ptr, arr[idx].len);
        arr[idx].has_nl = 0;
        idx++;
    }
    *out = arr;
    *count = idx;
    return 1;
}

static int line_eq(const diff_line *a, const diff_line *b) {
    return a->hash == b->hash && a->len == b->len && a->has_nl == b->has_nl &&
           (!a->len || memcmp(a->ptr, b->ptr, a->len) == 0);
}

static int compute_ops(const diff_line *a, size_t na, const diff_line *b, size_t nb,
                       unsigned char **ops_out, size_t *nop_out) {
    *ops_out = NULL;
    *nop_out = 0;
    size_t pre = 0;
    while (pre < na && pre < nb && line_eq(&a[pre], &b[pre])) {
        pre++;
    }
    size_t suf = 0;
    while (suf < na - pre && suf < nb - pre && line_eq(&a[na - 1 - suf], &b[nb - 1 - suf])) {
        suf++;
    }
    size_t ma = na - pre - suf;
    size_t mb = nb - pre - suf;

    unsigned char *mid = NULL;
    size_t nmid = 0;
    if (!ma || !mb) {
        nmid = ma + mb;
        mid = malloc(nmid ? nmid : 1);
        if (!mid) {
            return 0;
        }
        memset(mid, ma ? E_DEL : E_ADD, nmid);
    } else {
        const diff_line *am = a + pre;
        const diff_line *bm = b + pre;
        size_t max_d = ma + mb;
        if (max_d > DIFF_MAX_MYERS) {
            max_d = DIFF_MAX_MYERS;
        }
        int32_t **trace = calloc(max_d + 1, sizeof(int32_t *));
        if (!trace) {
            return 0;
        }
        int found_d = -1;
        int oom = 0;
        for (size_t d = 0; d <= max_d; d++) {
            int32_t *cur = malloc((2 * d + 1) * sizeof(int32_t));
            if (!cur) {
                oom = 1;
                break;
            }
            for (size_t i = 0; i < 2 * d + 1; i++) {
                cur[i] = -1;
            }
            trace[d] = cur;
            if (d == 0) {
                int x = 0;
                while ((size_t)x < ma && (size_t)x < mb && line_eq(&am[x], &bm[x])) {
                    x++;
                }
                cur[0] = x;
                if ((size_t)x == ma && (size_t)x == mb) {
                    found_d = 0;
                    break;
                }
                continue;
            }
            const int32_t *prev = trace[d - 1];
            int po = (int)(d - 1);
            int co = (int)d;
            for (int k = -(int)d; k <= (int)d; k += 2) {
                int down_ok = (k != (int)d && prev[po + k + 1] >= 0 &&
                               (size_t)(prev[po + k + 1] - k) <= mb);
                int right_ok =
                    (k != -(int)d && prev[po + k - 1] >= 0 && (size_t)prev[po + k - 1] < ma);
                if (!down_ok && !right_ok) {
                    continue;
                }
                int take_down = down_ok && (!right_ok || prev[po + k + 1] >= prev[po + k - 1] + 1);
                int x = take_down ? prev[po + k + 1] : prev[po + k - 1] + 1;
                int y = x - k;
                while ((size_t)x < ma && (size_t)y < mb && line_eq(&am[x], &bm[y])) {
                    x++;
                    y++;
                }
                cur[co + k] = x;
                if ((size_t)x == ma && (size_t)y == mb) {
                    found_d = (int)d;
                    break;
                }
            }
            if (found_d >= 0) {
                break;
            }
        }
        if (oom) {
            for (size_t d = 0; d <= max_d; d++) {
                free(trace[d]);
            }
            free(trace);
            return 0;
        }
        if (found_d >= 0) {
            size_t cap = ma + mb;
            mid = malloc(cap ? cap : 1);
            if (!mid) {
                for (size_t d = 0; d <= max_d; d++) {
                    free(trace[d]);
                }
                free(trace);
                return 0;
            }
            int x = (int)ma, y = (int)mb;
            for (int d = found_d; d > 0; d--) {
                int k = x - y;
                const int32_t *prev = trace[d - 1];
                int po = d - 1;
                int down_ok =
                    (k != d && prev[po + k + 1] >= 0 && (size_t)(prev[po + k + 1] - k) <= mb);
                int right_ok =
                    (k != -d && prev[po + k - 1] >= 0 && (size_t)prev[po + k - 1] < ma);
                int take_down = down_ok && (!right_ok || prev[po + k + 1] >= prev[po + k - 1] + 1);
                int prev_k = take_down ? k + 1 : k - 1;
                int prev_x = prev[po + prev_k];
                int prev_y = prev_x - prev_k;
                while (x > prev_x && y > prev_y) {
                    mid[nmid++] = E_EQ;
                    x--;
                    y--;
                }
                if (take_down) {
                    mid[nmid++] = E_ADD;
                    y--;
                } else {
                    mid[nmid++] = E_DEL;
                    x--;
                }
            }
            while (x > 0 && y > 0) {
                mid[nmid++] = E_EQ;
                x--;
                y--;
            }
            for (size_t i = 0; i < nmid / 2; i++) {
                unsigned char tmp = mid[i];
                mid[i] = mid[nmid - 1 - i];
                mid[nmid - 1 - i] = tmp;
            }
        } else {
            nmid = ma + mb;
            mid = malloc(nmid ? nmid : 1);
            if (!mid) {
                for (size_t d = 0; d <= max_d; d++) {
                    free(trace[d]);
                }
                free(trace);
                return 0;
            }
            memset(mid, E_DEL, ma);
            memset(mid + ma, E_ADD, mb);
        }
        for (size_t d = 0; d <= max_d; d++) {
            free(trace[d]);
        }
        free(trace);
    }

    size_t total = pre + nmid + suf;
    unsigned char *ops = malloc(total ? total : 1);
    if (!ops) {
        free(mid);
        return 0;
    }
    if (pre) {
        memset(ops, E_EQ, pre);
    }
    if (nmid) {
        memcpy(ops + pre, mid, nmid);
    }
    if (suf) {
        memset(ops + pre + nmid, E_EQ, suf);
    }
    free(mid);
    *ops_out = ops;
    *nop_out = total;
    return 1;
}

static void emit_diff_line(rh_diff_window *w, char prefix, const diff_line *line) {
    win_write(w, &prefix, 1);
    win_write(w, line->ptr, line->len);
    win_write(w, "\n", 1);
    if (!line->has_nl) {
        win_str(w, "\\ No newline at end of file\n");
    }
}

static int emit_unified(rh_diff_window *w, const rh_diff_entry *e, const unsigned char *abuf,
                        size_t alen, const unsigned char *bbuf, size_t blen) {
    if (e->op == D_OP_ADDED) {
        win_str(w, "--- /dev/null\n");
        win_fmt(w, "+++ b/%s\n", e->path, NULL);
    } else if (e->op == D_OP_DELETED) {
        win_fmt(w, "--- a/%s\n", e->path, NULL);
        win_str(w, "+++ /dev/null\n");
    } else {
        win_fmt(w, "--- a/%s\n", e->path, NULL);
        win_fmt(w, "+++ b/%s\n", e->path, NULL);
    }
    if (e->op == D_OP_MODIFIED && alen == blen && (!alen || memcmp(abuf, bbuf, alen) == 0)) {
        if (e->before_mode != e->after_mode) {
            char mbuf[128];
            int n = snprintf(mbuf, sizeof mbuf, "old mode 100%03o\nnew mode 100%03o\n",
                             e->before_mode & 0777, e->after_mode & 0777);
            if (n > 0 && (size_t)n < sizeof mbuf) {
                win_write(w, mbuf, (size_t)n);
            }
        }
        return 1;
    }
    diff_line *la = NULL, *lb = NULL;
    size_t na = 0, nb = 0;
    if (!split_lines(abuf, alen, &la, &na) || !split_lines(bbuf, blen, &lb, &nb)) {
        free(la);
        free(lb);
        return 0;
    }
    unsigned char *ops = NULL;
    size_t nop = 0;
    if (!compute_ops(la, na, lb, nb, &ops, &nop)) {
        free(la);
        free(lb);
        return 0;
    }
    size_t *apos = malloc((nop + 1) * sizeof(size_t));
    size_t *bpos = malloc((nop + 1) * sizeof(size_t));
    if (!apos || !bpos) {
        free(apos);
        free(bpos);
        free(ops);
        free(la);
        free(lb);
        return 0;
    }
    size_t ia = 0, ib = 0;
    for (size_t i = 0; i < nop; i++) {
        apos[i] = ia;
        bpos[i] = ib;
        if (ops[i] != E_ADD) {
            ia++;
        }
        if (ops[i] != E_DEL) {
            ib++;
        }
    }
    apos[nop] = ia;
    bpos[nop] = ib;

    size_t i = 0;
    while (i < nop) {
        while (i < nop && ops[i] == E_EQ) {
            i++;
        }
        if (i == nop) {
            break;
        }
        size_t start = i > DIFF_CONTEXT ? i - DIFF_CONTEXT : 0;
        size_t end = i;
        while (end < nop) {
            if (ops[end] != E_EQ) {
                end++;
                continue;
            }
            size_t run = end;
            while (run < nop && ops[run] == E_EQ) {
                run++;
            }
            if (run < nop && run - end <= 2 * DIFF_CONTEXT) {
                end = run;
            } else {
                size_t tail = run - end;
                end += tail < DIFF_CONTEXT ? tail : DIFF_CONTEXT;
                break;
            }
        }
        size_t old_count = apos[end] - apos[start];
        size_t new_count = bpos[end] - bpos[start];
        size_t old_start = old_count ? apos[start] + 1 : apos[start];
        size_t new_start = new_count ? bpos[start] + 1 : bpos[start];
        char hdr[128];
        int hn = snprintf(hdr, sizeof hdr, "@@ -%zu,%zu +%zu,%zu @@\n", old_start, old_count,
                          new_start, new_count);
        if (hn > 0 && (size_t)hn < sizeof hdr) {
            win_write(w, hdr, (size_t)hn);
        }
        for (size_t j = start; j < end; j++) {
            if (ops[j] == E_EQ) {
                emit_diff_line(w, ' ', &la[apos[j]]);
            } else if (ops[j] == E_DEL) {
                emit_diff_line(w, '-', &la[apos[j]]);
            } else {
                emit_diff_line(w, '+', &lb[bpos[j]]);
            }
        }
        i = end;
    }
    free(apos);
    free(bpos);
    free(ops);
    free(la);
    free(lb);
    return 1;
}

int rh_diff_entry_hunks(rh_diff_window *w, rh_diff_entry *e, int lower_root, int upper_root,
                        int *incomplete) {
    if (e->kind != D_KIND_REGULAR) {
        return 1;
    }
    unsigned char *abuf = NULL, *bbuf = NULL;
    size_t alen = 0, blen = 0;
    int a_over = 0, b_over = 0, a_bin = 0, b_bin = 0;
    int a_res = 1, b_res = 1;
    if (e->lower_regular) {
        a_res = read_file_bounded(lower_root, e->path, e->before_bytes, w, &abuf, &alen, &a_over, &a_bin);
    }
    if (e->op != D_OP_DELETED) {
        b_res = read_file_bounded(upper_root, e->path, e->after_bytes, w, &bbuf, &blen, &b_over, &b_bin);
    }
    if (a_res < 0 || b_res < 0) {
        free(abuf);
        free(bbuf);
        return 0;
    }
    if (!a_res || !b_res) {
        *incomplete = 1;
        free(abuf);
        free(bbuf);
        return 1;
    }
    if (a_over || b_over)
        *incomplete = 1;
    if (a_bin || b_bin) {
        e->flags |= D_FLAG_BINARY;
        if (e->op == D_OP_ADDED) {
            win_fmt(w, "Binary files /dev/null and b/%s differ\n", e->path, NULL);
        } else if (e->op == D_OP_DELETED) {
            win_fmt(w, "Binary files a/%s and /dev/null differ\n", e->path, NULL);
        } else {
            win_str(w, "Binary files a/");
            win_str(w, e->path);
            win_str(w, " and b/");
            win_str(w, e->path);
            win_str(w, " differ\n");
        }
        free(abuf);
        free(bbuf);
        return 1;
    }
    if (a_over || b_over) {
        win_fmt(w, "Diff omitted for %s (exceeds 2097152-byte file diff limit)\n", e->path, NULL);
        free(abuf);
        free(bbuf);
        return 1;
    }
    int ok = emit_unified(w, e, abuf, alen, bbuf, blen);
    free(abuf);
    free(bbuf);
    return ok;
}
#else
typedef int rh_ephemeral_hunk_non_linux_tu;
#endif
