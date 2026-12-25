//! Full public request path with real helpers and a hermetic SSH process stand-in.
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
struct Fixture {
    root: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let parent = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|e| panic!("temporary directory: {e}"));
        let root = parent.join(format!(
            "run-cli-{}-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_else(|e| panic!("time: {e}"))
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("bin")).unwrap_or_else(|e| panic!("fixture: {e}"));
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .unwrap_or_else(|e| panic!("fixture root mode: {e}"));
        let ssh = root.join("bin/ssh");
        std::fs::write(
            &ssh,
            b"#!/bin/sh\nfor arg do last=$arg; done\nexec /bin/sh -c \"$last\"\n",
        )
        .unwrap_or_else(|e| panic!("SSH: {e}"));
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700))
            .unwrap_or_else(|e| panic!("mode: {e}"));
        Self { root }
    }
    fn spawn(&self, request: &Value) -> std::process::Child {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args(["request", "--from", "-"])
            .env("HOME", &self.root)
            .env("XDG_CONFIG_HOME", self.root.join(".config"))
            .env_remove("RHOST_POLICY")
            .env("RHOST_REMOTE_STATE", self.root.join("state"))
            .env("RHOST_CACHE_DIR", self.root.join("transport"))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.root.join("bin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("CLI: {e}"));
        child
            .stdin
            .take()
            .unwrap_or_else(|| panic!("stdin"))
            .write_all(request.to_string().as_bytes())
            .unwrap_or_else(|e| panic!("request: {e}"));
        child
    }
    fn request(&self, request: &Value) -> Value {
        let output = self
            .spawn(request)
            .wait_with_output()
            .unwrap_or_else(|e| panic!("wait: {e}"));
        assert!(output.stderr.is_empty(), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| panic!("response: {e}: {output:?}"));
        let schema: Value = serde_json::from_str(include_str!("../schemas/result-v10.schema.json"))
            .unwrap_or_else(|e| panic!("schema: {e}"));
        let validator =
            jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("validator: {e}"));
        assert!(validator.is_valid(&value), "schema rejected {value}");
        assert_eq!(output.status.success(), value["ok"] == true);
        value
    }
}

#[test]
fn cancelling_an_observer_preserves_the_remote_run() {
    let f = Fixture::new();
    let envelope = |operation: &str, params: Value| json!({"schema_version":10,"operation":operation,"host":"gpu","params":params});
    let prepared = f.request(&envelope("helper.prepare", json!({})));
    let generation = prepared["data"]["generation"].clone();
    let expiry = prepared["data"]["remote_time_unix"]
        .as_u64()
        .unwrap_or_else(|| panic!("time"))
        + 3600;
    let key = format!("{expiry}-{}", "c".repeat(64));
    let started=f.request(&envelope("run.start",json!({"generation":generation,"key":key,"expires_unix":expiry,"cwd":f.root,
        "program":{"argv":["/bin/sh","-c","while [ ! -f release ]; do sleep 0.05; done; printf finished"]},
        "environment":{"inherit":false,"values":{}},"deadline_ms":10000})));
    assert_eq!(started["ok"], true, "{started}");
    let observer = f.spawn(&envelope(
        "run.poll",
        json!({"generation":generation,"run_id":key,"wait_ms":30000}),
    ));
    std::thread::sleep(std::time::Duration::from_millis(200));
    let signalled = Command::new("kill")
        .args(["-INT", &observer.id().to_string()])
        .status()
        .unwrap_or_else(|e| panic!("signal: {e}"));
    assert!(signalled.success());
    let stopped = observer
        .wait_with_output()
        .unwrap_or_else(|e| panic!("wait: {e}"));
    assert!(!stopped.status.success());
    let stopped: Value = serde_json::from_slice(&stopped.stdout)
        .unwrap_or_else(|e| panic!("cancel: {e}: {stopped:?}"));
    assert_eq!(stopped["error"]["code"], "REMOTE_COMMAND_CANCELLED");
    let live = f.request(&envelope(
        "run.poll",
        json!({"generation":generation,"run_id":key}),
    ));
    assert_eq!(live["data"]["run"]["status"], "running", "{live}");
    std::fs::write(f.root.join("release"), b"continue").unwrap_or_else(|e| panic!("release: {e}"));
    let mut completed = false;
    for _ in 0..20 {
        let result = f.request(&envelope(
            "run.poll",
            json!({"generation":generation,"run_id":key,"wait_ms":1000}),
        ));
        if result["data"]["run"]["status"] == "exited" {
            assert_eq!(result["data"]["run"]["completion"]["exit_code"], 0);
            assert_eq!(result["data"]["stdout"]["content"], "finished");
            completed = true;
            break;
        }
    }
    assert!(completed);
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[test]
fn public_requests_recover_completed_runs_and_refuse_a_changed_retry() {
    let f = Fixture::new();
    let envelope = |operation: &str, params: Value| json!({"schema_version":10,"operation":operation,"host":"gpu","params":params});
    let prepared = f.request(&envelope("helper.prepare", json!({})));
    assert_eq!(prepared["ok"], true, "{prepared}");
    let generation = prepared["data"]["generation"].clone();
    let expiry = prepared["data"]["remote_time_unix"]
        .as_u64()
        .unwrap_or_else(|| panic!("time"))
        + 3600;
    let key = format!("{expiry}-{}", "a".repeat(64));
    let mut params = json!({"generation":generation,"key":key,"expires_unix":expiry,"cwd":"/tmp","program":{"argv":["/bin/sh","-c","printf 'stdout'; printf 'stderr' >&2; exit 9"]},"environment":{"inherit":false,"values":{}},"wait_ms":3000});
    let completed = f.request(&envelope("run.start", params.clone()));
    assert_eq!(completed["ok"], true, "{completed}");
    assert_eq!(completed["data"]["run"]["completion"]["exit_code"], 9);
    assert_eq!(completed["data"]["stdout"]["content"], "stdout");
    assert_eq!(completed["data"]["stderr"]["content"], "stderr");
    let polled = f.request(&envelope(
        "run.poll",
        json!({"generation":generation,"run_id":key,"stdout_since":3}),
    ));
    assert_eq!(polled["ok"], true, "{polled}");
    assert_eq!(polled["data"]["stdout"]["content"], "out");
    params["wait_ms"] = json!(0);
    let retried = f.request(&envelope("run.start", params.clone()));
    assert_eq!(retried["ok"], true, "{retried}");
    params["program"] = json!({"argv":["/bin/sh","-c","exit 0"]});
    let conflict = f.request(&envelope("run.start", params));
    assert_eq!(conflict["error"]["code"], "IDEMPOTENCY_CONFLICT");
}

fn message(operation: &str, params: Value) -> Value {
    json!({"schema_version":10,"operation":operation,"host":"gpu","params":params})
}
fn namespace(f: &Fixture) -> (Value, u64) {
    let v = f.request(&message("helper.prepare", json!({})));
    assert_eq!(v["ok"], true, "{v}");
    (
        v["data"]["generation"].clone(),
        v["data"]["remote_time_unix"]
            .as_u64()
            .unwrap_or_else(|| panic!("time"))
            + 3600,
    )
}
fn launch(f: &Fixture, g: &Value, expiry: u64, script: &str) -> Value {
    json!({"generation":g,"key":format!("{expiry}-{}","e".repeat(64)),"expires_unix":expiry,"cwd":f.root,
        "program":{"argv":["/bin/sh","-c",script]},"environment":{"inherit":false,"values":{}},"wait_ms":1000,"deadline_ms":15000})
}
fn finished(f: &Fixture, g: &Value, key: &Value) -> Value {
    for _ in 0..100 {
        let result = f.request(&message(
            "run.poll",
            json!({"generation":g,"run_id":key,"wait_ms":1000}),
        ));
        assert_eq!(result["ok"], true, "{result}");
        if result["data"]["run"]["status"] == "exited" && result["data"]["stdout"]["open"] == false
        {
            return result["data"].clone();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("completion and closed streams were not observed");
}

#[test]
fn output_quota_preserves_source_counts_and_explicit_gaps() {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let params = launch(
        &f,
        &g,
        expiry,
        "dd if=/dev/zero bs=1048576 count=65 2>/dev/null",
    );
    let key = params["key"].clone();
    assert_eq!(f.request(&message("run.start", params))["ok"], true);
    let done = finished(&f, &g, &key);
    assert_eq!(done["run"]["completion"]["exit_code"], 0);
    assert_eq!(done["stdout"]["observed_bytes"], 65 * 1048576);
    assert_eq!(done["stdout"]["next"], 4096);
    assert_eq!(done["stdout"]["incomplete"], true);
    let retained = 64 * 1048576;
    let followed = f.request(&message(
        "run.watch",
        json!({
            "generation":g,"run_id":key,"stdout_since":retained-4,"max_bytes":4,"wait_ms":0
        }),
    ));
    assert_eq!(followed["ok"], true, "{followed}");
    assert_eq!(followed["data"]["stdout"]["from"], retained - 4);
    assert_eq!(followed["data"]["stdout"]["next"], retained);
    assert_eq!(followed["data"]["stdout"]["content_base64"], "AAAAAA==");
    assert_eq!(followed["data"]["stdout"]["unavailable_after"], 1048576);
    let log = f
        .root
        .join("state/runs")
        .join(key.as_str().unwrap_or_else(|| panic!("key")))
        .join("stdout");
    assert_eq!(
        std::fs::metadata(log)
            .unwrap_or_else(|e| panic!("log: {e}"))
            .len(),
        64 * 1048576
    );
}

#[test]
fn run_log_write_failures_keep_observed_counts_and_gaps() {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    // Existing cached bytes are prepared before imposing a per-file write
    // limit. Ignored SIGXFSZ makes write return EFBIG, the monitor's normal
    // storage-error path, while small completion records can still persist.
    std::fs::write(f.root.join("bin/ssh"), b"#!/bin/sh\ntrap '' XFSZ\nulimit -f 64\nfor arg do last=$arg; done\nexec /bin/sh -c \"$last\"\n").unwrap_or_else(|e| panic!("SSH: {e}"));
    let params = launch(
        &f,
        &g,
        expiry,
        "dd if=/dev/zero bs=1048576 count=1 2>/dev/null",
    );
    let key = params["key"].clone();
    assert_eq!(f.request(&message("run.start", params))["ok"], true);
    let done = finished(&f, &g, &key);
    assert_eq!(done["run"]["completion"]["exit_code"], 0);
    assert_eq!(done["stdout"]["observed_bytes"], 1048576);
    assert_eq!(done["stdout"]["incomplete"], true);
    let log = f
        .root
        .join("state/runs")
        .join(key.as_str().unwrap_or_else(|| panic!("key")))
        .join("stdout");
    let kept = std::fs::metadata(log)
        .unwrap_or_else(|e| panic!("log: {e}"))
        .len();
    assert!(
        kept > 0 && kept <= 65536,
        "retained {kept} after write failure"
    );
}

#[test]
fn expiry_survives_pruning_and_namespace_guards_refuse_replacement_state() {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let params = launch(&f, &g, expiry, "printf x >> once");
    let key = params["key"].clone();
    assert_eq!(f.request(&message("run.start", params.clone()))["ok"], true);
    assert_eq!(finished(&f, &g, &key)["run"]["completion"]["exit_code"], 0);
    let wrong = f.request(&message("run.list", json!({"generation":"0".repeat(32)})));
    assert_eq!(wrong["error"]["code"], "NAMESPACE_MISMATCH");
    std::fs::write(f.root.join("state/clock"), (expiry + 1).to_be_bytes())
        .unwrap_or_else(|e| panic!("clock: {e}"));
    let pruned = f.request(&message("run.prune", json!({"generation":g})));
    assert_eq!(pruned["data"]["removed"], json!([key]));
    let retry = f.request(&message("run.start", params));
    assert_eq!(retry["error"]["code"], "REQUEST_EXPIRED");
    assert_eq!(
        std::fs::read(f.root.join("once")).unwrap_or_else(|e| panic!("effects: {e}")),
        b"x"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn monitor_death_never_authorizes_a_duplicate_or_saved_pid_signal() {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let params = launch(
        &f,
        &g,
        expiry,
        "printf '%s' \"$PPID\" > monitor; printf x >> once; i=0; while [ ! -f release ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; printf done > child-finished",
    );
    let key = params["key"].clone();
    assert_eq!(f.request(&message("run.start", params.clone()))["ok"], true);
    let monitor =
        std::fs::read_to_string(f.root.join("monitor")).unwrap_or_else(|e| panic!("monitor: {e}"));
    let identity = PathBuf::from("/proc").join(&monitor).join("cwd");
    let expected = f
        .root
        .join("state/runs")
        .join(key.as_str().unwrap_or_else(|| panic!("key")));
    assert_eq!(
        std::fs::read_link(identity).unwrap_or_else(|e| panic!("identity: {e}")),
        expected
    );
    assert!(
        Command::new("kill")
            .args(["-KILL", &monitor])
            .status()
            .unwrap_or_else(|e| panic!("kill: {e}"))
            .success()
    );
    let lost = f.request(&message("run.poll", json!({"generation":g,"run_id":key})));
    assert_eq!(lost["data"]["run"]["status"], "lost");
    let waited = f
        .spawn(&message(
            "run.wait",
            json!({"generation":g,"run_id":key,"timeout_ms":5000}),
        ))
        .wait_with_output()
        .unwrap_or_else(|e| panic!("wait for lost Run: {e}"));
    assert_eq!(waited.status.code(), Some(255));
    let waited: Value =
        serde_json::from_slice(&waited.stdout).unwrap_or_else(|e| panic!("lost Run envelope: {e}"));
    assert_eq!(waited["ok"], true);
    assert_eq!(waited["data"]["run"]["status"], "lost");
    let retry = f.request(&message("run.start", params));
    assert_eq!(retry["data"]["run"]["status"], "lost");
    assert_eq!(
        std::fs::read(f.root.join("once")).unwrap_or_else(|e| panic!("effects: {e}")),
        b"x"
    );
    let refused = f.request(&message(
        "run.signal",
        json!({"generation":g,"run_id":key,"signal":"KILL"}),
    ));
    assert_eq!(refused["error"]["code"], "RUN_CONTROL_UNAVAILABLE");
    std::fs::write(f.root.join("release"), b"release").unwrap_or_else(|e| panic!("release: {e}"));
    for _ in 0..100 {
        if f.root.join("child-finished").exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("orphaned fixture child did not exit");
}

#[cfg(target_os = "linux")]
#[test]
fn autopsy_links_live_pipe_ends_and_retains_terminal_usage() {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let mut params = launch(&f, &g, expiry, "sleep 10 | cat");
    params["wait_ms"] = 250.into();
    let key = params["key"].clone();
    let target = json!({"generation":g,"run_id":key});
    let started = f.request(&message("run.start", params));
    assert_eq!(started["data"]["run"]["status"], "running", "{started}");
    let live = f.request(&message("run.autopsy", target.clone()));
    let evidence = &live["data"]["live"];
    assert!(
        evidence["processes"]
            .as_array()
            .is_some_and(|ps| ps.len() >= 2),
        "{live}"
    );
    assert!(
        evidence["links"].as_array().is_some_and(|links| links
            .iter()
            .any(|link| link["kind"] == "pipe"
                && link["mode"] == "read"
                && link["peer_pids"].as_array().is_some_and(|p| !p.is_empty()))),
        "{live}"
    );
    let signalled = f.request(&message(
        "run.signal",
        json!({"generation":g,"run_id":key,"signal":"KILL"}),
    ));
    assert_eq!(signalled["ok"], true);
    let done = finished(&f, &g, &key);
    assert_eq!(done["run"]["completion"]["signal"], 9);
    assert!(done["run"]["resources"]["rusage"]["max_rss_kib"].is_u64());
    assert!(done["run"]["resources"]["memory_peak_bytes"].is_null());
    let terminal = f.request(&message("run.autopsy", target));
    assert_eq!(terminal["data"]["run"], done["run"]);
    assert!(terminal["data"]["live"].is_null());
}

#[cfg(not(target_os = "linux"))]
#[test]
fn non_linux_refuses_live_autopsy_and_linux_only_run_options_before_exec() -> std::io::Result<()> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let marker = f.root.join("must-not-run");
    let script = format!("printf ran > {}", marker.display());

    // cgroup containment must return UNSUPPORTED before exec on non-Linux hosts.
    let mut cgroup = launch(&f, &g, expiry, &script);
    cgroup["containment"] = "cgroup".into();
    let cgroup_res = f.request(&message("run.start", cgroup));
    assert_eq!(cgroup_res["ok"], false, "{cgroup_res}");
    assert_eq!(cgroup_res["error"]["code"], "UNSUPPORTED", "{cgroup_res}");
    assert!(!marker.exists());

    // ephemeral must return UNSUPPORTED before exec on non-Linux hosts.
    let cwd = f.root.join("ephemeral-cwd");
    std::fs::create_dir(&cwd)?;
    let mut eph = launch(&f, &g, expiry, &script);
    eph["cwd"] = json!(cwd);
    eph["ephemeral"] = true.into();
    let eph_res = f.request(&message("run.start", eph));
    assert_eq!(eph_res["ok"], false, "{eph_res}");
    assert_eq!(eph_res["error"]["code"], "UNSUPPORTED", "{eph_res}");
    assert!(!marker.exists());

    // Live autopsy returns UNSUPPORTED_REMOTE_OS; terminal autopsy returns wait4 rusage.
    let mut params = launch(&f, &g, expiry, "sleep 10");
    params["wait_ms"] = 250.into();
    let key = params["key"].clone();
    let target = json!({"generation":g,"run_id":key});
    let started = f.request(&message("run.start", params));
    assert_eq!(started["data"]["run"]["status"], "running", "{started}");
    let live = f.request(&message("run.autopsy", target.clone()));
    assert_eq!(live["ok"], false, "{live}");
    assert_eq!(live["error"]["code"], "UNSUPPORTED_REMOTE_OS", "{live}");
    let signalled = f.request(&message(
        "run.signal",
        json!({"generation":g,"run_id":key,"signal":"KILL"}),
    ));
    assert_eq!(signalled["ok"], true, "{signalled}");
    let done = finished(&f, &g, &key);
    assert!(done["run"]["resources"]["rusage"]["max_rss_kib"].is_u64());
    assert!(done["run"]["resources"]["memory_peak_bytes"].is_null());
    let terminal = f.request(&message("run.autopsy", target));
    assert_eq!(terminal["ok"], true, "{terminal}");
    assert_eq!(terminal["data"]["run"], done["run"]);
    assert!(terminal["data"]["live"].is_null());
    Ok(())
}

#[test]
fn ephemeral_never_falls_back_and_detects_drift() -> std::io::Result<()> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let cwd = f.root.join("project");
    std::fs::create_dir(&cwd)?;
    std::fs::write(cwd.join("old"), "abc")?;
    std::fs::write(cwd.join("gone"), "x")?;
    let mut params = launch(
        &f,
        &g,
        expiry,
        "printf new > added; printf longer > old; rm gone",
    );
    params["cwd"] = json!(cwd);
    params["ephemeral"] = true.into();
    let result = f.request(&message("run.start", params.clone()));
    assert!(!cwd.join("added").exists());
    assert_eq!(std::fs::read(cwd.join("old"))?, b"abc");
    assert_eq!(std::fs::read(cwd.join("gone"))?, b"x");
    if result["ok"] == false {
        assert_eq!(result["error"]["code"], "UNSUPPORTED", "{result}");
        return Ok(());
    }
    let key = &params["key"];
    let receipt = &finished(&f, &g, key)["receipt"];
    assert_eq!(receipt["ephemeral_id"], *key);
    assert_eq!(
        receipt["changes"],
        json!([
            {"operation":"add","path":"added","byte_delta":3},
            {"operation":"delete","path":"gone","byte_delta":-1},
            {"operation":"modify","path":"old","byte_delta":3}
        ])
    );
    let target = json!({"generation":g,"run_id":key});
    std::fs::write(cwd.join("old"), "xyz")?;
    let conflict = f.request(&message("run.apply", target.clone()));
    assert_eq!(conflict["error"]["code"], "FILE_CONFLICT", "{conflict}");
    assert_eq!(std::fs::read(cwd.join("old"))?, b"xyz");
    assert!(!cwd.join("added").exists());
    assert_eq!(
        f.request(&message("run.discard", target))["data"]["decision"],
        "discarded"
    );
    Ok(())
}

#[test]
fn egress_is_scoped_to_the_start_channel() -> std::io::Result<()> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let mut params = launch(
        &f,
        &g,
        expiry,
        r#"test "$HTTP_PROXY" = "$http_proxy" && test "$HTTPS_PROXY" = "$https_proxy" && test "$ALL_PROXY" = "$all_proxy" && printf %s "$HTTP_PROXY""#,
    );
    params["egress_via_local"] = true.into();
    params["egress_allow"] = "example.org:80".into();
    let started = f.request(&message("run.start", params.clone()));
    assert_eq!(
        started["data"]["run"]["completion"]["exit_code"], 0,
        "{started}"
    );
    let url = started["data"]["stdout"]["content"]
        .as_str()
        .ok_or(std::io::ErrorKind::InvalidData)?;
    let endpoint = url
        .strip_prefix("http://")
        .ok_or(std::io::ErrorKind::InvalidData)?;
    let addr = endpoint
        .parse::<std::net::SocketAddr>()
        .map_err(|_| std::io::ErrorKind::InvalidData)?;
    assert!(addr.ip().is_loopback());
    assert!(std::net::TcpStream::connect(addr).is_err());
    params["egress_allow"] = "example.org:81".into();
    assert_eq!(
        f.request(&message("run.start", params))["error"]["code"],
        "IDEMPOTENCY_CONFLICT"
    );
    Ok(())
}

#[path = "run_cli/diff.rs"]
mod diff;
#[path = "run_cli/sandbox.rs"]
mod sandbox;

#[path = "run_cli/workspace.rs"]
mod workspace;

#[test]
fn confirmed_start_preserves_automatic_identity_on_failed_follow_or_receipt() -> std::io::Result<()>
{
    for ephemeral in [false, true] {
        let f = Fixture::new();
        let (g, _) = namespace(&f);
        let project = f.root.join("work");
        std::fs::create_dir(&project)?;
        let runs = f.root.join("state/runs");
        // Inject failure only after the zero-wait submission has been acknowledged.
        let fault = if ephemeral {
            "set -- *; mkdir \"$1/receipt\""
        } else {
            "mv */stdout saved-output; printf after"
        };
        let script = format!(
            "sleep 0.4; cd {} && {fault}",
            rhost::shell::quote(&runs.to_string_lossy())
        );
        let request = message(
            "run.start",
            json!({"cwd":project,"program":{"argv":["/bin/sh","-c",script]},
           "ephemeral":ephemeral,"wait_ms":5000,"until_match":"never"}),
        );
        let response = f.request(&request);
        if ephemeral && response["error"]["code"] == "UNSUPPORTED" {
            assert_eq!(response["ok"], false);
            continue;
        }
        assert_eq!(response["ok"], false, "{response}");
        assert_eq!(response["error"]["code"], "STATE_UNAVAILABLE", "{response}");
        assert_eq!(response["data"]["stale"], true, "{response}");
        assert_eq!(response["data"]["run"]["generation"], g);
        let id = response["data"]["run"]["run_id"]
            .as_str()
            .unwrap_or_default();
        assert!(!id.is_empty() && runs.join(id).join("status").is_file());
        assert_eq!(response["error"]["retryable"], false);
        assert_eq!(
            response["error"]["recovery"],
            json!({"stage":"observation","submission":"confirmed","action":"retry_observation"})
        );
    }
    Ok(())
}

#[test]
fn matching_consumes_only_selected_streams_and_requires_real_eof() {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let p = launch(
        &f,
        &g,
        expiry,
        "printf 'first\\nsecond\\n' >&2; printf 'READY\\n'",
    );
    let id = &p["key"];
    let launched = f.request(&message("run.start", p.clone()));
    assert_eq!(launched["ok"], true, "{launched}");
    let scan = |stream: &str, pattern: &str| {
        f.request(&message("run.wait",json!({"generation":g,"run_id":id,"until_match":pattern,"from_offset":"last","match_stream":stream,"timeout_ms":3000})))
    };
    let first = scan("stderr", "first");
    assert_eq!(first["data"]["stderr"]["next"], 6, "{first}");
    assert_eq!(first["data"]["stdout"]["next"], 0);
    let out = scan("stdout", "READY");
    assert_eq!(out["data"]["match"]["matched"], true, "{out}");
    assert_eq!(out["data"]["stderr"]["next"], 6);
    let second = scan("stderr", "second");
    assert_eq!(second["data"]["match"]["offset"], 6, "{second}");
    assert_eq!(second["data"]["stdout"]["next"], 6);

    let mut p = launch(&f, &g, expiry, "printf DONE; (sleep 1; printf later) &");
    p["key"] = json!(format!("{expiry}-{}", "7".repeat(64)));
    let launched = f.request(&message("run.start", p.clone()));
    assert_eq!(launched["ok"], true, "{launched}");
    let ended=f.request(&message("run.wait",json!({"generation":g,"run_id":p["key"],"until_match":"DONE$","match_mode":"regex","timeout_ms":3000})));
    assert_eq!(ended["data"]["match"]["matched"], false, "{ended}");
    assert_eq!(ended["data"]["run"]["status"], "exited");
    let _ = finished(&f, &g, &p["key"]);
}

#[test]
fn matching_data_survives_failure_later_in_the_same_follow() -> std::io::Result<()> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let p = launch(
        &f,
        &g,
        expiry,
        "printf 'READY\\nextra\\n'; printf ignored >&2",
    );
    let id = &p["key"];
    let started = f.request(&message("run.start", p.clone()));
    assert_eq!(started["ok"], true, "{started}");
    let _ = finished(&f, &g, id);
    // The helper sends stdout first. Opening stderr then fails before its final receipt.
    let dir = f
        .root
        .join("state/runs")
        .join(id.as_str().unwrap_or_default());
    std::fs::rename(dir.join("stderr"), dir.join("saved-err"))?;
    let matched = f.request(&message(
        "run.wait",
        json!({"generation":g,"run_id":id,
        "until_match":"READY","timeout_ms":3000}),
    ));
    assert_eq!(matched["ok"], true, "{matched}");
    assert_eq!(matched["data"]["match"]["matched"], true);
    assert_eq!(matched["data"]["stdout"]["next"], 6);
    assert_eq!(matched["data"]["stderr"]["next"], 0);
    Ok(())
}
