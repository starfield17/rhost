//! Exercise the public stdio delivery form, including concurrent cancellation.
use crate::support::{Harness, fail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
pub(super) struct Mcp {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Result<Value, String>>,
}
impl Mcp {
    pub(super) fn open(harness: &Harness) -> Result<Self, String> {
        Self::open_with_args(harness, &["mcp"])
    }
    /// `helper_prepare` and `version` live on `rhost_admin`, so callers that
    /// need them must start the full profile.
    pub(super) fn open_full(harness: &Harness) -> Result<Self, String> {
        Self::open_with_args(harness, &["mcp", "--profile", "full"])
    }
    pub(super) fn open_with_args(harness: &Harness, args: &[&str]) -> Result<Self, String> {
        let mut child = harness
            .command(args)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| fail("start MCP", e))?;
        let input = child.stdin.take().ok_or("MCP input missing")?;
        let stdout = child.stdout.take().ok_or("MCP output missing")?;
        let (sender, output) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let value = line
                    .map_err(|e| e.to_string())
                    .and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()));
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        let mut m = Self {
            child,
            input: Some(input),
            output,
        };
        m.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"acceptance","version":"0"}}}))?;
        let initialized = m.answer(1)?;
        assert!(
            initialized["result"]["capabilities"]["tools"].is_object(),
            "{initialized}"
        );
        m.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(m)
    }
    pub(super) fn send(&mut self, value: Value) -> Result<(), String> {
        let input = self.input.as_mut().ok_or("MCP input closed")?;
        writeln!(input, "{value}")
            .and_then(|_| input.flush())
            .map_err(|e| fail("write MCP", e))
    }
    pub(super) fn answer(&self, id: u64) -> Result<Value, String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let value = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|e| fail("MCP response", e))??;
            if value["id"] == id {
                return Ok(value);
            }
        }
    }
    pub(super) fn start(&mut self, id: u64, name: &str, args: Value) -> Result<(), String> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}}))
    }
    pub(super) fn call(&mut self, id: u64, name: &str, args: Value) -> Result<Value, String> {
        self.start(id, name, args)?;
        let response = self.answer(id)?;
        let envelope = response["result"]["structuredContent"].clone();
        let schema: Value =
            serde_json::from_str(include_str!("../../schemas/result-v10.schema.json"))
                .map_err(|e| e.to_string())?;
        let validator = jsonschema::validator_for(&schema).map_err(|e| e.to_string())?;
        assert!(validator.is_valid(&envelope), "{response}");
        Ok(envelope)
    }
    pub(super) fn close(&mut self) -> Result<(), String> {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
                assert!(status.success(), "{status}");
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("MCP did not exit after stdin EOF".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn mcp_lists_typed_tools_and_returns_the_same_file_envelope() -> Result<(), String> {
    let harness = Harness::open("mcp-files")?;
    crate::hosts::local_host(&harness)?;
    let mut m = Mcp::open(&harness)?;
    m.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
    let listed = m.answer(2)?;
    let tools = listed["result"]["tools"]
        .as_array()
        .ok_or("tools missing")?;
    // The default core profile is the nine task tools, with no legacy
    // fragmented names and no output schemas in the listing.
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "rhost_exec",
            "rhost_run",
            "rhost_read",
            "rhost_edit",
            "rhost_find",
            "rhost_term",
            "rhost_brief",
            "rhost_transfer",
            "rhost_tunnel",
        ]
    );
    assert!(tools.iter().all(|tool| tool.get("outputSchema").is_none()));
    assert!(
        serde_json::to_vec(tools).map_err(|e| e.to_string())?.len() <= 20 * 1024,
        "default tools/list exceeds 20 KB"
    );
    let path = harness
        .path("file 'quotes'; $dollar")
        .to_string_lossy()
        .into_owned();
    let written = m.call(
        3,
        "rhost_edit",
        json!({"action":"write","host":"gpu","path":path,"content":"mcp\n","create":true}),
    )?;
    assert_eq!(written["data"]["mutation"], "applied");
    let read = m.call(4, "rhost_read", json!({"host":"gpu","path":path}))?;
    assert_eq!(read["data"]["content"], "mcp\n");
    let refused = m.call(
        5,
        "rhost_read",
        json!({"host":"gpu","path":path,"max_bytes":0}),
    )?;
    assert_eq!(refused["error"]["code"], "CONFIG_INVALID");
    m.close()?;
    // The compact output schemas are opt-in; validate each as a real schema.
    let mut opted_in = Mcp::open_with_args(&harness, &["mcp", "--with-output-schema"])?;
    opted_in.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
    let listed = opted_in.answer(2)?;
    let tools = listed["result"]["tools"]
        .as_array()
        .ok_or("tools missing")?;
    for tool in tools {
        let schema = tool.get("outputSchema").ok_or("outputSchema missing")?;
        jsonschema::validator_for(schema).map_err(|e| e.to_string())?;
    }
    opted_in.close()
}

#[test]
fn mcp_cancellation_is_scoped_and_does_not_cancel_the_run() -> Result<(), String> {
    let harness = Harness::open("mcp-cancel")?;
    crate::hosts::local_host(&harness)?;
    let state = harness.path("remote-state").to_string_lossy().into_owned();
    let harness = harness.env("RHOST_REMOTE_STATE", &state);
    let mut m = Mcp::open_full(&harness)?;
    let prepared = m.call(
        2,
        "rhost_admin",
        json!({"action":"helper_prepare","host":"gpu"}),
    )?;
    let generation = prepared["data"]["generation"].clone();
    let expiry = prepared["data"]["remote_time_unix"]
        .as_u64()
        .ok_or("remote clock missing")?
        + 3600;
    let key = format!("{expiry}-{}", "c".repeat(64));
    let started=m.call(3,"rhost_run",json!({"action":"start","host":"gpu","generation":generation,"key":key,"expires_unix":expiry,"cwd":"/","program":{"argv":["/bin/sleep","30"]},"environment":{"inherit":false,"values":{}},"wait_ms":0}))?;
    assert!(matches!(
        started["data"]["run"]["status"].as_str(),
        Some("accepted" | "starting" | "running")
    ));
    let mut params = json!({"action":"watch","generation":generation,"run_id":key,"wait_ms":30000});
    params["host"] = "gpu".into();
    m.start(4, "rhost_run", params)?;
    let listed = m.call(
        5,
        "rhost_run",
        json!({"action":"list","host":"gpu","generation":generation}),
    )?;
    assert_eq!(listed["ok"], true, "{listed}");
    m.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":4,"reason":"stop observation"}}))?;
    let polled = m.call(
        6,
        "rhost_run",
        json!({"action":"watch","host":"gpu","generation":generation,"run_id":key,"wait_ms":0}),
    )?;
    assert!(
        matches!(
            polled["data"]["run"]["status"].as_str(),
            Some("accepted" | "starting" | "running")
        ),
        "{polled}"
    );
    let signaled = m.call(
        7,
        "rhost_run",
        json!({"action":"signal","host":"gpu","generation":generation,"run_id":key,"signal":"TERM"}),
    )?;
    assert_eq!(signaled["data"]["delivered"], true, "{signaled}");
    m.close()
}

pub(super) fn occupied(m: &mut Mcp, harness: &Harness) -> Result<(Value, String), String> {
    let prepared = m.call(
        2,
        "rhost_admin",
        json!({"action":"helper_prepare","host":"gpu"}),
    )?;
    let generation = prepared["data"]["generation"].clone();
    let expiry = prepared["data"]["remote_time_unix"]
        .as_u64()
        .ok_or("clock missing")?
        + 3600;
    let key = format!("{expiry}-{}", "d".repeat(64));
    let wire = harness.path("submitted-frames");
    let launches = harness.path("mux-launches");
    let observed = crate::hosts::LOCAL_HOST.replace(
        "exec /bin/bash",
        &format!(
            r#"case "$remote" in *RHOST_MUX_*)
  printf '%s\n' opened >> {}
  tee -a {} | /bin/bash -lc "$remote"
  exit $?
;; esac
exec /bin/bash"#,
            crate::support::shell_quote(&launches.to_string_lossy()),
            crate::support::shell_quote(&wire.to_string_lossy()),
        ),
    );
    harness.stub("ssh", &observed)?;
    let started=m.call(3,"rhost_run",json!({"action":"start","host":"gpu","generation":generation,"key":key,"expires_unix":expiry,"cwd":"/","program":{"argv":["/bin/sleep","30"]},"environment":{"inherit":false,"values":{}}}))?;
    assert_eq!(started["ok"], true, "{started}");
    // Wait until the detached monitor finishes transitioning accepted/starting -> running
    // so downstream callers observing status after EOF never race startup.
    let mut status = started["data"]["run"]["status"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    let mut poll_id = 4u64;
    while status != "running" {
        if Instant::now() >= ready_deadline {
            return Err(format!(
                "started run did not reach running state (last: {status})"
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
        let observed = m.call(
            poll_id,
            "rhost_run",
            json!({"action":"watch","host":"gpu","generation":generation,"run_id":key,"wait_ms":0}),
        )?;
        poll_id += 1;
        status = observed["data"]["run"]["status"]
            .as_str()
            .unwrap_or_default()
            .to_string();
    }
    let submitted = || {
        let bytes = std::fs::read(&wire).unwrap_or_default();
        let mut remaining = bytes.as_slice();
        let mut polls = std::collections::BTreeSet::new();
        while let Some(header) = remaining.get(..20) {
            if &header[..4] != b"RH02" {
                break;
            }
            let Ok(size) = header[16..20].try_into().map(u32::from_be_bytes) else {
                break;
            };
            let Some(next) = remaining.get(20 + size as usize..) else {
                break;
            };
            if header[12..16] == 11u32.to_be_bytes() {
                polls.insert(&header[4..12]);
            }
            remaining = next;
        }
        polls.len()
    };
    let baseline = submitted();
    let start_id = poll_id.max(100);
    for id in start_id..start_id + 16 {
        m.start(
            id,
            "rhost_run",
            json!({"action":"watch","host":"gpu","generation":generation,"run_id":key,"wait_ms":30000}),
        )?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while submitted().saturating_sub(baseline) < 16 {
        if Instant::now() >= deadline {
            return Err("16 observations did not reach SSH".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read(&launches).map_err(|e| e.to_string())?,
        b"opened\n"
    );
    Ok((generation, key))
}

#[test]
fn mcp_eof_stops_active_observers_and_never_submits_queued_work() -> Result<(), String> {
    let harness = Harness::open("mcp-eof-active")?;
    crate::hosts::local_host(&harness)?;
    let state = harness.path("remote-state").to_string_lossy().into_owned();
    let harness = harness.env("RHOST_REMOTE_STATE", &state);
    let mut m = Mcp::open_full(&harness)?;
    let (generation, key) = occupied(&mut m, &harness)?;
    let target = harness.path("must-not-be-written");
    m.start(
        30,
        "rhost_edit",
        json!({"action":"write","host":"gpu","path":target,"content":"queued","create":true}),
    )?;
    m.close()?;
    assert!(!target.exists(), "EOF must cancel queued submission");
    let (_, polled) = crate::support::envelope(
        &harness,
        &[
            "run",
            "poll",
            "gpu",
            &key,
            "--generation",
            generation.as_str().ok_or("generation missing")?,
            "--json",
        ],
    )?;
    assert_eq!(polled["data"]["run"]["status"], "running", "{polled}");
    let (_, signaled) = crate::support::envelope(
        &harness,
        &[
            "run",
            "signal",
            "gpu",
            &key,
            "--generation",
            generation.as_str().ok_or("generation missing")?,
            "--sig",
            "TERM",
            "--json",
        ],
    )?;
    assert_eq!(signaled["data"]["delivered"], true, "{signaled}");
    Ok(())
}

#[test]
fn a_cancelled_queued_call_remains_unsubmitted_when_capacity_returns() -> Result<(), String> {
    let harness = Harness::open("mcp-queued-cancel")?;
    crate::hosts::local_host(&harness)?;
    let state = harness.path("remote-state").to_string_lossy().into_owned();
    let harness = harness.env("RHOST_REMOTE_STATE", &state);
    let mut m = Mcp::open_full(&harness)?;
    let (generation, key) = occupied(&mut m, &harness)?;
    let target = harness.path("must-not-be-written");
    m.start(
        30,
        "rhost_edit",
        json!({"action":"write","host":"gpu","path":target,"content":"queued","create":true}),
    )?;
    m.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":30}}))?;
    // The SDK deliberately suppresses responses after a cancellation notice.
    m.send(json!({"jsonrpc":"2.0","id":40,"method":"tools/list"}))?;
    assert!(m.answer(40)?["result"]["tools"].is_array());
    assert!(!target.exists());
    for id in 100..116 {
        m.send(
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}),
        )?;
    }
    let result = m.call(
        31,
        "rhost_run",
        json!({"action":"signal","host":"gpu","generation":generation,"run_id":key,"signal":"TERM"}),
    )?;
    assert_eq!(result["data"]["delivered"], true, "{result}");
    m.close()?;
    assert!(
        !target.exists(),
        "cancelled queued mutation must stay unsubmitted"
    );
    Ok(())
}

fn assert_full_text(result: &Value) -> Result<(), String> {
    let text = result["content"][0]["text"]
        .as_str()
        .ok_or("missing text")?;
    let parsed: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    assert_eq!(parsed, result["structuredContent"]);
    assert_eq!(parsed["schema_version"], 10);
    Ok(())
}

#[test]
fn compact_exec_keeps_evidence_and_debug_is_per_call() -> Result<(), String> {
    let h = Harness::open("mcp-text")?;
    crate::hosts::local_host(&h)?;
    let mut m = Mcp::open(&h)?;
    let mut args = json!({"host":"gpu","command":"printf 'one\\n\"two\"\\n'"});
    for (id, debug) in [(2, None), (3, Some(true)), (4, Some(false)), (5, None)] {
        if let Some(debug) = debug {
            args["debug"] = json!(debug);
        } else if let Some(object) = args.as_object_mut() {
            object.remove("debug");
        }
        m.start(id, "rhost_exec", args.clone())?;
        let result = &m.answer(id)?["result"];
        let envelope = &result["structuredContent"];
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(envelope["schema_version"], 10);
        assert_eq!(envelope["error"], Value::Null);
        let data = &envelope["data"];
        assert_eq!(data["output"]["stdout"]["content"], "one\n\"two\"\n");
        assert_eq!(data["output"]["stdout"]["bytes"], 10);
        assert_eq!(data["output"]["stderr"]["truncated"], false);
        assert_eq!(data["cleanup"]["status"], "not_attempted");
        assert!(data["duration_ms"].is_number());
        if debug == Some(true) {
            assert_full_text(result)?;
        } else {
            assert_eq!(result["content"][0]["text"], "one\n\"two\"\n");
        }
    }
    m.start(
        6,
        "rhost_exec",
        json!({"host":"gpu","command":"printf warn >&2; exit 17"}),
    )?;
    let result = &m.answer(6)?["result"];
    assert_eq!(result["isError"], false);
    assert_eq!(result["content"][0]["text"], "[exit 17]\n[stderr]\nwarn");
    assert_eq!(
        result["structuredContent"]["data"]["execution"]["exit_code"],
        17
    );

    let before = h.tool_calls("ssh").len();
    args["debug"] = json!("false");
    m.start(7, "rhost_exec", args.clone())?;
    let refused = &m.answer(7)?["result"];
    assert_eq!(refused["isError"], true);
    assert_full_text(refused)?;
    assert_eq!(
        refused["structuredContent"]["error"]["code"],
        "CONFIG_INVALID"
    );
    assert_eq!(
        refused["structuredContent"]["error"]["recovery"]["submission"],
        "not_submitted"
    );
    assert_eq!(h.tool_calls("ssh").len(), before);
    m.close()?;

    let mut schema = Mcp::open_with_args(&h, &["mcp", "--with-output-schema"])?;
    args["debug"] = json!(false);
    schema.start(2, "rhost_exec", args)?;
    let result = &schema.answer(2)?["result"];
    assert_eq!(result["isError"], false);
    assert_full_text(result)?;
    schema.close()
}

#[test]
fn compact_edit_and_read_preserve_hashes_continuations_and_failures() -> Result<(), String> {
    let h = Harness::open("mcp-edit-text")?;
    crate::hosts::local_host(&h)?;
    let mut m = Mcp::open(&h)?;
    let path = h.path("sample");
    let write =
        json!({"host":"gpu","action":"write","path":path,"content":"one\ntwo\n","create":true});
    m.start(2, "rhost_edit", write.clone())?;
    let result = &m.answer(2)?["result"];
    let data = &result["structuredContent"]["data"];
    assert_eq!(data["mutation"], "applied", "{result}");
    assert_eq!(data["bytes"], 8);
    assert_eq!(
        result["content"][0]["text"],
        format!("applied {}", data["path"])
    );
    m.start(3, "rhost_read", json!({"host":"gpu","path":path}))?;
    let read = &m.answer(3)?["result"];
    assert_eq!(read["content"][0]["text"], "one\ntwo\n");
    assert_eq!(read["structuredContent"]["data"]["sha256"], data["sha256"]);
    m.start(
        4,
        "rhost_read",
        json!({"host":"gpu","path":path,"max_bytes":4}),
    )?;
    let page = &m.answer(4)?["result"];
    let next = &page["structuredContent"]["data"]["coverage"]["next_request"];
    assert_eq!(next["params"]["offset_bytes"], 4);
    assert_eq!(
        page["content"][0]["text"],
        format!("one\n[next_request {next}]")
    );
    m.start(5, "rhost_edit", write)?;
    let failed = &m.answer(5)?["result"];
    assert_eq!(failed["isError"], true);
    assert_full_text(failed)?;
    assert!(failed["structuredContent"]["error"]["recovery"].is_object());
    m.close()
}

#[test]
fn compact_and_debug_images_send_the_payload_once() -> Result<(), String> {
    let h = Harness::open("mcp-image-text")?;
    crate::hosts::local_host(&h)?;
    let path = h.path("image");
    std::fs::write(&path, b"\x89PNG\r\n\x1a\n").map_err(|e| e.to_string())?;
    let mut m = Mcp::open(&h)?;
    for (id, debug) in [(2, false), (3, true)] {
        m.start(
            id,
            "rhost_read",
            json!({"host":"gpu","path":path,"format":"image","debug":debug}),
        )?;
        let result = &m.answer(id)?["result"];
        let meta = &result["structuredContent"];
        assert_eq!(meta["data"]["media_type"], "image/png", "{result}");
        assert_eq!(result["content"][0]["type"], "image");
        assert_eq!(result["content"][0]["data"], "iVBORw0KGgo=");
        assert_eq!(result.to_string().matches("iVBORw0KGgo=").count(), 1);
        let text = result["content"][1]["text"]
            .as_str()
            .ok_or("image metadata")?;
        let parsed: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        assert_eq!(&parsed, if debug { meta } else { &meta["data"] });
    }
    m.close()
}
