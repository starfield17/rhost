use super::{Fields, Routed, targeted};
use serde_json::Map;

pub(super) fn route(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.required_string("action")?;
    let host = fields.required_string("host")?;
    let operation = match action.as_str() {
        "put" => "fs.put",
        "get" => "fs.get",
        "sync" => "fs.sync",
        "push" => "device.push",
        "pull" => "device.pull",
        _ => return Err("action must be put, get, sync, push, or pull".into()),
    };
    let mut params = Map::new();
    let fields_for: &[&str] = match action.as_str() {
        "put" => &["src", "dst", "checksum", "mkdir_parents"],
        "get" => &["src", "dst", "checksum"],
        "sync" => &["src", "dst", "delete", "dry_run", "checksum"],
        "push" => &[
            "local_path",
            "name",
            "excludes",
            "respect_gitignore",
            "dry_run",
            "delete",
            "checksum",
            "timeout_ms",
        ],
        "pull" => &[
            "local_path",
            "remote_rel_path",
            "tree",
            "run_id",
            "generation",
            "dry_run",
            "delete",
            "checksum",
            "timeout_ms",
        ],
        _ => return Err("action must be put, get, sync, push, or pull".into()),
    };
    fields.take_into(&mut params, fields_for);
    fields.finish()?;
    Ok(targeted(operation, host, params, None))
}
