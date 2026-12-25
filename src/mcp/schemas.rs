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
            "schema_version":{"const":crate::SCHEMA_VERSION},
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
            ("path", json!({"$ref":"#/$defs/s","maxLength":4095})),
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
    // Evaluate the shared fields once, then only the fields consumed by
    // the chosen action. The outer unevaluatedProperties closes the union.
    let fields = schema["properties"].take();
    let select = |names: &str| -> Value {
        names
            .split_ascii_whitespace()
            .map(|name| (name.to_owned(), fields[name].clone()))
            .collect::<Map<_, _>>()
            .into()
    };
    let branch = |action: &str, names: &str| {
        let mut props = select(names);
        props["action"] = json!({"const":action});
        props
    };
    let mut matrix = branch("matrix", "hosts timeout_ms max_bytes wait");
    matrix["timeout_ms"]["maximum"] = json!(300000);
    let mut wait = branch(
        "wait",
        "timeout_ms from_offset until_match match_mode match_stream",
    );
    wait["max_bytes"] = json!({"$ref":"#/$defs/b"});
    let mut watch = branch("watch", "wait_ms");
    watch["max_bytes"] = json!({"$ref":"#/$defs/b"});
    let start = branch(
        "start",
        "key expires_unix cwd stdin_base64 lazy ephemeral egress_via_local egress_allow wait_ms until_match match_mode match_stream",
    );
    schema["$defs"]["b"] = fields["max_bytes"].clone();
    json!({
        "type":"object","unevaluatedProperties":false,"$defs":schema["$defs"],
        "required":["action"],"properties":select("action"),
        "dependentRequired":{"match_mode":["until_match"],"match_stream":["until_match"]},
        "if":{"properties":{"action":{"enum":["start","matrix"]}}},
        "then":{
            "properties":select("tree subdir program environment deadline_ms containment network idempotency_tag ttl_s"),
            "required":["program"],"dependentRequired":{"subdir":["tree"]},
            "if":{"required":["containment"],"properties":{"containment":{"const":"cgroup"}}},
            "then":{"properties":select("memory_max_bytes cpu_max_percent pids_max")},
            "oneOf":[
                {"properties":matrix,"required":["hosts","tree"]},
                {"properties":start,
                "not":{"required":["cwd","tree"]},
                "dependentSchemas":{
                    "until_match":{"required":["wait_ms"],"properties":{"wait_ms":{"minimum":1},"lazy":false,"egress_via_local":{"const":false}}},
                    "lazy":{"required":["wait_ms"],"properties":{"wait_ms":{"minimum":1},"tree":false,"cwd":false,"ephemeral":{"const":false},"egress_via_local":{"const":false},"containment":{"const":"pgid"}}}
                },
                "if":{"required":["egress_via_local"],"properties":{"egress_via_local":{"const":true}}},
                "then":{"required":["egress_allow","wait_ms"],"properties":{"wait_ms":{"minimum":1}}},
                "else":{"properties":{"egress_allow":false}},
                "allOf":[{"if":{"required":["ephemeral"],"properties":{"ephemeral":{"const":true}}},"then":{"required":["cwd"]}}]}
            ]
        },
        "else":{"oneOf":[
            {"properties":branch("list","limit cursor")},
            {"properties":select("run_id"),"required":["run_id"],"oneOf":[
                {"properties":{"action":{"enum":["autopsy","apply","discard"]}}},
                {"properties":branch("signal","signal"),"required":["signal"]},
                {"properties":select("stdout_since stderr_since"),"oneOf":[
                    {"properties":watch},
                    {"properties":wait,"dependentSchemas":{
                        "until_match":{"properties":{"timeout_ms":{"minimum":1}}},
                        "from_offset":{"required":["until_match"],"properties":{"stdout_since":false,"stderr_since":false}}
                    }}
                ]},
                {"properties":{"max_bytes":int(4,1048576)},"oneOf":[
                    {"properties":branch("diff","path offset_bytes")},
                    {"properties":select("stream since until"),"required":["stream"],"oneOf":[
                        {"properties":branch("read","tail format"),"not":{"required":["since","tail"]}},
                        {"properties":branch("search","pattern max_matches context_lines"),"required":["pattern"]}
                    ]}
                ]}
            ]}
        ]},
        "allOf":[{"if":{"properties":{"action":{"const":"matrix"}}},"else":{"properties":select("host if_boot_id generation"),"required":["host"]}}]
    })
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
    json!({"type":"object","$defs":{"s":nonempty()},"unevaluatedProperties":false,"oneOf":[
        {"required":["action"],"properties":{"action":{"const":"hosts"}}},
        {"required":["action"],"properties":{"action":{"const":"audit"},"limit":int_min(0),"host":s}},
        {"required":["host"],"properties":{"host":s,"timeout_ms":int_min(0)},"oneOf":[
            {"properties":{"action":{"enum":["brief","doctor","connection_status","observe"]},"refresh":boolean(),"max_instructions_bytes":int(0,32768),"if_boot_id":boot()}},
            {"properties":{"action":{"const":"wait"},"after_boot":s,"expect_host_key":s,"until":choice(&["ssh","shell","helper"]),"refresh":boolean(),"max_instructions_bytes":int(0,32768)},"required":["action","after_boot"]}
        ]}
    ]})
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
    json!({"type":"object","$defs":{"s":nonempty()},"required":["action"],
    "unevaluatedProperties":false,"oneOf":[
        {"properties":{"action":{"const":"list"}}},
        {"properties":{"action":{"const":"close"},"tunnel_id":s},"required":["tunnel_id"]},
        {"properties":{"action":{"const":"open"},"host":s,"kind":choice(&["local","reverse","socks"]),"listen":s,"destination":s,
            "mode":choice(&["ssh","helper"]),"allow_exposure":boolean(),"if_boot_id":boot()},"required":["host"]}
    ]})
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
