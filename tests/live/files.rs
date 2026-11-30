use std::os::unix::fs::PermissionsExt;

use super::support::{Live, number, shell_quote, text, write};

#[test]
fn binary_put_get_and_literal_colon_path_round_trip() -> Result<(), String> {
    let live = Live::new("files-roundtrip")?;
    let host = live.host().to_string();
    let remote = live.remote_dir()?;
    let source = live.path("a:b.bin");
    let bytes = b"rhost\0binary\xffpayload\n";
    write(&source, bytes)?;
    let target = format!("{remote}/a:b.bin");
    let put = live.ok(&[
        "--json",
        "fs",
        "put",
        &host,
        &source.to_string_lossy(),
        &target,
        "--checksum",
    ])?;
    assert_eq!(put.value["data"]["backend"], "rsync");
    assert_eq!(put.value["data"]["checksum_verified"], true);
    let destination = live.path("download");
    std::fs::create_dir_all(&destination)
        .map_err(|error| format!("prepare download directory: {error}"))?;
    let get = live.ok(&[
        "--json",
        "fs",
        "get",
        &host,
        &target,
        &destination.to_string_lossy(),
        "--checksum",
    ])?;
    assert_eq!(get.value["data"]["checksum_verified"], true);
    let fetched = std::fs::read(destination.join("a:b.bin"))
        .map_err(|error| format!("read downloaded file: {error}"))?;
    assert_eq!(fetched, bytes);
    live.cleanup_remote(&remote)
}

#[test]
fn write_and_patch_are_cas_guarded_and_preserve_mode() -> Result<(), String> {
    let live = Live::new("files-cas")?;
    let host = live.host().to_string();
    let remote = live.remote_dir()?;
    let target = format!("{remote}/quoted ' file.txt");
    let initial = live.path("initial.txt");
    let replacement = live.path("replacement.txt");
    write(&initial, b"alpha\nbeta\n")?;
    write(&replacement, b"gamma\n")?;
    std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("chmod fixture: {error}"))?;
    live.ok(&[
        "--json",
        "fs",
        "write",
        &host,
        &target,
        "--from",
        &initial.to_string_lossy(),
        "--create",
    ])?;
    live.exec(&format!("chmod 640 -- {}", shell_quote(&target)))?;
    let read = live.ok(&["--json", "fs", "read", &host, &target])?;
    let hash = text(&read.value, "/data/sha256")?.to_string();
    live.ok(&[
        "--json",
        "fs",
        "write",
        &host,
        &target,
        "--from",
        &replacement.to_string_lossy(),
        "--if-hash",
        &hash,
    ])?;
    let mode = live.exec(&format!("stat -c %a -- {}", shell_quote(&target)))?;
    assert_eq!(
        text(&mode.value, "/data/output/stdout/content")?.trim(),
        "640"
    );
    let stale = live.error(
        "FILE_CONFLICT",
        &[
            "--json",
            "fs",
            "write",
            &host,
            &target,
            "--from",
            &initial.to_string_lossy(),
            "--if-hash",
            &hash,
        ],
    )?;
    assert_eq!(stale.output.status.code(), Some(255));
    let final_read = live.ok(&["--json", "fs", "read", &host, &target])?;
    assert_eq!(text(&final_read.value, "/data/content")?, "gamma\n");
    let patch = live.path("exact-patch.json");
    let mut hash = text(&final_read.value, "/data/sha256")?.to_string();
    for (old, new) in [("gamma\n", "delta\n"), ("delta\n", "finished\n")] {
        let document = serde_json::json!({"sha256": hash, "edits": [{"old": old, "new": new}]});
        write(&patch, document.to_string().as_bytes())?;
        let result = live.ok(&[
            "--json",
            "fs",
            "patch",
            &host,
            &target,
            "--patch",
            &patch.to_string_lossy(),
        ])?;
        hash = text(&result.value, "/data/sha256")?.to_string();
    }
    let patched = live.ok(&["--json", "fs", "read", &host, &target])?;
    assert_eq!(text(&patched.value, "/data/content")?, "finished\n");
    assert_eq!(text(&patched.value, "/data/sha256")?, hash);
    let mode = live.exec(&format!("stat -c %a -- {}", shell_quote(&target)))?;
    assert_eq!(
        text(&mode.value, "/data/output/stdout/content")?.trim(),
        "640"
    );
    live.cleanup_remote(&remote)
}

#[test]
fn sync_plan_apply_and_delete_are_explicit() -> Result<(), String> {
    let live = Live::new("files-sync")?;
    let host = live.host().to_string();
    let remote = live.remote_dir()?;
    let source = live.path("tree");
    std::fs::create_dir_all(source.join("sub"))
        .map_err(|error| format!("prepare sync tree: {error}"))?;
    write(&source.join("a.txt"), b"a\n")?;
    write(&source.join("sub/b.txt"), b"b\n")?;
    live.exec(&format!(
        "printf orphan > {}/orphan.txt",
        shell_quote(&remote)
    ))?;
    let source_text = source.to_string_lossy();
    let dry = live.ok(&[
        "--json",
        "fs",
        "sync",
        &host,
        &source_text,
        &remote,
        "--dry-run",
    ])?;
    assert_eq!(dry.value["data"]["dry_run"], true);
    assert_eq!(dry.value["data"]["delete"], false);
    let applied = live.ok(&["--json", "fs", "sync", &host, &source_text, &remote])?;
    assert_eq!(applied.value["data"]["dry_run"], false);
    let orphan = live.exec(&format!("test -e {}/orphan.txt", shell_quote(&remote)))?;
    assert_eq!(number(&orphan.value, "/data/execution/exit_code")?, 0);
    live.ok(&[
        "--json",
        "fs",
        "sync",
        &host,
        &source_text,
        &remote,
        "--delete",
    ])?;
    let gone = live.exec(&format!("test ! -e {}/orphan.txt", shell_quote(&remote)))?;
    assert_eq!(number(&gone.value, "/data/execution/exit_code")?, 0);
    live.cleanup_remote(&remote)
}

#[test]
fn transfer_failures_and_resolved_root_targets_are_refused() -> Result<(), String> {
    let live = Live::new("files-failures")?;
    let host = live.host().to_string();
    let destination = live.path("missing-download");
    let failed = live.error(
        "TRANSFER_FAILED",
        &[
            "--json",
            "fs",
            "get",
            &host,
            "/tmp/rhost-file-that-does-not-exist",
            &destination.to_string_lossy(),
        ],
    )?;
    assert_eq!(failed.value["error"]["retryable"], true);

    let source = live.path("danger-tree");
    std::fs::create_dir_all(&source).map_err(|error| format!("create source: {error}"))?;
    write(&source.join("file"), b"never copied")?;
    let refused = live.error(
        "SYNC_REJECTED",
        &[
            "--json",
            "fs",
            "sync",
            &host,
            &source.to_string_lossy(),
            "/",
            "--delete",
        ],
    )?;
    assert_eq!(refused.output.status.code(), Some(255));
    Ok(())
}

#[test]
fn live_editing_refuses_symlinked_targets_and_parents_without_following_them() -> Result<(), String>
{
    let live = Live::new("fs-edit-symlink")?;
    let host = live.host().to_string();
    let remote = live.remote_dir()?;
    let quoted = shell_quote(&remote);
    let setup = live.exec(&format!(
        "mkdir -p {quoted}/realdir && printf 'target\n' > {quoted}/realdir/nested.txt \
         && ln -s realdir {quoted}/dirlink \
         && ln -s {quoted}/realdir/nested.txt {quoted}/filelink"
    ))?;
    assert_eq!(
        number(&setup.value, "/data/execution/exit_code")?,
        0,
        "{setup:?}"
    );

    let real = format!("{remote}/realdir/nested.txt");
    let file_link = format!("{remote}/filelink");
    let parent_link = format!("{remote}/dirlink/nested.txt");
    let created_through_link = format!("{remote}/dirlink/new/file.txt");
    let source = live.path("replacement.txt");
    write(
        &source,
        b"replacement
",
    )?;

    for path in [&file_link, &parent_link] {
        live.error(
            "INVALID_TARGET",
            &["--json", "fs", "read", &host, path.as_str()],
        )?;
        live.error(
            "INVALID_TARGET",
            &[
                "--json",
                "fs",
                "write",
                &host,
                path,
                "--from",
                &source.to_string_lossy(),
                "--create",
            ],
        )?;
    }

    let current = live.ok(&["--json", "fs", "read", &host, &real])?;
    let hash = text(&current.value, "/data/sha256")?;
    let document = live.path("symlink-patch.json");
    let document_body =
        format!(r#"{{"sha256":"{hash}","edits":[{{"start":1,"end":1,"text":"replacement\n"}}]}}"#);
    write(&document, document_body.as_bytes())?;
    live.error(
        "INVALID_TARGET",
        &[
            "--json",
            "fs",
            "patch",
            &host,
            &file_link,
            "--patch",
            &document.to_string_lossy(),
        ],
    )?;
    live.error(
        "INVALID_TARGET",
        &[
            "--json",
            "fs",
            "write",
            &host,
            &created_through_link,
            "--from",
            &source.to_string_lossy(),
            "--parents",
            "--create",
        ],
    )?;

    let no_new_parent = live.exec(&format!(
        "test ! -e {quoted}/realdir/new/file.txt && test ! -e {quoted}/dirlink/new/file.txt"
    ))?;
    assert_eq!(
        number(&no_new_parent.value, "/data/execution/exit_code")?,
        0,
        "{no_new_parent:?}"
    );
    let final_read = live.ok(&["--json", "fs", "read", &host, &real])?;
    assert_eq!(
        text(&final_read.value, "/data/content")?,
        "target
"
    );
    live.cleanup_remote(&remote)
}

#[test]
fn caller_cas_images_and_default_directory_exclusions() -> Result<(), String> {
    let live = Live::new("files-v7")?;
    let host = live.host();
    let remote = live.remote_dir()?;
    let result = (|| {
        let root = shell_quote(&remote);
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jAk0AAAAASUVORK5CYII=";
        let setup = live.exec(&format!(
            "mkdir -p {root}/pkg/node_modules && printf '%s' {png} | base64 -d > {root}/pixel.png; \
             printf before > {root}/file.txt; printf before > {root}/pkg/node_modules/hidden.txt"
        ))?;
        assert_eq!(number(&setup.value, "/data/execution/exit_code")?, 0);
        let path = format!("{remote}/file.txt");
        let patch = live.path("patch");
        write(&patch, br#"{"edits":[{"old":"before","new":"after"}]}"#)?;
        let patch = patch.to_str().ok_or("patch path")?;
        let args = ["fs", "patch", host, &path, "--patch", patch, "--json"];
        let refused = live.error("PRECONDITION_REQUIRED", &args)?;
        assert_eq!(
            refused.value["error"]["recovery"]["submission"],
            "not_submitted"
        );
        live.ok(&["fs", "read", host, &path, "--json"])?;
        let edited = live.ok(&args)?;
        assert_eq!(edited.value["data"]["mutation"], "applied");
        let image = live.ok(&[
            "fs",
            "read",
            host,
            &format!("{remote}/pixel.png"),
            "--format",
            "auto",
            "--json",
        ])?;
        assert_eq!(image.value["data"]["media_type"], "image/png");
        assert_eq!(image.value["data"]["data_base64"], png);
        let refused = live.error(
            "UNSUPPORTED_MEDIA",
            &["fs", "read", host, &path, "--format", "image", "--json"],
        )?;
        assert_eq!(refused.value["error"]["recovery"]["stage"], "execution");
        let query = live.path("find.json");
        write(
            &query,
            serde_json::json!({"root":remote,"glob":"*.txt"})
                .to_string()
                .as_bytes(),
        )?;
        let query = query.to_str().ok_or("find parameters")?;
        let filtered = live.ok(&["fs", "find", host, "--from", query, "--json"])?;
        let all = live.ok(&[
            "fs",
            "find",
            host,
            "--from",
            query,
            "--no-default-excludes",
            "--json",
        ])?;
        assert_eq!(
            filtered.value["data"]["items"]
                .as_array()
                .ok_or("find items")?
                .len(),
            1
        );
        assert_eq!(
            all.value["data"]["items"]
                .as_array()
                .ok_or("find items")?
                .len(),
            2
        );
        let search = live.path("search.json");
        write(
            &search,
            serde_json::json!({"root":remote,"glob":"*.txt","pattern":"before"})
                .to_string()
                .as_bytes(),
        )?;
        let search = search.to_str().ok_or("search parameters")?;
        let filtered = live.ok(&["fs", "search", host, "--from", search, "--json"])?;
        let all = live.ok(&[
            "fs",
            "search",
            host,
            "--from",
            search,
            "--no-default-excludes",
            "--json",
        ])?;
        assert_eq!(
            filtered.value["data"]["items"]
                .as_array()
                .ok_or("search items")?
                .len(),
            0
        );
        assert_eq!(
            all.value["data"]["items"]
                .as_array()
                .ok_or("search items")?
                .len(),
            1
        );
        Ok(())
    })();
    let cleanup = live.cleanup_remote(&remote);
    result.and(cleanup)
}
