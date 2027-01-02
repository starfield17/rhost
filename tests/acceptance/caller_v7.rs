use crate::support::{Harness, envelope};
use std::os::unix::fs::PermissionsExt;

#[test]
fn local_observation_enables_cas_and_corruption_refuses_before_ssh() -> Result<(), String> {
    let h = Harness::open("caller-cas")?;
    crate::hosts::local_host(&h)?;
    h.write("edited", "before\n", None)?;
    h.write(
        "patch",
        r#"{"edits":[{"old":"before","new":"after"}]}"#,
        None,
    )?;
    let path = h.path("edited").to_string_lossy().into_owned();
    let patch = h.path("patch").to_string_lossy().into_owned();
    let patch_args = ["fs", "patch", "gpu", &path, "--patch", &patch, "--json"];
    let (_, refused) = envelope(&h, &patch_args)?;
    assert_eq!(refused["error"]["code"], "PRECONDITION_REQUIRED");
    assert_eq!(refused["error"]["recovery"]["submission"], "not_submitted");
    assert!(h.tool_calls("ssh").is_empty());
    let (_, read) = envelope(&h, &["fs", "read", "gpu", &path, "--json"])?;
    assert_eq!(read["data"]["content"], "before\n");
    let (_, edited) = envelope(&h, &patch_args)?;
    assert_eq!(edited["data"]["mutation"], "applied", "{edited}");
    assert_eq!(std::fs::read(&path).map_err(|e| e.to_string())?, b"after\n");
    let caller = h.path("state/v7/caller");
    assert_eq!(
        std::fs::metadata(&caller)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    for entry in std::fs::read_dir(caller).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        std::fs::write(entry.path(), b"invalid json").map_err(|e| e.to_string())?;
    }
    let before = h.tool_calls("ssh").len();
    let (_, refused) = envelope(&h, &patch_args)?;
    assert_eq!(refused["error"]["code"], "PRECONDITION_REQUIRED");
    assert_eq!(h.tool_calls("ssh").len(), before);
    Ok(())
}

#[test]
fn run_tag_retries_across_processes_and_wait_passes_exit_code() -> Result<(), String> {
    let h = Harness::open("caller-run")?;
    crate::hosts::local_host(&h)?;
    let state = h.path("remote-state");
    let h = h.env("RHOST_REMOTE_STATE", &state.to_string_lossy());
    let start = |command| {
        envelope(
            &h,
            &[
                "run",
                "start",
                "gpu",
                "--tag",
                "trial",
                "--ttl",
                "1m",
                "--command",
                command,
                "--json",
            ],
        )
    };
    let (_, launched) = start("printf once; printf err >&2; exit 19")?;
    assert_eq!(launched["ok"], true, "{launched}");
    let id = launched["data"]["run"]["run_id"].as_str().ok_or("run id")?;
    let (_, replay) = start("printf once; printf err >&2; exit 19")?;
    assert_eq!(replay["data"]["run"]["run_id"], id);
    let before = h.tool_calls("ssh").len();
    let (_, refused) = start("printf other")?;
    assert_eq!(refused["error"]["code"], "RUN_CONFLICT");
    assert_eq!(h.tool_calls("ssh").len(), before);
    let (outcome, waited) = envelope(
        &h,
        &[
            "run",
            "wait",
            "gpu",
            id,
            "--timeout",
            "10s",
            "--max-bytes",
            "10",
            "--json",
        ],
    )?;
    assert_eq!(outcome.status, 19, "{waited}");
    assert_eq!(waited["data"]["run"]["completion"]["exit_code"], 19);
    assert_eq!(waited["data"]["stdout"]["content_base64"], "b25jZQ==");
    let (_, watched) = envelope(
        &h,
        &[
            "run",
            "watch",
            "gpu",
            id,
            "--wait",
            "0s",
            "--stdout-since",
            "last",
            "--stderr-since",
            "last",
            "--json",
        ],
    )?;
    assert_eq!(watched["data"]["stdout"]["from"], 4);
    assert_eq!(watched["data"]["stderr"]["from"], 3);
    Ok(())
}

#[test]
fn wait_timeout_preserves_snapshot_and_run_can_finish() -> Result<(), String> {
    let h = Harness::open("wait-timeout")?;
    crate::hosts::local_host(&h)?;
    let state = h.path("remote-state");
    let h = h.env("RHOST_REMOTE_STATE", &state.to_string_lossy());
    let cwd = h.path("");
    let cwd = cwd.to_str().ok_or("fixture path")?;
    // Keep the Run active until the timeout snapshot has been checked.
    // Bound the fixture's lifetime in case an assertion fails.
    let command = "attempt=0
    while [ \"$attempt\" -lt 300 ] && [ -d \"$PWD\" ]; do
        if [ -e finish ]; then exit 14; fi
        attempt=$((attempt + 1))
        sleep 0.1
    done
    exit 1";
    let (_, launched) = envelope(
        &h,
        &[
            "run",
            "start",
            "gpu",
            "--cwd",
            cwd,
            "--command",
            command,
            "--json",
        ],
    )?;
    let id = launched["data"]["run"]["run_id"].as_str().ok_or("run id")?;
    let (outcome, expired) =
        envelope(&h, &["run", "wait", "gpu", id, "--timeout", "3s", "--json"])?;
    assert_eq!(outcome.status, 124, "{expired}");
    assert_eq!(expired["error"]["code"], "REMOTE_COMMAND_TIMEOUT");
    assert_eq!(expired["data"]["run"]["run_id"], id, "{expired}");
    h.write("finish", "", None)?;
    let (outcome, done) = envelope(
        &h,
        &["run", "wait", "gpu", id, "--timeout", "10s", "--json"],
    )?;
    assert_eq!(outcome.status, 14, "{done}");
    Ok(())
}

#[test]
fn image_read_enforces_default_and_maximum_raw_byte_budgets() -> Result<(), String> {
    let h = Harness::open("image-limit")?;
    crate::hosts::local_host(&h)?;
    let path = h.path("magic");
    let mut bytes = vec![0; 8 * 1024 * 1024];
    bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    let path = path.to_str().ok_or("image path")?;
    let (_, too_large) = envelope(
        &h,
        &["fs", "read", "gpu", path, "--format", "auto", "--json"],
    )?;
    assert_eq!(too_large["error"]["code"], "FILE_TOO_LARGE");
    let (_, image) = envelope(
        &h,
        &[
            "fs",
            "read",
            "gpu",
            path,
            "--format",
            "image",
            "--max-bytes",
            "8388608",
            "--json",
        ],
    )?;
    assert_eq!(image["data"]["bytes"], bytes.len(), "{:?}", image["error"]);
    assert_eq!(image["data"]["media_type"], "image/png");
    assert_eq!(
        image["data"]["sha256"],
        crate::remote_fs_support::sha256_hex(&bytes)
    );
    assert!(
        image["data"]["data_base64"]
            .as_str()
            .is_some_and(|data| data.len() == bytes.len().div_ceil(3) * 4)
    );
    Ok(())
}

#[test]
fn omitted_generation_on_an_unprepared_run_list_has_typed_readiness() -> Result<(), String> {
    let h = Harness::open("caller-no-namespace")?;
    crate::hosts::local_host(&h)?;
    let state = h.path("missing-namespace");
    let h = h.env("RHOST_REMOTE_STATE", &state.to_string_lossy());
    let (_, refused) = envelope(&h, &["run", "list", "gpu", "--json"])?;
    assert_eq!(refused["error"]["code"], "HELPER_UNREADY");
    assert_eq!(refused["error"]["recovery"]["submission"], "not_submitted");
    assert!(!h.path("missing-namespace").exists());
    Ok(())
}

#[test]
fn plain_reads_writes_and_patches_share_the_json_cas_ledger() -> Result<(), String> {
    use crate::support::{run, run_with_stdin};
    let h = Harness::open("plain-cas")?;
    crate::hosts::local_host(&h)?;
    h.write("file", "before\n", None)?;
    let path = h.path("file");
    let path = path.to_str().ok_or("path")?;
    let read = run(&h, &["fs", "read", "gpu", path])?;
    assert_eq!(read.status, 0, "{}", read.stderr);
    assert_eq!(read.stdout, "before\n");
    let write = run_with_stdin(&h, &["fs", "write", "gpu", path], b"middle\n")?;
    assert_eq!(write.status, 0, "{}", write.stderr);
    let patch = run_with_stdin(
        &h,
        &["fs", "patch", "gpu", path],
        br#"{"edits":[{"old":"middle","new":"after"}]}"#,
    )?;
    assert_eq!(patch.status, 0, "{}", patch.stderr);
    assert_eq!(std::fs::read(path).map_err(|e| e.to_string())?, b"after\n");
    let (_, replaced) = crate::support::envelope_with_stdin(
        &h,
        &["fs", "write", "gpu", path, "--json"],
        b"final\n",
    )?;
    assert_eq!(replaced["data"]["mutation"], "applied", "{replaced}");
    Ok(())
}
