//! `host.brief`: one read-only card of a host's static facts, live activity and
//! remote instructions.
//!
//! The probe submits one POSIX shell program through the normal execution path
//! and never installs a helper: a warm helper namespace is observed through
//! `metadata`, and an absent helper degrades to `helper_ready: false` instead of
//! being prepared (AGENTS.md §4 keeps durable work remote; a brief only reads).

mod active;
pub(crate) mod command;
mod probe;
pub(crate) mod run;

use crate::remote::{Error, Observation};
use crate::transport::Client;
use serde::Deserialize;
use serde_json::{Value, json};

/// Default and maximum bytes of remote instructions carried back.
pub(crate) const DEFAULT_MAX_INSTRUCTIONS_BYTES: usize = 8192;
pub(crate) const MAX_INSTRUCTIONS_BYTES: usize = 32768;

/// How many Runs, sessions and changesets one card summarizes.
pub(super) const ACTIVE_LIMIT: usize = 32;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    #[serde(default)]
    refresh: bool,
    #[serde(default = "default_max_instructions")]
    max_instructions_bytes: u32,
}

fn default_max_instructions() -> u32 {
    DEFAULT_MAX_INSTRUCTIONS_BYTES as u32
}

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::new("CONFIG_INVALID", reason.to_string())
        .with_recovery(crate::domain::Recovery::invalid())
}

/// What the live helper namespace answered. `ready` is false when the helper is
/// absent, incompatible, or has no namespace yet; none of those are failures of
/// the brief itself.
struct Live {
    ready: bool,
    generation: Option<String>,
    boot_id: Option<String>,
}

impl Live {
    fn unavailable() -> Self {
        Self {
            ready: false,
            generation: None,
            boot_id: None,
        }
    }
}

fn live(
    client: &Client,
    host: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&crate::domain::BootId>,
) -> Result<Live, Error> {
    let data =
        match crate::runs::execute_params(client, host, "metadata", "{}", cancelled, guard, None) {
            Ok(data) => data,
            Err(error) if guard.is_none() && helper_unavailable(error.code) => {
                return Ok(Live::unavailable());
            }
            Err(error)
                if guard.is_some()
                    && !matches!(error.code, "CONTEXT_CHANGED" | "CONTEXT_UNAVAILABLE")
                    && helper_unavailable(error.code) =>
            {
                return Ok(Live::unavailable());
            }
            Err(error) => return Err(error),
        };
    Ok(Live {
        ready: true,
        generation: data["generation"].as_str().map(str::to_owned),
        boot_id: data["context"]["boot_id"].as_str().map(str::to_owned),
    })
}

/// A boot identity is reported only when it is the lowercase UUID the schema
/// accepts; anything else is honestly absent.
fn valid_boot(value: Option<&str>) -> Option<String> {
    let value = value?;
    crate::domain::BootId::new(value.to_owned())
        .ok()
        .map(|boot| boot.as_str().to_owned())
}

/// A missing helper, an incompatible image, or an uninitialized namespace is an
/// honest "not ready" answer, never a reason to fail the card.
fn helper_unavailable(code: &str) -> bool {
    matches!(
        code,
        "HELPER_PREPARATION_FAILED"
            | "HELPER_INCOMPATIBLE"
            | "HELPER_UNREADY"
            | "STATE_UNAVAILABLE"
            | "CONTEXT_UNAVAILABLE"
    )
}

/// Executes `host.brief` from serialized parameters and returns only `data`.
///
/// CLI, request and MCP adapters own their own envelopes; this function owns the
/// complete brief outcome and the caller-ledger cache it maintains.
pub(crate) fn execute(
    client: &Client,
    host: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, Error> {
    execute_guarded(client, host, raw, cancelled, None)
}

pub(crate) fn execute_guarded(
    client: &Client,
    host: &str,
    raw: &str,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&crate::domain::BootId>,
) -> Result<Value, Error> {
    let params: Params = serde_json::from_str(raw)
        .map_err(|error| invalid(format!("invalid brief parameters: {error}")))?;
    let limit = params.max_instructions_bytes as usize;
    if limit > MAX_INSTRUCTIONS_BYTES {
        return Err(invalid(format!(
            "max_instructions_bytes must be at most {MAX_INSTRUCTIONS_BYTES}"
        )));
    }
    crate::policy::for_host(host)?;
    Observation::new(client, cancelled).check()?;

    let cached = (!params.refresh)
        .then(|| crate::caller::brief_static(host))
        .flatten();
    let probe::Observed {
        facts,
        instructions,
        cached: reuse,
    } = probe::observe(client, host, limit, cached.as_ref(), cancelled)?;
    let probed_boot = valid_boot(facts.boot_id.as_deref());
    if let Some(expected) = guard {
        match probed_boot.as_deref() {
            None => {
                return Err(
                    Error::new("CONTEXT_UNAVAILABLE", "remote boot identity unavailable")
                        .with_recovery(crate::domain::Recovery::not_dispatched()),
                );
            }
            Some(seen) if seen != expected.as_str() => {
                return Err(
                    Error::new("CONTEXT_CHANGED", "remote boot identity changed")
                        .with_recovery(crate::domain::Recovery::not_dispatched()),
                );
            }
            _ => {}
        }
    }
    let live = live(client, host, cancelled, guard)?;
    let helper_boot = valid_boot(live.boot_id.as_deref());
    if let (Some(probed), Some(helper)) = (&probed_boot, &helper_boot)
        && probed != helper
    {
        return Err(Error::new(
            "CONTEXT_CHANGED",
            "remote boot changed while reading the host card",
        )
        .with_recovery(crate::domain::Recovery::observe(
            crate::domain::Phase::Observation,
            crate::domain::Submission::Confirmed,
        )));
    }
    let boot_id = probed_boot.or(helper_boot);
    let mut static_card = json!({
        "os": facts.os,
        "kernel": facts.kernel,
        "arch": facts.arch,
        "cpus": facts.cpus,
        "mem_total_bytes": facts.mem_total_bytes,
        "boot_id": boot_id.clone(),
        "capabilities": facts.capabilities,
    });

    if !reuse && boot_id.is_some() {
        crate::caller::observe_brief_static(host, &static_card);
    }
    static_card["helper_ready"] = live.ready.into();
    static_card["generation"] = live.generation.clone().into();
    static_card["cached"] = reuse.into();

    Observation::new(client, cancelled).check()?;
    let (sessions, tmux_available) = active::sessions(client, host, cancelled)?;
    let (runs, changesets) = match live.generation.as_deref() {
        Some(generation) => (
            active::runs(client, host, generation, cancelled)?,
            active::changesets(client, host, generation, cancelled)?,
        ),
        None => (Vec::new(), Vec::new()),
    };
    Ok(json!({
        "static": static_card,
        "active": {
            "runs": runs,
            "sessions": sessions,
            "changesets": changesets,
            "tmux_available": tmux_available,
        },
        "instructions": instructions,
    }))
}

pub(crate) fn envelope(host: &str, data: Value) -> crate::wire::Envelope<Value> {
    crate::wire::Envelope {
        schema_version: crate::SCHEMA_VERSION,
        operation: "host.brief",
        ok: true,
        host: Some(host.into()),
        data,
        error: None,
    }
}
