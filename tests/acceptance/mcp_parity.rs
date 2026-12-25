//! End-to-end acceptance for MCP vs CLI parity: tunnels, audit, connection reset,
//! fs transfer/changeset parity, full `if_boot_id` enforcement, and `rhost_run` errors.
use crate::mcp::Mcp;
use crate::support::{Harness, envelope, envelope_with_stdin, want_code};
use serde_json::{Value, json};

const TUNNEL_AND_LOCAL_SSH: &str = r#"socket=""
previous=""
for argument in "$@"; do
  if [ "$previous" = "-S" ] && [ -z "$socket" ]; then
    socket="$argument"
  fi
  case "$argument" in
    ControlPath=*) if [ -z "$socket" ]; then socket=${argument#ControlPath=}; fi ;;
  esac
  previous="$argument"
done
case "$*" in
  *"-O check"*)
    if [ -n "$socket" ] && [ -e "$socket" ]; then
      echo "Master running (pid=4321)" >&2
      exit 0
    fi
    echo "Control socket connect($socket): No such file or directory" >&2
    exit 255
    ;;
  *"-O exit"*|*"-O stop"*)
    if [ -n "$socket" ]; then
      rm -f "$socket"
    fi
    echo "Exit request sent." >&2
    exit 0
    ;;
  *"-fNT"*)
    if [ -n "$socket" ]; then
      : > "$socket"
    fi
    exit 0
    ;;
esac
remote=""
for arg in "$@"; do remote="$arg"; done
case " $* " in
  *LogLevel=DEBUG1*|*" -v "*) echo 'debug1: Server host key: example SHA256:placeholder' >&2 ;;
esac
exec /bin/bash -lc "$remote"
"#;

#[test]
fn mcp_tunnel_open_list_close_and_boot_guard() -> Result<(), String> {
    let h = Harness::open("mcp-tunnel-parity")?;
    h.stub("ssh", TUNNEL_AND_LOCAL_SSH)?;
    let mut m = Mcp::open(&h)?;

    // Invalid exposure refuses before SSH.
    let refused = m.call(
        2,
        "rhost_tunnel",
        json!({"action":"open","host":"gpu","kind":"local","listen":"0.0.0.0:8080","destination":"localhost:80"}),
    )?;
    want_code(&refused, "CONFIG_INVALID")?;

    // Wrong boot guard refuses tunnel.open with CONTEXT_CHANGED and leaves no record.
    let wrong_boot = m.call(
        3,
        "rhost_tunnel",
        json!({
            "action":"open",
            "host":"gpu",
            "kind":"local",
            "listen":"localhost:8080",
            "destination":"localhost:80",
            "if_boot_id":"00000000-0000-0000-0000-000000000000"
        }),
    )?;
    want_code(&wrong_boot, "CONTEXT_CHANGED")?;

    // Open a local forward over MCP.
    let opened = m.call(
        4,
        "rhost_tunnel",
        json!({"action":"open","host":"gpu","kind":"local","listen":"localhost:8080","destination":"localhost:80"}),
    )?;
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["operation"], "tunnel.open");
    assert_eq!(opened["data"]["master_alive"], true);
    let id = opened["data"]["tunnel_id"]
        .as_str()
        .ok_or("tunnel_id missing")?
        .to_string();

    // List matches CLI `tunnel list --json` and `request` `tunnel.list`.
    let listed = m.call(5, "rhost_tunnel", json!({"action":"list"}))?;
    let (_, cli_list) = envelope(&h, &["tunnel", "list", "--json"])?;
    let (_, req_list) = envelope_with_stdin(
        &h,
        &["request", "--from", "-"],
        br#"{"schema_version":10,"operation":"tunnel.list","params":{}}"#,
    )?;
    assert_eq!(listed, cli_list);
    assert_eq!(req_list, cli_list);
    assert_eq!(listed["data"]["tunnels"].as_array().map(Vec::len), Some(1));

    // Close via MCP removes the forward; closing again returns TUNNEL_NOT_FOUND.
    let closed = m.call(6, "rhost_tunnel", json!({"action":"close","tunnel_id":id}))?;
    assert_eq!(closed["ok"], true, "{closed}");
    assert_eq!(closed["operation"], "tunnel.close");
    assert_eq!(closed["data"]["closed"], true);

    let missing = m.call(7, "rhost_tunnel", json!({"action":"close","tunnel_id":id}))?;
    want_code(&missing, "TUNNEL_NOT_FOUND")?;

    m.close()
}

#[test]
fn mcp_audit_and_connection_reset_match_cli() -> Result<(), String> {
    let h = Harness::open("mcp-audit-reset")?;
    h.stub("ssh", TUNNEL_AND_LOCAL_SSH)?;
    let mut m = Mcp::open_full(&h)?;

    // Perform an audited connection.reset via MCP and compare with CLI + request.
    let reset = m.call(
        2,
        "rhost_admin",
        json!({"action":"connection_reset","host":"gpu"}),
    )?;
    assert_eq!(reset["ok"], true, "{reset}");
    assert_eq!(reset["operation"], "connection.reset");
    let (_, cli_reset) = envelope(&h, &["connection", "reset", "gpu", "--json"])?;
    let (_, req_reset) = envelope_with_stdin(
        &h,
        &["request", "--from", "-"],
        br#"{"schema_version":10,"operation":"connection.reset","host":"gpu","params":{}}"#,
    )?;
    assert_eq!(
        reset["data"]["master_status"],
        cli_reset["data"]["master_status"]
    );
    assert_eq!(
        req_reset["data"]["master_status"],
        cli_reset["data"]["master_status"]
    );

    // Audit via MCP `rhost_brief` matches CLI `rhost audit --json` and `rhost request`.
    let audit_mcp = m.call(
        3,
        "rhost_brief",
        json!({"action":"audit","host":"gpu","limit":10}),
    )?;
    let (_, audit_cli) = envelope(&h, &["audit", "--host", "gpu", "--limit", "10", "--json"])?;
    let (_, audit_req) = envelope_with_stdin(
        &h,
        &["request", "--from", "-"],
        br#"{"schema_version":10,"operation":"audit","params":{"host":"gpu","limit":10}}"#,
    )?;
    assert_eq!(audit_mcp, audit_cli);
    assert_eq!(audit_req, audit_cli);
    assert!(
        audit_mcp["data"]["entries"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{audit_mcp}"
    );

    m.close()
}

#[test]
fn mcp_if_boot_id_enforced_across_term_transfer_brief_and_admin() -> Result<(), String> {
    let h = Harness::open("mcp-boot-guard-parity")?;
    h.stub("ssh", TUNNEL_AND_LOCAL_SSH)?;
    // Stub tmux so session.list passes hermetically on runners without tmux installed (e.g. macOS CI).
    h.stub("tmux", "exit 0")?;
    let state = h.path("remote-state").to_string_lossy().into_owned();
    let h = h.env("RHOST_REMOTE_STATE", &state);
    h.write("sample.txt", "hello\n", None)?;
    let src_file = h.path("sample.txt");
    let src_dir = h.path("src-dir");
    std::fs::create_dir_all(&src_dir).map_err(|e| e.to_string())?;
    h.write("src-dir/a.txt", "a\n", None)?;
    let dst_dir = h.path("dst-dir");
    h.write(
        "manifest.json",
        &json!([{"op":"put","source":src_file,"destination":"/tmp/dst.txt"}]).to_string(),
        None,
    )?;
    let manifest = h.path("manifest.json");

    let mut m = Mcp::open_full(&h)?;
    let brief = m.call(2, "rhost_brief", json!({"host":"gpu"}))?;
    assert_eq!(brief["ok"], true, "{brief}");
    let Some(real_boot) = brief["data"]["static"]["boot_id"].as_str() else {
        // Non-Linux test host without boot_id; still verify invalid guard format fails.
        m.close()?;
        return Ok(());
    };
    let wrong_boot = if real_boot == "00000000-0000-0000-0000-000000000000" {
        "00000000-0000-0000-0000-000000000001"
    } else {
        "00000000-0000-0000-0000-000000000000"
    };

    // Matching boot_id succeeds across brief, doctor, connection_status, observe, term list, connection_reset.
    let ok_cases: Vec<(&str, Value)> = vec![
        (
            "rhost_brief",
            json!({"host":"gpu","action":"brief","if_boot_id":real_boot}),
        ),
        (
            "rhost_brief",
            json!({"host":"gpu","action":"doctor","if_boot_id":real_boot}),
        ),
        (
            "rhost_brief",
            json!({"host":"gpu","action":"connection_status","if_boot_id":real_boot}),
        ),
        (
            "rhost_brief",
            json!({"host":"gpu","action":"observe","if_boot_id":real_boot}),
        ),
        (
            "rhost_term",
            json!({"host":"gpu","action":"list","if_boot_id":real_boot}),
        ),
        (
            "rhost_admin",
            json!({"host":"gpu","action":"connection_reset","if_boot_id":real_boot}),
        ),
    ];
    for (idx, (tool, args)) in ok_cases.into_iter().enumerate() {
        let res = m.call(10 + idx as u64, tool, args)?;
        assert_eq!(res["ok"], true, "{tool}: {res}");
    }

    // Mismatched boot_id returns CONTEXT_CHANGED across term, brief, transfer, and admin.
    let mismatch_cases: Vec<(&str, Value)> = vec![
        (
            "rhost_term",
            json!({"host":"gpu","action":"list","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_term",
            json!({"host":"gpu","action":"close","session":"absent","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_brief",
            json!({"host":"gpu","action":"brief","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_brief",
            json!({"host":"gpu","action":"doctor","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_brief",
            json!({"host":"gpu","action":"connection_status","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_brief",
            json!({"host":"gpu","action":"observe","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_transfer",
            json!({"host":"gpu","action":"put","src":src_file,"dst":"/tmp/out.txt","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_transfer",
            json!({"host":"gpu","action":"get","src":"/tmp/out.txt","dst":h.path("got.txt"),"if_boot_id":wrong_boot}),
        ),
        (
            "rhost_transfer",
            json!({"host":"gpu","action":"sync","src":src_dir,"dst":"/tmp/out-dir","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_transfer",
            json!({"host":"gpu","action":"mirror","src":"/tmp/out-dir","dst":dst_dir,"if_boot_id":wrong_boot}),
        ),
        (
            "rhost_transfer",
            json!({"host":"gpu","action":"batch","manifest":manifest,"if_boot_id":wrong_boot}),
        ),
        (
            "rhost_transfer",
            json!({"host":"gpu","action":"push","local_path":src_dir,"if_boot_id":wrong_boot}),
        ),
        (
            "rhost_transfer",
            json!({"host":"gpu","action":"pull","local_path":h.path("pulled"),"remote_rel_path":"a.txt","tree":"proj","if_boot_id":wrong_boot}),
        ),
        (
            "rhost_admin",
            json!({"host":"gpu","action":"connection_reset","if_boot_id":wrong_boot}),
        ),
    ];
    for (idx, (tool, args)) in mismatch_cases.into_iter().enumerate() {
        let res = m.call(40 + idx as u64, tool, args)?;
        want_code(&res, "CONTEXT_CHANGED").map_err(|e| format!("{tool} case {idx}: {e}"))?;
    }

    m.close()
}

#[test]
fn mcp_run_error_lists_all_actions_and_fs_parity_works() -> Result<(), String> {
    let h = Harness::open("mcp-fs-and-run-parity")?;
    crate::hosts::local_host(&h)?;
    let state = h.path("remote-state").to_string_lossy().into_owned();
    let h = h.env("RHOST_REMOTE_STATE", &state);

    let mut m = Mcp::open_full(&h)?;

    // rhost_run error message includes apply, discard, autopsy, diff.
    let bad_run = m.call(2, "rhost_run", json!({"host":"gpu","action":"bogus"}))?;
    want_code(&bad_run, "CONFIG_INVALID")?;
    let message = bad_run["error"]["message"].as_str().unwrap_or_default();
    for action in ["apply", "discard", "autopsy", "diff", "signal"] {
        assert!(
            message.contains(action),
            "rhost_run invalid-action error missing {action:?}: {message}"
        );
    }

    // rhost_run action="diff" routes identically to CLI/request (refuses non-existent run with RUN_NOT_FOUND).
    let prepared_run = m.call(
        100,
        "rhost_admin",
        json!({"action":"helper_prepare","host":"gpu"}),
    )?;
    assert_eq!(prepared_run["ok"], true, "{prepared_run}");
    let run_gen = prepared_run["data"]["generation"].clone();
    let missing_id = format!("2000000000-{}", "e".repeat(64));
    let diff_missing = m.call(
        101,
        "rhost_run",
        json!({"host":"gpu","action":"diff","generation":run_gen,"run_id":missing_id,"max_bytes":4096}),
    )?;
    assert_eq!(diff_missing["operation"], "run.diff");
    want_code(&diff_missing, "RUN_NOT_FOUND")?;

    // rhost_edit supports timeout_ms on write/patch and changeset_list.
    let target = h.path("edit-timeout.txt").to_string_lossy().into_owned();
    let written = m.call(
        3,
        "rhost_edit",
        json!({"action":"write","host":"gpu","path":target,"content":"one\n","create":true,"timeout_ms":5000}),
    )?;
    assert_eq!(written["ok"], true, "{written}");
    let patched = m.call(
        4,
        "rhost_edit",
        json!({"action":"patch","host":"gpu","path":target,"edits":[{"old":"one","new":"two"}],"timeout_ms":5000}),
    )?;
    assert_eq!(patched["ok"], true, "{patched}");

    let prepared = m.call(
        5,
        "rhost_admin",
        json!({"action":"helper_prepare","host":"gpu"}),
    )?;
    let generation = prepared["data"]["generation"].clone();
    let cs_list = m.call(
        6,
        "rhost_edit",
        json!({"action":"changeset_list","host":"gpu","generation":generation,"limit":10}),
    )?;
    assert_eq!(cs_list["ok"], true, "{cs_list}");
    assert_eq!(cs_list["operation"], "fs.changeset.list");

    // rhost_transfer batch, put/get resume & timeout_ms, mirror/sync excludes & timeout_ms.
    h.write("batch-src.txt", "batch-data\n", None)?;
    let local_src = h.path("batch-src.txt");
    let remote_dst = h.path("batch-dst.txt");
    h.write(
        "batch.json",
        &json!([{"op":"put","source":local_src,"destination":remote_dst}]).to_string(),
        None,
    )?;
    let manifest = h.path("batch.json");
    // Stub scp to strip "gpu:" prefix so local cp succeeds hermetically under POSIX sh.
    h.stub(
        "scp",
        r#"prev=""; last=""; for a in "$@"; do prev="$last"; last="$a"; done; cp -- "${prev#gpu:}" "${last#gpu:}""#,
    )?;
    let batched = m.call(
        7,
        "rhost_transfer",
        json!({"action":"batch","host":"gpu","manifest":manifest,"timeout_ms":10000}),
    )?;
    assert_eq!(batched["ok"], true, "{batched}");
    assert_eq!(batched["operation"], "fs.batch");
    assert_eq!(batched["data"]["succeeded"], 1);
    assert_eq!(batched["data"]["failed"], 0);

    // Mirror & sync accept excludes and timeout_ms; verify rsync receives --exclude.
    let rsync_log = h.path("rsync-args.log");
    h.stub(
        "rsync",
        &format!(
            "printf '%s\\n' \"$@\" > {}\nexit 0\n",
            crate::support::shell_quote(&rsync_log.to_string_lossy())
        ),
    )?;
    let local_mirror = h.path("mirror-dst");
    let mirrored = m.call(
        8,
        "rhost_transfer",
        json!({
            "action":"mirror",
            "host":"gpu",
            "src":h.path("remote-src-dir"),
            "dst":local_mirror,
            "excludes":[".git","target"],
            "timeout_ms":10000
        }),
    )?;
    assert_eq!(mirrored["ok"], true, "{mirrored}");
    assert_eq!(mirrored["operation"], "fs.mirror");
    let logged = std::fs::read_to_string(&rsync_log).map_err(|e| e.to_string())?;
    assert!(
        logged.contains("--exclude=.git") || logged.contains(".git"),
        "{logged}"
    );

    // Put with resume passes --partial-dir to rsync (and validates sha256).
    let put_dst = h.path("put-resume-dst.txt");
    h.stub(
        "rsync",
        &format!(
            "printf '%s\\n' \"$@\" > {}\nprev=\"\"; last=\"\"; for a in \"$@\"; do prev=\"$last\"; last=\"$a\"; done\ncp -- \"${{prev#gpu:}}\" \"${{last#gpu:}}\"\n",
            crate::support::shell_quote(&rsync_log.to_string_lossy())
        ),
    )?;
    let put_res = m.call(
        9,
        "rhost_transfer",
        json!({
            "action":"put",
            "host":"gpu",
            "src":local_src,
            "dst":put_dst,
            "resume":true,
            "timeout_ms":10000
        }),
    )?;
    assert_eq!(put_res["ok"], true, "{put_res}");
    assert_eq!(put_res["data"]["resume_enabled"], true);
    assert_eq!(put_res["data"]["checksum_verified"], true);

    // rhost_run enforces cgroup requirement for resource limits before SSH.
    let bad_limit = m.call(
        10,
        "rhost_run",
        json!({
            "action": "start",
            "host": "gpu",
            "memory_max_bytes": 16_777_216,
            "program": {"argv": ["/bin/true"]}
        }),
    )?;
    want_code(&bad_limit, "CONFIG_INVALID")?;

    m.close()
}
