#ifndef RHOST_EPHEMERAL_DIFF_H
#define RHOST_EPHEMERAL_DIFF_H
#include "protocol.h"
#include <stddef.h>
#include <stdint.h>
#define DIFF_MAX_FILE_BYTES (2u * 1024u * 1024u)
#define DIFF_SAMPLE 8192u

enum {
    D_OP_ADDED = 1,
    D_OP_MODIFIED = 2,
    D_OP_DELETED = 3,
    D_KIND_REGULAR = 1,
    D_KIND_DIRECTORY = 2,
    D_KIND_SYMLINK = 3,
    D_KIND_NON_REGULAR = 4,
    D_FLAG_BINARY = 1,
    D_FLAG_WHITEOUT = 2
};

typedef struct {
    char *path;
    unsigned op;
    unsigned kind;
    unsigned flags;
    uint64_t before_bytes;
    uint64_t after_bytes;
    unsigned before_mode;
    unsigned after_mode;
    int lower_regular;
} rh_diff_entry;

typedef struct {
    uint64_t offset;
    uint32_t cap;
    uint64_t total;
    uint64_t remaining;
    rh_buf slice;
} rh_diff_window;

#ifdef __linux__
int rh_diff_entry_hunks(rh_diff_window *w, rh_diff_entry *e, int lower_root, int upper_root,
                        int *incomplete);
#endif
#endif
