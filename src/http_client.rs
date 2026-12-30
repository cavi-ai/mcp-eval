use std::io::{BufRead, BufReader, Read, Take};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use serde_json::{json, Value};

use crate::mcp_client::{CancellationOutcome, ToolCatalog, ToolResponse, TransportFailure};

use crate::mcp_session::Stateless;
pub(crate) use crate::mcp_session::PROTOCOL_VERSION;

/// An HTTP error status in place of an MCP response.
#[derive(Debug)]
pub(crate) struct HttpStatus(pub(crate) u16);

impl std::fmt::Display for HttpStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "MCP HTTP request failed with status {}", self.0)
    }
}

impl std::error::Error for HttpStatus {}

/// How long a call on a session without the handshake runs before its
/// response stream is closed to cancel it.
const CANCEL_AFTER: Duration = Duration::from_millis(50);
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Connect, read, and write timeout when the manifest sets no `timeout_ms`.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(5);

pub struct HttpMcpClient {
    agent: ureq::Agent,
    endpoint: String,
    session_id: Option<String>,
    next_id: u64,
    /// Whole-request deadline for each POST; `None` keeps the agent's
    /// five-second connect, read, and write timeouts.
    response_timeout: Option<Duration>,
    budget: Option<crate::evaluation_budget::Budget>,
    /// The server's advertised capabilities from `initialize`.
    capabilities: Option<Value>,
    /// The protocol version the server answered the handshake with.
    protocol_version: Option<String>,
    /// Discovery profiles expose an empty roots list, never host paths.
    empty_roots: bool,
    stateless: Option<Stateless>,
    known_stateless: Option<Arc<AtomicBool>>,
    listening: Option<Listening>,
}

/// An acknowledged subscription, kept idle while the trigger runs.
struct Listening {
    id: u64,
    frames: BufReader<Take<Box<dyn Read + Send + Sync>>>,
}

impl Listening {
    fn receive(&mut self, deadline: Instant, check: impl Fn(&Value) -> Option<bool>) -> bool {
        let mut data = String::new();
        let mut line = String::new();
        while Instant::now() < deadline {
            line.clear();
            if !matches!(self.frames.read_line(&mut line), Ok(read) if read > 0) {
                return false;
            }
            let text = line.trim_end_matches(['\r', '\n']);
            if let Some(value) = text.strip_prefix("data:") {
                data.push_str(value.trim_start());
                data.push('\n');
            } else if text.is_empty() && !data.is_empty() {
                let matched = serde_json::from_str(&data).ok().as_ref().and_then(&check);
                data.clear();
                if let Some(matched) = matched {
                    return matched;
                }
            }
        }
        false
    }
}

/// One event collected from the standing GET SSE stream a Streamable HTTP
/// server keeps for its session: either a server→client request (to be
/// answered) or a notification.
#[derive(Debug)]
pub enum StreamEvent {
    /// A server→client request carrying method, params, and its id.
    Request {
        method: String,
        id: Value,
        params: Value,
    },
    /// A notification with its method and params.
    Notification { method: String, params: Value },
}

impl HttpMcpClient {
    pub fn capabilities(&self) -> Option<Value> {
        self.capabilities.clone()
    }
    pub fn connect(endpoint: &str, allow_remote: bool) -> anyhow::Result<Self> {
        let endpoint = validate_endpoint(endpoint, allow_remote)?;
        Ok(Self {
            agent: ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(DEFAULT_IO_TIMEOUT)
                .timeout_read(DEFAULT_IO_TIMEOUT)
                .timeout_write(DEFAULT_IO_TIMEOUT)
                .build(),
            endpoint,
            session_id: None,
            next_id: 1,
            response_timeout: None,
            budget: None,
            capabilities: None,
            protocol_version: None,
            empty_roots: false,
            stateless: None,
            known_stateless: None,
            listening: None,
        })
    }

    fn listen(&mut self, uri: &str, wait: Duration) -> anyhow::Result<bool> {
        self.listening = None;
        let stateless = self
            .stateless
            .clone()
            .context("subscriptions/listen needs a session without the handshake")?;
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "subscriptions/listen",
            "params": stateless.stamp(crate::mcp_session::listen_params(uri))
        });
        let answer = self.response_timeout.unwrap_or(DEFAULT_IO_TIMEOUT);
        let (answer, open) = match &self.budget {
            Some(budget) => {
                budget.acquire()?;
                (budget.timeout(answer)?, budget.timeout(answer * 2 + wait)?)
            }
            None => (answer, answer * 2 + wait),
        };
        let request = with_credentials(mcp_headers(
            self.agent.post(&self.endpoint).timeout(open),
            None,
            Some(&stateless),
            &message,
        ))?;
        let deadline = Instant::now() + answer;
        let uri = uri.to_owned();
        let (sender, acknowledged) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok(response) = request.send_json(message) else {
                return;
            };
            let mut listening = Listening {
                id,
                frames: BufReader::new(response.into_reader().take(MAX_RESPONSE_BYTES as u64)),
            };
            if listening.receive(deadline, |frame| {
                crate::mcp_session::acknowledged(frame, id, &uri)
            }) {
                let _ = sender.send(listening);
            }
        });
        self.listening = acknowledged
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok();
        Ok(self.listening.is_some())
    }

    /// The protocol version the server answered `initialize` with.
    pub fn protocol_version(&self) -> Option<String> {
        self.protocol_version.clone()
    }

    /// Bound each request, response body included, by `timeout`; `None`
    /// restores the agent's per-operation timeouts
    /// ([`DEFAULT_IO_TIMEOUT`]).
    pub fn set_response_timeout(&mut self, timeout: Option<Duration>) {
        self.response_timeout = timeout;
    }

    pub(crate) fn set_evaluation_budget(&mut self, budget: crate::evaluation_budget::Budget) {
        self.budget = Some(budget);
    }

    fn finish<T>(&self, result: anyhow::Result<T>) -> anyhow::Result<T> {
        match &self.budget {
            Some(budget) => budget.finish(result),
            None => result,
        }
    }

    /// Run one `initialize` handshake with the given protocol version and
    /// return the server's reply verbatim. Mirrors the stdio client: the
    /// reply is returned without recording capabilities so the
    /// negotiation probe can run repeated handshakes against the same
    /// HTTP session.
    pub fn initialize_raw(&mut self, protocol_version: &str) -> anyhow::Result<Value> {
        let response = self.request(
            "initialize",
            json!({
                "protocolVersion": protocol_version,
                "capabilities": {},
                "clientInfo": {"name": "mcpeval", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        Ok(response)
    }

    /// Run one `initialize` handshake with the given protocol version on a
    /// fresh session and return the server's reply verbatim. Used by the
    /// protocol-negotiation probe; never touches this client's state.
    pub fn initialize_raw_on_fresh(
        endpoint: &str,
        allow_remote: bool,
        protocol_version: &str,
    ) -> anyhow::Result<Value> {
        let probe = Self::connect(endpoint, allow_remote)?;
        let message = json!({
            "jsonrpc": "2.0",
            "id": probe.next_id,
            "method": "initialize",
            "params": {
                "protocolVersion": protocol_version,
                "capabilities": {},
                "clientInfo": {"name": "mcpeval", "version": env!("CARGO_PKG_VERSION")}
            }
        });
        let response = probe.post(&message)?;
        if response.status() != 200 {
            bail!("MCP request returned an unexpected HTTP status");
        }
        let content_type = response
            .header("Content-Type")
            .and_then(|value| value.split(';').next())
            .unwrap_or("")
            .to_owned();
        let body = read_bounded(response.into_reader())?;
        let value: Value = match content_type.trim() {
            "application/json" => {
                serde_json::from_slice(&body).context("MCP HTTP response is not valid JSON")?
            }
            "text/event-stream" => parse_sse_response(&body, probe.next_id)?,
            _ => bail!("MCP HTTP response has an unsupported content type"),
        };
        Ok(value)
    }

    pub fn initialize(&mut self) -> anyhow::Result<()> {
        crate::mcp_session::McpSession::initialize(self)
    }

    /// Initialize a discovery session with explicit client capabilities.
    /// The reply is returned in memory; instruction prose is never journaled.
    pub fn initialize_with_capabilities(&mut self, capabilities: &Value) -> anyhow::Result<Value> {
        crate::mcp_session::McpSession::initialize_with_capabilities(self, capabilities)
    }

    pub fn list_tools(&mut self) -> anyhow::Result<Vec<String>> {
        crate::mcp_session::McpSession::list_tools(self)
    }

    /// The whole catalog, every page; see `mcp_client::page_catalog`.
    pub fn list_tools_catalog(&mut self) -> anyhow::Result<ToolCatalog> {
        crate::mcp_session::McpSession::list_tools_catalog(self)
    }

    pub fn call_tool(&mut self, tool: &str, arguments: &Value) -> anyhow::Result<ToolResponse> {
        crate::mcp_session::McpSession::call_tool(self, tool, arguments)
    }

    /// Raw JSON-RPC request for probes that inspect envelope structure
    /// (for example pagination cursors) rather than tool semantics.
    pub fn raw_request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        crate::mcp_session::McpSession::raw_request(self, method, params)
    }

    /// Issue a `tools/call` and answer any server→client request (for
    /// example `sampling/createMessage` or `elicitation/create`) through
    /// `respond`. On Streamable HTTP the server's sub-requests and the
    /// tool outcome can share the POST's SSE stream; the sub-requests are
    /// counted (bounded) and acknowledged, then the tool outcome is
    /// resolved from the same stream.
    pub fn call_tool_observing(
        &mut self,
        tool: &str,
        arguments: &Value,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        if self.stateless.is_some() {
            return crate::mcp_session::McpSession::resolve_tool_call(
                self,
                tool,
                arguments,
                respond,
                max_server_requests,
            );
        }
        let result = self.call_tool_observing_inner(tool, arguments, respond, max_server_requests);
        self.finish(result)
    }

    fn call_tool_observing_inner(
        &mut self,
        tool: &str,
        arguments: &Value,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}
        });
        let response = self.post(&message)?;
        if response.status() != 200 {
            bail!("MCP request returned an unexpected HTTP status");
        }
        let content_type = response
            .header("Content-Type")
            .and_then(|value| value.split(';').next())
            .unwrap_or("")
            .to_owned();
        match content_type.trim() {
            "application/json" => {
                let body = read_bounded(response.into_reader())?;
                let frame: Value =
                    serde_json::from_slice(&body).context("MCP HTTP response is not valid JSON")?;
                self.finish_observing_frames(&[frame], id, respond, max_server_requests)
            }
            // Answer sub-requests as events arrive: waiting for EOF can
            // deadlock a server that waits for the reply POST.
            "text/event-stream" => {
                self.observing_sse(response.into_reader(), id, respond, max_server_requests)
            }
            _ => bail!("MCP HTTP response has an unsupported content type"),
        }
    }

    fn finish_observing_frames(
        &self,
        frames: &[Value],
        id: u64,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        let mut server_requests = 0u64;
        for frame in frames {
            if let Some(response) = self.observe_frame(
                frame,
                id,
                respond,
                &mut server_requests,
                max_server_requests,
            )? {
                return Ok((response, server_requests));
            }
        }
        bail!("tools/call stream ended without the tool response")
    }

    fn observing_sse(
        &self,
        reader: impl Read,
        id: u64,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        let mut reader = BufReader::new(reader.take((MAX_RESPONSE_BYTES + 1) as u64));
        let mut bytes = 0;
        let mut server_requests = 0u64;
        let mut event = Vec::new();
        let mut line_start = 0;
        let mut after_cr = false;
        loop {
            if let Some(budget) = &self.budget {
                budget.check()?;
            }
            let buffered = reader.fill_buf().map_err(|error| {
                let failure = if error.kind() == std::io::ErrorKind::TimedOut {
                    TransportFailure::Timeout
                } else {
                    TransportFailure::Closed
                };
                anyhow::Error::new(error)
                    .context(failure)
                    .context("reading the MCP HTTP response")
            })?;
            if buffered.is_empty() {
                bail!("tools/call stream ended without the tool response");
            }
            // Dispatch at CR without waiting for more data. If the next
            // byte is LF, it belongs to the same line ending.
            let skip_lf = usize::from(after_cr && buffered[0] == b'\n');
            let buffered = &buffered[skip_lf..];
            let line_end = buffered
                .iter()
                .position(|byte| matches!(byte, b'\r' | b'\n'))
                .unwrap_or(buffered.len());
            let ending = buffered.get(line_end).copied();
            let consumed = skip_lf + line_end + usize::from(ending.is_some());
            bytes += consumed;
            if bytes > MAX_RESPONSE_BYTES {
                bail!("MCP HTTP response exceeded the size limit");
            }
            event.extend_from_slice(&buffered[..line_end]);
            reader.consume(consumed);
            after_cr = ending == Some(b'\r');
            if ending.is_none() {
                continue;
            }
            if event.len() != line_start {
                event.push(b'\n');
                line_start = event.len();
                continue;
            }
            for frame in sse_frames(&event)? {
                if let Some(response) = self.observe_frame(
                    &frame,
                    id,
                    respond,
                    &mut server_requests,
                    max_server_requests,
                )? {
                    return Ok((response, server_requests));
                }
            }
            event.clear();
            line_start = 0;
        }
    }

    fn observe_frame(
        &self,
        frame: &Value,
        id: u64,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        server_requests: &mut u64,
        max_server_requests: u64,
    ) -> anyhow::Result<Option<ToolResponse>> {
        let Some(object) = frame.as_object() else {
            return Ok(None);
        };
        let is_tool_response = object.get("id").and_then(Value::as_u64) == Some(id)
            && (object.contains_key("result") || object.contains_key("error"));
        if is_tool_response {
            return Ok(Some(crate::mcp_client::classify_tool_response(frame)?));
        }
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return Ok(None);
        };
        if method.starts_with("notifications/") {
            return Ok(None);
        }
        let Some(request_id) = object.get("id") else {
            return Ok(None);
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || !(request_id.is_string() || request_id.is_i64() || request_id.is_u64())
        {
            bail!("invalid MCP server sub-request");
        }
        *server_requests += 1;
        if *server_requests > max_server_requests {
            bail!("server issued more sub-requests than the declared bound");
        }
        let reply = match respond(method, object.get("params").unwrap_or(&Value::Null)) {
            Some(result) => json!({"jsonrpc": "2.0", "id": request_id, "result": result}),
            None => json!({
                "jsonrpc": "2.0", "id": request_id,
                "error": {"code": -32601, "message": "method unavailable"}
            }),
        };
        let response = self.post(&reply)?;
        if response.status() != 202 {
            bail!("MCP sub-request reply was not accepted");
        }
        Ok(None)
    }

    pub fn unsubscribe(&mut self, uri: &str) -> anyhow::Result<Value> {
        crate::mcp_session::McpSession::unsubscribe(self, uri)
    }

    /// Read a resource by URI.
    pub fn read_resource(&mut self, uri: &str) -> anyhow::Result<Value> {
        crate::mcp_session::McpSession::read_resource(self, uri)
    }

    /// Issue one `completion/complete` request for the completion probe.
    pub fn complete(
        &mut self,
        ref_type: &str,
        ref_uri: &str,
        argument_name: &str,
        argument_value: &str,
    ) -> anyhow::Result<Value> {
        crate::mcp_session::McpSession::complete(
            self,
            ref_type,
            ref_uri,
            argument_name,
            argument_value,
        )
    }

    /// Wait for the server's `notifications/resources/updated` carrying
    /// `uri` on the session's GET stream, up to `wait`. The subscription
    /// is issued by the caller. Servers that answer the GET with 405 (or
    /// any non-200) signal "no standalone stream", which counts as a
    /// missing notification.
    pub fn wait_for_resource_update(&mut self, uri: &str, wait: Duration) -> bool {
        let wait = match &self.budget {
            Some(budget) => match budget.timeout(wait) {
                Ok(wait) => wait,
                Err(_) => return false,
            },
            None => wait,
        };
        if self.stateless.is_some() {
            let Some(mut listening) = self.listening.take() else {
                return false;
            };
            let deadline = Instant::now() + wait;
            let id = listening.id;
            let uri = uri.to_owned();
            let (sender, updated) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                if listening.receive(deadline, |frame| {
                    crate::mcp_session::resource_updated(frame, &uri, Some(id)).then_some(true)
                }) {
                    let _ = sender.send(listening);
                }
            });
            self.listening = updated
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok();
            return self.listening.is_some();
        }
        let mut request = self
            .agent
            .get(&self.endpoint)
            .timeout(wait)
            .set("Accept", "text/event-stream");
        if let Some(session_id) = &self.session_id {
            request = request.set("Mcp-Session-Id", session_id);
        }
        // A transport-level failure counts as "no notification observed"
        // for the subscription contract.
        let Ok(request) = with_credentials(request) else {
            return false;
        };
        let response = match request.call() {
            Ok(response) => response,
            // Read timeout with no matching frame: no notification arrived.
            Err(error) if request_timed_out(&error) => return false,
            Err(_) => return false,
        };
        if response.status() != 200 {
            return false;
        }
        let body = match read_bounded(response.into_reader()) {
            Ok(body) => body,
            Err(_) => return false,
        };
        let Ok(frames) = sse_frames(&body) else {
            return false;
        };
        for frame in frames {
            let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
            let params = frame.get("params").cloned().unwrap_or(Value::Null);
            if method == "notifications/resources/updated"
                && params.get("uri").and_then(Value::as_str) == Some(uri)
            {
                return true;
            }
        }
        false
    }

    /// Issue a `tools/call` on its own connection, send
    /// `notifications/cancelled` for it, then classify how the server
    /// resolved the cancelled request.
    ///
    /// The call POST runs on a worker thread, on its own connection with
    /// `grace` as its timeout, so the cancellation can land while it is in
    /// flight. The classification follows what real production servers do
    /// (the reference gateway answers a cancelled request with the
    /// structured `-32800 Request cancelled` error): a `-32800` error means
    /// the server observed the cancellation, a full result means the server
    /// ignored it, any other error means the server answered the cancelled
    /// id without cancellation awareness, and no response within `grace`
    /// (a read timeout, or an SSE stream that ends without a frame for the
    /// id) counts as silence, which honors the cancellation.
    pub fn cancel_tool_call(
        &mut self,
        tool: &str,
        arguments: &Value,
        reason: &str,
        grace: Duration,
    ) -> anyhow::Result<CancellationOutcome> {
        let grace = match &self.budget {
            Some(budget) => {
                budget.acquire()?;
                budget.timeout(grace)?
            }
            None => grace,
        };
        let id = self.next_id;
        self.next_id += 1;
        if let Some(stateless) = self.stateless.clone() {
            // Closing the response stream is this revision's cancellation.
            let call_message = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": stateless.stamp(json!({"name": tool, "arguments": arguments}))
            });
            let started = Instant::now();
            let close_after = CANCEL_AFTER.min(grace);
            let cancelling = ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(close_after)
                .build();
            let closed = worker_call(
                cancelling.post(&self.endpoint).timeout(close_after),
                None,
                Some(&stateless),
                call_message,
                id,
            );
            let outcome = self.finish(closed)?;
            if outcome != CancellationOutcome::Honored {
                return Ok(outcome);
            }
            // The server has the rest of the window to act on the closed
            // stream; one that then stops answering did not survive it.
            std::thread::sleep(grace.saturating_sub(started.elapsed()));
            let alive = match crate::mcp_session::McpSession::ping(self) {
                Ok(reply) => reply.get("result").is_some_and(Value::is_object),
                Err(error)
                    if error
                        .downcast_ref::<crate::evaluation_budget::Exhausted>()
                        .is_some() =>
                {
                    return Err(error)
                }
                Err(_) => false,
            };
            return Ok(if alive {
                outcome
            } else {
                CancellationOutcome::Errored
            });
        }
        let (worker_agent, worker_endpoint, worker_session) = self.clone_for_request();
        let worker_budget = self.budget.clone();
        let call_message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}
        });
        let worker = std::thread::spawn(move || {
            let grace = match &worker_budget {
                Some(budget) => budget.timeout(grace)?,
                None => grace,
            };
            let result = worker_call(
                worker_agent.post(&worker_endpoint).timeout(grace),
                worker_session,
                None,
                call_message,
                id,
            );
            match worker_budget {
                Some(budget) => budget.finish(result),
                None => result,
            }
        });
        // Give the call a moment to reach the server before cancelling.
        std::thread::sleep(Duration::from_millis(50).min(grace));
        let notified = self.notify(
            "notifications/cancelled",
            json!({"requestId": id, "reason": reason}),
        );
        // Always join the owned request, even if notification delivery fails.
        let joined = match worker.join() {
            Ok(joined) => joined,
            Err(_) => Err(anyhow::anyhow!(
                "cancelled call worker terminated unexpectedly"
            )),
        };
        self.finish(notified.and(joined))
    }

    fn clone_for_request(&self) -> (ureq::Agent, String, Option<String>) {
        (
            self.agent.clone(),
            self.endpoint.clone(),
            self.session_id.clone(),
        )
    }

    fn notify(&mut self, method: &str, params: Value) -> anyhow::Result<()> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let response = self.post(&message)?;
        if response.status() != 202 {
            bail!("MCP notification returned an unexpected HTTP status");
        }
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let result = self.request_inner(method, params);
        self.finish(result)
    }

    fn request_inner(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let params = match &self.stateless {
            Some(stateless) => stateless.stamp(params),
            None => params,
        };
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self.post(&message)?;
        let status = response.status();
        let protocol_error = self.stateless.is_some() && matches!(status, 400 | 404);
        if status != 200 && !protocol_error {
            bail!("MCP request returned an unexpected HTTP status");
        }
        if let Some(session_id) = response
            .header("Mcp-Session-Id")
            .filter(|_| self.stateless.is_none())
        {
            if session_id.is_empty()
                || session_id.len() > 1024
                || !session_id.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
            {
                bail!("MCP session header is invalid");
            }
            if self
                .session_id
                .as_deref()
                .is_some_and(|current| current != session_id)
            {
                bail!("MCP server changed the session identifier");
            }
            self.session_id = Some(session_id.to_owned());
        }
        let content_type = response
            .header("Content-Type")
            .and_then(|value| value.split(';').next())
            .unwrap_or("")
            .to_owned();
        let mut value = if content_type.trim() == "text/event-stream" && self.empty_roots {
            self.discovery_sse(response.into_reader(), id)?
        } else {
            let body = read_bounded(response.into_reader())?;
            match content_type.trim() {
                "application/json" => {
                    serde_json::from_slice(&body).context("MCP HTTP response is not valid JSON")?
                }
                "text/event-stream" => parse_sse_response(&body, id)?,
                _ => bail!("MCP HTTP response has an unsupported content type"),
            }
        };
        validate_response(&value, id)?;
        if protocol_error
            && !value.get("error").is_some_and(|error| {
                error.get("code").and_then(Value::as_i64).is_some()
                    && error.get("message").and_then(Value::as_str).is_some()
            })
        {
            return Err(anyhow::Error::new(HttpStatus(status)));
        }
        if let Some(stateless) = self.stateless.as_mut().filter(|_| method == "tools/list") {
            stateless.learn_tools(&mut value);
        }
        Ok(value)
    }

    /// Answer roots requests as events arrive: waiting for EOF can deadlock
    /// a server that waits for our separate reply POST before sending its result.
    fn discovery_sse(&self, reader: impl Read, id: u64) -> anyhow::Result<Value> {
        let mut reader = BufReader::new(reader.take((MAX_RESPONSE_BYTES + 1) as u64));
        let mut bytes = 0;
        let mut roots_requests = 0;
        let mut event = String::new();
        loop {
            if let Some(budget) = &self.budget {
                budget.check()?;
            }
            let mut line = String::new();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                bail!("discovery stream ended without a response");
            }
            bytes += read;
            if bytes > MAX_RESPONSE_BYTES {
                bail!("discovery stream exceeded the size limit");
            }
            event.push_str(&line);
            if line != "\n" && line != "\r\n" {
                continue;
            }
            for frame in sse_frames(event.as_bytes())? {
                if frame.get("method").and_then(Value::as_str) == Some("roots/list")
                    && frame.get("id").is_some()
                {
                    if frame.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                        bail!("invalid roots request");
                    }
                    roots_requests += 1;
                    if roots_requests > crate::standard::MAX_SERVER_REQUESTS {
                        bail!("roots discovery request limit exceeded");
                    }
                    let reply = self.post(
                        &json!({"jsonrpc": "2.0", "id": frame["id"], "result": {"roots": []}}),
                    )?;
                    if reply.status() != 202 {
                        bail!("roots reply was not accepted");
                    }
                } else if frame.get("method").is_none()
                    && frame.get("id").and_then(Value::as_u64) == Some(id)
                {
                    return Ok(frame);
                }
            }
            event.clear();
        }
    }

    fn post(&self, message: &Value) -> anyhow::Result<ureq::Response> {
        let timeout = match &self.budget {
            Some(budget) => {
                if message.get("id").is_some() && message.get("method").is_some() {
                    budget.acquire()?;
                }
                // Keep the agent's existing per-operation timeouts when none
                // was requested; the whole request still ends at the run deadline.
                Some(
                    budget.timeout(
                        self.response_timeout
                            .unwrap_or(crate::evaluation_budget::MAX_DURATION),
                    )?,
                )
            }
            None => self.response_timeout,
        };
        let mut request = mcp_headers(
            self.agent.post(&self.endpoint),
            self.session_id.as_deref(),
            self.stateless.as_ref(),
            message,
        );
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        match with_credentials(request)?.send_json(message) {
            Ok(response) => Ok(response),
            // Without the handshake a protocol error arrives in the body of a 400 or 404.
            Err(ureq::Error::Status(400 | 404, response)) if self.stateless.is_some() => {
                Ok(response)
            }
            Err(ureq::Error::Status(status, _)) => Err(anyhow::Error::new(HttpStatus(status))),
            Err(other) => {
                let failure = if request_timed_out(&other) {
                    TransportFailure::Timeout
                } else {
                    TransportFailure::Closed
                };
                Err(anyhow::Error::new(failure)
                    .context(format!("MCP HTTP request failed: {other}")))
            }
        }
    }
}

/// The headers of one MCP POST: the handshake revision and its session, or
/// on a session without the handshake the request's revision, method and name.
fn mcp_headers(
    request: ureq::Request,
    session_id: Option<&str>,
    stateless: Option<&Stateless>,
    message: &Value,
) -> ureq::Request {
    let request = request
        .set("Accept", "application/json, text/event-stream")
        .set("Content-Type", "application/json");
    let Some(stateless) = stateless else {
        let request = request.set("MCP-Protocol-Version", PROTOCOL_VERSION);
        return match session_id {
            Some(session_id) => request.set("Mcp-Session-Id", session_id),
            None => request,
        };
    };
    let request = request.set("MCP-Protocol-Version", stateless.version());
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return request;
    };
    let request = request.set("Mcp-Method", method);
    let name = match method {
        "tools/call" | "prompts/get" => "name",
        "resources/read" => "uri",
        _ => return request,
    };
    let params = message.get("params").unwrap_or(&Value::Null);
    let request = match params.get(name).and_then(Value::as_str) {
        Some(name) => request.set("Mcp-Name", &header_value(name)),
        None => request,
    };
    if method != "tools/call" {
        return request;
    }
    stateless
        .mirrored_headers(params)
        .into_iter()
        .fold(request, |request, (name, value)| {
            request.set(&name, &header_value(&value))
        })
}

/// `value` as a header value: as it is when it is visible ASCII, otherwise
/// `=?base64?…?=` over its UTF-8 bytes.
fn header_value(value: &str) -> String {
    let plain = value
        .bytes()
        .all(|byte| byte == b' ' || byte == b'\t' || (0x21..=0x7e).contains(&byte))
        && value.trim_matches([' ', '\t']) == value
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    if plain {
        return value.to_owned();
    }
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::from("=?base64?");
    for chunk in value.as_bytes().chunks(3) {
        let group = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for position in 0..4 {
            if position <= chunk.len() {
                let index = (group >> (18 - 6 * position)) & 0x3f;
                encoded.push(char::from(ALPHABET[index as usize]));
            } else {
                encoded.push('=');
            }
        }
    }
    encoded.push_str("?=");
    encoded
}

const AUTHORIZATION_ENV: &str = "MCPEVAL_HTTP_AUTHORIZATION";
const HEADERS_ENV: &str = "MCPEVAL_HTTP_HEADERS";
const MAX_CREDENTIAL_BYTES: usize = 8192;
const MAX_CREDENTIAL_HEADERS: usize = 32;
/// Headers the client sets itself; `Authorization` has its own variable.
const MANAGED_HEADERS: [&str; 13] = [
    "accept",
    "authorization",
    "connection",
    "content-length",
    "content-type",
    "host",
    "last-event-id",
    "mcp-method",
    "mcp-name",
    "mcp-protocol-version",
    "mcp-session-id",
    "origin",
    "transfer-encoding",
];

/// Credentials sent with every request, read from the environment on each
/// use and never persisted or printed: `MCPEVAL_HTTP_AUTHORIZATION` as
/// `Authorization`, and `MCPEVAL_HTTP_HEADERS`, one `Name: value` per line.
pub(crate) fn credential_headers() -> anyhow::Result<Vec<(String, String)>> {
    let valid_value = |value: &str| {
        !value.is_empty()
            && value.len() <= MAX_CREDENTIAL_BYTES
            && !value.bytes().any(|byte| byte.is_ascii_control())
    };
    let mut headers = Vec::new();
    if let Ok(authorization) = std::env::var(AUTHORIZATION_ENV) {
        if !valid_value(&authorization) {
            bail!("HTTP authorization environment value is invalid");
        }
        headers.push(("Authorization".to_owned(), authorization));
    }
    let Ok(lines) = std::env::var(HEADERS_ENV) else {
        return Ok(headers);
    };
    for (index, line) in lines.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let parsed = line.split_once(':').and_then(|(name, value)| {
            let value = value.trim();
            let token = !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte));
            let lowered = name.to_ascii_lowercase();
            (token
                && valid_value(value)
                && !MANAGED_HEADERS.contains(&lowered.as_str())
                && !lowered.starts_with("mcp-param-"))
            .then(|| (name.to_owned(), value.to_owned()))
        });
        let Some(header) = parsed else {
            bail!(
                "{HEADERS_ENV} line {} must be `Name: value` with a header mcpeval does not set \
                 itself (use {AUTHORIZATION_ENV} for Authorization)",
                index + 1
            );
        };
        headers.push(header);
    }
    if headers.len() > MAX_CREDENTIAL_HEADERS {
        bail!("{HEADERS_ENV} names more than {MAX_CREDENTIAL_HEADERS} headers");
    }
    Ok(headers)
}

fn with_credentials(mut request: ureq::Request) -> anyhow::Result<ureq::Request> {
    for (name, value) in credential_headers()? {
        request = request.set(&name, &value);
    }
    Ok(request)
}

/// The status and `WWW-Authenticate` challenge a bare `initialize` POST
/// gets on a fresh session, sent with or without the credentials and with
/// an optional `Origin`. The body is read and discarded.
pub(crate) fn opening_status(
    endpoint: &str,
    allow_remote: bool,
    origin: Option<&str>,
    credentials: bool,
    stateless: bool,
    timeout: Duration,
) -> anyhow::Result<(u16, Option<String>)> {
    let endpoint = validate_endpoint(endpoint, allow_remote)?;
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(timeout)
        .build();
    let stateless = stateless.then(|| Stateless::new(&json!({})));
    let message = match &stateless {
        Some(stateless) => json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "server/discover",
            "params": stateless.stamp(json!({}))
        }),
        None => json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "mcpeval", "version": env!("CARGO_PKG_VERSION")}
            }
        }),
    };
    let mut request = mcp_headers(agent.post(&endpoint), None, stateless.as_ref(), &message);
    if let Some(origin) = origin {
        request = request.set("Origin", origin);
    }
    if credentials {
        request = with_credentials(request)?;
    }
    let response = match request.send_json(message) {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(error) => bail!("MCP HTTP request failed: {error}"),
    };
    let status = response.status();
    let challenge = response.header("WWW-Authenticate").map(str::to_owned);
    let _ = read_bounded(response.into_reader());
    Ok((status, challenge))
}

/// Whether `challenge` holds a `Bearer` challenge, and the
/// `resource_metadata` URL it names, if any.
pub(crate) fn bearer_challenge(challenge: &str) -> (bool, Option<String>) {
    let bearer = challenge.split(',').any(|part| {
        let part = part.trim_start();
        part.len() >= 6
            && part.as_bytes()[..6].eq_ignore_ascii_case(b"bearer")
            && part[6..].chars().next().is_none_or(char::is_whitespace)
    });
    let lower = challenge.to_ascii_lowercase();
    let metadata = lower.find("resource_metadata=").and_then(|start| {
        let value = &challenge[start + "resource_metadata=".len()..];
        let value = match value.strip_prefix('"') {
            Some(quoted) => &quoted[..quoted.find('"')?],
            None => value.split([',', ' ']).next()?,
        };
        (!value.is_empty()).then(|| value.to_owned())
    });
    (bearer, metadata)
}

/// Whether OAuth protected resource metadata (RFC 9728) for `endpoint`
/// names it as the resource and lists only usable authorization servers.
/// Tried in order: the challenge's `resource_metadata` URL when it shares
/// the endpoint's origin, the well-known URL for the endpoint's path, then
/// the one for its origin, which may name the origin as the resource. Each
/// request is reserved from `budget` and bounded by its deadline.
pub(crate) fn has_resource_metadata(
    endpoint: &str,
    metadata: Option<&str>,
    timeout: Duration,
    budget: &crate::evaluation_budget::Budget,
) -> bool {
    let Ok(base) = url::Url::parse(endpoint) else {
        return false;
    };
    let mut origin = base.clone();
    origin.set_path("/");
    origin.set_query(None);
    let mut candidates: Vec<(url::Url, Vec<&url::Url>)> = Vec::new();
    if let Some(url) = metadata
        .and_then(|metadata| base.join(metadata).ok())
        .filter(|url| url.origin() == base.origin())
    {
        candidates.push((url, vec![&base]));
    }
    let path = base.path().trim_end_matches('/');
    for (suffix, resources) in [(path, vec![&base]), ("", vec![&base, &origin])] {
        let mut url = base.clone();
        url.set_path(&format!("/.well-known/oauth-protected-resource{suffix}"));
        url.set_query(None);
        if !candidates.iter().any(|(candidate, _)| candidate == &url) {
            candidates.push((url, resources));
        }
    }
    candidates.iter().any(|(url, resources)| {
        let Ok(timeout) = budget.acquire().and_then(|()| budget.timeout(timeout)) else {
            return false;
        };
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(timeout)
            .build();
        let Ok(response) = agent
            .get(url.as_str())
            .set("Accept", "application/json")
            .call()
        else {
            return false;
        };
        read_bounded(response.into_reader())
            .ok()
            .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
            .is_some_and(|document| resource_metadata_names(&document, resources))
    })
}

/// RFC 9728 metadata whose `resource` is one of `resources` and whose
/// `authorization_servers` are all absolute `https` URLs, or `http` on
/// loopback, with at least one listed.
fn resource_metadata_names(document: &Value, resources: &[&url::Url]) -> bool {
    let same = |left: &url::Url, right: &url::Url| {
        left.scheme() == right.scheme()
            && left.host() == right.host()
            && left.port_or_known_default() == right.port_or_known_default()
            && left.path().trim_end_matches('/') == right.path().trim_end_matches('/')
            && left.query() == right.query()
    };
    let resource = document
        .get("resource")
        .and_then(Value::as_str)
        .and_then(|resource| url::Url::parse(resource).ok())
        .is_some_and(|resource| resources.iter().any(|expected| same(&resource, expected)));
    let servers = document
        .get("authorization_servers")
        .and_then(Value::as_array)
        .is_some_and(|servers| {
            !servers.is_empty()
                && servers.iter().all(|server| {
                    server
                        .as_str()
                        .and_then(|server| url::Url::parse(server).ok())
                        .is_some_and(|server| match (server.scheme(), server.host()) {
                            ("https", Some(_)) => true,
                            ("http", Some(host)) => crate::loopback::is_loopback_host(&host),
                            _ => false,
                        })
                })
        });
    resource && servers
}

/// Whether `endpoint` names a loopback host.
pub(crate) fn is_loopback_endpoint(endpoint: &str) -> bool {
    url::Url::parse(endpoint)
        .ok()
        .and_then(|parsed| {
            parsed
                .host()
                .map(|host| crate::loopback::is_loopback_host(&host))
        })
        .unwrap_or(false)
}

pub(crate) fn validate_endpoint(endpoint: &str, allow_remote: bool) -> anyhow::Result<String> {
    let parsed = url::Url::parse(endpoint).context("HTTP endpoint is invalid")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        bail!("HTTP endpoint must be a credential-free HTTP(S) URL without query or fragment");
    }
    let host = parsed.host().context("HTTP endpoint is missing a host")?;
    let loopback = crate::loopback::is_loopback_host(&host);
    if !loopback && !allow_remote {
        bail!("remote HTTP endpoints require --allow-remote-http");
    }
    if !loopback && parsed.scheme() != "https" {
        bail!("remote HTTP endpoints require HTTPS");
    }
    Ok(parsed.into())
}

fn read_bounded(mut reader: impl Read) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    reader
        .by_ref()
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|error| {
            let failure = if error.kind() == std::io::ErrorKind::TimedOut {
                TransportFailure::Timeout
            } else {
                TransportFailure::Closed
            };
            anyhow::Error::new(error)
                .context(failure)
                .context("reading the MCP HTTP response")
        })?;
    if body.len() > MAX_RESPONSE_BYTES {
        bail!("MCP HTTP response exceeded the size limit");
    }
    Ok(body)
}

fn parse_sse_response(body: &[u8], expected_id: u64) -> anyhow::Result<Value> {
    find_sse_response(body, expected_id)?
        .context("MCP SSE stream ended without the matching response")
}

/// Scan an SSE body for the frame carrying `expected_id`; `None` means the
/// stream ended without one.
fn find_sse_response(body: &[u8], expected_id: u64) -> anyhow::Result<Option<Value>> {
    let text = std::str::from_utf8(body)
        .context("MCP SSE response is not UTF-8")?
        .replace("\r\n", "\n");
    for event in text.split("\n\n") {
        let data = event
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(&data).context("MCP SSE data is not valid JSON")?;
        if value.get("id").and_then(Value::as_u64) == Some(expected_id) {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

/// ureq surfaces its overall request timeout as a transport error whose
/// source is an `io::Error` of kind `TimedOut` (WouldBlock is normalized).
fn request_timed_out(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Transport(transport) => std::error::Error::source(transport)
            .and_then(|source| source.downcast_ref::<std::io::Error>())
            .is_some_and(|io| io.kind() == std::io::ErrorKind::TimedOut),
        ureq::Error::Status(..) => false,
    }
}

fn read_timed_out(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::TimedOut)
}

/// Run the in-flight call on a dedicated connection and classify the
/// server's resolution of a cancelled request. The timeouts of `request`
/// bound the wait: a cancelled call that is never answered within them, or an SSE
/// stream that ends without a frame for the id, is silence and honors the
/// cancellation. A transport failure before any response, or a non-200
/// status, is an error, mirroring the stdio client's closed-stdout case.
fn worker_call(
    request: ureq::Request,
    session_id: Option<String>,
    stateless: Option<&Stateless>,
    message: Value,
    id: u64,
) -> anyhow::Result<CancellationOutcome> {
    let request = mcp_headers(request, session_id.as_deref(), stateless, &message);
    let response = match with_credentials(request)?.send_json(message) {
        Ok(response) => response,
        Err(error) if error.kind() == ureq::ErrorKind::Io && request_timed_out(&error) => {
            return Ok(CancellationOutcome::Honored)
        }
        Err(error) => bail!("cancelled call POST failed: {error}"),
    };
    if response.status() != 200 {
        bail!("cancelled call returned an unexpected HTTP status");
    }
    let content_type = response
        .header("Content-Type")
        .and_then(|value| value.split(';').next())
        .unwrap_or("")
        .to_owned();
    let body = match read_bounded(response.into_reader()) {
        Ok(body) => body,
        Err(error) if read_timed_out(&error) => return Ok(CancellationOutcome::Honored),
        Err(error) => return Err(error),
    };
    let value: Value = match content_type.trim() {
        "application/json" => {
            serde_json::from_slice(&body).context("cancelled call response is not valid JSON")?
        }
        "text/event-stream" => match find_sse_response(&body, id)? {
            Some(value) => value,
            None => return Ok(CancellationOutcome::Honored),
        },
        _ => bail!("cancelled call response has an unsupported content type"),
    };
    validate_response(&value, id)?;
    if let Some(error) = value.get("error") {
        let code = error.get("code").and_then(Value::as_i64);
        // -32800 "Request cancelled" is the structured cancellation
        // acknowledgement used by production servers.
        if code == Some(-32800) {
            return Ok(CancellationOutcome::Honored);
        }
        return Ok(CancellationOutcome::Errored);
    }
    if value.get("result").is_some() {
        return Ok(match crate::mcp_client::classify_tool_response(&value)? {
            ToolResponse::Success(_) => CancellationOutcome::Ignored,
            ToolResponse::Error { .. } => CancellationOutcome::Errored,
        });
    }
    bail!("cancelled call response is neither a result nor an error")
}

/// Split an SSE body into its data frames, parsed as JSON. Unparseable
/// and empty frames are skipped.
fn sse_frames(body: &[u8]) -> anyhow::Result<Vec<Value>> {
    let text = std::str::from_utf8(body)
        .context("MCP SSE response is not UTF-8")?
        .replace("\r\n", "\n");
    let mut frames = Vec::new();
    for event in text.split("\n\n") {
        let data = event
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(&data).context("MCP SSE data is not valid JSON")?;
        frames.push(value);
    }
    Ok(frames)
}

fn validate_response(value: &Value, id: u64) -> anyhow::Result<()> {
    let object = value.as_object().context("MCP response is not an object")?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || object.get("id").and_then(Value::as_u64) != Some(id)
        || object.contains_key("result") == object.contains_key("error")
    {
        bail!("MCP HTTP response is invalid");
    }
    Ok(())
}

impl crate::mcp_session::McpSession for HttpMcpClient {
    fn capabilities(&self) -> Option<Value> {
        self.capabilities()
    }

    fn set_response_timeout(&mut self, timeout: Option<Duration>) {
        self.set_response_timeout(timeout);
    }

    fn set_evaluation_budget(&mut self, budget: crate::evaluation_budget::Budget) {
        self.set_evaluation_budget(budget);
    }

    fn request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.request(method, params)
    }

    fn notify(&mut self, method: &str, params: Value) -> anyhow::Result<()> {
        self.notify(method, params)
    }

    fn capabilities_slot(&mut self) -> &mut Option<Value> {
        &mut self.capabilities
    }

    fn protocol_version_slot(&mut self) -> &mut Option<String> {
        &mut self.protocol_version
    }

    fn empty_roots_slot(&mut self) -> &mut bool {
        &mut self.empty_roots
    }

    fn stateless_slot(&mut self) -> &mut Option<Stateless> {
        &mut self.stateless
    }

    fn known_stateless_slot(&mut self) -> &mut Option<Arc<AtomicBool>> {
        &mut self.known_stateless
    }

    fn listen(&mut self, uri: &str, wait: Duration) -> anyhow::Result<bool> {
        self.listen(uri, wait)
    }

    fn stop_listening(&mut self) -> anyhow::Result<()> {
        // Closing the stream ends the subscription.
        self.listening = None;
        Ok(())
    }

    fn initialize_raw(&mut self, protocol_version: &str) -> anyhow::Result<Value> {
        self.initialize_raw(protocol_version)
    }

    fn cancel_tool_call(
        &mut self,
        tool: &str,
        arguments: &Value,
        reason: &str,
        grace: Duration,
    ) -> anyhow::Result<crate::mcp_client::CancellationOutcome> {
        self.cancel_tool_call(tool, arguments, reason, grace)
    }

    fn call_tool_observing(
        &mut self,
        tool: &str,
        arguments: &Value,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        self.call_tool_observing(tool, arguments, respond, max_server_requests)
    }

    fn wait_for_resource_update(&mut self, uri: &str, wait: Duration) -> bool {
        self.wait_for_resource_update(uri, wait)
    }
}

#[cfg(test)]
mod challenge_tests {
    use super::{bearer_challenge, has_resource_metadata};

    #[test]
    fn resource_metadata_requests_are_reserved_from_the_evaluation_budget() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let spent = crate::evaluation_budget::Budget::new(std::time::Duration::from_secs(10), 0);
        assert!(!has_resource_metadata(
            &endpoint,
            Some("/m"),
            std::time::Duration::from_millis(200),
            &spent
        ));
        assert!(
            listener.accept().is_err(),
            "a metadata request ran past the request budget"
        );
    }

    #[test]
    fn a_bearer_challenge_and_its_metadata_url_are_read_from_any_position() {
        assert_eq!(
            bearer_challenge(r#"Bearer resource_metadata="https://a.test/m", scope="x""#),
            (true, Some("https://a.test/m".to_owned()))
        );
        assert_eq!(
            bearer_challenge(r#"Basic realm="r", bearer RESOURCE_METADATA=/m"#),
            (true, Some("/m".to_owned()))
        );
        assert_eq!(bearer_challenge("Bearer"), (true, None));
        assert_eq!(bearer_challenge("Bearerish realm=x"), (false, None));
        assert_eq!(bearer_challenge(r#"Basic realm="r""#), (false, None));
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Instant;

    fn request(stream: &TcpStream) -> Value {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[test]
    fn cancellation_notification_failure_still_joins_the_call_worker() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut call, _) = listener.accept().unwrap();
            let message = request(&call);
            let (mut notification, _) = listener.accept().unwrap();
            assert_eq!(request(&notification)["method"], "notifications/cancelled");
            notification
                .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            drop(notification);
            std::thread::sleep(Duration::from_millis(250));
            let body = json!({"jsonrpc":"2.0", "id":message["id"], "result":{}}).to_string();
            write!(call, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let mut client = HttpMcpClient::connect(&endpoint, false).unwrap();
        let started = Instant::now();
        let result = client.cancel_tool_call("ok", &json!({}), "test", Duration::from_secs(2));
        let elapsed = started.elapsed();
        server.join().unwrap();
        assert!(result.is_err());
        assert!(
            elapsed >= Duration::from_millis(250),
            "the call worker was detached on notification failure"
        );
    }

    #[test]
    fn evaluation_budget_bounds_slow_http_response_bodies() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let message = request(&stream);
            let body = json!({"jsonrpc":"2.0", "id":message["id"], "result":{}}).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            for byte in body.bytes() {
                if stream.write_all(&[byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        let mut client = HttpMcpClient::connect(&endpoint, false).unwrap();
        client.set_evaluation_budget(crate::evaluation_budget::Budget::new(
            Duration::from_millis(200),
            10,
        ));
        let started = Instant::now();
        let result = client.raw_request("ping", json!({}));
        let elapsed = started.elapsed();
        worker.join().unwrap();
        assert!(result
            .unwrap_err()
            .downcast_ref::<crate::evaluation_budget::Exhausted>()
            .is_some());
        assert!(
            elapsed < Duration::from_millis(800),
            "a trickling response extended the evaluation deadline: {elapsed:?}"
        );
    }

    #[test]
    fn evaluation_budget_exhaustion_on_later_http_catalog_page_is_not_partial_success() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for page in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let message = request(&stream);
                let body = json!({"jsonrpc":"2.0", "id":message["id"], "result":{
                    "tools":[{"name":format!("tool{page}"),"inputSchema":{"type":"object"}}],
                    "nextCursor":format!("cursor{page}")
                }})
                .to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut client = HttpMcpClient::connect(&endpoint, false).unwrap();
        client.set_evaluation_budget(crate::evaluation_budget::Budget::new(
            Duration::from_secs(10),
            2,
        ));
        let result = client.list_tools_catalog();
        worker.join().unwrap();
        assert!(result
            .unwrap_err()
            .downcast_ref::<crate::evaluation_budget::Exhausted>()
            .is_some());
    }
}
