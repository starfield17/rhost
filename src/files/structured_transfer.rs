use super::backend::{Stop, Tools};
use super::{dto, ops};
use crate::audit;
use crate::domain::{BootId, Recovery};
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
    resume: bool,
    #[serde(default)]
    delete: bool,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    checksum: bool,
    #[serde(default)]
    mkdir_parents: bool,
    #[serde(default)]
    excludes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchParams {
    manifest: String,
    #[serde(default, deserialize_with = "super::request::optional_number")]
    timeout_ms: Option<u64>,
}

pub(crate) fn execute(
    client: &Client,
    host: &str,
    operation: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&BootId>,
) -> Result<Value, Error> {
    let invalid = |reason| Error::new("CONFIG_INVALID", reason).with_recovery(Recovery::invalid());
    if operation == "fs.batch" {
        let params: BatchParams = serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
        if params.manifest.trim().is_empty() || params.manifest.contains('\0') {
            return Err(invalid("invalid batch manifest path".into()));
        }
        // Validate manifest and host/entry policy before checking boot guard or SSH.
        let entries = ops::read_manifest(&params.manifest)?;
        let policy = crate::policy::for_host(host)?;
        for entry in &entries {
            if entry.operation == "put" {
                policy.check_operation("fs.put")?;
                policy.check_path(&entry.destination)?;
            } else {
                policy.check_path(&entry.source)?;
            }
        }
        crate::remote::Observation::new(client, cancelled).check()?;
        if let Some(expected) = guard {
            crate::remote::exec::verify_boot_id(client, host, expected, cancelled)?;
        }
        let stop = Stop {
            requested: cancelled,
            signal: &|| None,
        };
        let tools = Tools::default();
        let timeout = params
            .timeout_ms
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis);
        let report = ops::batch(client, &tools, host, &params.manifest, timeout, stop)?;
        for item in &report.items {
            let op = if item.operation == "get" {
                "fs.get"
            } else {
                "fs.put"
            };
            let endpoint = if item.operation == "get" {
                &item.source
            } else {
                &item.destination
            };
            let entry = match (&item.data, &item.error) {
                (Some(_), _) => audit::Entry::completed(
                    op,
                    host,
                    "",
                    &format!("{} {endpoint}", item.operation),
                    None,
                    item.duration_ms,
                ),
                (_, Some(error)) => audit::Entry::refused(op, host, error.code, item.duration_ms),
                _ => continue,
            };
            audit::record(entry);
        }
        return serde_json::to_value(dto::batch(host, &report))
            .map_err(|e| Error::new("INTERNAL", e.to_string()));
    }

    let params: Params = serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
    let is_dir_sync = matches!(operation, "fs.sync" | "fs.mirror");
    let is_file_copy = matches!(operation, "fs.put" | "fs.get");
    if params.src.trim().is_empty()
        || params.dst.trim().is_empty()
        || params.src.contains('\0')
        || params.dst.contains('\0')
        || !is_dir_sync && (params.delete || params.dry_run || !params.excludes.is_empty())
        || !is_file_copy && params.resume
        || operation != "fs.put" && params.mkdir_parents
        || params
            .excludes
            .iter()
            .any(|pattern| pattern.is_empty() || pattern.contains('\0'))
    {
        return Err(invalid("invalid transfer paths or action options".into()));
    }
    let remote_target = match operation {
        "fs.put" | "fs.sync" => &params.dst,
        "fs.get" | "fs.mirror" => &params.src,
        _ => return Err(invalid("unknown transfer operation".into())),
    };
    crate::policy::check_file(host, operation, remote_target)?;
    crate::remote::Observation::new(client, cancelled).check()?;
    if let Some(expected) = guard {
        crate::remote::exec::verify_boot_id(client, host, expected, cancelled)?;
    }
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
                    resume: params.resume,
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
                    resume: params.resume,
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
                    excludes: &params.excludes,
                    timeout,
                },
                stop,
            )?;
            serde_json::to_value(dto::sync("fs.sync", host, &report))
        }
        "fs.mirror" => {
            let report = ops::mirror(
                client,
                &tools,
                &ops::SyncOptions {
                    host,
                    source: &params.src,
                    destination: &params.dst,
                    delete: params.delete,
                    dry_run: params.dry_run,
                    checksum: params.checksum,
                    excludes: &params.excludes,
                    timeout,
                },
                stop,
            )?;
            serde_json::to_value(dto::sync("fs.mirror", host, &report))
        }
        _ => return Err(invalid("unknown transfer operation".into())),
    };
    result.map_err(|e| Error::new("INTERNAL", e.to_string()))
}
