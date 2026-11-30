use crate::mcp_client::Mcp;
use crate::support::{Live, poll, shell_quote, text, unique};
use serde_json::json;

#[test]
fn mcp_session_state_busy_io_timeout_and_close_use_the_existing_contract() -> Result<(), String> {
    let live = Live::new("mcp-session")?;
    let host = live.host().to_string();
    let name = unique("rlive-mcp");
    let mut m = Mcp::open(live.command(&["mcp"]))?;
    let created = m.call(
        "rhost_term",
        Some(&host),
        json!({"action":"create","name":name,"cwd":"/tmp"}),
    )?;
    assert_eq!(created["ok"], true, "{created}");
    let id = text(&created, "/data/session_id")?.to_string();
    let result: Result<(), String> = (|| {
        let executed=m.call("rhost_term",Some(&host),json!({"action":"exec","session":id,"command":"export RHOST_LIVE_VALUE=retained; printf '中文-finished'; false"}))?;
        assert_eq!(executed["data"]["execution"]["exit_code"], 1, "{executed}");
        assert!(text(&executed, "/data/output/content")?.contains("中文-finished"));
        assert_eq!(
            m.call("rhost_term", Some(&host), json!({"action":"list"}))?["ok"],
            true
        );
        assert_eq!(
            m.call(
                "rhost_term",
                Some(&host),
                json!({"action":"send","session":id,"data":"cat","enter":true})
            )?["ok"],
            true
        );
        poll(|| {
            let refused = m.call(
                "rhost_term",
                Some(&host),
                json!({"action":"exec","session":id,"command":"true"}),
            )?;
            Ok(refused["error"]["code"] == "SESSION_BUSY")
        })?;
        assert_eq!(
            m.call(
                "rhost_term",
                Some(&host),
                json!({"action":"send","session":id,"data":"mcp-input-observed","enter":true})
            )?["ok"],
            true
        );
        poll(|| {
            Ok(m.call(
                "rhost_term",
                Some(&host),
                json!({"action":"read","session":id,"since":0,"max_bytes":4096}),
            )?["data"]["content"]
                .as_str()
                .unwrap_or("")
                .contains("mcp-input-observed"))
        })?;
        let page = m.call(
            "rhost_term",
            Some(&host),
            json!({"action":"read","session":id,"since":0,"max_bytes":64}),
        )?;
        let next = page["data"]["next"].as_u64().ok_or("cursor")?;
        assert!(next > 0);
        let resumed = m.call(
            "rhost_term",
            Some(&host),
            json!({"action":"read","session":id,"since":next,"max_bytes":64}),
        )?;
        assert_eq!(resumed["data"]["from"], next);
        assert_eq!(
            m.call(
                "rhost_term",
                Some(&host),
                json!({"action":"recover","session":id})
            )?["data"]["session_preserved"],
            true
        );
        let timeout = m.call(
            "rhost_term",
            Some(&host),
            json!({"action":"exec","session":id,"command":"sleep 30","timeout_ms":1000}),
        )?;
        assert_eq!(
            timeout["error"]["code"], "REMOTE_COMMAND_TIMEOUT",
            "{timeout}"
        );
        let _ = m.call(
            "rhost_term",
            Some(&host),
            json!({"action":"recover","session":id}),
        )?;
        let value = m.call(
            "rhost_term",
            Some(&host),
            json!({"action":"exec","session":id,"command":"printf '%s' \"$RHOST_LIVE_VALUE\""}),
        )?;
        assert_eq!(value["data"]["output"]["content"], "retained");
        assert_eq!(
            m.call(
                "rhost_term",
                Some(&host),
                json!({"action":"close","session":id})
            )?["ok"],
            true
        );
        Ok(())
    })();
    let _ = live.json(&["session", "close", &host, &id, "--json"]);
    result?;
    m.close()
}

#[test]
fn mcp_cancel_and_eof_leave_a_running_pane_available_to_a_new_process() -> Result<(), String> {
    for cancelled in [false, true] {
        cancellation_case(cancelled)?;
    }
    Ok(())
}
fn cancellation_case(cancelled: bool) -> Result<(), String> {
    let live = Live::new("mcp-session-cancel")?;
    let host = live.host().to_string();
    let name = unique("rlive-mcp-cancel");
    let created = live.ok(&["session", "create", &host, "--name", &name, "--json"])?;
    let id = text(&created.value, "/data/session_id")?.to_string();
    let dir = live.remote_dir()?;
    let release = format!("{dir}/release");
    let result: Result<(), String> = (|| {
        let mut m = Mcp::open(live.command(&["mcp", "--profile", "full"]))?;
        let script = format!(
            "trap 'printf unintended-interrupt; exit' INT; printf observer-ready; while [ ! -e {} ]; do sleep 0.1; done; printf observer-progress",
            shell_quote(&release)
        );
        let command = format!("sh -c {}", shell_quote(&script));
        let request = m.start(
            "rhost_term",
            Some(&host),
            json!({"action":"exec","session":id,"command":command,"timeout_ms":60000}),
        )?;
        poll(|| {
            Ok(m.call(
                "rhost_term",
                Some(&host),
                json!({"action":"read","session":id,"max_bytes":4096}),
            )?["data"]["content"]
                .as_str()
                .unwrap_or("")
                .contains("observer-ready"))
        })?;
        if cancelled {
            m.cancel(request)?;
        }
        if cancelled {
            assert_eq!(
                m.call("rhost_admin", None, json!({"action":"version"}))?["ok"],
                true
            );
        }
        m.close()?;
        let mut reconnected = Mcp::open(live.command(&["mcp"]))?;
        let released = live.exec(&format!(": > {}", shell_quote(&release)))?;
        assert_eq!(released.value["data"]["execution"]["exit_code"], 0);
        poll(|| {
            Ok(reconnected.call(
                "rhost_term",
                Some(&host),
                json!({"action":"read","session":id,"max_bytes":4096}),
            )?["data"]["content"]
                .as_str()
                .unwrap_or("")
                .contains("observer-progress"))
        })?;
        let read = reconnected.call(
            "rhost_term",
            Some(&host),
            json!({"action":"read","session":id,"max_bytes":4096}),
        )?;
        let content = text(&read, "/data/content")?;
        assert_eq!(read["data"]["session_id"], id);
        assert!(content.contains("observer-ready"));
        assert!(content.contains("observer-progress"));
        assert!(
            !content.contains("unintended-interrupt"),
            "cancellation must not send C-c"
        );
        poll(|| {
            Ok(live
                .ok(&["session", "exec", &host, &id, "--command", "true", "--json"])
                .is_ok())
        })?;
        reconnected.close()
    })();
    let cleanup = live.ok(&["session", "close", &host, &id, "--json"]);
    let files = live.cleanup_remote(&dir);
    result?;
    cleanup?;
    files?;
    Ok(())
}

#[test]
fn bounded_exec_tail_exposes_an_exact_recoverable_segment() -> Result<(), String> {
    let live = Live::new("bounded-exec-context")?;
    let host = live.host().to_owned();
    let dir = live.remote_dir()?;
    let mut m = Mcp::open(live.command(&["mcp"]))?;
    let created = m.call(
        "rhost_term",
        Some(&host),
        json!({"action":"create","cwd":dir}),
    )?;
    let id = text(&created, "/data/session_id")?.to_owned();
    let result = (|| -> Result<(), String> {
        let answer=m.call("rhost_term",Some(&host),json!({"action":"exec","session":id,"command":"printf BEGIN; head -c 8000 /dev/zero | tr '\\0' x; printf MIDDLE_FAILURE; head -c 8000 /dev/zero | tr '\\0' x; printf END","max_bytes":4096}))?;
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["data"]["output"]["truncated"], true);
        assert!(text(&answer, "/data/output/content")?.contains("END"));
        let range = &answer["data"]["output_range"];
        let mut from = range["from"].as_u64().ok_or("range start")?;
        let until = range["until"].as_u64().ok_or("range end")?;
        assert!(until > from + 4096);
        assert_eq!(range["next_request"]["operation"], "session.read");
        let later = m.call(
            "rhost_term",
            Some(&host),
            json!({"action":"exec","session":id,"command":"printf LATER_OUTPUT"}),
        )?;
        assert_eq!(later["ok"], true, "{later}");
        let mut params = range["next_request"]["params"].clone();
        params["action"] = "read".into();
        params["host"] = host.clone().into();
        let mut content = String::new();
        while from < until {
            let page = m.call("rhost_term", None, params.clone())?;
            assert_eq!(page["ok"], true, "{page}");
            assert_eq!(page["data"]["from"], from);
            let next = page["data"]["next"].as_u64().ok_or("next")?;
            assert!(next > from && next <= until);
            content.push_str(text(&page, "/data/content")?);
            from = next;
            params["since"] = json!(next);
        }
        assert!(content.contains("BEGIN"));
        assert!(content.contains("MIDDLE_FAILURE"));
        assert!(content.contains("END"));
        assert!(!content.contains("LATER_OUTPUT"));
        Ok(())
    })();
    let close = live.ok(&["session", "close", &host, &id, "--json"]);
    let cleanup = live.cleanup_remote(&dir);
    m.close()?;
    result?;
    close?;
    cleanup?;
    Ok(())
}
