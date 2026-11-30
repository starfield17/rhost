use super::backend::{Stop, Tools};
use super::{dto, ops};
use crate::domain::Recovery;
use crate::remote::Error;
use crate::transport::Client;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    src: String,
    dst: String,
    #[serde(default, deserialize_with = "super::request::optional_number")]
    timeout_ms: Option<u64>,
    #[serde(default)]
    delete: bool,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    checksum: bool,
    #[serde(default)]
    mkdir_parents: bool,
}

pub(crate) fn execute(
    client: &Client,
    host: &str,
    operation: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, Error> {
    let invalid = |reason| Error::new("CONFIG_INVALID", reason).with_recovery(Recovery::invalid());
    let params: Params = serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
    if params.src.trim().is_empty()
        || params.dst.trim().is_empty()
        || params.src.contains('\0')
        || params.dst.contains('\0')
        || operation != "fs.sync" && (params.delete || params.dry_run)
        || operation != "fs.put" && params.mkdir_parents
    {
        return Err(invalid("invalid transfer paths or action options".into()));
    }
    crate::remote::Observation::new(client, cancelled).check()?;
    let stop = Stop {
        requested: cancelled,
        signal: &|| None,
    };
    let tools = Tools::default();
    let timeout = params
        .timeout_ms
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis);
    let result = match operation {
        "fs.put" => {
            let report = ops::put(
                client,
                &tools,
                &ops::PutOptions {
                    host,
                    local_path: &params.src,
                    remote: &params.dst,
                    timeout,
                    resume: false,
                    checksum: params.checksum,
                    parents: params.mkdir_parents,
                },
                stop,
            )?;
            serde_json::to_value(dto::transfer("fs.put", host, &report))
        }
        "fs.get" => {
            let report = ops::get(
                client,
                &tools,
                &ops::GetOptions {
                    host,
                    remote: &params.src,
                    local_path: &params.dst,
                    timeout,
                    resume: false,
                    checksum: params.checksum,
                },
                stop,
            )?;
            serde_json::to_value(dto::transfer("fs.get", host, &report))
        }
        "fs.sync" => {
            let report = ops::sync(
                client,
                &tools,
                &ops::SyncOptions {
                    host,
                    source: &params.src,
                    destination: &params.dst,
                    delete: params.delete,
                    dry_run: params.dry_run,
                    checksum: params.checksum,
                    excludes: &[],
                    timeout,
                },
                stop,
            )?;
            serde_json::to_value(dto::sync("fs.sync", host, &report))
        }
        _ => return Err(invalid("unknown transfer operation".into())),
    };
    result.map_err(|e| Error::new("INTERNAL", e.to_string()))
}
