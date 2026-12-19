//! Closed JSON parameters for tunnel operations, shared by `request` and MCP.
use super::{Fault, dto};
use crate::audit::Timer;
use crate::domain::{BootId, Recovery};
use crate::remote::{Error, Observation};
use crate::transport::Client;
use serde::Deserialize;
use serde_json::Value;

const DEFAULT_KIND: &str = "local";
const DEFAULT_LISTEN: &str = "localhost:8080";
const DEFAULT_MODE: &str = "ssh";

fn default_kind() -> String {
    DEFAULT_KIND.into()
}
fn default_listen() -> String {
    DEFAULT_LISTEN.into()
}
fn default_mode() -> String {
    DEFAULT_MODE.into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenParams {
    #[serde(default = "default_kind")]
    kind: String,
    #[serde(default = "default_listen")]
    listen: String,
    #[serde(default)]
    destination: String,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default)]
    allow_exposure: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseParams {
    tunnel_id: String,
}

fn fault_error(fault: Fault) -> Error {
    match fault {
        Fault::Invalid(message) => {
            Error::new("CONFIG_INVALID", message).with_recovery(Recovery::invalid())
        }
        Fault::NotFound(message) => Error::new("TUNNEL_NOT_FOUND", message),
        Fault::Transport(message) => Error::new("TUNNEL_FAILED", message).retryable(),
        Fault::Uncertain(message) => Error::new("TUNNEL_FAILED", message),
    }
}

fn invalid(error: impl std::fmt::Display) -> Error {
    Error::new("CONFIG_INVALID", error.to_string()).with_recovery(Recovery::invalid())
}

pub(crate) fn execute(
    client: &Client,
    operation: &str,
    host: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&BootId>,
) -> Result<Value, Error> {
    match operation {
        "tunnel.open" => {
            let p: OpenParams = serde_json::from_str(raw).map_err(invalid)?;
            crate::policy::for_host(host)?;
            Observation::new(client, cancelled).check()?;
            let timer = Timer::start("tunnel.open", host);
            let request = match super::Request::new(
                host,
                &p.kind,
                &p.listen,
                &p.destination,
                p.allow_exposure,
            )
            .and_then(|request| request.with_mode(&p.mode))
            {
                Ok(request) => request,
                Err(fault) => {
                    let error = fault_error(fault);
                    timer.failed(error.code);
                    return Err(error);
                }
            };
            if let Some(expected) = guard
                && let Err(error) =
                    crate::remote::exec::verify_boot_id(client, host, expected, cancelled)
            {
                timer.failed(error.code);
                return Err(error);
            }
            match super::open(client, &request) {
                Ok(opened) => {
                    timer.succeeded(
                        "",
                        &format!("{} {} -> {}", p.kind, p.listen, p.destination),
                        None,
                    );
                    serde_json::to_value(dto::tunnel("tunnel.open", host, &opened))
                        .map_err(|e| Error::new("INTERNAL", e.to_string()))
                }
                Err(fault) => {
                    let error = fault_error(fault);
                    timer.failed(error.code);
                    Err(error)
                }
            }
        }
        "tunnel.list" => {
            let _: EmptyParams = serde_json::from_str(raw).map_err(invalid)?;
            crate::policy::for_host("")?;
            Observation::new(client, cancelled).check()?;
            let rows = super::list(client).map_err(fault_error)?;
            serde_json::to_value(dto::tunnels(&rows))
                .map_err(|e| Error::new("INTERNAL", e.to_string()))
        }
        "tunnel.close" => {
            let p: CloseParams = serde_json::from_str(raw).map_err(invalid)?;
            crate::policy::for_host("")?;
            Observation::new(client, cancelled).check()?;
            let timer = Timer::start("tunnel.close", "");
            match super::close(client, &p.tunnel_id) {
                Ok(closed) => {
                    timer.succeeded("", &closed, None);
                    serde_json::to_value(dto::tunnel_closed(&closed))
                        .map_err(|e| Error::new("INTERNAL", e.to_string()))
                }
                Err(fault) => {
                    let error = fault_error(fault);
                    timer.failed(error.code);
                    Err(error)
                }
            }
        }
        _ => Err(Error::new("USAGE_ERROR", "unknown tunnel operation")),
    }
}
