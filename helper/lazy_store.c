#include "lazy.h"
#ifdef __linux__
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
/* The scratch file is anonymous. Immutable blocks share SHA-256 addresses,
 * including identical writes. A file's block map is the only mutable layer. */
#define BUCKETS 16384
#define MAX_BLOCKS 262144
typedef struct blob {
    unsigned char hash[32];
    off_t offset;
    struct blob * next;
} blob;
struct block_ref {
    uint64_t at;
    size_t valid;
    blob * content;
    block_ref * next;
};
static blob * cache[BUCKETS];
static FILE *scratch;
static unsigned blobs, refs;
uint64_t fetched_files, fetched_bytes;
int lazy_store(void) {scratch = tmpfile();
return scratch != NULL;
} void lazy_free(void) {
    if (scratch)
        fclose(scratch);
    for (unsigned i = 0; i < BUCKETS; i++) {
        while (cache[i]) {
            blob * b = cache[i];
            cache[i] = b->next;
            free(b);
        }
    }
}
static blob * intern(const unsigned char *bytes, size_t n) {
    unsigned char hash[32];
    rh_sha256(bytes, n, hash);
    unsigned bucket = rh_u32(hash) % BUCKETS;
    for (blob * b = cache[bucket]; b; b = b->next)
        if (!memcmp(b->hash, hash, 32))
            return b;
    if (blobs >= MAX_BLOCKS)
        return NULL;
    blob * b = malloc(sizeof *b);
    if (!b)
        return NULL;
    b->offset = (off_t)blobs * BLOCK;
    if (pwrite(fileno(scratch), bytes, n, b->offset) != (ssize_t)n) {
        free(b);
        return NULL;
    }
    blobs++;
    memcpy(b->hash, hash, 32);
    b->next = cache[bucket];
    cache[bucket] = b;
    return b;
}

void lazy_resize(node * file, uint64_t size) {
    if (file->lower > size)
        file->lower = size;
    file->size = size;
    file->modified = 1;
    for (block_ref * *p = &file->blocks; *p; ) {
        block_ref * ref = *p;
        if (ref->at >= size) {
            *p = ref->next;
            free(ref);
            refs--;
        } else {
            if (ref->valid > size - ref->at)
                ref->valid = (size_t)(size - ref->at);
            p = &ref->next;
        }
    }
}

void lazy_release(node * file) {
    lazy_resize(file, 0);
    free(file->name);
}

static int part(node * file, uint64_t at, size_t skip, unsigned char *data, size_t count, int writing) {
    block_ref * ref = file->blocks;
    while (ref && ref->at != at)
        ref = ref->next;
    unsigned char block[BLOCK] = {0};
    size_t valid = 0;
    if (ref) {
        valid = ref->valid;
        if (pread(fileno(scratch), block, valid, ref->content->offset) != (ssize_t)valid)
            return 0;
    } else if (at < file->lower) {
        valid = file->lower - at > BLOCK ? BLOCK : (size_t)(file->lower - at);
        if (!writing || skip || count < valid) {
            rh_reader reply;
            if (!lazy_fetch(2, file->source, at, &reply) || reply.size - 1 < valid)
                return 0;
            memcpy(block, reply.data + 1, valid);
            fetched_bytes += reply.size - 1;
            if (!file->fetched) {
                file->fetched = 1;
                fetched_files++;
            }
        }
    }
    if (writing) {
        memcpy(block + skip, data, count);
        if (valid < skip + count)
            valid = skip + count;
    } else
        memcpy(data, block + skip, count);
    if (!valid || (ref && !writing))
        return 1;
    blob * content = intern(block, valid);
    if (!content)
        return 0;
    if (!ref) {
        if (refs >= MAX_BLOCKS || !(ref = malloc(sizeof *ref)))
            return 0;
        refs++;
        ref->at = at;
        ref->next = file->blocks;
        file->blocks = ref;
    }
    ref->content = content;
    ref->valid = valid;
    return 1;
}

int lazy_io(node * file, uint64_t at, unsigned char *bytes, size_t count, int writing) {
    while (count) {
        size_t skip = at % BLOCK, n = BLOCK - skip;
        if (n > count)
            n = count;
        if (!part(file, at - skip, skip, bytes, n, writing))
            return 0;
        at += n;
        bytes += n;
        count -= n;
        if (writing) {
            if (at > file->size)
                file->size = at;
            file->modified = 1;
        }
    }
    return 1;
}
#endif
