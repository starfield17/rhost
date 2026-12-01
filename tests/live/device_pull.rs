//! Native v7.1 Device Mode acceptance: pull from a tree and from a Run.

use serde_json::Value;

use super::{
    super::support::{Live, number, text, unique, write},
    {Tree, assert_tree_hash, read},
};

#[test]
fn pull_from_tree_dry_run_and_run_anchor() -> Result<(), String> {
    let live = Live::new("device-pull")?;
    let host = live.host().to_string();
    let project = live.path("pull-project");
    std::fs::create_dir_all(project.join("nested/deeper"))
        .map_err(|error| format!("create pull tree: {error}"))?;
    write(&project.join("report.txt"), b"from-tree\n")?;
    write(&project.join("nested/data.txt"), b"nested-data\n")?;
    write(&project.join("nested/deeper/value.txt"), b"deeper\n")?;
    let local = project.to_string_lossy().to_string();
    let name = unique("rdev");
    let pushed = live.ok(&["push", &local, &host, "--name", &name, "--json"])?;
    let tree = Tree::from_push(&pushed.value)?;
    assert_tree_hash(&tree.tree_hash)?;
    let run_id = format!("1-{}", "c".repeat(64));
    let result = (|| -> Result<(), String> {
        let missing_anchor = live.path("pull-missing-anchor");
        live.error(
            "CONFIG_INVALID",
            &[
                "pull",
                &host,
                "report.txt",
                &missing_anchor.to_string_lossy(),
                "--json",
            ],
        )?;
        live.error(
            "CONFIG_INVALID",
            &[
                "pull",
                &host,
                "report.txt",
                &missing_anchor.to_string_lossy(),
                "--at",
                &name,
                "--run",
                &run_id,
                "--json",
            ],
        )?;

        let dry = live.path("pull-dry");
        let planned = live.ok(&[
            "pull",
            &host,
            ".",
            &dry.to_string_lossy(),
            "--at",
            &name,
            "--dry-run",
            "--json",
        ])?;
        assert_eq!(planned.value["operation"], "device.pull");
        assert_eq!(planned.value["data"]["source_kind"], "tree");
        assert_eq!(planned.value["data"]["tree_hash"], tree.tree_hash.as_str());
        assert_eq!(planned.value["data"]["run_id"], Value::Null);
        assert_eq!(planned.value["data"]["kind"], "directory");
        assert_eq!(planned.value["data"]["dry_run"], true);
        assert!(
            !dry.exists(),
            "a pull dry-run must not create its destination"
        );

        let file_dst = live.path("pulled-report.txt");
        let pulled = live.ok(&[
            "pull",
            &host,
            "report.txt",
            &file_dst.to_string_lossy(),
            "--at",
            &name,
            "--json",
        ])?;
        assert_eq!(pulled.value["data"]["source_kind"], "tree");
        assert_eq!(pulled.value["data"]["run_id"], Value::Null);
        assert_eq!(
            pulled.value["data"]["remote_root"],
            tree.remote_path.as_str()
        );
        let expected = format!("{}/report.txt", tree.remote_path);
        assert_eq!(text(&pulled.value, "/data/remote_path")?, expected.as_str());
        assert_eq!(pulled.value["data"]["kind"], "file");
        assert_eq!(pulled.value["data"]["dry_run"], false);
        assert_eq!(number(&pulled.value, "/data/files")?, 1);
        assert_eq!(read(&file_dst)?, b"from-tree\n".to_vec());

        let dir_dst = live.path("pulled-tree");
        let directory = live.ok(&[
            "pull",
            &host,
            ".",
            &dir_dst.to_string_lossy(),
            "--at",
            &name,
            "--json",
        ])?;
        assert_eq!(directory.value["data"]["kind"], "directory");
        assert!(number(&directory.value, "/data/files")? >= 3);
        assert_eq!(read(&dir_dst.join("report.txt"))?, b"from-tree\n".to_vec());
        assert_eq!(
            read(&dir_dst.join("nested/deeper/value.txt"))?,
            b"deeper\n".to_vec()
        );

        let run = live.ok(&[
            "run",
            "--at",
            &name,
            "--hosts",
            &host,
            "--command",
            "printf 'run-report\\n' > generated.txt; \
             mkdir -p produced; printf 'inner\\n' > produced/inner.txt",
            "--json",
        ])?;
        let item = &run.value["data"]["hosts"][0];
        assert_eq!(item["ok"], true, "{item}");
        let run_id = text(item, "/run_id")?.to_string();
        let generation = text(item, "/generation")?.to_string();

        let run_dst = live.path("pulled-run.txt");
        let from_run = live.ok(&[
            "pull",
            &host,
            "generated.txt",
            &run_dst.to_string_lossy(),
            "--run",
            &run_id,
            "--generation",
            &generation,
            "--json",
        ])?;
        assert_eq!(from_run.value["data"]["source_kind"], "run");
        assert_eq!(from_run.value["data"]["run_id"], run_id.as_str());
        assert_eq!(
            from_run.value["data"]["remote_root"],
            tree.remote_path.as_str()
        );
        assert_eq!(read(&run_dst)?, b"run-report\n".to_vec());

        let run_dir_dst = live.path("pulled-run-dir");
        let run_dir = live.ok(&[
            "pull",
            &host,
            "produced",
            &run_dir_dst.to_string_lossy(),
            "--run",
            &run_id,
            "--generation",
            &generation,
            "--json",
        ])?;
        assert_eq!(run_dir.value["data"]["kind"], "directory");
        assert_eq!(read(&run_dir_dst.join("inner.txt"))?, b"inner\n".to_vec());
        Ok(())
    })();
    let cleanup = tree.cleanup(&live);
    result?;
    cleanup
}
