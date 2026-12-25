//! Recoverable Runs and structured requests; no durable local registry.
mod assist;
mod autopsy;
pub mod command;
mod dto;
#[cfg(test)]
mod dto_tests;
mod ere;
mod follow;
mod logs;
mod matcher;
#[cfg(test)]
mod matcher_tests;
mod request;
#[cfg(test)]
mod request_tests;
mod wait;
use crate::helper::Helper;
use crate::remote::Error;
use crate::transport::Client;
pub use command::{FLAGS, Invocation, parse};
use serde_json::Value;

pub(crate) fn execute_params(
    client: &Client,
    host: &str,
    operation: &str,
    params: &str,
    cancelled: &dyn Fn() -> bool,
    boot_guard: Option<&crate::domain::BootId>,
    pool: Option<&crate::helper::mux::Pool>,
) -> Result<Value, Error> {
    execute_observed(
        Target {
            client,
            host,
            cancelled,
            boot_guard,
            pool,
        },
        operation,
        params,
        &mut None,
    )
}

pub(crate) fn execute_observed(
    target: Target<'_>,
    operation: &str,
    params: &str,
    latest: &mut Option<Value>,
) -> Result<Value, Error> {
    let host = target.host;
    let policy = crate::policy::for_host(host)?;
    policy.check_operation(operation)?;
    if operation == "run.start" {
        let value: serde_json::Value = serde_json::from_str(params).map_err(|e| {
            Error::new("CONFIG_INVALID", e.to_string())
                .with_recovery(crate::domain::Recovery::invalid())
        })?;
        policy.check_path(value["cwd"].as_str().unwrap_or("~"))?;
        let program = &value["program"];
        if let Some(script) = program["script"].as_str() {
            policy.check_command(script)?;
        } else if let Some(argv) = program["argv"].as_array() {
            policy.check_command(
                &argv
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            )?;
        }
    }
    if operation == "run.start"
        && let Some(start_match) = extract_start_match(&target, params)?
    {
        let local_pool = crate::helper::mux::Pool::default();
        let active_pool = target.pool.unwrap_or(&local_pool);
        let pooled_target = Target {
            pool: Some(active_pool),
            ..target
        };
        let started = assist::execute(
            &pooled_target,
            "run.start",
            &start_match.submit_params,
            |resolved| execute_explicit(&pooled_target, "run.start", resolved),
        )?;
        let generation = started["run"]["generation"]
            .as_str()
            .ok_or_else(|| crate::helper::codec::protocol("missing Run generation"))?;
        let run_id = started["run"]["run_id"]
            .as_str()
            .ok_or_else(|| crate::helper::codec::protocol("missing Run id"))?;
        return wait::wait_for_start_match(
            &pooled_target,
            active_pool,
            wait::StartWait {
                generation,
                run_id,
                wait_ms: start_match.wait_ms,
                spec: &start_match.spec,
                ephemeral: start_match.ephemeral,
                initial: &started,
            },
        )
        .map_err(|mut error| {
            *latest = Some(serde_json::json!({"run":started["run"],"stale":true}));
            error.retryable = false;
            error.with_recovery(crate::domain::Recovery::observe(
                crate::domain::Phase::Observation,
                crate::domain::Submission::Confirmed,
            ))
        });
    }
    assist::execute(&target, operation, params, |resolved| {
        execute_explicit(&target, operation, resolved)
    })
}

struct StartMatch {
    submit_params: String,
    wait_ms: u32,
    spec: matcher::MatchSpec,
    ephemeral: bool,
}

fn extract_start_match(target: &Target<'_>, raw: &str) -> Result<Option<StartMatch>, Error> {
    let mut fields = assist::start_fields(raw)?;
    if !fields.contains_key("until_match")
        && !fields.contains_key("match_mode")
        && !fields.contains_key("match_stream")
    {
        return Ok(None);
    }
    assist::validate_start(target, raw)?;
    let pattern: String = fields
        .remove("until_match")
        .ok_or_else(|| matcher::usage("match_mode and match_stream require until_match"))
        .and_then(|v| serde_json::from_str(v.get()).map_err(|e| matcher::usage(e.to_string())))?;
    let mode: Option<String> = fields
        .remove("match_mode")
        .map(|v| serde_json::from_str(v.get()).map_err(|e| matcher::usage(e.to_string())))
        .transpose()?;
    let stream: Option<String> = fields
        .remove("match_stream")
        .map(|v| serde_json::from_str(v.get()).map_err(|e| matcher::usage(e.to_string())))
        .transpose()?;
    let wait_ms: u32 = fields
        .get("wait_ms")
        .map(|v| serde_json::from_str(v.get()).map_err(|e| matcher::usage(e.to_string())))
        .transpose()?
        .unwrap_or(0);
    let ephemeral: bool = fields
        .get("ephemeral")
        .map(|v| serde_json::from_str(v.get()).map_err(|e| matcher::usage(e.to_string())))
        .transpose()?
        .unwrap_or(false);
    let spec = matcher::MatchSpec::parse(&pattern, mode.as_deref(), stream.as_deref())?;
    let zero = serde_json::value::to_raw_value(&0u32)
        .map_err(|e| crate::helper::codec::protocol(&e.to_string()))?;
    fields.insert("wait_ms".to_owned(), zero);
    let submit_params = serde_json::to_string(&fields)
        .map_err(|e| crate::helper::codec::protocol(&e.to_string()))?;
    Ok(Some(StartMatch {
        submit_params,
        wait_ms,
        spec,
        ephemeral,
    }))
}

pub(crate) struct Target<'a> {
    pub client: &'a Client,
    pub host: &'a str,
    pub cancelled: &'a dyn Fn() -> bool,
    pub boot_guard: Option<&'a crate::domain::BootId>,
    pub pool: Option<&'a crate::helper::mux::Pool>,
}

fn execute_explicit(target: &Target<'_>, operation: &str, params: &str) -> Result<Value, Error> {
    let Target {
        client,
        host,
        cancelled,
        boot_guard,
        pool,
    } = *target;
    if matches!(operation, "run.watch" | "run.read" | "run.search") {
        return logs::execute(client, host, operation, params, cancelled, boot_guard, pool)
            .map_err(|mut e| {
                if e.recovery.stage() == "unknown" {
                    e.recovery = crate::domain::Recovery::observe(
                        crate::domain::Phase::Observation,
                        crate::domain::Submission::MayHaveSubmitted,
                    );
                }
                e
            });
    }
    if operation == "run.list" || operation.starts_with("state.") {
        let helper = Helper::new(client, host)
            .with_cancellation(cancelled)
            .with_boot_guard(boot_guard)
            .with_pool(pool);
        return crate::helper::registry::execute(&helper, operation, params);
    }
    let prepared = request::prepare(operation, host, params)?;
    let helper = Helper::new(client, &prepared.host)
        .with_cancellation(cancelled)
        .with_boot_guard(boot_guard);
    let mut binding = crate::helper::Reader::new(&prepared.body.0);
    let expected_generation = if matches!(prepared.kind, 2..=6 | 20..=22 | 26) {
        Some(binding.text()?)
    } else {
        None
    };
    let expected_key = if matches!(prepared.kind, 2 | 3 | 5 | 20..=22 | 26) {
        Some(binding.text()?)
    } else {
        None
    };
    if prepared.kind == 21 {
        let bytes = helper.call(19, crate::helper::Writer(prepared.body.0.clone()), 0)?;
        let mut reader = crate::helper::Reader::new(&bytes);
        let path = reader.text()?;
        reader.done()?;
        crate::policy::for_host(host)?.check_path(&path)?;
    } else if prepared.kind == 26 {
        let policy = crate::policy::for_host(host)?;
        if policy.has_path_rules()
            && let (Some(generation), Some(key)) =
                (expected_generation.as_deref(), expected_key.as_deref())
        {
            let mut cwd_req = crate::helper::Writer::default();
            cwd_req.text(generation)?;
            cwd_req.text(key)?;
            cwd_req.byte(1); // Include lexical cwd and launch-time remote home.
            let bytes = helper.call(19, cwd_req, 0)?;
            let mut reader = crate::helper::Reader::new(&bytes);
            let path = reader.text()?;
            let lexical = reader.text()?;
            let home = reader.text()?;
            reader.done()?;
            policy.check_subtree(&path, &lexical, &home, &binding.text()?)?;
        }
    }
    // Keep the RH01 default start path and its historical key fingerprint.
    let mux = !matches!(prepared.kind, 7 | 8 | 20..=22 | 26)
        && (prepared.kind != 2 || prepared.extended || pool.is_some());
    let reply = if let Some(root) = prepared.lazy {
        helper
            .lazy(prepared.body, prepared.wait_ms, &root)
            .map(|bytes| (Value::Null, bytes))
    } else if let Some(destination) = prepared.destination {
        helper
            .egress(
                prepared.body,
                prepared.wait_ms,
                destination,
                prepared.isolated,
            )
            .map(|bytes| (Value::Null, bytes))
    } else if mux {
        helper
            .mux(
                pool,
                prepared.kind,
                prepared.body,
                prepared.wait_ms,
                |_, _| Err(crate::helper::codec::protocol("unexpected Run event")),
            )
            .map(|bytes| (Value::Null, bytes))
    } else {
        helper.operation(prepared.kind, prepared.body, prepared.wait_ms)
    };
    let (mut identity, bytes) = reply.map_err(|mut error| {
        use crate::domain::{Phase, Recovery, Submission};
        if error.recovery.stage() == "unknown" {
            error.recovery = if prepared.kind == 2 {
                Recovery::same_request(Phase::Submission, Submission::MayHaveSubmitted)
            } else {
                Recovery::observe(Phase::Observation, Submission::MayHaveSubmitted)
            };
        }
        error
    })?;
    let mut data = dto::decode(prepared.kind, &bytes, mux)?;
    if matches!(prepared.kind, 7 | 8) {
        if let Some(map) = identity.as_object_mut() {
            map.remove("boot_id");
        }
        data["helper"] = identity;
    }
    dto::bind(
        prepared.kind,
        &data,
        expected_generation.as_deref(),
        expected_key.as_deref(),
    )?;
    if prepared.kind == 26
        && data["coverage"]["more"] == true
        && let (Some(generation), Some(run_id), Some(next), Some(max_bytes)) = (
            data["generation"].as_str(),
            data["run_id"].as_str(),
            data["coverage"]["next"].as_u64(),
            prepared.diff_max_bytes,
        )
    {
        let mut next_params = serde_json::json!({
            "generation": generation,
            "run_id": run_id,
            "offset_bytes": next,
            "max_bytes": max_bytes,
        });
        if let Some(path) = data["path"].as_str() {
            next_params["path"] = path.into();
        }
        data["coverage"]["next_request"] = serde_json::json!({
            "operation": "run.diff",
            "params": next_params,
        });
    }
    Ok(data)
}

pub(crate) use wait::{Stream, execute as wait};

pub(crate) fn cwd(
    client: &Client,
    host: &str,
    run: &str,
    generation: Option<&str>,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, Error> {
    let mut params = serde_json::json!({"run_id":run,"wait_ms":0,"max_bytes":1});
    if let Some(generation) = generation {
        params["generation"] = generation.into();
    }
    let observation = execute_params(
        client,
        host,
        "run.poll",
        &params.to_string(),
        cancelled,
        None,
        None,
    )?;
    let generation = observation["run"]["generation"]
        .as_str()
        .ok_or_else(|| crate::helper::codec::protocol("missing Run generation"))?;
    let mut writer = crate::helper::Writer::default();
    writer.text(generation)?;
    writer.text(run)?;
    let bytes = Helper::new(client, host)
        .with_cancellation(cancelled)
        .call(19, writer, 0)?;
    let mut reader = crate::helper::Reader::new(&bytes);
    let path = reader.text()?;
    reader.done()?;
    if !path.starts_with('/') || path.contains('\0') {
        return Err(crate::helper::codec::protocol(
            "invalid Run working directory",
        ));
    }
    Ok(path)
}

pub(crate) fn validate_start(client: &Client, host: &str, params: &str) -> Result<(), Error> {
    let target = Target {
        client,
        host,
        cancelled: &|| false,
        boot_guard: None,
        pool: None,
    };
    assist::validate_start(&target, params)
}

pub(crate) fn anchor_params(raw: &str) -> Result<(String, Option<String>, Option<String>), Error> {
    let mut fields = assist::start_fields(raw)?;
    let mut field = |name| {
        fields
            .remove(name)
            .map(|v| {
                serde_json::from_str::<String>(v.get()).map_err(|e| {
                    Error::new("CONFIG_INVALID", e.to_string())
                        .with_recovery(crate::domain::Recovery::invalid())
                })
            })
            .transpose()
    };
    let tree = field("tree")?;
    let subdir = field("subdir")?;
    if tree.is_some() && fields.contains_key("lazy") {
        return Err(Error::new("CONFIG_INVALID", "lazy conflicts with tree"));
    }
    let raw = serde_json::to_string(&fields)
        .map_err(|e| crate::helper::codec::protocol(&e.to_string()))?;
    Ok((raw, tree, subdir))
}
