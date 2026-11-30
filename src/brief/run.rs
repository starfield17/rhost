use super::command::Brief;
use crate::cli::{Failure, Sink, field};
use crate::transport::Client;
use serde_json::{Value, json};

pub(crate) fn run(
    sink: &mut Sink,
    client: &Client,
    brief: &Brief,
    json: bool,
    cancelled: &dyn Fn() -> bool,
) -> u8 {
    let host = &brief.host;
    let mut params = json!({"refresh":brief.refresh});
    if let Some(limit) = brief.max_instructions_bytes {
        params["max_instructions_bytes"] = limit.into();
    }
    match super::execute(client, host, &params.to_string(), cancelled) {
        Ok(data) => {
            if json {
                sink.envelope(&super::envelope(host, data));
            } else {
                render(sink, host, &data);
            }
            0
        }
        Err(error) => Failure::from_error("host.brief", host, error).deliver(sink, json),
    }
}

fn render(sink: &mut Sink, host: &str, data: &Value) {
    let facts = &data["static"];
    let text = |key| facts[key].as_str().unwrap_or("unknown");
    sink.line(&format!(
        "{host}  {} {} ({})",
        text("os"),
        text("kernel"),
        text("arch")
    ));
    field(sink, "Boot ID", text("boot_id"));
    field(
        sink,
        "Resources",
        &format!(
            "{} CPUs, {} bytes RAM",
            facts["cpus"], facts["mem_total_bytes"]
        ),
    );
    field(
        sink,
        "Helper",
        if facts["helper_ready"] == true {
            "ready"
        } else {
            "uninitialized"
        },
    );
    let count = |key| data["active"][key].as_array().map_or(0, Vec::len);
    field(
        sink,
        "Active state",
        &format!(
            "{} Runs, {} sessions, {} changesets",
            count("runs"),
            count("sessions"),
            count("changesets")
        ),
    );
    if data["instructions"]["present"] == true {
        field(
            sink,
            "Instructions",
            data["instructions"]["path"].as_str().unwrap_or(""),
        );
        sink.line(data["instructions"]["content"].as_str().unwrap_or(""));
        if data["instructions"]["truncated"] == true {
            sink.line("[Instructions truncated]");
        }
    }
}
