//! Shared session operations, complete outcomes and one audit decision per call.
use super::{dto, ops};
use crate::audit::Timer;
use crate::remote::{Error, Observation};
use crate::transport::Client;
use serde_json::Value;
use std::time::Duration;
pub(super) const CREATE_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const LIST_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const EXEC_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const SEND_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const RECOVER_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) enum Request {
    Create {
        name: String,
        cwd: String,
        shell: String,
        timeout: Duration,
    },
    List {
        timeout: Duration,
    },
    Exec {
        max_bytes: usize,
        session: String,
        command: String,
        timeout: Duration,
    },
    Send {
        session: String,
        data: Option<String>,
        key: Option<String>,
        enter: bool,
        guard: super::Guard,
    },
    Read {
        until: Option<u64>,
        contains: Option<String>,
        session: String,
        mode: ops::ReadMode,
        offset: Option<ops::ReadOffset>,
        max_bytes: usize,
        timeout: Duration,
    },
    Recover {
        session: String,
        timeout: Duration,
    },
    Close {
        session: String,
    },
}
pub(crate) enum Outcome {
    Created(ops::Created),
    Listed(Vec<ops::Info>),
    Executed(ops::ExecObservation),
    Sent,
    Conflict(Value),
    Read(ops::Read),
    Recovered(ops::Recover),
    Closed,
}
impl Request {
    pub fn validate(&self) -> Result<(), Error> {
        let invalid = |message| Error::new("CONFIG_INVALID", message);
        let reference = match self {
            Self::Exec { session, .. }
            | Self::Send { session, .. }
            | Self::Read { session, .. }
            | Self::Recover { session, .. }
            | Self::Close { session } => Some(session),
            _ => None,
        };
        if let Some(reference) = reference {
            crate::domain::SessionRef::new(reference.clone())
                .map_err(|e| invalid(e.to_string()))?;
        }
        match self {
            Self::Create {
                name, cwd, shell, ..
            } => {
                if !name.is_empty() && !ops::valid_name(name) {
                    return Err(invalid("invalid session name".into()));
                }
                if shell != "bash" || cwd.contains('\0') {
                    return Err(invalid("session requires bash and a valid cwd".into()));
                }
            }
            Self::Exec { command, .. } => {
                if command.trim().is_empty() || command.contains('\0') {
                    return Err(invalid("no valid command given".into()));
                }
            }
            Self::Read {
                contains,
                mode,
                offset,
                until,
                max_bytes,
                ..
            } => {
                if let Some(pattern) = contains {
                    super::condition::literal(pattern, (*max_bytes).min(4096))?;
                    if *mode != ops::ReadMode::Raw || until.is_some() || offset.is_some() {
                        return Err(invalid(
                            "contains requires raw mode without range flags".into(),
                        ));
                    }
                }
                let limit = match mode {
                    ops::ReadMode::Raw => super::MAX_READ_BYTES,
                    ops::ReadMode::Screen => super::MAX_SCREEN_READ_BYTES,
                };
                if !(4..=limit).contains(max_bytes) {
                    return Err(invalid("invalid read budget".into()));
                }
                if *mode == ops::ReadMode::Screen && (offset.is_some() || until.is_some()) {
                    return Err(invalid("screen mode rejects since, tail and until".into()));
                }
            }
            Self::Send {
                data,
                key,
                enter,
                guard,
                ..
            } => {
                guard.validate()?;
                let data = data.as_deref().filter(|s| !s.is_empty());
                let key = key.as_deref().filter(|s| !s.is_empty());
                match (data, key) {
                    (Some(data), None) if !data.contains('\0') => {}
                    (None, Some(key)) if !*enter && ops::is_supported_key(key) => {}
                    _ => {
                        return Err(invalid(
                            "provide data with optional enter, or one supported key".into(),
                        ));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub fn operation(&self) -> &'static str {
        match self {
            Self::Create { .. } => "session.create",
            Self::List { .. } => "session.list",
            Self::Exec { .. } => "session.exec",
            Self::Send { .. } => "session.send",
            Self::Read { .. } => "session.read",
            Self::Recover { .. } => "session.recover",
            Self::Close { .. } => "session.close",
        }
    }
}
impl Outcome {
    pub fn envelope(&self, host: &str) -> Result<Value, serde_json::Error> {
        match self {
            Self::Created(value) => match &value.info {
                Some(info) => serde_json::to_value(dto::session_created(host, info)),
                None => serde_json::to_value(dto::session_create_failure(host, value)),
            },
            Self::Listed(value) => serde_json::to_value(dto::sessions(host, value)),
            Self::Executed(value) => {
                let mut result = serde_json::to_value(dto::session_exec(host, &value.outcome))?;
                result["data"]["output_range"] = value
                    .range
                    .map(|(from, until)| {
                        let next_request = value.output().0.truncated().then(|| {
                            serde_json::json!({
                                "operation": "session.read",
                                "params": {
                                    "session": value.id().map(|id| id.as_str()),
                                    "since": from,
                                    "until": until,
                                    "max_bytes": 4096,
                                },
                            })
                        });
                        serde_json::json!({
                            "from": from,
                            "until": until,
                            "next_request": next_request,
                        })
                    })
                    .into();
                Ok(result)
            }
            Self::Sent => serde_json::to_value(dto::session_sent(host)),
            Self::Conflict(snapshot) => {
                let mut envelope = serde_json::to_value(
                    crate::wire::failure(
                        "session.send",
                        host,
                        "SESSION_CONFLICT",
                        "pane guard changed, inspect fresh state before sending",
                        false,
                    )
                    .with_recovery(crate::domain::Recovery::inspect(
                        crate::domain::Phase::Operation,
                        crate::domain::Submission::NotSubmitted,
                    )),
                )?;
                envelope["data"] = snapshot.clone();
                Ok(envelope)
            }
            Self::Read(value) => serde_json::to_value(dto::session_read(host, value)),
            Self::Recovered(value) => serde_json::to_value(dto::session_recover(host, value)),
            Self::Closed => serde_json::to_value(dto::session_closed(host)),
        }
    }
}
pub(super) fn execute(
    client: &Client,
    host: &str,
    request: &Request,
    cancelled: &dyn Fn() -> bool,
) -> Result<Outcome, Error> {
    execute_guarded(client, host, request, cancelled, None)
}
pub(crate) fn execute_guarded(
    client: &Client,
    host: &str,
    request: &Request,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&crate::domain::BootId>,
) -> Result<Outcome, Error> {
    let observation = Observation::new(client, cancelled).with_boot_guard(guard);
    observation.check()?;
    let operation = request.operation();
    let policy = crate::policy::for_host(host)?;
    policy.check_operation(operation)?;
    match request {
        Request::Create { cwd, .. } => policy.check_path(cwd)?,
        Request::Exec { command, .. } => policy.check_command(command)?,
        _ => {}
    }
    // Reads and discovery retain their existing absence from the mutation trail.
    let timer = if matches!(request, Request::List { .. } | Request::Read { .. }) {
        None
    } else {
        Some(Timer::start(operation, host))
    };
    let result = request.validate().and_then(|()| match request {
        Request::Create {
            name,
            cwd,
            shell,
            timeout,
        } => ops::create_observed(
            &observation,
            &ops::CreateOptions {
                host,
                name,
                cwd,
                shell,
                timeout: *timeout,
            },
        )
        .map(Outcome::Created),
        Request::List { timeout } => {
            ops::list_observed(&observation, host, *timeout).map(Outcome::Listed)
        }
        Request::Exec {
            max_bytes,
            session,
            command,
            timeout,
        } => ops::exec_observed(
            &observation,
            &ops::ExecOptions {
                max_bytes: *max_bytes,
                host,
                session,
                command,
                timeout: *timeout,
            },
        )
        .map(Outcome::Executed),
        Request::Send {
            session,
            data,
            key,
            enter,
            guard,
        } => ops::send_observed(
            &observation,
            &ops::SendOptions {
                host,
                session,
                data: data.as_deref(),
                key: key.as_deref(),
                enter: *enter,
            },
            SEND_TIMEOUT,
            guard,
        )
        .map(|conflict| conflict.map_or(Outcome::Sent, Outcome::Conflict)),
        Request::Read {
            contains: Some(pattern),
            session,
            max_bytes,
            timeout,
            ..
        } => ops::wait_contains(&observation, host, session, pattern, *max_bytes, *timeout)
            .map(Outcome::Read),
        Request::Read {
            contains: None,
            until,
            session,
            mode,
            offset,
            max_bytes,
            timeout,
        } => match mode {
            ops::ReadMode::Raw => ops::read_observed_until(
                &observation,
                host,
                session,
                *offset,
                *max_bytes,
                *timeout,
                *until,
            ),
            ops::ReadMode::Screen => {
                ops::screen_observed(&observation, host, session, *max_bytes, *timeout)
            }
        }
        .map(Outcome::Read),
        Request::Recover { session, timeout } => {
            ops::recover_observed(&observation, host, session, *timeout).map(Outcome::Recovered)
        }
        Request::Close { session } => {
            ops::close_observed(&observation, host, session, CLOSE_TIMEOUT)
                .map(|()| Outcome::Closed)
        }
    });
    if let Some(timer) = timer {
        record(&timer, request, &result);
    }
    result
}
fn record(timer: &Timer, request: &Request, result: &Result<Outcome, Error>) {
    match result {
        Err(error) => timer.failed(error.code),
        Ok(Outcome::Created(created)) => match &created.info {
            Some(info) => timer.succeeded(&info.initial_cwd, "", None),
            None => timer.failed(created.error.as_ref().map(|e| e.code).unwrap_or("INTERNAL")),
        },
        Ok(Outcome::Executed(value)) => match dto::session_exec_failure(value) {
            Some((code, _, _)) => timer.failed(code),
            None => {
                if let (Request::Exec { command, .. }, crate::domain::Execution::Completed(code)) =
                    (request, value.execution())
                {
                    timer.succeeded("", command, Some(code.get()));
                }
            }
        },
        Ok(Outcome::Recovered(value)) => match &value.failure {
            Some(error) => timer.failed(error.code),
            None => timer.succeeded("", "key C-c and responsiveness probe", None),
        },
        Ok(Outcome::Conflict(_)) => timer.failed("SESSION_CONFLICT"),
        Ok(Outcome::Sent) => {
            let summary = match request {
                Request::Send { key: Some(key), .. } => format!("key {key}"),
                _ => "--data (redacted)".into(),
            };
            timer.succeeded("", &summary, None);
        }
        Ok(Outcome::Closed) => {
            if let Request::Close { session } = request {
                timer.succeeded("", session, None);
            }
        }
        Ok(_) => {}
    }
}
