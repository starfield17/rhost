//! Stdin/file loading and one-document CLI delivery.
use super::{execute_call, failure, input};
use crate::remote::Error;
use crate::transport::Client;
use std::io::{Read, Write};
pub fn run(
    sink: &mut crate::cli::Sink,
    client: &Client,
    invocation: crate::runs::Invocation,
    interrupt: &crate::signals::Interrupt,
) -> u8 {
    if invocation.help && !invocation.json {
        sink.text(&invocation.help_text);
        return 0;
    }
    let input = match invocation.input {
        Ok(crate::runs::command::Input::Document(raw)) => Ok(raw),
        Ok(crate::runs::command::Input::File(path)) => {
            let reader: Result<Box<dyn Read>, std::io::Error> = if path == "-" {
                Ok(Box::new(std::io::stdin()))
            } else {
                std::fs::File::open(path).map(|f| Box::new(f) as Box<dyn Read>)
            };
            reader.map_err(|e| e.to_string()).and_then(|r| {
                let mut bytes = Vec::new();
                r.take(16 * 1024 * 1024 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| e.to_string())?;
                if bytes.len() > 16 * 1024 * 1024 {
                    return Err("request exceeds 16 MiB".into());
                }
                String::from_utf8(bytes).map_err(|e| e.to_string())
            })
        }
        Err(e) => Err(e),
    };
    let value = match input {
        Ok(raw) => match input::raw(&raw) {
            Ok(call) => {
                let mut deliver = |which, bytes: &[u8]| {
                    if which == 1 && !invocation.json {
                        sink.bytes(bytes);
                        Ok(())
                    } else {
                        let mut stderr = std::io::stderr().lock();
                        stderr
                            .write_all(bytes)
                            .and_then(|()| stderr.flush())
                            .map_err(|e| Error::new("OUTPUT_WRITE_FAILED", e.to_string()))
                    }
                };
                let stream: Option<&mut crate::runs::Stream<'_>> = if invocation.stream {
                    Some(&mut deliver)
                } else {
                    None
                };
                execute_call(client, call, &|| interrupt.requested(), None, stream)
            }
            Err(error) => failure("request", None, error),
        },
        Err(e) => failure("request", None, Error::new("USAGE_ERROR", e)),
    };
    let status = if value["operation"] == "run.wait"
        || (matches!(
            value["operation"].as_str(),
            Some("connection.wait" | "connection.observe" | "session.read")
        ) && value["ok"] == false)
    {
        wait_status(&value, interrupt)
    } else if value["ok"] == true
        && (value["operation"] != "run.matrix" || value["data"]["failed"] == 0)
    {
        0
    } else {
        255
    };
    if invocation.stream && !invocation.json {
        if value["ok"] != true {
            crate::cli::warn(&format!(
                "rhost: {}: {}",
                value["error"]["code"], value["error"]["message"]
            ));
        }
        return status;
    }
    let rendered = if invocation.json {
        serde_json::to_string(&value)
    } else {
        serde_json::to_string_pretty(&value)
    };
    match rendered {
        Ok(text) => sink.line(&text),
        Err(e) => {
            crate::cli::warn(&format!("rhost: OUTPUT_WRITE_FAILED: {e}"));
            return 255;
        }
    }
    status
}

fn wait_status(value: &serde_json::Value, interrupt: &crate::signals::Interrupt) -> u8 {
    if value["ok"] == true {
        if value["data"]["match"]["matched"] == true {
            return 0;
        }
        let completion = &value["data"]["run"]["completion"];
        if let Some(code) = completion["exit_code"].as_u64() {
            return code as u8;
        }
        if let Some(signal @ 1..=64) = completion["signal"].as_u64() {
            return 128 + signal as u8;
        }
        return 255;
    }
    match value["error"]["code"].as_str() {
        Some("REMOTE_COMMAND_TIMEOUT") => 124,
        Some("REMOTE_COMMAND_CANCELLED") => {
            if interrupt.signal() == Some(crate::domain::CancelSignal::Term) {
                143
            } else {
                130
            }
        }
        _ => 255,
    }
}
