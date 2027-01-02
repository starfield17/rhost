//! Successful tool text is a view. Keep the complete evidence in structuredContent.
use serde_json::Value;

pub(super) fn text(result: &Value) -> String {
    let data = &result["data"];
    match result["operation"].as_str() {
        Some("exec") => exec(data),
        Some("fs.read") => {
            let Some(content) = data["content"].as_str() else {
                return data.to_string(); // Native image metadata
            };
            let mut text = content.to_owned();
            let coverage = &data["coverage"];
            if coverage["more"] == true {
                notice(
                    &mut text,
                    &format!("[next_request {}]", coverage["next_request"]),
                );
            } else if data["truncated"] == true {
                notice(&mut text, "[truncated]");
            }
            text
        }
        Some("fs.write" | "fs.patch") if data["mutation"] == "applied" => {
            format!("applied {}", data["path"])
        }
        Some("fs.put" | "fs.get" | "fs.sync" | "fs.mirror") => {
            // Borrow the plan, which can contain many paths. Keep dry-run,
            // deletion and verification evidence even when false.
            let Some(fields) = data.as_object() else {
                return data.to_string();
            };
            let receipt: std::collections::BTreeMap<_, _> = fields
                .iter()
                .filter(|(name, _)| name.as_str() != "duration_ms")
                .collect();
            serde_json::to_string(&receipt).unwrap_or_else(|_| data.to_string())
        }
        // Preserve per-item errors, cursor ranges and Run stream evidence.
        _ => data.to_string(),
    }
}

fn notice(text: &mut String, message: &str) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(message);
}

fn exec(data: &Value) -> String {
    let output = &data["output"];
    let stdout = &output["stdout"];
    let stderr = &output["stderr"];
    let (Some(code), Some(out), Some(err)) = (
        data["execution"]["exit_code"].as_u64(),
        stdout["content"].as_str(),
        stderr["content"].as_str(),
    ) else {
        return data.to_string();
    };
    let mut text = String::new();
    if code != 0 || (out.is_empty() && err.is_empty()) {
        text.push_str(&format!("[exit {code}]\n"));
    }
    if data["cleanup"]["status"] != "not_attempted" {
        text.push_str(&format!("[cleanup {}]\n", data["cleanup"]["status"]));
    }
    text.push_str(out);
    if stdout["truncated"] == true {
        notice(
            &mut text,
            &format!("[stdout truncated, {} bytes]", stdout["bytes"]),
        );
    }
    if !err.is_empty() || stderr["truncated"] == true {
        notice(&mut text, "[stderr]\n");
        text.push_str(err);
        if stderr["truncated"] == true {
            notice(
                &mut text,
                &format!("[stderr truncated, {} bytes]", stderr["bytes"]),
            );
        }
    }
    text
}

#[test]
fn truncated_streams_keep_source_counts_even_when_capture_is_empty() {
    let data = serde_json::json!({
        "execution":{"exit_code":0}, "cleanup":{"status":"not_attempted"},
        "output":{
            "stdout":{"content":"part","bytes":42,"truncated":true},
            "stderr":{"content":"","bytes":17,"truncated":true}
        }
    });
    assert_eq!(
        exec(&data),
        "part\n[stdout truncated, 42 bytes]\n[stderr]\n[stderr truncated, 17 bytes]"
    );
}

#[test]
fn sync_text_keeps_the_plan_without_timing() -> Result<(), serde_json::Error> {
    let result = serde_json::json!({"operation":"fs.sync","data":{
        "duration_ms":12, "delete":false, "dry_run":true, "changes":[{"path":"sample"}]
    }});
    let plan: Value = serde_json::from_str(&text(&result))?;
    assert!(plan.get("duration_ms").is_none());
    assert_eq!(plan["delete"], false);
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["changes"], result["data"]["changes"]);
    Ok(())
}
