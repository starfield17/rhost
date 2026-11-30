# rhost v7.0.0 Architecture and Contract Plan (Schema v7)

This document is the authoritative architectural specification for rhost `v7.0.0` (wire schema `v7`).
It defines breaking product changes aimed at making agent operation of SSH-reachable hosts seamless
without violating rhost's core boundaries.

## 1. Core Invariants (Preserved and Amended)

1. **No resident daemon**: OpenSSH owns auth, host keys, and reusable transport; remote tmux owns
   interactive sessions; per-Run remote monitors own detached execution; remote filesystems own
   files and journals.
2. **Client-as-Caller (V7 amendment to local state)**:
   - Remote state remains the sole authority for durable work.
   - The CLI/MCP client MAY maintain a private, non-authoritative local caller ledger under
     `RHOST_STATE_DIR/v7/caller/` (mode `0700`) to relieve agents from holding bookkeeping state
     (`generation`, idempotency `key`, `expires_unix`, observed file `sha256`, stream/session
     cursors, and `boot_id`-keyed host static facts) inside LLM context.
   - Deleting the local caller directory MUST NEVER break or lose remote Runs, sessions, or files;
     explicit caller parameters always work and always override local cache.
3. **No unguarded blind writes**: Omitting `if_hash` on `fs.write` (existing file) or `fs.patch`
   uses the locally observed `sha256` to submit a real remote CAS request. If no local observation
   exists for `(host, path)`, the client MUST refuse locally with `PRECONDITION_REQUIRED` before
   opening SSH.
4. **Repository discipline**:
   - Zero new Cargo runtime dependencies (keep the 6-crate allowlist in `scripts/check-structure.py`).
   - Every Rust/C/Python source file stays within the 500-line budget (`make structure`).
   - `src/domain/` stays pure (`no serde/io/fs/process/net/env/time`).
   - All new capability modules and adapter boundaries MUST be registered in
     `scripts/check-structure.py` (`ALLOWED`) and `scripts/structure_owners.py`.
   - Any breaking edit to existing contract/acceptance tests MUST land in a standalone
     measurement-only commit (no `src/` or `helper/` changes) with a `GateChange: <reason>` trailer
     so `make check-integrity` passes.
   - Strictly observe `AGENTS.md` §1 (portability): zero hardware model names, RFC1918 IPs, real
     usernames, or real home paths in any tracked file or commit message.

---

## 2. Release Scope (4 Milestones in 2 Delivery Batches)

- **Batch A (Milestone 1 + Milestone 2)**:
  - M1: Version `7.0.0` + Schema `v7` baseline + Local Caller Ledger (`src/caller/`)
  - M2: `rhost run wait` (`run.wait`) + `session.read` `mode=screen` + `fs.read` image support +
    `fs.find`/`fs.search` default excludes
- **Batch B (Milestone 3 + Milestone 4)**:
  - M3: `rhost brief` (`host.brief`) + Local Policy Guard (`src/policy/`, `policy.toml`)
  - M4: MCP v7 lean redesign (8 core tools + optional `admin`, default no `outputSchema`, native
    `ImageContent` for images, `rhost_exec` added, old 35 fragmented tool names retired) + skill
    and reference docs overhaul

Out of scope for `v7.0.0`: Device Mode (`push`/`pull`/multi-host fan-out), `rhost bind` harness
hooks, darwin release helper binaries.

---

## 3. Milestone 1 — Schema v7 Baseline & Client-as-Caller

### 3.1 Version & Schema Migration
- Bump `Cargo.toml`, `plugin.json`, and `.codex-plugin/plugin.json` to `7.0.0`.
- Create `schemas/request-v7.schema.json` and `schemas/result-v7.schema.json` with
  `schema_version: { "const": 7 }`.
- Freeze v6 baseline schemas under `schemas/compat/` (matching the existing v2/v3/v4/v5 compat
  pattern) and keep compat validation passing in `tests/contracts.rs`.
- Update `src/wire/mod.rs`, `src/request/mod.rs`, and capability DTOs to emit `schema_version: 7`.
- Add new error codes to `schemas/result-v7.schema.json` and `skills/rhost/references/RECOVERY.md`:
  - `PRECONDITION_REQUIRED` (non-retryable, `stage: "validation"`, `submission: "not_submitted"`):
    returned when `fs.write` (existing file) or `fs.patch` omits `if_hash` and the local caller
    ledger has no observed `sha256` for `(host, path)`.
  - `UNSUPPORTED_MEDIA` (non-retryable, `stage: "validation"` or `"execution"`):
    returned when `fs.read` with `format: "image"` encounters non-image bytes.
  - `POLICY_DENIED` (non-retryable, `stage: "policy"`, `submission: "not_submitted"`):
    returned when local `policy.toml` blocks an operation prior to SSH dispatch.
- Update `scripts/check-agent-package.py` to validate schema `v7`.

### 3.2 Local Caller Ledger (`src/caller/`)
- Location: `config::v7_caller_dir()` -> `config::state_dir().join("v7").join("caller")` (0700).
- Storage: one JSON file per `sha256(host)` key, written atomically via temp file + rename inside
  the private directory. Corrupt or unreadable cache files degrade gracefully to empty state
  (never fatal).
- Per-host bounded state:
  - `host_meta`: `{ generation: Option<String>, boot_id: Option<String>, remote_time_unix: Option<u64>, observed_local_unix: Option<u64> }`
  - `file_hashes`: bounded map (max 512 entries, LRU/oldest-eviction) keyed by path ->
    `{ sha256: String, boot_id: Option<String>, observed_unix: u64 }`
  - `run_intents`: bounded map (max 128 entries) keyed by `idempotency_tag` ->
    `{ generation: String, key: String, expires_unix: u64, payload_sha256: String, run_id: Option<String> }`
  - `run_cursors`: bounded map (max 128 entries) keyed by `run_id` ->
    `{ stdout_next: u64, stderr_next: u64 }`
  - `session_cursors`: bounded map (max 128 entries) keyed by canonical `session_id` -> `u64`
  - `brief_static`: optional cached static host card keyed by `boot_id` (used in M3)

### 3.3 Caller-Assisted Request Semantics
1. **Optional `generation` across Run operations** (`run.start`, `run.poll`, `run.watch`,
   `run.wait`, `run.read`, `run.search`, `run.list`, `run.signal`, `run.prune`):
   - Explicit `generation` is passed through verbatim and never silently rewritten.
   - When `generation` is omitted: look up cached `generation` in `caller`. If absent, call
     `helper.prepare` (for `run.start`) or `metadata` (for read/control ops; if namespace is
     missing on `run.list`, return empty or propagate `HELPER_UNREADY` cleanly; for `run.start`
     always auto-prepare). Persist observed `generation`, `boot_id`, and `remote_time_unix`.
   - If an auto-resolved (not caller-supplied) `generation` fails with a generation mismatch error,
     refresh once via `metadata`/`helper.prepare` and retry only read/idempotent resolution before
     submission.
2. **Simplified `run.start`**:
   - `generation`, `key`, `expires_unix`, `cwd`, and `environment` become optional.
   - Defaults when omitted:
     - `cwd`: `"~"`
     - `environment`: `{ "mode": "inherit", "vars": {} }` (or exact existing schema shape for
       inheriting remote environment)
     - `ttl_s`: optional u64 (default `3600`, range `60..=86400`)
   - When `key` is omitted:
     - Estimate remote clock (`remote_time_unix + elapsed_local_secs`, refreshing via read-only
       `metadata` if absent or stale > 60s), compute `expires_unix = remote_now + ttl_s`, and
       generate `<expires_unix>-<64hex>` using `crate::random`.
     - If optional `idempotency_tag` (non-empty string, <= 128 bytes) is supplied: compute
       `payload_sha256` over canonicalized launch intent (`cwd`, `program`, `environment`,
       `deadline_ms`, `containment`). If a non-expired ledger entry exists for `idempotency_tag`:
       - Same `payload_sha256` -> reuse the stored `key` and `generation` (seamless retry!).
       - Different `payload_sha256` -> refuse locally with `RUN_CONFLICT` (`not_submitted`).
     - Persist the intent before submission and update `run_id` upon observation.
   - CLI `rhost run start` mirrors this: `--generation` and `--key` become optional; add optional
     `--tag <idempotency_tag>` and `--ttl <duration>`.
3. **Auto-CAS `if_hash` for `fs.write` and `fs.patch`**:
   - On successful `fs.read`, `fs.read_many`, `fs.search`, `fs.write`, `fs.patch`, record every
     observed `(path, sha256)` (and `requested_path` if distinct) into `caller.file_hashes`.
   - On `fs.patch` or `fs.write` (when `create` is false/omitted):
     - If `if_hash` is provided, use it verbatim.
     - If `if_hash` is omitted, look up `caller.file_hashes` by `path`.
       - Found -> inject that `sha256` as `if_hash` into the remote helper request (full remote
         CAS protection remains intact).
       - Not found -> refuse locally before SSH with `PRECONDITION_REQUIRED`.
   - CLI `rhost fs write` and `rhost fs patch` mirror this: `--if-hash` becomes optional (same
     fail-closed `PRECONDITION_REQUIRED` rule when unread).
4. **Incremental cursor `"last"`**:
   - `run.watch`: `stdout_since` and `stderr_since` accept either a non-negative integer OR the
     string `"last"`. `"last"` resolves from `caller.run_cursors[run_id]` (default `0`). On
     successful `run.watch` (when output was requested), update `stdout_next` / `stderr_next`.
   - `session.read`: `since` accepts either a non-negative integer OR `"last"`. `"last"` resolves
     from `caller.session_cursors[session_id]` (default `0`). On successful `raw` read, update
     `session_cursors[session_id] = data.next`.
   - CLI flags `--stdout-since last`, `--stderr-since last`, and `session read --since last`
     support `"last"` directly.

---

## 4. Milestone 2 — `run.wait`, `session.read mode=screen`, Image Read, Default Excludes

### 4.1 `rhost run wait` (`run.wait`)
- CLI:
  `rhost run wait <host> <run_id> [--generation <gen>] [--timeout <dur>] [--stream] [--max-bytes <n>] [--if-boot-id <id>] [--json]`
- Structured request operation `run.wait`:
  - Parameters: `run_id` (required), `generation` (optional, auto-resolved via caller),
    `timeout_ms` (optional u64; CLI default: unbounded until terminal state or SIGINT/SIGTERM;
    MCP default: bounded up to 300000ms), `stdout_since` / `stderr_since` (optional u64 or `"last"`),
    `max_bytes` (optional u32, default 4096 when output requested).
- Behavior:
  - Loops over RH02 `mux::FOLLOW` (chunking wait windows within helper `FOLLOW` cap 300000ms) until
    the Run reaches a terminal state (`exited` or `lost`), or the local timeout/cancellation fires.
  - Local timeout or SIGINT/SIGTERM ends observation ONLY — it NEVER signals the remote Run
    (`RUN-002`).
  - Human CLI `--stream`: writes incremental `stdout` and `stderr` bytes directly to local stdout
    and stderr as pages arrive.
  - Process exit status (non-JSON and JSON exit mapping):
    - Remote Run exited with `exit_code`: local exit status equals `exit_code as u8`.
    - Remote Run terminated by signal (no `exit_code`): exit status `128 + signal_number` (when
      mappable for standard POSIX signals) else `255`.
    - Local timeout reached before terminal state: `error.code = "REMOTE_COMMAND_TIMEOUT"` (exit
      `124`), `data` retains last observed Run snapshot.
    - Local SIGINT/SIGTERM: `REMOTE_COMMAND_CANCELLED` (exit `130`/`143`).
    - Remote Run `lost`: `RUN_LOST` or `ok: true` with `data.run.status == "lost"` and CLI exit
      `255` (document exact envelope in schema-v7 and contract tests: keep `ok: true` with
      `data.run.status == "lost"` in JSON envelope so observation itself succeeded honestly, while
      human CLI exits `255`).

### 4.2 `session.read` Screen Mode (`mode: "raw" | "screen"`)
- CLI: `rhost session read <host> <session> [--mode raw|screen] [--since <n|last>] [--tail <n>] [--max-bytes <n>] [--json]`
- Structured request `session.read`: add optional `mode` (`"raw"` default, or `"screen"`).
- Validation: `mode == "screen"` MUST reject `since`, `tail`, or `until` with `CONFIG_INVALID`.
- Remote script (`src/session/remote/scripts/io.rs`):
  - Resolve session ID/tmux target the same way as `read`.
  - Capture dimensions `tmux display-message -p -t "$TARGET" '#{pane_height} #{pane_width}'` and
    rendered pane contents `tmux capture-pane -t "$TARGET" -p -J`.
  - Bound captured bytes to `max_bytes` (default `65536`, max `1048576`), emit `RHOST_TRUNCATED`,
    `RHOST_ROWS`, `RHOST_COLS`, and base64 payload.
- Result DTO (`session.read` in schema v7):
  - `mode: "raw"` preserves existing `from`, `next`, `size`, `more`, `content` plus `mode: "raw"`.
  - `mode: "screen"` returns `session_id`, `session_ref`, `mode: "screen"`, `content`, `rows`,
    `cols`, `truncated`.

### 4.3 `fs.read` Image Support
- Structured request `fs.read` & CLI `rhost fs read`:
  - Add optional `format`: `"text"` (default), `"auto"`, `"image"`.
  - CLI adds `--format text|auto|image`.
- Helper C99 (`helper/file_read.c`) & Rust (`src/files/`):
  - Image magic detection:
    - PNG: `89 50 4E 47 0D 0A 1A 0A` -> `"image/png"`
    - JPEG: `FF D8 FF` -> `"image/jpeg"`
    - GIF: `GIF87a` / `GIF89a` -> `"image/gif"`
    - WebP: `RIFF` at 0..4 and `WEBP` at 8..12 -> `"image/webp"`
  - When `format == "image"` or (`format == "auto"` and magic matches):
    - Enforce `start`/`lines`/`offset_bytes` are not mixed with image mode (`CONFIG_INVALID`).
    - Enforce size <= `max_bytes` (default `2_097_152` for image reads when unspecified, hard max
      `8_388_608` = `F_EDIT_LIMIT`); oversized image returns `FILE_TOO_LARGE`.
    - Verify `fstat` identity before/after read, compute whole-file `sha256`, encode complete bytes
      as base64.
    - Return `{ path, requested_path, sha256, kind: "image", media_type, encoding: "base64", data_base64, bytes }`.
  - When `format == "image"` and magic does not match: return `UNSUPPORTED_MEDIA`.
  - Text reads return existing text shape (optionally with `kind: "text"` or discriminated cleanly
    in schema v7).

### 4.4 `fs.find` and `fs.search` Default Excludes
- Default excluded directory names:
  `[".git", "node_modules", "target", "__pycache__", ".venv", "venv", ".mypy_cache", ".pytest_cache", "dist", "build"]`.
- Add optional `default_excludes: bool` (default `true`) to `fs.find` and `fs.search` requests,
  and `--no-default-excludes` to CLI.
- When `default_excludes == true`, merge default list with caller-provided `exclude_dirs` (deduped)
  before sending to helper.
- In `helper/inspect_walk.c`: update `excluded()` so an entry without `/` matches either the
  directory basename (`p->d_name`) at any depth OR relative prefix, while an entry containing `/`
  matches relative path prefix as before.

---

## 5. Milestone 3 — `rhost brief` & Local Policy Guard (`policy.toml`)

### 5.1 Host Brief (`src/brief/`, `rhost brief <host>`, `host.brief`)
- CLI: `rhost brief <host> [--refresh] [--max-instructions-bytes <n>] [--json]`
- Structured operation: `host.brief` (`refresh: bool` default `false`, `max_instructions_bytes: u32`
  default `8192`, max `32768`).
- Architecture:
  - Single lightweight probe (or cached static + live dynamic refresh) producing:
    - `static`: `{ os, kernel, arch, cpus, mem_total_bytes, boot_id, capabilities, helper_ready, generation, cached }`
      - Cached in `caller` keyed by `(host, boot_id)`. On subsequent calls without `--refresh`,
        verify/read current `boot_id` quickly (or via warm helper `metadata`); if `boot_id` matches,
        reuse static system/capabilities facts and set `cached: true`.
    - `active`: `{ runs: [...], sessions: [...], changesets: [...] }`
      - Always queried live (bounded summary: up to 32 active/recent runs, 32 sessions, 32 pending
        changesets). Degrade gracefully if tmux is absent (`sessions: []`, `tmux_available: false`)
        or helper namespace is uninitialized (`runs: []`, `changesets: []`, `helper_ready: false`).
    - `instructions`: read remote `~/.config/rhost/AGENTS.md` if it is a regular non-symlink file,
      bounded to `max_instructions_bytes` UTF-8 bytes -> `{ present, path, content, truncated }`.
- Human output renders a compact, scannable host card; `--json` emits the schema-v7 envelope.

### 5.2 Local Policy Guard (`src/policy/`)
- Config file resolution:
  1. `RHOST_POLICY` env var (if set and non-empty; missing file when explicitly set -> `CONFIG_INVALID`).
  2. Default path: `$XDG_CONFIG_HOME/rhost/policy.toml` or `~/.config/rhost/policy.toml` (if absent,
     no policy is active and everything is permitted).
- Zero-dependency minimal TOML subset parser in `src/policy/parse.rs`:
  - Supports `[defaults]` and `[hosts.<name>]` / `[hosts."<pattern>"]` sections, comments (`#`),
    booleans (`read_only = true|false`), and string arrays (`allow_paths`, `deny_paths`,
    `deny_commands`).
  - Rejects unknown keys or malformed syntax fail-closed with `CONFIG_INVALID`.
  - Host matching: exact match or glob `*` pattern against the target host string; matching host
    sections merge with `[defaults]` (`read_only` OR-ed, `deny_*` unioned, host `allow_paths`
    overrides or intersects defaults — specifically: if both defaults and host define `allow_paths`,
    host overrides defaults; `deny_paths` and `deny_commands` always union).
- Enforcement hook:
  - Invoked before SSH dispatch for CLI, `request`, and `mcp` operations.
  - `read_only = true` blocks all mutating operations (`exec`, `run.start`, `run.signal`,
    `run.prune`, `fs.write`, `fs.patch`, `fs.put`, `fs.sync`, `fs.batch` with put,
    `fs.changeset.apply/recover/prune`, `session.create/exec/send/recover/close`, `state.prune`).
  - `allow_paths` / `deny_paths`: lexical path normalization (`..` collapse, `~` preserved as
    prefix); `deny_paths` always wins over `allow_paths`. Checked on file targets and `cwd`.
  - `deny_commands`: substring or `*` glob match on `exec` / `run.start` / `session.exec` command
    string (or joined argv).
  - Violation returns `POLICY_DENIED` (`retryable: false`, `recovery.stage = "policy"`,
    `recovery.submission = "not_submitted"`).

---

## 6. Milestone 4 — MCP v7 Lean Redesign

### 6.1 Server Flags & Profiles
- CLI: `rhost mcp [--profile core|admin|full] [--with-output-schema]`
  - Default: `--profile core`, `output_schema = None` (omitting `outputSchema` saves ~86% of
    `tools/list` payload).
  - `--with-output-schema`: attaches compact output schema for strict validators.
  - `--profile core`: exposes the 8 core tools below.
  - `--profile admin`: exposes `rhost_admin` only.
  - `--profile full`: exposes the 8 core tools + `rhost_admin` (9 tools total).
  - Legacy `--tools ...` flag is retired in v7 (clean break; returns `USAGE_ERROR` with guidance to
    use `--profile`).

### 6.2 Tool Surface (`core` = 8 tools, `tools/list` <= 20 KB without outputSchema)
1. **`rhost_exec`**: Foreground shell execution (`host`, `command`, optional `cwd`, `timeout_ms`,
   `env`, `if_boot_id`). Returns schema-v7 `exec` envelope.
2. **`rhost_run`**: Recoverable detached Run (`host`, `action`: `"start"|"wait"|"watch"|"read"|"search"|"signal"|"list"`, plus action fields). Uses local caller ledger automatically (no manual `generation`/`key`/`expires_unix` required).
3. **`rhost_read`**: Read single `path` or multiple `paths` (`host`, `path` or `paths`, optional
   `start`, `lines`, `offset_bytes`, `max_bytes`, `format`: `"auto"|"text"|"image"`, `if_hash`).
   - When an image is returned (`kind == "image"`), return MCP `CallToolResult` containing BOTH a
     native `Content::image(data_base64, media_type)` item AND a concise JSON metadata text item
     (and `structured_content` with metadata, omitting duplicate base64 bloat if needed or keeping
     compact metadata so context stays lean!).
4. **`rhost_edit`**: CAS-guarded file mutations (`host`, `action`: `"patch"|"write"|"changeset_apply"|"changeset_query"|"changeset_recover"`). `if_hash` is optional and auto-resolved from local caller ledger (refuses with `PRECONDITION_REQUIRED` if unread).
5. **`rhost_find`**: Discover paths or search text (`host`, `root`, optional `glob`, `pattern`,
   `exclude_dirs`, `default_excludes`, `cursor`, `max_matches`, `max_bytes`). Routes to `fs.search`
   when `pattern` is present, else `fs.find`.
6. **`rhost_term`**: Persistent tmux sessions (`host`, `action`: `"create"|"list"|"exec"|"send"|"read"|"recover"|"close"`, supporting `mode: "raw"|"screen"` and `since: "last"` on `read`).
7. **`rhost_brief`**: Host card and diagnostics (`action`: `"brief"|"hosts"|"doctor"|"connection_status"`, default `"brief"`, optional `host`, `refresh`).
8. **`rhost_transfer`**: File transfers (`host`, `action`: `"put"|"get"|"sync"`, `src`, `dst`,
   optional `delete`, `dry_run`, `checksum`, `mkdir_parents`).
9. **`rhost_admin`** (only under `--profile admin|full`):
   `action`: `"version"|"helper_prepare"|"metadata"|"state_list"|"state_usage"|"state_prune"|"run_prune"|"changeset_prune"`.

### 6.3 Admission, Annotations, and Documentation
- Preserve `MCP-003` bounded admission buckets (ordinary / control / local discovery) mapped cleanly
  to the new tool + action dispatch (`run.signal`, `session.recover`, `session.close` remain in the
  control bucket so saturated observation cannot block cancellation/signals).
- Every tool has a concise, accurate description (zero generic placeholder descriptions) and
  honest `ToolAnnotations`.
- Update `skills/rhost/SKILL.md` and `skills/rhost/references/{CLI,MCP,RUNS,FILES,SESSIONS,RECOVERY,NATIVE,SAFETY}.md`
  to document v7 cleanly and pass `make check` (`check-agent-package`).

---

## 7. Verification Gates (Required for Every Batch)

1. `make check` (full local gate: helper build, native-helper-check, fmt, clippy, unit/acceptance
   tests, pure domain check, portability, structure, live-suite map, release contract, contract
   evidence, agent package, install test).
2. `make test-smoke`.
3. `make check-integrity BASE=origin/main` (verifies any weakened/changed existing test landed in
   its own measurement-only `GateChange:` commit).
4. Live verification against an explicit real remote Linux host over SSH via `RHOST_TEST_HOST`:
   - Existing suites: `make test-live-all` and `make test-live-helper` (with freshly built helper
     candidate for the target arch or source build on target).
   - New v7 live tests exercising: caller-assisted `run.start` + `run.wait` exit code passthrough,
     auto-CAS `fs.patch` + `PRECONDITION_REQUIRED` refusal, `session.read --mode screen`, `fs.read`
     on a real PNG image, `fs.find` default excludes, `rhost brief`, `policy.toml` denial, and
     `rhost mcp` v7 core tools over stdio.

---

## 8. Post-v7.0.0 TODO (Planned for v7.1+)

### Milestone 5 — Device Mode Sync & Matrix Execution (Deferred)
- [ ] **`rhost push <local_dir> <host> [--name <project>]`**: Sync a local directory to a remote
  content-addressed or named working directory obeying local `.gitignore` rules (never touching
  remote Git state); return a deterministic `tree_hash` and resolved remote path.
- [ ] **`rhost run --at <tree> --hosts h1,h2 --command '...'`**: Fan out a recoverable Run across
  multiple SSH targets pinned to the same pushed snapshot `tree_hash` and aggregate structured
  per-host outcomes.
- [ ] **`rhost pull`**: Pull output artifacts back from a pushed tree / Run working directory.

