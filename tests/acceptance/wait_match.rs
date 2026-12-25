//! Acceptance for streaming log condition wakeup (`--until-match`) on `run wait` and `run start`.
use crate::mcp::Mcp;
use crate::support::{Harness, envelope, envelope_with_stdin, want_code};
use serde_json::json;

fn setup(name: &str) -> Result<Harness, String> {
    let h = Harness::open(name)?;
    crate::hosts::local_host(&h)?;
    let state = h.path("remote-state");
    Ok(h.env("RHOST_REMOTE_STATE", &state.to_string_lossy()))
}

#[test]
fn fixed_match_wakes_immediately_while_run_stays_alive() -> Result<(), String> {
    let h = setup("wait-match-fixed")?;
    let cwd = h.path("").to_string_lossy().into_owned();
    let command = "printf 'booting\\n'
sleep 0.15
printf 'server READY on :8080\\n'
attempt=0
while [ \"$attempt\" -lt 300 ] && [ -d \"$PWD\" ]; do
    if [ -e finish ]; then printf 'bye\\n'; exit 17; fi
    attempt=$((attempt + 1))
    sleep 0.05
done
exit 1";

    // 1. run wait --until-match wakes up while Run stays running.
    let (_, launched) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            &cwd,
            "--command",
            command,
            "--json",
        ],
    )?;
    assert_eq!(launched["ok"], true, "{launched}");
    let id = launched["data"]["run"]["run_id"]
        .as_str()
        .ok_or("run id")?
        .to_owned();

    let (outcome, waited) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            &id,
            "--timeout",
            "10s",
            "--until-match",
            "READY",
            "--json",
        ],
    )?;
    assert_eq!(outcome.status, 0, "{waited}");
    assert_eq!(waited["ok"], true, "{waited}");
    assert_eq!(waited["data"]["run"]["status"], "running", "{waited}");
    assert_eq!(waited["data"]["match"]["matched"], true, "{waited}");
    assert_eq!(waited["data"]["match"]["mode"], "fixed");
    assert_eq!(waited["data"]["match"]["stream"], "stdout");
    assert_eq!(waited["data"]["match"]["offset"], 15);
    assert_eq!(waited["data"]["match"]["next"], 30);
    assert_eq!(waited["data"]["match"]["line"], "server READY on :8080");
    assert_eq!(waited["data"]["match"]["truncated"], false);
    assert_eq!(waited["data"]["stdout"]["next"], 30);

    // Confirm the remote Run is still alive after wakeup.
    let (_, watched) = envelope(&h, &["run", "watch", "gpu", &id, "--wait", "0s", "--json"])?;
    assert_eq!(watched["data"]["run"]["status"], "running", "{watched}");

    // Release the Run and verify it finishes cleanly with its own exit code.
    h.write("finish", "", None)?;
    let (done_out, done) = envelope(
        &h,
        &["run", "wait", "gpu", &id, "--timeout", "10s", "--json"],
    )?;
    assert_eq!(done_out.status, 17, "{done}");
    assert_eq!(done["data"]["run"]["completion"]["exit_code"], 17);

    // 2. run start --wait --until-match wakes up while Run stays running.
    std::fs::remove_file(h.path("finish")).map_err(|e| e.to_string())?;
    let (start_out, started) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            &cwd,
            "--wait",
            "10s",
            "--until-match",
            "READY",
            "--command",
            command,
            "--json",
        ],
    )?;
    assert_eq!(start_out.status, 0, "{started}");
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["data"]["run"]["status"], "running", "{started}");
    assert_eq!(started["data"]["match"]["matched"], true, "{started}");
    assert_eq!(started["data"]["match"]["stream"], "stdout");
    assert_eq!(started["data"]["match"]["offset"], 15);
    assert_eq!(started["data"]["match"]["next"], 30);
    assert_eq!(started["data"]["match"]["line"], "server READY on :8080");
    let id2 = started["data"]["run"]["run_id"]
        .as_str()
        .ok_or("run id 2")?
        .to_owned();
    let (_, alive) = envelope(&h, &["run", "watch", "gpu", &id2, "--wait", "0s", "--json"])?;
    assert_eq!(alive["data"]["run"]["status"], "running", "{alive}");
    h.write("finish", "", None)?;
    let (done2, _) = envelope(
        &h,
        &["run", "wait", "gpu", &id2, "--timeout", "10s", "--json"],
    )?;
    assert_eq!(done2.status, 17);
    Ok(())
}

#[test]
fn regex_match_and_stream_filter_wake_on_matching_stream_only() -> Result<(), String> {
    let h = setup("wait-match-regex-stream")?;
    let cwd = h.path("").to_string_lossy().into_owned();
    let command = "printf 'port=8080 on stdout\\n'
sleep 0.1
printf 'worker listening on :9443\\n' >&2
attempt=0
while [ \"$attempt\" -lt 300 ] && [ -d \"$PWD\" ]; do
    if [ -e finish ]; then exit 0; fi
    attempt=$((attempt + 1))
    sleep 0.05
done
exit 1";

    let (_, launched) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            &cwd,
            "--command",
            command,
            "--json",
        ],
    )?;
    let id = launched["data"]["run"]["run_id"]
        .as_str()
        .ok_or("run id")?
        .to_owned();

    // Filter strictly to stderr with POSIX ERE regex; stdout line must be ignored.
    let (outcome, waited) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            &id,
            "--timeout",
            "10s",
            "--until-match",
            "(server|worker) listening on :[0-9]{4}",
            "--match-regex",
            "--match-stream",
            "stderr",
            "--json",
        ],
    )?;
    assert_eq!(outcome.status, 0, "{waited}");
    assert_eq!(waited["data"]["run"]["status"], "running", "{waited}");
    assert_eq!(waited["data"]["match"]["matched"], true, "{waited}");
    assert_eq!(waited["data"]["match"]["mode"], "regex");
    assert_eq!(waited["data"]["match"]["stream"], "stderr");
    assert_eq!(waited["data"]["match"]["offset"], 0);
    assert_eq!(waited["data"]["match"]["next"], 26);
    assert_eq!(waited["data"]["match"]["line"], "worker listening on :9443");

    h.write("finish", "", None)?;
    let (done, _) = envelope(
        &h,
        &["run", "wait", "gpu", &id, "--timeout", "10s", "--json"],
    )?;
    assert_eq!(done.status, 0);
    Ok(())
}

#[test]
fn from_offset_and_last_cursor_match_only_new_output() -> Result<(), String> {
    let h = setup("wait-match-cursor")?;
    let cwd = h.path("").to_string_lossy().into_owned();
    let command = "printf 'epoch 1 DONE\\n'
attempt=0
while [ \"$attempt\" -lt 300 ] && [ -d \"$PWD\" ]; do
    if [ -e step2 ]; then printf 'epoch 2 DONE\\n'; break; fi
    attempt=$((attempt + 1))
    sleep 0.05
done
attempt=0
while [ \"$attempt\" -lt 300 ] && [ -d \"$PWD\" ]; do
    if [ -e finish ]; then exit 0; fi
    attempt=$((attempt + 1))
    sleep 0.05
done
exit 1";

    let (_, launched) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            &cwd,
            "--command",
            command,
            "--json",
        ],
    )?;
    let id = launched["data"]["run"]["run_id"]
        .as_str()
        .ok_or("run id")?
        .to_owned();

    // First wait catches epoch 1 DONE and advances the caller cursor to byte 13.
    let (_, first) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            &id,
            "--timeout",
            "10s",
            "--until-match",
            "DONE",
            "--json",
        ],
    )?;
    assert_eq!(first["data"]["match"]["matched"], true, "{first}");
    assert_eq!(first["data"]["match"]["line"], "epoch 1 DONE");
    assert_eq!(first["data"]["match"]["next"], 13);

    // Waiting from `last` before step2 must NOT re-match epoch 1.
    let (timed_out, expired) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            &id,
            "--timeout",
            "1500ms",
            "--until-match",
            "DONE",
            "--from-offset",
            "last",
            "--json",
        ],
    )?;
    assert_eq!(timed_out.status, 124, "{expired}");
    assert_eq!(expired["error"]["code"], "REMOTE_COMMAND_TIMEOUT");
    assert_eq!(expired["data"]["match"]["matched"], false, "{expired}");
    assert_eq!(expired["data"]["stdout"]["next"], 13);

    // Emit step 2 and resume from `last` — matches epoch 2 DONE at offset 21, next 26.
    h.write("step2", "", None)?;
    let (out2, second) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            &id,
            "--timeout",
            "10s",
            "--until-match",
            "DONE",
            "--from-offset",
            "last",
            "--json",
        ],
    )?;
    assert_eq!(out2.status, 0, "{second}");
    assert_eq!(second["data"]["match"]["matched"], true, "{second}");
    assert_eq!(second["data"]["match"]["line"], "epoch 2 DONE");
    assert_eq!(second["data"]["match"]["offset"], 21);
    assert_eq!(second["data"]["match"]["next"], 26);

    h.write("finish", "", None)?;
    let (done, _) = envelope(
        &h,
        &["run", "wait", "gpu", &id, "--timeout", "10s", "--json"],
    )?;
    assert_eq!(done.status, 0);
    Ok(())
}

#[test]
fn exit_before_match_and_timeout_before_match_preserve_honest_evidence() -> Result<(), String> {
    let h = setup("wait-match-exit-timeout")?;
    let cwd = h.path("").to_string_lossy().into_owned();

    // 1. Run exits before matching on `run wait`.
    let (_, launched) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            &cwd,
            "--command",
            "printf 'never matches\\n'; exit 23",
            "--json",
        ],
    )?;
    let id = launched["data"]["run"]["run_id"]
        .as_str()
        .ok_or("run id")?
        .to_owned();
    let (wait_exit, waited) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            &id,
            "--timeout",
            "10s",
            "--until-match",
            "READY",
            "--json",
        ],
    )?;
    assert_eq!(wait_exit.status, 23, "{waited}");
    assert_eq!(waited["ok"], true, "{waited}");
    assert_eq!(waited["data"]["run"]["status"], "exited");
    assert_eq!(waited["data"]["run"]["completion"]["exit_code"], 23);
    assert_eq!(waited["data"]["match"]["matched"], false);
    assert_eq!(waited["data"]["match"]["stream"], serde_json::Value::Null);
    assert_eq!(waited["data"]["stdout"]["next"], 14);

    // 2. Run exits before matching on `run start --wait --until-match`.
    let (start_exit, started_exit) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            &cwd,
            "--wait",
            "10s",
            "--until-match",
            "READY",
            "--command",
            "printf 'done without marker\\n'; exit 7",
            "--json",
        ],
    )?;
    assert_eq!(start_exit.status, 0, "{started_exit}");
    assert_eq!(started_exit["ok"], true, "{started_exit}");
    assert_eq!(started_exit["data"]["run"]["status"], "exited");
    assert_eq!(started_exit["data"]["run"]["completion"]["exit_code"], 7);
    assert_eq!(started_exit["data"]["match"]["matched"], false);

    // 3. Timeout expires before matching on `run start --wait` and `run wait --timeout`.
    let long_cmd = "printf 'still booting\\n'
attempt=0
while [ \"$attempt\" -lt 300 ] && [ -d \"$PWD\" ]; do
    if [ -e finish ]; then exit 0; fi
    attempt=$((attempt + 1))
    sleep 0.05
done
exit 1";
    let (start_to, started_running) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            &cwd,
            "--wait",
            "1500ms",
            "--until-match",
            "NEVER_HAPPENS",
            "--command",
            long_cmd,
            "--json",
        ],
    )?;
    assert_eq!(start_to.status, 0, "{started_running}");
    assert_eq!(started_running["ok"], true, "{started_running}");
    assert_eq!(started_running["data"]["run"]["status"], "running");
    assert_eq!(started_running["data"]["match"]["matched"], false);
    assert_eq!(started_running["data"]["stdout"]["next"], 14);
    let long_id = started_running["data"]["run"]["run_id"]
        .as_str()
        .ok_or("long id")?
        .to_owned();

    let (wait_to, timed_out) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            &long_id,
            "--timeout",
            "1500ms",
            "--until-match",
            "NEVER_HAPPENS",
            "--json",
        ],
    )?;
    assert_eq!(wait_to.status, 124, "{timed_out}");
    assert_eq!(timed_out["ok"], false, "{timed_out}");
    assert_eq!(timed_out["error"]["code"], "REMOTE_COMMAND_TIMEOUT");
    assert_eq!(timed_out["data"]["run"]["status"], "running");
    assert_eq!(timed_out["data"]["match"]["matched"], false);
    assert_eq!(timed_out["data"]["stdout"]["next"], 14);

    h.write("finish", "", None)?;
    let (done, _) = envelope(
        &h,
        &["run", "wait", "gpu", &long_id, "--timeout", "10s", "--json"],
    )?;
    assert_eq!(done.status, 0);
    Ok(())
}

#[test]
fn invalid_pattern_and_non_waited_until_match_refuse_before_ssh() -> Result<(), String> {
    let h = setup("wait-match-refuse")?;
    let key = format!("2000000000-{}", "a".repeat(64));

    let cli_cases: &[&[&str]] = &[
        // Non-waited run start with --until-match.
        &[
            "run",
            "start",
            "gpu",
            "--until-match",
            "READY",
            "--command",
            "echo hi",
            "--json",
        ],
        // Explicit zero wait on run start with --until-match.
        &[
            "run",
            "start",
            "gpu",
            "--wait",
            "0",
            "--until-match",
            "READY",
            "--command",
            "echo hi",
            "--json",
        ],
        // Zero timeout on run wait with --until-match.
        &[
            "run",
            "wait",
            "gpu",
            &key,
            "--timeout",
            "0",
            "--until-match",
            "READY",
            "--json",
        ],
        // Invalid regex patterns.
        &[
            "run",
            "wait",
            "gpu",
            &key,
            "--timeout",
            "5s",
            "--until-match",
            "[unclosed",
            "--match-regex",
            "--json",
        ],
        &[
            "run",
            "start",
            "gpu",
            "--wait",
            "5s",
            "--until-match",
            "(abc",
            "--match-mode",
            "regex",
            "--command",
            "echo hi",
            "--json",
        ],
        // Modifier flags without --until-match.
        &["run", "wait", "gpu", &key, "--match-regex", "--json"],
        &[
            "run",
            "wait",
            "gpu",
            &key,
            "--match-stream",
            "stderr",
            "--json",
        ],
        &["run", "wait", "gpu", &key, "--from-offset", "10", "--json"],
        // Conflicting --match-regex + --match-mode fixed.
        &[
            "run",
            "wait",
            "gpu",
            &key,
            "--until-match",
            "READY",
            "--match-regex",
            "--match-mode",
            "fixed",
            "--json",
        ],
        // Conflicting --from-offset + --stdout-since.
        &[
            "run",
            "wait",
            "gpu",
            &key,
            "--until-match",
            "READY",
            "--from-offset",
            "0",
            "--stdout-since",
            "0",
            "--json",
        ],
        // Empty --until-match.
        &["run", "wait", "gpu", &key, "--until-match", "", "--json"],
    ];

    for argv in cli_cases {
        let (outcome, body) = envelope(&h, argv)?;
        assert_eq!(outcome.status, 255, "{argv:?}: {body}");
        want_code(&body, "USAGE_ERROR")?;
    }

    // Structured JSON request refusal for invalid regex and non-waited start.
    for req in [
        json!({
            "schema_version": 10,
            "operation": "run.wait",
            "host": "gpu",
            "params": {
                "run_id": key,
                "timeout_ms": 5000,
                "until_match": "a{5,2}",
                "match_mode": "regex"
            }
        }),
        json!({
            "schema_version": 10,
            "operation": "run.start",
            "host": "gpu",
            "params": {
                "program": {"argv": ["/bin/true"]},
                "wait_ms": 0,
                "until_match": "READY"
            }
        }),
    ] {
        let (_, body) =
            envelope_with_stdin(&h, &["request", "--from", "-"], req.to_string().as_bytes())?;
        want_code(&body, "USAGE_ERROR")?;
    }

    assert!(
        h.tool_calls("ssh").is_empty(),
        "invalid match inputs must refuse before SSH"
    );
    Ok(())
}

#[test]
fn mcp_rhost_run_wait_and_start_until_match_parity() -> Result<(), String> {
    let h = setup("wait-match-mcp")?;
    let cwd = h.path("").to_string_lossy().into_owned();
    let command = "printf 'line1\\n'
sleep 0.1
printf 'MCP_READY 42\\n' >&2
attempt=0
while [ \"$attempt\" -lt 300 ] && [ -d \"$PWD\" ]; do
    if [ -e finish ]; then exit 0; fi
    attempt=$((attempt + 1))
    sleep 0.05
done
exit 1";
    let mut m = Mcp::open(&h)?;

    // Invalid regex over MCP refuses with USAGE_ERROR before SSH.
    let bad = m.call(
        2,
        "rhost_run",
        json!({
            "host": "gpu",
            "action": "start",
            "cwd": cwd,
            "wait_ms": 5000,
            "until_match": "*invalid",
            "match_mode": "regex",
            "program": {"argv": ["/bin/true"]}
        }),
    )?;
    want_code(&bad, "USAGE_ERROR")?;
    assert!(h.tool_calls("ssh").is_empty());

    // Start with until_match over MCP.
    let started = m.call(
        3,
        "rhost_run",
        json!({
            "host": "gpu",
            "action": "start",
            "cwd": cwd,
            "wait_ms": 10000,
            "until_match": "MCP_READY [0-9]+",
            "match_mode": "regex",
            "match_stream": "stderr",
            "program": {"interpreter": "/bin/sh", "script": command, "login": false}
        }),
    )?;
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["data"]["run"]["status"], "running", "{started}");
    assert_eq!(started["data"]["match"]["matched"], true, "{started}");
    assert_eq!(started["data"]["match"]["stream"], "stderr");
    assert_eq!(started["data"]["match"]["line"], "MCP_READY 42");
    let id = started["data"]["run"]["run_id"]
        .as_str()
        .ok_or("run_id")?
        .to_owned();

    // Wait from offset 0 on stdout for line1 over MCP.
    let waited = m.call(
        4,
        "rhost_run",
        json!({
            "host": "gpu",
            "action": "wait",
            "run_id": id,
            "timeout_ms": 5000,
            "until_match": "line1",
            "match_stream": "stdout",
            "from_offset": 0
        }),
    )?;
    assert_eq!(waited["ok"], true, "{waited}");
    assert_eq!(waited["data"]["match"]["matched"], true, "{waited}");
    assert_eq!(waited["data"]["match"]["stream"], "stdout");
    assert_eq!(waited["data"]["match"]["line"], "line1");

    h.write("finish", "", None)?;
    let done = m.call(
        5,
        "rhost_run",
        json!({"host": "gpu", "action": "wait", "run_id": id, "timeout_ms": 10000}),
    )?;
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(done["data"]["run"]["completion"]["exit_code"], 0);
    Ok(())
}
