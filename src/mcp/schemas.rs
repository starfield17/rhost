//! Compact JSON schemas advertised by the v7 action tools.
use serde_json::{Map, Value, json};
const PATH: &str = "^[^\\u0000]+$";
const TEXT: &str = "^[^\\u0000]*$";
const BOOT: &str = "^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$";
const GENERATION: &str = "^[a-f0-9]{32}$";
const KEY: &str = "^[1-9][0-9]{0,11}-[a-f0-9]{64}$";
const VAR: &str = "^[A-Za-z_][A-Za-z0-9_]*$";

pub(super) fn nonempty() -> Value {
    json!({"type":"string","pattern":PATH})
}
pub(super) fn boot() -> Value {
    json!({"type":"string","pattern":BOOT})
}
pub(super) fn int(min: u64, max: u64) -> Value {
    json!({"type":"integer","minimum":min,"maximum":max})
}
pub(super) fn int_min(min: u64) -> Value {
    json!({"type":"integer","minimum":min})
}
pub(super) fn boolean() -> Value {
    json!({"type":"boolean"})
}
pub(super) fn text() -> Value {
    json!({"type":"string","pattern":TEXT})
}
pub(super) fn choice(values: &[&str]) -> Value {
    json!({"enum":values})
}
pub(super) fn object(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut props = Map::new();
    for (name, value) in properties {
        props.insert(name.into(), value);
    }
    let mut out = Map::new();
    out.insert("type".into(), "object".into());
    out.insert("additionalProperties".into(), false.into());
    if !required.is_empty() {
        out.insert(
            "required".into(),
            Value::Array(required.iter().map(|name| (*name).into()).collect()),
        );
    }
    out.insert("properties".into(), Value::Object(props));
    Value::Object(out)
}
pub(super) fn output(operations: &[&str]) -> Value {
    let mut operations = operations.to_vec();
    operations.push("request");
    json!({
        "type":"object",
        "additionalProperties":false,
        "required":["schema_version","operation","ok","data","error"],
        "properties":{
            "schema_version":{"const":9},
            "operation":{"enum":operations},
            "ok":{},
            "host":{"type":["string","null"]},
            "data":{},
            "error":{}
        },
        "oneOf":[
            {"properties":{"ok":{"const":true},"error":{"const":null}}},
            {"properties":{"ok":{"const":false},"error":{"type":"object","required":["code","message","retryable","recovery"]}}}
        ]
    })
}
pub(super) fn exec() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let mut schema = object(
        vec![
            ("host", s.clone()),
            ("command", s.clone()),
            ("cwd", s),
            ("timeout_ms", int(0, 9_223_372_036_854)),
            (
                "env",
                json!({
                    "type":"object",
                    "propertyNames":{"pattern":VAR},
                    "additionalProperties":{"type":"string","pattern":TEXT}
                }),
            ),
            ("if_boot_id", boot()),
        ],
        &["host", "command"],
    );
    schema["$defs"] = json!({"s": nonempty()});
    schema
}
pub(super) fn program() -> Value {
    json!({
        "type":"object",
        "oneOf":[
            {
                "additionalProperties":false,"required":["argv"],
                "properties":{"argv":{"type":"array","minItems":1,"maxItems":4096,
                    "items":{"$ref":"#/$defs/t"}}}
            },
            {
                "additionalProperties":false,
                "required":["interpreter","script","login"],
                "properties":{
                    "interpreter":{"type":"string","pattern":"^/[^\\u0000]+$"},
                    "script":{"$ref":"#/$defs/s"},
                    "login":{"type":"boolean"}
                }
            }
        ]
    })
}
pub(super) fn environment() -> Value {
    json!({
        "type":"object","additionalProperties":false,"required":["inherit","values"],
        "properties":{
            "inherit":{"type":"boolean"},
            "values":{"type":"object","propertyNames":{"pattern":VAR},
                "additionalProperties":{"$ref":"#/$defs/t"}}
        }
    })
}
pub(super) fn run() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let cursor = json!({"$ref":"#/$defs/c"});
    let n0 = json!({"$ref":"#/$defs/i"});
    let mut schema = object(
        vec![
            ("host", s.clone()),
            (
                "hosts",
                json!({"type":"array","minItems":1,"maxItems":32,"uniqueItems":true,"items":s}),
            ),
            ("tree", s.clone()),
            ("subdir", s.clone()),
            ("wait", boolean()),
            (
                "action",
                choice(&[
                    "start", "matrix", "wait", "watch", "read", "search", "autopsy", "diff",
                    "signal", "apply", "discard", "list",
                ]),
            ),
            ("generation", json!({"type":"string","pattern":GENERATION})),
            ("key", json!({"$ref":"#/$defs/k"})),
            ("expires_unix", int(1, 999_999_999_999)),
            ("cwd", s.clone()),
            ("program", program()),
            ("environment", environment()),
            ("stdin_base64", json!({"type":"string"})),
            ("wait_ms", int(0, 300_000)),
            ("deadline_ms", int(1, 604_800_000)),
            ("lazy", s.clone()),
            ("ephemeral", boolean()),
            ("egress_via_local", boolean()),
            ("egress_allow", s.clone()),
            ("path", s),
            ("offset_bytes", n0.clone()),
            ("containment", choice(&["pgid", "cgroup"])),
            ("network", choice(&["inherit", "none"])),
            ("memory_max_bytes", int_min(1)),
            ("cpu_max_percent", int(1, 100_000)),
            ("pids_max", int(1, 4_194_304)),
            (
                "idempotency_tag",
                json!({"type":"string","maxLength":128,"pattern":PATH}),
            ),
            ("ttl_s", int(60, 86_400)),
            ("run_id", json!({"$ref":"#/$defs/k"})),
            ("timeout_ms", int(0, u64::MAX)),
            ("stdout_since", cursor.clone()),
            ("stderr_since", cursor.clone()),
            ("from_offset", cursor),
            ("max_bytes", int(1, 1_048_576)),
            ("stream", choice(&["stdout", "stderr"])),
            ("since", n0.clone()),
            ("tail", n0.clone()),
            ("until", n0),
            ("format", choice(&["text", "base64"])),
            ("pattern", json!({"$ref":"#/$defs/p"})),
            ("until_match", json!({"$ref":"#/$defs/p"})),
            ("match_mode", choice(&["fixed", "regex"])),
            ("match_stream", choice(&["stdout", "stderr", "both"])),
            ("max_matches", int(1, 128)),
            ("context_lines", int(0, 20)),
            ("signal", choice(&["INT", "TERM", "KILL"])),
            ("limit", int(1, 256)),
            (
                "cursor",
                json!({"type":"string","minLength":1,"maxLength":256}),
            ),
            ("if_boot_id", boot()),
        ],
        &["action"],
    );
    schema["$defs"] = json!({
        "s": nonempty(),
        "t": text(),
        "i": int_min(0),
        "k": {"type":"string","pattern":KEY},
        "c": {"oneOf":[{"$ref":"#/$defs/i"}, {"const":"last"}]},
        "p": {"type":"string","maxLength":4096,"pattern":"^[^\\u0000\\r\\n]+$"}
    });
    schema["dependentRequired"] = json!({
        "subdir": ["tree"],
        "match_mode": ["until_match"],
        "match_stream": ["until_match"],
        "from_offset": ["until_match"]
    });
    schema["dependentSchemas"] = json!({
        "until_match":{"properties":{"action":{"enum":["start","wait"]},"timeout_ms":{"minimum":1},"lazy":false,"egress_via_local":{"const":false}}},
        "from_offset":{"properties":{"action":{"const":"wait"},"stdout_since":false,"stderr_since":false}},
        "lazy":{"required":["wait_ms","program"],"properties":{"wait_ms":{"minimum":1},"tree":false,"cwd":false,"ephemeral":{"const":false},"egress_via_local":{"const":false},"containment":{"const":"pgid"}}}
    });
    schema["if"] = json!({"properties":{"action":{"const":"matrix"}}});
    schema["then"] = json!({"required":["hosts","tree","program"],"properties":{"host":false,"if_boot_id":false,"lazy":false,"egress_via_local":false,"ephemeral":false,"timeout_ms":{"maximum":300000}}});
    schema["else"] = json!({"required":["host"],"properties":{"hosts":false,"wait":false},
        "if":{"properties":{"action":{"const":"start"}}},
        "then":{"not":{"required":["cwd","tree"]},"dependentSchemas":{"until_match":{"required":["wait_ms"],"properties":{"wait_ms":{"minimum":1}}}}},
        "else":{"properties":{"tree":false,"lazy":false,"egress_via_local":false,"ephemeral":false,"network":false,"memory_max_bytes":false,"cpu_max_percent":false,"pids_max":false}}});
    schema["allOf"] = json!([
        {"if":{"properties":{"action":{"enum":["autopsy","diff","apply","discard"]}}},"then":{"required":["run_id"]}},
        {"if":{"required":["containment"],"properties":{"containment":{"const":"cgroup"}}},"else":{"properties":{"memory_max_bytes":false,"cpu_max_percent":false,"pids_max":false}}},
        {"if":{"properties":{"action":{"const":"diff"}}},"else":{"properties":{"path":false,"offset_bytes":false}}},
        {"if":{"required":["egress_via_local"],"properties":{"egress_via_local":{"const":true}}},"then":{"required":["egress_allow","wait_ms"],"properties":{"wait_ms":{"minimum":1}}},"else":{"properties":{"egress_allow":false}}},
        {"if":{"required":["ephemeral"],"properties":{"ephemeral":{"const":true}}},"then":{"required":["cwd"]}}
    ]);
    schema
}
pub(super) fn read() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let mut schema = object(
        vec![
            ("host", s.clone()),
            ("path", s),
            (
                "paths",
                json!({"type":"array","minItems":1,"maxItems":64,
                    "items":{"type":"string","pattern":TEXT}}),
            ),
            ("start", int_min(1)),
            ("lines", int_min(1)),
            ("offset_bytes", int_min(0)),
            ("max_bytes", int(1, 8_388_608)),
            (
                "format",
                json!({"enum":["text","auto","image"],"default":"auto"}),
            ),
            (
                "if_hash",
                json!({"type":"string","pattern":"^[a-f0-9]{64}$"}),
            ),
            ("timeout_ms", int(0, u64::MAX)),
            ("if_boot_id", boot()),
        ],
        &["host"],
    );
    schema["$defs"] = json!({"s": nonempty()});
    schema["oneOf"] = json!([
        {"required":["path"]},
        {"required":["paths"]}
    ]);
    schema
}
pub(super) fn edit() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let k = json!({"$ref":"#/$defs/k"});
    let edits = json!({"type":"array","minItems":1,"items":{"oneOf":[
        {"type":"object","additionalProperties":false,"required":["start","end","text"],
         "properties":{"start":{"type":"integer","minimum":1},
                       "end":{"type":"integer","minimum":1},"text":{"type":"string"}}},
        {"type":"object","additionalProperties":false,"required":["old","new"],
         "properties":{"old":{"type":"string","minLength":1},"new":{"type":"string"}}}
    ]}});
    let mut schema = object(
        vec![
            ("host", s.clone()),
            (
                "action",
                choice(&[
                    "patch",
                    "write",
                    "changeset_apply",
                    "changeset_query",
                    "changeset_recover",
                    "changeset_list",
                ]),
            ),
            ("path", s),
            ("content", text()),
            ("edits", edits),
            (
                "if_hash",
                json!({"type":"string","pattern":"^[a-f0-9]{64}$"}),
            ),
            ("parents", boolean()),
            ("create", boolean()),
            ("mode", json!({"type":"string","pattern":"^[0-7]{3,4}$"})),
            ("timeout_ms", int(0, 9_223_372_036_854)),
            ("generation", json!({"type":"string","pattern":GENERATION})),
            ("key", k.clone()),
            ("expires_unix", int(1, 999_999_999_999)),
            (
                "changes",
                json!({"type":"array","minItems":1,"maxItems":64,
                    "items":{"type":"object"}}),
            ),
            ("id", k),
            ("recovery", choice(&["resume", "rollback"])),
            ("limit", int(1, 256)),
            (
                "cursor",
                json!({"type":"string","minLength":1,"maxLength":256}),
            ),
            ("if_boot_id", boot()),
        ],
        &["host", "action"],
    );
    schema["$defs"] = json!({"s": nonempty(), "k": {"type":"string","pattern":KEY}});
    schema
}
pub(super) fn find() -> Value {
    let t = json!({"$ref":"#/$defs/t"});
    let s = json!({"$ref":"#/$defs/s"});
    let mut schema = object(
        vec![
            ("host", s),
            ("root", t.clone()),
            ("glob", t),
            (
                "pattern",
                json!({"type":"string","maxLength":4096,
                    "pattern":"^[^\\u0000\\r\\n]+$"}),
            ),
            (
                "cursor",
                json!({"type":"string",
                    "pattern":"^[a-f0-9]{32}:[1-9][0-9]{0,11}-[a-f0-9]{64}:[0-9]{1,8}$"}),
            ),
            ("max_results", int(1, 128)),
            ("max_matches", int(1, 512)),
            ("max_bytes", int(1, 1_048_576)),
            (
                "exclude_dirs",
                json!({"type":"array","maxItems":64,"uniqueItems":true,
                    "items":{"$ref":"#/$defs/s","maxLength":4096}}),
            ),
            ("default_excludes", boolean()),
            ("collection_ttl_seconds", int(1, 3600)),
            ("match_offset", int_min(0)),
            (
                "if_hash",
                json!({"type":"string","pattern":"^[a-f0-9]{64}$"}),
            ),
            ("if_boot_id", boot()),
        ],
        &["host", "root"],
    );
    schema["$defs"] = json!({"t": text(), "s": nonempty()});
    schema
}
pub(super) fn term() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let mut schema = object(
        vec![
            ("host", s.clone()),
            (
                "action",
                choice(&["create", "list", "exec", "send", "read", "recover", "close"]),
            ),
            (
                "name",
                json!({"type":"string","pattern":"^[A-Za-z0-9_.-]{0,64}$"}),
            ),
            ("cwd", text()),
            ("shell", json!({"const":"bash"})),
            ("timeout_ms", int(0, 9_223_372_036_854)),
            (
                "session",
                json!({"type":"string",
                    "pattern":"^[^\\u0000-\\u001f\\u007f-\\u009f]+$"}),
            ),
            ("command", s.clone()),
            ("max_bytes", int(4, 2_097_152)),
            ("data", s.clone()),
            (
                "key",
                choice(&[
                    "C-c", "C-d", "C-z", "C-\\", "C-u", "C-l", "C-a", "C-e", "C-w", "Enter", "Tab",
                    "BTab", "Space", "BSpace", "Escape", "Up", "Down", "Left", "Right", "Home",
                    "End", "PageUp", "PageDown",
                ]),
            ),
            ("enter", boolean()),
            ("if_cursor", s.clone()),
            ("if_screen", s.clone()),
            ("if_tail_contains", s.clone()),
            ("contains", s),
            (
                "since",
                json!({"oneOf":[{"$ref":"#/$defs/i"}, {"const":"last"}]}),
            ),
            ("tail", json!({"$ref":"#/$defs/i"})),
            ("until", json!({"$ref":"#/$defs/i"})),
            ("mode", choice(&["raw", "screen"])),
            ("if_boot_id", boot()),
        ],
        &["host", "action"],
    );
    schema["$defs"] = json!({"s": nonempty(), "i": int_min(0)});
    schema["dependentSchemas"] = json!({
        "contains":{"properties":{"action":{"const":"read"},"mode":{"const":"raw"},"since":false,"tail":false,"until":false}}
    });
    schema["if"] = json!({"properties":{"action":{"const":"send"}}});
    schema["else"] =
        json!({"properties":{"if_cursor":false,"if_tail_contains":false,"if_screen":false}});
    schema
}
pub(super) fn brief() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let mut schema = object(
        vec![
            ("host", s.clone()),
            (
                "action",
                choice(&[
                    "brief",
                    "hosts",
                    "audit",
                    "doctor",
                    "connection_status",
                    "observe",
                    "wait",
                ]),
            ),
            ("after_boot", s.clone()),
            ("expect_host_key", s),
            ("until", choice(&["ssh", "shell", "helper"])),
            ("refresh", boolean()),
            ("max_instructions_bytes", int(0, 32768)),
            ("timeout_ms", int_min(0)),
            ("limit", int_min(0)),
            ("if_boot_id", boot()),
        ],
        &[],
    );
    schema["$defs"] = json!({"s": nonempty()});
    schema["allOf"] = json!([
        {"if":{"required":["action"],"properties":{"action":{"const":"wait"}}},
            "then":{"required":["after_boot"],"properties":{"if_boot_id":false}},
            "else":{"properties":{"after_boot":false,"expect_host_key":false,"until":false}}},
        {"if":{"required":["action"],"properties":{"action":{"const":"audit"}}},
            "else":{"properties":{"limit":false}}},
        {"if":{"required":["action"],"properties":{"action":{"const":"hosts"}}},
            "then":{"properties":{"host":false}}}
    ]);
    schema["if"] =
        json!({"required":["action"],"properties":{"action":{"enum":["hosts","audit"]}}});
    schema["then"] = json!({"properties":{"refresh":false,"max_instructions_bytes":false,"timeout_ms":false,"if_boot_id":false}});
    schema["else"] = json!({"required":["host"]});
    schema
}
pub(super) fn transfer() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let mut schema = object(
        vec![
            ("host", s.clone()),
            (
                "action",
                choice(&["put", "get", "sync", "mirror", "batch", "push", "pull"]),
            ),
            ("local_path", s.clone()),
            ("remote_rel_path", s.clone()),
            ("name", s.clone()),
            ("tree", s.clone()),
            ("run_id", json!({"type":"string","pattern":KEY})),
            ("generation", json!({"type":"string","pattern":GENERATION})),
            ("excludes", json!({"type":"array","items":s.clone()})),
            ("respect_gitignore", boolean()),
            ("timeout_ms", int_min(0)),
            ("src", s.clone()),
            ("dst", s.clone()),
            ("manifest", s),
            ("resume", boolean()),
            ("delete", boolean()),
            ("dry_run", boolean()),
            ("checksum", boolean()),
            ("mkdir_parents", boolean()),
            ("if_boot_id", boot()),
        ],
        &["host", "action"],
    );
    schema["$defs"] = json!({"s": nonempty()});
    schema["allOf"] = json!([
        {"if":{"properties":{"action":{"enum":["put","get","sync","mirror"]}}},"then":{"required":["src","dst"]}},
        {"if":{"properties":{"action":{"const":"batch"}}},"then":{"required":["manifest"],"properties":{"src":false,"dst":false,"local_path":false,"remote_rel_path":false}},"else":{"properties":{"manifest":false}}},
        {"if":{"properties":{"action":{"const":"push"}}},"then":{"required":["local_path"]}},
        {"if":{"properties":{"action":{"const":"pull"}}},"then":{"required":["local_path","remote_rel_path"],
            "oneOf":[{"required":["tree"],"properties":{"run_id":false,"generation":false}},{"required":["run_id"],"properties":{"tree":false}}]}}
    ]);
    schema
}
pub(super) fn tunnel() -> Value {
    let s = json!({"$ref":"#/$defs/s"});
    let mut schema = object(
        vec![
            ("action", choice(&["open", "list", "close"])),
            ("host", s.clone()),
            ("kind", choice(&["local", "reverse", "socks"])),
            ("listen", s.clone()),
            ("destination", s.clone()),
            ("mode", choice(&["ssh", "helper"])),
            ("allow_exposure", boolean()),
            ("tunnel_id", s),
            ("if_boot_id", boot()),
        ],
        &["action"],
    );
    schema["$defs"] = json!({"s": nonempty()});
    schema["allOf"] = json!([
        {"if":{"properties":{"action":{"const":"open"}}},"then":{"required":["host"]},"else":{"properties":{"host":false,"kind":false,"listen":false,"destination":false,"mode":false,"allow_exposure":false,"if_boot_id":false}}},
        {"if":{"properties":{"action":{"const":"close"}}},"then":{"required":["tunnel_id"]},"else":{"properties":{"tunnel_id":false}}}
    ]);
    schema
}
pub(super) fn admin() -> Value {
    let k = json!({"$ref":"#/$defs/k"});
    let mut schema = object(
        vec![
            (
                "action",
                choice(&[
                    "version",
                    "helper_prepare",
                    "metadata",
                    "connection_reset",
                    "state_list",
                    "state_usage",
                    "state_prune",
                    "run_prune",
                    "changeset_prune",
                ]),
            ),
            ("host", nonempty()),
            ("generation", json!({"type":"string","pattern":GENERATION})),
            ("kind", choice(&["runs", "changesets", "queries"])),
            ("limit", int(1, 256)),
            (
                "cursor",
                json!({"type":"string","minLength":1,"maxLength":256}),
            ),
            (
                "ids",
                json!({"type":"array","minItems":1,"maxItems":64,"uniqueItems":true,
                    "items":k.clone()}),
            ),
            ("dry_run", boolean()),
            ("id", k),
            ("if_boot_id", boot()),
        ],
        &["action"],
    );
    schema["$defs"] = json!({"k": {"type":"string","pattern":KEY}});
    schema
}
