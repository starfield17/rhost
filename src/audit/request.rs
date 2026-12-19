//! Closed JSON parameters for reading the local audit trail, shared by `request` and MCP.
use super::{dto, trail};
use crate::config;
use crate::domain::Recovery;
use crate::remote::{Error, Observation};
use crate::transport::Client;
use serde::Deserialize;
use serde_json::Value;

const DEFAULT_LIMIT: usize = 20;

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    host: String,
}

pub(crate) fn execute(
    client: &Client,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, Error> {
    let p: Params = serde_json::from_str(raw).map_err(|e| {
        Error::new("CONFIG_INVALID", e.to_string()).with_recovery(Recovery::invalid())
    })?;
    if p.host.contains('\0') {
        return Err(Error::new("CONFIG_INVALID", "invalid audit host filter")
            .with_recovery(Recovery::invalid()));
    }
    Observation::new(client, cancelled).check()?;
    let path = trail::path(&config::v4_state_dir());
    let entries = trail::read_selected(&path, &p.host, p.limit).map_err(|error| {
        Error::new("CONFIG_INVALID", format!("cannot read audit log: {error}"))
            .with_recovery(Recovery::invalid())
    })?;
    serde_json::to_value(dto::audit(&path, &entries))
        .map_err(|e| Error::new("INTERNAL", e.to_string()))
}
