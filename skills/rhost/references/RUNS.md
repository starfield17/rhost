# Recoverable execution

Use a Run for noninteractive work that must remain discoverable after the local
CLI or MCP server exits. Foreground exec keeps its own timeout/cleanup contract;
interactive terminal state belongs to [sessions](SESSIONS.md).

## Prepare and retain identity

Omit `--generation` and `--key` to let rhost prepare the namespace and assign
a key using the remote clock. Use `--tag` to reuse that key across retries of the
same launch, and `--ttl` to set its lifetime (default 1h). A changed launch with
an active tag returns `RUN_CONFLICT` before SSH. Keep the explicit identity
for recovery from other clients or after clearing local caller state.

```bash
rhost run start gpu --tag build-check --command "make check" --json
rhost run wait gpu "<run-id>" --timeout 10m --stream
```

`run wait` exits with the Run exit status. A local timeout or interrupt ends
observation while the Run continues. Use `--json` for the terminal snapshot or
`--stream` for raw output on stdout and stderr.



```bash
rhost helper prepare gpu --json
rhost helper status gpu --json
```

Preparation returns `data.generation`, `data.remote_time_unix`, optional
`data.context.boot_id`, and `data.helper` with source/target/protocol/limits and
actual executable SHA. Status is read-only and refuses an absent namespace.
Doctor's command-presence map is separate from native readiness.

Generate a random key before submission:
`<expiry-unix-seconds>-<64-lowercase-hex-random-characters>`. Derive expiry from
observed remote time, at most seven days ahead, and retain generation/key/payload
before submitting. Namespace replacement or restoring old state invalidates
deduplication history. Expired keys cannot launch again after pruning.

```bash
rhost run start gpu --generation '<generation>' --key '<expiring-key>' \
  --cwd '~/work/project' --argv-json '["/bin/sh","-c","printf finished"]' \
  --wait 10s --deadline 30m --json
rhost run poll gpu '<run-id>' --generation '<generation>' \
  --wait 30s --stdout-since 0 --stderr-since 0 --max-bytes 4096 --json
rhost run signal gpu '<run-id>' --generation '<generation>' --sig TERM --json
rhost run list gpu --generation '<generation>' --json
rhost run prune gpu --generation '<generation>' --json
```

`--wait` ends observation; it never stops a Run. Its default is zero, and an
accepted/starting result is valid before readiness. `--deadline` is enforced by
the remote monitor. Signals are explicit `INT`, `TERM` or `KILL`. Canceling the
local CLI or MCP observer leaves remote work alone.

### Run containment

The default `--containment pgid` uses the managed process group.
`--containment cgroup` (request parameter `"containment": "cgroup"`) requires
Linux and an operator-delegated cgroup v2 subtree. Set `RHOST_CGROUP_ROOT` to
the absolute path on the remote host, either in the helper environment or in
the local rhost invocation. The SSH account needs permission to create the Run
leaf, move its child into it, and write its `cgroup.kill`. A failed delegation
check returns `CONTAINMENT_UNAVAILABLE` before program execution.

`data.run.containment` identifies the effective mode.
`data.run.containment_populated` reports the last established cgroup population
as a boolean, or null when unavailable or using PGID. Leader exit can coexist
with a populated cgroup. `KILL` and deadline escalation target the whole Run
leaf. `INT` and `TERM` target the live leader's process group. The monitor stays
outside the leaf. Treat this as process-lifetime containment for cooperative
jobs under the SSH account.

Use absolute program paths and explicit `--env KEY=VALUE` where reproducibility
matters. Environment inheritance defaults to true; `--inherit-env` explicitly
inherits the SSH invocation environment. Shell programs use `--command`, an
absolute `--shell` (default `/bin/sh`), and optional `--login`. No profile is
implicitly loaded for argv execution. This is an explicit environment contract,
not a hermetic environment guarantee.

## Observation and retry

Inspect `data.run.status`: `accepted`, `starting`, `running`, `exited` or `lost`.
Only `exited` has `data.run.completion.exit_code` or `.signal`. `ok:true` means
the observation succeeded, including a nonzero child exit; inspect completion.

`data.stdout` and `data.stderr` each contain `from`, `next`, `observed_bytes`,
`content_base64`, displayed `content`, `open` and `incomplete`. Cursors count
source bytes. Repeat a retained offset to get the same bytes; advance with
`next`. Do not derive offsets from text length. Retention is 64 MiB per stream;
quota/write failure keeps draining/counting but reports gaps. Leader exit and
stream EOF are separate facts. Descendants are not a contained process tree.

An unknown submission is safely *deduplicated* only by the same still-valid
generation/key/payload. A changed payload returns `IDEMPOTENCY_CONFLICT`.
After expiry, poll the existing Run rather than trying to resubmit it. Never
turn `lost`, SSH failure, missing output or a vanished process into success or
permission to start a second side effect. Signal refuses without a live owner.
Prune explicitly removes only eligible expired completed records and ends their
retention window. There is no automatic restart, scheduler or background GC.

## Run matrix

`rhost run --at <tree> --hosts h1,h2 --command '<program>'` and the explicit
`rhost run matrix ...` launch one intent on several hosts. `--hosts` takes
1..=32 unique names; `--subdir <rel_path>` runs below the pushed tree root and
must be relative with no `..` or NUL. Shared launch flags match `run start`:
`--argv-json`, `--shell`, `--login`, `--env`, `--inherit-env`, `--deadline`,
`--containment`, `--tag`, `--ttl`, `--timeout`, `--max-bytes`,
`--detach`/`--no-wait` and `--json`.

Preflight is fail-closed and finishes before any host is submitted:

- local policy is checked against every target host, and the first refusal is
  `POLICY_DENIED` with `submission: "not_submitted"`;
- the tree is resolved from each host's remote metadata. An absent tree is
  `TREE_NOT_FOUND`; a named tree that resolves to different `tree_hash` values
  across hosts, or a pinned hash that disagrees with remote metadata, is
  `TREE_MISMATCH`. Both refuse before any Run starts.

Accepted work fans out as ordinary recoverable Runs, in parallel across at most
eight hosts, through the same caller-assisted launch and `run wait` machinery.
A local timeout or interrupt ends observation only and never signals a remote
Run. The default waits for every host; `--detach`/`--no-wait` returns each
host's `run_id` and `generation` immediately.

The result envelope is hostless: `host` is omitted, and `data.hosts` is a
per-host array in the requested host order. Each item carries `host`, `ok`,
`remote_path`, `tree_hash`, `generation`, `run_id`, `status`, `exit_code`,
`signal`, `stdout`, `stderr`, the truncation flags and `error`. `data.failed`
counts failed hosts. The process exits `0` when `data.failed` is `0` and `255`
otherwise.

## MCP submission

Call `rhost_run` with `action: "start"`. The caller ledger resolves an omitted
generation, key and expiry and prepares the namespace when necessary. Supply a
stable `idempotency_tag` for retries of the same intent.

```json
{"host":"gpu","action":"start","idempotency_tag":"project-test","cwd":"~/work/project","program":{"argv":["make","test"]}}
```

Use the returned `run_id` with `action: "wait"` or `action: "watch"`. Set
`stdout_since` and `stderr_since` to `"last"` for the locally retained offsets.
Inspect `data.run.completion` for the child status. Keep explicit generation,
key and immutable payload when the retry must move to a different client.

For several hosts, use `action: "matrix"` with `hosts` and `tree` instead of a
single `host`. Action `"start"` also accepts an optional `tree` to pin a pushed
tree.

```json
{"action":"matrix","hosts":["gpu","staging"],"tree":"project","program":{"argv":["make","test"]}}
```

Per-host results keep the requested host order. See
[Run matrix](#run-matrix).

## Rediscover retained work

`run.list` is a bounded page object with `items` and `next_cursor`, not an array.
Pass generation, optional limit (1–256) and the returned cursor to continue.
Inspect per-item evidence errors and use `run.poll` for full Run/output evidence.
For namespace usage and explicit prune preview, read
[FILES.md](FILES.md#state-discovery-and-retention).

## State, preview and focused log retrieval

`rhost run watch <host> <run-id> --generation <generation> --wait 30s --json`
returns status, completion and stream counters, without transferring log bodies.
Leader completion is independent of open streams and unread or unavailable logs.

Pass `--stdout-since`, `--stderr-since`, or `--max-bytes` to follow output.
An omitted cursor starts at zero and the default budget is 4096 bytes per stream.
Each stream returns base64 bytes with `from` and `next`. Reconnect and pass the
reported `next` values or `last` to resume. `unavailable_after` counts observed bytes
discarded beyond the retained prefix. The leader's `completion` can arrive
while either stream is still open.

`run read` requires `--output-stream stdout|stderr`. The default is a bounded retained
tail. `--since`, `--until`, `--max-bytes` and `--format text|base64` select an exact
source range. `run search` adds `--pattern`, `--max-matches` and `--context-lines`.
Continue with the returned `next` and fixed `until`. Text requires UTF-8; base64
preserves arbitrary source bytes. Omitted prefix and unavailable suffix counts
remain explicit. Existing `run poll` remains available with both byte streams.
