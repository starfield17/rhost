use crate::domain::{BootId, Recovery};
use crate::remote::{Error, Observation, exec};
use crate::transport::Client;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    command: String,
    #[serde(default, deserialize_with = "super::input::present")]
    cwd: Option<String>,
    #[serde(default, deserialize_with = "super::input::present")]
    timeout_ms: Option<u64>,
    #[serde(default, deserialize_with = "exec::unique_environment")]
    env: BTreeMap<String, String>,
}

pub(super) fn execute(
    client: &Client,
    host: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&BootId>,
) -> Result<Value, Error> {
    let invalid = |reason| Error::new("CONFIG_INVALID", reason).with_recovery(Recovery::invalid());
    let p: Params = serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
    if p.command.contains('\0')
        || p.command.trim().is_empty()
        || p.cwd.as_ref().is_some_and(|s| s.contains('\0'))
        || p.env
            .iter()
            .any(|(key, value)| !crate::shell::is_valid_env_key(key) || value.contains('\0'))
    {
        return Err(invalid(
            "invalid foreground command, cwd or environment".into(),
        ));
    }
    crate::policy::check_exec(host, p.cwd.as_deref(), &p.command)?;
    Observation::new(client, cancelled).check()?;
    let env: Vec<_> = p.env.into_iter().collect();
    let request = exec::Request {
        host,
        command: &p.command,
        cwd: p.cwd.as_deref(),
        env: &env,
        timeout: p.timeout_ms.filter(|ms| *ms > 0).map(Duration::from_millis),
        capture: Some(exec::DEFAULT_JSON_CAPTURE),
        fresh: false,
    };
    let result = exec::execute_structured(client, &request, cancelled, guard)
        .map_err(|e| Error::new(e.code(), e.to_string()).with_recovery(Recovery::invalid()))?;
    serde_json::to_value(crate::wire::exec(host, &result))
        .map_err(|e| Error::new("INTERNAL", e.to_string()))
}
