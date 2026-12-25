use super::{Fixture, finished, launch, message, namespace};
use serde_json::{Value, json};
use std::process::Command;

fn cli_json(f: &Fixture, args: &[&str]) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
        .args(args)
        .env("HOME", &f.root)
        .env("XDG_CONFIG_HOME", f.root.join(".config"))
        .env_remove("RHOST_POLICY")
        .env("RHOST_REMOTE_STATE", f.root.join("state"))
        .env("RHOST_CACHE_DIR", f.root.join("transport"))
        .env(
            "PATH",
            format!(
                "{}:{}",
                f.root.join("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .unwrap_or_else(|e| panic!("cli: {e}"));
    assert!(output.stderr.is_empty(), "stderr: {output:?}");
    let value: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("json: {e}: {output:?}"));
    let schema: Value = serde_json::from_str(include_str!("../../schemas/result-v10.schema.json"))
        .unwrap_or_else(|e| panic!("schema: {e}"));
    let validator = jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("validator: {e}"));
    assert!(validator.is_valid(&value), "schema rejected {value}");
    (output.status.success(), value)
}

#[test]
fn ephemeral_diff_inspects_overlay_without_mutating_and_paginates() -> std::io::Result<()> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let cwd = f.root.join("project");
    std::fs::create_dir_all(cwd.join("sub"))?;
    std::fs::write(cwd.join("keep.txt"), "same\n")?;
    std::fs::write(
        cwd.join("edit.txt"),
        "line1\nline2\nline3\nold-αβγ\nline5\nline6\n",
    )?;
    std::fs::write(cwd.join("gone.txt"), "remove-me\n")?;
    std::fs::write(cwd.join("sub/old.txt"), "inside-sub\n")?;
    std::fs::write(cwd.join("bin.dat"), b"hello")?;

    let script = concat!(
        "printf 'brand new\\n' > added.txt; ",
        "printf 'line1\\nline2\\nline3\\nnew-δϵζ-value\\nline5\\nline6\\n' > edit.txt; ",
        "printf 'same\\n' > keep.txt; ",
        "rm gone.txt; ",
        "rm -rf sub && mkdir sub && printf 'fresh\\n' > sub/new.txt; ",
        "printf 'a\\000b\\000c' > bin.dat"
    );
    let mut params = launch(&f, &g, expiry, script);
    params["cwd"] = json!(cwd);
    params["ephemeral"] = true.into();
    let started = f.request(&message("run.start", params.clone()));
    if started["ok"] == false {
        assert_eq!(started["error"]["code"], "UNSUPPORTED", "{started}");
        return Ok(());
    }
    let key = params["key"]
        .as_str()
        .unwrap_or_else(|| panic!("missing key"))
        .to_owned();
    let _ = finished(&f, &g, &params["key"]);

    // Working directory must remain completely untouched before apply.
    assert!(!cwd.join("added.txt").exists());
    assert!(cwd.join("gone.txt").exists());
    assert_eq!(std::fs::read(cwd.join("bin.dat"))?, b"hello");

    let g_str = g.as_str().unwrap_or("");
    // Full diff via CLI `rhost run diff`.
    let (ok, cli_res) = cli_json(
        &f,
        &["run", "diff", "gpu", &key, "--generation", g_str, "--json"],
    );
    assert!(ok, "{cli_res}");
    assert_eq!(cli_res["operation"], "run.diff");
    let data = &cli_res["data"];
    assert_eq!(data["generation"], g);
    assert_eq!(data["run_id"], key);
    assert_eq!(data["path"], Value::Null);
    assert_eq!(data["changes_truncated"], false);
    assert_eq!(data["incomplete"], false);
    assert_eq!(data["diff_truncated"], false);
    assert_eq!(data["coverage"]["more"], false);

    let changes = data["changes"]
        .as_array()
        .unwrap_or_else(|| panic!("changes array: {cli_res}"));
    let find = |p: &str| changes.iter().find(|c| c["path"] == p);

    assert!(
        find("keep.txt").is_none(),
        "unchanged copy-up must be skipped"
    );
    let added = find("added.txt").unwrap_or_else(|| panic!("missing added.txt: {changes:?}"));
    assert_eq!(added["operation"], "added");
    assert_eq!(added["kind"], "regular");
    assert_eq!(added["binary"], false);
    assert_eq!(added["whiteout"], false);
    assert_eq!(added["before_bytes"], 0);
    assert_eq!(added["after_bytes"], 10);
    assert_eq!(added["byte_delta"], 10);

    let edited = find("edit.txt").unwrap_or_else(|| panic!("missing edit.txt: {changes:?}"));
    assert_eq!(edited["operation"], "modified");
    assert_eq!(edited["binary"], false);

    let gone = find("gone.txt").unwrap_or_else(|| panic!("missing gone.txt: {changes:?}"));
    assert_eq!(gone["operation"], "deleted");
    assert_eq!(gone["whiteout"], true);
    assert_eq!(gone["before_bytes"], 10);
    assert_eq!(gone["after_bytes"], 0);
    assert_eq!(gone["byte_delta"], -10);

    let sub_old = find("sub/old.txt").unwrap_or_else(|| panic!("missing sub/old.txt: {changes:?}"));
    assert_eq!(sub_old["operation"], "deleted");
    assert_eq!(sub_old["whiteout"], true);
    let sub_new = find("sub/new.txt").unwrap_or_else(|| panic!("missing sub/new.txt: {changes:?}"));
    assert_eq!(sub_new["operation"], "added");

    let bin = find("bin.dat").unwrap_or_else(|| panic!("missing bin.dat: {changes:?}"));
    assert_eq!(bin["operation"], "modified");
    assert_eq!(bin["binary"], true);

    let full_diff = data["diff"]
        .as_str()
        .unwrap_or_else(|| panic!("diff text"))
        .to_owned();
    assert!(
        full_diff.contains("--- a/edit.txt\n+++ b/edit.txt\n"),
        "{full_diff}"
    );
    assert!(full_diff.contains("-old-αβγ\n"), "{full_diff}");
    assert!(full_diff.contains("+new-δϵζ-value\n"), "{full_diff}");
    assert!(
        full_diff.contains("Binary files a/bin.dat and b/bin.dat differ\n"),
        "{full_diff}"
    );
    assert!(
        full_diff.contains("--- a/gone.txt\n+++ /dev/null\n"),
        "{full_diff}"
    );

    // Path filter: exact file and directory prefix.
    let (ok, file_filtered) = cli_json(
        &f,
        &[
            "run",
            "diff",
            "gpu",
            &key,
            "--generation",
            g_str,
            "--path",
            "edit.txt",
            "--json",
        ],
    );
    assert!(ok, "{file_filtered}");
    assert_eq!(file_filtered["data"]["path"], "edit.txt");
    assert_eq!(
        file_filtered["data"]["changes"].as_array().map(Vec::len),
        Some(1)
    );
    assert!(
        file_filtered["data"]["diff"]
            .as_str()
            .unwrap_or("")
            .contains("+new-δϵζ-value\n")
    );
    assert!(
        !file_filtered["data"]["diff"]
            .as_str()
            .unwrap_or("")
            .contains("added.txt")
    );

    let (ok, dir_filtered) = cli_json(
        &f,
        &[
            "run",
            "diff",
            "gpu",
            &key,
            "--generation",
            g_str,
            "--path",
            "sub/",
            "--json",
        ],
    );
    assert!(ok, "{dir_filtered}");
    assert_eq!(dir_filtered["data"]["path"], "sub");
    let sub_changes = dir_filtered["data"]["changes"]
        .as_array()
        .unwrap_or_else(|| panic!("sub changes"));
    assert!(sub_changes.iter().all(|c| {
        let p = c["path"].as_str().unwrap_or("");
        p == "sub" || p.starts_with("sub/")
    }));
    assert!(sub_changes.iter().any(|c| c["path"] == "sub/old.txt"));
    assert!(sub_changes.iter().any(|c| c["path"] == "sub/new.txt"));

    // Bounded pagination across UTF-8 characters reconstructs the exact full diff.
    let mut reconstructed = String::new();
    let mut offset = 0u64;
    let mut pages = 0u32;
    loop {
        let page = f.request(&message(
            "run.diff",
            json!({
                "generation": g,
                "run_id": key,
                "offset_bytes": offset,
                "max_bytes": 41
            }),
        ));
        assert_eq!(page["ok"], true, "{page}");
        let chunk = page["data"]["diff"]
            .as_str()
            .unwrap_or_else(|| panic!("chunk"));
        assert!(chunk.len() <= 41);
        reconstructed.push_str(chunk);
        pages += 1;
        let next = page["data"]["coverage"]["next"]
            .as_u64()
            .unwrap_or_else(|| panic!("next"));
        assert_eq!(next, offset + chunk.len() as u64);
        if page["data"]["coverage"]["more"] == false {
            assert_eq!(page["data"]["diff_truncated"], false);
            assert_eq!(page["data"]["coverage"]["next_request"], Value::Null);
            break;
        }
        assert_eq!(page["data"]["diff_truncated"], true);
        assert_eq!(
            page["data"]["coverage"]["next_request"]["params"]["offset_bytes"],
            next
        );
        offset = next;
        assert!(pages < 64, "pagination did not terminate");
    }
    assert!(pages > 2, "expected multiple pages, got {pages}");
    assert_eq!(reconstructed, full_diff);

    // Offset past total diff bytes refuses with OUTPUT_RANGE_UNAVAILABLE.
    let oob = f.request(&message(
        "run.diff",
        json!({
            "generation": g,
            "run_id": key,
            "offset_bytes": full_diff.len() as u64 + 1,
            "max_bytes": 64
        }),
    ));
    assert_eq!(oob["ok"], false);
    assert_eq!(oob["error"]["code"], "OUTPUT_RANGE_UNAVAILABLE", "{oob}");

    // Read-only guarantee: run apply still succeeds cleanly after all diff inspections.
    let applied = f.request(&message(
        "run.apply",
        json!({"generation": g, "run_id": key}),
    ));
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["data"]["decision"], "applied");
    assert_eq!(
        std::fs::read_to_string(cwd.join("added.txt"))?,
        "brand new\n"
    );
    assert!(!cwd.join("gone.txt").exists());

    // After apply, run diff must refuse clearly with STATE_UNAVAILABLE.
    let after_apply = f.request(&message(
        "run.diff",
        json!({"generation": g, "run_id": key}),
    ));
    assert_eq!(after_apply["ok"], false);
    assert_eq!(
        after_apply["error"]["code"], "STATE_UNAVAILABLE",
        "{after_apply}"
    );
    Ok(())
}

#[test]
fn ephemeral_diff_handles_symlinks_and_non_regular_entries() -> std::io::Result<()> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let cwd = f.root.join("project-nonreg");
    std::fs::create_dir(&cwd)?;
    let mut params = launch(
        &f,
        &g,
        expiry,
        "printf 'hello\\n' > ok.txt; ln -s /etc/passwd sym; mkfifo pipe",
    );
    params["cwd"] = json!(cwd);
    params["ephemeral"] = true.into();
    let started = f.request(&message("run.start", params.clone()));
    if started["ok"] == false {
        assert_eq!(started["error"]["code"], "UNSUPPORTED", "{started}");
        return Ok(());
    }
    let key = params["key"]
        .as_str()
        .unwrap_or_else(|| panic!("key"))
        .to_owned();
    let _ = finished(&f, &g, &params["key"]);

    let res = f.request(&message(
        "run.diff",
        json!({"generation": g, "run_id": key}),
    ));
    assert_eq!(res["ok"], true, "{res}");
    let changes = res["data"]["changes"]
        .as_array()
        .unwrap_or_else(|| panic!("changes"));
    let sym = changes
        .iter()
        .find(|c| c["path"] == "sym")
        .unwrap_or_else(|| panic!("missing sym: {changes:?}"));
    assert_eq!(sym["operation"], "added");
    assert_eq!(sym["kind"], "symlink");
    assert_eq!(sym["byte_delta"], 0);
    let pipe = changes
        .iter()
        .find(|c| c["path"] == "pipe")
        .unwrap_or_else(|| panic!("missing pipe: {changes:?}"));
    assert_eq!(pipe["operation"], "added");
    assert_eq!(pipe["kind"], "non_regular");
    let ok_txt = changes
        .iter()
        .find(|c| c["path"] == "ok.txt")
        .unwrap_or_else(|| panic!("missing ok.txt: {changes:?}"));
    assert_eq!(ok_txt["operation"], "added");
    assert_eq!(ok_txt["kind"], "regular");
    assert!(
        res["data"]["diff"]
            .as_str()
            .unwrap_or("")
            .contains("+hello\n")
    );

    let discarded = f.request(&message(
        "run.discard",
        json!({"generation": g, "run_id": key}),
    ));
    assert_eq!(discarded["ok"], true, "{discarded}");
    let after_discard = f.request(&message(
        "run.diff",
        json!({"generation": g, "run_id": key}),
    ));
    assert_eq!(after_discard["ok"], false);
    assert_eq!(
        after_discard["error"]["code"], "STATE_UNAVAILABLE",
        "{after_discard}"
    );
    Ok(())
}

#[test]
fn ephemeral_diff_refuses_non_ephemeral_and_finalized_runs() -> std::io::Result<()> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);

    // 1. Ordinary (non-ephemeral) Run refuses with UNSUPPORTED.
    let ordinary = launch(&f, &g, expiry, "printf ok");
    let started = f.request(&message("run.start", ordinary.clone()));
    assert_eq!(started["ok"], true, "{started}");
    let _ = finished(&f, &g, &ordinary["key"]);
    let non_eph = f.request(&message(
        "run.diff",
        json!({"generation": g, "run_id": ordinary["key"]}),
    ));
    assert_eq!(non_eph["ok"], false);
    assert_eq!(non_eph["error"]["code"], "UNSUPPORTED", "{non_eph}");

    // 2. Unknown run_id refuses with RUN_NOT_FOUND.
    let missing = f.request(&message(
        "run.diff",
        json!({"generation": g, "run_id": format!("{expiry}-{}", "9".repeat(64))}),
    ));
    assert_eq!(missing["ok"], false);
    assert_eq!(missing["error"]["code"], "RUN_NOT_FOUND", "{missing}");

    // 3. Mismatched generation refuses with NAMESPACE_MISMATCH.
    let wrong_gen = f.request(&message(
        "run.diff",
        json!({"generation": "f".repeat(32), "run_id": ordinary["key"]}),
    ));
    assert_eq!(wrong_gen["ok"], false);
    assert_eq!(
        wrong_gen["error"]["code"], "NAMESPACE_MISMATCH",
        "{wrong_gen}"
    );

    // 4. Invalid path filter refuses locally with CONFIG_INVALID.
    let bad_path = f.request(&message(
        "run.diff",
        json!({"generation": g, "run_id": ordinary["key"], "path": "../escape"}),
    ));
    assert_eq!(bad_path["ok"], false);
    assert_eq!(bad_path["error"]["code"], "CONFIG_INVALID", "{bad_path}");

    // 5. Boot-id guard mismatch refuses with CONTEXT_CHANGED when boot_id is present.
    let meta = f.request(&message("metadata", json!({})));
    if let Some(boot) = meta["data"]["context"]["boot_id"].as_str() {
        let wrong_boot = if boot == "00000000-0000-0000-0000-000000000000" {
            "00000000-0000-0000-0000-000000000001"
        } else {
            "00000000-0000-0000-0000-000000000000"
        };
        let (ok, guarded) = cli_json(
            &f,
            &[
                "run",
                "diff",
                "gpu",
                ordinary["key"].as_str().unwrap_or(""),
                "--generation",
                g.as_str().unwrap_or(""),
                "--if-boot-id",
                wrong_boot,
                "--json",
            ],
        );
        assert!(!ok);
        assert_eq!(guarded["error"]["code"], "CONTEXT_CHANGED", "{guarded}");
    }

    // 6. Still-running ephemeral Run refuses with STATE_UNAVAILABLE.
    let cwd = f.root.join("project-live");
    std::fs::create_dir(&cwd)?;
    let gate = f.root.join("release-diff");
    let mut live_params = launch(
        &f,
        &g,
        expiry,
        &format!(
            "while [ ! -f {} ]; do sleep 0.05; done; printf x > a",
            gate.display()
        ),
    );
    live_params["key"] = json!(format!("{expiry}-{}", "8".repeat(64)));
    assert_ne!(live_params["key"], ordinary["key"]);
    live_params["cwd"] = json!(cwd);
    live_params["ephemeral"] = true.into();
    live_params["wait_ms"] = 0.into();
    let live_start = f.request(&message("run.start", live_params.clone()));
    if live_start["ok"] == true {
        let running_diff = f.request(&message(
            "run.diff",
            json!({"generation": g, "run_id": live_params["key"]}),
        ));
        assert_eq!(running_diff["ok"], false);
        assert_eq!(
            running_diff["error"]["code"], "STATE_UNAVAILABLE",
            "{running_diff}"
        );
        std::fs::write(&gate, b"go")?;
        let _ = finished(&f, &g, &live_params["key"]);
        let _ = f.request(&message(
            "run.discard",
            json!({"generation": g, "run_id": live_params["key"]}),
        ));
    } else {
        assert_eq!(live_start["ok"], false, "{live_start}");
        assert_eq!(live_start["error"]["code"], "UNSUPPORTED", "{live_start}");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn retained_diff_checks_ownership_identity_policy_and_read_budgets() -> std::io::Result<()> {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let parent = f.root.join("projects");
    let cwd = parent.join("work");
    fs::create_dir_all(&cwd)?;
    fs::set_permissions(&cwd, fs::Permissions::from_mode(0o700))?;
    let mut start = launch(&f, &g, expiry, "true");
    start["cwd"] = json!(cwd);
    let key = start["key"].as_str().unwrap_or_default().to_owned();
    assert_eq!(f.request(&message("run.start", start))["ok"], true);
    let _ = finished(&f, &g, &json!(key));
    // Model retained overlay files even where the kernel refuses new mounts.
    let dir = f.root.join("state/runs").join(&key);
    let upper = dir.join("upper");
    fs::create_dir(&upper)?;
    fs::set_permissions(&upper, fs::Permissions::from_mode(0o750))?;
    fs::write(dir.join("baseline"), [0; 32])?;
    let info = cwd.metadata()?;
    fs::write(
        dir.join("lower.id"),
        format!("{}:{}", info.dev(), info.ino()),
    )?;
    let inspect = |filter: &str| {
        let mut q = json!({"generation":g,"run_id":key});
        if !filter.is_empty() {
            q["path"] = json!(filter);
        }
        f.request(&message("run.diff", q))
    };
    let root = inspect("");
    assert_eq!(root["ok"], true, "{root}");
    assert_eq!(root["data"]["changes"][0]["path"], ".");
    assert_eq!(root["data"]["changes"][0]["kind"], "directory");
    let refused = || {
        let v = inspect("");
        assert_eq!(v["error"]["code"], "STATE_UNAVAILABLE", "{v}");
    };
    fs::rename(&parent, f.root.join("original"))?;
    symlink("original", &parent)?;
    refused();
    fs::remove_file(&parent)?;
    fs::create_dir_all(&cwd)?;
    refused();
    fs::remove_dir(&cwd)?;
    fs::remove_dir(&parent)?;
    fs::rename(f.root.join("original"), &parent)?;
    fs::write(dir.join("exchange"), "pending")?;
    refused();
    fs::remove_file(dir.join("exchange"))?;
    let status = dir.join("status");
    let saved = fs::read(&status)?;
    let mut stale = vec![0u8; 49];
    stale[..8].copy_from_slice(b"RHST0001");
    stale[8] = 3;
    stale[14] = 1;
    fs::write(&status, &stale)?;
    refused();
    assert_eq!(fs::read(&status)?, stale);
    fs::write(status, saved)?;
    let lock = dir.join("owner.lock");
    fs::rename(&lock, dir.join("saved-lock"))?;
    assert!(Command::new("mkfifo").arg(&lock).status()?.success());
    refused();
    fs::remove_file(&lock)?;
    fs::rename(dir.join("saved-lock"), lock)?;

    fs::write(upper.join("public"), "🦀\n")?;
    fs::create_dir(upper.join("private"))?;
    fs::write(upper.join("private/secret"), "redacted")?;
    let policy = f.root.join(".config/rhost");
    fs::create_dir_all(&policy)?;
    fs::write(
        policy.join("policy.toml"),
        format!(
            "[defaults]\nallow_paths=['{}']\n[hosts.gpu]\ndeny_paths=['{}/private/./secret']\n",
            cwd.display(),
            cwd.display()
        ),
    )?;
    for path in ["", "private/", "private/secret"] {
        let v = inspect(path);
        assert_eq!(v["error"]["code"], "POLICY_DENIED", "{v}");
        assert!(v["data"].is_null());
    }
    fs::remove_file(policy.join("policy.toml"))?;
    let unreadable = upper.join("unreadable");
    fs::write(cwd.join("unreadable"), "previous")?;
    fs::write(&unreadable, "changed")?;
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000))?;
    if fs::File::open(&unreadable).is_err() {
        let blocked = inspect("unreadable");
        assert_eq!(blocked["data"]["incomplete"], true, "{blocked}");
        assert_eq!(blocked["data"]["diff"], "");
    }
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600))?;
    let mut large = vec![b'x'; 8191];
    large.extend("🦀".as_bytes());
    large.resize(2 * 1024 * 1024 + 1, b'x');
    fs::write(upper.join("large"), &large)?;
    let text = inspect("large");
    assert_eq!(text["data"]["incomplete"], true, "{text}");
    assert_eq!(text["data"]["changes"][0]["binary"], false);
    large[0] = 0;
    fs::write(upper.join("large"), &large)?;
    let binary = inspect("large");
    assert_eq!(binary["data"]["incomplete"], true);
    assert_eq!(binary["data"]["changes"][0]["binary"], true);
    fs::write(cwd.join("large"), &large)?;
    assert_eq!(inspect("large")["data"]["incomplete"], true);
    let public = inspect("public");
    assert_eq!(public["data"]["incomplete"], false, "{public}");
    let diff = public["data"]["diff"].as_str().unwrap_or_default();
    let cursor = diff.find('🦀').unwrap_or_else(|| panic!("{public}"));
    let page = f.request(&message(
        "run.diff",
        json!({"generation":g,"run_id":key,"path":"public","offset_bytes":cursor,"max_bytes":4}),
    ));
    assert_eq!(page["data"]["diff"], "🦀", "{page}");
    let long = ("segment".repeat(30) + "/").repeat(11) + "binary";
    for (base, content) in [(&cwd, b"old".as_slice()), (&upper, b"\0".as_slice())] {
        let path = base.join(&long);
        fs::create_dir_all(path.parent().unwrap_or(base))?;
        fs::write(path, content)?;
    }
    assert_eq!(
        inspect(&long)["data"]["diff"],
        format!("Binary files a/{long} and b/{long} differ\n")
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn diff_reconciles_home_and_absolute_rules_before_reading_hunks() -> std::io::Result<()> {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let cwd = f.root.join("work");
    fs::create_dir(&cwd)?;
    let lower = cwd.metadata()?;
    let config = f.root.join(".config/rhost");
    fs::create_dir_all(&config)?;
    let policy = config.join("policy.toml");
    for (n, path) in [json!("~/work"), json!(cwd)].into_iter().enumerate() {
        let key = format!("{expiry}-{n:064x}");
        let mut start = launch(&f, &g, expiry, "true");
        start["key"] = json!(key);
        start["cwd"] = path;
        let started = f.request(&message("run.start", start));
        assert_eq!(started["ok"], true, "{started}");
        let _ = finished(&f, &g, &json!(key));

        // Retain a synthetic overlay even on hosts without unprivileged mounts.
        let dir = f.root.join("state/runs").join(&key);
        let upper = dir.join("upper");
        fs::create_dir_all(upper.join("private"))?;
        fs::write(upper.join("private/secret"), "hidden\n")?;
        fs::write(upper.join("public"), "visible\n")?;
        fs::write(dir.join("baseline"), [0; 32])?;
        fs::write(
            dir.join("lower.id"),
            format!("{}:{}", lower.dev(), lower.ino()),
        )?;
        let inspect = |filter: &str| {
            let mut q = json!({"generation":g,"run_id":key});
            if !filter.is_empty() {
                q["path"] = json!(filter);
            }
            f.request(&message("run.diff", q))
        };
        assert!(
            inspect("")["data"]["diff"]
                .as_str()
                .is_some_and(|s| s.contains("hidden"))
        );
        fs::write(&policy, "[defaults]\ndeny_paths=['~/work/private']\n")?;
        for filter in ["", "private", "private/secret"] {
            let result = inspect(filter);
            assert_eq!(result["error"]["code"], "POLICY_DENIED", "{result}");
            assert!(result["data"].is_null());
        }
        fs::write(
            &policy,
            format!(
                "[defaults]\nallow_paths=['~/work']\ndeny_paths=['{}/private']\n",
                cwd.display()
            ),
        )?;
        assert_eq!(inspect("private/secret")["error"]["code"], "POLICY_DENIED");
        let public = inspect("public");
        assert_eq!(public["ok"], true, "{public}");
        assert!(
            public["data"]["diff"]
                .as_str()
                .is_some_and(|s| s.contains("visible"))
        );
        fs::remove_file(dir.join("home"))?;
        fs::write(&policy, "[defaults]\ndeny_paths=['~/work/private']\n")?;
        assert_eq!(inspect("")["error"]["code"], "POLICY_DENIED");
        fs::remove_file(&policy)?;
    }
    Ok(())
}
