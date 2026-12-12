use super::{Fixture, finished, message, namespace};
use serde_json::json;
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn lazy_workspace_is_scoped_or_refused_before_execution() -> io::Result<()> {
    let f = Fixture::new();
    let (generation, _) = namespace(&f);
    let source = f.root.join("source");
    fs::create_dir(&source)?;
    fs::write(source.join("a"), "first")?;
    fs::write(source.join("b"), "second")?;
    fs::File::create(source.join("big"))?.set_len(20 * 1024 * 1024)?;
    symlink(&f.root, source.join("escape"))?;
    let script = "set -e; test ! -e escape; cat a b a; printf added > output; printf ! >> a; rm b; cat output a";
    let params = json!({"generation":generation,"lazy":source,"wait_ms":5000,"program":{"argv":["/bin/sh","-c",script]}});
    let result = f.request(&message("run.start", params));
    assert_eq!(fs::read(source.join("a"))?, b"first");
    assert_eq!(fs::read(source.join("b"))?, b"second");
    assert!(!source.join("output").exists());
    if result["ok"] == false {
        assert_eq!(result["error"]["code"], "UNSUPPORTED", "{result}");
        return Ok(());
    }
    let data = &result["data"];
    assert_eq!(data["run"]["completion"]["exit_code"], 0, "{result}");
    assert_eq!(data["stdout"]["content"], "firstsecondfirstaddedfirst!");
    let receipt = &data["receipt"];
    assert_eq!(
        receipt["workspace"],
        json!({"total_files":3,"total_bytes":20971531,"fetched_files":2,"fetched_bytes":11})
    );
    assert_eq!(receipt["incomplete"], false);
    let changes = receipt["changes"]
        .as_array()
        .ok_or_else(|| io::Error::other("changes"))?;
    for (path, operation, delta) in [
        ("a", "modify", 1),
        ("b", "delete", -6),
        ("output", "add", 5),
    ] {
        assert!(changes.contains(&json!({"path":path,"operation":operation,"byte_delta":delta})));
    }
    assert_eq!(
        finished(&f, &generation, &data["run"]["run_id"])["receipt"],
        *receipt
    );
    Ok(())
}

#[test]
fn refused_mount_never_runs_program() -> io::Result<()> {
    let f = Fixture::new();
    let (generation, _) = namespace(&f);
    let mount = f.root.join("bin/fusermount3");
    fs::write(&mount, "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o700))?;
    let marker = f.root.join("unexpected");
    let result=f.request(&message("run.start",json!({"generation":generation,"lazy":f.root.join("bin"),"wait_ms":5000,"program":{"argv":["touch",marker]}})));
    assert!(!marker.exists());
    assert_eq!(result["error"]["code"], "UNSUPPORTED", "{result}");
    Ok(())
}

#[test]
fn lease_expiry_preserves_the_monitor_and_partial_evidence() -> io::Result<()> {
    let f = Fixture::new();
    let (generation, _) = namespace(&f);
    let source = f.root.join("project");
    fs::create_dir(&source)?;
    let result = f.request(&message(
        "run.start",
        json!({
            "generation":generation,"lazy":source,"wait_ms":300,"deadline_ms":10000,
            "program":{"argv":["/bin/sh","-c","sleep 1; printf finished"]}
        }),
    ));
    if result["ok"] == false {
        assert_eq!(result["error"]["code"], "UNSUPPORTED", "{result}");
        return Ok(());
    }
    let data = finished(&f, &generation, &result["data"]["run"]["run_id"]);
    assert_eq!(data["run"]["completion"]["exit_code"], 0);
    assert_eq!(data["stdout"]["content"], "finished");
    assert_eq!(data["receipt"]["incomplete"], true);
    assert_eq!(data["receipt"]["workspace"]["fetched_bytes"], 0);
    Ok(())
}
