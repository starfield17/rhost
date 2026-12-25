use super::dto::bind;
use serde_json::json;
#[test]
fn same_kind_foreign_evidence_is_refused() {
    let expected = "a".repeat(32);
    let other = "c".repeat(32);
    let key = format!("2000000000-{}", "b".repeat(64));
    let foreign = format!("2000000000-{}", "d".repeat(64));
    let good = json!({"run":{"generation":expected,"run_id":key,"status":"exited","completion":{"exit_code":0}}});
    assert!(bind(2, &good, Some(&expected), Some(&key)).is_ok());
    assert!(bind(3, &good, Some(&expected), Some(&key)).is_ok());
    assert!(bind(2, &good, Some(&other), Some(&key)).is_err());
    assert!(bind(3, &good, Some(&expected), Some(&foreign)).is_err());
    assert!(bind(4, &json!([good["run"]]), Some(&other), None).is_err());
    assert!(
        bind(
            5,
            &json!({"run_id":foreign,"delivered":true}),
            Some(&expected),
            Some(&key)
        )
        .is_err()
    );
    let diff_ok = json!({"generation":expected,"run_id":key});
    assert!(bind(26, &diff_ok, Some(&expected), Some(&key)).is_ok());
    assert!(bind(26, &diff_ok, Some(&other), Some(&key)).is_err());
    assert!(bind(26, &diff_ok, Some(&expected), Some(&foreign)).is_err());
}

#[test]
fn run_diff_decode_validates_entries_and_cursor() {
    let g = "a".repeat(32);
    let k = format!("2000000000-{}", "b".repeat(64));
    let mut w = crate::helper::Writer::default();
    assert!(w.text(&g).is_ok());
    assert!(w.text(&k).is_ok());
    assert!(w.text("src").is_ok());
    w.byte(0);
    w.byte(0);
    w.int(1);
    assert!(w.text("src/lib.rs").is_ok());
    w.byte(2);
    w.byte(1);
    w.byte(0);
    w.long(10);
    w.long(15);
    w.long(0);
    w.long(4);
    w.long(10);
    assert!(w.text("abcd").is_ok());
    let decoded = super::dto::decode(26, &w.0, false).unwrap_or_else(|e| panic!("decode: {e:?}"));
    assert_eq!(decoded["path"], "src");
    assert_eq!(decoded["changes"][0]["operation"], "modified");
    assert_eq!(decoded["changes"][0]["byte_delta"], 5);
    assert_eq!(decoded["diff_truncated"], true);
    assert_eq!(decoded["coverage"]["more"], true);
    assert_eq!(decoded["coverage"]["next"], 4);

    // Corrupt cursor (next - from != diff.len()) must fail with PROTOCOL_ERROR.
    let mut bad = crate::helper::Writer::default();
    assert!(bad.text(&g).is_ok());
    assert!(bad.text(&k).is_ok());
    assert!(bad.text("").is_ok());
    bad.byte(0);
    bad.byte(0);
    bad.int(0);
    bad.long(0);
    bad.long(99);
    bad.long(99);
    assert!(bad.text("ab").is_ok());
    assert!(super::dto::decode(26, &bad.0, false).is_err());
}

#[test]
fn autopsy_resources_decode_cgroup_telemetry_and_oom_attribution() {
    use crate::helper::Writer;

    fn encode_autopsy(signal: u32, mask: u32, metrics: &[u64]) -> Vec<u8> {
        let mut w = Writer::default();
        let _ = w.text(&"a".repeat(32));
        let _ = w.text(&format!("2000000000-{}", "b".repeat(64)));
        w.byte(4); // exited
        w.byte(2); // signal
        w.int(signal);
        w.int(mask);
        for &m in metrics {
            w.long(m);
        }
        w.byte(1); // cgroup
        w.byte(1); // empty
        w.byte(0); // live = false
        w.0
    }

    // Full 12-bit cgroup telemetry with OOM kill attribution.
    let oom_bytes = encode_autopsy(
        9,
        0xfff,
        &[
            100, 50, 4096, 16_777_216, 1, 2, 150_000, 100_000, 50_000, 1, 4, 25_000,
        ],
    );
    let oom = super::dto::decode(20, &oom_bytes, true).unwrap_or_else(|e| panic!("oom: {e:?}"));
    let res = &oom["run"]["resources"];
    assert_eq!(res["memory_peak_bytes"], json!(16_777_216));
    assert_eq!(res["memory_events"]["oom"], json!(1));
    assert_eq!(res["memory_events"]["oom_kill"], json!(1));
    assert_eq!(res["memory_events"]["high"], json!(2));
    assert_eq!(res["cpu_stat"]["usage_usec"], json!(150_000));
    assert_eq!(res["cpu_stat"]["nr_throttled"], json!(4));
    assert_eq!(res["cpu_stat"]["throttled_usec"], json!(25_000));
    assert_eq!(res["oom_killed"], json!(true));

    // Ordinary SIGKILL (signal 9 with oom_kill == 0) must NOT set oom_killed.
    let sigkill_bytes = encode_autopsy(
        9,
        0xfff,
        &[
            100, 50, 4096, 8_192_000, 0, 0, 50_000, 30_000, 20_000, 0, 0, 0,
        ],
    );
    let sigkill =
        super::dto::decode(20, &sigkill_bytes, true).unwrap_or_else(|e| panic!("sigkill: {e:?}"));
    assert_eq!(sigkill["run"]["completion"]["signal"], json!(9));
    assert_eq!(sigkill["run"]["resources"]["oom_killed"], json!(false));

    // Legacy 9-bit mask (bits 0..=8) remains readable with null new counters.
    let legacy_bytes = encode_autopsy(9, 0x1ff, &[10, 20, 1024, 4096, 1, 0, 30, 10, 20]);
    let legacy =
        super::dto::decode(20, &legacy_bytes, true).unwrap_or_else(|e| panic!("legacy: {e:?}"));
    assert_eq!(legacy["run"]["resources"]["oom_killed"], json!(true));
    assert!(legacy["run"]["resources"]["memory_events"]["oom"].is_null());
    assert!(legacy["run"]["resources"]["cpu_stat"]["nr_throttled"].is_null());
    assert!(legacy["run"]["resources"]["cpu_stat"]["throttled_usec"].is_null());
}
