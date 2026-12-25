# rhost contract ledger

This ledger is the authority for rhost product semantics. The production Rust
implementation uses wire schema v9. The Go v3.1.0 implementation and its
conformance harness were archived out to the read-only `rhost-go-old` repository
at the v4.4.1 split; they are no longer part of this tree and are not maintained.
Maintenance does not grant permission to reinterpret execution evidence,
retryability, resource ownership, or destructive operations.

## Authority and evidence

- [Architecture](ARCHITECTURE.md) explains the guarantees; this ledger identifies
  them. The active [request](../schemas/request-v9.schema.json) and
  [result](../schemas/result-v9.schema.json) schemas define the wire format.
  Only the latest generation lives in this tree. Use Git history or release
  tags for earlier generations.
- Native live suites are available for manual pre-release verification against
  SSH-reachable targets. Release CI verifies Linux helpers over disposable
  strict-host-key SSH (docs/MAINTENANCE.md).
- `make check` verifies the local implementation, schema, Rust foundation, the
  structure boundary and the map from every frozen live name in
  `tests/live/legacy-map.tsv` to native Rust evidence.
  A live result requires an explicit `RHOST_TEST_HOST`; the recorded full-suite
  result used an explicit target and selected binary.
- Links to Go unit tests are implementation evidence, not independent Rust
  conformance. A mechanism-specific test is not a requirement to copy that mechanism.
- Where Go and this ledger intentionally differ, the difference is listed below.
  An unlisted conflict must be recorded in [FRICTION.md](../FRICTION.md) before
  changing a contract or acceptance test, and the acceptance change then lands
  on its own with a `GateChange:` trailer (docs/MAINTENANCE.md).

The JSON paths below use schema v9. Foreground execution and session payloads
retain their published completion semantics. A dash means a CLI/environment guarantee whose
observable outcome is in the associated operation envelope, not a new JSON field.
Test symbols are stable pointers within the linked files.

## Product and execution

Source: [runtime](architecture/runtime.md), [product rules](ARCHITECTURE.md#product-rules).

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| EXEC-001 | Exactly one shell program crosses the remote boundary; do not rebuild it from argv fragments. Preserve stdin and independent human streams. | `data.output` | [exact program live test](../tests/live/exec.rs:exact_program_streams_cwd_and_remote_status_are_preserved) |
| EXEC-002 | No default deadline for foreground exec. Explicit timeouts bound the local invocation. | `error.code` | [deadline acceptance test](../tests/acceptance/exec.rs:an_explicit_deadline_bounds_the_local_invocation_and_is_not_retryable) |
| EXEC-003 | A remote nonzero exit is completed execution, not adapter failure; return that status locally. | `ok`, `data.execution.exit_code` | [remote nonzero test](../tests/domain.rs:remote_nonzero_is_completed_and_delivery_failure_preserves_evidence) |
| EXEC-004 | Completion requires evidence bound to this invocation and a valid exit code. | `data.execution` | [foreign completion test](../tests/domain.rs:foreign_completion_cannot_construct_verified_evidence); [VerifiedCompletion](../src/domain/identity.rs) |
| EXEC-005 | Missing completion evidence never becomes known success or an assumed connectivity failure. | `data.execution.status`, `error.code` | [no silent zero](../tests/acceptance/exec.rs:an_unanswered_run_is_never_a_success_and_never_a_silent_zero) |
| EXEC-006 | Timeout/cancellation with possible effects is non-retryable, including confirmed cleanup. | `error.retryable`, `data.cleanup.status` | [cleanup test](../tests/domain.rs:cleanup_is_not_permission_to_retry) |
| EXEC-007 | Cleanup confirms only the matched managed process group stopped, never that effects or detached work did not occur. | `data.cleanup.status` | [cleanup evidence test](../tests/domain.rs:cleanup_is_not_permission_to_retry) |
| EXEC-008 | Foreground completion and local interruption are independent: retain a known exit after timeout/cancellation or inherited-pipe failure. | `data.execution`, `error.code` | [completion and interruption test](../tests/domain.rs:completion_and_interruption_are_independent); [native live race](../tests/live/exec.rs:deadline_after_completion_keeps_the_foreground_exit_code) |
| EXEC-009 | Bound JSON capture independently of live forwarding; counts describe source bytes. UTF-8 replacement must not alter counts. | `data.output.*` | [invalid UTF-8 test](../tests/domain.rs:invalid_utf8_does_not_corrupt_source_byte_evidence) |
| EXEC-010 | Output delivery failure is non-retryable; never rerun the operation or restart a partial JSON document. | `error.code` when deliverable; process status and stderr otherwise | [failed sink test](../tests/domain.rs:failed_sink_is_not_retried) |

## Wire and CLI

Source: [files and JSON](architecture/files-and-json.md).

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| WIRE-001 | Binary and schema versions are independent. A schema version is a compatibility generation: every output from a same-generation producer must pass that generation's published compatibility validator, or the schema version increases. v4.1.0 is the documented pre-policy v2 exception. | `schema_version`, `operation` | [DTO compatibility test](../tests/contracts.rs:actual_dtos_match_independent_schema); [maintenance policy](MAINTENANCE.md#wire-compatibility) |
| WIRE-002 | JSON stdout contains one document and no progress/prose. `--json --stream` mirrors live streams to stderr. | Entire envelope | [stream smoke](../tests/acceptance/exec.rs:local_wrapper_smoke_preserves_real_completion_and_streams) |
| WIRE-003 | `ok` describes adapter completion. Consumers branch on stable `error.code`, not English diagnostics or numeric exit alone. | `ok`, `error.code`, `error.retryable` | [usage-error envelope](../tests/acceptance/main.rs:invalid_invocations_are_usage_errors_carried_in_the_envelope) |
| WIRE-004 | Remote status passes through; timeout is 124, SIGINT/SIGTERM cancellation 130/143, other adapter failure 255. These overlap possible remote statuses. | `data.execution.exit_code`, `error.code` | [domain outcome test](../tests/domain.rs:completion_and_interruption_are_independent) |
| WIRE-005 | Unknown exit has no integer. Missing/null data must not silently decode to zero/false. | `data.execution.status` | [unknown exit has no integer](../tests/acceptance/exec.rs:an_unanswered_run_is_never_a_success_and_never_a_silent_zero) |
| WIRE-006 | Empty command is `USAGE_ERROR`; whitespace-only command is `CONFIG_INVALID`. Invalid input fails before SSH. | `error.code` | [whitespace is CONFIG_INVALID](../tests/acceptance/main.rs:a_whitespace_command_is_configuration_not_usage_and_never_reaches_ssh) |
| WIRE-007 | Each `--help` page lists the flags its parser accepts, from the same flag specifications. Registered flags route correctly before the command; valued flag arguments are not mistaken for `--json`. JSON callers receive the corresponding usage operation and `USAGE_ERROR`, never prose on stdout. Nonzero durations smaller than one nanosecond or exceeding the supported range are refused. | `operation`, `error.code` | [help/parser black-box test](../tests/cli.rs); [routing and duration tests](../tests/cli.rs:boolean_flags_before_the_command_route_to_the_right_parser) |
| AUDIT-001 | Audit is local, bounded and fail-open; invalid or oversized physical lines (over 1 MiB) do not hide valid entries and limited views retain only the filtered tail. Never log environment maps, file contents or send payloads. | `data.entries[]` | [audit redaction test](../tests/acceptance/audit.rs:audit_never_records_environment_values); [invalid UTF-8 test](../tests/acceptance/audit.rs:invalid_utf8_does_not_hide_valid_audit_entries_or_change_the_filtered_tail); [oversized line test](../tests/acceptance/audit.rs:an_oversized_audit_line_does_not_hide_later_entries) |

## Persistent state and sessions

Source: [persistent work](architecture/persistent-work.md).

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| PERSIST-001 | Durable connections belong to OpenSSH; sessions to remote tmux/state; tunnels to dedicated masters and local records. No CLI-owned durable map or daemon. | `connection.status`, `session.list`, `tunnel.list` results | [process-boundary smoke](../tests/live/smoke.rs:smoke_core_workflows_cross_process_boundaries) |
| PERSIST-002 | v4 does not adopt or delete v3 state. Upgrade requires explicitly closing old sessions/tunnels before switching; v4 uses a separate namespace. An explicit `RHOST_REMOTE_STATE` is the complete remote v4 root used consistently by exec cleanup, doctor and sessions. | `config::v4_state_dir`, `RHOST_STATE_DIR/v4` (audit trail), `${RHOST_REMOTE_STATE:-$HOME/.local/state/rhost/v4}` | [local state isolation](../tests/persistence.rs:v4_tunnel_listing_ignores_and_preserves_legacy_state); [remote root override](../src/transport/protocol.rs:wrapper_and_cleanup_resolve_the_same_remote_state_override) |
| SESSION-001 | Freeze create/list/exec/send/read/attach/recover/close. Do not introduce scheduling, windows or layout management. | `operation` | [attach refusal](../tests/acceptance/session.rs:session_attach_is_refused_under_its_own_operation); [active schema](../schemas/result-v9.schema.json) |
| SESSION-002 | Preserve cwd, environment, shell process and discovery across CLI exits. | `data.sessions[]` | [state survives processes](../tests/live/session.rs:session_state_identity_and_byte_cursor_survive_cli_processes) |
| SESSION-003 | Exec writes only when the idle managed shell owns the pane. A foreground REPL returns `SESSION_BUSY` without receiving command input. | `data.execution.status`, `error.code` | [busy refuses exec](../tests/live/session.rs:busy_program_refuses_exec_and_recover_restores_the_shell) |
| SESSION-004 | All writers and close share the remote lock; paste plus Enter is one submission with invocation-local buffers. Lock contention is retryable `SESSION_UNHEALTHY`, with no submission. A send or close whose side effect is uncertain is not retryable without inspection. | `error.code`, `error.retryable` | [concurrent writer isolation](../tests/live/session.rs:killing_one_cli_keeps_the_remote_writer_and_session_alive); [helper evidence test](../src/session/remote/scripts.rs:send_and_close_only_report_success_after_their_effects_are_checked) |
| SESSION-005 | Send data is verbatim. Read cursors count raw bytes and advance by exactly the decoded page length, without omitting observation intervals. | `data.content`, `data.from`, `data.next`, `data.more` | [raw send/cursor](../tests/live/session.rs:raw_send_exit_status_unknown_target_and_recovery_are_explicit); [cursor parser test](../src/session/remote/protocol/tests.rs:a_read_needs_consistent_cursors_and_decodes_its_page); [snapshot/page regression](../src/session/remote/scripts/behavior_tests.rs:read_pages_preserve_raw_bytes_and_snapshot_cursors); [budget and UTF-8 pagination](../tests/acceptance/session.rs:session_read_budgets_page_from_tail_and_resume_at_the_returned_cursor) |
| SESSION-006 | Completion is invocation-bound. Missing, duplicate, malformed or contradictory evidence yields `SESSION_UNHEALTHY`, not empty success. | `data.execution`, `error.code` | [session token test](../src/session/remote/protocol/tests.rs:an_exec_result_needs_this_invocations_token_and_one_status); [VerifiedCompletion](../src/domain/identity.rs) |
| SESSION-007 | Canonical ID never becomes the caller's name. Unresolved identity is null; caller reference remains separate. | `data.session_id`, `data.session_ref` | [busy session identity test](../tests/domain.rs:busy_session_has_no_exit_and_no_stdout_alias) |
| SESSION-008 | PTY output is merged terminal content, never independent stdout/stderr. | `data.output.kind == pty`, `data.output.content` | [PTY DTO test](../tests/domain.rs:busy_session_has_no_exit_and_no_stdout_alias) |
| SESSION-009 | Recover sends interrupt under the writer lock and requires a fresh shell prompt. Never type an exit command into a REPL. Preserved means usable managed shell, not merely surviving tmux. | `data.session_preserved`, `data.foreground` | [recovery is explicit](../tests/live/session.rs:raw_send_exit_status_unknown_target_and_recovery_are_explicit) |
| SESSION-010 | A create that reached the host reserves its candidate identity before submitting and reports it with `creation_status` on failure: `not_created` (explicit refusal), `unknown` (timeout/cancellation/disconnect/missing evidence), or `created` (creation evidence without a full record). A local mistake or ungeneratable id reports `data: null`. A resolved `--cwd` is recorded as an absolute path and an old record falls back to its metadata literal. | `data.session_id`, `data.session_ref`, `data.creation_status`, `data.initial_cwd` | [create uncertainty test](../src/session/ops/create.rs:silence_is_unknown_and_keeps_the_transport_cause); [failure-shape schema cases](../examples/contract_cases.rs) |
| SESSION-011 | Exec and recover round fractional timeout requests up to the remote helper's whole-second budget. | `data.execution`, `error.code` | [fractional timeout test](../src/session/remote/scripts.rs:fractional_session_timeouts_do_not_end_before_the_requested_duration) |
| SESSION-012 | A `session exec` answer bounds the PTY segment it inlines and reports the segment's true source byte count, so a large command is a completed execution with `output.truncated` set, never a protocol failure or `SESSION_UNHEALTHY`. | `data.execution`, `data.output.truncated`, `data.output.bytes` | [bounded exec parser test](../src/session/remote/protocol/tests.rs:an_exec_result_reports_a_bounded_capture_as_truncated); [helper script bound](../src/session/remote/scripts.rs:exec_pastes_one_compound_command_with_the_token_in_its_marker) |
| TUNNEL-001 | A dedicated master answers its control check before an open reports success. A record is discoverable before its master can start; uncertain cleanup keeps it, and close removes a record only after the named master is confirmed stopped. | `data.tunnel_id`, `data.tunnels[]`, `error.retryable` | [tunnel persistence](../tests/live/tunnel.rs:socks_tunnel_persists_across_cli_processes_and_closes_cleanly); [uncertain cleanup test](../tests/acceptance/tunnel/open.rs:uncertain_master_cleanup_keeps_a_discoverable_record) |
| TUNNEL-002 | OpenSSH control checks report `master_alive`. Destination reachability requires independent destination evidence. OpenSSH tunnel results report `unknown` for that evidence; helper tunnels update it from observed remote connects (`unknown`, `reachable`, or `refused`). | `data.master_alive`, `data.destination_evidence`, `data.tunnels[]` | [master-only evidence](../tests/acceptance/tunnel/open.rs:tunnel_open_starts_one_dedicated_master_and_records_the_id_it_reports); [SSH connect failure](../tests/live/tunnel.rs:live_master_keeps_destination_unknown_when_a_connect_fails) |

## Files and environment

Source: [files](architecture/files-and-json.md), [runtime](architecture/runtime.md),
[engineering](architecture/engineering.md).

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| SSH-001 | System OpenSSH owns resolution, authentication and host keys. Never weaken checking or install remote packages. An explicit local connection-stage permission denial is a pre-submission `SSH_UNREACHABLE` with the OpenSSH diagnostic; missing evidence otherwise stays unknown. | `error.code`, `error.message`, `data.capabilities` | [transport classification test](../tests/acceptance/transport.rs:transport_diagnostics_are_classified_without_fabricating_completion); [doctor denial diagnostic](../tests/acceptance/transport.rs:a_local_ssh_permission_denial_is_visible_in_doctor_diagnostics); [OpenSSH options builder](../src/transport/openssh.rs) |
| SSH-002 | Shared-master state is observable; reset stops new channels without killing accepted channels. Fresh mode never initializes shared state. | `data.master_status`, `data.stopped` | [control-protocol only](../tests/acceptance/transport.rs:connection_status_and_reset_drive_the_control_protocol_only) |
| SSH-004 | `doctor` reports the binding each capability resolved to in this execution environment, under the same key set as `capabilities`, or null when absent. A failed probe reports both maps empty; doctor probes no sudo, group, full PATH, version or package ownership. | `data.capability_paths` | [capability-map unit test](../src/doctor/app.rs:capability_maps_name_the_same_keys_and_agree_on_what_was_found); [probe acceptance test](../tests/acceptance/transport.rs:a_completed_probe_reports_the_path_each_capability_resolved_to) |
| SSH-003 | Deep or space-containing cache paths must not break transport reuse. The hash/path algorithm is not frozen. | `data.control_path`, `data.master_status` | [deep cache fallback](../tests/live/transport.rs:deep_cache_path_falls_back_without_losing_reuse) |
| FS-001 | A remote path is one literal value; expand leading home shorthand remotely, reject paired outer quotes before any remote action. | `error.code`, `data.path` | [path identity test](../tests/domain.rs:identities_paths_and_hashes_are_validated) |
| FS-002 | Plain put/get use scp; get success requires a readable regular landing file. Resume/checksum use rsync and verify digest. Parent creation is explicit. | `data.backend`, `data.checksum_verified`, `error.code` | [scp invocation test](../tests/acceptance/files.rs:a_put_builds_one_scp_invocation_and_reports_the_landing_file); [missing landing file test](../tests/acceptance/files.rs:scp_success_without_a_landing_file_is_a_transfer_failure) |
| FS-003 | Text reads return bounded UTF-8 content with SHA-256 of the complete file. | `data.content`, `data.sha256`, `data.truncated` | [bounded file read and whole-file hash](../tests/acceptance/remote_fs.rs:read_pages_bounded_utf8_text_with_whole_file_identity); [CLI read and hash-guarded replacement](../tests/acceptance/edit.rs:reading_and_writing_a_remote_file_needs_the_hash_it_was_read_with) |
| FS-004 | `read`/`write`/`patch` name one exact regular file and refuse a symbolic link in any path component. Existing replacement and patch require a matching hash; patch accepts 1-based line-range edits (`start`, `end`, `text`) or unique exact-text replacements (`old`, `new`); replacement locks the already-held parent directory and uses a dirfd-relative temp plus rename or link, atomically and preserving permissions. | `error.code`, `data.sha256` | [FileWrite](../src/domain/files.rs); [helper symlink refusal](../tests/acceptance/remote_fs.rs:editing_refuses_a_symlinked_target_or_parent_without_following_it); [helper FIFO refusal](../tests/acceptance/remote_fs.rs:reading_a_pipe_is_refused_instead_of_blocking); [CLI symlink refusal](../tests/acceptance/edit.rs:the_editing_surface_refuses_symlinked_targets_without_reading_or_writing_through) |
| FS-005 | Sync/mirror never delete without explicit delete; a destructive remote destination is checked after realpath resolution to preserve dangerous-path refusal, and timeout process cleanup is preserved. Dry-run notes describe proposed directory creation, not an applied change. | `data.delete`, `data.changes`, `data.notes`, `error.code` | [sync plan wording](../tests/acceptance/files.rs:a_sync_reports_the_plan_the_tool_printed_and_only_deletes_when_asked); [sync delete is explicit](../tests/live/files.rs:sync_plan_apply_and_delete_are_explicit); [resolved root refusal](../tests/live/files.rs:transfer_failures_and_resolved_root_targets_are_refused) |
| FS-006 | Batch is ordered serial put/get, not a transaction. Continue after entry failures; completed report has ok=true, failed entries make process status 255. | `data.items[]`, `data.failed` | [batch report test](../tests/acceptance/edit.rs:a_batch_reports_every_entry_and_fails_the_process_only_for_failed_entries) |
| FS-007 | Native file operations do not depend on remote Python. Preparation failures refuse without submitting the file edit; doctor command presence is distinct from helper readiness. | `error.code`, `data.capabilities` | [unusable interpreter acceptance](../tests/acceptance/edit.rs:an_unusable_remote_python_does_not_prevent_a_native_edit) |
| FS-008 | A targeted changeset preflights every target before replacement. An identical key only observes; changed intent conflicts. It creates no project, branch or validation process. | `data.status`, `data.files[]`, `error.code` | [preflight and retry](../tests/acceptance/changeset.rs:all_targets_pass_preflight_and_same_key_only_observes); [aliases](../tests/acceptance/changeset.rs:duplicate_directory_aliases_are_refused_before_target_changes) |
| FS-009 | Explicit rollback preserves conflicting external revisions. Interrupted intent preserves unknown evidence; errors retain the journal. Mutation describes historical forward application, while status and per-file states describe recovery progress. Pruning persists expiry before removing evidence. | `data.mutation`, `data.files[].state`, `data.cleanup_pending`, `error.mutation` | [guarded rollback](../tests/acceptance/changeset.rs:explicit_rollback_restores_bytes_and_removes_only_guarded_new_files); [interrupted intent](../tests/acceptance/changeset.rs:interrupted_install_intent_never_claims_no_target_mutation); [expiry](../tests/acceptance/changeset.rs:pruning_persists_expiry_and_never_reauthorizes_a_key); [partial envelope](../tests/acceptance/request.rs:changeset_failure_keeps_its_record_in_the_public_envelope) |
| FS-010 | Structured search hashes the same observed bytes it matches. Continuation binds the query and immutable discovered-path collection, not contents or a workspace snapshot. Later pages read only new paths with fresh hashes; changed query identity refuses. Explicit directory exclusions apply before traversal charging. Symlinks are excluded. Truncated per-file matches use a hash-pinned pending-file continuation before advancing to the next path. | `data.collection`, `data.next_cursor`, `data.items[].sha256`, `data.items[].matches_truncated`, `data.incomplete` | [guarded search](../tests/acceptance/inspect.rs:search_returns_file_hashes_and_refuses_a_changed_continuation) |
| FS-011 | Read-many preserves named-file order, per-file refusals and an aggregate content budget. Unread paths are distinct from missing files. Each hash observes one file, not a workspace snapshot. | `data.items[]`, `data.unread` | [aggregate reads](../tests/acceptance/inspect.rs:read_many_has_an_aggregate_content_budget_and_per_file_refusals) |
| RELEASE-001 | Re-run the complete tagged-source gate on Linux and macOS, then execute the exact four shipping artifacts natively and verify their checksums before publication. Source and native client jobs use the Rust version declared by Cargo. The local installer selects the same assets and verifies SHA-256 before replacement; plugin versions mirror Cargo, the sole binary version authority. | `version` result | [release ordering test](../tests/cli.rs:release_waits_for_four_native_platforms_before_publication); [release workflow](../.github/workflows/release.yml); [release contract check](../scripts/check-release-contract.sh); [installer test](../scripts/test-install.sh) |

## Recoverable execution and native requests

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| RUN-001 | A caller-owned expiring key binds immutable launch intent and namespace generation. Concurrent identical retries observe one launch; changed intent conflicts. Wait is excluded from the fingerprint. This is bounded deduplication, not exactly-once business effects. | `data.run.run_id`, `data.run.generation`, `error.code` | [native retry](../tests/helper_runs.rs:runs_persist_and_retry_wait_does_not_resubmit); [real SSH concurrency](../tests/helper_ssh.rs:concurrent_retries_reconnect_without_duplicate_effects) |
| RUN-002 | Wait budgets and local cancellation end observation. A separate remote deadline or explicit signal controls work. Durable remote records survive CLI exit. | `data.run.status`, `data.run.completion`, `error.code` | [observer cancellation](../tests/run_cli.rs:cancelling_an_observer_preserves_the_remote_run); [real SSH control](../tests/helper_ssh.rs:observer_cancellation_preserves_work_and_signals_are_explicit) |
| RUN-003 | Accepted, starting, running, exited and lost describe evidence. Missing monitor/completion never authorizes another launch or a saved numeric PID signal. Completion is separate from stream EOF. | `data.run.status`, `data.run.completion`, `data.stdout.open` | [monitor loss](../tests/run_cli.rs:monitor_death_never_authorizes_a_duplicate_or_saved_pid_signal); [stream lifetime](../tests/helper_ssh.rs:deadlines_and_inherited_pipes_have_bounded_observation); [closed results](../tests/run_result_contract.rs:completion_does_not_imply_stream_eof_and_signal_is_not_an_exit_code) |
| RUN-004 | Independent source-byte cursors and base64 preserve exact output bytes. Per-stream retention is 64 MiB; discarded/error tails remain explicit and draining continues. | `data.stdout`, `data.stderr` | [quota](../tests/run_cli.rs:output_quota_preserves_source_counts_and_explicit_gaps); [storage failure](../tests/run_cli.rs:run_log_write_failures_keep_observed_counts_and_gaps) |
| RUN-005 | Expiry is enforced against durable remote clock high-water before registration and pruning. Pruned expired keys cannot register again; a mismatched namespace generation refuses. | `error.code`, `data.removed` | [expiry and namespace acceptance](../tests/run_cli.rs:expiry_survives_pruning_and_namespace_guards_refuse_replacement_state) |
| HELPER-001 | Preparation uses a separate private cache, validates source/target/protocol/limits and observes executable SHA. Supplied/release bytes must match their full selected SHA before use or promotion. CI builds and tests the exact shipping Linux artifacts. HTTPS release downloads require a matching SHA-256 sidecar. | `data.helper`, `error.code` | [exact installation](../tests/helper_runs.rs:installer_rejects_wrong_binary_digest_before_replacing_a_working_image); [cached image](../tests/acceptance/helper.rs:same_source_cached_image_must_match_the_supplied_bytes); [real SSH image](../tests/helper_ssh.rs:exact_image_readonly_metadata_and_reconnect); [release download and cache](../tests/acceptance/helper.rs:release_helper_checks_the_sidecar_and_reuses_only_matching_cached_bytes) |
| HELPER-002 | Metadata is read-only and reports effective remote time without rewriting it. Optional boot guards refuse changed/unavailable identity before capability effects. Missing SSH completion preserves uncertainty and known authentication/host-key failures retain their codes. | `data.context.boot_id`, `data.remote_time_unix`, `error.code` | [read-only clock](../tests/helper_runs.rs:metadata_observes_clock_high_water_without_rewriting_it); [boot guard](../tests/acceptance/remote_fs_native.rs:native_boot_guard_refuses_before_creating_requested_parents); [bootstrap failures](../tests/acceptance/helper.rs:bootstrap_preserves_known_ssh_failure_codes) |
| REQUEST-001 | One bounded closed JSON document selects one operation. Invalid/duplicate input fails before SSH; argv, environment and stdin have explicit boundaries. No general batch/workflow engine or project/Git ownership is implied. | `operation`, `error.code` | [closed requests](../tests/run_request_contract.rs:invalid_or_ambiguous_requests_are_refused_by_the_contract); [duplicate input](../tests/acceptance/request.rs:raw_request_duplicates_and_invalid_file_parameters_stop_before_ssh) |
| MCP-001 | Stdio tools use the same request/results and compact opt-in result schemas. Cancellation/EOF stop observers and prevent queued work submission; they never signal a Run. | Tool `structuredContent`, schema-v9 envelope | [schema equivalence](../tests/mcp_schema.rs:tool_schemas_preserve_contract_acceptance_and_stay_bounded); [queued cancellation](../tests/acceptance/mcp.rs:a_cancelled_queued_call_remains_unsubmitted_when_capacity_returns); [EOF](../tests/acceptance/mcp.rs:mcp_eof_stops_active_observers_and_never_submits_queued_work) |
| RELEASE-002 | A Cargo-version tag push publishes four native clients and two tested Linux helpers with SHA-256 sidecars from the same successful workflow run. Publication requires source, integrity, client and helper verification and refuses missing, extra or mismatched assets. Manual dispatch rehearses the build and verification. | Six binaries with their named SHA-256 sidecars | [complete inventory](../tests/release_assets.rs:all_six_native_assets_and_their_sidecars_pass_publication_verification); [inventory and checksum refusals](../tests/release_assets.rs:incomplete_or_substituted_release_assets_fail_closed) |

## Mechanisms deliberately not frozen

Internal `RHOST_*` line spelling, wrapper encoding, socket hashing, helper source
language and Go package layout may change. Semantic completion evidence,
canonical identity, lock ownership, incremental reads, cancellation, CAS and
OpenSSH security must not change with them. Existing live test stubs must not be
made to parse a Rust implementation's private marker protocol.

## Explicit v2 differences

- Version 2 removes old job variants and duplicate tunnel `id` fields. Version
  metadata no longer exposes the implementation-specific `go_version` field.
- Exec/session exec use `execution` and typed `output`; session exec no longer
  calls PTY content `stdout`. Exec cleanup has three explicit evidence states.
- Missing session identity is null, never a caller name or empty canonical ID.
- Go reports `INTERNAL` when SSH exits zero without any completion marker; v2
  reports `REMOTE_EXECUTION_UNKNOWN`. Both refuse success and blind retry.
- v2 retains known foreground completion on an output sink failure as well as
  timeout/cancellation. This describes foreground status, not successful delivery.
- Wire v2 and new state namespaces do not imply a compatibility reader or any
  currently implemented remote Rust functionality.
- The Go binary's Cobra-generated shell completion command is not part of the
  agent-facing v2 operation set and is intentionally not reimplemented.

The historical regression index is [history.json](../tests/fixtures/history.json).

| MCP-002 | Core discovery/diagnosis, tunnel, audit, transfer, and session tools use the same capability execution and schema-v9 results as CLI/request. Local discovery and local tunnel/audit ops have no target and refuse boot guards; remote operations enforce optional `if_boot_id` before effects (except `connection.wait`, which uses `after_boot`). Session cancellation stops observation, never implicitly sends a pane key; a submitted timeout remains in force if its helper continues. Unknown creation/input remains non-retryable with available evidence. | operation-specific tool schemas and existing capability DTOs | [local entries](../tests/acceptance/core_request.rs:local_discovery_has_no_target_and_matches_cli_and_mcp); [refusals](../tests/acceptance/core_request.rs:core_invalid_parameters_and_target_policies_refuse_before_ssh); [diagnostics](../tests/acceptance/core_request.rs:diagnostic_failure_keeps_the_same_report_and_control_evidence); [input projection](../tests/mcp_schema.rs:tool_input_projection_preserves_target_and_parameter_refusals); [parity and boot guard](../tests/acceptance/mcp_parity.rs:mcp_if_boot_id_enforced_across_term_transfer_brief_and_admin) |

## Bounded admission, discovery and recovery

See [MCP setup and profiles](../skills/rhost/references/MCP.md) and [Files reference](../skills/rhost/references/FILES.md) for current schema-v9 usage.

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| MCP-003 | Ordinary, control and local discovery have independent bounded counts and queued bytes. A full queue refuses before dispatch; cancellation cannot submit queued work later. | `error.code`, `error.recovery` | [control saturation](../tests/acceptance/mcp_admission.rs:control_can_signal_a_run_while_all_observation_slots_are_occupied); [queue bounds](../src/mcp/admission.rs) |
| MCP-004 | Startup profiles filter both listing and calling. Default core exposes nine tools within a 20 KB inventory and omits output schemas. Conservative annotations describe effects. Image payloads appear once as native MCP image content with text and structured metadata. | MCP tool schemas/annotations and `structuredContent` | [profiles](../tests/acceptance/mcp_admission.rs:tool_groups_filter_listing_and_invocation_and_annotate_effects); [schema equivalence](../tests/mcp_schema.rs:tool_schemas_preserve_contract_acceptance_and_stay_bounded) |
| HELPER-003 | Warm operations verify identity before dispatch over one SSH channel. Only a typed pre-dispatch miss permits preparation; ambiguous/malformed responses never replay. | `error.recovery`, helper identity | [warm channel count](../tests/acceptance/helper.rs:a_warm_native_file_operation_uses_one_ssh_invocation); [unknown executable](../tests/acceptance/helper.rs:an_unrecognized_cached_executable_does_not_trigger_automatic_resubmission) |
| HELPER-004 | A verified RH02 channel accepts complete bounded frames and correlates replies by request ID. MCP reuses channels by target and boot guard. EOF ends the channel and its observers while detached monitors keep their Runs. Missing mutation replies preserve uncertainty. RH01 remains supported. | `error.recovery`, helper evidence | [pipelining and disconnect](../tests/support/helper_v6.rs:rh02_pipelines_independent_replies_and_disconnect_preserves_detached_runs); [partial frame](../tests/support/helper_v6.rs:rh02_partial_mutation_is_never_dispatched) |
| FS-012 | Path discovery reads no contents. Exclusions precede budgets; durable cursors reject expiry, corrupt records/indexes and noncanonical paths, and never silently start again. | `data.collection`, `data.next_cursor`, `data.scanned_bytes` | [exclusions](../tests/acceptance/inspect_collections.rs:exclusions_precede_budgets_and_find_never_reads_file_contents); [continuations](../tests/acceptance/inspect_collections.rs:continuation_reads_new_contents_without_reopening_prior_files); [expiry](../tests/acceptance/inspect_collections.rs:cursor_boundaries_and_expired_collections_never_silently_restart); [corruption](../tests/acceptance/inspect_collections.rs:corrupted_path_records_and_indexes_are_refused_before_content_reads) |
| STATE-001 | Run, changeset and query discovery is paginated and reports per-record evidence errors. Existing over-capacity namespaces remain inspectable. | `data.items`, `data.next_cursor` | [large registry](../tests/acceptance/native_state.rs:run_discovery_pages_beyond_the_old_collection_ceiling) |
| STATE-002 | Reservations derive conservatively from owned state under the registry lock, including legacy records, pending writes and tombstones. Refuse new registration before launch or target mutation when incomplete or over capacity. Project/Git directories remain caller-owned. | `data.reserved_bytes`, `data.complete`, `error.code` | [capacity before effects](../tests/acceptance/native_state.rs:conservative_capacity_refusal_precedes_new_launch_registration); [active reservation](../tests/acceptance/native_state.rs:state_usage_and_prune_preview_preserve_running_work) |
| STATE-003 | Explicit IDs and default dry-run govern retention deletion. Never delete active/lost Runs or partial/unknown changesets. Durable identity-bearing tombstones and per-item receipts preserve partial cleanup and resumability. | `data.dry_run`, `data.items`, `data.failed` | [partial receipts](../tests/acceptance/native_state.rs:pending_records_and_partial_tombstones_have_explicit_prune_receipts) |
| WIRE-008 | Every error has typed recovery stage, submission evidence and action; unsupported evidence stays unknown. Immutable intent alone permits same-request recovery, never fresh identity replay. | `error.recovery` | [phase distinction](../tests/acceptance/recovery_evidence.rs:preparation_and_submitted_disconnects_have_different_recovery); [invalid input](../tests/acceptance/native_state.rs:invalid_optional_state_parameters_never_reach_ssh) |

## Context-bounded observation

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| FS-013 | File defaults are 8192 content bytes. Whole-file hash-pinned source-byte continuation recovers oversized UTF-8 lines; pending search matches resume within a file before path progress. | `data.coverage`, `data.pending`, `data.next_cursor` | [public MCP recovery](../tests/acceptance/context.rs:file_pages_recover_long_lines_and_pending_matches) |
| RUN-006 | Watch defaults to state and stream counters. Explicit output options request bounded raw bytes. Read selects one stream with bounded text or explicit base64; search uses literal matches and a fixed endpoint. A retained UTF-8 fragment has an executable binary continuation; unavailable bytes remain explicit. | `data.output.coverage`, `data.until`, `data.more` | [public log observations](../tests/acceptance/context.rs:run_observation_reads_and_searches_have_recoverable_source_ranges); [retained fragment](../tests/acceptance/context.rs:retained_utf8_fragment_has_an_executable_binary_continuation) |
| RUN-007 | FOLLOW registers for monitor wakeups before its first live snapshot, streams bounded retained bytes from independent offsets, and publishes leader completion independently of stream EOF. Use `next` to resume. `unavailable_after` counts observed bytes past retention. | `data.run.completion`, `data.stdout`, `data.stderr` | [native frames and resume](../tests/support/helper_v6.rs:follow_emits_leader_completion_and_resumes_at_each_raw_offset); [SSH resume](../tests/live/runs.rs:rh02_follow_resumes_binary_data_after_mcp_disconnect) |
| RUN-008 | PGID is the default. An explicit Linux cgroup v2 Run attaches the held child to a dedicated leaf before exec, and the monitor stays outside it. The leaf population is independent of exit. Explicit KILL and deadline escalation use the leaf kill interface. Unavailable containment refuses before exec. | `data.run.containment`, `data.run.containment_populated`, `error.code` | [pre-exec refusal](../tests/support/helper_v6.rs:cgroup_unavailable_refuses_before_exec); [delegated SSH case](../tests/live/runs.rs:cgroup_kills_a_detached_setsid_descendant_after_leader_exit) |
| SESSION-023 | Exec defaults to a 4096-byte tail and reports the exact completed command segment. Read continuation cannot include later command output. | `data.output_range`, `data.output.truncated` | [real SSH range recovery](../tests/live/session/mcp.rs:bounded_exec_tail_exposes_an_exact_recoverable_segment) |

## Caller assistance and v7 observations

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| WIRE-009 | Requests and results use schema 9. Keep only the active pair in `schemas/`. Every request operation has a result operation, and every result operation has a DTO case or fixture. | `schema_version`, `operation` | [schema inventory](../tests/contracts.rs:only_active_schemas_are_present) and [operation coverage](../tests/contracts.rs:active_fixtures_and_cases_cover_every_schema_operation) |
| CALLER-001 | Optional Run launch identity is resolved from remote metadata and a private caller ledger. An unexpired tag reuses the original key for the same launch payload and refuses a different one before SSH. Explicit identities take precedence. | `data.run.generation`, `data.run.run_id`, `error.code` | [tag replay and local refusal](../tests/acceptance/caller_v7.rs:run_tag_retries_across_processes_and_wait_passes_exit_code) |
| FS-014 | Existing-file writes and patches use an explicit or previously observed SHA-256 for remote CAS. Missing observations cause a validation-stage `PRECONDITION_REQUIRED` before SSH. A corrupt ledger is treated as empty. | `error.recovery`, `data.sha256`, `data.mutation` | [local refusal and corrupt cache](../tests/acceptance/caller_v7.rs:local_observation_enables_cas_and_corruption_refuses_before_ssh); [live CAS](../tests/live/files.rs:caller_cas_images_and_default_directory_exclusions) |
| RUN-009 | Wait observes RH02 FOLLOW until leader completion, loss, cancellation or a local timeout. A local interruption preserves the most recent available snapshot and leaves the Run active. Wait exits with the remote status, 128 plus the recognized signal number, 124 on timeout, 130/143 on local cancellation or 255 on loss. An observed lost Run uses a successful envelope. A `last` cursor resumes the previous delivered offset. | `data.run.status`, `data.run.completion`, `data.stdout.next`, `data.stderr.next`, `error.code` | [timeout then completion](../tests/acceptance/caller_v7.rs:wait_timeout_preserves_snapshot_and_run_can_finish); [SSH stream and resume](../tests/live/runs.rs:caller_start_and_stream_wait_across_processes) |
| SESSION-024 | Screen read returns a bounded rendered pane with dimensions and a truncation indicator. Raw read supports `last` by canonical session ID. Screen mode refuses raw range parameters before observation. | `data.mode`, `data.rows`, `data.cols`, `data.truncated`, `data.next` | [SSH screen and raw alias resume](../tests/live/session.rs:screen_and_raw_cursor_survive_cli_processes) |
| FS-015 | Image reads identify PNG, JPEG, GIF and WebP by magic; return whole bytes, media type and SHA-256 within the 2 MiB default and 8 MiB maximum; and refuse unsupported images or conflicting ranges. | `data.kind`, `data.media_type`, `data.data_base64`, `error.code` | [SSH image and media refusal](../tests/live/files.rs:caller_cas_images_and_default_directory_exclusions) |
| FS-016 | Find and search merge default directory exclusions with explicit exclusions. Bare names match directory basenames at any depth. A caller may disable default exclusions. | `data.items` | [SSH nested exclusion and opt-out](../tests/live/files.rs:caller_cas_images_and_default_directory_exclusions) |

## Host context and local policy

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| BRIEF-001 | A current boot identity keys local static facts. Refresh bypasses the cached facts. Runs, sessions, pending changesets and instructions are observed live. Missing helper state or tmux yields an empty corresponding list. Instructions come from the regular non-symlink remote file, within the requested UTF-8 byte bound. | `data.static`, `data.active`, `data.instructions` | [process boundary](../tests/live/batch_b.rs:brief_cache_and_policy_survive_process_boundaries) |
| POLICY-001 | Explicitly missing or malformed policy fails closed. Matching exact and wildcard host rules merge with defaults. Mutating operations, disallowed lexical paths and denied command text are refused before SSH in CLI, requests and MCP. A denied batch submits none of its entries. | `error.code`, `error.recovery.stage`, `error.recovery.submission` | [entry points](../tests/acceptance/policy_v7.rs:policy_denies_before_cli_request_and_mcp_spawn_ssh); [lexical and command rules](../tests/acceptance/policy_v7.rs:lexical_paths_and_command_rules_are_merged_before_dispatch); [batch preflight](../tests/acceptance/policy_v7.rs:a_batch_with_a_later_put_and_invalid_configs_refuse_before_any_transfer) |
| MCP-005 | The core inventory exposes foreground execution, host context and native MCP image reads over stdio. Image metadata carries the file revision while the encoded image lives in a single image item per result. | MCP `content` and `structuredContent` | [native MCP images and boot guard](../tests/live/batch_b.rs:core_stdio_lists_eight_tools_and_returns_native_remote_images) |

## Device Mode

| ID | Required semantics | JSON paths | Executable evidence |
| --- | --- | --- | --- |
| DEVICE-001 | Push hashes sorted regular-file paths, modes, lengths and content. Remote metadata and content-addressed reuse survive CLI exit and loss of local caller state. Managed working directories contain no rhost metadata or transferred Git state. Named deletion is scoped to the named tree and requires explicit opt-in. | `device.push`, `data.tree_hash`, `data.reused` | [live push](../tests/live/device.rs:push_honors_gitignore_reuses_content_and_deletes_named_files); [tar round-trip](../tests/acceptance/device.rs:tar_fallback_round_trips_long_paths_and_preserves_named_extras) |
| DEVICE-002 | Matrix validates the host set, policy, tree metadata and common hash before Run submission. Results follow input host order. Local observation timeout and cancellation leave recoverable Runs active. Per-host failure gives exit 255. | `run.matrix`, `data.hosts`, `data.failed`, `error.code` | [live matrix](../tests/live/device.rs:matrix_pins_a_tree_and_reports_per_host_results); [multi-host drift](../tests/acceptance/device.rs:named_matrix_hash_drift_on_a_later_host_refuses_before_launch) |
| DEVICE-003 | Pull resolves exactly one tree or Run anchor, confines the source to it, checks local policy, and guards destructive local destinations. | `device.pull`, `data.source_kind`, `data.remote_root` | [live pull](../tests/live/device_pull.rs:pull_from_tree_dry_run_and_run_anchor) |

## FreeBSD remote capabilities

The [platform matrix](../README.md#freebsd-remote-support) describes the
verified amd64 scope. SSH-005 and HELPER-002 use the same 16 random
bytes from `kern.boot_id`, formatted in byte order as lowercase UUID text.
The v9 observe and wait results admit `kern.boot_id` as a source.
Missing, malformed or all-zero evidence yields `unknown` on observation
and `CONTEXT_UNAVAILABLE` on guarded operations. Clock corrections can move
`kern.boottime`, so FreeBSD never uses it to confirm a transition.
See the [binary probe cases](../tests/acceptance/boot.rs:freebsd_uses_random_kernel_bytes_or_unknown).

Native file operations and PGID Runs retain their usual evidence requirements.
RUN-008 requests for cgroups and requests for ephemeral or lazy workspaces
return `UNSUPPORTED` before exec. RUN-010 permits terminal leader usage with
unavailable controller counters left null. Live autopsy returns
`UNSUPPORTED_REMOTE_OS`. Missing tmux prevents session creation and listing
with `REMOTE_DEPENDENCY_MISSING` and leaves the brief session list empty.

## macOS (Darwin) remote capabilities

The [platform matrix](../README.md#macos-darwin-remote-support) describes the
`darwin-aarch64` and `darwin-x86_64` source-build scope and distinguishes
CI/offline verification from pending real-SSH verification. SSH-005 and
HELPER-002 use `kern.bootsessionuuid`, validated as a 36-character UUID and
normalized to lowercase. Missing, malformed or all-zero evidence yields
`unknown` on observation and `CONTEXT_UNAVAILABLE` on guarded operations;
Darwin never falls back to wall-clock `kern.boottime`. See the
[Darwin probe cases](../tests/acceptance/boot.rs:darwin_uses_bootsessionuuid_or_unknown),
[Darwin doctor/brief/guard cases](../tests/acceptance/boot.rs:darwin_doctor_brief_and_boot_guard_use_darwin_probes),
and [Darwin source-profile unit tests](../src/helper/tests.rs:darwin_arm64_and_x86_64_use_native_source_profile).

Native file operations and PGID Runs retain their usual evidence requirements
(with `wait4` `ru_maxrss` converted from bytes to KiB on Darwin). RUN-008
requests for cgroups and requests for ephemeral or lazy workspaces return
`UNSUPPORTED` before exec. Live autopsy returns `UNSUPPORTED_REMOTE_OS` while
terminal autopsy returns `wait4` leader usage with controller counters null.
Missing `tmux` or `flock` on stock macOS returns `REMOTE_DEPENDENCY_MISSING`
for session operations.

## Cross-boot and process observations

| ID | Required behavior | JSON path | Executable evidence |
| --- | --- | --- | --- |
| SSH-005 | Observe and wait bypass multiplexing and require verified host keys. A failed connection, unknown identity or unchanged boot cannot satisfy wait. A fingerprint mismatch stops observation. Withdraw the old master only after a confirmed transition and readiness. | `data.boot_id`, `data.boot_id_source`, `data.host_key_fingerprint`, `data.master_cleanup` | [same boot after interruption](../tests/acceptance/boot.rs:a_drop_and_same_boot_never_retire_the_master) and [pin and cleanup](../tests/acceptance/boot.rs:changed_boot_requires_verified_key_before_master_cleanup) |
| SESSION-025 | Read can wait for literal text in a bounded raw tail. Send checks supplied pane, byte, tail and screen guards under the writer lock. A mismatch returns nonretryable `SESSION_CONFLICT` with a bounded fresh snapshot and sends nothing. Output may race a successful check. | `data.cursor`, `data.screen_digest`, `data.sent`, `error.code` | [guard under lock](../tests/acceptance/conditional.rs:cursor_and_geometry_are_checked_after_locking_before_input) |
| RUN-010 | Autopsy requires live monitor membership for Linux process and descriptor evidence. Terminal observations carry measured leader usage and available cgroup counters. Missing counters stay null and legacy terminal records remain readable. | `data.live.processes`, `data.live.links`, `data.run.resources` | [live pipe and terminal signal](../tests/run_cli.rs:autopsy_links_live_pipe_ends_and_retains_terminal_usage) and [watch counters](../tests/helper_runs/watch.rs:watch_reports_counters_without_transferring_log_bodies) |
| RUN-011 | A positive start wait and an explicit destination authorize local HTTP and CONNECT egress on one RH02 channel. Ending observation closes the listener. | `error.code`, `data.run.status` | [channel lifetime](../tests/run_cli.rs:egress_is_scoped_to_the_start_channel) |
| RUN-012 | Ephemeral execution requires a private overlay before exec. Exited observations include bounded changes. Apply checks drift before atomic exchange. Discard removes the stage. | `data.receipt`, `data.decision`, `error.code` | [overlay or refusal](../tests/run_cli.rs:ephemeral_never_falls_back_and_detects_drift) and [start parameters](../tests/run_request_contract.rs:scoped_start_options_require_their_context) |
| RUN-013 | A waited lazy start requires a working Linux FUSE mount before exec. The provider serves bounded blocks from one root. Writes stay remote and exited polls retain a bounded receipt. | `data.receipt.workspace`, `data.receipt.changes`, `error.code` | [workspace](../tests/run_cli/workspace.rs:lazy_workspace_is_scoped_or_refused_before_execution) and [refusal](../tests/run_cli/workspace.rs:refused_mount_never_runs_program) and [request constraints](../tests/run_request_contract.rs:lazy_requires_an_exclusive_waited_start) |
| RUN-014 | Ephemeral diff inspects a retained exited ephemeral overlay (upper versus lower, including whiteouts, opaque subtrees, binary and non-regular entries) without mutating the working directory or stage. Changes and unified diff hunks obey bounded budgets with byte-offset pagination and optional relative path filtering; non-ephemeral, active, finalized, and non-Linux targets refuse explicitly. | `data.changes`, `data.diff`, `data.coverage`, `error.code` | [overlay diff and pagination](../tests/run_cli/diff.rs:ephemeral_diff_inspects_overlay_without_mutating_and_paginates) and [diff refusals](../tests/run_cli/diff.rs:ephemeral_diff_refuses_non_ephemeral_and_finalized_runs) and [request bounds](../tests/run_request_contract.rs:run_diff_request_bounds_and_path_filter_are_validated) |
