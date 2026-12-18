#include "files.h"
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
/* Image reads are whole-file base64 documents. The dedicated JSON file path
 * carries an exact 8 MiB raw image (about 11.2 MiB encoded) plus metadata. */
#define F_IMAGE_DEFAULT (2u*1024u*1024u)
static const char b64_table[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
static char *b64_encode(const unsigned char *src, size_t size, size_t *out) {
    if (size > (SIZE_MAX - 2) / 4u * 3u)
        return NULL;
    size_t length = ((size + 2) / 3u) * 4u, at = 0, pos = 0;
    char *text = malloc(length + 1);
    if (!text)
        return NULL;
    while (at + 3 <= size) {
        unsigned value = ((unsigned)src[at] << 16) | ((unsigned)src[at + 1] << 8) | src[at + 2];
        text[pos++] = b64_table[(value >> 18) & 63u];
        text[pos++] = b64_table[(value >> 12) & 63u];
        text[pos++] = b64_table[(value >> 6) & 63u];
        text[pos++] = b64_table[value & 63u];
        at += 3;
    }
    if (at < size) {
        unsigned value = (unsigned)src[at] << 16;
        text[pos++] = b64_table[(value >> 18) & 63u];
        if (at + 1 < size) {
            value |= (unsigned)src[at + 1] << 8;
            text[pos++] = b64_table[(value >> 12) & 63u];
            text[pos++] = b64_table[(value >> 6) & 63u];
            text[pos++] = '=';
        } else {
            text[pos++] = b64_table[(value >> 12) & 63u];
            text[pos++] = '=';
            text[pos++] = '=';
        }
    }
    text[pos] = 0;
    *out = pos;
    return text;
}

static const char *image_media_type(const unsigned char *bytes, size_t size) {
    static const unsigned char png[8] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'};
    if (size >= 8 && !memcmp(bytes, png, 8))
        return "image/png";
    if (size >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff)
        return "image/jpeg";
    if (size >= 6 && (!memcmp(bytes, "GIF87a", 6) || !memcmp(bytes, "GIF89a", 6)))
        return "image/gif";
    if (size >= 12 && !memcmp(bytes, "RIFF", 4) && !memcmp(bytes + 8, "WEBP", 4))
        return "image/webp";
    return NULL;
}

int f_hash_fd(int fd, char hash[65], uint64_t *lines, f_error *e) {
    if (lseek(fd, 0, SEEK_SET) < 0) {
        f_os_error(e, 0);
        return 0;
    }
    rh_hash h;
    rh_hash_init(&h);
    unsigned char buffer[65536], last = 0;
    uint64_t count = 0, total = 0;
    for (; ; ) {
        ssize_t n = read(fd, buffer, sizeof buffer);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) {
            f_os_error(e, 0);
            return 0;
        }
        if (!n)
            break;
        rh_hash_update(&h, buffer, (size_t)n);
        total += (uint64_t)n;
        last = buffer[n - 1];
        if (lines)
            for (ssize_t i = 0; i < n; i++)
                if (buffer[i] == '\n')
                    count++;
    }
    if (lines)
        *lines = count + (total && last != '\n');
    unsigned char digest[32];
    rh_hash_finish(&h, digest);
    rh_hex(digest, 32, hash);
    return 1;
}

int f_load(int fd, j_buf *out, f_error *e) {
    unsigned char buffer[65536];
    out->limit = F_EDIT_LIMIT;
    for (; ; ) {
        ssize_t n = read(fd, buffer, sizeof buffer);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) {
            f_os_error(e, 0);
            return 0;
        }
        if (!n)
            break;
        j_append(out, buffer, (size_t)n);
        if (out->failed) {
            f_fail(e, "FILE_TOO_LARGE", "editing limit is 8388608 bytes");
            return 0;
        }
    }
    return 1;
}

typedef struct {
    j_buf page, line;
    uint64_t index, start, count, rows, position, line_bytes, from;
    int blocked, oversized;
} page;
static int row(page * p, f_error *e) {
    p->index++;
    if (p->index == p->start)
        p->from = p->position - p->line_bytes;
    if (p->index >= p->start && p->rows < p->count && !p->blocked) {
        if (p->oversized || p->line.size > p->page.limit - p->page.size)
            p->blocked = 1;
        else {
            if (!rh_utf8(p->line.data, p->line.size, 1)) {
                f_fail(e, "INVALID_TEXT", "content must be UTF-8");
                return 0;
            }
            j_append(&p->page, p->line.data, p->line.size);
            if (p->page.failed) {
                f_fail(e, "INTERNAL", "allocation failed");
                return 0;
            }
            p->rows++;
        }
    }
    p->line.size = 0;
    p->line.failed = 0;
    p->oversized = 0;
    p->line_bytes = 0;
    return 1;
}

/* Byte pages pin a complete-file hash and never split a UTF-8 character. */
static j_value *byte_page(const j_value *q, const char *path, f_error *e) {
    uint64_t offset, cap, total_lines = 0;
    const char *expected = j_get(q, "if_hash") ? j_string(j_get(q, "if_hash")) : NULL;
    if (j_get(q, "start") || j_get(q, "lines") || !f_number(q, "offset_bytes", 0, &offset) || !f_number(q, "max_bytes", 8192, &cap) || cap < 4 || cap > F_EDIT_LIMIT || (j_get(q, "if_hash") && (!expected || strlen(expected) != 64)))
        return f_fail(e, "CONFIG_INVALID", "invalid byte page bounds");
    if (!f_context(e))
        return NULL;
    char *name = NULL;
    int dir = f_parent(path, 0, &name, e);
    if (dir < 0)
        return NULL;
    int fd = f_open(dir, name, 0, e);
    close(dir);
    free(name);
    if (fd < 0)
        return NULL;
    struct stat before, after;
    j_value *result = NULL, *coverage = NULL;
    unsigned char *bytes = NULL;
    char hash[65];
    if (fstat(fd, &before) < 0) {
        f_os_error(e, 0);
        goto done;
    }
    if (!f_hash_fd(fd, hash, &total_lines, e))
        goto done;
    if (expected && strcmp(expected, hash)) {
        f_fail(e, "FILE_CONFLICT", "file hash changed before continuation");
        goto done;
    }
    if (before.st_size < 0 || offset > (uint64_t)before.st_size) {
        f_fail(e, "CONFIG_INVALID", "byte offset exceeds file size");
        goto done;
    }
    uint64_t available = (uint64_t)before.st_size - offset;
    size_t wanted = (size_t)(available < cap ? available : cap), used = 0;
    bytes = malloc(wanted + 1);
    if (!bytes) {
        f_fail(e, "INTERNAL", "allocation failed");
        goto done;
    }
    while (used < wanted) {
        ssize_t n = pread(fd, bytes + used, wanted - used, (off_t)(offset + used));
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0) {
            f_fail(e, "FILE_CONFLICT", "file changed while reading");
            goto done;
        }
        used += (size_t)n;
    }
    size_t delivered = used;
    if (offset + used < (uint64_t)before.st_size) {
        for (unsigned cut = 0; cut < 3 && delivered && !rh_utf8(bytes, delivered, 1); cut++)
            delivered--;
    }
    if (!rh_utf8(bytes, delivered, 1) || (used && !delivered)) {
        f_fail(e, "INVALID_TEXT", "page is not valid UTF-8 at the requested boundary");
        goto done;
    }
    if (fstat(fd, &after) < 0) {
        f_os_error(e, 0);
        goto done;
    }
    if (!f_identity(&before, &after)) {
        f_fail(e, "FILE_CONFLICT", "file changed while reading");
        goto done;
    }
    uint64_t next = offset + delivered;
    coverage = j_new(J_OBJECT);
    result = j_new(J_OBJECT);
    if (!coverage || !result || !j_integer(coverage, "from", offset) || !j_integer(coverage, "next", next) || !j_integer(coverage, "observed_bytes", (uint64_t)before.st_size) || !j_boolean(coverage, "more", next < (uint64_t)before.st_size) || !j_text(result, "path", path, strlen(path)) || !j_text(result, "requested_path", j_string(j_get(q, "path")) ? j_string(j_get(q, "path")) : path, strlen(j_string(j_get(q, "path")) ? j_string(j_get(q, "path")) : path)) || !j_text(result, "sha256", hash, 64) || !j_text(result, "content", bytes, delivered) || !j_take(result, "coverage", &coverage)) {
        j_free(result);
        result = NULL;
        f_fail(e, "INTERNAL", "allocation failed");
    }
done:
    free(bytes);
    j_free(coverage);
    close(fd);
    return result;
}

/* A whole-file image answer: identity-pinned bytes, standard base64, no paging. */
static j_value *image_bytes(const j_value *q, const char *path, int fd, const struct stat *before, const char *media, f_error *e) {
    if (j_get(q, "start") || j_get(q, "lines") || j_get(q, "offset_bytes") || j_get(q, "if_hash"))
        return f_fail(e, "CONFIG_INVALID", "image reads do not accept start, lines, offset_bytes, or if_hash");
    uint64_t cap;
    if (!f_number(q, "max_bytes", F_IMAGE_DEFAULT, &cap) || !cap || cap > F_EDIT_LIMIT)
        return f_fail(e, "CONFIG_INVALID", "invalid image read bounds");
    if (before->st_size < 0)
        return f_fail(e, "INTERNAL", "cannot observe image size");
    uint64_t size = (uint64_t)before->st_size;
    if (size > cap)
        return f_fail(e, "FILE_TOO_LARGE", "image exceeds the bounded read budget");
    unsigned char *raw = malloc(size ? (size_t)size : 1);
    if (!raw)
        return f_fail(e, "INTERNAL", "allocation failed");
    size_t used = 0;
    while (used < (size_t)size) {
        ssize_t n = pread(fd, raw + used, (size_t)size - used, (off_t)used);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0) {
            free(raw);
            return f_fail(e, "FILE_CONFLICT", "image changed while reading");
        }
        used += (size_t)n;
    }
    struct stat after;
    if (fstat(fd, &after) < 0) {
        free(raw);
        return f_os_error(e, 0);
    }
    if (!f_identity(before, &after)) {
        free(raw);
        return f_fail(e, "FILE_CONFLICT", "image changed while reading");
    }
    unsigned char digest[32];
    char hash[65];
    rh_sha256(raw, (size_t)size, digest);
    rh_hex(digest, 32, hash);
    size_t encoded = 0;
    char *text = b64_encode(raw, (size_t)size, &encoded);
    free(raw);
    if (!text)
        return f_fail(e, "INTERNAL", "allocation failed");
    const char *requested = j_string(j_get(q, "path"));
    if (!requested)
        requested = path;
    j_value *result = j_new(J_OBJECT);
    if (!result || !j_text(result, "path", path, strlen(path)) || !j_text(result, "requested_path", requested, strlen(requested)) || !j_text(result, "sha256", hash, 64) || !j_text(result, "kind", "image", 5) || !j_text(result, "media_type", media, strlen(media)) || !j_text(result, "encoding", "base64", 6) || !j_text(result, "data_base64", text, encoded) || !j_integer(result, "bytes", size)) {
        j_free(result);
        result = NULL;
        f_fail(e, "INTERNAL", "allocation failed");
    }
    free(text);
    return result;
}

/* Opens once, sniffs the magic, and either reads the image or reports that the
 * bytes are ordinary text (forcing an image read refuses instead). */
static j_value *try_image(const j_value *q, const char *path, int force, int *matched, f_error *e) {
    *matched = 0;
    if (!f_context(e))
        return NULL;
    char *name = NULL;
    int dir = f_parent(path, 0, &name, e);
    if (dir < 0)
        return NULL;
    int fd = f_open(dir, name, 0, e);
    close(dir);
    free(name);
    if (fd < 0)
        return NULL;
    struct stat before;
    unsigned char magic[12];
    ssize_t got = 0;
    if (fstat(fd, &before) < 0) {
        f_os_error(e, 0);
        close(fd);
        return NULL;
    }
    while (got < 12) {
        ssize_t n = pread(fd, magic + got, (size_t)(12 - got), got);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) {
            f_os_error(e, 0);
            close(fd);
            return NULL;
        }
        if (!n)
            break;
        got += n;
    }
    const char *media = image_media_type(magic, (size_t)got);
    if (!media) {
        if (force)
            f_fail(e, "UNSUPPORTED_MEDIA", "file bytes are not a supported image");
        close(fd);
        return NULL;
    }
    *matched = 1;
    j_value *result = image_bytes(q, path, fd, &before, media, e);
    close(fd);
    return result;
}

j_value *f_read(const j_value *q, const char *path, f_error *e) {
    const j_value *format = j_get(q, "format");
    int mode = 0;
    if (format) {
        const char *name = format->type == J_TEXT ? j_string(format) : NULL;
        if (!name)
            return f_fail(e, "CONFIG_INVALID", "format must be text, auto, or image");
        if (!strcmp(name, "text"))
            mode = 0;
        else if (!strcmp(name, "auto"))
            mode = 1;
        else if (!strcmp(name, "image"))
            mode = 2;
        else
            return f_fail(e, "CONFIG_INVALID", "format must be text, auto, or image");
    }
    if (mode == 2 && (j_get(q, "start") || j_get(q, "lines") || j_get(q, "offset_bytes") || j_get(q, "if_hash")))
        return f_fail(e, "CONFIG_INVALID", "image reads do not accept start, lines, offset_bytes, or if_hash");
    if (mode != 0) {
        int matched = 0;
        j_value *image = try_image(q, path, mode == 2, &matched, e);
        if (matched)
            return image;
        if (!image && e->code)
            return NULL;
    }
    if (j_get(q, "offset_bytes"))
        return byte_page(q, path, e);
    if (j_get(q, "if_hash"))
        return f_fail(e, "CONFIG_INVALID", "hash guard requires byte paging");
    uint64_t start, count, cap;
    if (!f_number(q, "start", 1, &start) || !f_number(q, "lines", 200, &count) || !start || !count || !f_number(q, "max_bytes", mode == 1 ? 8192 : 0, &cap) || !cap || cap > F_EDIT_LIMIT)
        return f_fail(e, "CONFIG_INVALID", "invalid read bounds");
    if (!f_context(e))
        return NULL;
    char *name = NULL;
    int dir = f_parent(path, 0, &name, e);
    if (dir < 0)
        return NULL;
    int fd = f_open(dir, name, 0, e);
    close(dir);
    free(name);
    if (fd < 0)
        return NULL;
    struct stat before, after;
    j_value *result = NULL;
    page p = {0};
    p.start = start;
    p.count = count;
    p.page.limit = p.line.limit = (size_t)cap;
    rh_hash h;
    rh_hash_init(&h);
    unsigned char bytes[65536];
    int pending = 0;
    if (fstat(fd, &before) < 0) {
        f_os_error(e, 0);
        goto done;
    }
    for (; ; ) {
        ssize_t n = read(fd, bytes, sizeof bytes);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) {
            f_os_error(e, 0);
            goto done;
        }
        if (!n)
            break;
        rh_hash_update(&h, bytes, (size_t)n);
        for (ssize_t i = 0; i < n; i++) {
            pending = 1;
            p.position++;
            p.line_bytes++;
            if (!p.oversized) {
                if (p.line.size == p.line.limit)
                    p.oversized = 1;
                else {
                    j_append(&p.line, bytes + i, 1);
                    if (p.line.failed) {
                        f_fail(e, "INTERNAL", "allocation failed");
                        goto done;
                    }
                }
            }
            if (bytes[i] == '\n') {
                if (!row(&p, e))
                    goto done;
                pending = 0;
            }
        }
    }
    if (pending && !row(&p, e))
        goto done;
    if (fstat(fd, &after) < 0) {
        f_os_error(e, 0);
        goto done;
    }
    if (!f_identity(&before, &after)) {
        f_fail(e, "FILE_CONFLICT", "file changed while reading");
        goto done;
    }
    unsigned char hash[32];
    char hex[65];
    rh_hash_finish(&h, hash);
    rh_hex(hash, 32, hex);
    result = j_new(J_OBJECT);
    if (p.index < p.start)
        p.from = p.position;
    int coverage = j_get(q, "with_coverage") && j_get(q, "with_coverage")->type == J_BOOL && j_get(q, "with_coverage")->number;
    if (coverage && p.blocked && !p.rows && cap >= 4) {
        j_value *request = j_new(J_OBJECT);
        if (!request || !j_text(request, "path", j_string(j_get(q, "path")) ? j_string(j_get(q, "path")) : path, strlen(j_string(j_get(q, "path")) ? j_string(j_get(q, "path")) : path)) || !j_integer(request, "offset_bytes", p.from) || !j_integer(request, "max_bytes", cap < 4 ? 4 : cap) || !j_text(request, "if_hash", hex, 64)) {
            j_free(request);
            j_free(result);
            result = NULL;
            f_fail(e, "INTERNAL", "allocation failed");
            goto done;
        }
        j_free(result);
        result = byte_page(request, path, e);
        j_free(request);
        goto done;
    }
    if (!result || !j_text(result, "path", path, strlen(path)) || (coverage && !j_text(result, "requested_path", j_string(j_get(q, "path")) ? j_string(j_get(q, "path")) : path, strlen(j_string(j_get(q, "path")) ? j_string(j_get(q, "path")) : path))) || !j_text(result, "sha256", hex, 64) || !j_text(result, "content", p.page.data, p.page.size) || !j_integer(result, "start", start) || !j_integer(result, "lines", p.rows) || !j_integer(result, "total_lines", p.index) || !j_boolean(result, "truncated", p.blocked)) {
        j_free(result);
        result = NULL;
        f_fail(e, "INTERNAL", "allocation failed");
    }
    if (result && coverage) {
        j_value *v = j_new(J_OBJECT);
        uint64_t next = p.from + p.page.size;
        if (!v || !j_integer(v, "from", p.from) || !j_integer(v, "next", next) || !j_integer(v, "observed_bytes", p.position) || !j_boolean(v, "more", next < p.position) || !j_take(result, "coverage", &v)) {
            j_free(v);
            j_free(result);
            result = NULL;
            f_fail(e, "INTERNAL", "allocation failed");
        }
    }
done:
    free(p.page.data);
    free(p.line.data);
    close(fd);
    return result;
}
