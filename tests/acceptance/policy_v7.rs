use crate::mcp::Mcp;
use crate::support::{Harness, envelope};
use serde_json::{Value, json};

fn denied(value: &Value) {
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "POLICY_DENIED");
    assert_eq!(value["error"]["retryable"], false);
    assert_eq!(value["error"]["recovery"]["stage"], "policy");
    assert_eq!(value["error"]["recovery"]["submission"], "not_submitted");
}

#[test]
fn policy_denies_before_cli_request_and_mcp_spawn_ssh() -> Result<(), String> {
    let harness = Harness::open("policy-shared")?;
    let policy = harness.path("policy.toml");
    let harness = harness.env("RHOST_POLICY", &policy.to_string_lossy());
    harness.write(
        "policy.toml",
        "[defaults]\nread_only = true\n[hosts.gpu]\nread_only = false\n",
        None,
    )?;

    let (_, cli) = envelope(&harness, &["exec", "gpu", "-c", "printf denied", "--json"])?;
    denied(&cli);
    let request = json!({"schema_version":10,"operation":"run.start","host":"gpu","params":{"program":{"argv":["printf","denied"]}}});
    harness.write("request.json", &request.to_string(), None)?;
    let (_, structured) = envelope(&harness, &["request", "--from", "request.json", "--json"])?;
    denied(&structured);

    let mut mcp = Mcp::open_with_args(&harness, &["mcp"])?;
    denied(&mcp.call(
        2,
        "rhost_term",
        json!({"action":"send","host":"gpu","session":"example","data":"denied"}),
    )?);
    mcp.close()?;
    harness.assert_no_remote_tool("all three policy entry points")
}

#[test]
fn lexical_paths_and_command_rules_are_merged_before_dispatch() -> Result<(), String> {
    let harness = Harness::open("policy-match")?;
    let base = harness.path("config");
    let config = base.join("rhost");
    std::fs::create_dir_all(&config).map_err(|e| e.to_string())?;
    let harness = harness
        .env("XDG_CONFIG_HOME", &base.to_string_lossy())
        .env("RHOST_POLICY", "");
    harness.write(
        "config/rhost/policy.toml",
        r#"
[defaults]
allow_paths = ["~/default"]
deny_paths = ["~/work/private"]
deny_commands = ["forbidden"]
[hosts."gpu*"]
allow_paths = ["~/work"]
deny_commands = ["printf *blocked"]
"#,
        None,
    )?;
    for (cwd, command) in [
        ("~/work/./tmp/../private/file", "true"),
        ("~/work-other", "true"),
        ("~/work", "printf forbidden"),
        ("~/work", "printf anything blocked"),
    ] {
        let (_, result) = envelope(
            &harness,
            &["exec", "gpu", "--cwd", cwd, "-c", command, "--json"],
        )?;
        denied(&result);
    }
    let valid = json!({"schema_version":10,"operation":"run.start","host":"gpu","params":{"cwd":"~/work","program":{"argv":["printf","anything","blocked"]}}});
    harness.write("request.json", &valid.to_string(), None)?;
    let (_, result) = envelope(&harness, &["request", "--from", "request.json", "--json"])?;
    denied(&result);
    harness.assert_no_remote_tool("path and command checks")?;

    let (_, result) = envelope(
        &harness,
        &["exec", "gpu", "--cwd", "~/work", "-c", "true", "--json"],
    )?;
    assert_ne!(result["error"]["code"], "POLICY_DENIED");
    assert_eq!(harness.tool_calls("ssh").len(), 1);
    Ok(())
}

#[test]
fn a_batch_with_a_later_put_and_invalid_configs_refuse_before_any_transfer() -> Result<(), String> {
    let harness = Harness::open("policy-batch")?;
    let path = harness.path("policy.toml");
    let harness = harness.env("RHOST_POLICY", &path.to_string_lossy());
    harness.write("batch.json", r#"[{"op":"get","source":"~/remote","destination":"download"},{"op":"put","source":"upload","destination":"~/remote"}]"#, None)?;
    let args = ["fs", "batch", "gpu", "--manifest", "batch.json", "--json"];
    let (_, missing) = envelope(&harness, &args)?;
    assert_eq!(missing["error"]["code"], "CONFIG_INVALID");
    harness.write("policy.toml", "[defaults]\nunknown = true\n", None)?;
    let (_, malformed) = envelope(&harness, &args)?;
    assert_eq!(malformed["error"]["code"], "CONFIG_INVALID");
    harness.write("policy.toml", "[defaults]\nread_only = true\n", None)?;
    let (_, blocked) = envelope(&harness, &args)?;
    denied(&blocked);
    harness.assert_no_remote_tool("whole batch policy preflight")
}

#[test]
fn invalid_brief_limits_and_the_retired_mcp_flag_refuse_locally() -> Result<(), String> {
    let harness = Harness::open("v7-local-refusal")?;
    let (_, brief) = envelope(
        &harness,
        &[
            "brief",
            "gpu",
            "--max-instructions-bytes",
            "32769",
            "--json",
        ],
    )?;
    assert_eq!(brief["operation"], "host.brief");
    assert_eq!(brief["error"]["code"], "CONFIG_INVALID");
    assert_eq!(brief["error"]["recovery"]["submission"], "not_submitted");
    let (_, mcp) = envelope(&harness, &["mcp", "--tools", "runs", "--json"])?;
    assert_eq!(mcp["error"]["code"], "USAGE_ERROR");
    assert!(
        mcp["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("--profile"))
    );
    harness.assert_no_remote_tool("retired flag and invalid brief limit")
}
