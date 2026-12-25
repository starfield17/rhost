fn prepare(raw: &str) -> Result<super::request::Prepared, crate::remote::Error> {
    super::request::prepare("run.start", "gpu", raw)
}
use serde_json::json;
fn request() -> String {
    json!({
        "generation":"a".repeat(32),"key":format!("2000000000-{}","b".repeat(64)),"expires_unix":2000000000u64,
        "cwd":"/tmp","program":{"argv":["/bin/true"]},"environment":{"inherit":false,"values":{}}
    }).to_string()
}
#[test]
fn request_identity_and_closed_fields_are_validated_before_transport() {
    assert!(prepare(&request()).is_ok());
    let duplicate = request().replace("\"values\":{}", "\"values\":{\"A\":\"1\",\"A\":\"2\"}");
    assert!(prepare(&duplicate).is_err());
    for (name, value) in [
        ("expires_unix", json!(2000000001u64)),
        ("deadline_ms", json!(null)),
        ("memory_max_bytes", json!(null)),
        ("cpu_max_percent", json!(null)),
        ("pids_max", json!(null)),
        ("network", json!("host")),
        ("stdin_base64", json!("\n")),
        ("unknown", json!(true)),
    ] {
        let mut document: serde_json::Value =
            serde_json::from_str(&request()).unwrap_or_else(|e| panic!("fixture: {e}"));
        document[name] = value;
        assert!(prepare(&document.to_string()).is_err(), "{name}");
    }
}

#[test]
fn run_diff_request_validates_relpath_and_byte_budget() {
    let g = "a".repeat(32);
    let k = format!("2000000000-{}", "b".repeat(64));
    let ok = super::request::prepare(
        "run.diff",
        "gpu",
        &json!({"generation": g, "run_id": k, "path": "sub/dir/", "offset_bytes": 16, "max_bytes": 4096})
            .to_string(),
    );
    let prepared = ok.unwrap_or_else(|e| panic!("valid run.diff: {e:?}"));
    assert_eq!(prepared.kind, 26);
    assert_eq!(prepared.diff_max_bytes, Some(4096));
    for bad in [
        json!({"generation": g, "run_id": k, "path": null}),
        json!({"generation": g, "run_id": k, "max_bytes": 3}),
        json!({"generation": g, "run_id": k, "path": ""}),
        json!({"generation": g, "run_id": k, "path": "/etc/passwd"}),
        json!({"generation": g, "run_id": k, "path": "../escape"}),
        json!({"generation": g, "run_id": k, "path": "a/../b"}),
        json!({"generation": g, "run_id": k, "path": "a/./b"}),
        json!({"generation": g, "run_id": k, "path": "a//b"}),
        json!({"generation": g, "run_id": k, "max_bytes": 0}),
        json!({"generation": g, "run_id": k, "max_bytes": 1_048_577}),
    ] {
        assert!(
            super::request::prepare("run.diff", "gpu", &bad.to_string()).is_err(),
            "accepted invalid diff params: {bad}"
        );
    }
}

#[test]
fn network_and_cgroup_limits_validate_and_encode_wire_flags() {
    let mut base: serde_json::Value =
        serde_json::from_str(&request()).unwrap_or_else(|e| panic!("fixture: {e}"));
    // Default inherit keeps RH01 non-extended wire shape.
    base["network"] = json!("inherit");
    let inherit = prepare(&base.to_string()).unwrap_or_else(|e| panic!("inherit: {e:?}"));
    assert!(!inherit.extended);

    // network=none sets bit 4 (0x10) and enables RH02 extended path.
    base["network"] = json!("none");
    let isolated = prepare(&base.to_string()).unwrap_or_else(|e| panic!("none: {e:?}"));
    assert!(isolated.extended);
    assert_eq!(isolated.body.0.last().copied(), Some(0x10));

    // Limits without containment=cgroup are refused.
    for (field, value) in [
        ("memory_max_bytes", json!(67_108_864u64)),
        ("cpu_max_percent", json!(50u32)),
        ("pids_max", json!(32u64)),
    ] {
        let mut doc = base.clone();
        doc[field] = value;
        assert!(prepare(&doc.to_string()).is_err(), "{field} without cgroup");
    }

    // Out-of-range limit values are refused even with containment=cgroup.
    base["containment"] = json!("cgroup");
    for (field, value) in [
        ("memory_max_bytes", json!(0u64)),
        ("cpu_max_percent", json!(0u32)),
        ("cpu_max_percent", json!(100_001u32)),
        ("pids_max", json!(0u64)),
        ("pids_max", json!(4_194_305u64)),
    ] {
        let mut doc = base.clone();
        doc[field] = value;
        assert!(prepare(&doc.to_string()).is_err(), "invalid {field}");
    }

    // Valid cgroup + limits + network=none encodes flags 0xf1 and exact values.
    base["memory_max_bytes"] = json!(16_777_216u64);
    base["cpu_max_percent"] = json!(50u32);
    base["pids_max"] = json!(64u64);
    let prepared = prepare(&base.to_string()).unwrap_or_else(|e| panic!("valid: {e:?}"));
    assert!(prepared.extended);
    let tail = &prepared.body.0[prepared.body.0.len() - 21..];
    assert_eq!(tail[0], 0x01 | 0x10 | 0x20 | 0x40 | 0x80);
    assert_eq!(&tail[1..9], &16_777_216u64.to_be_bytes());
    assert_eq!(&tail[9..13], &50u32.to_be_bytes());
    assert_eq!(&tail[13..21], &64u64.to_be_bytes());
}
