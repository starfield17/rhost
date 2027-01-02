//! Advertised schemas are specializations of the authoritative contract.
#[path = "../src/mcp/schemas.rs"]
mod schemas;
use rhost::SCHEMA_VERSION;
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
            "run.diff",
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
            "fs.changeset.list",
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
            "audit",
            "doctor",
            "connection.status",
            "connection.observe",
            "connection.wait",
        ],
    ),
    (
        "rhost_transfer",
        &[
            "fs.put",
            "fs.get",
            "fs.sync",
            "fs.mirror",
            "fs.batch",
            "device.push",
            "device.pull",
        ],
    ),
    (
        "rhost_tunnel",
        &["tunnel.open", "tunnel.list", "tunnel.close"],
    ),
    (
        "rhost_admin",
        &[
            "version",
            "helper.prepare",
            "metadata",
            "connection.reset",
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
        "rhost_tunnel" => schemas::tunnel(),
        "rhost_admin" => schemas::admin(),
        other => panic!("no advertised schema for {other}"),
    }
}

#[test]
fn tool_schemas_preserve_contract_acceptance_and_stay_bounded()
-> Result<(), Box<dyn std::error::Error>> {
    let result: Value = serde_json::from_str(include_str!("../schemas/result-v10.schema.json"))?;
    let fixtures: Value =
        serde_json::from_str(include_str!("../tests/fixtures/result-v10-valid.json"))?;
    let full = jsonschema::validator_for(&result)?;
    let mut bytes = 0;
    for (tool, operations) in TOOLS {
        let advertised = schemas::output(operations);
        assert_eq!(advertised["properties"]["schema_version"]["const"], 10);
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
            &json!({"schema_version":10,"operation":"unrelated","ok":false,"data":null,"error":null})
        ));
    }
    eprintln!("advertised schemas occupy {bytes} bytes");
    assert!(bytes < 20 * 1024, "advertised schemas occupy {bytes} bytes");
    Ok(())
}

#[test]
fn tool_input_projection_preserves_target_and_parameter_refusals()
-> Result<(), Box<dyn std::error::Error>> {
    let key = format!("1700000000-{}", "a".repeat(64));
    let boot = "00000000-0000-0000-0000-000000000001";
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
                json!({"host":"gpu","action":"diff","run_id":key}),
                json!({"host":"gpu","action":"diff","run_id":key,"path":"src/lib.rs","offset_bytes":64,"max_bytes":4096}),
                json!({"host":"gpu","action":"apply","run_id":key}),
                json!({"host":"gpu","action":"discard","run_id":key}),
                json!({"host":"gpu","action":"signal","run_id":key,"signal":"TERM"}),
                json!({"host":"gpu","action":"start","lazy":"project","wait_ms":1000,"program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","ephemeral":true,"cwd":"/srv/project","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","wait_ms":5000,"until_match":"READY","match_mode":"regex","match_stream":"stderr","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"wait","run_id":key,"timeout_ms":5000,"until_match":"READY","from_offset":"last"}),
                json!({"host":"gpu","action":"start","network":"none","containment":"cgroup","memory_max_bytes":16_777_216,"cpu_max_percent":50,"pids_max":32,"program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","network":"none","containment":"cgroup","pids_max":32,"ephemeral":true,"cwd":"project","wait_ms":5000,"until_match":"READY","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"list"}),
                json!({"action":"matrix","hosts":["gpu"],"tree":"project","network":"none","containment":"cgroup","memory_max_bytes":16_777_216,"program":{"argv":["true"]}}),
            ],
            vec![
                json!({"host":"gpu"}),
                json!({"host":"gpu","action":"poll"}),
                json!({"host":"gpu","action":"apply"}),
                json!({"host":"gpu","action":"diff"}),
                json!({"host":"gpu","action":"diff","run_id":key,"max_bytes":3}),
                json!({"host":"gpu","action":"diff","run_id":key,"path":null}),
                json!({"host":"gpu","action":"diff","run_id":key,"wait_ms":1}),
                json!({"host":"gpu","action":"diff","run_id":key,"program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"wait","until_match":"READY"}),
                json!({"host":"gpu","action":"wait","run_id":key,"wait_ms":10}),
                json!({"host":"gpu","action":"signal","run_id":key}),
                json!({"host":"gpu","action":"start"}),
                json!({"host":"gpu","action":"apply","run_id":key,"path":"a"}),
                json!({"host":"gpu","action":"list","offset_bytes":0}),
                json!({"host":"gpu","action":"signal","run_id":key,"signal":"HUP"}),
                json!({"host":"gpu","action":"start","lazy":"project","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","until_match":"READY","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","wait_ms":0,"until_match":"READY","program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"wait","run_id":key,"timeout_ms":0,"until_match":"READY"}),
                json!({"host":"gpu","action":"wait","run_id":key,"match_mode":"regex"}),
                json!({"host":"gpu","action":"wait","run_id":key,"until_match":"READY","from_offset":0,"stdout_since":0}),
                json!({"host":"gpu","action":"list","lazy":"project"}),
                json!({"host":"gpu","action":"list","network":"none"}),
                json!({"host":"gpu","action":"diff","run_id":key,"network":"none"}),
                json!({"host":"gpu","action":"diff","run_id":key,"until_match":"READY"}),
                json!({"host":"gpu","action":"wait","run_id":key,"until_match":"READY","offset_bytes":0}),
                json!({"host":"gpu","action":"start","memory_max_bytes":16_777_216,"program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","containment":"pgid","cpu_max_percent":50,"program":{"argv":["true"]}}),
                json!({"host":"gpu","action":"start","containment":"cgroup","pids_max":0,"program":{"argv":["true"]}}),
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
                json!({"host":"gpu","action":"write","path":"/tmp/x","content":"x","create":true,"timeout_ms":5000}),
                json!({"host":"gpu","action":"changeset_list","generation":"a".repeat(32),"limit":10}),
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
                json!({"host":"gpu","action":"send","session":"debug","data":"x","if_boot_id":boot}),
                json!({"host":"gpu","action":"list","if_boot_id":boot}),
            ],
            vec![
                json!({"host":"gpu"}),
                json!({"host":"gpu","action":"attach","session":"debug"}),
                json!({"host":"gpu","action":"read","session":"debug","mode":"screen","contains":">>>"}),
                json!({"host":"gpu","action":"read","session":"debug","if_cursor":"old"}),
                json!({"host":"gpu","action":"read","session":"debug","since":"earlier"}),
                json!({"host":"gpu","action":"list","if_boot_id":"not-a-uuid"}),
            ],
        ),
        (
            "rhost_brief",
            vec![
                json!({"action":"hosts"}),
                json!({"action":"audit"}),
                json!({"action":"audit","host":"gpu","limit":10}),
                json!({"host":"gpu","action":"brief","if_boot_id":boot}),
                json!({"host":"gpu","action":"observe","if_boot_id":boot}),
                json!({"host":"gpu","action":"connection_status","if_boot_id":boot}),
                json!({"host":"gpu","action":"wait","after_boot":boot,"until":"helper"}),
                json!({"host":"gpu","action":"doctor","refresh":true,"if_boot_id":boot}),
            ],
            vec![
                json!({"action":"brief"}),
                json!({"host":"gpu","action":"wait"}),
                json!({"host":"gpu","action":"wait","after_boot":boot,"if_boot_id":boot}),
                json!({"host":"gpu","action":"observe","until":"shell"}),
                json!({"host":"gpu","action":"hosts"}),
                json!({"action":"hosts","refresh":true}),
                json!({"action":"hosts","if_boot_id":boot}),
                json!({"action":"audit","if_boot_id":boot}),
                json!({"action":"audit","refresh":true}),
            ],
        ),
        (
            "rhost_transfer",
            vec![
                json!({"host":"gpu","action":"put","src":"/tmp/a","dst":"/tmp/b","resume":true,"timeout_ms":5000,"if_boot_id":boot}),
                json!({"host":"gpu","action":"get","src":"/tmp/a","dst":"/tmp/b","resume":true,"if_boot_id":boot}),
                json!({"host":"gpu","action":"sync","src":"/tmp/a","dst":"/tmp/b","excludes":[".git"],"if_boot_id":boot}),
                json!({"host":"gpu","action":"mirror","src":"/tmp/a","dst":"/tmp/b","excludes":[".git"],"delete":true,"if_boot_id":boot}),
                json!({"host":"gpu","action":"batch","manifest":"/tmp/manifest.json","timeout_ms":5000,"if_boot_id":boot}),
                json!({"host":"gpu","action":"push","local_path":"project","if_boot_id":boot}),
                json!({"host":"gpu","action":"pull","local_path":"report","remote_rel_path":"report","tree":"project","if_boot_id":boot}),
            ],
            vec![
                json!({"host":"gpu","action":"put","src":"/tmp/a"}),
                json!({"host":"gpu","action":"copy","src":"/tmp/a","dst":"/tmp/b"}),
                json!({"host":"gpu","action":"batch","src":"/tmp/a","dst":"/tmp/b"}),
                json!({"host":"gpu","action":"pull","local_path":"report","remote_rel_path":"report"}),
            ],
        ),
        (
            "rhost_tunnel",
            vec![
                json!({"action":"open","host":"gpu","kind":"local","listen":"localhost:8080","destination":"localhost:80","if_boot_id":boot}),
                json!({"action":"open","host":"gpu","kind":"socks","listen":"localhost:1080","mode":"helper"}),
                json!({"action":"list"}),
                json!({"action":"close","tunnel_id":"t_0123456789abcdef0123456789abcdef"}),
            ],
            vec![
                json!({"action":"open"}),
                json!({"action":"open","host":"gpu","tunnel_id":"t_1"}),
                json!({"action":"list","host":"gpu"}),
                json!({"action":"list","if_boot_id":boot}),
                json!({"action":"close"}),
                json!({"action":"close","host":"gpu","tunnel_id":"t_1"}),
                json!({"action":"close","tunnel_id":"t_1","if_boot_id":boot}),
            ],
        ),
        (
            "rhost_admin",
            vec![
                json!({"action":"version"}),
                json!({"host":"gpu","action":"helper_prepare"}),
                json!({"host":"gpu","action":"metadata"}),
                json!({"host":"gpu","action":"connection_reset","if_boot_id":boot}),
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
            let mut debug = arguments.clone();
            for flag in [json!(true), json!(false), json!(null), json!("true")] {
                debug["debug"] = flag;
                assert_eq!(
                    validator.is_valid(&debug),
                    debug["debug"].is_boolean(),
                    "{tool}: {debug}"
                );
            }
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
            let mut debug = arguments.clone();
            debug["debug"] = json!(true);
            assert!(!validator.is_valid(&debug), "{tool}: {debug}");
        }
    }
    Ok(())
}
