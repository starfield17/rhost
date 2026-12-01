# MCP setup and structured requests

The local `rhost mcp` process serves stdio MCP and launches system OpenSSH for
remote operations. The MCP client owns this local process; remote files, Run
monitors and tmux own persistent work.

## Connect a client

Install the CLI first. Its process needs the intended OpenSSH configuration,
trusted host keys and authentication agent. A GUI launcher can have a different
PATH or `SSH_AUTH_SOCK` from your terminal; use an absolute executable path when
resolution differs. Establish OpenSSH trust/authentication beforehand: rhost
does not prompt for credentials or disable host-key checking.

The portable launch definition is:

```json
{"command":"rhost","args":["mcp"]}
```

For Codex, register and inspect the server:

```bash
codex mcp add rhost -- rhost mcp
codex mcp list
```

Equivalent Codex configuration:

```toml
[mcp_servers.rhost]
command = "rhost"
args = ["mcp"]
```

For Claude Code, local scope applies to the current project for the current user:

```bash
claude mcp add --transport stdio --scope local rhost -- rhost mcp
claude mcp get rhost
```

See official [Codex configuration](https://developers.openai.com/codex/mcp) and
[Claude Code configuration](https://code.claude.com/docs/en/mcp) for locations
and scopes. These registration commands write configuration when the user runs
them. Installing the skill/plugin does not register MCP automatically; preserve
unrelated client settings.

## Discover and call tools

Use the connected server's tool list. The default `core` profile exposes eight
tools under 20 KB of serialized tool inventory. Arguments are flat and each
tool selects an operation by action or by its input fields.

| Tool | Actions and purpose |
| --- | --- |
| `rhost_exec` | Foreground shell execution with command, optional cwd, env, timeout and boot guard. |
| `rhost_run` | `start`, `matrix`, `wait`, `watch`, `read`, `search`, `signal`, `list`. The local caller ledger resolves omitted Run identities and cursors where supported. |
| `rhost_read` | Bounded reads by path or paths. Supports text, image, and auto detection. |
| `rhost_edit` | `patch`, `write`, `changeset_apply`, `changeset_query`, `changeset_recover`. Read a file first for automatic CAS on writes and patches. |
| `rhost_find` | Find under a root. Supply a pattern for literal text search. |
| `rhost_term` | `create`, `list`, `exec`, `send`, `read`, `recover`, `close`. Read a screen snapshot or a raw byte range. |
| `rhost_brief` | `brief` (default), `hosts`, `doctor`, `connection_status`. The hosts action omits host. |
| `rhost_transfer` | `put` and `sync` use a local src and remote dst. `get` uses a remote src and local dst. `push` publishes a local directory as a pushed tree; `pull` fetches from a tree or Run. |
| `rhost_admin` | `version` (no host), `helper_prepare`, `metadata`, `state_list`, `state_usage`, `state_prune`, `run_prune`, `changeset_prune`. Requires an admin or full profile. |

Device Mode stays inside these eight tools: `rhost_transfer` adds `push` and
`pull`, and `rhost_run` adds `matrix` plus an optional `tree` on `start`. No
new top-level tools are added, so the core inventory stays under 20 KB.

For example, call `rhost_read` with:

```json
{"host":"gpu","path":"~/work/project/config.toml","max_bytes":4096}
```

Responses carry the schema-v8 result envelope in `structuredContent`.
Image bytes travel in native MCP image items. Their matching text and
structured envelope contain metadata, including the media type and hash.
Inspect completion and partial-result fields before retrying. A successful
foreground call or Run observation can report a nonzero child exit.

The brief card reports boot-keyed host facts, live activity and bounded remote
instructions. Use `refresh: true` to reprobe static facts. Doctor reports
shell capability and state-directory evidence. Use helper preparation only
when the workflow needs the native namespace initialized explicitly.

## One JSON request without MCP

`rhost request --from <file|->` reads one document, up to 16 MiB, and emits JSON:

```bash
rhost request --from - <<'EOF'
{"schema_version":8,"operation":"fs.read","host":"gpu","params":{"path":"~/work/project/config.toml","max_bytes":4096}}
EOF
```

Outer fields are schema_version, operation, params, plus host for remote
operations. Version/hosts forbid host. Both the document and params are objects;
unknown/duplicate fields and malformed inputs fail before external submission.
It is one operation, not a general batch/DAG language. MCP uses flat arguments. Structured requests retain the full operation inventory.

Foreground exec and native helper, Run and file operations accept optional `if_boot_id`. Changed
or unavailable Linux boot identity refuses capability effects; private helper
cache preparation may still occur. Other operations reject the guard before
probes. Omitting it makes no pinning claim.

## Cancellation and context

Ordinary calls have 16 active slots and 32 queue places (32 MiB queued arguments).
Control calls (`run.signal`, session recover/close) have two independent slots
and eight queue places (4 MiB). Local discovery has its own two/eight capacity.
`MCP_BUSY` means bounded admission refused before submission. Canceled queued work
never submits later. Control still obeys remote ownership locks and network limits.
Foreground exec cancellation can stop its command group.
Cancellation/EOF stop observers, not Runs or terminal panes; an already submitted
session timeout may still interrupt if its helper continues. The SDK may suppress
a canceled call's reply, so retain identity and inspect through a new call.
Session input has no Run deduplication guarantee.

Read only the workflow reference needed now. Skill disclosure and MCP tool
discovery are separate: clients control eager versus deferred tool definitions.
See [Claude Code tool search](https://code.claude.com/docs/en/mcp#scale-with-mcp-tool-search)
and Codex's tool filters. Connecting MCP does not imply zero context cost.

## Select a profile

Launch `rhost mcp --profile core` for the eight core tools, `--profile admin`
for only `rhost_admin`, or `--profile full` for all nine. The profile
filters both listing and invocation. Restart the MCP connection to change it.
Use `--with-output-schema` to attach compact result-envelope schemas.
The `--tools` flag and fragmented tool names were retired in v7.

Tool annotations describe conservative effects. File reads may prepare the
native helper cache. Local policy checks apply before SSH regardless of profile.
See [Safety](SAFETY.md#local-policy) for configuration and refusal evidence.

## Bounded context

Use `rhost_run` with `action: "watch"` for state and completion. Supply `stdout_since`,
`stderr_since`, or `max_bytes` to return a bounded base64 page. Resume with
each stream's `next`. RH02 reuses the verified helper channel across compatible
calls. See [Run containment](RUNS.md#run-containment) for the `run.start`
containment option. `run.read` defaults
to a 4096-byte retained-tail preview of the selected stream; request text or
base64 explicitly. `run.search` returns literal matches and bounded context.
Repeat search with `since=data.next` and the same `until` for a fixed interval.
A preview does not consume omitted bytes. Retention gaps are unavailable data,
not empty successful output. File and Run pages expose executable continuation
parameters; copy them rather than counting rendered characters.

File content budgets default to 8192 bytes; session read/exec defaults are 4096.
An explicit larger budget is available within the documented maximum. Keep the
Codex tool timeout greater than the requested observation wait, for example:

```toml
[mcp_servers.rhost]
command = "rhost"
args = ["mcp"]
tool_timeout_sec = 360
```

Codex registration and skill installation remain independent. Use a trusted
project `.codex/config.toml` for project-local registration, or user config for
shared registration; do not overwrite unrelated settings.
