//! Cross-boot observation. A failed connection is never evidence of a reboot.
use crate::remote::Error;
use crate::transport::{Client, Recorder, StdinSource, Streams, boot::fingerprint};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const PROBE: &str = r#"LC_ALL=C; export LC_ALL
os=$(uname -s) || exit 1
release=$(uname -r) || exit 1
machine=$(uname -m) || exit 1
source=unknown
id=
case "$os" in
 Linux)
    if IFS= read -r id < /proc/sys/kernel/random/boot_id; then source=procfs; fi ;;
 FreeBSD)
    id=$(@FREEBSD_ID@)
    if [ -n "$id" ]; then source=kern.boot_id; fi ;;
 Darwin)
    id=$(sysctl -n kern.bootsessionuuid 2>/dev/null | tr 'A-F' 'a-f')
    if [ -n "$id" ]; then source=kern.bootsessionuuid; fi ;;
 *BSD)
    id=$(sysctl -n kern.bootsessionuuid 2>/dev/null | tr 'A-F' 'a-f')
    if [ -n "$id" ]; then source=kern.bootsessionuuid
    else
        seconds=$(sysctl -n kern.boottime 2>/dev/null | sed -n 's/^{ sec = \([0-9][0-9]*\),.*/\1/p')
        if [ -n "$seconds" ]; then id=time-$seconds; source=kern.boottime; fi
    fi ;;
esac
printf 'RHOST_BOOT\n%s\n%s\n%s\n%s\n%s\n' "$os" "$release" "$machine" "$source" "$id"
"#;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observe {
    #[serde(default)]
    timeout_ms: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Until {
    Ssh,
    Shell,
    Helper,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
    after_boot: String,
    #[serde(default, deserialize_with = "pin")]
    expect_host_key: Option<String>,
    #[serde(default)]
    timeout_ms: u64,
    #[serde(default = "shell")]
    until: Until,
}
fn pin<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let pin = String::deserialize(d)?;
    if pin.is_empty() {
        return Err(serde::de::Error::custom("empty host key fingerprint"));
    }
    Ok(Some(pin))
}
fn shell() -> Until {
    Until::Shell
}
fn valid(id: &str) -> bool {
    if let Some(time) = id.strip_prefix("time-") {
        return !time.is_empty() && time.bytes().all(|b| b.is_ascii_digit());
    }
    id.len() == 36
        && id != "00000000-0000-0000-0000-000000000000"
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
            }
        })
}
fn key_error() -> Error {
    Error::new(
        "HOST_KEY_FAILED",
        "OpenSSH host key verification or fingerprint check failed",
    )
}
fn timeout() -> Error {
    Error::new(
        "REMOTE_COMMAND_TIMEOUT",
        "boot observation timed out before the requested readiness level was confirmed",
    )
    .retryable()
}
fn probe(
    client: &Client,
    host: &str,
    pin: Option<&str>,
    login_shell: bool,
    budget: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<Value, Error> {
    let mut out = Recorder::new(4096);
    let probe = PROBE.replace("@FREEBSD_ID@", crate::transport::boot::FREEBSD_ID);
    let mut err = crate::transport::boot::Handshake {
        stderr: Recorder::new(65536),
        expected: pin,
    };
    let run = client
        .run_streams(
            &Streams {
                target: host,
                // SSH readiness requires the identity command through the login
                // shell. Shell and helper readiness also exercise sh on stdin.
                remote_command: if login_shell { &probe } else { "sh -s" },
                stdin: if login_shell {
                    StdinSource::Closed
                } else {
                    StdinSource::Payload(probe.as_bytes())
                },
                fresh: true,
                timeout: Some(budget.min(Duration::from_secs(10))),
                cancelled: stop,
            },
            &mut out,
            &mut err,
        )
        .map_err(|e| Error::new("CONFIG_INVALID", e.to_string()))?;
    let diagnostic = err.stderr.body();
    let fp = fingerprint(&diagnostic).map_err(|()| key_error())?;
    if pin
        .zip(fp)
        .is_some_and(|(expected, actual)| actual != expected)
    {
        return Err(key_error());
    }
    if run.timed_out {
        return Err(timeout());
    }
    if run.exit != Some(0) {
        if String::from_utf8_lossy(&diagnostic).contains("Permission denied (") {
            return Err(Error::new("SSH_AUTH_FAILED", "SSH authentication failed"));
        }
        return Err(Error::new("SSH_UNREACHABLE", "fresh SSH probe did not complete").retryable());
    }
    let fp = fp.ok_or_else(key_error)?;
    let bytes = out.body();
    let fields: Vec<_> = std::str::from_utf8(&bytes).unwrap_or("").lines().collect();
    let ["RHOST_BOOT", os, release, machine, source, id] = fields.as_slice() else {
        return Err(Error::new("PROTOCOL_ERROR", "invalid boot probe response"));
    };
    if [os, release, machine].iter().any(|field| field.is_empty()) {
        return Err(Error::new("PROTOCOL_ERROR", "missing OS identity"));
    }
    let known = valid(id)
        && match *source {
            "procfs" | "kern.bootsessionuuid" | "kern.boot_id" => !id.starts_with("time-"),
            "kern.boottime" => id.starts_with("time-"),
            _ => false,
        };
    Ok(
        json!({"os":os,"release":release,"machine":machine,"host_key_fingerprint":fp,
        "boot_id":if known{*id}else{"unknown"},"boot_id_source":if known{*source}else{"unknown"},
        "reason":(!known).then_some("no reliable kernel boot identity available")}),
    )
}

pub(crate) fn execute(
    client: &Client,
    host: &str,
    operation: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
    helper: impl Fn(&Client, &str, &str, &dyn Fn() -> bool) -> Result<(), Error>,
) -> Result<Value, Error> {
    crate::policy::for_host(host)?.check_operation(operation)?;
    let invalid = |e: serde_json::Error| Error::new("CONFIG_INVALID", e.to_string());
    let (wait, ms) = if operation == "connection.observe" {
        let q: Observe = serde_json::from_str(raw).map_err(invalid)?;
        (
            None,
            if q.timeout_ms == 0 {
                15000
            } else {
                q.timeout_ms
            },
        )
    } else {
        let q: Wait = serde_json::from_str(raw).map_err(invalid)?;
        if !valid(&q.after_boot) {
            return Err(Error::new(
                "CONFIG_INVALID",
                "after_boot requires a known boot_id from observe",
            ));
        }
        let ms = if q.timeout_ms == 0 {
            120000
        } else {
            q.timeout_ms
        };
        (Some(q), ms)
    };
    if ms > 9_223_372_036_854 {
        return Err(Error::new("CONFIG_INVALID", "timeout too large"));
    }
    let deadline = Instant::now() + Duration::from_millis(ms);
    let stop = || cancelled() || Instant::now() >= deadline;
    let fresh = client.boot_probe();
    let pin = wait.as_ref().and_then(|q| q.expect_host_key.as_deref());
    let check = || {
        crate::remote::Observation::new(client, cancelled).check()?;
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        Ok(())
    };
    loop {
        check()?;
        let result = probe(
            &fresh,
            host,
            pin,
            wait.as_ref().is_some_and(|q| matches!(q.until, Until::Ssh)),
            deadline.saturating_duration_since(Instant::now()),
            &stop,
        );
        check()?;
        let Some(q) = &wait else { return result };
        match result {
            Ok(mut data) if data["boot_id"] != "unknown" && data["boot_id"] != q.after_boot => {
                let id = data["boot_id"].as_str().ok_or_else(timeout)?;
                if id.starts_with("time-") != q.after_boot.starts_with("time-") {
                    return Err(Error::new(
                        "CONTEXT_UNAVAILABLE",
                        "incomparable boot identity sources",
                    ));
                }
                let ready = match q.until {
                    Until::Ssh => Ok("ssh"),
                    Until::Shell => Ok("shell"),
                    Until::Helper => helper(
                        &fresh,
                        id,
                        data["host_key_fingerprint"]
                            .as_str()
                            .ok_or_else(key_error)?,
                        &stop,
                    )
                    .map(|()| "helper"),
                };
                check()?;
                match ready {
                    Ok(level) => {
                        data["until"] = level.into();
                        data["master_cleanup"] = client.retire_master(host, &stop).into();
                        check()?;
                        return Ok(data);
                    }
                    Err(e)
                        if matches!(
                            e.code,
                            "SSH_UNREACHABLE"
                                | "REMOTE_EXECUTION_UNKNOWN"
                                | "HELPER_PREPARATION_FAILED"
                                | "CONTEXT_CHANGED"
                        ) => {}
                    Err(e) => return Err(e),
                }
            }
            Err(e) if !e.retryable => return Err(e),
            _ => {}
        }
        for _ in 0..5 {
            check()?;
            std::thread::sleep(
                Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }
}
