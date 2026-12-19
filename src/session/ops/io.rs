//! `io`: inject input into a session's pane, and read its log back.

use super::errors::{helper_failure, is_supported_key, run_helper, session_error};
use super::shared::FIELD_CAPTURE;
use crate::remote::Error;
use crate::remote::Observation;
use crate::session::remote::scripts::ReadOffset as ScriptOffset;
use crate::session::{self, Guard, SendKind, condition};
use crate::shell;
use crate::transport::Client;
use std::time::Duration;

/// Which projection of the pane log a read returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadMode {
    /// Raw log bytes as written by the pane, with explicit cursors.
    Raw,
    /// The rendered pane as tmux currently displays it, with no cursor.
    Screen,
}

/// The cursor a raw read starts from. `Last` is resolved against the local
/// caller ledger before submission, so the remote helper only ever sees a byte
/// offset or a tail count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadOffset {
    Since(u64),
    Tail(u64),
    Last,
}

impl ReadOffset {
    fn script(self) -> ScriptOffset {
        match self {
            Self::Since(value) => ScriptOffset::Since(value),
            Self::Tail(value) => ScriptOffset::Tail(value),
            // Resolved by `read_observed_until`; never reaches the helper.
            Self::Last => ScriptOffset::Since(0),
        }
    }
}

/// What a caller passes to `session send`.
pub struct SendOptions<'a> {
    pub host: &'a str,
    pub session: &'a str,
    /// Exactly one of these is set.
    pub data: Option<&'a str>,
    pub key: Option<&'a str>,
    pub enter: bool,
}

/// Injects raw input or one control key. There is no completion boundary: this is
/// the path for a program that owns the pane.
pub fn send(client: &Client, options: &SendOptions<'_>, timeout: Duration) -> Result<(), Error> {
    send_observed(
        &Observation::new(client, &|| false),
        options,
        timeout,
        &Guard::default(),
    )
    .map(|_| ())
}

pub(in crate::session) fn send_observed(
    observation: &Observation<'_>,
    options: &SendOptions<'_>,
    timeout: Duration,
    guard: &Guard,
) -> Result<Option<serde_json::Value>, Error> {
    // An empty `--data` is not a payload: the reference refuses it rather than
    // pasting nothing and calling that a send.
    let data = options.data.filter(|value| !value.is_empty());
    let key = options.key.filter(|value| !value.is_empty());
    let script = match (data, key) {
        (Some(data), None) => session::send_script(
            options.session,
            if options.enter {
                SendKind::DataEnter
            } else {
                SendKind::Data
            },
            data,
            guard,
        ),
        (None, Some(key)) => {
            if options.enter {
                return Err(Error::new(
                    "CONFIG_INVALID",
                    "provide --data [--enter] or exactly one --key",
                ));
            }
            if !is_supported_key(key) {
                return Err(Error::new(
                    "CONFIG_INVALID",
                    format!("unsupported key {key}"),
                ));
            }
            session::send_script(options.session, SendKind::Key, key, guard)
        }
        _ => {
            return Err(Error::new(
                "CONFIG_INVALID",
                "provide --data [--enter] or exactly one --key",
            ));
        }
    };
    let stdout = run_helper(observation, options.host, &script, timeout, FIELD_CAPTURE)?;
    if let Some(failure) = helper_failure(&stdout) {
        return Err(session_error(failure));
    }
    if stdout.starts_with("RHOST_CONFLICT=") {
        return condition::conflict(&stdout).map(Some);
    }
    if stdout.trim() != "RHOST_OK=sent" {
        return Err(Error::new(
            "SESSION_UNHEALTHY",
            "injected input was not confirmed; inspect the pane before retrying",
        ));
    }
    Ok(None)
}

/// One page of a session's output log, with the cursor that follows it.
#[derive(Debug, Clone)]
pub struct RawRead {
    pub pane: Option<String>,
    pub id: String,
    pub reference: String,
    pub from: u64,
    pub next: u64,
    pub size: u64,
    pub content: String,
}

/// The rendered pane, as tmux currently draws it.
#[derive(Debug, Clone)]
pub struct ScreenRead {
    pub pane: Option<String>,
    pub digest: Option<String>,
    pub id: String,
    pub reference: String,
    pub content: String,
    pub rows: u32,
    pub cols: u32,
    pub truncated: bool,
}

/// A read outcome: the two modes have different shapes because only the raw log
/// has a byte cursor.
#[derive(Debug, Clone)]
pub enum Read {
    Raw(RawRead),
    Screen(ScreenRead),
}

impl Read {
    pub fn content(&self) -> &str {
        match self {
            Self::Raw(value) => &value.content,
            Self::Screen(value) => &value.content,
        }
    }

    pub fn more(&self) -> bool {
        match self {
            Self::Raw(value) => value.next < value.size,
            Self::Screen(_) => false,
        }
    }

    /// Whether the byte bound withheld rendered content. A raw page is
    /// incremental, so its remainder is `more()`, not truncation.
    pub fn truncated(&self) -> bool {
        match self {
            Self::Raw(_) => false,
            Self::Screen(value) => value.truncated,
        }
    }
}

pub fn read(
    client: &Client,
    host: &str,
    reference: &str,
    offset: ReadOffset,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Read, Error> {
    read_observed(
        &Observation::new(client, &|| false),
        host,
        reference,
        offset,
        max_bytes,
        timeout,
    )
}

pub(in crate::session) fn read_observed(
    observation: &Observation<'_>,
    host: &str,
    reference: &str,
    offset: ReadOffset,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Read, Error> {
    read_observed_until(
        observation,
        host,
        reference,
        Some(offset),
        max_bytes,
        timeout,
        None,
    )
}

/// Resolves the caller's `last` cursor against the canonical session id. The
/// reference a caller supplies may be a name, so the id has to be read from the
/// remote record before the local ledger can be consulted.
fn resolve_id(
    observation: &Observation<'_>,
    host: &str,
    reference: &str,
    timeout: Duration,
) -> Result<String, Error> {
    let script = session::resolve_script(reference);
    let stdout = run_helper(observation, host, &script, timeout, FIELD_CAPTURE)?;
    session::parse_resolve(&stdout).map_err(session_error)
}

pub(in crate::session) fn read_observed_until(
    observation: &Observation<'_>,
    host: &str,
    reference: &str,
    offset: Option<ReadOffset>,
    max_bytes: usize,
    timeout: Duration,
    until: Option<u64>,
) -> Result<Read, Error> {
    let mut canonical = None;
    let offset = match offset {
        Some(ReadOffset::Last) => {
            let id = resolve_id(observation, host, reference, timeout)?;
            let from = crate::caller::session_cursor(host, &id);
            canonical = Some(id);
            ReadOffset::Since(from)
        }
        Some(value) => value,
        None => ReadOffset::Since(0),
    };
    if let (ReadOffset::Since(from), Some(end)) = (offset, until)
        && from > end
    {
        return Err(Error::new("CONFIG_INVALID", "reversed output range"));
    }
    let mut script = session::read_script(
        canonical.as_deref().unwrap_or(reference),
        offset.script(),
        max_bytes,
    );
    if let Some(end) = until {
        script = script.replace(
            "size=$((size))\n",
            &format!(
                "size=$((size))\n[ {end} -le \"$size\" ] || {{ echo RHOST_ERR=protocol; exit 0; }}\nsize={end}\n"
            ),
        );
    }
    let stdout = run_helper(observation, host, &script, timeout, FIELD_CAPTURE)?;
    raw_page(&stdout, host, reference, canonical, None)
}

pub(in crate::session) fn wait_contains(
    observation: &Observation<'_>,
    host: &str,
    reference: &str,
    pattern: &str,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Read, Error> {
    let script = session::remote::scripts::read_condition(
        reference,
        ScriptOffset::Tail(max_bytes as u64),
        max_bytes,
        Some((pattern, timeout)),
    );
    let (code, stdout, _) = observation.run(host, &script, timeout, FIELD_CAPTURE)?;
    if code != 0 {
        return Err(session_error(session::HelperFailure::Protocol));
    }
    if stdout.trim() == "RHOST_ERR=timeout" {
        return Err(
            Error::new("REMOTE_COMMAND_TIMEOUT", "terminal pattern did not appear").retryable(),
        );
    }
    raw_page(&stdout, host, reference, None, Some((pattern, max_bytes)))
}

fn raw_page(
    stdout: &str,
    host: &str,
    reference: &str,
    canonical: Option<String>,
    expected: Option<(&str, usize)>,
) -> Result<Read, Error> {
    let (pane, body) = condition::pane(stdout)?;
    let result = session::parse_read(body).map_err(session_error)?;
    if let Some((pattern, max_bytes)) = expected
        && (pane.is_none()
            || result.data.len() > max_bytes
            || result.next != result.size
            || !result
                .data
                .windows(pattern.len())
                .any(|w| w == pattern.as_bytes()))
    {
        return Err(session_error(session::HelperFailure::Protocol));
    }
    if canonical.is_some_and(|id| id != result.id) {
        return Err(session_error(session::HelperFailure::Protocol));
    }
    // A page cut at the byte limit can land mid-rune: hold the partial trailing
    // bytes back and move the cursor with them, so the next read re-delivers them
    // once complete rather than emitting a replacement character rhost invented.
    let mut data = result.data;
    let mut next = result.next;
    if next < result.size {
        let held = shell::incomplete_utf8_suffix(&data);
        if held > 0 {
            data.truncate(data.len() - held);
            next -= held as u64;
        }
    }
    // The ledger is non-authoritative: a failure to persist the observation must
    // not turn a successful read into a remote failure.
    crate::caller::observe_session(host, &result.id, next);
    Ok(Read::Raw(RawRead {
        pane,
        id: result.id,
        reference: reference.to_string(),
        from: result.from,
        next,
        size: result.size,
        content: shell::strip_ansi(&String::from_utf8_lossy(&data)),
    }))
}

/// Captures the rendered pane. There is no cursor here: `mode=screen` is a
/// snapshot, while `mode=raw` is the incremental log.
pub(in crate::session) fn screen_observed(
    observation: &Observation<'_>,
    host: &str,
    reference: &str,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Read, Error> {
    let script = session::read_screen_script(reference, max_bytes);
    let stdout = run_helper(observation, host, &script, timeout, FIELD_CAPTURE)?;
    let (pane, body) = condition::pane(&stdout)?;
    let result = session::parse_screen(body).map_err(session_error)?;
    let digest = condition::digest(pane.as_deref(), &result);
    if result.data.len() > max_bytes || result.rows == 0 || result.cols == 0 {
        return Err(session_error(session::HelperFailure::Protocol));
    }
    let mut data = result.data;
    let mut truncated = result.truncated;
    // The pane text is UTF-8 in practice, but a byte bound can still split a
    // rune. Drop the partial suffix rather than inventing a replacement glyph.
    let held = shell::incomplete_utf8_suffix(&data);
    if held > 0 {
        data.truncate(data.len() - held);
        truncated = true;
    }
    Ok(Read::Screen(ScreenRead {
        pane,
        digest,
        id: result.id,
        reference: reference.to_string(),
        content: shell::strip_ansi(&String::from_utf8_lossy(&data)),
        rows: result.rows,
        cols: result.cols,
        truncated,
    }))
}
