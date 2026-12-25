//! Run evidence is distinct from transport and stream completion.
use serde_json::{Value, json};

fn validator() -> jsonschema::Validator {
    let schema: Value = serde_json::from_str(include_str!("../schemas/result-v10.schema.json"))
        .unwrap_or_else(|error| panic!("schema JSON: {error}"));
    jsonschema::validator_for(&schema).unwrap_or_else(|error| panic!("schema: {error}"))
}

fn recovery() -> Value {
    json!({"stage":"unknown","submission":"may_have_submitted","action":"inspect_state"})
}

fn running() -> Value {
    let stream = json!({"from": 0, "next": 0, "observed_bytes": 0, "content_base64": "", "open": true, "incomplete": false});
    json!({"schema_version": 10, "operation": "run.poll", "ok": true, "host": "gpu", "error": null,
        "data": {"run": {"generation": "a".repeat(32), "run_id": format!("2000000000-{}", "b".repeat(64)), "status": "running", "containment":"pgid", "containment_populated":null}, "stdout": stream, "stderr": stream, "stale": false}})
}

#[test]
fn completion_does_not_imply_stream_eof_and_signal_is_not_an_exit_code() {
    let schema = validator();
    let mut result = running();
    assert!(schema.is_valid(&result));
    result["data"]["run"]["status"] = json!("exited");
    assert!(!schema.is_valid(&result));
    result["data"]["run"]["completion"] = json!({"exit_code": 0});
    assert!(schema.is_valid(&result));
    result["data"]["run"]["completion"] = json!({"signal": 15});
    assert!(schema.is_valid(&result));
    result["data"]["run"]["completion"] = json!({"signal": 15, "exit_code": 143});
    assert!(!schema.is_valid(&result));
}

#[test]
fn unknown_execution_never_carries_a_guessed_completion() {
    let schema = validator();
    for state in ["accepted", "starting", "running", "lost"] {
        let mut result = running();
        result["data"]["run"]["status"] = json!(state);
        assert!(schema.is_valid(&result));
        result["data"]["run"]["completion"] = json!({"exit_code": 0});
        assert!(!schema.is_valid(&result));
    }
}

#[test]
fn disconnected_observations_are_stale_failures_not_running_success() {
    let schema = validator();
    let result = running();
    let mut failure = result.clone();
    failure["ok"] = json!(false);
    failure["error"] = json!({"code": "SSH_UNREACHABLE", "message": "connection unavailable", "retryable": true,"recovery":recovery()});
    failure["data"] = json!({"run": result["data"]["run"], "stale": true});
    assert!(schema.is_valid(&failure));
    failure["data"]["stale"] = json!(false);
    assert!(!schema.is_valid(&failure));
    failure["data"] = Value::Null;
    assert!(schema.is_valid(&failure));
    failure["ok"] = json!(true);
    assert!(!schema.is_valid(&failure));
}

#[test]
fn usage_and_expiry_failures_have_closed_machine_readable_envelopes() {
    let schema = validator();
    for (operation, code) in [("request", "USAGE_ERROR"), ("run.start", "REQUEST_EXPIRED")] {
        let mut result = json!({"schema_version": 10, "operation": operation, "ok": false, "host": null, "data": null,
            "error": {"code": code, "message": "refused", "retryable": false,"recovery":recovery()}});
        assert!(schema.is_valid(&result));
        result["error"]["surprise"] = json!(true);
        assert!(!schema.is_valid(&result));
    }
}

#[test]
fn each_operation_owns_its_success_and_failure_payload() {
    let schema = validator();
    let observation = running();
    let record = observation["data"]["run"].clone();
    for (operation, data) in [
        (
            "metadata",
            serde_json::from_str::<Value>(include_str!("fixtures/result-v10-valid.json"))
                .unwrap_or_else(|e| panic!("fixtures: {e}"))
                .as_array()
                .and_then(|items| items.iter().find(|f| f["name"] == "metadata"))
                .map(|f| f["result"]["data"].clone())
                .unwrap_or_else(|| panic!("metadata fixture")),
        ),
        (
            "run.list",
            json!({"generation":"a".repeat(32),"items":[],"next_cursor":null}),
        ),
        ("run.prune", json!({"removed": [record["run_id"]]})),
        (
            "run.signal",
            json!({"run_id": record["run_id"], "delivered": true}),
        ),
        (
            "run.diff",
            json!({
                "generation": "a".repeat(32),
                "run_id": record["run_id"],
                "path": null,
                "changes": [{
                    "path": "note.txt",
                    "operation": "added",
                    "kind": "regular",
                    "binary": false,
                    "whiteout": false,
                    "before_bytes": 0,
                    "after_bytes": 3,
                    "byte_delta": 3
                }],
                "changes_truncated": false,
                "incomplete": false,
                "diff": "--- /dev/null\n+++ b/note.txt\n@@ -0,0 +1,1 @@\n+hi\n",
                "diff_truncated": false,
                "coverage": {
                    "from": 0,
                    "next": 48,
                    "observed_bytes": 48,
                    "more": false,
                    "reason": "eof",
                    "next_request": null
                }
            }),
        ),
    ] {
        let mut result = json!({"schema_version": 10, "operation": operation, "ok": true, "host": "gpu", "data": data, "error": null});
        assert!(schema.is_valid(&result), "{result}");
        result["ok"] = json!(false);
        result["error"] = json!({"code": "STATE_UNAVAILABLE", "message": "unavailable", "retryable": false,"recovery":recovery()});
        result["data"] = json!({"run": record, "stale": true});
        assert!(
            !schema.is_valid(&result),
            "foreign stale payload: {operation}"
        );
        result["data"] = Value::Null;
        assert!(schema.is_valid(&result));
    }
}

#[test]
fn wait_match_evidence_is_closed_and_consistent_with_matched_flag() {
    let schema = validator();
    let stream = json!({"observed_bytes": 20, "retained_bytes": 20, "open": true, "incomplete": false, "unavailable_after": 0, "from": 0, "next": 20, "content_base64": ""});
    let mut wait = json!({
        "schema_version": 10,
        "operation": "run.wait",
        "ok": true,
        "host": "gpu",
        "error": null,
        "data": {
            "run": {
                "generation": "a".repeat(32),
                "run_id": format!("2000000000-{}", "b".repeat(64)),
                "status": "running",
                "containment": "pgid",
                "containment_populated": null
            },
            "stdout": stream,
            "stderr": stream,
            "match": {
                "matched": true,
                "pattern": "READY",
                "mode": "fixed",
                "stream": "stdout",
                "offset": 7,
                "next": 20,
                "line": "server READY on :8080",
                "truncated": false
            }
        }
    });
    assert!(schema.is_valid(&wait), "{wait}");

    // matched:true forbids null stream/offset/next/line.
    let mut bad = wait.clone();
    bad["data"]["match"]["stream"] = Value::Null;
    assert!(!schema.is_valid(&bad));

    // matched:false requires null stream/offset/next/line and truncated:false.
    wait["data"]["match"] = json!({
        "matched": false,
        "pattern": "READY",
        "mode": "fixed",
        "stream": null,
        "offset": null,
        "next": null,
        "line": null,
        "truncated": false
    });
    assert!(schema.is_valid(&wait), "{wait}");

    let mut bad_unmatched = wait.clone();
    bad_unmatched["data"]["match"]["line"] = json!("unexpected");
    assert!(!schema.is_valid(&bad_unmatched));
}

#[test]
fn resources_telemetry_and_oom_killed_attribution_match_schema() {
    let schema = validator();
    let run_id = format!("2000000000-{}", "b".repeat(64));
    let mut autopsy = json!({
        "schema_version": 10,
        "operation": "run.autopsy",
        "ok": true,
        "host": "gpu",
        "error": null,
        "data": {
            "run": {
                "generation": "a".repeat(32),
                "run_id": run_id,
                "status": "exited",
                "completion": {"signal": 9},
                "containment": "cgroup",
                "containment_populated": false,
                "resources": {
                    "rusage": {"user_usec": 100, "system_usec": 50, "max_rss_kib": 4096},
                    "memory_peak_bytes": 16_777_216,
                    "memory_events": {"oom": 1, "oom_kill": 1, "high": 0},
                    "cpu_stat": {
                        "usage_usec": 150_000,
                        "user_usec": 100_000,
                        "system_usec": 50_000,
                        "nr_throttled": 3,
                        "throttled_usec": 25_000
                    },
                    "oom_killed": true
                }
            },
            "live": null
        }
    });
    assert!(schema.is_valid(&autopsy), "{autopsy}");
    autopsy["data"]["run"]["resources"]["oom_killed"] = json!(false);
    assert!(schema.is_valid(&autopsy), "{autopsy}");

    let mut bad_type = autopsy.clone();
    bad_type["data"]["run"]["resources"]["oom_killed"] = Value::Null;
    assert!(!schema.is_valid(&bad_type));

    for missing in ["oom", "oom_kill", "high"] {
        let mut broken = autopsy.clone();
        broken["data"]["run"]["resources"]["memory_events"]
            .as_object_mut()
            .unwrap_or_else(|| panic!("memory_events"))
            .remove(missing);
        assert!(!schema.is_valid(&broken), "missing memory_events.{missing}");
    }
    for missing in ["nr_throttled", "throttled_usec"] {
        let mut broken = autopsy.clone();
        broken["data"]["run"]["resources"]["cpu_stat"]
            .as_object_mut()
            .unwrap_or_else(|| panic!("cpu_stat"))
            .remove(missing);
        assert!(!schema.is_valid(&broken), "missing cpu_stat.{missing}");
    }
}
