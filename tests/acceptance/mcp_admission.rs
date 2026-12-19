//! A saturated observer lane must leave independent control admission available.
use super::mcp::{Mcp, occupied};
use crate::support::Harness;
use serde_json::json;

#[test]
fn control_can_signal_a_run_while_all_observation_slots_are_occupied() -> Result<(), String> {
    let harness = Harness::open("mcp-control-admission")?;
    crate::hosts::local_host(&harness)?;
    let state = harness.path("remote-state").to_string_lossy().into_owned();
    let harness = harness.env("RHOST_REMOTE_STATE", &state);
    let mut m = Mcp::open_full(&harness)?;
    let (generation, key) = occupied(&mut m, &harness)?;
    let response = m.call(
        40,
        "rhost_run",
        json!({"action":"signal","host":"gpu","generation":generation,"run_id":key,"signal":"TERM"}),
    )?;
    assert_eq!(response["data"]["delivered"], true, "{response}");
    m.close()
}

#[test]
fn invalid_input_has_structured_not_submitted_recovery() -> Result<(), String> {
    let h = Harness::open("recovery-validation")?;
    let (_, answer) = crate::support::envelope_with_stdin(&h, &["request", "--from", "-"], b"[]")?;
    assert_eq!(
        answer["error"]["recovery"],
        json!({"stage":"validation","submission":"not_submitted","action":"correct_request"})
    );
    h.assert_no_remote_tool("invalid request")
}

#[test]
fn tool_groups_filter_listing_and_invocation_and_annotate_effects() -> Result<(), String> {
    let h = Harness::open("mcp-tool-groups")?;
    // core lists only the nine task tools and refuses admin by name.
    let mut core = Mcp::open(&h)?;
    core.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
    let listed = core.answer(2)?;
    let tools = listed["result"]["tools"].as_array().ok_or("tools")?;
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names.len(), 9);
    assert!(names.contains(&"rhost_run"));
    assert!(names.contains(&"rhost_read"));
    assert!(names.contains(&"rhost_tunnel"));
    assert!(!names.contains(&"rhost_admin"));
    assert!(!names.contains(&"rhost_fs_write"));
    let read = tools
        .iter()
        .find(|t| t["name"] == "rhost_read")
        .ok_or("read")?;
    assert_eq!(read["annotations"]["readOnlyHint"], true);
    let run = tools
        .iter()
        .find(|t| t["name"] == "rhost_run")
        .ok_or("run")?;
    assert_eq!(run["annotations"]["destructiveHint"], true);
    assert_eq!(run["annotations"]["idempotentHint"], false);
    core.start(3, "rhost_admin", json!({"action":"version"}))?;
    assert!(core.answer(3)?["error"].is_object());
    core.close()?;
    // admin exposes only the maintenance tool.
    let mut admin = Mcp::open_with_args(&h, &["mcp", "--profile", "admin"])?;
    admin.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
    let listed = admin.answer(2)?;
    let tools = listed["result"]["tools"].as_array().ok_or("tools")?;
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names, vec!["rhost_admin"]);
    assert_eq!(tools[0]["annotations"]["destructiveHint"], true);
    admin.start(3, "rhost_run", json!({"action":"list","host":"gpu"}))?;
    assert!(admin.answer(3)?["error"].is_object());
    admin.close()?;
    // full exposes the nine task tools plus admin.
    let mut full = Mcp::open_full(&h)?;
    full.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
    let listed = full.answer(2)?;
    let tools = listed["result"]["tools"].as_array().ok_or("tools")?;
    assert_eq!(tools.len(), 10);
    assert!(tools.iter().any(|tool| tool["name"] == "rhost_admin"));
    full.close()?;
    h.assert_no_remote_tool("filtered tool")
}
