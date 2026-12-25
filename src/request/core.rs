//! Composition only: the operation's owner executes and produces its result.
use crate::domain::BootId;
use crate::remote::Error;
use crate::transport::Client;
use serde::Serialize;
use serde_json::Value;
pub(super) fn recognizes(operation: &str) -> bool {
    matches!(
        operation,
        "version"
            | "hosts"
            | "audit"
            | "doctor"
            | "host.brief"
            | "connection.status"
            | "connection.reset"
            | "connection.observe"
            | "connection.wait"
            | "tunnel.open"
            | "tunnel.list"
            | "tunnel.close"
            | "session.create"
            | "session.list"
            | "session.exec"
            | "session.send"
            | "session.read"
            | "session.recover"
            | "session.close"
    )
}
fn json(value: impl Serialize) -> Result<Value, Error> {
    serde_json::to_value(value).map_err(|e| Error::new("INTERNAL", e.to_string()))
}
pub(super) fn execute(
    client: &Client,
    operation: &str,
    host: &str,
    params: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&BootId>,
) -> Result<Value, Error> {
    match operation {
        "version" | "hosts" | "connection.status" | "connection.reset" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Empty {}
            let _: Empty = serde_json::from_str(params)
                .map_err(|e| Error::new("CONFIG_INVALID", e.to_string()))?;
            crate::remote::Observation::new(client, cancelled).check()?;
            match operation {
                "version" => json(crate::wire::version()),
                "hosts" => json(crate::hosts::envelope(&crate::hosts::observe())),
                "connection.status" => {
                    let status =
                        crate::connection::observe_guarded(client, host, cancelled, guard)?;
                    json(crate::connection::connection(
                        "connection.status",
                        host,
                        &crate::connection::ConnectionDto::from(&status),
                    ))
                }
                _ => crate::connection::reset_structured(client, host, cancelled, guard),
            }
        }
        "audit" => crate::audit::execute(client, params, cancelled),
        "tunnel.open" | "tunnel.list" | "tunnel.close" => {
            crate::tunnel::execute(client, operation, host, params, cancelled, guard)
        }
        "connection.observe" | "connection.wait" => {
            let data = crate::connection::boot::execute(
                client,
                host,
                operation,
                params,
                cancelled,
                |fresh, boot, fp, stop| {
                    let helper = crate::helper::Helper::new(fresh, host)
                        .with_cancellation(stop)
                        .with_fingerprint(fp);
                    let id = helper.probe()?;
                    if id["boot_id"] != boot {
                        return Err(Error::new(
                            "CONTEXT_CHANGED",
                            "helper boot identity differs",
                        ));
                    }
                    Ok(())
                },
            )
            .map_err(|mut e| {
                use crate::domain::{Phase, Recovery, Submission};
                if e.recovery.stage() == "unknown" {
                    e.recovery = match e.code {
                        "CONFIG_INVALID" => Recovery::invalid(),
                        "HOST_KEY_FAILED" | "SSH_AUTH_FAILED" => {
                            Recovery::inspect(Phase::Preparation, Submission::NotSubmitted)
                        }
                        _ => Recovery::observe(Phase::Observation, Submission::NotSubmitted),
                    };
                }
                e
            })?;
            if operation == "connection.observe"
                && let Some(expected) = guard
            {
                match data["boot_id"].as_str() {
                    None | Some("unknown") => {
                        return Err(Error::new(
                            "CONTEXT_UNAVAILABLE",
                            "remote boot identity unavailable",
                        )
                        .with_recovery(crate::domain::Recovery::not_dispatched()));
                    }
                    Some(seen) if seen != expected.as_str() => {
                        return Err(
                            Error::new("CONTEXT_CHANGED", "remote boot identity changed")
                                .with_recovery(crate::domain::Recovery::not_dispatched()),
                        );
                    }
                    _ => {}
                }
            }
            Ok(
                serde_json::json!({"operation":operation,"schema_version":crate::SCHEMA_VERSION,"ok":true,"host":host,"data":data,"error":null}),
            )
        }
        "host.brief" => {
            let data = crate::brief::execute_guarded(client, host, params, cancelled, guard)?;
            json(crate::brief::envelope(host, data))
        }
        "doctor" => {
            let options = crate::doctor::prepare(host, params)?;
            let probe = crate::doctor::execute_guarded(client, &options, cancelled, guard)?;
            match &probe.failure {
                Some(outcome) => json(crate::doctor::doctor_failure(&probe.report, outcome)),
                None => json(crate::doctor::doctor(&probe.report)),
            }
        }
        _ => {
            let request = crate::session::prepare(operation, params)?;
            crate::session::execute_guarded(client, host, &request, cancelled, guard)?
                .envelope(host)
                .map_err(|e| Error::new("INTERNAL", e.to_string()))
        }
    }
}
