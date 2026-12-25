//! Closed public request shapes, parsed before SSH or helper preparation.
use crate::helper::Writer;
use crate::remote::Error;
use serde::Deserialize;
use std::collections::BTreeMap;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Namespace {
    generation: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Argv {
    argv: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shell {
    interpreter: String,
    script: String,
    login: bool,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Program {
    Argv(Argv),
    Shell(Shell),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Environment {
    inherit: bool,
    #[serde(deserialize_with = "crate::remote::exec::unique_environment")]
    values: BTreeMap<String, String>,
}
fn nonnull_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(d).map(Some)
}
fn nonnull_u32<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    u32::deserialize(d).map(Some)
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Containment {
    #[default]
    Pgid,
    Cgroup,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Network {
    #[default]
    Inherit,
    None,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    generation: String,
    key: String,
    expires_unix: u64,
    cwd: String,
    #[serde(default)]
    lazy: String,
    #[serde(default)]
    ephemeral: bool,
    #[serde(default)]
    egress_via_local: bool,
    #[serde(default)]
    egress_allow: String,
    program: Program,
    environment: Environment,
    #[serde(default)]
    containment: Containment,
    #[serde(default)]
    network: Network,
    #[serde(default, deserialize_with = "nonnull_u64")]
    memory_max_bytes: Option<u64>,
    #[serde(default, deserialize_with = "nonnull_u32")]
    cpu_max_percent: Option<u32>,
    #[serde(default, deserialize_with = "nonnull_u64")]
    pids_max: Option<u64>,
    #[serde(default)]
    stdin_base64: String,
    #[serde(default)]
    wait_ms: u32,
    #[serde(default, deserialize_with = "nonnull_u64")]
    deadline_ms: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Poll {
    generation: String,
    run_id: String,
    #[serde(default)]
    wait_ms: u32,
    #[serde(default)]
    stdout_since: u64,
    #[serde(default)]
    stderr_since: u64,
    #[serde(default = "page")]
    max_bytes: u32,
}
fn page() -> u32 {
    4096
}
fn diff_page() -> u32 {
    8192
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Diff {
    generation: String,
    run_id: String,
    #[serde(default, deserialize_with = "super::follow::specified")]
    path: Option<String>,
    #[serde(default)]
    offset_bytes: u64,
    #[serde(default = "diff_page")]
    max_bytes: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signal {
    generation: String,
    run_id: String,
    signal: String,
}
pub struct Prepared {
    pub host: String,
    pub kind: u32,
    pub body: Writer,
    pub wait_ms: u32,
    pub extended: bool,
    pub lazy: Option<String>,
    pub destination: Option<String>,
    pub isolated: bool,
    pub diff_max_bytes: Option<u32>,
}
fn invalid(message: &str) -> Error {
    Error::new("CONFIG_INVALID", message).with_recovery(crate::domain::Recovery::invalid())
}
fn parse<T: for<'a> Deserialize<'a>>(raw: &str) -> Result<T, Error> {
    serde_json::from_str(raw).map_err(|e| invalid(&e.to_string()))
}
pub fn generation(value: &str) -> Result<(), Error> {
    if value.len() != 32
        || !value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(invalid("invalid namespace generation"));
    }
    Ok(())
}
pub fn key(value: &str) -> Result<u64, Error> {
    let (expiry, random) = value
        .split_once('-')
        .ok_or_else(|| invalid("invalid request key"))?;
    let seconds = expiry
        .parse::<u64>()
        .map_err(|_| invalid("invalid key expiry"))?;
    if seconds == 0
        || expiry.starts_with('0')
        || !expiry.bytes().all(|c| c.is_ascii_digit())
        || expiry.len() > 12
        || random.len() != 64
        || !random
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(invalid("invalid request key"));
    }
    Ok(seconds)
}
pub fn relpath(value: &str) -> Result<String, Error> {
    if value.is_empty() || value.starts_with('/') || value.contains('\0') {
        return Err(invalid("path must be a non-empty relative path"));
    }
    let trimmed = value.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.len() > 4095
        || trimmed
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(invalid("invalid relative path filter"));
    }
    Ok(trimmed.to_owned())
}
pub fn prepare(operation: &str, host: &str, params: &str) -> Result<Prepared, Error> {
    let mut body = Writer::default();
    let mut wait_ms = 0;
    let mut extended = false;
    let mut lazy = None;
    let mut destination = None;
    let mut isolated = false;
    let mut diff_max_bytes = None;
    let (kind, _operation) = match operation {
        "metadata" => {
            let _: Empty = parse(params)?;
            (8, "metadata")
        }
        "helper.prepare" => {
            let _: Empty = parse(params)?;
            (7, "helper.prepare")
        }
        "run.start" => {
            let p: Start = parse(params)?;
            generation(&p.generation)?;
            if key(&p.key)? != p.expires_unix
                || p.cwd.is_empty()
                || p.wait_ms > 300000
                || p.deadline_ms == Some(0)
                || p.deadline_ms.is_some_and(|n| n > 604800000)
            {
                return Err(invalid("invalid Run expiry, context or budget"));
            }
            body.text(&p.generation)?;
            body.text(&p.key)?;
            body.long(p.expires_unix);
            body.text(&p.cwd)?;
            match p.program {
                Program::Argv(p) => {
                    if p.argv.is_empty() || p.argv[0].is_empty() || p.argv.len() > 4096 {
                        return Err(invalid("argv requires a nonempty program"));
                    }
                    body.byte(1);
                    body.int(p.argv.len() as u32);
                    for arg in p.argv {
                        body.text(&arg)?;
                    }
                }
                Program::Shell(p) => {
                    if !p.interpreter.starts_with('/') || p.script.trim().is_empty() {
                        return Err(invalid(
                            "shell requires absolute interpreter and nonempty script",
                        ));
                    }
                    body.byte(2);
                    body.text(&p.interpreter)?;
                    body.text(&p.script)?;
                    body.byte(u8::from(p.login));
                }
            }
            body.byte(u8::from(p.environment.inherit));
            if p.environment.values.len() > 4096 {
                return Err(invalid("too many environment values"));
            }
            body.int(p.environment.values.len() as u32);
            for (name, value) in p.environment.values {
                if p.egress_via_local
                    && matches!(
                        name.to_ascii_lowercase().as_str(),
                        "http_proxy" | "https_proxy" | "all_proxy"
                    )
                {
                    return Err(invalid("proxy variables are managed by egress_via_local"));
                }
                if !crate::shell::is_valid_env_key(&name) {
                    return Err(invalid("invalid environment name"));
                }
                body.text(&name)?;
                body.text(&value)?;
            }
            if p.stdin_base64.contains(['\r', '\n']) {
                return Err(invalid("stdin requires unwrapped base64"));
            }
            let input = crate::base64::decode(&p.stdin_base64)
                .ok_or_else(|| invalid("invalid stdin base64"))?;
            body.bytes(&input)?;
            body.int(p.wait_ms);
            body.long(p.deadline_ms.unwrap_or(0));
            if !p.lazy.is_empty() {
                if p.lazy.contains('\0')
                    || p.cwd != "~"
                    || p.ephemeral
                    || p.egress_via_local
                    || p.wait_ms == 0
                    || matches!(p.containment, Containment::Cgroup)
                {
                    return Err(invalid(
                        "lazy requires positive wait_ms, pgid and exclusive workspace access",
                    ));
                }
                lazy = Some(p.lazy);
            }
            if p.ephemeral && (p.cwd == "~" || p.cwd == "/") {
                return Err(invalid("ephemeral requires an explicit project cwd"));
            }
            if p.egress_via_local {
                if p.wait_ms == 0 || !crate::helper::mux::destination_valid(&p.egress_allow) {
                    return Err(invalid(
                        "egress requires positive wait_ms and egress_allow host:port",
                    ));
                }
                isolated = matches!(p.network, Network::None);
                destination = Some(p.egress_allow);
            } else if !p.egress_allow.is_empty() {
                return Err(invalid("egress_allow requires egress_via_local"));
            }
            if p.memory_max_bytes == Some(0) {
                return Err(invalid("memory_max_bytes must be positive"));
            }
            if p.cpu_max_percent.is_some_and(|n| n == 0 || n > 100_000) {
                return Err(invalid("cpu_max_percent must be between 1 and 100000"));
            }
            if p.pids_max.is_some_and(|n| n == 0 || n > 4_194_304) {
                return Err(invalid("pids_max must be between 1 and 4194304"));
            }
            let has_limits =
                p.memory_max_bytes.is_some() || p.cpu_max_percent.is_some() || p.pids_max.is_some();
            if has_limits && !matches!(p.containment, Containment::Cgroup) {
                return Err(invalid("cgroup resource limits require containment=cgroup"));
            }
            let flags = u8::from(matches!(p.containment, Containment::Cgroup))
                | (u8::from(p.ephemeral) << 1)
                | (u8::from(p.egress_via_local) << 2)
                | (u8::from(lazy.is_some()) << 3)
                | (u8::from(matches!(p.network, Network::None)) << 4)
                | (u8::from(p.memory_max_bytes.is_some()) << 5)
                | (u8::from(p.cpu_max_percent.is_some()) << 6)
                | (u8::from(p.pids_max.is_some()) << 7);
            extended = flags != 0;
            if extended {
                body.byte(flags);
            }
            if let Some(mem) = p.memory_max_bytes {
                body.long(mem);
            }
            if let Some(cpu) = p.cpu_max_percent {
                body.int(cpu);
            }
            if let Some(pids) = p.pids_max {
                body.long(pids);
            }
            if let Some(target) = &destination {
                use sha2::{Digest, Sha256};
                body.0.extend(Sha256::digest(target.as_bytes()));
            }
            wait_ms = p.wait_ms;
            (2, "run.start")
        }
        "run.autopsy" | "run.apply" | "run.discard" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct RunTarget {
                generation: String,
                run_id: String,
            }
            let p: RunTarget = parse(params)?;
            generation(&p.generation)?;
            key(&p.run_id)?;
            body.text(&p.generation)?;
            body.text(&p.run_id)?;
            (
                match operation {
                    "run.apply" => 21,
                    "run.discard" => 22,
                    _ => 20,
                },
                operation,
            )
        }
        "run.diff" => {
            let p: Diff = parse(params)?;
            generation(&p.generation)?;
            key(&p.run_id)?;
            if p.max_bytes < 4 || p.max_bytes > 1_048_576 {
                return Err(invalid("invalid diff byte budget"));
            }
            let filter = match p.path.as_deref() {
                Some(raw) => relpath(raw)?,
                None => String::new(),
            };
            body.text(&p.generation)?;
            body.text(&p.run_id)?;
            body.text(&filter)?;
            body.long(p.offset_bytes);
            body.int(p.max_bytes);
            diff_max_bytes = Some(p.max_bytes);
            (26, "run.diff")
        }
        "run.poll" => {
            let p: Poll = parse(params)?;
            generation(&p.generation)?;
            key(&p.run_id)?;
            if p.wait_ms > 300000 || p.max_bytes == 0 || p.max_bytes > 1048576 {
                return Err(invalid("invalid poll budget"));
            }
            body.text(&p.generation)?;
            body.text(&p.run_id)?;
            body.int(p.wait_ms);
            body.long(p.stdout_since);
            body.long(p.stderr_since);
            body.int(p.max_bytes);
            wait_ms = p.wait_ms;
            (3, "run.poll")
        }
        "run.list" | "run.prune" => {
            let p: Namespace = parse(params)?;
            generation(&p.generation)?;
            body.text(&p.generation)?;
            if operation == "run.list" {
                (4, "run.list")
            } else {
                (6, "run.prune")
            }
        }
        "run.signal" => {
            let p: Signal = parse(params)?;
            generation(&p.generation)?;
            key(&p.run_id)?;
            body.text(&p.generation)?;
            body.text(&p.run_id)?;
            body.byte(match p.signal.as_str() {
                "INT" => 1,
                "TERM" => 2,
                "KILL" => 3,
                _ => return Err(invalid("signal must be INT, TERM or KILL")),
            });
            (5, "run.signal")
        }
        _ => return Err(Error::new("USAGE_ERROR", "unknown structured operation")),
    };
    if body.0.len()
        + if lazy.is_some() {
            48
        } else if destination.is_some() {
            4
        } else {
            0
        }
        > crate::helper::codec::LIMIT
    {
        return Err(invalid("encoded request exceeds 8 MiB"));
    }
    Ok(Prepared {
        host: host.to_string(),
        kind,
        body,
        wait_ms,
        extended,
        lazy,
        destination,
        isolated,
        diff_max_bytes,
    })
}
