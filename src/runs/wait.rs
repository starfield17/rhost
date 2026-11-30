//! Local observation policy over repeatable, bounded RH02 FOLLOW requests.
use super::{Target, assist, follow::Watch, logs};
use crate::{
    caller::{self, RunCursor},
    domain::{Phase, Recovery, Submission},
    helper::{Helper, mux::Pool},
    remote::Error,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(crate) type Stream<'a> = dyn FnMut(u8, &[u8]) -> Result<(), Error> + 'a;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
    generation: String,
    run_id: String,
    #[serde(default, deserialize_with = "super::follow::specified")]
    #[serde(rename = "timeout_ms")]
    _timeout_ms: Option<u64>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    stdout_since: Option<u64>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    stderr_since: Option<u64>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    max_bytes: Option<u32>,
}

impl Wait {
    fn watch(self) -> Watch {
        Watch {
            generation: self.generation,
            run_id: self.run_id,
            wait_ms: 0,
            stdout_since: self.stdout_since,
            stderr_since: self.stderr_since,
            max_bytes: self.max_bytes,
        }
    }
}

pub(super) fn validate(raw: &str) -> Result<(), Error> {
    logs::parse::<Wait>(raw)?.watch().validate()
}

pub(super) fn observe(host: &str, id: &str, page: &Value) {
    if let (Some(stdout_next), Some(stderr_next)) = (
        page["stdout"]["next"].as_u64(),
        page["stderr"]["next"].as_u64(),
    ) {
        caller::observe_run(
            host,
            id,
            RunCursor {
                stdout_next,
                stderr_next,
            },
        );
    }
}

pub(crate) fn execute(
    target: &Target<'_>,
    raw: &str,
    default_timeout: Option<u64>,
    mut stream: Option<&mut Stream<'_>>,
    latest: &mut Option<Value>,
) -> Result<Value, Error> {
    // Parse timeout independently of generation and cursor resolution so the
    // same observation budget also covers the read-only namespace lookup.
    #[derive(Deserialize)]
    struct Budget {
        #[serde(default, deserialize_with = "super::follow::specified")]
        timeout_ms: Option<u64>,
    }
    let timeout = logs::parse::<Budget>(raw)?
        .timeout_ms
        .or(default_timeout)
        .map(Duration::from_millis);
    let started = Instant::now();
    let timed_out = || timeout.is_some_and(|limit| started.elapsed() >= limit);
    let local_cancelled = target.cancelled;
    let cancelled = || local_cancelled() || timed_out();
    let target = Target {
        cancelled: &cancelled,
        ..*target
    };
    let local_pool = Pool::default();
    let pool = target.pool.unwrap_or(&local_pool);
    let helper = Helper::new(target.client, target.host)
        .with_cancellation(&cancelled)
        .with_boot_guard(target.boot_guard);
    let result = assist::execute(&target, "run.wait", raw, |resolved| {
        let mut watch = logs::parse::<Wait>(resolved)?.watch();
        if stream.is_some() {
            watch.max_bytes = Some(watch.max_bytes.unwrap_or(4096));
        }
        let mut pages = Output::new(&watch);
        let mut first = true;
        loop {
            if cancelled() {
                return Err(interrupted("REMOTE_COMMAND_CANCELLED"));
            }
            // Output FOLLOW can wait for stream EOF after leader completion.
            // A short window makes the leader receipt decisive even if a
            // descendant keeps a descriptor open.
            let window = if first {
                0
            } else if pages.enabled {
                100
            } else {
                1000
            };
            first = false;
            watch.wait_ms = timeout.map_or(window, |limit| {
                limit
                    .saturating_sub(started.elapsed())
                    .as_millis()
                    .min(u128::from(window)) as u32
            });
            if pages.full() && stream.is_none() {
                watch.stdout_since = None;
                watch.stderr_since = None;
                watch.max_bytes = None;
            }
            let body = logs::identity(&watch.generation, &watch.run_id)?;
            let mut page = watch.execute(&helper, Some(pool), body, stream.as_deref_mut())?;
            let mut pending = false;
            for name in ["stdout", "stderr"] {
                if let Some(next) = page[name]["next"].as_u64() {
                    pending |= page[name]["retained_bytes"]
                        .as_u64()
                        .is_some_and(|kept| next < kept);
                    if name == "stdout" {
                        watch.stdout_since = Some(next);
                    } else {
                        watch.stderr_since = Some(next);
                    }
                }
            }
            if stream.is_none() {
                pages.append(&mut page)?;
            }
            observe(target.host, &watch.run_id, &page);
            if matches!(page["run"]["status"].as_str(), Some("exited" | "lost"))
                && (stream.is_none() || !pending)
            {
                return Ok(page);
            }
            *latest = Some(page);
        }
    });
    result.map_err(|error| {
        if (target.cancelled)() && error.code == "REMOTE_COMMAND_CANCELLED" {
            interrupted(if !local_cancelled() && timed_out() {
                "REMOTE_COMMAND_TIMEOUT"
            } else {
                "REMOTE_COMMAND_CANCELLED"
            })
        } else {
            error
        }
    })
}

fn interrupted(code: &'static str) -> Error {
    let message = if code == "REMOTE_COMMAND_TIMEOUT" {
        "local Run observation timed out"
    } else {
        "local Run observation cancelled"
    };
    Error::new(code, message).with_recovery(Recovery::observe(
        Phase::Observation,
        Submission::MayHaveSubmitted,
    ))
}

struct Output {
    enabled: bool,
    cap: usize,
    from: [u64; 2],
    bytes: [Vec<u8>; 2],
}

impl Output {
    fn new(watch: &Watch) -> Self {
        Self {
            enabled: watch.max_bytes.is_some()
                || watch.stdout_since.is_some()
                || watch.stderr_since.is_some(),
            cap: watch.max_bytes.unwrap_or(4096) as usize,
            from: [
                watch.stdout_since.unwrap_or(0),
                watch.stderr_since.unwrap_or(0),
            ],
            bytes: [Vec::new(), Vec::new()],
        }
    }

    fn full(&self) -> bool {
        self.bytes.iter().all(|bytes| bytes.len() >= self.cap)
    }

    fn append(&mut self, page: &mut Value) -> Result<(), Error> {
        if !self.enabled {
            return Ok(());
        }
        for (index, name) in ["stdout", "stderr"].into_iter().enumerate() {
            if let Some(encoded) = page[name]["content_base64"].as_str() {
                let chunk = crate::base64::decode(encoded)
                    .ok_or_else(|| crate::helper::codec::protocol("invalid FOLLOW bytes"))?;
                let remaining = self.cap - self.bytes[index].len();
                self.bytes[index].extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            }
            page[name]["from"] = json!(self.from[index]);
            page[name]["next"] = json!(self.from[index] + self.bytes[index].len() as u64);
            page[name]["content_base64"] = json!(crate::base64::encode(&self.bytes[index]));
        }
        Ok(())
    }
}
