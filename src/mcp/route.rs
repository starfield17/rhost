//! Action dispatch: one v7 tool call becomes one existing structured operation.
use serde_json::{Map, Value};

use super::fields::Fields;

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

pub(super) fn route(tool: &str, arguments: Value) -> Result<Routed, String> {
    let mut fields = Fields::new(arguments)?;
    match tool {
        "rhost_exec" => exec(&mut fields),
        "rhost_run" => run(&mut fields),
        "rhost_read" => read(&mut fields),
        "rhost_edit" => edit(&mut fields),
        "rhost_find" => find(&mut fields),
        "rhost_term" => term(&mut fields),
        "rhost_brief" => brief(&mut fields),
        "rhost_transfer" => transfer(&mut fields),
        "rhost_admin" => admin(&mut fields),
        _ => Err(format!("unknown tool {tool}")),
    }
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
                    "program",
                    "environment",
                    "stdin_base64",
                    "wait_ms",
                    "deadline_ms",
                    "containment",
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
                    "max_bytes",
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
        "signal" => {
            fields.take_into(&mut params, &["generation", "run_id", "signal"]);
            "run.signal"
        }
        "list" => {
            fields.take_into(&mut params, &["generation", "limit", "cursor"]);
            "run.list"
        }
        _ => {
            return Err("action must be start, wait, watch, read, search, signal, or list".into());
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
                &["content", "if_hash", "create", "parents", "mode"],
            );
            "fs.write"
        }
        "patch" => {
            if let Some(path) = fields.string("path")? {
                params.insert("path".into(), path.into());
            }
            fields.take_into(&mut params, &["if_hash", "edits"]);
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
        _ => {
            return Err(
                "action must be patch, write, changeset_apply, changeset_query, or changeset_recover"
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
            fields.take_into(&mut params, &["session", "data", "key", "enter"]);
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
    Ok(targeted(operation, host, params, None))
}

fn brief(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.string("action")?.unwrap_or_else(|| "brief".into());
    let mut params = Map::new();
    match action.as_str() {
        "brief" => {
            let host = fields.required_string("host")?;
            if let Some(refresh) = fields.boolean("refresh")? {
                params.insert("refresh".into(), refresh.into());
            }
            fields.take_into(&mut params, &["max_instructions_bytes"]);
            fields.finish()?;
            Ok(targeted("host.brief", host, params, None))
        }
        "hosts" => {
            if fields.take("host").is_some() {
                return Err("hosts reads local OpenSSH configuration and takes no host".into());
            }
            fields.finish()?;
            Ok(local("hosts", params))
        }
        "doctor" => {
            let host = fields.required_string("host")?;
            if let Some(fresh) = fields.boolean("refresh")? {
                params.insert("fresh".into(), fresh.into());
            }
            fields.take_into(&mut params, &["timeout_ms"]);
            fields.finish()?;
            Ok(targeted("doctor", host, params, None))
        }
        "connection_status" => {
            let host = fields.required_string("host")?;
            fields.finish()?;
            Ok(targeted("connection.status", host, params, None))
        }
        _ => Err("action must be brief, hosts, doctor, or connection_status".into()),
    }
}

fn transfer(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.required_string("action")?;
    let host = fields.required_string("host")?;
    let operation = match action.as_str() {
        "put" => "fs.put",
        "get" => "fs.get",
        "sync" => "fs.sync",
        _ => return Err("action must be put, get, or sync".into()),
    };
    let mut params = Map::new();
    let fields_for: &[&str] = match action.as_str() {
        "put" => &["src", "dst", "checksum", "mkdir_parents"],
        "get" => &["src", "dst", "checksum"],
        "sync" => &["src", "dst", "delete", "dry_run", "checksum"],
        _ => return Err("action must be put, get, or sync".into()),
    };
    fields.take_into(&mut params, fields_for);
    fields.finish()?;
    Ok(targeted(operation, host, params, None))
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
                "action must be version, helper_prepare, metadata, state_list, state_usage, state_prune, run_prune, or changeset_prune"
                    .into(),
            );
        }
    };
    fields.finish()?;
    Ok(targeted(operation, host, params, boot))
}
