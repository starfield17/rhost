//! Official SDK stdio delivery over the same capability requests as the CLI.
mod admission;
mod catalog;
mod compact;
mod fields;
mod image;
mod input;
mod profile;
mod route;
mod schemas;
use crate::transport::Client;
#[cfg(test)]
use admission::admit;
pub use profile::Profile;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

#[derive(Clone)]
struct Server {
    client: Arc<Client>,
    runtime: Arc<crate::request::Runtime>,
    tools: Arc<Vec<Tool>>,
    stopped: Arc<AtomicBool>,
    admission: Arc<admission::Admission>,
}
struct Observation {
    cancelled: Arc<AtomicBool>,
}
impl Drop for Observation {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("rhost", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Use the nine core tools: rhost_exec, rhost_run, rhost_read, rhost_edit, rhost_find, rhost_term, rhost_brief, rhost_transfer and rhost_tunnel; rhost_admin is exposed only in the admin and full profiles. Read structuredContent for v10 metadata or set debug:true for the full envelope in text. Inspect coverage and next_request before claiming completeness. Run wait and observer cancellation leave detached Runs alive. Foreground exec cancellation can stop its command; retain generation/key/payload before start. Session exec timeout may interrupt; cancel does not revoke it. Inspect completion, mutation and error.recovery before retry. Image reads return native image content plus JSON metadata. OpenSSH owns authentication and host keys.",
            )
    }
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.as_ref().clone()))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Some(tool) = self.tools.iter().find(|tool| tool.name == request.name) else {
            return Err(ErrorData::method_not_found::<CallToolRequestMethod>());
        };
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let argument_bytes = arguments.to_string().len();
        let (routed, debug) = match route::route(&request.name, arguments) {
            Ok(routed) => routed,
            Err(message) => {
                return Ok(
                    CallToolResult::structured_error(crate::request::invalid(message)).into(),
                );
            }
        };
        let route::Routed {
            operation,
            arguments,
        } = routed;
        let call = match crate::request::from_arguments(&operation, arguments) {
            Ok(call) => call,
            Err(error) => {
                return Ok(CallToolResult::structured_error(crate::request::failure(
                    "request", None, error,
                ))
                .into());
            }
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancellation = context.ct;
        let _observation = Observation {
            cancelled: cancelled.clone(),
        };
        let admission = self
            .admission
            .acquire(&operation, argument_bytes, cancellation.cancelled())
            .await;
        let permit = match admission {
            Err(()) => {
                return Ok(CallToolResult::structured_error(crate::request::busy(
                    &operation,
                    call.host.as_deref(),
                ))
                .into());
            }
            Ok(Some(permit)) => permit,
            Ok(None) => {
                return Ok(CallToolResult::structured_error(
                    crate::request::observation_cancelled(&operation, call.host.as_deref()),
                )
                .into());
            }
        };
        let client = self.client.clone();
        let runtime = self.runtime.clone();
        let stopped = self.stopped.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            runtime.execute(&client, call, &|| {
                cancellation.is_cancelled()
                    || cancelled.load(Ordering::SeqCst)
                    || stopped.load(Ordering::SeqCst)
            })
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(image::respond(result, debug || tool.output_schema.is_some()).into())
    }
}
async fn interruption(interrupt: &crate::signals::Interrupt) {
    while !interrupt.requested() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
pub fn run(
    client: &Client,
    interrupt: &crate::signals::Interrupt,
    profile: Profile,
    with_output_schema: bool,
) -> u8 {
    let result = (|| -> Result<(), String> {
        let tools = Arc::new(catalog::tools(profile, with_output_schema)?);
        let stopped = Arc::new(AtomicBool::new(false));
        let server = Server {
            client: Arc::new(client.clone()),
            runtime: Arc::new(crate::request::Runtime::default()),
            tools,
            stopped: stopped.clone(),
            admission: Arc::new(admission::Admission::default()),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let result = runtime.block_on(async {
            let (reader, writer) = rmcp::transport::stdio_pipes();
            let service = tokio::select! {
                result = server.serve((input::Input::new(reader, stopped.clone()), writer)) => {
                    result.map_err(|e| e.to_string())?
                }
                _ = interruption(interrupt) => return Ok(()),
            };
            let token = service.cancellation_token();
            tokio::select! {
                result = service.waiting() => result.map(|_| ()).map_err(|e| e.to_string()),
                _ = interruption(interrupt) => {
                    token.cancel();
                    Ok(())
                }
            }
        });
        stopped.store(true, Ordering::SeqCst);
        runtime.shutdown_timeout(Duration::from_secs(2));
        result
    })();
    match result {
        Ok(()) => 0,
        Err(error) => {
            use std::io::Write;
            let _ = writeln!(std::io::stderr().lock(), "rhost: INTERNAL: {error}");
            255
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn ready_cancellation_wins_over_ready_capacity() {
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        for _ in 0..32 {
            let admitted = super::admit(slots.clone(), std::future::ready(()))
                .await
                .unwrap_or_else(|e| panic!("admit: {e}"));
            assert!(admitted.is_none());
            assert_eq!(slots.available_permits(), 1);
        }
    }
    #[tokio::test]
    async fn cancelling_admission_does_not_need_a_free_permit() {
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let held = slots
            .clone()
            .acquire_owned()
            .await
            .unwrap_or_else(|e| panic!("hold permit: {e}"));
        let (send, receive) = tokio::sync::oneshot::channel::<()>();
        send.send(()).unwrap_or_else(|_| panic!("cancel admission"));
        let admitted = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            super::admit(slots.clone(), async {
                let _ = receive.await;
            }),
        )
        .await
        .unwrap_or_else(|_| panic!("cancelled call still waited for capacity"))
        .unwrap_or_else(|e| panic!("admit: {e}"));
        assert!(admitted.is_none());
        assert_eq!(slots.available_permits(), 0);
        drop(held);
        assert_eq!(slots.available_permits(), 1);
    }
}
