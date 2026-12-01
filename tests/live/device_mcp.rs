//! Native v7.1 Device Mode acceptance: MCP transfer and matrix actions.

use serde_json::json;

use super::{
    super::mcp_client::Mcp,
    super::support::{Live, number, text, unique, write},
    {Tree, assert_tree_hash, read},
};

#[test]
fn mcp_transfer_push_pull_and_run_matrix_actions() -> Result<(), String> {
    let live = Live::new("device-mcp")?;
    let host = live.host().to_string();
    let project = live.path("mcp-project");
    std::fs::create_dir_all(project.join("nested"))
        .map_err(|error| format!("create MCP tree: {error}"))?;
    write(&project.join("report.txt"), b"mcp-tree\n")?;
    write(&project.join("nested/data.txt"), b"mcp-nested\n")?;
    let local = project.to_string_lossy().to_string();
    let name = unique("rdev");
    let mut mcp = Mcp::open(live.command(&["mcp"]))?;
    let mut tree = None;
    let result = (|| -> Result<(), String> {
        let pushed = mcp.call(
            "rhost_transfer",
            Some(&host),
            json!({"action":"push","local_path":local.as_str(),"name":name.as_str()}),
        )?;
        assert_eq!(pushed["ok"], true, "{pushed}");
        assert_eq!(pushed["operation"], "device.push");
        assert_eq!(pushed["host"], host.as_str());
        assert_eq!(pushed["data"]["name"], name.as_str());
        assert_eq!(pushed["data"]["reused"], false);
        let pushed_tree = Tree::from_push(&pushed)?;
        assert_tree_hash(&pushed_tree.tree_hash)?;

        let dst = live.path("mcp-pulled.txt");
        let pulled = mcp.call(
            "rhost_transfer",
            Some(&host),
            json!({
                "action":"pull","remote_rel_path":"report.txt",
                "local_path":dst.to_string_lossy(),"tree":name.as_str()
            }),
        )?;
        assert_eq!(pulled["operation"], "device.pull");
        assert_eq!(pulled["data"]["source_kind"], "tree");
        assert_eq!(pulled["data"]["tree_hash"], pushed_tree.tree_hash.as_str());
        assert_eq!(read(&dst)?, b"mcp-tree\n".to_vec());

        let matrix = mcp.call(
            "rhost_run",
            None,
            json!({
                "action":"matrix","hosts":[host.as_str()],"tree":name.as_str(),
                "program":{"argv":["/bin/sh","-c",
                    "printf mcp-matrix; printf 'generated\\n' > mcp-generated.txt"]}
            }),
        )?;
        assert_eq!(matrix["operation"], "run.matrix");
        assert!(matrix.get("host").is_none(), "{matrix}");
        assert_eq!(number(&matrix, "/data/failed")?, 0);
        let item = &matrix["data"]["hosts"][0];
        assert_eq!(item["host"], host.as_str());
        assert_eq!(item["ok"], true, "{item}");
        assert_eq!(number(item, "/exit_code")?, 0);
        assert_eq!(item["stdout"], "mcp-matrix");
        let run_id = text(item, "/run_id")?.to_string();
        let generation = text(item, "/generation")?.to_string();

        let run_dst = live.path("mcp-run.txt");
        let from_run = mcp.call(
            "rhost_transfer",
            Some(&host),
            json!({
                "action":"pull","remote_rel_path":"mcp-generated.txt",
                "local_path":run_dst.to_string_lossy(),
                "run_id":run_id.as_str(),"generation":generation.as_str()
            }),
        )?;
        assert_eq!(from_run["operation"], "device.pull");
        assert_eq!(from_run["data"]["source_kind"], "run");
        assert_eq!(from_run["data"]["run_id"], run_id.as_str());
        assert_eq!(read(&run_dst)?, b"generated\n".to_vec());

        tree = Some(pushed_tree);
        Ok(())
    })();
    let close = mcp.close();
    let cleanup = match &tree {
        Some(tree) => tree.cleanup(&live),
        None => Ok(()),
    };
    result?;
    close?;
    cleanup
}
