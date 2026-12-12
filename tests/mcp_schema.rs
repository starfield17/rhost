//! Advertised schemas are specializations of the authoritative contract.
#[path = "../src/mcp/schemas.rs"]
mod schemas;
use serde_json::{Value, json};

/// The v7 tools and the structured operations each one dispatches to.
const TOOLS: &[(&str, &[&str])] = &[
    ("rhost_exec", &["exec"]),
    (
        "rhost_run",
        &[
            "run.start",
            "run.matrix",
            "run.wait",
            "run.watch",
            "run.read",
            "run.search",
            "run.signal",
            "run.autopsy",
            "run.apply",
            "run.discard",
            "run.list",
        ],
    ),
    ("rhost_read", &["fs.read", "fs.read_many"]),
    (
        "rhost_edit",
        &[
            "fs.write",
            "fs.patch",
            "fs.changeset.apply",
            "fs.changeset.query",
            "fs.changeset.recover",
        ],
    ),
    ("rhost_find", &["fs.find", "fs.search"]),
    (
        "rhost_term",
        &[
            "session.create",
            "session.list",
            "session.exec",
            "session.send",
            "session.read",
            "session.recover",
            "session.close",
        ],
    ),
    (
        "rhost_brief",
        &[
            "host.brief",
            "hosts",
            "doctor",
            "connection.status",
            "connection.observe",
            "connection.wait",
        ],
    ),
    (
        "rhost_transfer",
        &["fs.put", "fs.get", "fs.sync", "device.push", "device.pull"],
    ),
    (
        "rhost_admin",
        &[
            "version",
            "helper.prepare",
            "metadata",
            "state.list",
            "state.usage",
            "state.prune",
            "run.prune",
            "fs.changeset.prune",
        ],
    ),
];

fn input(tool: &str) -> Value {
    match tool {
        "rhost_exec" => schemas::exec(),
        "rhost_run" => schemas::run(),
        "rhost_read" => schemas::read(),
        "rhost_edit" => schemas::edit(),
        "rhost_find" => schemas::find(),
        "rhost_term" => schemas::term(),
        "rhost_brief" => schemas::brief(),
        "rhost_transfer" => schemas::transfer(),
        "rhost_admin" => schemas::admin(),
        other => panic!("no advertised schema for {other}"),
    }
}

#[test]
fn tool_schemas_preserve_contract_acceptance_and_stay_bounded()
-> Result<(), Box<dyn std::error::Error>> {
    let result: Value = serde_json::from_str(include_str!("../schemas/result-v9.schema.json"))?;
    let fixtures: Value =
        serde_json::from_str(include_str!("../tests/fixtures/result-v9-valid.json"))?;
    let full = jsonschema::validator_for(&result)?;
    let mut bytes = 0;
    for (tool, operations) in TOOLS {
        let advertised = schemas::output(operations);
        bytes += serde_json::to_vec(&input(tool))?.len();
        bytes += serde_json::to_vec(&advertised)?.len();
        let validator = jsonschema::validator_for(&advertised)?;
        for fixture in fixtures.as_array().ok_or("fixtures")? {
            let case = fixture.get("result").unwrap_or(fixture);
            let operation = case["operation"].as_str().unwrap_or_default();
            if !operations.contains(&operation) {
                continue;
            }
            assert_eq!(
                validator.is_valid(case),
                full.is_valid(case),
                "{tool}: {operation}: {case}"
            );
            for field in ["schema_version", "data", "error", "ok", "operation"] {
                let mut broken = case.clone();
                broken.as_object_mut().ok_or("object")?.remove(field);
                assert_eq!(
                    validator.is_valid(&broken),
                    full.is_valid(&broken),
                    "{tool}: {operation} missing {field}"
                );
            }
            let mut extra = case.clone();
            extra["surprise"] = json!(true);
            assert!(!validator.is_valid(&extra), "{tool}: {operation}");
        }
        assert!(!validator.is_valid(
            &json!({"schema_version":9,"operation":"unrelated","ok":false,"data":null,"error":null})
        ));
    }
    assert!(bytes < 20 * 1024, "advertised schemas occupy {bytes} bytes");
    Ok(())
}

#[test]
fn tool_input_projection_preserves_target_and_parameter_refusals()
-> Result<(), Box<dyn std::error::Error>> {
    let key = format!("1700000000-{}", "a".repeat(64));
    let cases: Vec<(&str, Vec<Value>, Vec<Value>)> = vec![
        (
            "rhost_exec",
            vec![json!({"host":"gpu","command":"printf ok"})],
            vec![
                json!({"host":"gpu"}),
                json!({"command":"true"}),
                json!({"host":"gpu","command":"true","extra":true}),
            ],
        ),
        (
            "rhost_run",
            vec![
                json!({"host":"gpu","action":"start","program":{"argv":["/bin/true"]}}),
                json!({"host":"gpu","action":"watch","run_id":key,"wait_ms":1}),
                json!({"host":"gpu","action":"autopsy","run_id":key}),
                json!({"host":"gpu","action":"apply","run_id":key}),
                json!({"host":"gpu","action":"discard","run_id":key}),
                json!({"host":"gpu","action":"start","lazy":"project","wait_ms":1000,"program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","ephemeral":true,"cwd":"/srv/project","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"list"}),
                json!({"action":"matrix","hosts":["gpu"],"tree":"project","program":{"argv":["true"]}}),
            ],
            vec![
                json!({"host":"gpu"}),
                json!({"host":"gpu","action":"poll"}),
                json!({"host":"gpu","action":"apply"}),
                json!({"host":"gpu","action":"start","lazy":"project","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"list","lazy":"project"}),
                json!({"host":"gpu","action":"start","egress_via_local":true}),
                json!({"host":"gpu","action":"autopsy"}),
                json!({"host":"gpu","action":"matrix","hosts":["gpu"],"tree":"project","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"watch","run_id":"bad"}),
            ],
        ),
        (
            "rhost_read",
            vec![
                json!({"host":"gpu","path":"/tmp/x"}),
                json!({"host":"gpu","paths":["/tmp/x","/tmp/y"]}),
            ],
            vec![
                json!({"host":"gpu"}),
                json!({"host":"gpu","path":"/tmp/x","paths":["/tmp/y"]}),
                json!({"host":"gpu","path":"/tmp/x","format":"binary"}),
            ],
        ),
        (
            "rhost_edit",
            vec![
                json!({"host":"gpu","action":"write","path":"/tmp/x","content":"x","create":true}),
            ],
            vec![
                json!({"host":"gpu"}),
                json!({"host":"gpu","action":"remove","path":"/tmp/x"}),
                json!({"host":"gpu","action":"write","path":"/tmp/x","content":"x","if_hash":"bad"}),
            ],
        ),
        (
            "rhost_find",
            vec![json!({"host":"gpu","root":"/tmp"})],
            vec![
                json!({"host":"gpu"}),
                json!({"root":"/tmp"}),
                json!({"host":"gpu","root":"/tmp","max_results":0}),
            ],
        ),
        (
            "rhost_term",
            vec![
                json!({"host":"gpu","action":"read","session":"debug"}),
                json!({"host":"gpu","action":"read","session":"debug","contains":">>>","timeout_ms":100}),
                json!({"host":"gpu","action":"send","session":"debug","key":"Enter","if_cursor":"s_ab@%2@80x24:42","if_tail_contains":">>>"}),
                json!({"host":"gpu","action":"send","session":"debug","data":"x"}),
            ],
            vec![
                json!({"host":"gpu"}),
                json!({"host":"gpu","action":"attach","session":"debug"}),
                json!({"host":"gpu","action":"read","session":"debug","mode":"screen","contains":">>>"}),
                json!({"host":"gpu","action":"read","session":"debug","if_cursor":"old"}),
                json!({"host":"gpu","action":"read","session":"debug","since":"earlier"}),
            ],
        ),
        (
            "rhost_brief",
            vec![
                json!({"action":"hosts"}),
                json!({"host":"gpu","action":"brief"}),
                json!({"host":"gpu","action":"observe"}),
                json!({"host":"gpu","action":"wait","after_boot":"00000000-0000-0000-0000-000000000001","until":"helper"}),
                json!({"host":"gpu","action":"doctor","refresh":true}),
            ],
            vec![
                json!({"action":"brief"}),
                json!({"host":"gpu","action":"wait"}),
                json!({"host":"gpu","action":"observe","until":"shell"}),
                json!({"host":"gpu","action":"hosts"}),
                json!({"action":"hosts","refresh":true}),
            ],
        ),
        (
            "rhost_transfer",
            vec![
                json!({"host":"gpu","action":"put","src":"/tmp/a","dst":"/tmp/b"}),
                json!({"host":"gpu","action":"push","local_path":"project"}),
                json!({"host":"gpu","action":"pull","local_path":"report","remote_rel_path":"report","tree":"project"}),
            ],
            vec![
                json!({"host":"gpu","action":"put","src":"/tmp/a"}),
                json!({"host":"gpu","action":"copy","src":"/tmp/a","dst":"/tmp/b"}),
                json!({"host":"gpu","action":"pull","local_path":"report","remote_rel_path":"report"}),
            ],
        ),
        (
            "rhost_admin",
            vec![
                json!({"action":"version"}),
                json!({"host":"gpu","action":"helper_prepare"}),
                json!({"host":"gpu","action":"metadata"}),
            ],
            vec![
                json!({}),
                json!({"action":"unknown"}),
                json!({"action":"version","extra":true}),
            ],
        ),
    ];
    assert_eq!(cases.len(), TOOLS.len());
    for (tool, valid, invalid) in cases {
        let validator = jsonschema::validator_for(&input(tool))?;
        for arguments in valid {
            assert!(validator.is_valid(&arguments), "{tool}: {arguments}");
            let mut extra = arguments.clone();
            extra["surprise"] = json!(true);
            assert!(!validator.is_valid(&extra), "{tool}: extra field");
            if arguments.get("host").is_some() {
                let mut null = arguments.clone();
                null["host"] = Value::Null;
                assert!(!validator.is_valid(&null), "{tool}: null host");
            }
        }
        assert!(!validator.is_valid(&json!({})), "{tool}: empty arguments");
        for arguments in invalid {
            assert!(!validator.is_valid(&arguments), "{tool}: {arguments}");
        }
    }
    Ok(())
}
