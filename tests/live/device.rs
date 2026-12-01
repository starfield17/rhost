//! Native v7.1 Device Mode acceptance: push and matrix.
//!
//! These cases only reach the host named by `RHOST_TEST_HOST` through the
//! caller's `RHOST_BIN`. They use the operation contracts in
//! `docs/architecture/v7.1-plan.md`, never a local daemon or a remote Git.

use std::os::unix::fs::symlink;
use std::path::Path;

use serde_json::{Value, json};

use super::support::{Live, number, shell_quote, text, unique, write};

#[derive(Clone)]
pub(super) struct Tree {
    pub(super) remote_path: String,
    pub(super) tree_hash: String,
    name: Option<String>,
}

impl Tree {
    pub(super) fn from_push(value: &Value) -> Result<Self, String> {
        Ok(Self {
            remote_path: text(value, "/data/remote_path")?.to_string(),
            tree_hash: text(value, "/data/tree_hash")?.to_string(),
            name: value["data"]["name"].as_str().map(str::to_string),
        })
    }

    pub(super) fn cleanup(&self, live: &Live) -> Result<(), String> {
        let meta = match &self.name {
            Some(name) => {
                let suffix = format!("/named/{name}");
                let base = self
                    .remote_path
                    .strip_suffix(&suffix)
                    .unwrap_or(&self.remote_path);
                format!("{base}/.meta/named-{name}.json")
            }
            None => {
                let suffix = format!("/by-hash/{}", self.tree_hash);
                let base = self
                    .remote_path
                    .strip_suffix(&suffix)
                    .unwrap_or(&self.remote_path);
                format!("{base}/.meta/by-hash-{}.json", self.tree_hash)
            }
        };
        let command = format!(
            "rm -rf -- {} {}",
            shell_quote(&self.remote_path),
            shell_quote(&meta)
        );
        remote_status(live, &command)
    }
}

pub(super) fn cleanup_trees(live: &Live, trees: &[Tree]) -> Result<(), String> {
    let mut first = None;
    for tree in trees {
        if let Err(error) = tree.cleanup(live) {
            first.get_or_insert(error);
        }
    }
    match first {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

pub(super) fn prepare_project(root: &Path, orphan: bool) -> Result<(), String> {
    for dir in ["nested", "build"] {
        std::fs::create_dir_all(root.join(dir))
            .map_err(|error| format!("create {dir} fixture: {error}"))?;
    }
    write(&root.join(".gitignore"), b"ignored.log\nbuild/\n")?;
    write(&root.join("keep.txt"), b"kept\n")?;
    write(&root.join("nested/deep.txt"), b"deep\n")?;
    write(&root.join("ignored.log"), b"ignored\n")?;
    write(&root.join("build/generated.txt"), b"generated\n")?;
    write(&root.join("scratch.tmp"), b"scratch\n")?;
    if orphan {
        write(&root.join("orphan.txt"), b"orphan\n")?;
    }
    symlink("keep.txt", root.join("link"))
        .map_err(|error| format!("create symlink fixture: {error}"))
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))
}

fn remote_status(live: &Live, program: &str) -> Result<(), String> {
    let answer = live.exec(program)?;
    let code = number(&answer.value, "/data/execution/exit_code")?;
    if code != 0 {
        return Err(format!(
            "remote {program:?} exited {code}: {}",
            answer.value
        ));
    }
    Ok(())
}

fn remote_stdout(live: &Live, program: &str) -> Result<String, String> {
    let answer = live.exec(program)?;
    let code = number(&answer.value, "/data/execution/exit_code")?;
    if code != 0 {
        return Err(format!(
            "remote {program:?} exited {code}: {}",
            answer.value
        ));
    }
    Ok(text(&answer.value, "/data/output/stdout/content")?.to_string())
}

pub(super) fn assert_tree_hash(value: &str) -> Result<(), String> {
    let lower_hex = value
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if value.len() == 64 && lower_hex {
        Ok(())
    } else {
        Err(format!("not a lowercase 64-hex tree hash: {value:?}"))
    }
}

#[test]
fn push_honors_gitignore_reuses_content_and_deletes_named_files() -> Result<(), String> {
    let live = Live::new("device-push")?;
    let host = live.host().to_string();
    let project = live.path("project");
    prepare_project(&project, true)?;
    let local = project.to_string_lossy().to_string();
    let mut trees = Vec::new();
    let result = (|| -> Result<(), String> {
        let first = live.ok(&["push", &local, &host, "--json"])?;
        assert_eq!(first.value["operation"], "device.push");
        assert_eq!(first.value["host"], host.as_str());
        assert_eq!(first.value["data"]["name"], Value::Null);
        assert_eq!(first.value["data"]["reused"], false);
        assert_eq!(first.value["data"]["dry_run"], false);
        assert_eq!(first.value["data"]["delete"], false);
        assert_eq!(first.value["data"]["skipped_symlinks"], 1);
        assert!(matches!(
            text(&first.value, "/data/transport")?,
            "rsync" | "tar"
        ));
        let first_tree = Tree::from_push(&first.value)?;
        assert_tree_hash(&first_tree.tree_hash)?;
        assert!(first_tree.remote_path.contains("/by-hash/"));
        assert!(number(&first.value, "/data/files")? >= 3);
        trees.push(first_tree.clone());

        let quoted = shell_quote(&first_tree.remote_path);
        assert_eq!(
            remote_stdout(&live, &format!("cat {quoted}/keep.txt"))?,
            "kept\n"
        );
        remote_stdout(&live, &format!("cat {quoted}/nested/deep.txt"))?;
        remote_status(&live, &format!("test ! -e {quoted}/ignored.log"))?;
        remote_status(&live, &format!("test ! -e {quoted}/build/generated.txt"))?;
        remote_status(&live, &format!("test ! -e {quoted}/link"))?;
        remote_status(&live, &format!("test ! -e {quoted}/.meta"))?;

        let again = live.ok(&["push", &local, &host, "--json"])?;
        assert_eq!(again.value["data"]["reused"], true);
        assert_eq!(
            again.value["data"]["tree_hash"],
            first_tree.tree_hash.as_str()
        );

        let excluded = live.ok(&["push", &local, &host, "--exclude", "*.tmp", "--json"])?;
        let excluded_tree = Tree::from_push(&excluded.value)?;
        assert_ne!(excluded_tree.tree_hash, first_tree.tree_hash);
        remote_status(
            &live,
            &format!(
                "test ! -e {}/scratch.tmp",
                shell_quote(&excluded_tree.remote_path)
            ),
        )?;
        trees.push(excluded_tree);

        let raw = live.ok(&["push", &local, &host, "--no-gitignore", "--json"])?;
        let raw_tree = Tree::from_push(&raw.value)?;
        assert_eq!(
            remote_stdout(
                &live,
                &format!("cat {}/ignored.log", shell_quote(&raw_tree.remote_path))
            )?,
            "ignored\n"
        );
        trees.push(raw_tree);

        let name = unique("rdev");
        let named = live.ok(&["push", &local, &host, "--name", &name, "--json"])?;
        assert_eq!(named.value["data"]["name"], name.as_str());
        assert_eq!(named.value["data"]["reused"], false);
        assert!(matches!(
            text(&named.value, "/data/transport")?,
            "rsync" | "tar"
        ));
        let named_tree = Tree::from_push(&named.value)?;
        assert!(named_tree.remote_path.ends_with(&format!("/named/{name}")));
        remote_stdout(
            &live,
            &format!("cat {}/orphan.txt", shell_quote(&named_tree.remote_path)),
        )?;
        trees.push(named_tree.clone());

        std::fs::remove_file(project.join("orphan.txt"))
            .map_err(|error| format!("remove local orphan: {error}"))?;
        let deleted = live.ok(&["push", &local, &host, "--name", &name, "--delete", "--json"])?;
        assert_eq!(deleted.value["data"]["delete"], true);
        let deleted_tree = Tree::from_push(&deleted.value)?;
        assert_ne!(deleted_tree.tree_hash, named_tree.tree_hash);
        assert_eq!(deleted_tree.remote_path, named_tree.remote_path);
        remote_status(
            &live,
            &format!(
                "test ! -e {}/orphan.txt",
                shell_quote(&deleted_tree.remote_path)
            ),
        )?;
        if let Some(last) = trees.last_mut() {
            *last = deleted_tree;
        }
        Ok(())
    })();
    let cleanup = cleanup_trees(&live, &trees);
    result?;
    cleanup
}

#[test]
fn matrix_pins_a_tree_and_reports_per_host_results() -> Result<(), String> {
    let live = Live::new("device-matrix")?;
    let host = live.host().to_string();
    let project = live.path("matrix-project");
    std::fs::create_dir_all(project.join("nested"))
        .map_err(|error| format!("create matrix tree: {error}"))?;
    write(&project.join("nested/deep.txt"), b"deep\n")?;
    write(&project.join("root.txt"), b"root\n")?;
    let local = project.to_string_lossy().to_string();
    let name = unique("rdev");
    let pushed = live.ok(&["push", &local, &host, "--name", &name, "--json"])?;
    let tree = Tree::from_push(&pushed.value)?;
    let hashed = live.ok(&["push", &local, &host, "--json"])?;
    let pinned = Tree::from_push(&hashed.value)?;
    assert_eq!(pinned.tree_hash, tree.tree_hash);
    let result = (|| -> Result<(), String> {
        let matrix = live.ok(&[
            "run",
            "--at",
            &name,
            "--hosts",
            &host,
            "--subdir",
            "nested",
            "--command",
            "cat deep.txt; printf '|'; pwd",
            "--json",
        ])?;
        assert_eq!(matrix.value["operation"], "run.matrix");
        assert!(
            matrix.value.get("host").is_none(),
            "run.matrix is hostless: {}",
            matrix.value
        );
        assert_eq!(number(&matrix.value, "/data/failed")?, 0);
        let items = matrix.value["data"]["hosts"]
            .as_array()
            .ok_or("matrix hosts must be an array")?;
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item["host"], host.as_str());
        assert_eq!(item["ok"], true);
        assert_eq!(item["tree_hash"], tree.tree_hash.as_str());
        assert_eq!(item["remote_path"], tree.remote_path.as_str());
        assert_eq!(item["status"], "exited");
        assert_eq!(number(item, "/exit_code")?, 0);
        assert_eq!(item["signal"], Value::Null);
        assert_eq!(item["stdout_truncated"], false);
        assert!(!item["run_id"].as_str().unwrap_or("").is_empty());
        assert!(!item["generation"].as_str().unwrap_or("").is_empty());
        let stdout = text(item, "/stdout")?;
        assert!(stdout.contains("deep"), "{stdout:?}");
        assert!(
            stdout.contains(&format!("{}/nested", tree.remote_path)),
            "{stdout:?}"
        );

        let detached = live.ok(&[
            "run",
            "matrix",
            "--at",
            &pinned.tree_hash,
            "--hosts",
            &host,
            "--command",
            "printf explicit-matrix",
            "--detach",
            "--json",
        ])?;
        assert_eq!(detached.value["operation"], "run.matrix");
        assert_eq!(number(&detached.value, "/data/failed")?, 0);
        let detached_item = &detached.value["data"]["hosts"][0];
        let run_id = text(detached_item, "/run_id")?.to_string();
        let generation = text(detached_item, "/generation")?.to_string();
        let waited = live.ok(&[
            "run",
            "wait",
            &host,
            &run_id,
            "--generation",
            &generation,
            "--timeout",
            "30s",
            "--json",
        ])?;
        assert_eq!(number(&waited.value, "/data/run/completion/exit_code")?, 0);

        let started = live.ok(&[
            "run",
            "start",
            &host,
            "--at",
            &name,
            "--command",
            "pwd",
            "--json",
        ])?;
        assert_eq!(started.value["operation"], "run.start");
        let single_id = text(&started.value, "/data/run/run_id")?.to_string();
        let single_gen = text(&started.value, "/data/run/generation")?.to_string();
        let streamed = live.run(&[
            "run",
            "wait",
            &host,
            &single_id,
            "--generation",
            &single_gen,
            "--stream",
            "--timeout",
            "30s",
        ])?;
        assert_eq!(streamed.status.code(), Some(0), "{streamed:?}");
        assert_eq!(
            String::from_utf8_lossy(&streamed.stdout).trim(),
            tree.remote_path.trim_end_matches('/')
        );

        let missing = unique("rdev-missing");
        let refused = live.error(
            "TREE_NOT_FOUND",
            &[
                "run",
                "--at",
                &missing,
                "--hosts",
                &host,
                "--command",
                "true",
                "--json",
            ],
        )?;
        assert_eq!(refused.value["error"]["retryable"], false);
        assert_eq!(refused.value["error"]["recovery"]["stage"], "validation");
        assert_eq!(
            refused.value["error"]["recovery"]["submission"],
            "not_submitted"
        );

        let hash_root = pinned
            .remote_path
            .strip_suffix(&format!("/by-hash/{}", pinned.tree_hash))
            .ok_or("content-addressed tree layout")?;
        let sidecar = format!("{hash_root}/.meta/by-hash-{}.json", pinned.tree_hash);
        let different_hash = if pinned.tree_hash == "0".repeat(64) {
            "1".repeat(64)
        } else {
            "0".repeat(64)
        };
        let shifted = json!({"tree_hash":different_hash,"name":null,"remote_path":pinned.remote_path,"files":2,"bytes":10,"updated_unix":0});
        remote_status(
            &live,
            &format!(
                "printf %s {} > {}",
                shell_quote(&shifted.to_string()),
                shell_quote(&sidecar)
            ),
        )?;
        let refused = live.error(
            "TREE_MISMATCH",
            &[
                "run",
                "--at",
                &pinned.tree_hash,
                "--hosts",
                &host,
                "--command",
                "exit 7",
                "--json",
            ],
        )?;
        assert_eq!(
            refused.value["error"]["recovery"]["submission"],
            "not_submitted"
        );
        let duplicate = format!("{host},{host}");
        live.error(
            "CONFIG_INVALID",
            &[
                "run",
                "--at",
                &name,
                "--hosts",
                &duplicate,
                "--command",
                "true",
                "--json",
            ],
        )?;
        Ok(())
    })();
    let cleanup = cleanup_trees(&live, &[tree, pinned]);
    result?;
    cleanup
}
#[path = "device_mcp.rs"]
mod mcp;
#[path = "device_pull.rs"]
mod pull;
