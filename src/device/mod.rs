//! Device Mode owns tree identity, remote publication and anchored transfers.
pub(crate) mod command;
mod matrix;
mod pull;
mod push;
mod remote;
mod tar;
mod tree;

use crate::{domain::Recovery, remote::Error, transport::Client};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    path::Component,
    time::{Duration, Instant},
};

pub(crate) use matrix::anchored_start;

pub(crate) fn execute(
    client: &Client,
    operation: &str,
    host: &str,
    raw: &str,
    cancelled: &(dyn Fn() -> bool + Sync),
    mcp: bool,
    guard: Option<&crate::domain::BootId>,
) -> Result<Value, Error> {
    match operation {
        "device.push" => push::execute(client, host, parse(raw)?, cancelled, guard),
        "device.pull" => pull::execute(client, host, parse(raw)?, cancelled, guard),
        _ => matrix::execute(client, parse(raw)?, cancelled, mcp),
    }
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn parse<T: DeserializeOwned>(raw: &str) -> Result<T, Error> {
    serde_json::from_str(raw).map_err(invalid)
}

fn invalid(error: impl std::fmt::Display) -> Error {
    Error::new("CONFIG_INVALID", error.to_string()).with_recovery(Recovery::invalid())
}

fn transfer_error(error: impl std::fmt::Display) -> Error {
    Error::new("TRANSFER_FAILED", error.to_string())
}

fn relative(input: &str, allow_parent: bool) -> Result<String, Error> {
    let mut parts = Vec::new();
    if input.is_empty() || input.contains('\0') {
        return Err(invalid("empty or NUL-containing relative path"));
    }
    for part in std::path::Path::new(input).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(value) => parts.push(value.to_string_lossy()),
            Component::ParentDir if allow_parent && !parts.is_empty() => {
                parts.pop();
            }
            _ => return Err(invalid("path must stay inside its anchor")),
        }
    }
    Ok(parts.join("/"))
}

fn host(value: &str) -> Result<(), Error> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        Err(invalid("invalid SSH host"))
    } else {
        Ok(())
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Options {
    dry_run: bool,
    delete: bool,
    checksum: bool,
    timeout_ms: Option<u64>,
}

struct Budget<'a> {
    start: Instant,
    limit: Option<Duration>,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> Budget<'a> {
    fn new(milliseconds: Option<u64>, cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            start: Instant::now(),
            limit: milliseconds.map(Duration::from_millis),
            cancelled,
        }
    }

    fn check(&self) -> Result<(), Error> {
        if (self.cancelled)() {
            return Err(Error::new(
                "REMOTE_COMMAND_CANCELLED",
                "local Device Mode operation cancelled",
            ));
        }
        if self.remaining().is_some_and(|time| time.is_zero()) {
            return Err(Error::new(
                "REMOTE_COMMAND_TIMEOUT",
                "local Device Mode operation timed out",
            ));
        }
        Ok(())
    }

    fn remaining(&self) -> Option<Duration> {
        self.limit
            .map(|duration| duration.saturating_sub(self.start.elapsed()))
    }

    fn elapsed(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}
