//! Composition only: the operation's owner executes and produces its result.
use crate::remote::Error;
use crate::transport::Client;
use serde::Serialize;
use serde_json::Value;
pub(super) fn recognizes(operation: &str) -> bool {
    matches!(
        operation,
        "version"
            | "hosts"
            | "doctor"
            | "host.brief"
            | "connection.status"
            | "connection.observe"
            | "connection.wait"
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
) -> Result<Value, Error> {
    match operation {
        "version" | "hosts" | "connection.status" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Empty {}
            let _: Empty = serde_json::from_str(params)
                .map_err(|e| Error::new("CONFIG_INVALID", e.to_string()))?;
            crate::remote::Observation::new(client, cancelled).check()?;
            match operation {
                "version" => json(crate::wire::version()),
                "hosts" => json(crate::hosts::envelope(&crate::hosts::observe())),
                _ => {
                    let status = crate::connection::observe(client, host, cancelled)?;
                    json(crate::connection::connection(
                        "connection.status",
                        host,
                        &crate::connection::ConnectionDto::from(&status),
                    ))
                }
            }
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
            Ok(
                serde_json::json!({"operation":operation,"schema_version":9,"ok":true,"host":host,"data":data,"error":null}),
            )
        }
        "host.brief" => {
            let data = crate::brief::execute(client, host, params, cancelled)?;
            json(crate::brief::envelope(host, data))
        }
        "doctor" => {
            let options = crate::doctor::prepare(host, params)?;
            let probe = crate::doctor::execute(client, &options, cancelled)?;
            match &probe.failure {
                Some(outcome) => json(crate::doctor::doctor_failure(&probe.report, outcome)),
                None => json(crate::doctor::doctor(&probe.report)),
            }
        }
        _ => {
            let request = crate::session::prepare(operation, params)?;
            crate::session::execute(client, host, &request, cancelled)?
                .envelope(host)
                .map_err(|e| Error::new("INTERNAL", e.to_string()))
        }
    }
}
