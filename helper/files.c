#include "files.h"
#include "mux.h"
#include "changes.h"
#include "inspect.h"
#include "registry.h"
#include <errno.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
static j_value *resolve(const j_value *q, const char *path, f_error *e) {
    char *actual = realpath(path, NULL);
    if (!actual) {
        if (errno != ENOENT)
            return f_os_error(e, 0);
        /* Resolve existing ancestors too: realpath need not accept a missing leaf. */
        char *copy = strdup(path), *parent = NULL;
        size_t offset = 0;
        if (!copy)
            return f_fail(e, "INTERNAL", "allocation failed");
        while (!parent) {
            char *slash = strrchr(copy, '/');
            if (!slash) {
                free(copy);
                return f_fail(e, "INVALID_TARGET", "cannot resolve the target");
            }
            offset = (size_t)(slash - copy);
            if (slash == copy)
                slash[1] = 0;
            else
                *slash = 0;
            parent = realpath(copy, NULL);
            if (!parent && errno != ENOENT) {
                free(copy);
                return f_os_error(e, 0);
            }
        }
        const char *suffix = path + offset;
        size_t n = strlen(parent) + strlen(suffix) + 1;
        actual = malloc(n);
        if (actual)
            snprintf(actual, n, "%s%s", !strcmp(parent, "/") ? "" : parent, suffix);
        free(parent);
        free(copy);
        if (!actual)
            return f_fail(e, "INTERNAL", "allocation failed");
    }
    j_value *deletion = j_get(q, "delete");
    if (deletion && deletion->type != J_BOOL) {
        free(actual);
        return f_fail(e, "CONFIG_INVALID", "delete must be a boolean");
    }
    if (!f_context(e)) {
        free(actual);
        return NULL;
    }
    if (deletion && deletion->number) {
        char *home = getenv("HOME"), *resolved_home = home ? realpath(home, NULL) : NULL;
        size_t slashes = 0;
        for (const char *s = actual; *s; s++)
            if (*s == '/')
                slashes++;
        int broad = !strcmp(actual, "/") || slashes < 2 || (resolved_home && !strcmp(actual, resolved_home));
        free(resolved_home);
        if (broad) {
            free(actual);
            return f_fail(e, "SYNC_REJECTED", "refusing to prune root, home or a top-level directory");
        }
    }
    j_value *result = j_new(J_OBJECT);
    if (!result || !j_text(result, "path", actual, strlen(actual))) {
        j_free(result);
        result = NULL;
        f_fail(e, "INTERNAL", "allocation failed");
    }
    free(actual);
    return result;
}

static j_value *operation(const j_value *q, f_error *e) {
    const char *op = j_string(j_get(q, "op"));
    if (!op)
        return f_fail(e, "CONFIG_INVALID", "request needs an operation");
    if (!strncmp(op, "state.", 6))
        return rg_json(q, e);
    if (!strcmp(op, "search") || !strcmp(op, "find"))
        return f_search(q, e);
    if (!strcmp(op, "read_many"))
        return f_read_many(q, e);
    if (!strncmp(op, "changeset.", 10))
        return f_changes(q, op, e);
    int reading = !strcmp(op, "read"), writing = !strcmp(op, "write"), patch = !strcmp(op, "patch"), resolving = !strcmp(op, "resolve");
    if (!reading && !writing && !patch && !resolving)
        return f_fail(e, "CONFIG_INVALID", "unknown operation");
    for (const j_value *v = q->first; v; v = v->next) {
        const char *allowed = resolving ? "op path delete" : reading ? "op path format start lines max_bytes offset_bytes if_hash with_coverage" : patch ? "op path edits if_hash max_bytes" : "op path content if_hash parents file_mode max_bytes";
        int known = 0;
        for (const char *a = allowed; *a; ) {
            const char *end = strchr(a, ' ');
            size_t n = end ? (size_t)(end - a) : strlen(a);
            if (n == v->key_size && !memcmp(a, v->key, n)) {
                known = 1;
                break;
            }
            a = end ? end + 1 : a + n;
        }
        if (!known)
            return f_fail(e, "CONFIG_INVALID", "unknown request field");
    }
    uint64_t cap;
    /* Image reads default their own byte budget; a text read still requires one. */
    if (!resolving && (j_get(q, "max_bytes") || !reading) && (!f_number(q, "max_bytes", 0, &cap) || !cap || cap > F_EDIT_LIMIT))
        return f_fail(e, "CONFIG_INVALID", "max_bytes must be between 1 and 8388608");
    char *path = f_path(q, e);
    if (!path)
        return NULL;
    j_value *result;
    if (resolving)
        result = resolve(q, path, e);
    else if (reading)
        result = f_read(q, path, e);
    else
        result = f_edit(q, path, patch, e);
    free(path);
    return result;
}

static int file_answer(const unsigned char *data, size_t size, int unreadable, j_buf *out) {
    f_error error = {NULL, NULL, "not_applied"};
    j_value *result = NULL, *q = NULL;
    if (unreadable)
        f_fail(&error, "CONFIG_INVALID", "request exceeds bounded input or cannot be read");
    else {
        q = j_parse(data, size);
        if (!q || q->type != J_OBJECT)
            f_fail(&error, "CONFIG_INVALID", "request must be one valid JSON object");
        else
            result = operation(q, &error);
    }
    if (!result) {
        result = j_new(J_OBJECT);
        const char *code = error.code ? error.code : "INTERNAL", *message = error.message ? error.message : "native file operation failed";
        if (!result || !j_text(result, "error", code, strlen(code)) || !j_text(result, "message", message, strlen(message)) || !j_text(result, "mutation", error.mutation, strlen(error.mutation))) {
            j_free(result);
            j_free(q);
            return 0;
        }
    }
    int ok = j_dump(result, out);
    j_free(result);
    j_free(q);
    return ok;
}

int rh_files_json(void) {
    j_buf input = {0};
    input.limit = J_INPUT_LIMIT;
    unsigned char bytes[65536];
    for (; ; ) {
        size_t n = fread(bytes, 1, sizeof bytes, stdin);
        j_append(&input, bytes, n);
        if (input.failed || n < sizeof bytes)
            break;
    }
    j_buf out = {0};
    out.limit = J_OUTPUT_LIMIT;
    int ok = file_answer(input.data, input.size, input.failed || ferror(stdin), &out);
    if (ok)
        ok = fwrite(out.data, 1, out.size, stdout) == out.size && fputc('\n', stdout) != EOF && fflush(stdout) == 0;
    free(input.data);
    free(out.data);
    return ok ? 0 : 255;
}
int rh_mux_files(rh_reader *request) {
    uint32_t cap = rh_read_int(request);
    if (request->failed || !cap || cap >= RH_LIMIT)
        return rh_refuse(RH_FILES, "PROTOCOL_ERROR", "invalid file reply budget");
    j_buf out = {0};
    out.limit = cap;
    int ok = file_answer(request->data + request->at, request->size - request->at, 0, &out);
    rh_buf body = {0};
    if (ok) {
        rh_byte(&body, 0);
        rh_raw(&body, out.data, out.size);
    }
    int result = ok ? rh_emit(RH_FILES, &body) : 255;
    free(out.data);
    free(body.data);
    return result;
}
