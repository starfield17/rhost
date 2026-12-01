use crate::support::{Harness, envelope};
use serde_json::json;

#[test]
fn invalid_device_requests_and_a_later_policy_refusal_never_start_ssh() -> Result<(), String> {
    let harness = Harness::open("device-preflight")?;
    let policy = harness.path("policy.toml");
    let harness = harness.env("RHOST_POLICY", &policy.to_string_lossy());
    harness.write("policy.toml", "[hosts.staging]\nread_only = true\n", None)?;

    let run = |hosts, subdir| {
        envelope(
            &harness,
            &[
                "run",
                "--at",
                "project",
                "--hosts",
                hosts,
                "--subdir",
                subdir,
                "--command",
                "true",
                "--json",
            ],
        )
    };
    for (hosts, subdir, code) in [
        ("gpu,staging", ".", "POLICY_DENIED"),
        ("gpu,gpu", ".", "CONFIG_INVALID"),
        ("gpu", "../elsewhere", "CONFIG_INVALID"),
    ] {
        let (outcome, value) = run(hosts, subdir)?;
        assert_eq!(outcome.status, 255);
        assert_eq!(value["operation"], "run.matrix");
        assert_eq!(value["error"]["code"], code);
        assert_eq!(value["error"]["recovery"]["submission"], "not_submitted");
        assert!(value.get("host").is_none());
    }
    let (_, value) = envelope(&harness, &["push", ".", "staging", "--json"])?;
    assert_eq!(value["operation"], "device.push");
    assert_eq!(value["error"]["code"], "POLICY_DENIED");
    for (source, dst) in [("../outside", "dst"), ("report", "/"), ("report", "home")] {
        let (_, value) = envelope(
            &harness,
            &[
                "pull", "gpu", source, dst, "--at", "project", "--delete", "--json",
            ],
        )?;
        assert_eq!(value["operation"], "device.pull");
        assert_eq!(value["error"]["code"], "CONFIG_INVALID");
    }
    harness.assert_no_remote_tool("Device Mode preflight")
}

#[test]
fn named_matrix_hash_drift_on_a_later_host_refuses_before_launch() -> Result<(), String> {
    let harness = Harness::open("named-drift")?;
    let state = harness
        .path("remote")
        .parent()
        .ok_or("missing parent")?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join("remote");
    for (host, byte) in [("gpu", "a"), ("staging", "b")] {
        let base = state.join(host).join("rhost/trees");
        let project = base.join("named/project");
        std::fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(base.join(".meta")).map_err(|e| e.to_string())?;
        let meta = json!({"name":"project","tree_hash":byte.repeat(64),"remote_path":project,
            "files":0,"bytes":0,"updated_unix":0});
        std::fs::write(base.join(".meta/named-project.json"), meta.to_string())
            .map_err(|e| e.to_string())?;
    }
    let harness = harness.env("RHOST_DEVICE_TEST_STATE", &state.to_string_lossy());
    harness.stub(
        "ssh",
        r#"
while [ "$1" != -- ]; do shift; done
case "$2" in gpu|staging) ;; *) exit 80;; esac
export XDG_STATE_HOME="$RHOST_DEVICE_TEST_STATE/$2"
case "$3" in *'printf'*|*'cat "$meta"'*) exec /bin/sh -c "$3";; *) exit 81;; esac
"#,
    )?;
    let (outcome, value) = envelope(
        &harness,
        &[
            "run",
            "matrix",
            "--at",
            "project",
            "--hosts",
            "staging,gpu",
            "--command",
            "true",
            "--json",
        ],
    )?;
    assert_eq!(outcome.status, 255);
    assert_eq!(value["operation"], "run.matrix");
    assert_eq!(value["error"]["code"], "TREE_MISMATCH");
    assert_eq!(value["error"]["recovery"]["submission"], "not_submitted");
    assert_eq!(
        harness.tool_calls("ssh").len(),
        4,
        "only the two hosts' tree lookups"
    );
    Ok(())
}

#[test]
fn tar_fallback_round_trips_long_paths_and_preserves_named_extras() -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    let harness = Harness::open("device-posix-tar")?;
    let scratch = harness.path("remote");
    let state = scratch
        .parent()
        .ok_or("missing parent")?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join("remote");
    let harness = harness.env("RHOST_DEVICE_TEST_STATE", &state.to_string_lossy());
    harness.stub(
        "ssh",
        r#"
while [ "$1" != -- ]; do shift; done
export XDG_STATE_HOME="$RHOST_DEVICE_TEST_STATE"
case "$3" in *'rsync --help'*) exit 127;; esac
exec /bin/sh -c "$3"
"#,
    )?;
    let name = format!("{}-é", "long".repeat(30));
    let executable = format!("project/nested/{name}");
    std::fs::create_dir_all(harness.path("project/nested")).map_err(|e| e.to_string())?;
    harness.write(&executable, "printf known\n", Some(0o700))?;
    harness.write("project/orphan", "keep", None)?;
    let project = harness.path("project");
    std::os::unix::fs::symlink(harness.path("home"), project.join("link"))
        .map_err(|e| e.to_string())?;

    let push = |mode| {
        let mut args = vec!["push", "project", "gpu", "--name", "project", "--json"];
        if let Some(flag) = mode {
            args.push(flag);
        }
        envelope(&harness, &args)
    };
    let (_, before) = push(None)?;
    assert_eq!(before["ok"], true, "{before}");
    assert_eq!(before["data"]["transport"], "tar");
    assert_eq!(before["data"]["skipped_symlinks"], 1);
    std::fs::remove_file(project.join("orphan")).map_err(|e| e.to_string())?;
    let (_, after) = push(None)?;
    assert_eq!(after["ok"], true, "{after}");
    let digest = |bytes: &[u8]| {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let record = format!("100755 {} 13 nested/{name}\0", digest(b"printf known\n"));
    assert_eq!(after["data"]["tree_hash"], digest(record.as_bytes()));
    let remote = state.join("rhost/trees/named/project");
    assert!(remote.join("orphan").is_file());
    assert!(!remote.join("link").exists());

    let (outcome, pulled) = envelope(
        &harness,
        &["pull", "gpu", ".", "download", "--at", "project", "--json"],
    )?;
    assert_eq!(outcome.status, 0, "{pulled}");
    assert_eq!(pulled["data"]["transport"], "tar");
    assert_eq!(pulled["data"]["files"], 2);
    let downloaded = harness.path("download").join("nested").join(name);
    assert_eq!(
        std::fs::read(&downloaded).map_err(|e| e.to_string())?,
        b"printf known\n"
    );
    assert_eq!(
        downloaded
            .metadata()
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o777,
        0o755
    );

    let (_, deleted) = push(Some("--delete"))?;
    assert_eq!(deleted["ok"], true, "{deleted}");
    assert!(!remote.join("orphan").exists());
    Ok(())
}
