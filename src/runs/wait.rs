//! Local observation policy over repeatable, bounded RH02 FOLLOW requests.
use super::{
    Target, assist,
    follow::Watch,
    logs,
    matcher::{MatchSpec, StreamScanner, usage},
};
use crate::{
    caller,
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
    timeout_ms: Option<u64>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    stdout_since: Option<u64>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    stderr_since: Option<u64>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    max_bytes: Option<u32>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    until_match: Option<String>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    match_mode: Option<String>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    match_stream: Option<String>,
    #[serde(default, deserialize_with = "super::follow::specified")]
    from_offset: Option<u64>,
}

impl Wait {
    fn watch(&self) -> Watch {
        Watch {
            generation: self.generation.clone(),
            run_id: self.run_id.clone(),
            wait_ms: 0,
            stdout_since: self.stdout_since,
            stderr_since: self.stderr_since,
            max_bytes: self.max_bytes,
        }
    }

    fn match_spec(&self) -> Result<Option<MatchSpec>, Error> {
        let Some(pattern) = self.until_match.as_deref() else {
            if self.match_mode.is_some()
                || self.match_stream.is_some()
                || self.from_offset.is_some()
            {
                return Err(usage(
                    "match_mode, match_stream, and from_offset require until_match",
                ));
            }
            return Ok(None);
        };
        if self.timeout_ms == Some(0) {
            return Err(usage("until_match requires a positive timeout_ms"));
        }
        if self.from_offset.is_some()
            && (self.stdout_since.is_some() || self.stderr_since.is_some())
        {
            return Err(usage(
                "from_offset conflicts with stdout_since and stderr_since",
            ));
        }
        MatchSpec::parse(
            pattern,
            self.match_mode.as_deref(),
            self.match_stream.as_deref(),
        )
        .map(Some)
    }
}

pub(super) fn validate(raw: &str) -> Result<(), Error> {
    let wait = logs::parse::<Wait>(raw)?;
    wait.watch().validate()?;
    wait.match_spec()?;
    Ok(())
}

pub(super) fn observe(host: &str, id: &str, page: &Value) {
    if let (Some(stdout_next), Some(stderr_next)) = (
        page["stdout"]["next"].as_u64(),
        page["stderr"]["next"].as_u64(),
    ) {
        caller::observe_run(host, id, Some(stdout_next), Some(stderr_next));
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
        let parsed = logs::parse::<Wait>(resolved)?;
        let spec = parsed.match_spec()?;
        let mut watch = parsed.watch();
        if let Some(spec) = spec {
            return match_loop(
                &MatchRun {
                    helper: &helper,
                    pool,
                    host: target.host,
                    spec: &spec,
                    started,
                    timeout,
                    cancelled: &cancelled,
                },
                &mut watch,
                stream.as_deref_mut(),
                latest,
            )
            .map(|(page, _)| page);
        }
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

pub(super) struct StartWait<'a> {
    pub generation: &'a str,
    pub run_id: &'a str,
    pub wait_ms: u32,
    pub spec: &'a MatchSpec,
    pub ephemeral: bool,
    pub initial: &'a Value,
}

pub(super) fn wait_for_start_match(
    target: &Target<'_>,
    pool: &Pool,
    start: StartWait<'_>,
) -> Result<Value, Error> {
    let timeout = Some(Duration::from_millis(u64::from(start.wait_ms)));
    let started = Instant::now();
    let timed_out = || timeout.is_some_and(|limit| started.elapsed() >= limit);
    let local_cancelled = target.cancelled;
    let cancelled = || local_cancelled() || timed_out();
    let helper = Helper::new(target.client, target.host)
        .with_cancellation(&cancelled)
        .with_boot_guard(target.boot_guard);
    let mut watch = Watch {
        generation: start.generation.to_owned(),
        run_id: start.run_id.to_owned(),
        wait_ms: 0,
        stdout_since: Some(0),
        stderr_since: Some(0),
        max_bytes: Some(4096),
    };
    let mut latest = None;
    let outcome = match_loop(
        &MatchRun {
            helper: &helper,
            pool,
            host: target.host,
            spec: start.spec,
            started,
            timeout,
            cancelled: &cancelled,
        },
        &mut watch,
        None,
        &mut latest,
    );
    let (page, tails) = match outcome {
        Ok(done) => done,
        Err(error)
            if error.code == "REMOTE_COMMAND_CANCELLED" && !local_cancelled() && timed_out() =>
        {
            if let Some(snapshot) = latest {
                let tails = TailOutput::from_snapshot(&snapshot)?;
                (snapshot, tails)
            } else {
                // Submission bytes have not been examined. Retain the confirmed
                // status but leave both resume offsets at their starting point.
                let mut snap = start.initial.clone();
                snap["match"] = start.spec.unmatched_json();
                (snap, TailOutput::new(4096, [0, 0]))
            }
        }
        Err(error) => return Err(error),
    };
    let mut observation = json!({
        "run": page["run"],
        "stdout": tails.to_start_stream(0, &page["stdout"]),
        "stderr": tails.to_start_stream(1, &page["stderr"]),
        "stale": false,
        "match": page["match"],
    });
    if let Some(receipt) = start.initial.get("receipt") {
        observation["receipt"] = receipt.clone();
    } else if start.ephemeral && observation["run"]["status"] == "exited" {
        let poll_params = json!({
            "generation": start.generation,
            "run_id": start.run_id,
            "wait_ms": 0,
            "stdout_since": 0,
            "stderr_since": 0,
            "max_bytes": 1,
        });
        let poll_target = Target {
            pool: Some(pool),
            ..*target
        };
        let polled = super::execute_explicit(&poll_target, "run.poll", &poll_params.to_string())?;
        observation["receipt"] = polled
            .get("receipt")
            .filter(|r| r["ephemeral_id"] == start.run_id)
            .cloned()
            .ok_or_else(|| Error::new("STATE_UNAVAILABLE", "missing ephemeral receipt"))?;
    }
    Ok(observation)
}

struct MatchRun<'a> {
    helper: &'a Helper<'a>,
    pool: &'a Pool,
    host: &'a str,
    spec: &'a MatchSpec,
    started: Instant,
    timeout: Option<Duration>,
    cancelled: &'a dyn Fn() -> bool,
}

fn match_loop(
    ctx: &MatchRun<'_>,
    watch: &mut Watch,
    mut stream: Option<&mut Stream<'_>>,
    latest: &mut Option<Value>,
) -> Result<(Value, TailOutput), Error> {
    let user_cap = watch.max_bytes.unwrap_or(4096) as usize;
    let scan_cap = user_cap.clamp(65536, 1_048_576) as u32;
    let out_start = watch.stdout_since.unwrap_or(0);
    let err_start = watch.stderr_since.unwrap_or(0);
    // Keep room to withhold a partial scalar or CR until the next frame.
    let mut tails = TailOutput::new(user_cap + 4, [out_start, err_start]);
    let selected = u8::from(ctx.spec.includes(1)) | (u8::from(ctx.spec.includes(2)) << 1);
    let mut scanner = StreamScanner::new(ctx.spec, out_start, err_start);
    let mut deferred = [0; 2];
    let mut first = true;
    loop {
        if (ctx.cancelled)() {
            return Err(interrupted("REMOTE_COMMAND_CANCELLED"));
        }
        let window = if first { 0 } else { 100 };
        first = false;
        watch.wait_ms = ctx.timeout.map_or(window, |limit| {
            limit
                .saturating_sub(ctx.started.elapsed())
                .as_millis()
                .min(u128::from(window)) as u32
        });
        watch.stdout_since = Some(tails.next[0]);
        watch.stderr_since = Some(tails.next[1]);
        watch.max_bytes = Some(scan_cap);
        let mut hit = None;
        let mut early = None;
        let outcome = watch.scan(
            ctx.helper,
            ctx.pool,
            selected,
            &mut early,
            |which, bytes| {
                let index = usize::from(which - 1);
                let from = tails.next[index];
                let found = scanner.push_checked(which, from, bytes, ctx.cancelled)?;
                let take = found.as_ref().map_or(bytes.len(), |m| {
                    m.next.saturating_sub(from).min(bytes.len() as u64) as usize
                });
                let accepted = &bytes[..take];
                if let Some(sink) = stream.as_deref_mut() {
                    sink(which, accepted)?;
                }
                tails.push(index, accepted);
                deferred[index] = scanner.pending(index);
                hit = found;
                Ok(hit.is_some())
            },
        );
        let (mut page, failure) = match (outcome, early) {
            (Ok(page), _) => (page, None),
            (Err(e), Some(page)) => (page, Some(e)),
            (Err(e), None) => return Err(e),
        };
        let mut pending = false;
        let mut eof = [false; 2];
        for (i, name) in ["stdout", "stderr"].into_iter().enumerate() {
            let retained = page[name]["retained_bytes"]
                .as_u64()
                .ok_or_else(|| crate::helper::codec::protocol("missing retention"))?;
            let observed = page[name]["observed_bytes"]
                .as_u64()
                .ok_or_else(|| crate::helper::codec::protocol("missing observation"))?;
            page[name]["unavailable_after"] = json!(observed - retained);
            if selected & (1 << i) != 0 {
                pending |= tails.next[i] < retained;
                eof[i] = trustworthy_eof(&page[name], tails.next[i]);
            }
        }
        if hit.is_none() && failure.is_none() {
            hit = scanner.finish_eof(eof[0], eof[1]);
            deferred = [scanner.pending(0), scanner.pending(1)];
        }
        let terminal = matches!(page["run"]["status"].as_str(), Some("exited" | "lost"));
        let mut visible = tails.clone();
        for (i, (&deferred_bytes, name)) in deferred.iter().zip(["stdout", "stderr"]).enumerate() {
            // A matched frame was already trimmed to the exact match cursor.
            let matched = hit.as_ref().is_some_and(|m| m.stream == name);
            let withheld = if matched {
                0
            } else {
                deferred_bytes.min(visible.bytes[i].len())
            };
            let len = visible.bytes[i].len() - withheld;
            visible.next[i] -= withheld as u64;
            visible.bytes[i].truncate(len);
            visible.bytes[i].drain(..len.saturating_sub(user_cap));
        }
        visible.apply(&mut page);
        page["match"] = hit
            .as_ref()
            .map_or_else(|| ctx.spec.unmatched_json(), |m| m.to_json(ctx.spec));
        caller::observe_run(
            ctx.host,
            &watch.run_id,
            ctx.spec.includes(1).then_some(visible.next[0]),
            ctx.spec.includes(2).then_some(visible.next[1]),
        );
        if let Some(error) = failure {
            *latest = Some(page);
            return Err(error);
        }
        if hit.is_some() || (terminal && !pending) {
            return Ok((page, visible));
        }
        *latest = Some(page);
    }
}

fn trustworthy_eof(stream: &Value, next: u64) -> bool {
    stream["open"] == false
        && stream["incomplete"] == false
        && stream["retained_bytes"] == next
        && stream["observed_bytes"] == next
}

fn decode_stream_bytes(stream: &Value) -> Result<Vec<u8>, Error> {
    match stream["content_base64"].as_str() {
        Some(encoded) => crate::base64::decode(encoded)
            .ok_or_else(|| crate::helper::codec::protocol("invalid FOLLOW bytes")),
        None => Ok(Vec::new()),
    }
}

pub(super) fn interrupted(code: &'static str) -> Error {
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

#[derive(Clone)]
struct TailOutput {
    cap: usize,
    next: [u64; 2],
    bytes: [Vec<u8>; 2],
}

impl TailOutput {
    fn new(cap: usize, start: [u64; 2]) -> Self {
        Self {
            cap,
            next: start,
            bytes: [Vec::new(), Vec::new()],
        }
    }

    fn from_snapshot(page: &Value) -> Result<Self, Error> {
        let out_bytes = decode_stream_bytes(&page["stdout"])?;
        let err_bytes = decode_stream_bytes(&page["stderr"])?;
        let out_next = page["stdout"]["next"].as_u64().unwrap_or(0);
        let err_next = page["stderr"]["next"].as_u64().unwrap_or(0);
        Ok(Self {
            cap: out_bytes.len().max(err_bytes.len()).max(4096),
            next: [out_next, err_next],
            bytes: [out_bytes, err_bytes],
        })
    }

    fn push(&mut self, index: usize, chunk: &[u8]) {
        self.next[index] = self.next[index].saturating_add(chunk.len() as u64);
        if self.cap == 0 || chunk.is_empty() {
            return;
        }
        if chunk.len() >= self.cap {
            self.bytes[index].clear();
            self.bytes[index].extend_from_slice(&chunk[chunk.len() - self.cap..]);
        } else {
            self.bytes[index].extend_from_slice(chunk);
            if self.bytes[index].len() > self.cap {
                let excess = self.bytes[index].len() - self.cap;
                self.bytes[index].drain(..excess);
            }
        }
    }

    fn apply(&self, page: &mut Value) {
        for (index, name) in ["stdout", "stderr"].into_iter().enumerate() {
            let next = self.next[index];
            let from = next.saturating_sub(self.bytes[index].len() as u64);
            page[name]["from"] = json!(from);
            page[name]["next"] = json!(next);
            page[name]["content_base64"] = json!(crate::base64::encode(&self.bytes[index]));
        }
    }

    fn to_start_stream(&self, index: usize, follow: &Value) -> Value {
        let next = self.next[index];
        let from = next.saturating_sub(self.bytes[index].len() as u64);
        json!({
            "from": from,
            "next": next,
            "observed_bytes": follow["observed_bytes"],
            "content_base64": crate::base64::encode(&self.bytes[index]),
            "content": String::from_utf8_lossy(&self.bytes[index]),
            "open": follow["open"],
            "incomplete": follow["incomplete"],
        })
    }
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

#[test]
fn eof_requires_closed_complete_retained_bytes() {
    let mut stream = json!({"open":true,"observed_bytes":4,"retained_bytes":4,"incomplete":false});
    assert!(!trustworthy_eof(&stream, 4));
    stream["open"] = false.into();
    assert!(!trustworthy_eof(&stream, 3));
    assert!(trustworthy_eof(&stream, 4));
    stream["incomplete"] = true.into();
    assert!(!trustworthy_eof(&stream, 4));
    stream["incomplete"] = false.into();
    stream["observed_bytes"] = 5.into();
    assert!(!trustworthy_eof(&stream, 4));
}

#[test]
fn deadline_before_first_follow_does_not_consume_submission_output() -> Result<(), Error> {
    let client = crate::transport::Client::new(Default::default());
    let target = Target {
        client: &client,
        host: "gpu",
        cancelled: &|| false,
        boot_guard: None,
        pool: None,
    };
    let pool = Pool::default();
    let spec = MatchSpec::parse("READY", None, None)?;
    let initial = json!({"run":{"status":"running"},"stdout":{"observed_bytes":5,"next":5,"content":"READY","open":true,"incomplete":false},"stderr":{"observed_bytes":0,"open":true,"incomplete":false}});
    let deadline = StartWait {
        generation: &"a".repeat(32),
        run_id: &format!("1-{}", "a".repeat(64)),
        wait_ms: 0,
        spec: &spec,
        ephemeral: false,
        initial: &initial,
    };
    let page = wait_for_start_match(&target, &pool, deadline)?;
    assert_eq!(page["stdout"]["observed_bytes"], 5);
    assert_eq!(page["stdout"]["next"], 0);
    assert_eq!(page["stdout"]["content"], "");
    assert_eq!(page["match"]["matched"], false);
    Ok(())
}
