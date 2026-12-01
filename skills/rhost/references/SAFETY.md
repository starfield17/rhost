# Safety, authority, and local audit

rhost has exactly the permissions of the configured OpenSSH identity. It is not
a sandbox, privilege broker, SSH replacement, or remote package manager.

## Credentials and command boundaries

Do not put secrets in command text, command files, `--env`, `session send`
arguments, or local audit metadata. Prefer a secret source already present on the
remote host or a trusted interactive input channel. Quoting ends at the local
shell boundary: inspect the complete local argv before destructive work.

Never weaken host-key verification or persist SSH keys/passwords. If a host key
changes, investigate before reconnecting. `RHOST_SSH_LOG_LEVEL=VERBOSE` changes
diagnostic verbosity only.

## Files

- Preview destructive sync or mirror with `--dry-run --delete`, then remove only
  `--dry-run` to apply the same operands and options. Sync deletes remotely;
  mirror deletes locally.
- Delete is refused for broad destinations such as a whole home or top-level
  directory. There is no override flag.
- `fs write` may create a missing regular file. Replacement and every patch use
  compare-and-swap with a freshly observed SHA-256.
- Missing parents are created only with `--parents`; writes do not traverse a
  symlink and replacement is same-directory and atomic.
- Foreground transfer interruption can leave partial effects. Inspect both ends
  before retrying.

Direct `ssh` and `scp` on a minimal host use OpenSSH's authentication and host-key
policy, but do not add rhost's hash-guarded compare-and-swap, atomic replacement,
symlink refusal, or destructive-sync destination checks. Inspect the exact path
and current content before a mutation, and verify the result afterward. If the
task requires those guarantees, report that the required rhost operation is
unavailable rather than recreating it with an unguarded shell command.

## Pushed trees and multi-host runs

- `push` never runs remote `git` and never transfers `.git/`. Pushed working
  directories stay free of rhost files: metadata is kept in sibling `.meta/`
  records outside the tree. Do not move or edit that metadata by hand.
- `push --delete` prunes extraneous files only inside a named tree root; it
  never removes anything outside the managed tree and has no override.
- `pull --delete` prunes the local destination and is refused for `/` and
  `$HOME`. Preview with `--dry-run --delete`, then remove only `--dry-run`.
- Local policy gates `push` and `pull` before transferring files, including read-only host
  rules. A matrix run checks policy on every target before dispatching to any
  host; the first refusal is `POLICY_DENIED` with `not_submitted`.
- Matrix preflight resolves the tree on every listed host before starting any
  Run. Missing or disagreeing tree metadata refuses the whole request
  (`TREE_NOT_FOUND`, `TREE_MISMATCH`) rather than running on a subset. Do not
  delete remote tree metadata to make a preflight pass.

## Sessions and tunnels

Session writers share a remote lock. Do not bypass `SESSION_BUSY` or
`SESSION_UNHEALTHY` by typing a second command into an owned pane. Recover sends
an interrupt; it never guesses an exit command for a REPL.

Tunnels bind loopback by default. `--allow-exposure` deliberately permits other
machines to reach a listener, so confirm the bind side and network exposure.
Closing a tunnel affects only its dedicated OpenSSH master and canonical ID.

## Privilege and dependencies

rhost never installs a missing remote dependency and never infers which package
supplies a tool: ask the host with `command -V <tool>` and the host's own package
manager (`dpkg -S`, `rpm -qf`, `brew --prefix`, ...), run through `exec`.

Do not rely on a `sudo` timestamp surviving across rhost calls. Each invocation is
its own submission in a new session under `bash -lc`, so a cache granted to an earlier call
does not survive when the remote sudo configuration uses `tty_tickets`. Remote `secure_path` in `/etc/sudoers` also resets
`PATH` to minimal system directories, stripping user `PATH` additions like Homebrew,
Conda, or Cargo; invoke privileged commands with full binary paths or configure
`sudo env PATH="$PATH"`. For multi-step privileged tasks, group commands into a
single script via `--command-file`, or use an `rhost session`. When `sudo` requires
a password non-interactively, pass it via stdin (`sudo -S`). When `sudo` needs an
interactive password, use OpenSSH's own PTY — `ssh -t <host> 'sudo ...'` —
and never pass the password through a session `send`, a command argument, an
environment flag, or a temporary plaintext file.

Establish the intended user or privilege context before changing packages or
login behavior, preserve an independent recovery connection, and verify through a
new SSH connection. Packages and login-shell changes can move which binary a name
resolves to, so re-verify resolution in the ordinary-user context and again in the
real `sudo`/service context before trusting a long-running step.

After any account-state change, run `doctor --fresh` to see what the new login
resolves to, then `connection reset` to retire the old authentication snapshot so
the next call re-authenticates rather than reusing stale state.

## State and audit

Remote v4 state resolves as
`${RHOST_REMOTE_STATE:-$HOME/.local/state/rhost/v4}`. It holds session records and
short-lived exec pid evidence; it is separate from v3 state. Local v4 state is
under `${RHOST_STATE_DIR:-<platform-state-root>}/v4`, including `audit.jsonl` and
tunnel records. Do not put either state root in a repository. The local caller
ledger is optional for pushed trees. Deleting it leaves
`push`, `run --at` and `pull` available because remote tree metadata is authoritative.

The audit trail is bounded and fail-open. It records operation metadata and a
bounded command summary, never environment maps, file contents, or send payloads.
That omission is not a secrecy guarantee because process arguments remain
observable. `RHOST_AUDIT=0` disables new audit writes.

## Native state and recoverable operations

Native helper state defaults to `~/.local/state/rhost/v5`; an explicit
`RHOST_REMOTE_STATE` selects its root. Legacy foreground/session state continues
under v4 by default. Do not restore or replace a native namespace and assume
its previous generation or deduplication history remains valid.

Run cancellation ends observation; stopping execution uses an explicit signal
or submitted remote deadline. Session cancellation does not itself send a pane
key, but its submitted timeout is not revoked. Unknown input/effects need
inspection before retry, including when switching CLI/MCP.

Changeset recovery touches only named files and checks their versions. It does
not provide workspace snapshots, Git management, globally atomic visibility or
automatic validation/rollback. Prune explicitly ends eligible retained recovery.

## Local policy

Set `RHOST_POLICY` to a policy file or place it at
`$XDG_CONFIG_HOME/rhost/policy.toml` (default `~/.config/rhost/policy.toml`).
An explicitly named missing file or malformed policy returns `CONFIG_INVALID`.
With no default file, operations are permitted.

```toml
[defaults]
deny_paths = ["~/work/private"]
deny_commands = ["example-destructive-command"]

[hosts."review-*"]
read_only = true
allow_paths = ["~/work/review"]
```

Exact and matching wildcard host rules merge with defaults. Read-only flags
are OR-ed. Denials are combined and win over an allow path. A host allow list
replaces the default allow list. Paths are compared lexically by component
before SSH. Command checks match literals or `*` patterns against command text
or joined Run argv. These local checks cannot enforce filesystem symlink or
shell semantics. Enforce security boundaries with remote account permissions.

For a refusal, inspect `POLICY_DENIED` and `error.recovery`. It reports stage
`policy` and submission `not_submitted`. The policy applies to CLI,
structured requests and all MCP profiles.
