#include "lazy.h"
#ifdef __linux__
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>
/* Linux FUSE ABI 7.31, native endian. Keep the fixed layouts here so
 * standalone musl builds need neither kernel headers nor libfuse. */
enum {
    LOOKUP = 1, FORGET = 2, GETATTR = 3, SETATTR = 4, MKDIR = 9, UNLINK = 10, RMDIR = 11, OPEN = 14, READ = 15, WRITE = 16, STATFS = 17, RELEASE = 18, FSYNC = 20, FLUSH = 25, INIT = 26, OPENDIR = 27, READDIR = 28, RELEASEDIR = 29, FSYNCDIR = 30, ACCESS = 34, CREATE = 35, DESTROY = 38, BATCH_FORGET = 42
};
typedef struct {
    uint32_t len, op;
    uint64_t unique, id;
    uint32_t uid, gid, pid, pad;
} header;
typedef struct {
    uint32_t len;
    int32_t error;
    uint64_t unique;
} response;
typedef struct {
    uint64_t ino, size, blocks, atime, mtime, ctime;
    uint32_t ns[3], mode, nlink, uid, gid, rdev, blksize, flags;
} attr;
typedef struct {
    uint64_t id, generation, ttl, valid;
    uint32_t ns[2];
    attr info;
} entry;
typedef struct {
    uint64_t valid, pad;
    attr info;
} attributes;
typedef struct {
    uint64_t fh, offset;
    uint32_t size, flags;
    uint64_t owner, pad;
} io_request;
typedef struct {
    uint32_t valid, pad;
    uint64_t fh, size, owner, atime, mtime, ctime;
    uint32_t ns[3], mode;
} setattr;
typedef struct {
    uint64_t ino, off;
    uint32_t length, type;
} dirent;
static node * nodes[MAX_NODES + 1];
static unsigned used;
static int trouble;
static int send_reply(int fd, header * h, int error, void *body, size_t n) {
    response r = {sizeof r + (uint32_t)n, -error, h->unique};
    struct iovec parts[] = {
        { &r, sizeof r},
        {body, n}
    };
    ssize_t sent = writev(fd, parts, n ? 2 : 1);
    return sent == (ssize_t)r.len || (sent < 0 && errno == ENOENT);
}

static attr info(node * f) {
    attr a = {0};
    a.ino = f->id;
    a.size = f->size;
    a.blocks = (f->size + 511) / 512;
    a.atime = a.mtime = a.ctime = f->mtime;
    a.mode = f->mode;
    a.nlink = S_ISDIR(f->mode) ? 2 : 1;
    a.uid = geteuid();
    a.gid = getegid();
    a.blksize = 4096;
    return a;
}

static node * add(node * parent, char *name, uint32_t source, uint32_t mode, uint64_t size, uint64_t mtime) {
    if (used >= MAX_NODES || !name)
        return NULL;
    node * f = calloc(1, sizeof *f);
    if (!f)
        return NULL;
    f->name = name;
    f->id = ++used;
    nodes[used] = f;
    f->parent = parent ? parent->id : 0;
    f->source = source;
    f->mode = mode & (S_IFMT | 0777);
    f->mtime = mtime;
    f->size = f->lower = f->original = size;
    return f;
}

static int component(const char *name) {
    size_t n = strlen(name);
    return n && n <= 255 && strcmp(name, ".") && strcmp(name, "..") && !strchr(name, '/') && rh_utf8((const unsigned char *)name, n, 0);
}

static int list(node * dir) {
    if (dir->listed)
        return dir->listed == 1;
    dir->listed = -1;
    uint64_t offset = 0;
    while (!dir->created) {
        rh_reader r;
        if (!lazy_fetch(1, dir->source, offset, &r))
            return 0;
        uint32_t count = rh_read_int(&r);
        if (count > 128)
            return 0;
        for (unsigned i = 0; i < count; i++) {
            uint32_t source = rh_read_int(&r);
            char *name = rh_read_text(&r);
            uint32_t mode = rh_read_int(&r);
            uint64_t size = rh_read_long(&r), mtime = rh_read_long(&r);
            if (!source || !name || !component(name) || (!S_ISDIR(mode) && !S_ISREG(mode)) || size > INT64_MAX || !add(dir, name, source, mode, size, mtime)) {
                free(name);
                return 0;
            }
        }
        if (!rh_done(&r))
            return 0;
        if (count < 128)
            break;
        offset += count;
    }
    dir->listed = 1;
    return 1;
}

static node * find(node * dir, const char *name) {
    for (unsigned i = used; i > dir->id; i--) {
        node * f = nodes[i];
        if (f->parent == dir->id && !f->deleted && !strcmp(name, f->name))
            return f;
    }
    return NULL;
}

static int named(int fd, header * h, node * dir, unsigned char *data, size_t size) {
    unsigned skip = h->op == CREATE ? 16 : h->op == MKDIR ? 8 : 0;
    if (size <= skip || data[size - 1] || !component((char *)data + skip))
        return send_reply(fd, h, EINVAL, NULL, 0);
    char *name = (char *)data + skip;
    if (!list(dir)) {
        trouble = 1;
        return send_reply(fd, h, EIO, NULL, 0);
    }
    node * f = find(dir, name);
    if (skip) {
        if (f)
            return send_reply(fd, h, EEXIST, NULL, 0);
        uint32_t mode;
        memcpy(&mode, data + (h->op == CREATE ? 4 : 0), 4);
        char *copy = strdup(name);
        f = add(dir, copy, 0, (mode & 0777) | (h->op == CREATE ? S_IFREG : S_IFDIR), 0, time(NULL));
        if (!f) {
            free(copy);
            return send_reply(fd, h, ENOSPC, NULL, 0);
        }
        f->created = 1;
    }
    if (!f)
        return send_reply(fd, h, ENOENT, NULL, 0);
    if (h->op == UNLINK || h->op == RMDIR) {
        if (S_ISDIR(f->mode)) {
            if (h->op != RMDIR)
                return send_reply(fd, h, EISDIR, NULL, 0);
            if (!list(f))
                return send_reply(fd, h, EIO, NULL, 0);
            for (unsigned i = f->id + 1; i <= used; i++)
                if (nodes[i]->parent == f->id && !nodes[i]->deleted)
                    return send_reply(fd, h, ENOTEMPTY, NULL, 0);
        } else if (h->op == RMDIR)
            return send_reply(fd, h, ENOTDIR, NULL, 0);
        f->deleted = 1;
        return send_reply(fd, h, 0, NULL, 0);
    }
    struct {
        entry e;
        uint64_t fh, flags;
    } out = {0};
    out.e.id = out.fh = f->id;
    out.e.generation = 1;
    out.e.info = info(f);
    return send_reply(fd, h, 0, &out, h->op == CREATE ? sizeof out : sizeof(entry));
}

static int contents(int fd, header * h, node * f, unsigned char *data, size_t n) {
    io_request io;
    if (n < sizeof io)
        return 0;
    memcpy(&io, data, sizeof io);
    unsigned char buffer[2 * BLOCK];
    if (io.size > sizeof buffer || io.offset > (uint64_t)INT64_MAX - io.size)
        return send_reply(fd, h, EINVAL, NULL, 0);
    if (h->op == READDIR) {
        if (!list(f)) {
            trouble = 1;
            return send_reply(fd, h, EIO, NULL, 0);
        }
        size_t len = 0;
        for (uint64_t pos = io.offset; pos < used + 2; pos++) {
            node * child = pos == 0 ? f : pos == 1 ? (f->parent ? nodes[f->parent] : f) : nodes[pos - 1];
            if (pos >= 2 && (child->parent != f->id || child->deleted))
                continue;
            const char *name = pos == 0 ? "." : pos == 1 ? ".." : child->name;
            dirent d = {
                child->id,
                pos + 1,
                (uint32_t)strlen(name),
                S_ISDIR(child->mode) ? 4 : 8
            };
            size_t record = (sizeof d + d.length + 7) & ~(size_t)7;
            if (len + record > io.size)
                break;
            memset(buffer + len, 0, record);
            memcpy(buffer + len, &d, sizeof d);
            memcpy(buffer + len + sizeof d, name, d.length);
            len += record;
        }
        return send_reply(fd, h, 0, buffer, len);
    }
    int writing = h->op == WRITE;
    size_t count = io.size;
    if (writing && n - sizeof io != count)
        return 0;
    if (!writing && io.offset + count > f->size)
        count = io.offset >= f->size ? 0 : f->size - io.offset;
    if (!lazy_io(f, io.offset, writing ? data + sizeof io : buffer, count, writing)) {
        trouble = 1;
        return send_reply(fd, h, EIO, NULL, 0);
    }
    if (!writing)
        return send_reply(fd, h, 0, buffer, count);
    f->mtime = time(NULL);
    uint32_t wrote[2] = {io.size, 0};
    return send_reply(fd, h, 0, wrote, sizeof wrote);
}

int lazy_request(int fd, int init) {
    union {
        header h;
        unsigned char bytes[2 * BLOCK + 4096];
    } request;
    ssize_t n = read(fd, request.bytes, sizeof request.bytes);
    header * h = &request.h;
    if (n < (ssize_t)sizeof *h || n != h->len)
        return 0;
    size_t size = h->len - sizeof *h;
    unsigned char *data = request.bytes + sizeof *h;
    if (init) {
        uint32_t version[2];
        if (h->op != INIT || size < 16)
            return 0;
        memcpy(version, data, sizeof version);
        if (version[0] != 7 || version[1] < 31 || !add(NULL, strdup(""), 0, S_IFDIR | 0700, 0, time(NULL)))
            return 0;
        uint32_t out[16] = {7, 31, 0, 0, 0, BLOCK, 1};
        return send_reply(fd, h, 0, out, sizeof out);
    }
    if (h->op == FORGET || h->op == BATCH_FORGET)
        return 1;
    if (h->op == DESTROY)
        return 0;
    if (!h->id || h->id > used)
        return send_reply(fd, h, ENOSYS, NULL, 0);
    node * f = nodes[h->id];
    switch (h->op) {
        case LOOKUP : case CREATE : case MKDIR : case RMDIR : case UNLINK : return named(fd, h, f, data, size);
        case SETATTR : case GETATTR : {
            if (h->op == SETATTR) {
                setattr a;
                if (size < sizeof a)
                    return 0;
                memcpy(&a, data, sizeof a);
                if (a.valid & 6)
                    return send_reply(fd, h, EPERM, NULL, 0);
                if (a.valid & 8) {
                    if (a.size > INT64_MAX)
                        return send_reply(fd, h, EFBIG, NULL, 0);
                    lazy_resize(f, a.size);
                }
                if (a.valid & 1)
                    f->mode = (f->mode & S_IFMT) | (a.mode & 0777);
                f->mtime = (a.valid & 32) && !(a.valid & 256) ? a.mtime : (uint64_t)time(NULL);
                f->modified = 1;
            }
            attributes out = {0, 0, info(f)};
            return send_reply(fd, h, 0, &out, sizeof out);
        }
        case OPEN : case OPENDIR : {
            uint64_t out[2] = {f->id, 0};
            return send_reply(fd, h, 0, out, sizeof out);
        }
        case READDIR : case READ : case WRITE : return contents(fd, h, f, data, size);
        case RELEASE : case RELEASEDIR : case FLUSH : case FSYNC : case FSYNCDIR : case ACCESS : return send_reply(fd, h, 0, NULL, 0);
        case STATFS : {
            uint32_t out[20] = {0};
            out[10] = 4096;
            out[11] = 255;
            out[12] = 4096;
            return send_reply(fd, h, 0, out, sizeof out);
        }
    default:
        return send_reply(fd, h, ENOSYS, NULL, 0);
    }
}

static char *relative(node * f, char path[4096]) {
    char *end = path + 4095;
    *end = 0;
    while (f->parent) {
        size_t n = strlen(f->name);
        if ((size_t)(end - path) < n + (end != path + 4095))
            return NULL;
        if (end != path + 4095)
            *--end = '/';
        end -= n;
        memcpy(end, f->name, n);
        f = nodes[f->parent];
    }
    return *end ? end : ".";
}

int lazy_receipt(int directory, const rh_start *q, int incomplete) {
    rh_buf rows = {0}, body = {0};
    unsigned count = 0, truncated = 0;
    for (unsigned i = 1; i <= used; i++) {
        node * f = nodes[i];
        if (f->created ? f->deleted : (!f->deleted && !f->modified))
            continue;
        char path[4096];
        char *name = relative(f, path);
        if (!name || count == 256) {
            truncated = 1;
            break;
        }
        rh_text(&rows, name);
        rh_byte(&rows, f->deleted ? 3 : f->created ? 1 : 2);
        rh_long(&rows, f->original);
        rh_long(&rows, f->deleted ? 0 : f->size);
        count++;
    }
    rh_byte(&body, 2);
    rh_long(&body, q->files);
    rh_long(&body, q->bytes);
    rh_long(&body, fetched_files);
    rh_long(&body, fetched_bytes);
    rh_byte(&body, truncated);
    rh_byte(&body, incomplete || trouble || truncated);
    rh_int(&body, count);
    rh_raw(&body, rows.data, rows.size);
    int ok = !rows.failed && !body.failed && rh_atomic(directory, "lazy", body.data, body.size);
    free(rows.data);
    free(body.data);
    while (used) {
        lazy_release(nodes[used]);
        free(nodes[used--]);
    }
    return ok;
}
#endif
