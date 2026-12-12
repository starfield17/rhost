# Engineering friction queue

This is the reverse channel for work **in flight**: the place an implementation
notes that a stated rule was wrong or ambiguous, that the design forced bad code,
or that the first correct-looking approach was blocked by something no document
mentioned. It is not a development diary. An entry leaves this file the moment
it is resolved.

Rules:

- Unresolved only, newest first. A resolved entry is deleted, not struck through.
- A durable semantic decision moves to `docs/CONTRACT.md` or
  `docs/MAINTENANCE.md`; a behavior that a test already fixes needs no prose.
  Everything else is already in git history — do not archive it here.
- Keep it to the four fields below. This file is read by an agent on every
  session, so length is a cost paid by every later task.
- A misfire of `scripts/check-integrity.sh` belongs here; the measurement is not
  weakened to silence it.

Format:

```text
## YYYY-MM-DD — <one-line constraint under pressure>

- Constraint: the rule or design decision that did not fit.
- What happened: the concrete thing that blocked or distorted the work.
- Current workaround: what the code does today instead.
- Proposed resolution: what would remove the friction, or what evidence would.
```

## Open

## 2026-12-12 — Changeset prune refused at the expiry boundary

- Constraint: the prune test waits for the expiry second with Rust SystemTime.
  The helper compares its durable clock high-water against C time(NULL).
- What happened: one Linux smoke run returned FILE_CONFLICT for an applied,
  inactive changeset with no pending cleanup. The same case passed in the full
  gate. A separate clock probe observed time(NULL) lag CLOCK_REALTIME by
  under a millisecond across four second boundaries. A second Linux occurrence
  in `make check` (6.13 s acceptance suite) had the same applied, inactive,
  cleanup-complete record after the four-second expiry wait. Query succeeded
  and the separate prune process refused. The next unchanged smoke suite passed.
- Current workaround: none. The assertion, selector and timing remain unchanged.
- Proposed resolution: trace both clocks during prune to confirm the boundary
  race before changing the shared Run and changeset clock source.

## 2026-10-28 — candidate installation failed once in parallel CLI acceptance

- Constraint: real candidate failures must be explained without weakening
  acceptance or treating a passing rerun as a diagnosis.
- What happened: one public Run CLI fixture's initial helper installation
  returned status 255 without diagnostics while another parallel case passed;
  the same case passed alone. The failed fixture directory was no longer present.
- Current workaround: none. Fixture names now include an atomic sequence rather
  than relying on clock uniqueness; production deadlines and assertions remain.
- Proposed resolution: retain installer-stage diagnostics and establish whether
  shared fixture names or a candidate handshake failure caused the observation.

## 2026-09-16 — session live test timed out once under a full serial run

- Constraint: a live test that fails once must be recorded without weakening it
  (docs/MAINTENANCE.md#regression-memory-and-flaky-tests), and live suites are
  required manual pre-release verification.
- What happened: on the v4.4.1 pre-release `make test-live-all`,
  `session::raw_send_exit_status_unknown_target_and_recovery_are_explicit` timed
  out on `sh -c 'exit 4'` with `REMOTE_COMMAND_TIMEOUT`, on real remote host
  over SSH. The three v4.4.1 commits touch no session or transport code. The
  same test passed in isolation, and a full re-run of `test-live-all` passed
  23/23.
- Current workaround: none; the test was left unchanged (no widened timeout, no
  retry), and the release proceeded on the clean re-run.
- Proposed resolution: run the isolated session case repeatedly on a real
  target, recording elapsed time and process evidence. Compare a cold pane with
  a warm pane; a per-command budget that assumes a warm pane is the leading
  suspect. Keep the entry until the observation is explained or fixed.


An entry appears here only when one of the three triggers above actually
happens. Once resolved, its durable decision goes to the contract or maintenance
policy, its lineage to git (or `tests/fixtures/history.json` if it was a real
defect), and the entry is deleted.


### Native file dependency acceptance

The v4 acceptance case required file editing to fail when remote Python was
unusable. That conflicts with the approved standalone C helper boundary. The
replacement acceptance requires the same edit to succeed with unusable Python,
keeps the existing CAS, permissions, path and bounded-read assertions, and runs
the direct conformance suite against an explicitly supplied native candidate.
No missing-candidate skip or Python production fallback is permitted.


### Uniform v3 acceptance

The v5 compatibility decision moved every public envelope to v3. At that
release, DTO and CLI tests required v3 and projected preserved payloads onto
the v2 validator. Historical validators and fixtures now live in Git history
and tags under the [wire policy](docs/MAINTENANCE.md#wire-compatibility).
File write/patch success reports applied mutation and
errors distinguish not_applied, applied, partial and unknown evidence.


### MCP cancelled-response oracle

The new queued-cancellation test incorrectly required a tools/call reply after
sending a cancellation notification. It reached the response deadline because
rmcp deliberately removes the cancelled request from its response pool and drops
that reply. This was an invalid delivery expectation, not evidence of a stuck
queue. The stdio acceptance instead verifies that cancelled queued mutations stay
unsubmitted when capacity returns; a direct admission-state test requires waiting
to end without obtaining a permit. EOF-during-active-observation acceptance stays
in place and requires prompt shutdown without signaling the Run.


### Concurrent MCP submission oracle

The per-operation occupancy measurement initially reused the harness's shared
line log. Concurrent SSH stand-ins can interleave their argv lines, so counting
records containing a poll marker undercounted real submissions and hit the
fixture deadline. MCP occupancy now uses one private marker file per submitted
poll process; it still requires all 16 active poll submissions before queuing a
mutation. The shared diagnostic log is not a concurrency synchronization oracle.

### Remote Run lifecycle acceptance

The first real-SSH helper suite incorrectly excluded the documented `accepted`
state from a zero-wait start and used total client round-trip time to measure
the remote pipe-drain grace. The suite now accepts the registered launch state,
holds work behind an explicit release file, and requires an exited leader plus
incomplete stream evidence while its descendant still holds the pipe. Network
latency is not the oracle for remote process/stream independence.
Fast disposable SSH can return multiple exited observations before the remote
drain grace ends. The suite observes `open:false` before requiring the final
incomplete-tail flag; a poll wait budget does not wait for stream closure after
leader exit. The descendant fixture also has a finite independent lifetime.

### Two-phase v5 publication

The old release shape assumed building optimized clients on the production tag.
That cannot bind manual live evidence to the exact published bytes. Candidate
dispatch now builds once; an annotated production tag promotes immutable
first-attempt artifacts and reruns all source/native/helper gates. The release
checker retains four native platforms and both source platforms, adds helper
dependencies, and distinguishes artifact target selection from cross compilation.
The only local reusable workflow is checked out at the caller's source commit;
external actions remain pinned to immutable commits.

### Run stream documentation and retired exec fields

The historical package check rejected every `data.stdout`/`data.stderr` mention
as a retired exec field. Schema-v3 Runs intentionally own those independent
stream objects. The dedicated native reference may document them; all other
skill files retain the old exec-field guard, and every other retired wire name
remains rejected everywhere. The new native reference is now required packaging.

### Linux process read-accounting oracle

Native CI showed that an unreaped helper zombie may deny `/proc/<pid>/io`
access. The bounded-scan oracle now runs it under a dedicated shell, waits for
the helper to be reaped, and stops that live parent before reading its cumulative
I/O counters. Linux adds reaped child accounting to the parent's signal record.
The same scan-byte limit, read-counter comparison and fixed wrapper allowance
remain enforced; no privileged access or skipped assertion is introduced.
Writer shutdown/join and the unreaped shell/helper process group are owned by
scope guards, including input/spawn errors, timeout and assertion failure.

### Progressive skill references and packaging evidence

The former package gate required connection-persistence detail in SKILL.md and
allowed native stream field documentation only in NATIVE.md. That conflicted
with the approved task-specific references. The same persistence value is now
checked in its CLI owner; native stream names remain confined to the Run/native
guides. Required references, version/help drift guidance, retired fields and the
complete error-code map remain checked, with portable link reachability added.
Broken-link and retired-field probes both failed before restoring the guides.

### Session observer cancellation and writer-lock lifetime

The new MCP live oracle assumed observer EOF immediately released the remote
writer, and therefore required SESSION_BUSY for the surviving pane. Real SSH
retained that writer and correctly returned its lock refusal, consistent with
the existing CLI process-death contract. The measurement now releases a private
fixture only after observer cancellation/EOF, independently of that observer,
and requires later pane progress plus unchanged canonical identity and no
interrupt marker. Product behavior and time budgets are unchanged.

The detach fixture completes naturally only after that independent release and
waits for a subsequent shell completion boundary before closing. Close/recover
correctly cannot bypass an active writer lock; cleanup must respect that owner.

### Search continuation acceptance in schema 4

The schema-3 whole-collection revision contract required rereading prior file
contents and invalidated pagination on unrelated content changes. The requested
large-repository contract instead binds immutable discovered paths and observes
content afresh per visited file. Schema 3 was frozen; FS-010 and FS-012 define
schema 4 with explicit expiry, corruption and incomplete-traversal evidence.
Acceptance changed separately before implementation.

### Per-file search truncation versus recoverable paging

- Observation: FS-010 deliberately advances past truncated per-file matches.
- Conflict: smaller context budgets require a recoverable pending-file position;
  a path-only cursor cannot recover those omitted matches.
- Cause: traversal coverage and within-file coverage shared one continuation.
- Resolution: schema 5 separates pending-file and path progress, hash-pins the
  pending file and retains fresh observations of later files (FS-012).
- Evidence: acceptance changes must land separately under GateChange before
  implementation; schema-4 evidence was unchanged.

### Watch completion is independent of stream EOF

- Observation: the new watch test initially required closed streams at leader
  completion, although descendants and monitor draining have independent lives.
- Conflict: that assertion contradicts the existing Run completion/EOF contract.
- Cause: the test conflated completion evidence with stream closure.
- Resolution: validate Boolean stream evidence without requiring EOF, retaining
  exact completion, byte counters and the no-body assertion.
- Evidence: acceptance-only correction under GateChange, independent of source.

### Release provenance after native CI builds

The candidate-ID and operator-attestation checks measured the retired
promotion workflow. Publication now takes native outputs from the tagged
workflow run and requires every verification job to pass. The replacement
checks cover checkout provenance, exact asset names, and checksum refusal on
missing, extra or substituted assets. The measurement change lands separately
with a `GateChange:` trailer.
