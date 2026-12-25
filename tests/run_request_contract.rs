//! Acceptance of the active request vocabulary, independent of CLI wiring.
use serde_json::{Value, json};

fn validator() -> jsonschema::Validator {
    let schema: Value = serde_json::from_str(include_str!("../schemas/request-v9.schema.json"))
        .unwrap_or_else(|error| panic!("schema JSON: {error}"));
    jsonschema::validator_for(&schema).unwrap_or_else(|error| panic!("schema: {error}"))
}

fn start() -> Value {
    json!({
        "schema_version": 9, "operation": "run.start", "host": "gpu",
        "params": {
            "generation": "a".repeat(32),
            "key": format!("2000000000-{}", "b".repeat(64)),
            "expires_unix": 2000000000u64,
            "cwd": "/srv/project", "program": {"argv": ["printf", "%s", "a; b"]},
            "environment": {"inherit": false, "values": {"PATH": "/usr/bin:/bin"}}
        }
    })
}

#[test]
fn structured_requests_keep_program_boundaries_and_explicit_environment() {
    let schema = validator();
    let request = start();
    assert!(schema.is_valid(&request));
    let mut shell = request.clone();
    shell["params"]["program"] =
        json!({"interpreter": "/bin/sh", "script": "printf '%s' 'a; b'", "login": false});
    assert!(schema.is_valid(&shell));
    for field in [
        "generation",
        "key",
        "expires_unix",
        "cwd",
        "program",
        "environment",
    ] {
        let mut candidate = request.clone();
        candidate["params"]
            .as_object_mut()
            .unwrap_or_else(|| panic!("params"))
            .remove(field);
        assert_eq!(
            schema.is_valid(&candidate),
            field != "program",
            "missing {field}"
        );
    }
}

#[test]
fn invalid_or_ambiguous_requests_are_refused_by_the_contract() {
    let schema = validator();
    for (field, value) in [
        ("program", json!({"argv": []})),
        ("program", json!({"argv": [""]})),
        ("program", json!({"argv": ["echo", "\u{0000}"]})),
        ("program", json!({"argv": ["echo"], "script": "echo"})),
        (
            "program",
            json!({"interpreter": "sh", "script": "echo", "login": false}),
        ),
        (
            "environment",
            json!({"inherit": false, "values": {"BAD=KEY": "value"}}),
        ),
        ("wait_ms", json!(-1)),
        ("wait_ms", json!(true)),
        ("stdin_base64", json!("not base64!")),
        ("key", json!("reusable-name")),
        ("deadline_ms", json!(0)),
        ("unknown", json!(true)),
        ("tree", json!("project")),
        ("subdir", json!("src")),
        ("containment", json!("unknown")),
    ] {
        let mut invalid = start();
        invalid["params"][field] = value;
        assert!(
            !schema.is_valid(&invalid),
            "accepted invalid {field}: {invalid}"
        );
    }
    let mut unknown = start();
    unknown["operation"] = json!("run.restart");
    assert!(!schema.is_valid(&unknown));
    let mut old = start();
    old["schema_version"] = json!(2);
    assert!(!schema.is_valid(&old));
}

#[test]
fn control_and_observation_requests_do_not_accept_launch_payloads() {
    let schema = validator();
    for operation in [
        "metadata",
        "run.list",
        "run.prune",
        "run.autopsy",
        "run.poll",
        "run.signal",
    ] {
        let mut params = json!({});
        if operation != "metadata" {
            params["generation"] = json!("a".repeat(32));
        }
        if matches!(operation, "run.poll" | "run.signal" | "run.autopsy") {
            params["run_id"] = json!(format!("2000000000-{}", "b".repeat(64)));
        }
        if operation == "run.signal" {
            params["signal"] = json!("TERM");
        }
        let mut request =
            json!({"schema_version": 9, "operation": operation, "host": "gpu", "params": params});
        assert!(schema.is_valid(&request), "{request}");
        request["params"]["program"] = json!({"argv": ["echo"]});
        assert!(!schema.is_valid(&request));
    }
}

#[test]
fn scoped_start_options_require_their_context() {
    let schema = validator();
    let mut doc = start();
    doc["params"]["ephemeral"] = true.into();
    assert!(schema.is_valid(&doc));
    doc["params"]["egress_via_local"] = true.into();
    assert!(!schema.is_valid(&doc));
    doc["params"]["egress_allow"] = "example.org:443".into();
    doc["params"]["wait_ms"] = 0.into();
    assert!(!schema.is_valid(&doc));
    doc["params"]["wait_ms"] = 5000.into();
    assert!(schema.is_valid(&doc));
    for operation in ["run.apply", "run.discard"] {
        doc["operation"] = operation.into();
        assert!(!schema.is_valid(&doc));
        doc["params"] = json!({"run_id":format!("2000000000-{}","b".repeat(64))});
        assert!(schema.is_valid(&doc));
        doc["params"]["program"] = json!({"argv":["false"]});
        assert!(!schema.is_valid(&doc));
    }
}

#[test]
fn lazy_requires_an_exclusive_waited_start() {
    let schema = validator();
    let mut request = json!({"schema_version":9,"operation":"run.start","host":"gpu","params":{"program":{"argv":["true"]},"lazy":"project","wait_ms":1000}});
    assert!(schema.is_valid(&request));
    for (key, value) in [
        ("lazy", json!("")),
        ("wait_ms", json!(0)),
        ("cwd", json!("~")),
        ("tree", json!("project")),
        ("ephemeral", json!(true)),
        ("containment", json!("cgroup")),
    ] {
        let mut invalid = request.clone();
        invalid["params"][key] = value;
        assert!(!schema.is_valid(&invalid), "{invalid}");
    }
    request["params"]["egress_via_local"] = true.into();
    request["params"]["egress_allow"] = "example.org:443".into();
    assert!(!schema.is_valid(&request));
}

#[test]
fn run_diff_request_bounds_and_path_filter_are_validated() {
    let schema = validator();
    let key = format!("2000000000-{}", "b".repeat(64));
    let valid = json!({
        "schema_version": 9,
        "operation": "run.diff",
        "host": "gpu",
        "params": {
            "generation": "a".repeat(32),
            "run_id": key,
            "path": "src/main.rs",
            "offset_bytes": 128,
            "max_bytes": 8192
        }
    });
    assert!(schema.is_valid(&valid), "{valid}");
    let minimal = json!({
        "schema_version": 9,
        "operation": "run.diff",
        "host": "gpu",
        "params": {"run_id": key}
    });
    assert!(schema.is_valid(&minimal), "{minimal}");
    for (field, value) in [
        ("max_bytes", json!(0)),
        ("max_bytes", json!(1_048_577)),
        ("offset_bytes", json!(-1)),
        ("path", json!("")),
        ("path", json!("a\u{0000}b")),
        ("unknown", json!(true)),
    ] {
        let mut invalid = minimal.clone();
        invalid["params"][field] = value;
        assert!(
            !schema.is_valid(&invalid),
            "accepted invalid {field}: {invalid}"
        );
    }
    let mut missing_id = minimal.clone();
    missing_id["params"] = json!({});
    assert!(!schema.is_valid(&missing_id));
}

#[test]
fn until_match_requires_positive_wait_and_valid_options() {
    let schema = validator();
    let key = format!("2000000000-{}", "b".repeat(64));

    let mut wait = json!({
        "schema_version": 9,
        "operation": "run.wait",
        "host": "gpu",
        "params": {
            "run_id": key,
            "timeout_ms": 5000,
            "until_match": "READY",
            "match_mode": "regex",
            "match_stream": "stderr",
            "from_offset": "last"
        }
    });
    assert!(schema.is_valid(&wait));

    // Zero timeout with until_match is refused.
    wait["params"]["timeout_ms"] = json!(0);
    assert!(!schema.is_valid(&wait));
    wait["params"]["timeout_ms"] = json!(5000);

    // from_offset conflicts with stdout_since/stderr_since.
    wait["params"]["stdout_since"] = json!(0);
    assert!(!schema.is_valid(&wait));
    wait["params"]
        .as_object_mut()
        .unwrap_or_else(|| panic!("params"))
        .remove("stdout_since");

    // match_mode/match_stream/from_offset require until_match.
    wait["params"]
        .as_object_mut()
        .unwrap_or_else(|| panic!("params"))
        .remove("until_match");
    assert!(!schema.is_valid(&wait));

    // run.start with until_match requires positive wait_ms and excludes lazy/egress.
    let mut doc = start();
    doc["params"]["until_match"] = json!("READY");
    assert!(!schema.is_valid(&doc));
    doc["params"]["wait_ms"] = json!(0);
    assert!(!schema.is_valid(&doc));
    doc["params"]["wait_ms"] = json!(5000);
    assert!(schema.is_valid(&doc));
    doc["params"]["egress_via_local"] = json!(true);
    doc["params"]["egress_allow"] = json!("example.org:443");
    assert!(!schema.is_valid(&doc));
}
