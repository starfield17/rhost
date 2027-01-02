//! Action dispatch: one v7 tool call becomes one existing structured operation.
use serde_json::{Map, Value};

use super::fields::Fields;

mod brief;
mod transfer;

pub(super) struct Routed {
    pub operation: String,
    pub arguments: Value,
}

fn targeted(
    operation: &str,
    host: String,
    params: Map<String, Value>,
    boot: Option<String>,
) -> Routed {
    let mut arguments = Map::new();
    arguments.insert("host".into(), host.into());
    arguments.insert("params".into(), Value::Object(params));
    if let Some(boot) = boot {
        arguments.insert("if_boot_id".into(), boot.into());
    }
    Routed {
        operation: operation.into(),
        arguments: Value::Object(arguments),
    }
}

fn local(operation: &str, params: Map<String, Value>) -> Routed {
    let mut arguments = Map::new();
    arguments.insert("params".into(), Value::Object(params));
    Routed {
        operation: operation.into(),
        arguments: Value::Object(arguments),
    }
}

pub(super) fn route(tool: &str, arguments: Value) -> Result<(Routed, bool), String> {
    let mut fields = Fields::new(arguments)?;
    // Presentation belongs to this call only, outside the closed v10 request.
    let debug = fields.boolean("debug")?.unwrap_or(false);
    let routed = match tool {
        "rhost_exec" => exec(&mut fields),
        "rhost_run" => run(&mut fields),
        "rhost_read" => read(&mut fields),
        "rhost_edit" => edit(&mut fields),
        "rhost_find" => find(&mut fields),
        "rhost_term" => term(&mut fields),
        "rhost_brief" => brief::brief(&mut fields),
        "rhost_transfer" => transfer::route(&mut fields),
        "rhost_tunnel" => tunnel(&mut fields),
        "rhost_admin" => admin(&mut fields),
        _ => Err(format!("unknown tool {tool}")),
    }?;
    Ok((routed, debug))
}

fn exec(fields: &mut Fields) -> Result<Routed, String> {
    let host = fields.required_string("host")?;
    let boot = fields.string("if_boot_id")?;
    let mut params = Map::new();
    fields.take_into(&mut params, &["command", "cwd", "timeout_ms", "env"]);
    fields.finish()?;
    Ok(targeted("exec", host, params, boot))
}

fn run(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.required_string("action")?;
    if action == "matrix" {
        let mut params = Map::new();
        fields.take_into(
            &mut params,
            &[
                "hosts",
                "tree",
                "program",
                "environment",
                "deadline_ms",
                "containment",
                "network",
                "memory_max_bytes",
                "cpu_max_percent",
                "pids_max",
                "idempotency_tag",
                "ttl_s",
                "subdir",
                "timeout_ms",
                "max_bytes",
                "wait",
            ],
        );
        fields.finish()?;
        return Ok(local("run.matrix", params));
    }
    let host = fields.required_string("host")?;
    let boot = fields.string("if_boot_id")?;
    let mut params = Map::new();
    let operation = match action.as_str() {
        "start" => {
            fields.take_into(
                &mut params,
                &[
                    "generation",
                    "key",
                    "expires_unix",
                    "cwd",
                    "tree",
                    "subdir",
                    "program",
                    "environment",
                    "stdin_base64",
                    "lazy",
                    "ephemeral",
                    "egress_via_local",
                    "egress_allow",
                    "wait_ms",
                    "until_match",
                    "match_mode",
                    "match_stream",
                    "deadline_ms",
                    "containment",
                    "network",
                    "memory_max_bytes",
                    "cpu_max_percent",
                    "pids_max",
                    "idempotency_tag",
                    "ttl_s",
                ],
            );
            "run.start"
        }
        "wait" => {
            fields.take_into(
                &mut params,
                &[
                    "generation",
                    "run_id",
                    "timeout_ms",
                    "stdout_since",
                    "stderr_since",
                    "from_offset",
                    "max_bytes",
                    "until_match",
                    "match_mode",
                    "match_stream",
                ],
            );
            "run.wait"
        }
        "watch" => {
            fields.take_into(
                &mut params,
                &[
                    "generation",
                    "run_id",
                    "wait_ms",
                    "stdout_since",
                    "stderr_since",
                    "max_bytes",
                ],
            );
            "run.watch"
        }
        "read" => {
            fields.take_into(
                &mut params,
                &[
                    "generation",
                    "run_id",
                    "stream",
                    "since",
                    "tail",
                    "until",
                    "max_bytes",
                    "format",
                ],
            );
            "run.read"
        }
        "search" => {
            fields.take_into(
                &mut params,
                &[
                    "generation",
                    "run_id",
                    "stream",
                    "pattern",
                    "since",
                    "until",
                    "max_bytes",
                    "max_matches",
                    "context_lines",
                ],
            );
            "run.search"
        }
        "diff" => {
            fields.take_into(
                &mut params,
                &["generation", "run_id", "path", "offset_bytes", "max_bytes"],
            );
            "run.diff"
        }
        "apply" | "discard" => {
            fields.take_into(&mut params, &["generation", "run_id"]);
            if action == "apply" {
                "run.apply"
            } else {
                "run.discard"
            }
        }
        "autopsy" => {
            fields.take_into(&mut params, &["generation", "run_id"]);
            "run.autopsy"
        }
        "signal" => {
            fields.take_into(&mut params, &["generation", "run_id", "signal"]);
            "run.signal"
        }
        "list" => {
            fields.take_into(&mut params, &["generation", "limit", "cursor"]);
            "run.list"
        }
        _ => {
            return Err(
                "action must be start, matrix, wait, watch, read, search, autopsy, diff, signal, apply, discard, or list"
                    .into(),
            );
        }
    };
    fields.finish()?;
    Ok(targeted(operation, host, params, boot))
}

fn read(fields: &mut Fields) -> Result<Routed, String> {
    let host = fields.required_string("host")?;
    let boot = fields.string("if_boot_id")?;
    let path = fields.string("path")?;
    let paths = fields.take("paths");
    let mut params = Map::new();
    let operation = match (path, paths) {
        (Some(path), None) => {
            params.insert("path".into(), path.into());
            fields.take_into(
                &mut params,
                &[
                    "start",
                    "lines",
                    "offset_bytes",
                    "max_bytes",
                    "format",
                    "if_hash",
                    "timeout_ms",
                ],
            );
            "fs.read"
        }
        (None, Some(paths)) => {
            params.insert("paths".into(), paths);
            fields.take_into(
                &mut params,
                &[
                    "start",
                    "lines",
                    "max_bytes",
                    "format",
                    "offset_bytes",
                    "if_hash",
                    "timeout_ms",
                ],
            );
            "fs.read_many"
        }
        (None, None) => return Err("path or paths is required".into()),
        (Some(_), Some(_)) => return Err("path and paths are mutually exclusive".into()),
    };
    params.entry("format").or_insert_with(|| "auto".into());
    fields.finish()?;
    Ok(targeted(operation, host, params, boot))
}

fn edit(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.required_string("action")?;
    let host = fields.required_string("host")?;
    let boot = fields.string("if_boot_id")?;
    let mut params = Map::new();
    let operation = match action.as_str() {
        "write" => {
            if let Some(path) = fields.string("path")? {
                params.insert("path".into(), path.into());
            }
            fields.take_into(
                &mut params,
                &[
                    "content",
                    "if_hash",
                    "create",
                    "parents",
                    "mode",
                    "timeout_ms",
                ],
            );
            "fs.write"
        }
        "patch" => {
            if let Some(path) = fields.string("path")? {
                params.insert("path".into(), path.into());
            }
            fields.take_into(&mut params, &["if_hash", "edits", "timeout_ms"]);
            "fs.patch"
        }
        "changeset_apply" => {
            fields.take_into(
                &mut params,
                &["generation", "key", "expires_unix", "changes"],
            );
            "fs.changeset.apply"
        }
        "changeset_query" => {
            fields.take_into(&mut params, &["generation", "id"]);
            "fs.changeset.query"
        }
        "changeset_recover" => {
            fields.take_into(&mut params, &["generation", "id"]);
            let recovery = fields.required_string("recovery")?;
            params.insert("action".into(), recovery.into());
            "fs.changeset.recover"
        }
        "changeset_list" => {
            fields.take_into(&mut params, &["generation", "limit", "cursor"]);
            "fs.changeset.list"
        }
        _ => {
            return Err(
                "action must be patch, write, changeset_apply, changeset_query, changeset_recover, or changeset_list"
                    .into(),
            );
        }
    };
    fields.finish()?;
    Ok(targeted(operation, host, params, boot))
}

fn find(fields: &mut Fields) -> Result<Routed, String> {
    let host = fields.required_string("host")?;
    let boot = fields.string("if_boot_id")?;
    let pattern = fields.string("pattern")?;
    let mut params = Map::new();
    let operation = if let Some(pattern) = pattern {
        params.insert("pattern".into(), pattern.into());
        fields.take_into(
            &mut params,
            &[
                "root",
                "glob",
                "cursor",
                "max_matches",
                "max_bytes",
                "exclude_dirs",
                "default_excludes",
                "collection_ttl_seconds",
                "match_offset",
                "if_hash",
            ],
        );
        "fs.search"
    } else {
        if let Some(limit) = fields.take("max_matches") {
            if fields.take("max_results").is_some() {
                return Err("max_matches and max_results are mutually exclusive".into());
            }
            params.insert("max_results".into(), limit);
        }
        fields.take_into(
            &mut params,
            &[
                "root",
                "glob",
                "cursor",
                "max_results",
                "max_bytes",
                "exclude_dirs",
                "default_excludes",
                "collection_ttl_seconds",
            ],
        );
        "fs.find"
    };
    fields.finish()?;
    Ok(targeted(operation, host, params, boot))
}

fn term(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.required_string("action")?;
    let host = fields.required_string("host")?;
    let boot = fields.string("if_boot_id")?;
    let mut params = Map::new();
    let operation = match action.as_str() {
        "create" => {
            fields.take_into(&mut params, &["name", "cwd", "shell", "timeout_ms"]);
            "session.create"
        }
        "list" => {
            fields.take_into(&mut params, &["timeout_ms"]);
            "session.list"
        }
        "exec" => {
            fields.take_into(
                &mut params,
                &["session", "command", "timeout_ms", "max_bytes"],
            );
            "session.exec"
        }
        "send" => {
            fields.take_into(
                &mut params,
                &[
                    "session",
                    "data",
                    "key",
                    "enter",
                    "if_cursor",
                    "if_tail_contains",
                    "if_screen",
                ],
            );
            "session.send"
        }
        "read" => {
            fields.take_into(
                &mut params,
                &[
                    "session",
                    "since",
                    "tail",
                    "max_bytes",
                    "timeout_ms",
                    "contains",
                    "until",
                    "mode",
                ],
            );
            "session.read"
        }
        "recover" => {
            fields.take_into(&mut params, &["session", "timeout_ms"]);
            "session.recover"
        }
        "close" => {
            fields.take_into(&mut params, &["session"]);
            "session.close"
        }
        _ => {
            return Err("action must be create, list, exec, send, read, recover, or close".into());
        }
    };
    fields.finish()?;
    Ok(targeted(operation, host, params, boot))
}

fn tunnel(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.required_string("action")?;
    let mut params = Map::new();
    match action.as_str() {
        "open" => {
            let host = fields.required_string("host")?;
            let boot = fields.string("if_boot_id")?;
            fields.take_into(
                &mut params,
                &["kind", "listen", "destination", "mode", "allow_exposure"],
            );
            fields.finish()?;
            Ok(targeted("tunnel.open", host, params, boot))
        }
        "list" => {
            fields.finish()?;
            Ok(local("tunnel.list", params))
        }
        "close" => {
            fields.take_into(&mut params, &["tunnel_id"]);
            fields.finish()?;
            Ok(local("tunnel.close", params))
        }
        _ => Err("action must be open, list, or close".into()),
    }
}

fn admin(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.required_string("action")?;
    if action == "version" {
        fields.finish()?;
        return Ok(local("version", Map::new()));
    }
    let host = fields.required_string("host")?;
    let boot = fields.string("if_boot_id")?;
    let mut params = Map::new();
    let operation = match action.as_str() {
        "helper_prepare" => "helper.prepare",
        "metadata" => "metadata",
        "connection_reset" => "connection.reset",
        "state_list" => {
            fields.take_into(&mut params, &["generation", "kind", "limit", "cursor"]);
            "state.list"
        }
        "state_usage" => {
            fields.take_into(&mut params, &["generation"]);
            "state.usage"
        }
        "state_prune" => {
            fields.take_into(&mut params, &["generation", "kind", "ids", "dry_run"]);
            "state.prune"
        }
        "run_prune" => {
            fields.take_into(&mut params, &["generation"]);
            "run.prune"
        }
        "changeset_prune" => {
            fields.take_into(&mut params, &["generation", "id"]);
            "fs.changeset.prune"
        }
        _ => {
            return Err(
                "action must be version, helper_prepare, metadata, connection_reset, state_list, state_usage, state_prune, run_prune, or changeset_prune"
                    .into(),
            );
        }
    };
    fields.finish()?;
    Ok(targeted(operation, host, params, boot))
}
