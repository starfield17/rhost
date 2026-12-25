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
