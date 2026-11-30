use crate::remote::Error;
use serde_json::Value;

pub(super) fn check_policy(host: &str, operation: &str, raw: &str) -> Result<(), Error> {
    let policy = crate::policy::for_host(host)?;
    policy.check_operation(operation)?;
    let path_fields = matches!(
        operation,
        "fs.read"
            | "fs.write"
            | "fs.patch"
            | "fs.search"
            | "fs.find"
            | "fs.read_many"
            | "fs.changeset.apply"
    );

    if !path_fields {
        return Ok(());
    }
    let value: Value = serde_json::from_str(raw).map_err(|e| {
        Error::new("CONFIG_INVALID", e.to_string())
            .with_recovery(crate::domain::Recovery::invalid())
    })?;
    let paths = match operation {
        "fs.read_many" => value["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect(),
        "fs.changeset.apply" => value["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|change| change["path"].as_str())
            .collect(),
        "fs.find" | "fs.search" => value["root"].as_str().into_iter().collect(),
        _ => value["path"].as_str().into_iter().collect::<Vec<_>>(),
    };
    for path in paths {
        policy.check_path(path)?;
    }
    Ok(())
}
