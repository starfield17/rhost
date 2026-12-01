# Recovering from a failed rhost call

Read `ok`, `error.code`, `error.retryable`, and the operation's `data`. English
messages are diagnostics, not a branching interface. Missing evidence remains
unknown rather than being converted into success or safe retry permission.

Schema 8 supplies `error.recovery`: stage (validation/preparation/submission/
execution/observation/operation/policy/unknown),
submission (not_submitted/may_have_submitted/confirmed), and action. Confirmed
submission does not mean successful completion.
`retry_request` applies to known non-submission; `retry_observation` repeats a read;
`retry_same_request` requires the unchanged retained Run/changeset identity and
intent. `inspect_state` grants no replay permission. Private helper preparation
may have effects while the requested capability remains not_submitted.

The sections below are the RECOVERY table: every `error.code` the binary can
return, grouped by cause, with what it does and does not prove. Branch on the
code, then confirm state with the operation named here. `--help` and
`rhost version --json` describe the installed binary this table belongs to.
`make check` fails if this table and the active schema's `error.code` enum
disagree, so a new code cannot ship undocumented.

## Input and internal

- `USAGE_ERROR` means the request never left the local process: a missing,
  unknown or contradictory argument, an unusable `--command`, or an operation
  the schema refuses (`session attach` needs a terminal). Correct the invocation.
  The top-level `operation` names the usage scope (such as `usage` or
  `session.usage`), or the refused operation (`session.attach`). Nothing remote
  ran, so nothing needs inspecting — but do not retry the same argv unchanged.
- `CONFIG_INVALID` can mean local argv parsed but a value was invalid:
  a whitespace-only program, an invalid environment entry or file path, a
  malformed `--manifest`, a transfer operand that names the wrong side, or a
  local rhost directory that cannot be used safely. It can also report a remote
  refusal, such as a session name already in use; the code alone does not prove
  that nothing was submitted. It is not retryable. Inspect the operation's
  evidence and existing remote state, then correct the input. For a local
  directory error, point both roots at private writable storage, for example:

  ```bash
  scratch=$(mktemp -d)
  export RHOST_CACHE_DIR="$scratch/cache" RHOST_STATE_DIR="$scratch/state"
  ```
- `INTERNAL` means a local invariant failed — a nonce that could not be drawn, a
  capture or rendering step that should not fail, or a use-case result that
  reached the renderer in an impossible shape. It is not retryable and proves
  nothing about the remote side. Keep the `error.message`, check the remote state
  for the operation before resubmitting, and report it rather than editing the
  output by hand.

## Local refusals before dispatch

- `PRECONDITION_REQUIRED` means a mutating file request omitted `if_hash` and
  the local caller ledger has no observed SHA-256 for that host and path. It is
  not retryable, `error.recovery.stage` is `validation`, and nothing was
  submitted. Read the file first, or pass the explicit `--if-hash` from a fresh
  read, before repeating the mutation. The local ledger is not remote state;
  deleting it must never be used to bypass the check.
- `UNSUPPORTED_MEDIA` means `fs read --format image` found bytes that are not a
  recognized PNG, JPEG, GIF, or WebP image. It is not retryable; inspect the
  path and choose `--format text` or `--format auto` instead of forcing image
  mode. A magic match proves only the container type, not that the image is
  intact or safe to render.
- `POLICY_DENIED` means a local `policy.toml` rule refused the operation before
  SSH dispatch. `error.recovery.stage` is `policy`, `submission` is
  `not_submitted`, and it is not retryable. Inspect the policy and correct the
  request or the policy deliberately; do not work around it with a direct shell
  fallback.

## Execution and transport

- `SSH_UNREACHABLE` proves a connection-stage failure and may be retryable, but
  never proves an earlier side effect is safe to replay. If the diagnostic says
  the local execution environment denied outbound SSH, restore that permission
  before trying again; changing the remote host will not fix a local refusal.
- `SSH_AUTH_FAILED`, `HOST_KEY_FAILED`, and `HOST_UNKNOWN` require correcting
  local OpenSSH identity, trust, or target configuration. Never disable host-key
  checking.
- `SSH_CONTROL_FAILED` leaves shared-master state unknown. Inspect it again; do
  not delete sockets manually.
- `REMOTE_EXECUTION_UNKNOWN` means no invocation-bound completion was observed.
  It is not known success and is not retryable. Inspect the remote process tree
  and the operation's effects before resubmitting.
- `REMOTE_COMMAND_TIMEOUT` and `REMOTE_COMMAND_CANCELLED` may have remote effects.
  `data.cleanup.status == "confirmed_stopped"` proves only that the matched
  managed process group stopped; it does not undo effects or cover detached work.
  For `unconfirmed`, once SSH is available, use a read-only probe such as
  `rhost exec gpu --command 'ps -eo pid,ppid,pgid,sid,args'` and match the exact
  command and its children. Check PID, parent and process-group identity before
  sending a signal to the verified task. Avoid broad name-based kills, then
  inspect the task's actual side effects before resubmitting it. If the CLI was
  forcibly killed, it may have had no chance to attempt remote cleanup.
- `OUTPUT_WRITE_FAILED` means local delivery failed. Preserve any available
  execution evidence and inspect remote state before another mutation.

## Dependencies and sessions

- `REMOTE_DEPENDENCY_MISSING` names a feature dependency. Exec needs remote
  `/bin/sh`, Bash, `ps`, a base64 decoder, and either `setsid` or Perl with
  `POSIX::setsid`. Sessions need tmux and flock; sync/mirror and
  verified transfers need rsync; native file and Run operations need a compatible C99 helper in their private cache.
  Remote Python is not required. `doctor` checks command presence only; the
  helper checks readiness on the target before running. rhost never installs
  these dependencies.
- `SESSION_BUSY` means the requested exec was not submitted because another
  program owns the pane. Drive it with send/read or recover it explicitly.
- `SESSION_UNHEALTHY` means the helper, lock, pane, or completion evidence was not
  reliable. After `session send`, read the pane before repeating input. After
  `session close`, inspect `session list` before another close. Recover only
  when interruption of a still-running pane is intended.
- `SESSION_NOT_FOUND` never silently recreates state. Create a new session only
  when losing the previous state is acceptable.
- A `session create` that reached the host but did not return its full record
  reports `data.creation_status`: `not_created` (a definite refusal), `unknown`
  (a timeout, cancellation, disconnect or missing evidence), or `created`
  (creation was observed). Read `data.session_id` and check `session list`
  before retrying; a local argument mistake leaves `data` null.

For session exec, use `data.execution.status`, `data.session_preserved`, and
PTY content under `data.output`. For session read, text is `data.content`;
resume with `--since` set to `data.next` while `data.more` is true; use
`--max-bytes 4096` for small pages (allowed range 4..262144 raw bytes). A timeout
with `session_preserved:false` means the managed shell is not proven usable.

When a dependency is missing, keep using rhost operations whose dependencies
are present. A missing or unusable Python does not prevent native file operations.
If helper preparation fails, inspect its error and policy before retrying. If bash
is missing, `rhost exec` and
`rhost session` are not a shell fallback. The agent can instead use its local
command tool to run OpenSSH: prefer a one-shot `ssh` command for work that can
finish in one invocation, and use a direct SSH login in a local PTY when commands
need interactive input or stepwise inspection. Use local `scp` for a file copy
only if the host supports the required transfer service. These direct tools do
not produce rhost's JSON evidence or file-editing guarantees; see
[CLI.md](CLI.md) and [SAFETY.md](SAFETY.md).

A lost RH02 reply leaves any submitted mutation uncertain. Inspect the named
Run or changeset using the original identity and follow `error.recovery`.
Resume a FOLLOW observation using its last consumed offsets.

- `CONTAINMENT_UNAVAILABLE` means cgroup mode refused before program execution.
  Check the [Run containment settings](RUNS.md#run-containment).

## Files and tunnels

- `HASH_REQUIRED` asks for the SHA-256 from a fresh `fs read` before replacement.
- `FILE_CONFLICT` means the file changed; read and merge again.
- `FILE_NOT_FOUND`, `INVALID_TARGET`, `INVALID_TEXT`, `FILE_TOO_LARGE`, and
  `INVALID_PATCH` require inspecting or correcting the named input.
- An editing `INVALID_TARGET` can also mean a symlink in any path component.
  Supply the real file's path; rhost deliberately does not edit through aliases.
- `SYNC_REJECTED` is a safety refusal before transfer. On the remote side it is
  evaluated against the destination after symlink resolution. Correct the target;
  do not work around it with shell expansion.
- `TRANSFER_FAILED` is a local scp/rsync/tar failure after an attempted
  transfer, including device `push` and `pull`. Inspect the tool diagnostic and
  actual destination before retrying.
- `TUNNEL_FAILED` leaves forward state uncertain. A failed `tunnel open` may
  retain a record when its master could still be running; inspect `tunnel list`
  before opening another forward. Preserve the record until the named master
  can be checked or closed. `TUNNEL_NOT_FOUND` means no record exists for that
  canonical ID. OpenSSH tunnel liveness and destination evidence appear in
  `master_alive` and `destination_evidence`.

## Device trees and matrix runs

- `TREE_NOT_FOUND` means the referenced pushed tree has no remote metadata on the
  target host, so no Run was started there. It is not retryable, `stage` is
  `validation`, and `submission` is `not_submitted`. Push the tree to that host,
  or confirm the intended name or hash; do not create a placeholder directory to
  make resolution pass.
- `TREE_MISMATCH` means a named tree resolved to different `tree_hash` values
  across target hosts, or a pinned `tree_hash` disagreed with the remote
  metadata. It is not retryable, `stage` is `validation`, and `submission` is
  `not_submitted`; no Run was started. Re-push the intended content or pin the
  content-addressed hash. Do not edit or delete remote metadata to force a
  match.

A `push` reports `reused: true` when the remote content-addressed tree already
matches, so a repeated push is not a new transfer. A `push` or `pull` that
failed after it started leaves partial remote or local effects; inspect both
ends before retrying.

## Safe recovery sequence

When a shared connection looks stale, inspect `connection status`, probe with
`doctor --fresh`, then use `connection reset` if appropriate. Independently
inspect the earlier operation's result afterward. Never repeat the original
mutation merely to test connectivity.

For noninteractive work that must survive the agent runtime, use a recoverable
Run and retain its generation/key. Scheduling or automatic restart belongs to
an existing remote scheduler. A tmux session retains terminal state.

## Reserved codes

- `UNSUPPORTED_REMOTE_OS` is in the closed `error.code` enum but the current
  binary never emits it; a host whose OS rhost cannot drive fails through the
  dependency or command path instead. Treat it as a compatibility value: if it
  ever appears, stop and report the host rather than working around it.

## Privilege, packages and login shells

rhost does not infer which package supplies a tool, and it does not manage
privilege for you. After changing packages or the login shell, re-verify command
resolution in the context that will actually run: as the ordinary user, and again
under the real `sudo`/service context that a long-running step uses, since they
can see different `PATH`s.

Do not rely on a `sudo` timestamp surviving between rhost calls; each call is a
new submission and the credential cache may be gone. Interactive `sudo` belongs
in OpenSSH's own PTY (`ssh -t <host> 'sudo ...'`), never inside a session `send`,
an argument, an environment variable or a temporary plaintext file.

After an account's state changes, run `doctor --fresh` to verify what the new
login resolves to, then `connection reset` to retire the old authentication
snapshot so the next call re-authenticates cleanly.


## Native readiness and recoverable work

- `HELPER_INCOMPATIBLE` and `HELPER_PREPARATION_FAILED`: inspect identity and
  [preparation policy](NATIVE.md#preparation-policies). Preparation refusal does
  not launch a Run; do not silently bypass a deliberate cache/build policy.
- `HELPER_UNREADY` means the helper namespace or metadata needed to resolve an
  omitted generation was unavailable, so the requested Run observation did not
  happen. It does not prove that no Runs exist. Establish helper readiness
  (for example with `helper.prepare`) or pass the explicit generation, then
  inspect the actual Run state; do not prune or recreate work to clear it.
- `IDEMPOTENCY_CONFLICT`: the key already binds another immutable payload.
  Inspect that Run or changeset; changing the key is a new operation.
- `RUN_CONFLICT` means a local `idempotency_tag` was reused for a different
  launch intent before its stored intent expired. It is the caller-side
  counterpart of `IDEMPOTENCY_CONFLICT`: the client refused before SSH, so
  neither payload was submitted and any previously stored Run is unchanged.
  Use a new tag for the changed intent, or replay the exact original payload;
  do not edit the stored intent to make the tag fit.
- `NAMESPACE_MISMATCH`, `REQUEST_EXPIRED` and `STATE_UNAVAILABLE`: preserve the
  observed generation/key and inspect state. Replacement namespaces invalidate
  previous deduplication assumptions. After expiry, poll an existing Run.
- `RUN_NOT_FOUND` and `RUN_CONTROL_UNAVAILABLE`: inspect identity/state and the
  live owner. Never substitute a saved PID or start a replacement side effect.
- `OUTPUT_RANGE_UNAVAILABLE`: choose a retained byte cursor and account for the
  gap; it is not evidence the command failed or should run again.
- `PROTOCOL_ERROR`: keep available evidence and check binary/helper
  compatibility. Missing completion stays unknown.

Unknown Run submissions may be deduplicated only using the same still-valid
namespace generation/key/payload; see [RUNS.md](RUNS.md). Changeset retries only
observe, and recovery is explicit; see [FILES.md](FILES.md). File failures may
carry `error.mutation`: `not_applied`, `applied`, `partial` or `unknown`; an error
is not proof that bytes stayed unchanged.

MCP cancellation can suppress a reply. Inspect Runs through watch and sessions
through list/read. Cancellation does not itself send a pane interrupt, but a
previously submitted session timeout may still do so. Session send/create/exec
have no Run-style idempotency key; do not retry them through CLI just because
MCP lost the response.


`CONTEXT_CHANGED` means a supplied boot guard differs from the observed host.
`CONTEXT_UNAVAILABLE` means the native helper cannot establish that identity.
Inspect unguarded metadata and decide which task assumptions to rebuild before
submitting another mutation; rhost does not update the guard automatically.

## Bounded admission and collections

- `MCP_BUSY`: local queue capacity was refused before dispatch. Retry after
  capacity returns, subject to the typed recovery evidence.
- `STATE_CAPACITY_EXCEEDED`: new record reservation was refused. Inspect usage
  and explicit prune previews; do not delete project directories to repair rhost state.
- `QUERY_EXPIRED`: retained collection lifetime ended. Explicitly start a new
  query and account for newly discovered paths.
- `QUERY_NOT_FOUND`: the collection is no longer retained. Do not interpret a
  missing collection as an empty search result.
