//! Observe and reset OpenSSH control evidence.
use super::dto::ConnectionDto;
use crate::audit::Timer;
use crate::domain::BootId;
use crate::remote::{Error, Observation};
use crate::transport::{Client, ConnectionStatus};
use serde_json::Value;

pub(crate) fn observe(
    client: &Client,
    host: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<ConnectionStatus, Error> {
    observe_guarded(client, host, cancelled, None)
}

pub(crate) fn observe_guarded(
    client: &Client,
    host: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&BootId>,
) -> Result<ConnectionStatus, Error> {
    crate::policy::for_host(host)?;
    let observation = Observation::new(client, cancelled);
    observation.check()?;
    if let Some(expected) = guard {
        crate::remote::exec::verify_boot_id(client, host, expected, cancelled)?;
    }
    let status = client.connection_status_observed(host, cancelled);
    observation.check()?;
    Ok(status)
}

pub(crate) fn reset_structured(
    client: &Client,
    host: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&BootId>,
) -> Result<Value, Error> {
    crate::policy::for_host(host)?;
    Observation::new(client, cancelled).check()?;
    let timer = Timer::start("connection.reset", host);
    if let Some(expected) = guard
        && let Err(error) = crate::remote::exec::verify_boot_id(client, host, expected, cancelled)
    {
        timer.failed(error.code);
        return Err(error);
    }
    let reset = client.reset_connection(host);
    if let Some(reason) = &reset.error {
        timer.failed("SSH_CONTROL_FAILED");
        let message = format!("could not stop the shared SSH master: {reason}");
        let data = ConnectionDto::from(&reset.status);
        return serde_json::to_value(super::connection_failure(host, &data, &message))
            .map_err(|e| Error::new("INTERNAL", e.to_string()));
    }
    timer.succeeded("", "stop shared OpenSSH master", None);
    let data = ConnectionDto::from(&reset.status);
    serde_json::to_value(super::connection("connection.reset", host, &data))
        .map_err(|e| Error::new("INTERNAL", e.to_string()))
}
