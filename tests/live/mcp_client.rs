//! A bounded real stdio client; remote targets still come from Live's environment.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// v7 tools take flat arguments. Legacy discovery operation names stay
/// accepted so fixed callers do not need a second transport; everything else
/// must name an action tool directly.
fn adapt(name: &str, host: Option<&str>, arguments: Value) -> Result<(String, Value), String> {
    let (tool, action) = match name {
        "version" => ("rhost_admin", Some("version")),
        "hosts" => ("rhost_brief", Some("hosts")),
        "doctor" => ("rhost_brief", Some("doctor")),
        "connection.status" => ("rhost_brief", Some("connection_status")),
        tool if tool.starts_with("rhost_") => (tool, None),
        other => return Err(format!("{other} is not a v7 tool or discovery operation")),
    };
    let mut fields = match arguments {
        Value::Object(fields) => fields,
        _ => return Err("tool arguments must be an object".into()),
    };
    if let Some(host) = host {
        fields.insert("host".into(), host.into());
    }
    if let Some(action) = action {
        fields.insert("action".into(), action.into());
    }
    Ok((tool.to_string(), Value::Object(fields)))
}

pub(super) struct Mcp {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Result<Value, String>>,
    sequence: u64,
}
impl Mcp {
    pub fn open(mut command: Command) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let input = child.stdin.take().ok_or("MCP stdin")?;
        let stdout = child.stdout.take().ok_or("MCP stdout")?;
        let (sender, output) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if sender
                    .send(
                        line.map_err(|e| e.to_string())
                            .and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string())),
                    )
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut client = Self {
            child,
            input: Some(input),
            output,
            sequence: 1,
        };
        client.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"live-verification","version":"0"}}}))?;
        assert!(client.answer(1)?["result"]["capabilities"]["tools"].is_object());
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(client)
    }
    pub(super) fn send(&mut self, value: Value) -> Result<(), String> {
        let input = self.input.as_mut().ok_or("MCP input closed")?;
        writeln!(input, "{value}")
            .and_then(|()| input.flush())
            .map_err(|e| e.to_string())
    }
    pub(super) fn answer(&self, id: u64) -> Result<Value, String> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let value = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|e| e.to_string())??;
            if value["id"] == id {
                return Ok(value);
            }
        }
    }
    pub fn start(&mut self, name: &str, host: Option<&str>, fields: Value) -> Result<u64, String> {
        let (name, arguments) = adapt(name, host, fields)?;
        self.sequence += 1;
        let id = self.sequence;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}}))?;
        Ok(id)
    }
    pub fn call(&mut self, name: &str, host: Option<&str>, fields: Value) -> Result<Value, String> {
        let id = self.start(name, host, fields)?;
        let response = self.answer(id)?;
        let value = response["result"]["structuredContent"].clone();
        let schema: Value =
            serde_json::from_str(include_str!("../../schemas/result-v7.schema.json"))
                .map_err(|e| e.to_string())?;
        assert!(
            jsonschema::validator_for(&schema)
                .map_err(|e| e.to_string())?
                .is_valid(&value),
            "{response}"
        );
        Ok(value)
    }
    pub fn cancel(&mut self, id: u64) -> Result<(), String> {
        self.send(
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}),
        )
    }
    pub fn close(mut self) -> Result<(), String> {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
                assert!(status.success());
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("MCP did not exit after EOF".into());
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
