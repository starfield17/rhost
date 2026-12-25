//! Delivery-neutral composition for CLI JSON and MCP; capability types stay owned.
use crate::remote::Error;
use crate::transport::Client;
use serde_json::{Value, json};

mod core;
mod foreground;
mod input;
pub(crate) use input::{Call, arguments as from_arguments};

#[derive(Default)]
pub(crate) struct Runtime {
    pool: crate::helper::mux::Pool,
}

impl Runtime {
    pub(crate) fn execute(
        &self,
        client: &Client,
        call: Call,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Value {
        execute_call(client, call, cancelled, Some(&self.pool), None)
    }
}
pub fn execute(client: &Client, raw: &str, cancelled: &(dyn Fn() -> bool + Sync)) -> Value {
    match input::raw(raw) {
        Ok(call) => execute_call(client, call, cancelled, None, None),
        Err(error) => failure("request", None, error),
    }
}
fn execute_call(
    client: &Client,
    q: Call,
    cancelled: &(dyn Fn() -> bool + Sync),
    pool: Option<&crate::helper::mux::Pool>,
    stream: Option<&mut crate::runs::Stream<'_>>,
) -> Value {
    let guard = match q.if_boot_id.map(crate::domain::BootId::new).transpose() {
        Ok(value) => value,
        Err(e) => return invalid(e.to_string()),
    };
    if core::recognizes(&q.operation) {
        return match core::execute(
            client,
            &q.operation,
            q.host.as_deref().unwrap_or(""),
            q.params.get(),
            cancelled,
            guard.as_ref(),
        ) {
            Ok(value) => value,
            Err(error) => failure(&q.operation, q.host.as_deref(), error),
        };
    }
    let host = q.host.as_deref().unwrap_or("");
    if matches!(
        q.operation.as_str(),
        "device.push" | "device.pull" | "run.matrix"
    ) {
        return match crate::device::execute(
            client,
            &q.operation,
            host,
            q.params.get(),
            cancelled,
            pool.is_some(),
            guard.as_ref(),
        ) {
            Ok(data) if q.host.is_none() => {
                json!({"schema_version":crate::SCHEMA_VERSION,"operation":q.operation,"ok":true,"data":data,"error":null})
            }
            Ok(data) => {
                json!({"schema_version":crate::SCHEMA_VERSION,"operation":q.operation,"ok":true,"host":host,"data":data,"error":null})
            }
            Err(error) => failure(&q.operation, q.host.as_deref(), error),
        };
    }
    if q.operation == "exec" {
        return foreground::execute(client, host, q.params.get(), cancelled, guard.as_ref())
            .unwrap_or_else(|error| failure("exec", Some(host), error));
    }
    if matches!(
        q.operation.as_str(),
        "fs.put" | "fs.get" | "fs.sync" | "fs.mirror" | "fs.batch"
    ) {
        return crate::files::structured_transfer(
            client,
            host,
            &q.operation,
            q.params.get(),
            cancelled,
            guard.as_ref(),
        )
        .unwrap_or_else(|error| failure(&q.operation, Some(host), error));
    }
    if q.operation == "run.wait"
        && let Err(error) = crate::policy::for_host(host)
    {
        return failure(&q.operation, Some(host), error);
    }
    let mut latest = None;
    let target = crate::runs::Target {
        client,
        host,
        cancelled,
        boot_guard: guard.as_ref(),
        pool,
    };
    let anchored = q.operation == "run.start"
        && serde_json::from_str::<Value>(q.params.get())
            .is_ok_and(|params| params.get("tree").is_some() || params.get("subdir").is_some());
    let result = if anchored {
        crate::device::anchored_start(
            client,
            host,
            q.params.get(),
            cancelled,
            guard.as_ref(),
            &mut latest,
        )
    } else if q.operation == "run.wait" {
        crate::runs::wait(
            &target,
            q.params.get(),
            pool.map(|_| 300000),
            stream,
            &mut latest,
        )
    } else if matches!(
        q.operation.as_str(),
        "fs.read" | "fs.write" | "fs.patch" | "fs.search" | "fs.find" | "fs.read_many"
    ) || matches!(
        q.operation.as_str(),
        "fs.changeset.apply"
            | "fs.changeset.query"
            | "fs.changeset.recover"
            | "fs.changeset.prune"
            | "fs.changeset.list"
    ) {
        let helper = crate::helper::Helper::new(client, host)
            .with_cancellation(cancelled)
            .with_boot_guard(guard.as_ref())
            .with_pool(pool);
        let outcome = crate::files::execute_with(&helper, host, &q.operation, q.params.get(), None);
        return outcome.envelope(&q.operation, host);
    } else if matches!(
        q.operation.as_str(),
        "metadata"
            | "helper.prepare"
            | "run.start"
            | "run.poll"
            | "run.autopsy"
            | "run.watch"
            | "run.read"
            | "run.search"
            | "run.list"
            | "run.prune"
            | "run.signal"
            | "run.apply"
            | "run.discard"
            | "run.diff"
            | "state.list"
            | "state.usage"
            | "state.prune"
    ) {
        crate::runs::execute_observed(target, &q.operation, q.params.get(), &mut latest)
    } else {
        return failure(
            "request",
            Some(host),
            Error::new("USAGE_ERROR", "unknown structured operation"),
        );
    };
    match result {
        Ok(data) => {
            json!({"schema_version":crate::SCHEMA_VERSION,"operation":q.operation,"ok":true,"host":host,"data":data,"error":null})
        }
        Err(e) => {
            let mut envelope = failure(&q.operation, Some(host), e);
            if let Some(data) = latest {
                envelope["data"] = data;
            }
            envelope
        }
    }
}
pub fn failure(operation: &str, host: Option<&str>, error: Error) -> Value {
    let mut detail = json!({"code":error.code,"message":error.message,"retryable":error.retryable,"recovery":crate::wire::recovery(error.recovery)});
    if let Some(mutation) = error.mutation {
        detail["mutation"] = mutation.as_str().into();
    } else if matches!(operation, "fs.write" | "fs.patch") {
        detail["mutation"] = "not_applied".into();
    }
    let mut envelope = json!({"schema_version":crate::SCHEMA_VERSION,"operation":operation,"ok":false,"host":host,"data":null,"error":detail});
    if host.is_none()
        && (core::recognizes(operation) || operation == "run.matrix")
        && let Some(object) = envelope.as_object_mut()
    {
        object.remove("host");
    }
    envelope
}
pub fn invalid(message: impl Into<String>) -> Value {
    failure(
        "request",
        None,
        Error::new("CONFIG_INVALID", message).with_recovery(crate::domain::Recovery::invalid()),
    )
}
pub fn observation_cancelled(operation: &str, host: Option<&str>) -> Value {
    failure(
        operation,
        host,
        Error::new(
            "REMOTE_COMMAND_CANCELLED",
            "local observation cancelled before submission",
        )
        .with_recovery(crate::domain::Recovery::not_dispatched()),
    )
}
pub fn busy(operation: &str, host: Option<&str>) -> Value {
    failure(
        operation,
        host,
        Error::new("MCP_BUSY", "bounded MCP admission queue is full")
            .retryable()
            .with_recovery(crate::domain::Recovery::not_dispatched()),
    )
}

mod cli;
pub use cli::run;
