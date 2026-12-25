//! The MCP tool catalog: nine core tools plus optional admin, with action-based schemas.
use rmcp::model::{Tool, ToolAnnotations};
use serde_json::Value;
use std::sync::Arc;

use super::profile::Profile;
use super::schemas::{admin, brief, edit, exec, find, output, read, run, term, transfer, tunnel};

fn annotations(
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
) -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(read_only)
        .destructive(destructive)
        .idempotent(idempotent)
        .open_world(open_world)
}
fn tool(
    name: &'static str,
    description: &'static str,
    schema: Value,
    annotations: ToolAnnotations,
    operations: &[&str],
    with_output: bool,
) -> Result<Tool, String> {
    let input = schema
        .as_object()
        .cloned()
        .ok_or("tool input schema must be an object")?;
    let mut tool = Tool::new(name, description, input);
    tool.annotations = Some(annotations);
    if with_output {
        let schema = output(operations)
            .as_object()
            .cloned()
            .ok_or("tool output schema must be an object")?;
        tool.output_schema = Some(Arc::new(schema));
    }
    Ok(tool)
}

pub(super) fn tools(profile: Profile, with_output_schema: bool) -> Result<Vec<Tool>, String> {
    let mut tools = Vec::new();
    if profile.core() {
        tools.push(tool(
            "rhost_exec",
            "Run one foreground shell command on an SSH host and return the schema-v10 exec envelope with exit status, stdout and stderr.",
            exec(),
            annotations(false, true, false, true),
            &["exec"],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_run",
            "Start or inspect a recoverable detached Run. action selects start|matrix|wait|watch|autopsy|diff|apply|discard|read|search|signal|list; start accepts lazy (local Linux directory, positive wait_ms, private CoW), ephemeral, network (inherit|none), egress_via_local with egress_allow and positive wait_ms, program, cwd or tree, environment, stdin_base64, wait_ms, deadline_ms, containment (pgid|cgroup), cgroup limits (memory_max_bytes, cpu_max_percent, pids_max), ttl_s, idempotency_tag, and optional until_match (requires positive wait_ms). diff inspects a retained ephemeral overlay before apply or discard with bounded changes and unified diff hunks. wait/watch observe (wait supports until_match, match_mode fixed|regex, match_stream stdout|stderr|both, and from_offset to wake without stopping the Run), read/search page retained output, signal sends INT/TERM/KILL, and list enumerates retained Runs. Matrix launches from the same pinned tree across hosts with the same network and cgroup options.",
            run(),
            annotations(false, true, false, true),
            &[
                "run.start",
                "run.matrix",
                "run.wait",
                "run.watch",
                "run.read",
                "run.search",
                "run.signal",
                "run.autopsy",
                "run.diff",
                "run.apply",
                "run.discard",
                "run.list",
            ],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_read",
            "Read bounded text or whole images from one or more named remote paths. Image results return native image content plus concise JSON metadata.",
            read(),
            annotations(true, false, true, true),
            &["fs.read", "fs.read_many"],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_edit",
            "Apply hash-guarded file mutations: write (create:true creates a new path), line/text patch, or journaled changesets (apply, query, recover, list). if_hash is optional only when the local caller ledger has an observed hash.",
            edit(),
            annotations(false, true, false, true),
            &[
                "fs.write",
                "fs.patch",
                "fs.changeset.apply",
                "fs.changeset.query",
                "fs.changeset.recover",
                "fs.changeset.list",
            ],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_find",
            "Find paths under root by POSIX glob, or search file contents for a literal pattern when pattern is present. Returns structured matches, coverage and observed file hashes.",
            find(),
            annotations(true, false, true, true),
            &["fs.find", "fs.search"],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_term",
            "Manage persistent bash/tmux terminals: create, list, exec, send, read (raw bytes or screen), recover, close. Read waits with contains and returns cursor for guarded send with if_cursor, if_tail_contains or if_screen. Read resumes from next byte; PTY stdout and stderr are merged.",
            term(),
            annotations(false, true, false, true),
            &[
                "session.create",
                "session.list",
                "session.exec",
                "session.send",
                "session.read",
                "session.recover",
                "session.close",
            ],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_brief",
            "Read a host card or local diagnostics. action brief (default) summarizes the remote host; hosts reads local OpenSSH aliases; audit reads local audit entries; doctor probes SSH, shell and state writability; connection_status inspects the shared control master; observe returns boot identity and wait requires a changed boot.",
            brief(),
            annotations(true, false, true, true),
            &[
                "host.brief",
                "hosts",
                "audit",
                "doctor",
                "connection.status",
                "connection.observe",
                "connection.wait",
            ],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_transfer",
            "Transfer with put, get, sync, mirror or batch. Push publishes a working tree from local_path. Pull copies remote_rel_path from a pushed tree or Run into local_path.",
            transfer(),
            annotations(false, true, false, true),
            &[
                "fs.put",
                "fs.get",
                "fs.sync",
                "fs.mirror",
                "fs.batch",
                "device.push",
                "device.pull",
            ],
            with_output_schema,
        )?);
        tools.push(tool(
            "rhost_tunnel",
            "Manage dedicated port forwards: open (local, reverse or socks via ssh or helper), list active/stale local records, or close by tunnel_id.",
            tunnel(),
            annotations(false, true, false, true),
            &["tunnel.open", "tunnel.list", "tunnel.close"],
            with_output_schema,
        )?);
    }
    if profile.admin() {
        tools.push(tool(
            "rhost_admin",
            "Explicit maintenance: version, helper_prepare, metadata, connection_reset, state_list, state_usage, state_prune, run_prune and changeset_prune. Pruning ends retention and is not reversible.",
            admin(),
            annotations(false, true, false, true),
            &[
                "version",
                "helper.prepare",
                "metadata",
                "connection.reset",
                "state.list",
                "state.usage",
                "state.prune",
                "run.prune",
                "fs.changeset.prune",
            ],
            with_output_schema,
        )?);
    }
    Ok(tools)
}
