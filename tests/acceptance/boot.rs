//! Simulate network failure, unchanged identities and a real transition.
use crate::support::{Harness, envelope};
const BEFORE: &str = "00000000-0000-0000-0000-000000000001";
const SSH: &str = r#"
case "$*" in
  *'-O stop'*) exit 0;;
  *'ControlMaster=no'*'ControlPath=none'*'StrictHostKeyChecking=yes'*'UpdateHostKeys=no'*) ;;
  *) exit 2;;
esac
cat >/dev/null
if [ "$MODE" = outage ] && [ ! -e "$RHOST_TEST_CALLS.down" ]; then
  : > "$RHOST_TEST_CALLS.down"
  exit 255
fi
echo 'debug1: Server host key: example SHA256:placeholder' >&2
echo RHOST_BOOT
echo Linux
echo example
echo example
echo procfs
if [ "$MODE" = changed ]; then
  echo 00000000-0000-0000-0000-000000000002
else
  echo 00000000-0000-0000-0000-000000000001
fi
"#;
#[test]
fn a_drop_and_same_boot_never_retire_the_master() -> Result<(), String> {
    let h = Harness::open("boot-outage")?.env("MODE", "outage");
    h.stub("ssh", SSH)?;
    let (out, v) = envelope(
        &h,
        &[
            "wait",
            "gpu",
            "--after-boot",
            BEFORE,
            "--timeout",
            "1300ms",
            "--json",
        ],
    )?;
    assert_eq!(out.status, 124, "{v}");
    assert_eq!(v["error"]["code"], "REMOTE_COMMAND_TIMEOUT");
    assert!(h.calls_text().matches("ControlMaster=no").count() >= 2);
    assert!(!h.calls_text().contains("-O"));
    Ok(())
}
#[test]
fn changed_boot_requires_verified_key_before_master_cleanup() -> Result<(), String> {
    let h = Harness::open("boot-change")?.env("MODE", "changed");
    h.stub("ssh", SSH)?;
    let (_, v) = envelope(&h, &["observe", "gpu", "--json"])?;
    assert_eq!(v["data"]["boot_id_source"], "procfs", "{v}");
    let fp = v["data"]["host_key_fingerprint"]
        .as_str()
        .ok_or("fingerprint missing")?;
    let wait = |pin: &str| {
        envelope(
            &h,
            &[
                "wait",
                "gpu",
                "--after-boot",
                BEFORE,
                "--expect-host-key",
                pin,
                "--timeout",
                "2s",
                "--until",
                "ssh",
                "--json",
            ],
        )
    };
    let (_, failed) = wait("different")?;
    assert_eq!(failed["error"]["code"], "HOST_KEY_FAILED", "{failed}");
    assert_eq!(h.tool_calls("ssh").len(), 2);
    assert!(!h.calls_text().contains("-O"));
    let (_, ok) = wait(fp)?;
    assert_eq!(ok["data"]["boot_id"], v["data"]["boot_id"]);
    assert_eq!(ok["data"]["master_cleanup"], "stopped", "{ok}");
    assert_eq!(h.calls_text().matches("-O stop").count(), 1);
    Ok(())
}

#[test]
fn unavailable_boot_is_explicit_and_cannot_be_a_wait_baseline() -> Result<(), String> {
    let h = Harness::open("boot-unavailable")?;
    h.stub(
        "ssh",
        r#"cat >/dev/null
echo 'debug1: Server host key: example SHA256:placeholder' >&2
printf 'RHOST_BOOT\nFreeBSD\nexample\nexample\nunknown\n\n'"#,
    )?;
    let (_, observed) = envelope(&h, &["observe", "gpu", "--json"])?;
    assert_eq!(observed["data"]["boot_id"], "unknown", "{observed}");
    assert!(observed["data"]["reason"].is_string());
    let (_, failed) = envelope(&h, &["wait", "gpu", "--after-boot", "unknown", "--json"])?;
    assert_eq!(failed["error"]["code"], "CONFIG_INVALID");
    assert_eq!(h.tool_calls("ssh").len(), 1);
    Ok(())
}

#[test]
fn host_key_refusal_is_final_even_when_the_peer_stalls() -> Result<(), String> {
    let h = Harness::open("boot-refusal")?;
    h.stub(
        "ssh",
        r#"cat >/dev/null
echo 'debug1: Server host key: example SHA256:placeholder' >&2
exec sleep 10"#,
    )?;
    let (_, answer) = envelope(
        &h,
        &[
            "wait",
            "gpu",
            "--after-boot",
            BEFORE,
            "--expect-host-key",
            "different",
            "--timeout",
            "2s",
            "--json",
        ],
    )?;
    assert_eq!(answer["error"]["code"], "HOST_KEY_FAILED", "{answer}");
    assert_eq!(answer["error"]["retryable"], false);
    assert_eq!(h.tool_calls("ssh").len(), 1);
    Ok(())
}

#[test]
fn freebsd_uses_random_kernel_bytes_or_unknown() -> Result<(), String> {
    let h = Harness::open("boot-freebsd")?;
    h.stub(
        "ssh",
        r#"echo 'debug1: Server host key: example SHA256:placeholder' >&2
exec /bin/sh -s"#,
    )?;
    h.stub("uname", "echo FreeBSD")?;
    let schema: serde_json::Value =
        serde_json::from_str(crate::support::SCHEMA).map_err(|e| e.to_string())?;
    let validator = jsonschema::validator_for(&schema).map_err(|e| e.to_string())?;
    for (raw, expected) in [
        ("0123456789abcdef", "30313233-3435-3637-3839-616263646566"),
        ("short", "unknown"),
        ("0123456789abcdef0", "unknown"),
        (&r"\000".repeat(16), "unknown"),
        ("", "unknown"),
    ] {
        h.stub(
            "sysctl",
            &format!(
                r#"case "$*" in
                '-b kern.boot_id') printf '{raw}';;
                '-n kern.boottime') echo '{{ sec = 123, usec = 0 }}';;
                *) exit 1;;
            esac"#
            ),
        )?;
        let (_, v) = envelope(&h, &["observe", "gpu", "--json"])?;
        assert_eq!(v["data"]["boot_id"], expected, "{v}");
        let source = if expected == "unknown" {
            "unknown"
        } else {
            "kern.boot_id"
        };
        assert_eq!(v["data"]["boot_id_source"], source, "{v}");
        assert!(validator.is_valid(&v), "{v}");
    }
    Ok(())
}

#[test]
fn darwin_uses_bootsessionuuid_or_unknown() -> Result<(), String> {
    let h = Harness::open("boot-darwin")?;
    h.stub(
        "ssh",
        r#"echo 'debug1: Server host key: example SHA256:placeholder' >&2
exec /bin/sh -s"#,
    )?;
    h.stub(
        "uname",
        r#"case "$1" in
            -s) echo Darwin;;
            -r) echo 24.0.0;;
            -m) echo arm64;;
            *) echo Darwin;;
        esac"#,
    )?;
    let schema: serde_json::Value =
        serde_json::from_str(crate::support::SCHEMA).map_err(|e| e.to_string())?;
    let validator = jsonschema::validator_for(&schema).map_err(|e| e.to_string())?;
    for (raw, expected) in [
        (
            "A1B2C3D4-E5F6-4789-ABCD-EF0123456789",
            "a1b2c3d4-e5f6-4789-abcd-ef0123456789",
        ),
        ("00000000-0000-0000-0000-000000000000", "unknown"),
        ("not-a-uuid", "unknown"),
        ("", "unknown"),
    ] {
        h.stub(
            "sysctl",
            &format!(
                r#"case "$*" in
                '-n kern.bootsessionuuid') printf '%s\n' '{raw}';;
                '-n kern.boottime') echo '{{ sec = 123, usec = 0 }}';;
                *) exit 1;;
            esac"#
            ),
        )?;
        let (_, v) = envelope(&h, &["observe", "gpu", "--json"])?;
        assert_eq!(v["data"]["os"], "Darwin", "{v}");
        assert_eq!(v["data"]["machine"], "arm64", "{v}");
        assert_eq!(v["data"]["boot_id"], expected, "{v}");
        let source = if expected == "unknown" {
            "unknown"
        } else {
            "kern.bootsessionuuid"
        };
        assert_eq!(v["data"]["boot_id_source"], source, "{v}");
        assert!(validator.is_valid(&v), "{v}");
    }
    Ok(())
}

#[test]
fn darwin_doctor_brief_and_boot_guard_use_darwin_probes() -> Result<(), String> {
    let h = Harness::open("darwin-probes")?;
    h.stub(
        "ssh",
        r#"case "$*" in
            *'-O check'*) exit 255;;
        esac
        for argument in "$@"; do remote="$argument"; done
        exec /bin/bash -c "$remote""#,
    )?;
    h.stub(
        "setsid",
        r#"if [ "$1" = bash ] && [ "$2" = -lc ]; then shift 2; exec /bin/bash -c "$@"; fi
exec "$@""#,
    )?;
    h.stub(
        "uname",
        r#"case "$1" in
            -s) echo Darwin;;
            -r) echo 24.0.0;;
            -m) echo arm64;;
            *) echo Darwin;;
        esac"#,
    )?;
    h.stub("sw_vers", "echo macOS")?;
    h.stub("dscacheutil", "printf 'name: user\\nshell: /bin/zsh\\n'")?;
    let upper = "A1B2C3D4-E5F6-4789-ABCD-EF0123456789";
    let lower = "a1b2c3d4-e5f6-4789-abcd-ef0123456789";
    h.stub(
        "sysctl",
        &format!(
            r#"case "$*" in
            '-n kern.bootsessionuuid') echo '{upper}';;
            '-n hw.ncpu') echo 8;;
            '-n hw.memsize') echo 17179869184;;
            *) exit 1;;
        esac"#
        ),
    )?;

    let schema: serde_json::Value =
        serde_json::from_str(crate::support::SCHEMA).map_err(|e| e.to_string())?;
    let validator = jsonschema::validator_for(&schema).map_err(|e| e.to_string())?;

    let (doc_out, doc) = envelope(&h, &["doctor", "gpu", "--json"])?;
    assert_eq!(doc_out.status, 0, "{doc}");
    assert_eq!(doc["data"]["online"], true, "{doc}");
    assert_eq!(doc["data"]["os"], "macOS", "{doc}");
    assert_eq!(doc["data"]["kernel"], "24.0.0", "{doc}");
    assert_eq!(doc["data"]["arch"], "arm64", "{doc}");
    assert_eq!(doc["data"]["wsl"], false, "{doc}");
    assert!(
        doc["data"]["login_shell"]
            .as_str()
            .is_some_and(|s| s.starts_with('/')),
        "{doc}"
    );
    assert!(validator.is_valid(&doc), "{doc}");

    let (brief_out, brief) = envelope(&h, &["brief", "gpu", "--json"])?;
    assert_eq!(brief_out.status, 0, "{brief}");
    assert_eq!(brief["data"]["static"]["os"], "macOS", "{brief}");
    assert_eq!(brief["data"]["static"]["kernel"], "24.0.0", "{brief}");
    assert_eq!(brief["data"]["static"]["arch"], "arm64", "{brief}");
    assert_eq!(brief["data"]["static"]["boot_id"], lower, "{brief}");
    assert_eq!(
        brief["data"]["static"]["mem_total_bytes"], 17179869184u64,
        "{brief}"
    );
    assert!(validator.is_valid(&brief), "{brief}");

    let req = |boot: &str, cmd: &str| {
        let payload = serde_json::json!({
            "schema_version": 10,
            "operation": "exec",
            "host": "gpu",
            "if_boot_id": boot,
            "params": {"command": cmd},
        });
        crate::support::envelope_with_stdin(
            &h,
            &["request", "--from", "-"],
            payload.to_string().as_bytes(),
        )
    };
    let (exec_ok, ok_env) = req(lower, "printf guarded-ok")?;
    assert_eq!(exec_ok.status, 0, "{ok_env}");
    assert_eq!(
        ok_env["data"]["output"]["stdout"]["content"], "guarded-ok",
        "{ok_env}"
    );
    assert!(validator.is_valid(&ok_env), "{ok_env}");

    let (exec_bad, bad_env) = req(
        "00000000-0000-0000-0000-000000000001",
        "printf must-not-run",
    )?;
    assert_eq!(exec_bad.status, 255, "{bad_env}");
    assert_eq!(bad_env["error"]["code"], "CONTEXT_CHANGED", "{bad_env}");
    assert!(validator.is_valid(&bad_env), "{bad_env}");

    h.stub("sysctl", "echo '00000000-0000-0000-0000-000000000000'")?;
    let (exec_unavail, unavail_env) = req(lower, "printf must-not-run")?;
    assert_eq!(exec_unavail.status, 255, "{unavail_env}");
    assert_eq!(
        unavail_env["error"]["code"], "CONTEXT_UNAVAILABLE",
        "{unavail_env}"
    );
    assert!(validator.is_valid(&unavail_env), "{unavail_env}");
    for malformed in [
        "not-a-uuid",
        "a1b2c3d4-e5f6-4789-abcd-ef012345678z",
        "a1b2c3d-4e5f6-4789-abcd-ef0123456789",
        "a1b2c3d4-e5f6-4789-abcd-ef012345678",
    ] {
        h.stub("sysctl", &format!("echo '{malformed}'"))?;
        let (output, value) = req(lower, "printf must-not-run")?;
        assert_eq!(output.status, 255);
        assert_eq!(value["error"]["code"], "CONTEXT_UNAVAILABLE", "{value}");
    }
    Ok(())
}
