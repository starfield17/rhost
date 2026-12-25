use super::{
    Budget, host, invalid, present, relative,
    remote::{Meta, Reference, Remote, mismatch},
};
use crate::{remote::Error, runs, shell::quote, transport::Client};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, time::Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Matrix {
    hosts: Vec<String>,
    tree: String,
    program: Value,
    #[serde(default, deserialize_with = "present")]
    environment: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    deadline_ms: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    containment: Option<String>,
    #[serde(default, deserialize_with = "present")]
    network: Option<String>,
    #[serde(default, deserialize_with = "present")]
    memory_max_bytes: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    cpu_max_percent: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    pids_max: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    idempotency_tag: Option<String>,
    #[serde(default, deserialize_with = "present")]
    ttl_s: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    subdir: Option<String>,
    #[serde(default, deserialize_with = "present")]
    timeout_ms: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    max_bytes: Option<u32>,
    #[serde(default = "yes")]
    wait: bool,
}

fn yes() -> bool {
    true
}

fn check_launch(policy: &crate::policy::Rule, program: &Value) -> Result<(), Error> {
    policy.check_operation("run.start")?;
    if let Some(script) = program["script"].as_str() {
        policy.check_command(script)?;
    }
    if let Some(argv) = program["argv"].as_array() {
        policy.check_command(
            &argv
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        )?;
    }
    Ok(())
}

pub(crate) fn anchored_start(
    client: &Client,
    target: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&crate::domain::BootId>,
    latest: &mut Option<Value>,
) -> Result<Value, Error> {
    host(target)?;
    let (raw, tree, subdir) = runs::anchor_params(raw)?;
    let reference = Reference::parse(&tree.ok_or_else(|| invalid("subdir requires a tree"))?)?;
    let subdir = subdir
        .as_deref()
        .map(|path| relative(path, false))
        .transpose()?;
    let mut launch: Value = super::parse(&raw)?;
    if launch.get("cwd").is_some() {
        return Err(invalid("cwd and tree are mutually exclusive"));
    }
    let policy = crate::policy::for_host(target)?;
    check_launch(&policy, &launch["program"])?;
    runs::validate_start(client, target, &raw)?;
    let budget = Budget::new(None, cancelled);
    let remote = Remote {
        client,
        host: target,
        budget: &budget,
    };
    let tree = remote.resolve(&reference)?;
    let cwd = cwd(&tree, subdir.as_deref());
    policy.check_path(&cwd)?;
    check_directory(&remote, &cwd)?;
    launch["cwd"] = cwd.into();
    runs::execute_observed(
        runs::Target {
            client,
            host: target,
            cancelled,
            boot_guard: guard,
            pool: None,
        },
        "run.start",
        &launch.to_string(),
        latest,
    )
}

fn cwd(tree: &Meta, subdir: Option<&str>) -> String {
    match subdir {
        Some(rel) if !rel.is_empty() => format!("{}/{rel}", tree.remote_path),
        _ => tree.remote_path.clone(),
    }
}

fn check_directory(remote: &Remote<'_>, cwd: &str) -> Result<(), Error> {
    let command = format!(
        "path={}\n[ \"$(cd -P -- \"$path\" && pwd -P)\" = \"$path\" ]",
        quote(cwd)
    );
    let code = remote.ssh(
        &command,
        crate::transport::StdinSource::Closed,
        &mut crate::transport::Recorder::new(0),
    )?;
    if code != 0 {
        return Err(invalid(
            "Run working directory must exist inside its pushed tree",
        ));
    }
    Ok(())
}

pub(super) fn execute(
    client: &Client,
    matrix: Matrix,
    cancelled: &(dyn Fn() -> bool + Sync),
    mcp: bool,
) -> Result<Value, Error> {
    if !(1..=32).contains(&matrix.hosts.len())
        || matrix.hosts.iter().collect::<BTreeSet<_>>().len() != matrix.hosts.len()
        || matrix
            .max_bytes
            .is_some_and(|n| !(1..=1048576).contains(&n))
        || mcp && matrix.timeout_ms.is_some_and(|n| n > 300_000)
    {
        return Err(invalid(
            "matrix requires 1–32 unique hosts and valid observation limits",
        ));
    }
    let reference = Reference::parse(&matrix.tree)?;
    let subdir = matrix
        .subdir
        .as_deref()
        .map(|path| relative(path, false))
        .transpose()?;
    let policies = matrix
        .hosts
        .iter()
        .map(|target| {
            host(target)?;
            let policy = crate::policy::for_host(target)?;
            check_launch(&policy, &matrix.program)?;
            Ok(policy)
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let mut launch = Map::new();
    launch.insert("program".into(), matrix.program);
    launch.insert("wait_ms".into(), 0.into());
    for (key, value) in [
        ("environment", matrix.environment),
        ("deadline_ms", matrix.deadline_ms.map(Value::from)),
        ("containment", matrix.containment.map(Value::from)),
        ("network", matrix.network.map(Value::from)),
        ("memory_max_bytes", matrix.memory_max_bytes.map(Value::from)),
        ("cpu_max_percent", matrix.cpu_max_percent.map(Value::from)),
        ("pids_max", matrix.pids_max.map(Value::from)),
        ("idempotency_tag", matrix.idempotency_tag.map(Value::from)),
        ("ttl_s", matrix.ttl_s.map(Value::from)),
    ] {
        if let Some(value) = value {
            launch.insert(key.into(), value);
        }
    }
    runs::validate_start(
        client,
        &matrix.hosts[0],
        &Value::Object(launch.clone()).to_string(),
    )?;

    let budget = Budget::new(None, cancelled);
    let metadata = matrix
        .hosts
        .iter()
        .map(|target| {
            Remote {
                client,
                host: target,
                budget: &budget,
            }
            .resolve(&reference)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if metadata
        .iter()
        .any(|meta| meta.tree_hash != metadata[0].tree_hash)
    {
        return Err(mismatch(
            "matrix hosts resolve the named tree to different hashes",
        ));
    }
    let trees = metadata
        .into_iter()
        .zip(matrix.hosts.iter().zip(policies))
        .map(|(meta, (target, policy))| {
            let remote = Remote {
                client,
                host: target,
                budget: &budget,
            };
            let cwd = cwd(&meta, subdir.as_deref());
            policy.check_path(&cwd)?;
            check_directory(&remote, &cwd)?;
            Ok((meta, cwd))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    budget.check()?;
    let mut items = Vec::with_capacity(trees.len());
    for (hosts, trees) in matrix.hosts.chunks(8).zip(trees.chunks(8)) {
        items.extend(std::thread::scope(|scope| {
            let jobs: Vec<_> = hosts.iter().zip(trees).map(|(target, (tree, cwd))| {
                let mut launch = launch.clone();
                launch.insert("cwd".into(), cwd.clone().into());
                (target, tree, scope.spawn(move || runs::execute_params(
                    client, target, "run.start", &Value::Object(launch).to_string(), cancelled, None, None
                )))
            }).collect();
            jobs.into_iter().map(|(target, tree, job)| {
                let mut item = json!({"host":target,"ok":false,"remote_path":tree.remote_path,
                    "tree_hash":tree.tree_hash,"generation":null,"run_id":null,"status":null,"exit_code":null,
                    "signal":null,"stdout":"","stderr":"","stdout_truncated":false,"stderr_truncated":false,"error":null});
                match job.join().map_err(|_| internal()).and_then(|result| result) {
                    Ok(data) => {
                        observe(&mut item, &data);
                        if !matrix.wait {
                            item["ok"] = true.into();
                        }
                    }
                    Err(error) => fail(&mut item, error),
                }
                item
            }).collect::<Vec<_>>()
        }));
    }
    if matrix.wait {
        let start = Instant::now();
        let timeout = matrix.timeout_ms.or(mcp.then_some(300_000));
        for group in items.chunks_mut(8) {
            std::thread::scope(|scope| {
                let jobs: Vec<_> = group.iter_mut().filter(|item| item["run_id"].is_string()).map(|item| {
                    scope.spawn(move || {
                        let target = runs::Target {client, host:item["host"].as_str().unwrap_or_default(), cancelled, boot_guard:None, pool:None};
                        let mut args = json!({"run_id":item["run_id"],"generation":item["generation"],"max_bytes":matrix.max_bytes.unwrap_or(4096)});
                        if let Some(timeout) = timeout {
                            args["timeout_ms"] = timeout.saturating_sub(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)).into();
                        }
                        let mut latest = None;
                        match runs::wait(&target, &args.to_string(), None, None, &mut latest) {
                            Ok(data) => observe(item, &data),
                            Err(error) => {
                                if let Some(data) = latest { observe(item, &data); }
                                fail(item, error);
                            }
                        }
                    })
                }).collect();
                for job in jobs {
                    job.join().map_err(|_| internal())?;
                }
                Ok::<_, Error>(())
            })?;
        }
    }
    let failed = items.iter().filter(|item| item["ok"] != true).count();
    Ok(json!({"hosts":items,"failed":failed}))
}

fn internal() -> Error {
    Error::new("INTERNAL", "matrix Run worker stopped unexpectedly")
}

fn observe(item: &mut Value, data: &Value) {
    let run = &data["run"];
    for field in ["run_id", "generation", "status"] {
        item[field] = run[field].clone();
    }
    item["exit_code"] = run["completion"]["exit_code"].clone();
    item["signal"] = run["completion"]["signal"]
        .as_u64()
        .map(|n| n.to_string())
        .into();
    item["ok"] = (item["exit_code"] == 0).into();
    for (field, truncated) in [
        ("stdout", "stdout_truncated"),
        ("stderr", "stderr_truncated"),
    ] {
        let page = &data[field];
        if let Some(bytes) = page["content_base64"]
            .as_str()
            .and_then(crate::base64::decode)
        {
            item[field] = String::from_utf8_lossy(&bytes).as_ref().into();
        }
        let observed = page["observed_bytes"].as_u64().unwrap_or(0);
        let received = page["next"].as_u64().unwrap_or(0);
        item[truncated] = (observed > received || page["incomplete"] == true).into();
    }
}

fn fail(item: &mut Value, error: Error) {
    item["ok"] = false.into();
    item["error"] = json!({"code":error.code,"message":error.message,
        "retryable":error.retryable,"recovery":crate::wire::recovery(error.recovery)});
}
