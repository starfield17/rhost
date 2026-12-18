#ifndef RHOST_LAZY_H
#define RHOST_LAZY_H
#include "state.h"
int lazy_mount(rh_start *q);
void lazy_monitor(void);
int lazy_enter(void);
int lazy_active(void);
int lazy_serve(rh_start *q, int directory);
void lazy_close(void);
#ifdef __linux__
#define BLOCK 65536u
#define MAX_NODES 131072u
typedef struct block_ref block_ref;
typedef struct node {
    char *name;
    uint32_t id, parent, source, mode;
    uint64_t original, size, lower, mtime;
    int listed, created, modified, deleted, fetched;
    block_ref * blocks;
} node;
extern uint64_t fetched_files, fetched_bytes;
int lazy_fetch(unsigned op, uint32_t source, uint64_t offset, rh_reader *reply);
int lazy_request(int fd, int init);
int lazy_receipt(int directory, const rh_start *q, int incomplete);
int lazy_store(void);
void lazy_free(void);
int lazy_io(node * file, uint64_t at, unsigned char *bytes, size_t count, int writing);
void lazy_resize(node * file, uint64_t size);
void lazy_release(node * file);
#endif
#endif
