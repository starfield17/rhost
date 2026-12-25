//! Structured file parameters are parsed once, before helper preparation.
use super::backend::{Edit, WriteResult};
use super::ops::edit_hash;
use crate::helper::Helper;
use crate::remote::Error;
use crate::transport::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const IMAGE_DEFAULT_BYTES: usize = 2 * 1024 * 1024;
const IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    path: String,
    #[serde(default, deserialize_with = "optional_hash")]
    format: Option<String>,
    #[serde(default, deserialize_with = "optional_number")]
    offset_bytes: Option<u64>,
    #[serde(default, deserialize_with = "optional_hash")]
    if_hash: Option<String>,
    #[serde(default, deserialize_with = "optional_number")]
    timeout_ms: Option<u64>,
    #[serde(default)]
    start: Option<u64>,
    #[serde(default)]
    lines: Option<u64>,
    #[serde(default, deserialize_with = "optional_size")]
    max_bytes: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    path: String,
    content: String,
    #[serde(default, deserialize_with = "optional_hash")]
    if_hash: Option<String>,
    #[serde(default)]
    create: bool,
    #[serde(default)]
    parents: bool,
    #[serde(default, deserialize_with = "nonnull_mode")]
    mode: Option<String>,
    #[serde(default, deserialize_with = "optional_number")]
    timeout_ms: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    path: String,
    #[serde(default, deserialize_with = "optional_hash")]
    if_hash: Option<String>,
    edits: Vec<Edit>,
    #[serde(default, deserialize_with = "optional_number")]
    timeout_ms: Option<u64>,
}
pub(super) fn optional_number<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<u64>, D::Error> {
    u64::deserialize(d).map(Some)
}
pub(super) fn optional_hash<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}
fn nonnull_mode<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}
fn optional_size<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<usize>, D::Error> {
    usize::deserialize(d).map(Some)
}
fn hash(s: &str) -> Result<(), Error> {
    crate::domain::Sha256::new(s.to_string())
        .map(|_| ())
        .map_err(|e| {
            Error::new("CONFIG_INVALID", e.to_string())
                .with_recovery(crate::domain::Recovery::invalid())
        })
}
fn parse<T: for<'a> Deserialize<'a>>(s: &str) -> Result<T, Error> {
    serde_json::from_str(s).map_err(|e| {
        Error::new("CONFIG_INVALID", e.to_string())
            .with_recovery(crate::domain::Recovery::invalid())
    })
}
fn path(s: &str) -> Result<(), Error> {
    super::backend::validate_remote_path(s).map_err(|e| {
        Error::new("CONFIG_INVALID", e.to_string())
            .with_recovery(crate::domain::Recovery::invalid())
    })
}
pub(super) fn execute_simple(
    helper: &Helper<'_>,
    host: &str,
    operation: &str,
    raw: &str,
) -> Result<Value, Error> {
    let result = (|| {
        let requested: Option<Read> = (operation == "fs.read").then(|| parse(raw)).transpose()?;
        let (payload, cap, requested_path, requested_timeout) = (|| -> Result<_, Error> {
            let (payload, cap, requested_timeout) = match operation {
                "fs.read" => {
                    let p = requested.as_ref().ok_or_else(bad_answer)?;
                    path(&p.path)?;
                    let (payload, cap) = read_payload(p)?;
                    (payload, cap, p.timeout_ms)
                }
                "fs.write" => {
                    let p: Write = parse(raw)?;
                    path(&p.path)?;
                    if let Some(ref h) = p.if_hash
                        && !h.is_empty()
                    {
                        hash(h)?;
                    }
                    if p.content.len() > IMAGE_MAX_BYTES {
                        return Err(Error::new("FILE_TOO_LARGE", "input exceeds 8 MiB"));
                    }
                    if p.mode
                        .as_deref()
                        .is_some_and(|m| !super::ops::is_octal_mode(m))
                    {
                        return Err(Error::new("CONFIG_INVALID", "invalid octal mode"));
                    }
                    let expected = edit_hash(host, &p.path, p.if_hash.as_deref(), p.create)?;
                    let mut value = json!({
                        "op": "write",
                        "path": p.path,
                        "content": crate::base64::encode(p.content.as_bytes()),
                        "if_hash": expected,
                        "parents": p.parents,
                        "max_bytes": 4096,
                    });
                    if let Some(mode) = p.mode {
                        value["file_mode"] = mode.into();
                    }
                    (value, 4096, p.timeout_ms)
                }
                "fs.patch" => {
                    let p: Patch = parse(raw)?;
                    path(&p.path)?;
                    if p.edits.is_empty() {
                        return Err(Error::new("CONFIG_INVALID", "patch requires edits"));
                    }
                    if let Some(ref h) = p.if_hash
                        && !h.is_empty()
                    {
                        hash(h)?;
                    }
                    super::input::validate_edits(&p.edits)?;
                    let expected = edit_hash(host, &p.path, p.if_hash.as_deref(), false)?;
                    (
                        json!({
                            "op": "patch",
                            "path": p.path,
                            "if_hash": expected,
                            "edits": p.edits,
                            "max_bytes": 4096,
                        }),
                        4096,
                        p.timeout_ms,
                    )
                }
                _ => {
                    return Err(Error::new(
                        "USAGE_ERROR",
                        "unknown structured file operation",
                    ));
                }
            };
            let requested_path = payload["path"].as_str().ok_or_else(bad_answer)?.to_string();
            let payload =
                serde_json::to_vec(&payload).map_err(|e| Error::new("INTERNAL", e.to_string()))?;
            if payload.len() > 12 * 1024 * 1024 {
                return Err(Error::new(
                    "FILE_TOO_LARGE",
                    "encoded file request exceeds 12 MiB",
                ));
            }
            Ok((payload, cap, requested_path, requested_timeout))
        })()
        .map_err(|e| e.with_recovery(crate::domain::Recovery::invalid()))?;
        let timeout = requested_timeout
            .filter(|n| *n != 0)
            .unwrap_or_else(|| if operation == "fs.read" { 60000 } else { 30000 });
        let budget = requested.as_ref().map_or_else(
            || super::backend::output_budget(cap),
            |read| read_budget(read, cap),
        );
        let bytes = helper.file_call(&payload, Duration::from_millis(timeout), budget)?;
        if let Some(requested) = requested {
            let answer: Value = serde_json::from_slice(&bytes).map_err(|_| bad_answer())?;
            if answer.get("error").is_some() {
                return Err(refusal(
                    serde_json::from_value(answer).map_err(|_| bad_answer())?,
                ));
            }
            validate_read(answer, &requested, cap)
        } else {
            let answer: super::backend::Answer<WriteResult> =
                serde_json::from_slice(&bytes).map_err(|_| bad_answer())?;
            match answer {
                super::backend::Answer::Done(p) => {
                    super::ops::observe_write(host, &requested_path, &p);
                    Ok(
                        json!({"path":p.path,"sha256":p.sha256,"bytes":p.bytes,"mutation":"applied"}),
                    )
                }
                super::backend::Answer::Refused(e) => Err(refusal(e)),
            }
        }
    })();
    result.map_err(|mut error: Error| {
        if operation == "fs.read" {
            error.mutation = None;
            if error.code == "UNSUPPORTED_MEDIA" {
                error.recovery = crate::domain::Recovery::inspect(
                    crate::domain::Phase::Execution,
                    crate::domain::Submission::Confirmed,
                );
            } else if error.recovery.submission() != "not_submitted" {
                error.recovery = crate::domain::Recovery::observe(
                    crate::domain::Phase::Observation,
                    if error.recovery.submission() == "confirmed" {
                        crate::domain::Submission::Confirmed
                    } else {
                        crate::domain::Submission::MayHaveSubmitted
                    },
                );
            }
        }
        error
    })
}

fn read_budget(read: &Read, image_cap: usize) -> usize {
    let text = super::backend::output_budget(read.max_bytes.unwrap_or(8192));
    // A larger encoded reply uses the existing JSON file transport when it
    // exceeds the RH02 frame budget.
    let image = image_cap.div_ceil(3) * 4 + 64 * 1024;
    match read.format.as_deref() {
        Some("image") => image,
        Some("auto") => image.max(text),
        _ => text,
    }
}
fn invalid_read(message: &str) -> Error {
    Error::new("CONFIG_INVALID", message).with_recovery(crate::domain::Recovery::invalid())
}

/// Builds the one helper request for a read and returns its byte ceiling.
pub(super) fn validate_read_params(raw: &str) -> Result<(), Error> {
    let input = parse(raw)?;
    read_payload(&input).map(|_| ())
}

fn read_payload(p: &Read) -> Result<(Value, usize), Error> {
    let format = p.format.as_deref().unwrap_or("text");
    if !matches!(format, "text" | "auto" | "image") {
        return Err(invalid_read("format must be text, auto, or image"));
    }
    if p.start == Some(0) || p.lines == Some(0) {
        return Err(invalid_read("read line bounds must be positive"));
    }
    let cap = p.max_bytes.unwrap_or(if format == "text" {
        8192
    } else {
        IMAGE_DEFAULT_BYTES
    });
    if cap == 0 || cap > IMAGE_MAX_BYTES {
        return Err(invalid_read("read byte bound is outside 1..=8388608"));
    }
    // `auto` lets the helper choose text (8 KiB) or image (2 MiB) defaults when
    // the caller did not name a bound. Explicit bounds still travel.
    let auto_default = format == "auto" && p.max_bytes.is_none();
    if let Some(ref hash) = p.if_hash {
        hash_value(hash)?;
    }
    if format == "image" {
        if p.start.is_some() || p.lines.is_some() || p.offset_bytes.is_some() || p.if_hash.is_some()
        {
            return Err(invalid_read(
                "image reads do not accept start, lines, offset_bytes, or if_hash",
            ));
        }
        return Ok((
            json!({"op":"read","path":&p.path,"format":"image","max_bytes":cap}),
            cap,
        ));
    }
    if let Some(offset) = p.offset_bytes {
        if p.start.is_some() || p.lines.is_some() || cap < 4 {
            return Err(invalid_read("byte and line ranges are exclusive"));
        }
        let mut value = json!({"op":"read","path":&p.path,"offset_bytes":offset});
        if !auto_default {
            value["max_bytes"] = json!(cap);
        }
        if format == "auto" {
            // Keep the marker so an image with a byte range is refused instead
            // of being silently treated as text.
            value["format"] = json!("auto");
        }
        if let Some(ref hash) = p.if_hash {
            value["if_hash"] = json!(hash);
        }
        return Ok((value, cap));
    }
    if p.if_hash.is_some() {
        return Err(invalid_read("hash guard requires byte paging"));
    }
    let start = p.start.unwrap_or(1);
    let lines = p.lines.unwrap_or(200);
    let mut value = json!({"op":"read","path":&p.path,"start":start,"lines":lines,"max_bytes":cap,"with_coverage":true});
    if auto_default && let Some(object) = value.as_object_mut() {
        object.remove("max_bytes");
    }
    if format == "auto" {
        value["format"] = json!("auto");
        // Defaults are not a caller-requested window: omit them so an image
        // can be returned whole instead of being refused as a mixed read.
        if p.start.is_none()
            && p.lines.is_none()
            && let Some(object) = value.as_object_mut()
        {
            object.remove("start");
            object.remove("lines");
        }
    }
    Ok((value, cap))
}

fn hash_value(value: &str) -> Result<(), Error> {
    hash(value)
}

fn validate_read(answer: Value, requested: &Read, cap: usize) -> Result<Value, Error> {
    let format = requested.format.as_deref().unwrap_or("text");
    if answer["kind"] == "image" {
        // Only an unmixed auto/image request may receive image bytes.
        if format == "text"
            || requested.start.is_some()
            || requested.lines.is_some()
            || requested.offset_bytes.is_some()
        {
            return Err(bad_answer());
        }
        return super::image::validate(answer, &requested.path, cap);
    }
    if format == "image" {
        return Err(bad_answer());
    }
    if requested
        .offset_bytes
        .is_some_and(|n| answer["coverage"]["from"].as_u64() != Some(n))
    {
        return Err(bad_answer());
    }
    let window = requested
        .offset_bytes
        .is_none()
        .then_some((requested.start.unwrap_or(1), requested.lines.unwrap_or(200)));
    super::page::validate(
        answer,
        &requested.path,
        requested.max_bytes.unwrap_or(8192),
        window,
    )
}

pub(super) fn bad_answer() -> Error {
    Error::new("PROTOCOL_ERROR", "invalid native file answer")
        .with_mutation(crate::domain::MutationEvidence::Unknown)
}
pub(super) fn refusal(e: super::backend::HelperRefusal) -> Error {
    let Some(code) = super::backend::known_refusal_code(&e.error) else {
        return bad_answer();
    };
    let Some(mutation) = e
        .mutation
        .as_deref()
        .and_then(crate::domain::MutationEvidence::parse)
    else {
        return bad_answer();
    };
    Error::new(code, e.message())
        .with_mutation(mutation)
        .with_recovery(crate::domain::Recovery::inspect(
            crate::domain::Phase::Operation,
            crate::domain::Submission::Confirmed,
        ))
}

/// A partial journal survives a failed operation and must reach every delivery.
pub struct RequestOutcome {
    pub data: Value,
    pub error: Option<Error>,
}
impl RequestOutcome {
    pub fn envelope(self, operation: &str, host: &str) -> Value {
        let error = self.error.map(|mut e| {
            if (matches!(operation, "fs.write" | "fs.patch")
                || operation.starts_with("fs.changeset."))
                && e.mutation.is_none()
            {
                e.mutation = Some(crate::domain::MutationEvidence::NotApplied);
            }
            let mut value = json!({"code":e.code,"message":e.message,"retryable":e.retryable,"recovery":crate::wire::recovery(e.recovery)});
            if let Some(m) = e.mutation {
                value["mutation"] = m.as_str().into();
            }
            value
        });
        json!({"schema_version":crate::SCHEMA_VERSION,"operation":operation,"host":host,"ok":error.is_none(),"data":self.data,"error":error})
    }
    pub fn done(data: Value) -> Self {
        Self { data, error: None }
    }
    pub fn failed(error: Error) -> Self {
        Self {
            data: Value::Null,
            error: Some(error),
        }
    }
}
pub fn execute_params(
    client: &Client,
    host: &str,
    operation: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&crate::domain::BootId>,
    default_excludes: Option<bool>,
) -> RequestOutcome {
    let helper = Helper::new(client, host)
        .with_cancellation(cancelled)
        .with_boot_guard(guard);
    execute_with(&helper, host, operation, raw, default_excludes)
}

pub(crate) fn execute_with(
    helper: &Helper<'_>,
    host: &str,
    operation: &str,
    raw: &str,
    default_excludes: Option<bool>,
) -> RequestOutcome {
    if let Err(error) = super::policy::check_policy(host, operation, raw) {
        return RequestOutcome::failed(error);
    }
    let mut outcome = if operation == "fs.changeset.list" {
        match crate::helper::registry::execute(helper, operation, raw) {
            Ok(data) => RequestOutcome::done(data),
            Err(e) => RequestOutcome::failed(e),
        }
    } else if operation.starts_with("fs.changeset.") {
        super::changes::execute(helper, operation, raw)
    } else if matches!(operation, "fs.search" | "fs.find") {
        super::collection::execute(helper, operation, raw, default_excludes)
    } else if operation == "fs.read_many" {
        super::inspect::execute(helper, host, raw)
    } else {
        match execute_simple(helper, host, operation, raw) {
            Ok(data) => RequestOutcome::done(data),
            Err(e) => RequestOutcome::failed(e),
        }
    };
    if outcome.error.is_none() && matches!(operation, "fs.read" | "fs.read_many" | "fs.search") {
        crate::caller::observe_files(host, &outcome.data);
    }
    if (matches!(operation, "fs.write" | "fs.patch") || operation.starts_with("fs.changeset."))
        && let Some(e) = outcome.error.as_mut()
        && e.mutation.is_none()
    {
        e.mutation = Some(crate::domain::MutationEvidence::NotApplied);
    }
    outcome
}
