# Files and JSON contracts

## Remote paths

A remote path is one argv value. Quote it for the local shell without adding
quote characters to the value:

```bash
rhost fs put gpu ./local.txt '~/work/local.txt'
rhost fs read gpu '~/.config/example'
```

The remote helper expands a leading `~`. scp and rsync paths receive equivalent
protection through their own argument construction. Paired outer single or double
quotes that arrive as part of a remote path are rejected with `CONFIG_INVALID`
before any remote operation, including `--parents`. Internal quote characters
remain literal; paths are not reinterpreted as shell syntax.

`fs put` and `fs write` do not create parent directories by default. Add
`--parents` when directory creation is intended.

`fs read`/`write`/`patch` name one exact regular file and refuse a symbolic link
in any path component with `INVALID_TARGET`. `--parents` may create missing
directories, but never through a symlinked component. Destructive sync is the
deliberate exception: `fs sync --delete` resolves the destination with realpath
first because it must know what that destination actually names.

## File operations

Plain `put/get` use scp. Resume and checksum modes use rsync and verify the
remote digest. Directory `sync/mirror` never deletes without `--delete`.

`fs read` returns bounded UTF-8 text and the SHA-256 of the complete file.
`fs write` may create a new file without `--if-hash`; replacing an existing
file requires the hash last returned by `fs read`. `fs patch` always requires
a matching hash. Both `fs write` and `fs patch` read from stdin by default
(`--from -` and `--patch -`), allowing callers to stream content or use Heredocs
without creating local scratch files. A missing required hash returns
`HASH_REQUIRED`; a stale hash returns `FILE_CONFLICT`. Replacement locks the
already-held parent directory and performs a dirfd-relative temp write, hash
recheck, and rename (or link when creating); the final filesystem operation
remains atomic.

### Native file helper

`fs read`/`write`/`patch` and destructive sync resolution use the standalone C99
helper through a bounded one-shot JSON request. The client prepares a matching
content-addressed helper using an explicit local candidate or an existing remote
`cc`; it never installs remote packages. Missing or unusable Python does not
prevent editing. A read-only helper handshake is distinct from doctor command
presence and verifies source/protocol identity before file requests.

The helper uses directory-relative no-follow opens, advisory directory locks,
streaming SHA-256 and same-directory atomic replacement. Its parser preserves
explicit string lengths, including NUL in UTF-8 file content, while refusing NUL
in paths, duplicate JSON keys and malformed requests. A read scans the complete
file for identity while retaining only the requested whole-line page. Filesystem
identity checks reject concurrent changes observed during the operation.

Locks coordinate participating writers; they do not exclude arbitrary external
writers. The single-file rename is atomic, but validation before and after it
cannot make an external writer participate in CAS. Mutation evidence and
recoverable multi-file edits are subsequent v3 work, not guarantees of this
native migration.

## Batch maintenance boundary

`fs batch` is serial CLI orchestration over existing put/get operations, not a
new transfer guarantee. Its retained value is an ordered per-entry report in
one invocation. OpenSSH multiplexing already serves independent invocations;
batch does not add isolation, atomicity, rollback, or durable execution.

Repository evidence consists of manifest validation tests, live transfer tests,
and recovery guidance, not evidence of external usage. Retain the published
manifest and aggregate semantics for compatibility; prefer put/get for new
callers. Do not add concurrency, dependency graphs, rollback or a versioned
workflow language without demonstrated requirements that existing operations
cannot meet. Removal would require a major-version compatibility review. Treat
v5 as the first removal candidate; retain it if an external caller reports a
concrete need for the ordered per-entry report that separate put/get calls
cannot meet. The repository does not collect usage telemetry.

A completed run emits `ok:true`; inspect `data.failed` and each `data.items[]`
entry. Any entry failure sets process status 255; subsequent entries still run.
Invalid manifests fail before transfers begin. This differs deliberately from
single-transfer success and must not be silently normalized.

## JSON envelope

Every `--json` command emits one line:

```json
{"schema_version":10,"operation":"exec","ok":true,"host":"gpu","data":{"execution":{"status":"completed","exit_code":0},"cleanup":{"status":"not_attempted"},"output":{"kind":"streams","stdout":{"content":"","bytes":0,"truncated":false},"stderr":{"content":"","bytes":0,"truncated":false}},"duration_ms":1},"error":null}
```

The top-level envelope is fixed. Operation data uses these canonical paths:

| Operation | Identity | Output or collection |
| --- | --- | --- |
| exec | — | `data.execution`, `data.cleanup`, `data.output.stdout`, `data.output.stderr` |
| session create/list | `session_id` | `data.sessions[]` for list |
| session exec | `data.session_id`, `data.session_ref` | `data.execution`, `data.output.kind == "pty"`, `data.output.content` |
| session recover | `data.session_id`, `data.session_ref` | `data.session_preserved`, `data.foreground` when busy |
| tunnel open/list | `data.tunnel_id` / `data.tunnels[].tunnel_id` | `data.master_alive`, `data.destination_evidence` (per item for list) |
| session read | `data.session_id`, `data.session_ref` | `data.content`, `data.encoding == "utf-8"` |
| hosts | — | `data.hosts[]`, discovery metadata |
| audit | — | `data.entries[]` |

Session exec accepts completion only with an invocation-specific token, the
canonical ID resolved by the remote helper, and a valid exit status. Because the
command runs in a tmux PTY, `data.output.content` is merged terminal output and
cannot be split into stdout and stderr; `data.output.kind` is always `"pty"`.
Unknown execution omits an exit code rather than inventing zero; malformed helper results return
`SESSION_UNHEALTHY`. Exec refuses a foreground REPL with
`SESSION_BUSY`. Recover sends Ctrl-C under the same writer lock as exec/send and
requires a fresh shell prompt; a REPL that catches the interrupt remains running,
with `SESSION_BUSY`, `data.foreground` and `data.session_preserved:false`.
Use explicit REPL input to exit it; recover never types an exit command.
`session read` retains raw terminal content rather than removing apparent echoes.

Incremental reads also carry `from`, `next` and `more`. Agents branch on
`error.code`, never on `error.message`. The repository keeps only the active
[request](../../schemas/request-v10.schema.json) and
[result](../../schemas/result-v10.schema.json) schemas. Earlier generations
remain available in Git history and release tags. Use `rhost --help` for
current command availability. `session attach` always returns `USAGE_ERROR`.
