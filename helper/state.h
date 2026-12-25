#ifndef RHOST_STATE_H
#define RHOST_STATE_H
#include "protocol.h"
#include "cgroup.h"
#include <sys/types.h>
typedef struct {
    int root, runs, registry;
    char generation[33];
} rh_state;
enum {
    RH_USER,
    RH_SYSTEM,
    RH_RSS,
    RH_PEAK,
    RH_OOM,
    RH_HIGH,
    RH_CPU,
    RH_CPU_USER,
    RH_CPU_SYSTEM,
    RH_OOM_EVENT,
    RH_CPU_THROTTLED,
    RH_CPU_THROTTLED_USEC,
    RH_METRICS
};
typedef struct {
    /* Microseconds, KiB (RSS), bytes (peak), and event counts. */
    uint64_t metrics[RH_METRICS];
    unsigned measured;
    unsigned state, completion, value, out_open, err_open, incomplete;
    uint64_t out_bytes, err_bytes, out_kept, err_kept;
    unsigned cgroup, population, containment_refused, network_refused;
} rh_status;
void rh_cgroup_metrics(const rh_cgroup *group, rh_status *status);
void rh_members(int fd, pid_t child, const rh_cgroup *group);
int rh_autopsy(uint32_t kind, rh_state *state, const char *key, int directory);
int rh_random(char *out, size_t bytes);
int rh_directory(const char *path, int create);
int rh_atomic(int directory, const char *name, const void *data, size_t size);
/* Caller holds exclusive record ownership; never traverse or follow a temp. */
int rh_clear_atomic(int directory);
int rh_file(int directory, const char *name, unsigned char **data, size_t *size, size_t limit);
int rh_state_open(rh_state *s, int create);
void rh_state_close(rh_state *s);
int rh_clock(rh_state *s, uint64_t *now);
int rh_clock_read(rh_state *s, uint64_t *now);
int rh_status_write(int directory, const rh_status *s);
int rh_status_read(int directory, rh_status *s);
int rh_key(const char *key, uint64_t *expiry);
int rh_generation(const char *s);
uint64_t rh_millis(void);
void rh_record(rh_buf *b, const rh_state *s, const char *key, const rh_status *status);
int rh_valid_run_directory(int directory);
int rh_current_status(int directory, rh_status *status);
int rh_control_open(int directory);
int rh_watch(uint32_t kind, rh_state *state, const char *key, int directory, uint32_t wait);
int rh_runs(uint32_t kind, rh_reader *request);
typedef struct {
    char *generation, *key, *cwd, **argv, **env;
    size_t argc, envc, input_size, wait_at, tail_ephemeral;
    unsigned inherit, login, cgroup, ephemeral, port, network_none;
    rh_cgroup_limits limits;
    int lazy, lease;
    uint64_t files, bytes;
    unsigned char *input;
    uint64_t expiry, deadline;
    uint32_t wait;
} rh_start;
int rh_overlay_enter(void);
int rh_overlay(int directory, const char *cwd);
int rh_receipt(int directory, const char *cwd);
int rh_overlay_clear(int directory);
int rh_decide(uint32_t kind, int dir, const char *key);
#define RH_DIFF 26u
int rh_diff(uint32_t kind, rh_state *s, const char *key, int dir, const char *filter_path,
            uint64_t offset, uint32_t max_bytes);
int rh_parse_start(rh_reader *r, rh_start *q);
void rh_start_free(rh_start *q);
void rh_monitor(int directory, int lock, rh_start *q, rh_cgroup *group, int startup);
int rh_install(const char *directory, const char *executable, const char *expected_hash);
#endif
