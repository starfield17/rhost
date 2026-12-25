# Private helper protocol v1

Status: implemented and exercised by native protocol/Run acceptance. Public
requests use schema v10; these frames are a private Rust/C interface, not an
alternate public API.

## Encoding

Each invocation accepts exactly one request frame followed by EOF and returns
one response frame. Header: ASCII `RH01`, big-endian unsigned 32-bit kind,
big-endian unsigned 64-bit body length. Header size is 16 bytes. Maximum body
length is 8 MiB. Incomplete, oversized or trailing input is rejected before any
mutation. A frame kind uniquely determines its body; fields cannot be repeated.

Primitive types:

| Type | Layout |
| --- | --- |
| u8 | one unsigned byte |
| u32/u64 | big-endian unsigned integer, no alignment padding |
| bytes | u32 length then that many bytes |
| text | bytes, strict UTF-8; embedded NUL refused |
| boolean | u8, exactly zero or one |
| texts | u32 count then that many text fields |

Bounds are checked before allocation or arithmetic. A count cannot exceed the
remaining body length divided by the minimum element size. Texts contain at most
4096 entries. Keys and generations use the public schema's ASCII grammar.
Integer conversion overflow is a protocol error. No C structure is serialized
by memory layout. No input field is evaluated as shell syntax.

JSON Schema cannot enforce cross-field comparisons: the Rust/domain boundary
must check that key expiry equals expires_unix and that stream cursor ordering
and decoded content length agree. These require executable parser/domain tests
before production command wiring, not schema-only fixtures.

## Request bodies

Fields are listed in wire order. Kind zero is reserved and invalid.

| Kind | Name | Body |
| --- | --- | --- |
| 1 | probe | empty |
| 2 | start | generation:text, key:text, expires:u64, cwd:text, program:u8, program fields, inherit:boolean, env count:u32, repeated name:text/value:text pairs, stdin:bytes, wait_ms:u32, deadline_ms:u64 |
| 3 | poll | generation:text, run_id:text, wait_ms:u32, stdout_since:u64, stderr_since:u64, max_bytes:u32 |
| 4 | list | generation:text |
| 5 | signal | generation:text, run_id:text, signal:u8 |
| 6 | prune | generation:text |
| 7 | prepare namespace | empty; authorizes creating private namespace state |
| 8 | namespace metadata | empty; refuses an absent namespace without creating it |

Start program tag 1 means argv:texts; argv[0] is nonempty. Tag 2 means
interpreter:text, script:text, login:boolean. Other tags are invalid. Environment
names are unique valid identifiers, ordered by ASCII bytes; duplicates or
out-of-order names are refused. Empty stdin means closed input after zero bytes.
Zero deadline means no deadline. Missing public wait defaults to zero; poll page
defaults to 4096 bytes. Signal tags 1/2/3 mean INT/TERM/KILL, independent of
platform signal numbers. Receipt of a signal response proves delivery only.

## Response bodies

Response kind is request kind plus 2147483648. First body field is result:u8.
Zero means success followed by the operation payload below. One means refusal
followed by code:text, message:text, retryable:boolean. Other tags are invalid.
A transport failure cannot create a fresh Run observation. Callers retain prior
observations as stale; the helper never invents history from transport data.

| Request | Success payload |
| --- | --- |
| probe | source_digest:text, target_os:text, target_arch:text, capabilities:u32, boot_id:text, binary_sha256:text, run_frame:u32, file_request:u32, file_edit:u32, run_stream:u32, run_page:u32 |
| start/poll | observation |
| list | count:u32 followed by that many run records |
| signal | run_id:text, delivered:boolean (must be true) |
| prune | removed:texts |
| prepare namespace / namespace metadata | generation:text, remote_time_unix:u64, boot_id:text |

A run record is generation:text, run_id:text, state:u8, and an optional
completion. States 1/2/3/4/5 mean accepted/starting/running/exited/lost. Only
exited includes completion: kind:u8 (1 exit code, 2 terminating signal), value:u32.
Exit code is at most 255; signal is nonzero. Other states have no completion
bytes. A list contains at most 4096 records; excess records cause a bounded
refusal rather than an apparently complete partial list.

An observation is one run record then stdout:stream and stderr:stream. A stream
is from:u64, next:u64, observed_bytes:u64, content:bytes, open:boolean,
incomplete:boolean. Require next >= from, next - from == content length and
next <= observed_bytes. Content is raw bytes, base64-encoded only at the public
JSON boundary. A requested offset in a discarded range is refused explicitly,
never silently advanced; incomplete marks known discarded or unobserved output.

Probe capabilities are a bitset: bit 0 recoverable Runs, bit 1 validated group
signaling, bit 2 file CAS. Unknown bits must be ignored by the consumer and never
inferred from source compilation alone. A helper must not advertise a capability
whose readiness checks failed. The protocol version is the header magic; source
digest is 64 lowercase hex characters. Preparation matches both before reuse.
Probe never initializes a namespace. Namespace preparation is a separate
authorized operation; an executable handshake cannot manufacture a generation.

The executable accepts a private `--install-cache <absolute-directory> [expected-source [expected-binary-sha]]` bootstrap
entry point. It copies its own regular executable into an account-owned private
directory using a lock, no-follow opens and atomic publication. This entry point
does not initialize namespaces or launch work. The SSH bootstrap compiles only
embedded source in a private temporary directory and invokes this installer.

Run status records use RHST0001 plus state:u8, completion-kind:u8, value:u32,
stdout-open:u8, stderr-open:u8, incomplete:u8, stdout-observed:u64,
stderr-observed:u64, stdout-retained:u64, stderr-retained:u64. The fixed size is
49 bytes. A lifetime owner.lock is held by the monitor, never its exec child.
The request fingerprint hashes the canonical start body excluding wait_ms.

## Parser acceptance cases

Rust black-box fixtures exercise the operation and parser boundaries, including
request/success/refusal kind plus: partial header, wrong magic, excessive length,
truncated field, overlong count, integer overflow, unknown enum, invalid boolean,
invalid UTF-8, embedded NUL, duplicate environment name, trailing frame, trailing
body bytes, impossible completion and inconsistent stream cursors. Malformed
requests must demonstrate no filesystem or child-process side effects.

Control handling and non-reaping child-exit observation share one serialized
monitor event loop. Once control is disabled, queued controls are refused before
the leader is reaped. State-directory restoration is outside the deduplication
guarantee: restoring its generation file cannot detect that restoration itself.

## Native file requests

File operations retain their existing bounded, single-document private JSON
protocol through `rhost-helper --files-json`. Run control continues to use RH01.
The native file parser rejects duplicate keys, invalid UTF-8, invalid numeric
types, excess nesting, oversized input and trailing documents before effects.
Strings retain decoded byte lengths, including escaped NUL in file content;
paths reject NUL. Input is capped at 12 MiB, edits at 8 MiB decoded, and file
responses reserve six escaped JSON bytes per content byte plus 64 KiB. These
limits are independent of the 8 MiB Run frame limit. No Python fallback exists.
The file mutation journal records targeted bytes only; it owns no Git workflow.


An empty boot ID means unavailable, never a fabricated epoch. Structured
`if_boot_id` is a precondition checked after native request validation and before
requested effects; mismatch/unavailability have distinct refusals. It is not part
of an immutable Run/changeset fingerprint and cannot authorize changed payloads.
Cache preparation remains an isolated preparation effect. Probe capability bits
1/2/4 represent Run, owner-bound control and native files respectively.

## Terminal measurements and live autopsy

For source-matched helpers an exited Run record appends a u32 presence mask
after the completion value, before any containment fields. Each set bit adds
one u64, in order from bit zero through eight. Fields are wait4 user and system
microseconds, maximum RSS in KiB, memory.peak bytes, memory.events oom_kill
and high, then cpu.stat usage, user and system microseconds. A zero mask
denotes a historical record. RHST0001 and RHST0002 remain readable. RHST0002
adds population and refusal bytes to the base status. RHST0003 appends the
mask and measurements to the base fields, then a cgroup boolean and, when
true, the two containment bytes. The monitor publishes these atomically.

RH01 kind 20 accepts generation and Run ID as text. The response carries a
Run record, containment and population bytes, and a live boolean. For a live
leader the observer obtains membership twice via monitor control tag 5.
The monitor reports its current child and up to 128 cgroup.procs entries.
Otherwise the observer filters by the live child's PGID. No PID is persisted.

Live fields are leader PID, partial boolean, counted processes and counted
descriptors. Counts and identifiers are u32. Each process carries PID, PPID,
PGID, command name, state byte, wait channel and RSS (u64 KiB, all bits set
if missing). Each descriptor carries PID, FD, socket boolean, access mode byte,
inode u64, TCP local, remote and state text, and counted peer indices. Matching
is confined to complementary pipe ends and reversed TCP tuples within the Run.

## Scoped Run extensions

RH02 start can append a nonzero u8 bit mask after deadline. Bits 0, 1 and
2 select cgroup, ephemeral cwd and local egress. Egress adds the 32 raw
SHA-256 bytes of the authorized destination and a u32 listener port.
The launch fingerprint excludes wait and temporary port. Existing default
and cgroup-only bytes remain unchanged.

A dedicated RH02 session sends empty kind 23 before ordinary egress start.
Success returns a u32 loopback port. With isolated networking (start bit 4),
kind 23 carries a single byte 1 and returns reservation token 1 in the port
field. The command child creates the listener inside its network namespace
and passes the descriptor to the tunnel worker via SCM_RIGHTS. The worker
acknowledges installation before exec. Setup failure refuses the launch
with `UNSUPPORTED`. The mux revokes the lease when the waited start returns,
is canceled or loses its channel, even if the command continues.

The tunnel worker assigns high-bit stream IDs
to accepts, sends empty kind 16 replies and reuses kind 17 data and kind 18
half/full closes. Only an opted-in local channel handles these streams.
The start wait owns the channel. Dropping it ends forwarding without
altering the durable monitor's cancellation semantics.

For incremental matching, FOLLOW appends a one-byte stream mask (1 stdout,
2 stderr, 3 both). When selected data is ready, the helper sends a Run
snapshot (kind 27) before DATA and ends that page after the selected bytes.
The client validates the snapshot before scanning frames and can cancel
the observation once it finds a match. Ordinary FOLLOW omits the mask.

An exited ephemeral start or poll appends truncated and incomplete booleans,
then a u32 count and up to 256 rows of path text, operation u8 (1 add,
2 modify, 3 delete), previous and new payload sizes u64. Rust binds the
receipt to the observation and derives signed deltas and completion.

RH01 kinds 21 and 22 take generation and Run ID text for apply and discard.
Success echoes the Run ID. The owner lock serializes decisions with monitor
completion and pruning. The monitor scans the upper layer, compares the
merged view with the pre-exec snapshot and seals a private copy. Ordinary
file changesets replace individual files. Here deletions and replacements
publish together via Linux RENAME_EXCHANGE after whole-tree drift checks.
The snapshot limits and single-filesystem requirement are documented in
[ephemeral Runs](../../skills/rhost/references/RUNS.md#ephemeral-runs).

The helper records the two directory identities before exchange. If an
apply is interrupted before the final decision marker, retrying apply can
recognize the exchanged pair. A conflicting discard is refused.

### Lazy workspace lease

CLI, request and MCP starts opt into a fresh verified RH02 session. Its first
and only launch is kind 24 with ID 1. The ordinary start encoding gains an
exclusive mask value 8, a 32-byte root identity digest, then u64 file and
byte totals. The digest participates in key binding. Totals and observation
wait do not. A retry observes the existing Run without a second mount.

The helper finishes FUSE INIT and pins the mounted directory before submission.
Only this session accepts reverse kind 25 events on the launch ID. Each event
carries u8 operation, u32 client index and u64 offset. Operation 1 requests a
directory page starting at an entry index. Operation 2 requests a 64 KiB
aligned file block. Responses use kind 25 with a status byte (zero for success).
Directory pages carry a u32 count up to 128, then index, name text, u32 mode,
u64 size and u64 modification time per entry. Block responses contain raw bytes.
The provider never resolves a peer-supplied path. The remote block map refers
to immutable SHA-256 entries in a per-lease anonymous file.

The mount owner watches SSH input, the FUSE device and a socket to the monitor.
At leader completion the monitor waits for teardown and receipt publication.
Wait expiry or EOF ends the mount and records partial evidence. The monitor
retains ownership of the command and logs. An exited observation appends tag 2,
four u64 counts (total files and bytes, fetched files and bytes), then the same
bounded row encoding as ephemeral receipts. Only ephemeral receipts have an
apply/discard identity. No workspace path becomes a durable pull anchor.
