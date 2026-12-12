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
