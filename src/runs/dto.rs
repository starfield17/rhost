//! Validate private evidence before exposing a public observation.
use crate::helper::Reader;
use crate::remote::Error;
use serde_json::{Value, json};
fn protocol(message: &str) -> Error {
    crate::helper::codec::protocol(message)
}
pub fn bind(
    kind: u32,
    data: &Value,
    generation: Option<&str>,
    key: Option<&str>,
) -> Result<(), Error> {
    if matches!(kind, 2 | 3 | 9..=11 | 13 | 20)
        && (data["run"]["generation"].as_str() != generation
            || data["run"]["run_id"].as_str() != key)
    {
        return Err(protocol("foreign Run observation"));
    }
    if kind == 26 && (data["generation"].as_str() != generation || data["run_id"].as_str() != key) {
        return Err(protocol("foreign Run diff"));
    }
    if matches!(kind, 5 | 21 | 22) && data["run_id"].as_str() != key {
        return Err(protocol("foreign signal receipt"));
    }
    if kind == 4
        && data.as_array().is_none_or(|items| {
            items
                .iter()
                .any(|item| item["generation"].as_str() != generation)
        })
    {
        return Err(protocol("foreign Run list"));
    }
    Ok(())
}
fn record(r: &mut Reader<'_>, mux: bool) -> Result<Value, Error> {
    let generation = r.text()?;
    let run_id = r.text()?;
    super::request::generation(&generation)?;
    super::request::key(&run_id)?;
    let status = match r.byte()? {
        1 => "accepted",
        2 => "starting",
        3 => "running",
        4 => "exited",
        5 => "lost",
        _ => return Err(protocol("invalid Run state")),
    };
    let mut value = json!({"generation":generation,"run_id":run_id,"status":status});
    if status == "exited" {
        let kind = r.byte()?;
        let n = r.int()?;
        value["completion"] = match (kind, n) {
            (1, 0..=255) => json!({"exit_code":n}),
            (2, 1..) => json!({"signal":n}),
            _ => return Err(protocol("invalid completion")),
        };
        if let Some(resources) = super::autopsy::resources(r)? {
            value["resources"] = resources;
        }
    }
    let (mode, population) = if mux {
        match (r.byte()?, r.byte()?) {
            (0, 0) => ("pgid", None),
            (1, population @ 0..=2) => (
                "cgroup",
                match population {
                    0 => None,
                    1 => Some(false),
                    _ => Some(true),
                },
            ),
            _ => return Err(protocol("invalid Run containment evidence")),
        }
    } else {
        ("pgid", None)
    };
    value["containment"] = json!(mode);
    value["containment_populated"] = json!(population);
    Ok(value)
}
pub(super) fn stream(r: &mut Reader<'_>) -> Result<Value, Error> {
    let from = r.long()?;
    let next = r.long()?;
    let observed = r.long()?;
    let bytes = r.bytes()?;
    let open = r.boolean()?;
    let incomplete = r.boolean()?;
    if next < from || next - from != bytes.len() as u64 || next > observed {
        return Err(protocol("inconsistent output cursor"));
    }
    Ok(
        json!({"from":from,"next":next,"observed_bytes":observed,"content_base64":crate::base64::encode(bytes),
        "content":String::from_utf8_lossy(bytes),"open":open,"incomplete":incomplete}),
    )
}
pub fn decode(kind: u32, bytes: &[u8], mux: bool) -> Result<Value, Error> {
    let mut r = Reader::new(bytes);
    let data = match kind {
        7 | 8 => {
            let generation = r.text()?;
            super::request::generation(&generation)?;
            let now = r.long()?;
            let boot = r.text()?;
            if !boot.is_empty() {
                crate::domain::BootId::new(boot.clone())
                    .map_err(|_| protocol("invalid namespace boot identity"))?;
            }
            json!({
                "schema_generations": [crate::SCHEMA_VERSION],
                "generation": generation,
                "remote_time_unix": now,
                "context": {
                    "boot_id": (!boot.is_empty()).then_some(boot),
                },
            })
        }
        21 | 22 => {
            let id = r.text()?;
            super::request::key(&id)?;
            json!({
                "run_id": id,
                "decision": if kind == 21 { "applied" } else { "discarded" },
            })
        }
        26 => {
            let generation = r.text()?;
            let run_id = r.text()?;
            super::request::generation(&generation)?;
            super::request::key(&run_id)?;
            let filter = r.text()?;
            if !filter.is_empty() {
                super::request::relpath(&filter)
                    .map_err(|_| protocol("invalid diff filter path"))?;
            }
            let changes_truncated = r.boolean()?;
            let incomplete = r.boolean()?;
            let count = r.int()?;
            if count > 256 {
                return Err(protocol("excessive diff change count"));
            }
            let mut changes = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let path = r.text()?;
                if path != "."
                    && (path.is_empty()
                        || path.starts_with('/')
                        || path.len() > 4095
                        || path
                            .split('/')
                            .any(|seg| seg.is_empty() || seg == "." || seg == ".."))
                {
                    return Err(protocol("invalid diff change path"));
                }
                let operation = match r.byte()? {
                    1 => "added",
                    2 => "modified",
                    3 => "deleted",
                    _ => return Err(protocol("invalid diff operation")),
                };
                let entry_kind = match r.byte()? {
                    1 => "regular",
                    2 => "directory",
                    3 => "symlink",
                    4 => "non_regular",
                    _ => return Err(protocol("invalid diff entry kind")),
                };
                let flags = r.byte()?;
                if path == "."
                    && (operation != "modified"
                        || entry_kind != "directory"
                        || !filter.is_empty()
                        || flags != 0)
                {
                    return Err(protocol("invalid root change"));
                }
                if flags > 3 {
                    return Err(protocol("invalid diff entry flags"));
                }
                let before_bytes = r.long()?;
                let after_bytes = r.long()?;
                if path == "." && (before_bytes != 0 || after_bytes != 0) {
                    return Err(protocol("invalid root size"));
                }
                if before_bytes > i64::MAX as u64 || after_bytes > i64::MAX as u64 {
                    return Err(protocol("diff byte count out of range"));
                }
                changes.push(json!({
                    "path": path,
                    "operation": operation,
                    "kind": entry_kind,
                    "binary": (flags & 1) != 0,
                    "whiteout": (flags & 2) != 0,
                    "before_bytes": before_bytes,
                    "after_bytes": after_bytes,
                    "byte_delta": after_bytes as i64 - before_bytes as i64,
                }));
            }
            let from = r.long()?;
            let next = r.long()?;
            let observed_bytes = r.long()?;
            let diff = r.text()?;
            if next < from || next - from != diff.len() as u64 || next > observed_bytes {
                return Err(protocol("inconsistent diff byte cursor"));
            }
            let more = next < observed_bytes;
            json!({
                "generation": generation,
                "run_id": run_id,
                "path": (!filter.is_empty()).then_some(filter),
                "changes": changes,
                "changes_truncated": changes_truncated,
                "incomplete": incomplete,
                "diff": diff,
                "diff_truncated": more,
                "coverage": {
                    "from": from,
                    "next": next,
                    "observed_bytes": observed_bytes,
                    "more": more,
                    "reason": if more { "bytes" } else { "eof" },
                    "next_request": null,
                },
            })
        }
        20 => {
            let run = record(&mut r, true)?;
            super::autopsy::snapshot(&mut r, run)?
        }
        2 | 3 => {
            let mut data = json!({
                "run": record(&mut r, mux)?,
                "stdout": stream(&mut r)?,
                "stderr": stream(&mut r)?,
                "stale": false,
            });
            if !r.finished() {
                let tag = r.byte()?;
                let lazy = tag == 2;
                if lazy {
                    let files = r.long()?;
                    let bytes = r.long()?;
                    let fetched_files = r.long()?;
                    let fetched_bytes = r.long()?;
                    if fetched_files > files
                        || fetched_bytes > bytes
                        || (fetched_files == 0) != (fetched_bytes == 0)
                    {
                        return Err(protocol("invalid workspace statistics"));
                    }
                    data["receipt"] = json!({
                        "workspace": {
                            "total_files": files,
                            "total_bytes": bytes,
                            "fetched_files": fetched_files,
                            "fetched_bytes": fetched_bytes,
                        },
                    });
                } else if tag > 1 {
                    return Err(protocol("invalid receipt type"));
                }
                let truncated = if lazy { r.boolean()? } else { tag == 1 };
                let incomplete = r.boolean()?;
                let count = r.int()?;
                if count > 256 || truncated && !incomplete || data["run"]["status"] != "exited" {
                    return Err(protocol("invalid Run receipt"));
                }
                let mut changes = Vec::new();
                for _ in 0..count {
                    let path = r.text()?;
                    let operation = match r.byte()? {
                        1 => "add",
                        2 => "modify",
                        3 => "delete",
                        _ => return Err(protocol("invalid change")),
                    };
                    let before = r.long()?;
                    let after = r.long()?;
                    if path.is_empty()
                        || path.starts_with('/')
                        || path.split('/').any(|p| p == "..")
                        || path.len() > 4095
                        || before.max(after) > if lazy { i64::MAX as u64 } else { 67108864 }
                    {
                        return Err(protocol("invalid change evidence"));
                    }
                    changes.push(json!({"path":path,"operation":operation,"byte_delta":after as i64-before as i64}));
                }
                if !lazy {
                    data["receipt"] = json!({"ephemeral_id":data["run"]["run_id"]});
                }
                data["receipt"]["exit_code"] = data["run"]["completion"]["exit_code"].clone();
                data["receipt"]["truncated"] = truncated.into();
                data["receipt"]["incomplete"] = incomplete.into();
                data["receipt"]["changes"] = changes.into();
            }
            data
        }
        9 | 11 | 13 => {
            let run = record(&mut r, mux)?;
            let mut counts = Vec::new();
            for _ in 0..2 {
                let observed = r.long()?;
                let retained = r.long()?;
                if retained > observed {
                    return Err(protocol("invalid retained byte count"));
                }
                counts.push(json!({"observed_bytes":observed,"retained_bytes":retained,"open":r.boolean()?,"incomplete":r.boolean()?}));
            }
            json!({"run":run,"stdout":counts[0],"stderr":counts[1]})
        }
        10 => {
            let run = record(&mut r, mux)?;
            let which = match r.byte()? {
                1 => "stdout",
                2 => "stderr",
                _ => return Err(protocol("invalid stream")),
            };
            let retained = r.long()?;
            let until = r.long()?;
            let mut output = stream(&mut r)?;
            if retained > output["observed_bytes"].as_u64().unwrap_or(0)
                || until > retained
                || output["next"].as_u64().is_none_or(|n| n > until)
            {
                return Err(protocol("invalid output range"));
            }
            output["stream"] = json!(which);
            output["retained_bytes"] = json!(retained);
            output["until"] = json!(until);
            json!({"run":run,"output":output})
        }
        4 => {
            let count = r.int()?;
            if count > 4096 {
                return Err(protocol("excessive Run list"));
            }
            let mut items = Vec::new();
            for _ in 0..count {
                items.push(record(&mut r, mux)?);
            }
            json!(items)
        }
        5 => {
            let id = r.text()?;
            super::request::key(&id)?;
            if !r.boolean()? {
                return Err(protocol("signal delivery not confirmed"));
            }
            json!({"run_id":id,"delivered":true})
        }
        6 => {
            let count = r.int()?;
            if count > 4096 {
                return Err(protocol("excessive prune list"));
            }
            let mut ids = Vec::new();
            for _ in 0..count {
                let id = r.text()?;
                super::request::key(&id)?;
                ids.push(id);
            }
            json!({"removed":ids})
        }
        _ => return Err(protocol("unknown operation")),
    };
    r.done()?;
    Ok(data)
}
