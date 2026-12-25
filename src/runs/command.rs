//! Thin CLI construction of the same structured request used by agents.
use crate::cli::{FlagSpec, JSON};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub static FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value("lazy", true, "Local directory for a waited Linux FUSE Run"),
    FlagSpec::long("ephemeral", "stage cwd changes in a private Linux overlay"),
    FlagSpec::long(
        "egress-via-local",
        "requires --egress-allow and positive --wait, ends on exit, disconnect or wait expiry",
    ),
    FlagSpec::value(
        "egress-allow",
        true,
        "authorized proxy destination host:port",
    ),
    FlagSpec::value("at", true, "Use a pushed tree as the working directory"),
    FlagSpec::value("hosts", true, "Comma-separated matrix hosts"),
    FlagSpec::value(
        "subdir",
        true,
        "Working directory relative to the pushed tree",
    ),
    FlagSpec::long("detach", "Start all matrix Runs without waiting"),
    FlagSpec::long("no-wait", "Start all matrix Runs without waiting"),
    FlagSpec::value(
        "if-boot-id",
        true,
        "require the observed remote boot identity",
    ),
    FlagSpec::value("from", false, "JSON request file, or - for stdin"),
    FlagSpec::value("generation", true, "remote namespace generation"),
    FlagSpec::value("key", true, "caller-owned expiring idempotency key"),
    FlagSpec::value("tag", true, "caller idempotency tag"),
    FlagSpec::value("ttl", true, "caller key lifetime; default 1h"),
    FlagSpec::value("timeout", true, "local Run observation timeout"),
    FlagSpec::long("stream", "write raw Run bytes to stdout and stderr"),
    FlagSpec::value(
        "until-match",
        true,
        "return when Run output matches pattern",
    ),
    FlagSpec::long(
        "match-regex",
        "interpret --until-match as a POSIX ERE regex",
    ),
    FlagSpec::value("match-mode", true, "fixed (default) or regex"),
    FlagSpec::value("match-stream", true, "stdout, stderr, or both (default)"),
    FlagSpec::value(
        "from-offset",
        true,
        "starting byte offset or last for --until-match",
    ),
    FlagSpec::value("cwd", true, "remote working directory; default ~"),
    FlagSpec::value("command", true, "exact shell program"),
    FlagSpec::value("argv-json", true, "JSON array of literal command arguments"),
    FlagSpec::value("shell", true, "absolute interpreter; default /bin/sh"),
    FlagSpec::long("login", "request a login shell"),
    FlagSpec::long("inherit-env", "inherit the remote invocation environment"),
    FlagSpec::value("env", false, "explicit KEY=VALUE; repeatable"),
    FlagSpec::value("wait", true, "local observation budget; default 0"),
    FlagSpec::value("deadline", true, "remote execution deadline"),
    FlagSpec::value(
        "containment",
        true,
        "pgid (default) or delegated Linux cgroup",
    ),
    FlagSpec::value(
        "network",
        true,
        "inherit (default) or none (isolated Linux netns)",
    ),
    FlagSpec::value(
        "memory-max",
        true,
        "cgroup v2 memory.max limit (bytes or K/M/G/KiB/MiB/GiB)",
    ),
    FlagSpec::value(
        "cpu-max",
        true,
        "cgroup v2 cpu.max limit (percent like 50% or 'MAX PERIOD')",
    ),
    FlagSpec::value("pids-max", true, "cgroup v2 pids.max process limit"),
    FlagSpec::value("stdout-since", true, "stdout source-byte cursor"),
    FlagSpec::value("stderr-since", true, "stderr source-byte cursor"),
    FlagSpec::value("max-bytes", true, "per-stream page budget; default 4096"),
    FlagSpec::value("limit", true, "state page size; default 64, maximum 256"),
    FlagSpec::value("cursor", true, "state discovery continuation"),
    FlagSpec::value("output-stream", true, "stdout or stderr"),
    FlagSpec::value("since", true, "source-byte start"),
    FlagSpec::value("tail", true, "retained tail bytes"),
    FlagSpec::value("until", true, "exclusive source-byte endpoint"),
    FlagSpec::value("format", true, "text (default) or base64"),
    FlagSpec::value("pattern", true, "literal log search"),
    FlagSpec::value("context-lines", true, "search context lines; default 2"),
    FlagSpec::value("max-matches", true, "search result count; default 32"),
    FlagSpec::value("path", true, "relative path filter for ephemeral diff"),
    FlagSpec::value("offset-bytes", true, "diff byte offset for continuation"),
    FlagSpec::value("sig", true, "INT, TERM or KILL"),
];
pub enum Input {
    Document(String),
    File(String),
}
pub struct Invocation {
    pub input: Result<Input, String>,
    pub json: bool,
    pub stream: bool,
    pub help: bool,
    pub help_text: String,
}
fn allowed(group: &str, leaf: Option<&str>) -> &'static [&'static str] {
    match (group, leaf) {
        ("request", _) => &["json", "from"],
        ("helper", _) => &["json", "if-boot-id"],
        ("run", Some("matrix")) => &[
            "json",
            "at",
            "hosts",
            "subdir",
            "detach",
            "no-wait",
            "command",
            "argv-json",
            "shell",
            "login",
            "inherit-env",
            "env",
            "deadline",
            "containment",
            "network",
            "memory-max",
            "cpu-max",
            "pids-max",
            "tag",
            "ttl",
            "timeout",
            "max-bytes",
        ],
        ("run", Some("start")) => &[
            "lazy",
            "ephemeral",
            "egress-via-local",
            "egress-allow",
            "at",
            "subdir",
            "json",
            "if-boot-id",
            "generation",
            "key",
            "tag",
            "ttl",
            "cwd",
            "command",
            "argv-json",
            "shell",
            "login",
            "inherit-env",
            "env",
            "wait",
            "until-match",
            "match-regex",
            "match-mode",
            "match-stream",
            "deadline",
            "containment",
            "network",
            "memory-max",
            "cpu-max",
            "pids-max",
        ],
        ("run", Some("poll")) => &[
            "json",
            "if-boot-id",
            "generation",
            "wait",
            "stdout-since",
            "stderr-since",
            "max-bytes",
        ],
        ("run", Some("wait")) => &[
            "json",
            "generation",
            "if-boot-id",
            "timeout",
            "stream",
            "until-match",
            "match-regex",
            "match-mode",
            "match-stream",
            "from-offset",
            "stdout-since",
            "stderr-since",
            "max-bytes",
        ],
        ("run", Some("watch")) => &[
            "json",
            "generation",
            "if-boot-id",
            "wait",
            "stdout-since",
            "stderr-since",
            "max-bytes",
        ],
        ("run", Some("read")) => &[
            "json",
            "generation",
            "if-boot-id",
            "output-stream",
            "since",
            "tail",
            "until",
            "max-bytes",
            "format",
        ],
        ("run", Some("search")) => &[
            "json",
            "generation",
            "if-boot-id",
            "output-stream",
            "since",
            "until",
            "max-bytes",
            "pattern",
            "context-lines",
            "max-matches",
        ],
        ("run", Some("autopsy" | "apply" | "discard")) => &["json", "generation", "if-boot-id"],
        ("run", Some("diff")) => &[
            "json",
            "generation",
            "if-boot-id",
            "path",
            "max-bytes",
            "offset-bytes",
        ],
        ("run", Some("signal")) => &["json", "generation", "sig", "if-boot-id"],
        ("run", Some("list")) => &["json", "generation", "if-boot-id", "limit", "cursor"],
        ("run", Some("prune")) => &["json", "generation", "if-boot-id"],
        _ => &[],
    }
}
pub fn help(group: &str, leaf: Option<&str>) -> String {
    let mut text = match group {
        "request" => "rhost request --from <file|->\n".to_owned(),
        "helper" => "rhost helper <prepare|status> <host>\n".to_owned(),
        _ if leaf == Some("matrix") => "rhost run [matrix] --at <tree> --hosts <host,...> (--command <script> | --argv-json <argv>) [flags]\n".to_owned(),
        _ => "rhost run <start|matrix|poll|diff|apply|discard|autopsy|watch|wait|read|search|list|signal|prune> [host] [run_id] [flags]\n"
            .to_owned(),
    };
    let allowed = allowed(group, leaf);
    for flag in FLAGS {
        if !allowed.is_empty() && !allowed.contains(&flag.name) {
            continue;
        }
        text.push_str(&format!("  --{:<18} {}\n", flag.name, flag.help));
    }
    text
}
pub(crate) fn milliseconds(raw: Option<&str>) -> Result<u64, String> {
    match raw {
        None => Ok(0),
        Some(raw) => {
            let duration = crate::cli::parse_duration(raw).ok_or("invalid duration")?;
            u64::try_from(duration)
                .map(|n| n.div_ceil(1_000_000))
                .map_err(|_| "duration exceeds supported range".into())
        }
    }
}
pub fn parse(group: &str, argv: &[String], json: bool) -> Invocation {
    let mut parsed = crate::cli::parse(argv, FLAGS);
    if group == "run"
        && let Ok(p) = &mut parsed
        && p.operands.len() == 1
        && (p.value("lazy").is_some()
            || p.bool_flag("ephemeral")
            || p.bool_flag("egress-via-local")
            || p.value("network").is_some())
        && allowed("run", p.operand(0)).is_empty()
    {
        p.operands.insert(0, "start".to_owned());
    }
    let help = parsed.as_ref().is_ok_and(|p| p.bool_flag("help"));
    let matrix = group == "run"
        && parsed.as_ref().is_ok_and(|p| {
            p.operand(0) == Some("matrix")
                || p.operands.is_empty() && (p.value("hosts").is_some() || p.value("at").is_some())
        });
    let help_text = self::help(
        group,
        if matrix {
            Some("matrix")
        } else {
            parsed.as_ref().ok().and_then(|p| p.operand(0))
        },
    );
    let stream = parsed.as_ref().is_ok_and(|p| p.bool_flag("stream"));
    let input = (|| {
        let p = parsed?;
        if help {
            return Err("help requested".into());
        }
        if p.dash {
            return Err("arguments after -- are not accepted".into());
        }
        let accepted = allowed(group, if matrix { Some("matrix") } else { p.operand(0) });
        for flag in FLAGS {
            if p.occurrences(flag.name) > 0 && !accepted.contains(&flag.name) {
                return Err(format!("--{} is not valid for this operation", flag.name));
            }
        }
        if group == "request" {
            if !p.operands.is_empty()
                || p.flags.len() != p.occurrences("json") + p.occurrences("from")
            {
                return Err("request accepts --from and --json only".into());
            }
            return Ok(Input::File(p.value("from").unwrap_or("-").into()));
        }
        if matrix {
            return matrix::matrix_document(&p);
        }
        let leaf = p.operand(0).ok_or("missing operation")?;
        let host = p.operand(1).ok_or("missing host")?;
        let mut params = json!({});
        let operation = if group == "helper" {
            if p.operands.len() != 2 {
                return Err("helper accepts one host".into());
            }
            match leaf {
                "prepare" => "helper.prepare".to_owned(),
                "status" => "metadata".to_owned(),
                _ => return Err("unknown helper operation".into()),
            }
        } else {
            if let Some(generation) = p.value("generation") {
                params["generation"] = json!(generation);
            }
            match leaf {
                "start" => {
                    if p.operands.len() != 2 {
                        return Err("run start accepts one host".into());
                    }
                    let (program, environment) = program(&p)?;
                    if let Some(key) = p.value("key") {
                        params["key"] = json!(key);
                    }
                    if let Some(tag) = p.value("tag") {
                        params["idempotency_tag"] = json!(tag);
                    }
                    if p.value("ttl").is_some() {
                        params["ttl_s"] = json!(milliseconds(p.value("ttl"))?.div_ceil(1000));
                    }
                    if let Some(root) = p.value("lazy") {
                        if p.value("cwd").is_some() || p.value("at").is_some() {
                            return Err("--lazy supplies its own working directory".into());
                        }
                        params["lazy"] = root.into();
                    } else if let Some(tree) = p.value("at") {
                        params["tree"] = tree.into();
                        if let Some(cwd) = p.value("cwd") {
                            params["cwd"] = cwd.into();
                        }
                    } else {
                        params["cwd"] = json!(p.value("cwd").unwrap_or("~"));
                    }
                    if let Some(subdir) = p.value("subdir") {
                        params["subdir"] = subdir.into();
                    }
                    if p.bool_flag("ephemeral") {
                        params["ephemeral"] = true.into();
                    }
                    if p.bool_flag("egress-via-local") {
                        params["egress_via_local"] = true.into();
                    }
                    if let Some(v) = p.value("egress-allow") {
                        params["egress_allow"] = v.into();
                    }
                    params["program"] = program;
                    params["environment"] = environment;
                    params["wait_ms"] = json!(milliseconds(p.value("wait"))?);
                    apply_match_flags(&p, &mut params, false)?;
                    if let Some(mode) = p.value("containment") {
                        params["containment"] = json!(mode);
                    }
                    if let Some(network) = p.value("network") {
                        params["network"] = json!(network);
                    }
                    if let Some(mem) = p.value("memory-max") {
                        params["memory_max_bytes"] = json!(parse_memory_max(mem)?);
                    }
                    if let Some(cpu) = p.value("cpu-max") {
                        params["cpu_max_percent"] = json!(parse_cpu_max(cpu)?);
                    }
                    if let Some(pids) = p.value("pids-max") {
                        params["pids_max"] = json!(parse_pids_max(pids)?);
                    }
                    if p.value("deadline").is_some() {
                        params["deadline_ms"] = json!(milliseconds(p.value("deadline"))?);
                    }
                }
                "watch" | "wait" | "read" | "search" => {
                    if p.operands.len() != 3 {
                        return Err("run observation requires host and run_id".into());
                    }
                    params["run_id"] = json!(p.operand(2));
                    if matches!(leaf, "watch" | "wait") {
                        if let Some(timeout) = p.value("timeout") {
                            params["timeout_ms"] = json!(milliseconds(Some(timeout))?);
                        }
                        if leaf == "wait" {
                            if p.bool_flag("stream") {
                                params["max_bytes"] = json!(4096);
                            }
                            apply_match_flags(&p, &mut params, true)?;
                        }
                        if p.value("wait").is_some() {
                            params["wait_ms"] = json!(milliseconds(p.value("wait"))?);
                        }
                        for (flag, key) in [
                            ("stdout-since", "stdout_since"),
                            ("stderr-since", "stderr_since"),
                            ("max-bytes", "max_bytes"),
                        ] {
                            if let Some(value) = p.value(flag) {
                                params[key] = if value == "last" && flag != "max-bytes" {
                                    json!(value)
                                } else {
                                    json!(value.parse::<u64>().map_err(|_| "invalid integer")?)
                                };
                            }
                        }
                    } else {
                        params["stream"] = json!(
                            p.value("output-stream")
                                .ok_or("--output-stream is required")?
                        );
                        for (flag, key) in [
                            ("since", "since"),
                            ("tail", "tail"),
                            ("until", "until"),
                            ("max-bytes", "max_bytes"),
                            ("context-lines", "context_lines"),
                            ("max-matches", "max_matches"),
                        ] {
                            if let Some(v) = p.value(flag) {
                                params[key] =
                                    json!(v.parse::<u64>().map_err(|_| "invalid integer")?);
                            }
                        }
                        for flag in ["format", "pattern"] {
                            if let Some(v) = p.value(flag) {
                                params[flag] = json!(v);
                            }
                        }
                    }
                }
                "poll" | "signal" | "autopsy" | "apply" | "discard" | "diff" => {
                    if p.operands.len() != 3 {
                        return Err("run operation requires host and run_id".into());
                    }
                    params["run_id"] = json!(p.operand(2));
                    if leaf == "signal" {
                        params["signal"] = json!(p.value("sig").ok_or("--sig is required")?);
                    } else if leaf == "diff" {
                        if let Some(path) = p.value("path") {
                            params["path"] = json!(path);
                        }
                        if let Some(value) = p.value("max-bytes") {
                            params["max_bytes"] = json!(
                                value
                                    .parse::<u64>()
                                    .map_err(|_| "--max-bytes requires an integer")?
                            );
                        }
                        if let Some(value) = p.value("offset-bytes") {
                            params["offset_bytes"] = json!(
                                value
                                    .parse::<u64>()
                                    .map_err(|_| "--offset-bytes requires an integer")?
                            );
                        }
                    } else if leaf == "poll" {
                        params["wait_ms"] = json!(milliseconds(p.value("wait"))?);
                        for (flag, key, default) in [
                            ("stdout-since", "stdout_since", 0),
                            ("stderr-since", "stderr_since", 0),
                            ("max-bytes", "max_bytes", 4096),
                        ] {
                            let n = p
                                .value(flag)
                                .map(str::parse::<u64>)
                                .transpose()
                                .map_err(|_| format!("--{flag} requires an integer"))?
                                .unwrap_or(default);
                            params[key] = json!(n);
                        }
                    }
                }
                "list" | "prune" => {
                    if leaf == "list" {
                        if let Some(v) = p.value("limit") {
                            params["limit"] =
                                v.parse::<u16>().map_err(|_| "invalid page size")?.into();
                        }
                        if let Some(v) = p.value("cursor") {
                            params["cursor"] = v.into();
                        }
                    }
                    if p.operands.len() != 2 {
                        return Err("run list/prune accepts one host".into());
                    }
                }
                _ => return Err("unknown run operation".into()),
            }
            format!("run.{leaf}")
        };
        let mut document = json!({"schema_version":crate::SCHEMA_VERSION,"operation":operation,"host":host,"params":params});
        if let Some(guard) = p.value("if-boot-id") {
            crate::domain::BootId::new(guard.to_string()).map_err(|e| e.to_string())?;
            document["if_boot_id"] = guard.into();
        }
        let raw = document.to_string();
        Ok(Input::Document(raw))
    })();
    Invocation {
        input,
        stream,
        json: json || (group == "request" && !help),
        help,
        help_text,
    }
}

fn program(p: &crate::cli::Parsed) -> Result<(Value, Value), String> {
    let program = match (p.value("command"), p.value("argv-json")) {
        (Some(script), None) => {
            json!({"interpreter":p.value("shell").unwrap_or("/bin/sh"),"script":script,"login":p.bool_flag("login")})
        }
        (None, Some(argv)) => {
            json!({"argv":serde_json::from_str::<Value>(argv).map_err(|e|e.to_string())?})
        }
        _ => {
            return Err("exactly one of --command and --argv-json is required".into());
        }
    };
    let mut env = BTreeMap::new();
    for entry in p.all("env") {
        let (name, value) = entry.split_once('=').ok_or("--env requires KEY=VALUE")?;
        if env.insert(name.to_owned(), value.to_owned()).is_some() {
            return Err("duplicate environment name".into());
        }
    }

    Ok((program, json!({"inherit":true,"values":env})))
}

fn apply_match_flags(
    p: &crate::cli::Parsed,
    params: &mut Value,
    allow_offset: bool,
) -> Result<(), String> {
    if let Some(pattern) = p.value("until-match") {
        params["until_match"] = json!(pattern);
    }
    let regex_flag = p.bool_flag("match-regex");
    match (regex_flag, p.value("match-mode")) {
        (true, Some(mode)) if mode != "regex" => {
            return Err("--match-regex conflicts with --match-mode".into());
        }
        (true, _) => {
            params["match_mode"] = json!("regex");
        }
        (false, Some(mode)) => {
            params["match_mode"] = json!(mode);
        }
        (false, None) => {}
    }
    if let Some(stream) = p.value("match-stream") {
        params["match_stream"] = json!(stream);
    }
    if allow_offset && let Some(offset) = p.value("from-offset") {
        params["from_offset"] = if offset == "last" {
            json!("last")
        } else {
            json!(offset.parse::<u64>().map_err(|_| "invalid integer")?)
        };
    }
    Ok(())
}

pub(crate) fn parse_memory_max(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("invalid --memory-max size".into());
    }
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed.split_at(split);
    if digits.is_empty() {
        return Err("invalid --memory-max size".into());
    }
    let base = digits
        .parse::<u64>()
        .map_err(|_| "invalid --memory-max size".to_owned())?;
    let mult: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "ki" | "kib" => 1024,
        "kb" => 1_000,
        "m" | "mi" | "mib" => 1024 * 1024,
        "mb" => 1_000_000,
        "g" | "gi" | "gib" => 1024 * 1024 * 1024,
        "gb" => 1_000_000_000,
        "t" | "ti" | "tib" => 1024u64 * 1024 * 1024 * 1024,
        "tb" => 1_000_000_000_000,
        _ => return Err("invalid --memory-max unit".into()),
    };
    let bytes = base
        .checked_mul(mult)
        .ok_or_else(|| "--memory-max exceeds supported range".to_owned())?;
    if bytes == 0 {
        return Err("--memory-max must be positive".into());
    }
    Ok(bytes)
}

pub(crate) fn parse_cpu_max(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("invalid --cpu-max value".into());
    }
    let parts: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    let percent = if parts.len() == 2 {
        let quota = parts[0]
            .parse::<u64>()
            .map_err(|_| "invalid --cpu-max quota".to_owned())?;
        let period = parts[1]
            .parse::<u64>()
            .map_err(|_| "invalid --cpu-max period".to_owned())?;
        if quota < 1000 || period < 1000 {
            return Err("--cpu-max quota and period must be at least 1000 usec".into());
        }
        let scaled = quota
            .checked_mul(100)
            .ok_or_else(|| "--cpu-max quota exceeds supported range".to_owned())?;
        if scaled % period != 0 {
            return Err("--cpu-max quota/period must resolve to a whole percent".into());
        }
        u32::try_from(scaled / period)
            .map_err(|_| "--cpu-max exceeds supported range".to_owned())?
    } else if parts.len() == 1 {
        let num = parts[0].strip_suffix('%').unwrap_or(parts[0]);
        num.parse::<u32>()
            .map_err(|_| "invalid --cpu-max percent".to_owned())?
    } else {
        return Err("invalid --cpu-max value".into());
    };
    if percent == 0 || percent > 100_000 {
        return Err("--cpu-max percent must be between 1 and 100000".into());
    }
    Ok(percent)
}

pub(crate) fn parse_pids_max(raw: &str) -> Result<u64, String> {
    let n = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| "invalid --pids-max integer".to_owned())?;
    if n == 0 || n > 4_194_304 {
        return Err("--pids-max must be between 1 and 4194304".into());
    }
    Ok(n)
}

mod matrix;

#[cfg(test)]
mod tests {
    use super::{parse_cpu_max, parse_memory_max, parse_pids_max};

    #[test]
    fn cli_limit_parsers_accept_sizes_percents_and_quotas_and_reject_invalid() {
        assert_eq!(parse_memory_max("1024"), Ok(1024));
        assert_eq!(parse_memory_max("64B"), Ok(64));
        assert_eq!(parse_memory_max("512K"), Ok(512 * 1024));
        assert_eq!(parse_memory_max("512KiB"), Ok(512 * 1024));
        assert_eq!(parse_memory_max("500KB"), Ok(500_000));
        assert_eq!(parse_memory_max("64M"), Ok(64 * 1024 * 1024));
        assert_eq!(parse_memory_max("64MiB"), Ok(64 * 1024 * 1024));
        assert_eq!(parse_memory_max("64MB"), Ok(64_000_000));
        assert_eq!(parse_memory_max("2G"), Ok(2 * 1024 * 1024 * 1024));
        for bad in ["", "0", "0M", "-1M", "10XB", "9999999999999999999999G"] {
            assert!(parse_memory_max(bad).is_err(), "{bad}");
        }

        assert_eq!(parse_cpu_max("50"), Ok(50));
        assert_eq!(parse_cpu_max("50%"), Ok(50));
        assert_eq!(parse_cpu_max("200%"), Ok(200));
        assert_eq!(parse_cpu_max("50000 100000"), Ok(50));
        assert_eq!(parse_cpu_max("200000 100000"), Ok(200));
        assert_eq!(parse_cpu_max("10000 50000"), Ok(20));
        for bad in [
            "",
            "0",
            "0%",
            "100001",
            "500 100000",
            "33333 100000",
            "50000 100000 1",
            "abc",
        ] {
            assert!(parse_cpu_max(bad).is_err(), "{bad}");
        }

        assert_eq!(parse_pids_max("1"), Ok(1));
        assert_eq!(parse_pids_max("4194304"), Ok(4_194_304));
        for bad in ["", "0", "4194305", "-1", "many"] {
            assert!(parse_pids_max(bad).is_err(), "{bad}");
        }
    }
}
