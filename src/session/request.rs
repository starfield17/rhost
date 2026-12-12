//! Closed JSON parameters become the same operation used by the CLI adapter.
use super::application::{
    CREATE_TIMEOUT, EXEC_TIMEOUT, LIST_TIMEOUT, READ_TIMEOUT, RECOVER_TIMEOUT, Request,
};
use crate::remote::Error;
use serde::{Deserialize, de::DeserializeOwned};
use std::time::Duration;

fn parse<T: DeserializeOwned>(raw: &str) -> Result<T, Error> {
    serde_json::from_str(raw).map_err(|e| Error::new("CONFIG_INVALID", e.to_string()))
}
pub(crate) fn timeout(ms: u64, seconds: u64) -> Result<Duration, Error> {
    if ms > 9_223_372_036_854 {
        return Err(Error::new(
            "CONFIG_INVALID",
            "timeout exceeds duration range",
        ));
    }
    Ok(if ms == 0 {
        Duration::from_secs(seconds)
    } else {
        Duration::from_millis(ms)
    })
}
fn optional<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
fn boolean<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(d).map(Some)
}
fn text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    #[serde(default)]
    name: String,
    #[serde(default)]
    cwd: String,
    #[serde(default = "shell")]
    shell: String,
    #[serde(default)]
    timeout_ms: u64,
}
fn shell() -> String {
    "bash".into()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    timeout_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exec {
    #[serde(default = "exec_page")]
    max_bytes: usize,
    session: String,
    command: String,
    #[serde(default)]
    timeout_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
    #[serde(default, deserialize_with = "text")]
    if_cursor: Option<String>,
    #[serde(default, deserialize_with = "text")]
    if_screen: Option<String>,
    #[serde(default, deserialize_with = "text")]
    if_tail_contains: Option<String>,
    session: String,
    #[serde(default, deserialize_with = "text")]
    data: Option<String>,
    #[serde(default, deserialize_with = "text")]
    key: Option<String>,
    #[serde(default, deserialize_with = "boolean")]
    enter: Option<bool>,
}
#[derive(Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Raw,
    Screen,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Since {
    Number(u64),
    Last(Last),
}
#[derive(Deserialize)]
enum Last {
    #[serde(rename = "last")]
    Last,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    #[serde(default, deserialize_with = "text")]
    contains: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    until: Option<u64>,
    session: String,
    #[serde(default)]
    mode: Mode,
    #[serde(default, deserialize_with = "optional")]
    since: Option<Since>,
    #[serde(default, deserialize_with = "optional")]
    tail: Option<u64>,
    #[serde(default, deserialize_with = "optional")]
    max_bytes: Option<usize>,
    #[serde(default)]
    timeout_ms: u64,
}
fn exec_page() -> usize {
    4096
}
fn page(mode: Mode) -> usize {
    match mode {
        Mode::Raw => exec_page(),
        Mode::Screen => crate::session::DEFAULT_SCREEN_READ_BYTES,
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recover {
    session: String,
    #[serde(default)]
    timeout_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Close {
    session: String,
}

pub(crate) fn prepare(operation: &str, raw: &str) -> Result<Request, Error> {
    let request = match operation {
        "session.create" => {
            let p: Create = parse(raw)?;
            Request::Create {
                name: p.name,
                cwd: p.cwd,
                shell: p.shell,
                timeout: timeout(p.timeout_ms, CREATE_TIMEOUT.as_secs())?,
            }
        }
        "session.list" => {
            let p: List = parse(raw)?;
            Request::List {
                timeout: timeout(p.timeout_ms, LIST_TIMEOUT.as_secs())?,
            }
        }
        "session.exec" => {
            let p: Exec = parse(raw)?;
            Request::Exec {
                max_bytes: p.max_bytes,
                session: p.session,
                command: p.command,
                timeout: timeout(p.timeout_ms, EXEC_TIMEOUT.as_secs())?,
            }
        }
        "session.send" => {
            let p: Send = parse(raw)?;
            if p.data.is_some() == p.key.is_some() || p.key.is_some() && p.enter.is_some() {
                return Err(Error::new(
                    "CONFIG_INVALID",
                    "provide data with optional enter, or one key",
                ));
            }
            Request::Send {
                session: p.session,
                data: p.data,
                key: p.key,
                enter: p.enter.unwrap_or(false),
                guard: super::Guard {
                    cursor: p.if_cursor,
                    screen: p.if_screen,
                    tail: p.if_tail_contains,
                },
            }
        }
        "session.read" => {
            let p: Read = parse(raw)?;
            if p.since.is_some() && p.tail.is_some() {
                return Err(Error::new(
                    "CONFIG_INVALID",
                    "since and tail are mutually exclusive",
                ));
            }
            let offset = match (p.since, p.tail) {
                (Some(Since::Number(value)), None) => Some(super::ReadOffset::Since(value)),
                (Some(Since::Last(Last::Last)), None) => Some(super::ReadOffset::Last),
                (None, Some(tail)) => Some(super::ReadOffset::Tail(tail)),
                (None, None) => None,
                _ => unreachable!("since and tail were checked above"),
            };
            let mode = match p.mode {
                Mode::Raw => super::ReadMode::Raw,
                Mode::Screen => super::ReadMode::Screen,
            };
            let max_bytes = p.max_bytes.unwrap_or_else(|| page(p.mode));
            Request::Read {
                until: p.until,
                contains: p.contains,
                session: p.session,
                mode,
                offset,
                max_bytes,
                timeout: timeout(p.timeout_ms, READ_TIMEOUT.as_secs())?,
            }
        }
        "session.recover" => {
            let p: Recover = parse(raw)?;
            Request::Recover {
                session: p.session,
                timeout: timeout(p.timeout_ms, RECOVER_TIMEOUT.as_secs())?,
            }
        }
        "session.close" => {
            let p: Close = parse(raw)?;
            Request::Close { session: p.session }
        }
        _ => return Err(Error::new("USAGE_ERROR", "unknown session operation")),
    };
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{ReadMode, ReadOffset};

    fn read(raw: &str) -> Result<Request, Error> {
        prepare("session.read", raw)
    }

    fn fields(request: &Request) -> (ReadMode, Option<ReadOffset>, usize) {
        match request {
            Request::Read {
                mode,
                offset,
                max_bytes,
                ..
            } => (*mode, *offset, *max_bytes),
            _ => panic!("not a read request"),
        }
    }

    #[test]
    fn since_accepts_last_and_modes_get_their_own_default_budget() {
        let (mode, offset, max) = fields(
            &read(r#"{"session":"work","since":"last"}"#).unwrap_or_else(|e| panic!("{e:?}")),
        );
        assert_eq!(mode, ReadMode::Raw);
        assert_eq!(offset, Some(ReadOffset::Last));
        assert_eq!(max, 4096);

        let (mode, offset, max) = fields(
            &read(r#"{"session":"work","mode":"screen"}"#).unwrap_or_else(|e| panic!("{e:?}")),
        );
        assert_eq!(mode, ReadMode::Screen);
        assert_eq!(offset, None);
        assert_eq!(max, crate::session::DEFAULT_SCREEN_READ_BYTES);

        let (_, offset, _) =
            fields(&read(r#"{"session":"work","since":7}"#).unwrap_or_else(|e| panic!("{e:?}")));
        assert_eq!(offset, Some(ReadOffset::Since(7)));
    }

    #[test]
    fn screen_rejects_cursors_and_each_mode_has_its_ceiling() {
        for raw in [
            r#"{"session":"work","mode":"screen","since":"last"}"#,
            r#"{"session":"work","mode":"screen","since":0}"#,
            r#"{"session":"work","mode":"screen","tail":4}"#,
            r#"{"session":"work","mode":"screen","until":4}"#,
            r#"{"session":"work","mode":"raw","max_bytes":262145}"#,
        ] {
            let Err(error) = read(raw).and_then(|request| request.validate()) else {
                panic!("{raw} was accepted");
            };
            assert_eq!(error.code, "CONFIG_INVALID", "{raw}");
        }
        let request = read(r#"{"session":"work","mode":"screen","max_bytes":1048576}"#)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert!(request.validate().is_ok());
    }

    #[test]
    fn a_cursor_and_tail_stay_mutually_exclusive_in_json() {
        let Err(error) = read(r#"{"session":"work","since":0,"tail":4}"#) else {
            panic!("since and tail were both accepted");
        };
        assert_eq!(error.code, "CONFIG_INVALID");
        assert!(read(r#"{"session":"work","mode":"tty"}"#).is_err());
    }
}
