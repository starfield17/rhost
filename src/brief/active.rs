//! Live activity: bounded summaries from the existing Runs, files and session
//! business entry points. None of these queries mutates remote state.

use crate::remote::Error;
use crate::transport::Client;
use serde_json::{Value, json};
use std::time::Duration;

/// Matches the session capability's list budget; a brief never waits longer.
const SESSION_LIST_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn runs(
    client: &Client,
    host: &str,
    generation: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Value>, Error> {
    let params = json!({"generation": generation, "limit": super::ACTIVE_LIMIT}).to_string();
    match crate::runs::execute_params(client, host, "run.list", &params, cancelled, None, None) {
        Ok(data) => Ok(summaries(&data)),
        Err(error) if inactive(&error) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

pub(super) fn changesets(
    client: &Client,
    host: &str,
    generation: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Value>, Error> {
    let params = json!({"generation": generation, "limit": super::ACTIVE_LIMIT}).to_string();
    let outcome = crate::files::execute_params(
        client,
        host,
        "fs.changeset.list",
        &params,
        cancelled,
        None,
        None,
    );
    match outcome.error {
        None => Ok(summaries(&outcome.data)
            .into_iter()
            .filter(|item| {
                item["owner_active"] == true
                    || !matches!(
                        item["status"].as_str(),
                        Some("applied" | "rolled_back" | "refused")
                    )
            })
            .collect()),
        Some(error) if inactive(&error) => Ok(Vec::new()),
        Some(error) => Err(error),
    }
}

pub(super) fn sessions(
    client: &Client,
    host: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<Value>, bool), Error> {
    match crate::session::list_bounded(
        client,
        host,
        SESSION_LIST_TIMEOUT,
        super::ACTIVE_LIMIT,
        cancelled,
    ) {
        Ok(entries) => Ok((
            entries
                .iter()
                .take(super::ACTIVE_LIMIT)
                .map(|entry| {
                    json!({
                        "id": entry.id.clone(),
                        "name": entry.name.clone(),
                        "status": entry.status.as_str(),
                        "cwd": entry.initial_cwd.clone(),
                        "shell": entry.shell.clone(),
                        "created_at": entry.created_at.clone(),
                    })
                })
                .collect(),
            true,
        )),
        // The plan's graceful degradation: an absent tmux is an empty list, not
        // a failed brief. Every other session failure is reported honestly.
        Err(error) if error.code == "REMOTE_DEPENDENCY_MISSING" => Ok((Vec::new(), false)),
        Err(error) => Err(error),
    }
}

fn summaries(data: &Value) -> Vec<Value> {
    data["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .take(super::ACTIVE_LIMIT)
                .map(summary)
                .collect()
        })
        .unwrap_or_default()
}

fn summary(item: &Value) -> Value {
    let mut summary = json!({
        "id": item["id"].clone(),
        "status": item["status"].clone(),
        "owner_active": item["owner_active"].clone(),
        "expires_unix": item["expires_unix"].clone(),
        "logical_bytes": item["logical_bytes"].clone(),
    });
    if let Some(kind) = item.get("kind")
        && kind.is_string()
    {
        summary["kind"] = kind.clone();
    }
    if let Some(error) = item.get("error")
        && !error.is_null()
    {
        summary["error"] = error.clone();
    }
    summary
}

/// A namespace that is absent, changed underneath us, or not yet initialized is
/// an empty activity list. Transport and protocol failures still surface.
fn inactive(error: &Error) -> bool {
    matches!(
        error.code,
        "HELPER_UNREADY"
            | "HELPER_PREPARATION_FAILED"
            | "HELPER_INCOMPATIBLE"
            | "STATE_UNAVAILABLE"
            | "NAMESPACE_MISMATCH"
            | "CONTEXT_UNAVAILABLE"
    )
}
