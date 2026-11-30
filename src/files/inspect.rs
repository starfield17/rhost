//! Structured, bounded observations; revisions are not workspace snapshots.
use super::{RequestOutcome, backend::Answer};
use crate::{helper::Helper, remote::Error};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
fn cap() -> usize {
    8192
}
fn one() -> u64 {
    1
}
fn lines() -> u64 {
    200
}
fn required<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Many {
    paths: Vec<String>,
    #[serde(default = "one")]
    start: u64,
    #[serde(default = "lines")]
    lines: u64,
    #[serde(default = "cap")]
    max_bytes: usize,
    #[serde(default, deserialize_with = "super::request::optional_hash")]
    format: Option<String>,
    #[serde(default, deserialize_with = "super::request::optional_number")]
    offset_bytes: Option<u64>,
    #[serde(default, deserialize_with = "super::request::optional_hash")]
    if_hash: Option<String>,
    #[serde(default, deserialize_with = "super::request::optional_number")]
    timeout_ms: Option<u64>,
}
fn parse<T: for<'a> Deserialize<'a>>(raw: &str) -> Result<T, Error> {
    serde_json::from_str(raw).map_err(|e| {
        Error::new("CONFIG_INVALID", e.to_string())
            .with_recovery(crate::domain::Recovery::invalid())
    })
}
fn invalid() -> Error {
    Error::new("CONFIG_INVALID", "invalid structured inspection bounds")
        .with_recovery(crate::domain::Recovery::invalid())
}
fn bad() -> Error {
    Error::new("PROTOCOL_ERROR", "invalid structured file observation")
}
fn path(s: &str) -> Result<(), Error> {
    super::backend::validate_remote_path(s).map_err(|_| invalid())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Detail {
    code: String,
    message: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    path: String,
    ok: bool,
    #[serde(deserialize_with = "required")]
    data: Option<Value>,
    #[serde(deserialize_with = "required")]
    error: Option<Detail>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ManyResult {
    items: Vec<Item>,
    unread: Vec<String>,
}
pub(super) fn call<T: for<'a> Deserialize<'a>>(
    helper: &Helper<'_>,
    payload: Value,
    limit: usize,
) -> Result<T, Error> {
    let bytes = serde_json::to_vec(&payload).map_err(|_| invalid())?;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(invalid());
    }
    let reply = helper.file_call(&bytes, std::time::Duration::from_secs(60), limit)?;
    match serde_json::from_slice::<Answer<T>>(&reply).map_err(|_| bad())? {
        Answer::Done(v) => Ok(v),
        Answer::Refused(e) => Err(super::request::refusal(e)),
    }
}
pub(super) fn execute(helper: &Helper<'_>, host: &str, raw: &str) -> RequestOutcome {
    let result = (|| {
        let p: Many = parse(raw)?;
        let mut fields: Value = parse(raw)?;
        let fields_obj = fields.as_object_mut().ok_or_else(invalid)?;
        fields_obj.remove("paths");
        let expanded = p.offset_bytes.is_some()
            || p.if_hash.is_some()
            || p.timeout_ms.is_some()
            || p.format.as_deref().is_some_and(|format| format != "text");
        if p.paths.is_empty()
            || p.paths.len() > 64
            || p.start == 0
            || p.lines == 0
            || !(1..=8388608).contains(&p.max_bytes)
        {
            return Err(invalid());
        }
        for name in &p.paths {
            path(name)?;
        }
        if expanded {
            let budget = if fields_obj.contains_key("max_bytes")
                || !matches!(p.format.as_deref(), Some("auto" | "image"))
            {
                p.max_bytes
            } else {
                2 * 1024 * 1024
            };
            return expanded_reads(helper, host, p.paths, fields, budget);
        }
        let mut r: ManyResult = call(
            helper,
            json!({"op":"read_many","paths":p.paths,"start":p.start,"lines":p.lines,"max_bytes":p.max_bytes,"with_coverage":true}),
            64 * 1024 * 1024,
        )?;
        if r.items.len() + r.unread.len() != p.paths.len() {
            return Err(bad());
        }
        let mut bytes = 0;
        for item in &mut r.items {
            match (&mut item.data, &item.error, item.ok) {
                (Some(data), None, true) => {
                    *data = super::page::validate(
                        data.take(),
                        &item.path,
                        p.max_bytes,
                        Some((p.start, p.lines)),
                    )?;
                    bytes += data["content"].as_str().ok_or_else(bad)?.len();
                }
                (None, Some(error), false) => {
                    if super::backend::known_refusal_code(&error.code).is_none() {
                        return Err(bad());
                    }
                }
                _ => return Err(bad()),
            }
        }
        if bytes > p.max_bytes {
            return Err(bad());
        }
        serde_json::to_value(r).map_err(|_| bad())
    })();
    match result {
        Ok(data) => RequestOutcome::done(data),
        Err(mut error) => {
            error.mutation = None;
            if error.recovery.submission() != "not_submitted" {
                error.recovery = crate::domain::Recovery::observe(
                    crate::domain::Phase::Observation,
                    if error.recovery.submission() == "confirmed" {
                        crate::domain::Submission::Confirmed
                    } else {
                        crate::domain::Submission::MayHaveSubmitted
                    },
                );
            }
            RequestOutcome::failed(error)
        }
    }
}

fn expanded_reads(
    helper: &Helper<'_>,
    host: &str,
    paths: Vec<String>,
    mut fields: Value,
    mut remaining: usize,
) -> Result<Value, Error> {
    fields["max_bytes"] = remaining.into();
    let Some(first) = paths.first() else {
        return Err(invalid());
    };
    fields["path"] = first.clone().into();
    super::request::validate_read_params(&fields.to_string())?;
    let mut entries = paths.into_iter();
    let mut items = Vec::new();
    while remaining > 0 {
        if fields.get("offset_bytes").is_some() && remaining < 4 {
            break;
        }
        let Some(path) = entries.next() else {
            break;
        };
        fields["path"] = path.clone().into();
        fields["max_bytes"] = remaining.into();
        let item =
            match super::request::execute_simple(helper, host, "fs.read", &fields.to_string()) {
                Ok(data) => {
                    let bytes = if data["kind"] == "image" {
                        data["bytes"].as_u64().ok_or_else(bad)? as usize
                    } else {
                        data["content"].as_str().ok_or_else(bad)?.len()
                    };
                    remaining = remaining.checked_sub(bytes).ok_or_else(bad)?;
                    Item {
                        path,
                        ok: true,
                        data: Some(data),
                        error: None,
                    }
                }
                Err(error)
                    if matches!(
                        error.code,
                        "REMOTE_COMMAND_CANCELLED" | "CONTEXT_CHANGED" | "CONTEXT_UNAVAILABLE"
                    ) =>
                {
                    return Err(error);
                }
                Err(error) => Item {
                    path,
                    ok: false,
                    data: None,
                    error: Some(Detail {
                        code: error.code.to_string(),
                        message: error.message,
                    }),
                },
            };
        items.push(item);
    }
    serde_json::to_value(ManyResult {
        items,
        unread: entries.collect(),
    })
    .map_err(|_| bad())
}
