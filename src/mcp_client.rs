use std::io::{BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use serde_json::{json, Value};

use crate::mcp_session::Stateless;
use crate::privacy;
use crate::stdio::{cancellation_pair, CancelHandle, CancellableReader, CancellableWriter};

// Generous by design: cold CI runners (first python spawn, antivirus
// scans) can exceed a few seconds before the first response. A genuinely
// hung server still fails; it just takes longer to be declared dead.
// The HTTP transport's five-second network timeouts are separate and
// deliberately stay tight — they bound network I/O, not process startup.
// A manifest's `timeout_ms` replaces both.
pub const DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_QUEUED_FRAMES: usize = 16;
const MAX_NOTIFICATIONS: usize = 128;

struct IoPump {
    thread: JoinHandle<()>,
    cancel: CancelHandle,
}

type WriteRequest = (Vec<u8>, Sender<std::io::Result<()>>);

/// A transport failure: the server stopped answering or went away. Both
/// clients put it in the error chain so probes can tell a lost server
/// from a protocol defect without matching message text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportFailure {
    /// No response within the response timeout.
    Timeout,
    /// The server closed the stream or the connection, or was unreachable.
    Closed,
}

impl std::fmt::Display for TransportFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Timeout => "MCP response timed out",
            Self::Closed => "MCP server closed the connection",
        })
    }
}

impl std::error::Error for TransportFailure {}

impl TransportFailure {
    /// The transport failure in `error`, as its root or as a context layer.
    pub fn of(error: &anyhow::Error) -> Option<Self> {
        error.downcast_ref::<Self>().copied()
    }
}

fn closed_stdout() -> anyhow::Error {
    anyhow::Error::new(TransportFailure::Closed).context("MCP server closed stdout")
}

#[derive(Debug)]
pub enum ToolResponse {
    Success(Value),
    Error { code: i64, payload: Value },
}

#[derive(Debug)]
pub struct ToolDefinition {
    pub name: String,
    pub input_schema: Value,
    /// Encoded size of the complete `tools/list` entry for this tool
    /// (name, description, schema, annotations). Measured in memory only.
    pub entry_bytes: usize,
    /// Characters in the tool's description; the text itself is never kept.
    pub description_chars: usize,
    /// Sorted, distinct hashes of the description's lowercased words, for
    /// comparing descriptions without keeping them. In memory only.
    pub description_words: Vec<u64>,
    /// Hidden characters, model directives, and identifiers in the entry's
    /// text. In memory only.
    pub text_scan: crate::description_scan::TextScan,
    /// The tool's declared `outputSchema`, when present. Structural
    /// metadata only; never persisted.
    pub output_schema: Option<Value>,
    /// The `readOnlyHint` and `destructiveHint` tool annotations, when
    /// declared as booleans. Structural metadata only; never persisted.
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
}

impl ToolDefinition {
    pub fn declared_output_schema(&self) -> Option<&Value> {
        self.output_schema.as_ref()
    }
}

/// A boolean hint from a `tools/list` entry's `annotations` object.
pub(crate) fn annotation_hint(entry: &Value, hint: &str) -> Option<bool> {
    entry.get("annotations")?.get(hint)?.as_bool()
}

/// Parse one `tools/list` entry. Shared by both transports and the
/// standard battery's paged listing.
pub(crate) fn tool_definition(tool: &Value) -> anyhow::Result<ToolDefinition> {
    let name = tool
        .get("name")
        .and_then(Value::as_str)
        .context("tool entry is missing a name")?;
    if !privacy::valid_tool(name) {
        bail!("tool entry has an invalid name");
    }
    let input_schema = tool
        .get("inputSchema")
        .cloned()
        .context("tool entry is missing inputSchema")?;
    if !input_schema.is_object() {
        bail!("tool inputSchema is not an object");
    }
    let description = tool
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Ok(ToolDefinition {
        name: name.to_owned(),
        input_schema,
        entry_bytes: serde_json::to_vec(tool)?.len(),
        description_chars: description.chars().count(),
        description_words: word_hashes(description),
        text_scan: crate::description_scan::TextScan::of(tool),
        output_schema: tool
            .get("outputSchema")
            .filter(|schema| schema.is_object())
            .cloned(),
        read_only_hint: annotation_hint(tool, "readOnlyHint"),
        destructive_hint: annotation_hint(tool, "destructiveHint"),
    })
}

/// Sorted, distinct hashes of the lowercased alphanumeric words of `text`.
fn word_hashes(text: &str) -> Vec<u64> {
    use std::hash::{Hash, Hasher};
    let mut hashes: Vec<u64> = text
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut hasher = std::hash::DefaultHasher::new();
            word.to_lowercase().hash(&mut hasher);
            hasher.finish()
        })
        .collect();
    hashes.sort_unstable();
    hashes.dedup();
    hashes
}

/// Maximum `tools/list` pages followed during catalog discovery.
pub const MAX_TOOL_PAGES: usize = 20;

/// Every distinct tool in a complete catalog, each name once (the first
/// listing wins). Failed pages and a continuation beyond [`MAX_TOOL_PAGES`]
/// are errors. `encoded_bytes` sizes the catalog as one compact tools array.
pub(crate) fn page_catalog(
    request: impl FnMut(Value) -> anyhow::Result<Value>,
) -> anyhow::Result<ToolCatalog> {
    let discovery = discover_catalog(request)?;
    match discovery.incomplete {
        Some(error) => Err(error),
        None => Ok(discovery.catalog),
    }
}

/// Retain a partial catalog only so the pagination probe can diagnose a
/// broken later page. Consumers must not evaluate this prefix as complete.
pub(crate) struct CatalogDiscovery {
    pub catalog: ToolCatalog,
    pub incomplete: Option<anyhow::Error>,
}

pub(crate) fn discover_catalog(
    mut request: impl FnMut(Value) -> anyhow::Result<Value>,
) -> anyhow::Result<CatalogDiscovery> {
    let mut entries: Vec<Value> = Vec::new();
    let mut tools: Vec<ToolDefinition> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut incomplete = None;
    for page in 0..MAX_TOOL_PAGES {
        let params = match &cursor {
            Some(cursor) => json!({"cursor": cursor}),
            None => json!({}),
        };
        let (listed, next) = match request(params).and_then(|response| parse_page(&response)) {
            Ok(listed) => listed,
            Err(error) if page == 0 => return Err(error),
            Err(error)
                if error
                    .downcast_ref::<crate::evaluation_budget::Exhausted>()
                    .is_some() =>
            {
                return Err(error)
            }
            Err(error) => {
                incomplete = Some(error);
                break;
            }
        };
        for (entry, tool) in listed {
            if !tools.iter().any(|seen| seen.name == tool.name) {
                entries.push(entry);
                tools.push(tool);
            }
        }
        cursor = next;
        if cursor.is_none() {
            break;
        }
    }
    if incomplete.is_none() && cursor.is_some() {
        incomplete = Some(anyhow::anyhow!("tools/list exceeded catalog page limit"));
    }
    Ok(CatalogDiscovery {
        catalog: ToolCatalog {
            encoded_bytes: serde_json::to_vec(&entries)?.len(),
            tools,
        },
        incomplete,
    })
}

/// One `tools/list` page: each raw entry with its parsed definition, and
/// the next cursor.
type Page = (Vec<(Value, ToolDefinition)>, Option<String>);

fn parse_page(response: &Value) -> anyhow::Result<Page> {
    let result = response
        .get("result")
        .context("tools/list returned an error")?;
    let listed = result
        .get("tools")
        .and_then(Value::as_array)
        .context("tools/list response is missing tools")?
        .iter()
        .map(|entry| Ok((entry.clone(), tool_definition(entry)?)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let next = result
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned);
    Ok((listed, next))
}

#[derive(Debug)]
pub struct ToolCatalog {
    pub tools: Vec<ToolDefinition>,
    pub encoded_bytes: usize,
}

/// How a server resolved a cancelled request id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancellationOutcome {
    /// The request id was never resolved, or the server answered with the
    /// structured "Request cancelled" error (-32800). Silence does not prove
    /// that the server stopped processing the request.
    Honored,
    /// The server completed the work and returned the full result as if
    /// the cancellation had never been sent.
    Ignored,
    /// The server answered the cancelled request with an error that shows
    /// no cancellation awareness.
    Errored,
}

impl CancellationOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Honored => "no-result",
            Self::Ignored => "completed",
            Self::Errored => "error",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "no-result" => Some(Self::Honored),
            "completed" => Some(Self::Ignored),
            "error" => Some(Self::Errored),
            _ => None,
        }
    }
}

pub struct McpClient {
    child: Child,
    writes: Option<SyncSender<WriteRequest>>,
    pumps: Vec<IoPump>,
    failed: bool,
    lines: Receiver<std::io::Result<Vec<u8>>>,
    next_id: u64,
    response_timeout: Duration,
    budget: Option<crate::evaluation_budget::Budget>,
    /// Requests given up on at their timeout. A late response to one of
    /// them is discarded instead of being mistaken for a misrouted reply.
    abandoned: std::collections::HashSet<u64>,
    /// The server's advertised capabilities from `initialize`.
    capabilities: Option<Value>,
    /// The protocol version the server answered the handshake with.
    protocol_version: Option<String>,
    /// Discovery profiles expose an empty roots list, never host paths.
    empty_roots: bool,
    stateless: Option<Stateless>,
    known_stateless: Option<Arc<AtomicBool>>,
    /// The open `subscriptions/listen` request.
    listening: Option<u64>,
    /// Server notifications observed while waiting for request responses;
    /// `wait_for_resource_update` drains this buffer first so a
    /// notification that raced ahead of an interleaved response is never
    /// lost.
    notifications: Vec<(Value, usize)>,
    notification_bytes: usize,
}

impl McpClient {
    pub fn capabilities(&self) -> Option<Value> {
        self.capabilities.clone()
    }
    pub fn spawn(command: &[String]) -> anyhow::Result<Self> {
        Self::spawn_in(command, &[], None)
    }

    /// Spawn `command` with `env` added to its environment, inside `sandbox`
    /// when one is given.
    pub(crate) fn spawn_in(
        command: &[String],
        env: &[(String, String)],
        sandbox: Option<&crate::sandbox::Sandbox>,
    ) -> anyhow::Result<Self> {
        let (program, args) = command
            .split_first()
            .ok_or_else(|| anyhow::anyhow!("server command must not be empty"))?;
        let mut process = match sandbox {
            Some(sandbox) => sandbox.command(program, args),
            None => {
                let mut process = Command::new(program);
                process.args(args);
                process
            }
        };
        let child = process
            .envs(env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("spawning MCP server {program}"))?;
        let (sender, lines) = mpsc::sync_channel(MAX_QUEUED_FRAMES);
        let (writes, requests) = mpsc::sync_channel::<WriteRequest>(1);
        // Own the child before fallible setup so every failure runs Drop.
        let mut client = Self {
            child,
            writes: Some(writes),
            pumps: Vec::new(),
            failed: false,
            lines,
            next_id: 1,
            response_timeout: DEFAULT_RESPONSE_TIMEOUT,
            budget: None,
            abandoned: std::collections::HashSet::new(),
            capabilities: None,
            protocol_version: None,
            empty_roots: false,
            stateless: None,
            known_stateless: None,
            listening: None,
            notifications: Vec::new(),
            notification_bytes: 0,
        };
        let stdin = client
            .child
            .stdin
            .take()
            .context("opening MCP server stdin")?;
        let stdout = client
            .child
            .stdout
            .take()
            .context("opening MCP server stdout")?;
        let (cancel, cancellation) = cancellation_pair()?;
        let mut writer = CancellableWriter::new(stdin, cancellation)?;
        let thread = thread::Builder::new()
            .name("mcp-stdin".into())
            .spawn(move || {
                for (frame, reply) in requests {
                    let result = writer.write_all(&frame).and_then(|()| writer.flush());
                    let failed = result.is_err();
                    let _ = reply.send(result);
                    if failed {
                        break;
                    }
                }
            })?;
        client.pumps.push(IoPump { thread, cancel });
        let (cancel, cancellation) = cancellation_pair()?;
        let thread = thread::Builder::new()
            .name("mcp-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(CancellableReader::new(stdout, cancellation));
                loop {
                    match crate::frame::read_line(&mut reader) {
                        Ok(None) => break,
                        Ok(Some(line)) => {
                            // Overflow closes the transport; never block shutdown or grow the queue.
                            if sender.try_send(Ok(line)).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = sender.try_send(Err(error));
                            break;
                        }
                    }
                }
            })?;
        client.pumps.push(IoPump { thread, cancel });
        Ok(client)
    }

    /// The protocol version the server answered `initialize` with.
    pub fn protocol_version(&self) -> Option<String> {
        self.protocol_version.clone()
    }

    /// How long a request waits for its response; `None` restores
    /// [`DEFAULT_RESPONSE_TIMEOUT`].
    pub fn set_response_timeout(&mut self, timeout: Option<Duration>) {
        self.response_timeout = timeout.unwrap_or(DEFAULT_RESPONSE_TIMEOUT);
    }

    pub(crate) fn set_evaluation_budget(&mut self, budget: crate::evaluation_budget::Budget) {
        self.budget = Some(budget);
    }

    fn deadline(&self, timeout: Duration) -> anyhow::Result<Instant> {
        match &self.budget {
            Some(budget) => budget.deadline(timeout),
            None => Ok(Instant::now() + timeout),
        }
    }

    /// Run one full `initialize` handshake with the given protocol version
    /// and return the server's reply verbatim. Used by the
    /// protocol-negotiation probe to observe version selection directly;
    /// unlike `initialize` it neither sends `notifications/initialized`
    /// nor records capabilities, so it can run repeatedly against a
    /// server that expects a fresh handshake each time.
    pub fn initialize_raw(&mut self, protocol_version: &str) -> anyhow::Result<Value> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": protocol_version,
                "capabilities": {},
                "clientInfo": {"name": "mcpeval", "version": env!("CARGO_PKG_VERSION")}
            }),
        )
    }

    /// Issue a `tools/call` and answer any server→client request (for
    /// example `sampling/createMessage` or `elicitation/create`) through
    /// `respond`. Returns the tool outcome and how many server→client
    /// requests arrived. Unparseable and notification frames are skipped;
    /// the session is sequential, so a mismatched id fails fast.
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
        self.call_tool_observing_inner(tool, arguments, respond, max_server_requests, false)
    }

    /// A size-bound probe has one outstanding request and may receive a
    /// null-id parse/invalid-request rejection before the server can read its id.
    /// Ordinary calls retain strict request-id matching.
    pub fn call_tool_allowing_frame_rejection(
        &mut self,
        tool: &str,
        arguments: &Value,
    ) -> anyhow::Result<ToolResponse> {
        self.call_tool_observing_inner(
            tool,
            arguments,
            &mut |_, _| None,
            crate::standard::MAX_SERVER_REQUESTS,
            true,
        )
        .map(|(response, _)| response)
    }

    fn call_tool_observing_inner(
        &mut self,
        tool: &str,
        arguments: &Value,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
        allow_frame_rejection: bool,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        let id = self.next_id;
        self.next_id += 1;
        let params = self.stamped(json!({"name": tool, "arguments": arguments}));
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": params
        }))?;
        let mut server_requests = 0u64;
        let deadline = self.deadline(self.response_timeout)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(self.abandon(id));
            }
            let raw = match self.lines.recv_timeout(remaining) {
                Ok(Ok(raw)) => raw,
                Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(closed_stdout())
                }
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(self.abandon(id)),
            };
            let frame: Value = match serde_json::from_slice(&raw) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let Some(object) = frame.as_object() else {
                continue;
            };
            let is_response = object.contains_key("id")
                && (object.contains_key("result") || object.contains_key("error"));
            if is_response {
                if self.is_abandoned_reply(object) {
                    continue;
                }
                let frame_rejection = allow_frame_rejection
                    && object.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
                    && object.get("id").is_some_and(Value::is_null)
                    && !object.contains_key("result")
                    && matches!(
                        object
                            .get("error")
                            .and_then(|e| e.get("code"))
                            .and_then(Value::as_i64),
                        Some(-32600 | -32700)
                    )
                    && object
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .is_some();
                if object.get("id").and_then(Value::as_u64) != Some(id) && !frame_rejection {
                    bail!("MCP response id does not match request");
                }
                let response = classify_tool_response(&frame)?;
                return Ok((response, server_requests));
            }
            // Server→client request: answer it through the observer and
            // bound the flood.
            let Some(method) = object.get("method").and_then(Value::as_str) else {
                continue;
            };
            if method.starts_with("notifications/") {
                continue;
            }
            let Some(request_id) = object.get("id") else {
                continue;
            };
            server_requests += 1;
            if server_requests > max_server_requests {
                bail!("server issued more sub-requests than the declared bound");
            }
            let reply = respond(method, object.get("params").unwrap_or(&Value::Null));
            let reply = match reply {
                Some(result) => json!({"jsonrpc": "2.0", "id": request_id, "result": result}),
                None => json!({"jsonrpc": "2.0", "id": request_id,
                    "error": {"code": -32601, "message": "method unavailable"}}),
            };
            self.write(&reply)?;
        }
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

    /// The whole catalog, every page; see [`page_catalog`].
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

    /// Issue a `tools/call` and immediately cancel it, then classify how
    /// the server resolved the cancelled request id within the grace
    /// window. The probe contract: a cancellation-honoring server sends
    /// no response for the id.
    pub fn cancel_tool_call(
        &mut self,
        tool: &str,
        arguments: &Value,
        reason: &str,
        grace: Duration,
    ) -> anyhow::Result<CancellationOutcome> {
        let id = self.next_id;
        self.next_id += 1;
        let params = self.stamped(json!({"name": tool, "arguments": arguments}));
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": params
        }))?;
        self.notify(
            "notifications/cancelled",
            json!({"requestId": id, "reason": reason}),
        )?;
        // The only frames that can still arrive for this id are the
        // server's resolution. Anything without our id is skipped (the
        // session is otherwise idle, so there should be nothing else).
        let deadline = self.deadline(grace)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                if let Some(budget) = &self.budget {
                    budget.check()?;
                }
                self.abandoned.insert(id);
                return Ok(CancellationOutcome::Honored);
            }
            let raw = match self.lines.recv_timeout(remaining) {
                Ok(Ok(raw)) => raw,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(budget) = &self.budget {
                        budget.check()?;
                    }
                    self.abandoned.insert(id);
                    return Ok(CancellationOutcome::Honored);
                }
                Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(closed_stdout())
                }
            };
            let response: Value = match serde_json::from_slice(&raw) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let Some(object) = response.as_object() else {
                continue;
            };
            if object.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                || object.contains_key("result") == object.contains_key("error")
            {
                bail!("MCP cancellation response is invalid");
            }
            if object.contains_key("error") {
                // The structured "Request cancelled" error (-32800) is how
                // production servers acknowledge a cancellation while
                // keeping the envelope well-formed: it counts as honored.
                let acknowledged = object
                    .get("error")
                    .and_then(|error| error.get("code"))
                    .and_then(Value::as_i64)
                    == Some(-32800);
                return Ok(if acknowledged {
                    CancellationOutcome::Honored
                } else {
                    CancellationOutcome::Errored
                });
            }
            return Ok(match classify_tool_response(&response)? {
                ToolResponse::Success(_) => CancellationOutcome::Ignored,
                ToolResponse::Error { .. } => CancellationOutcome::Errored,
            });
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> anyhow::Result<()> {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    /// `params` with the request metadata a session without the handshake declares.
    fn stamped(&self, params: Value) -> Value {
        match &self.stateless {
            Some(stateless) => stateless.stamp(params),
            None => params,
        }
    }

    /// Wait for the server's `notifications/resources/updated` for `uri`
    /// within `wait`. The subscription itself is issued by the caller (the
    /// probe subscribes before firing its trigger, so the notification
    /// cannot race ahead of the subscription). Notifications observed
    /// while waiting for earlier responses are drained first — a
    /// notification the server emitted before answering the trigger call
    /// still counts. Ok(()) when the notification arrived, Err(()) on
    /// timeout or transport end.
    pub fn wait_for_resource_update(&mut self, uri: &str, wait: Duration) -> bool {
        let listening = self.listening;
        let matches_uri =
            |frame: &Value| crate::mcp_session::resource_updated(frame, uri, listening);
        if let Some(index) = self
            .notifications
            .iter()
            .position(|(frame, _)| matches_uri(frame))
        {
            self.notification_bytes -= self.notifications.remove(index).1;
            return true;
        }
        let Ok(deadline) = self.deadline(wait) else {
            return false;
        };
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let raw = match self.lines.recv_timeout(remaining) {
                Ok(raw) => raw,
                Err(mpsc::RecvTimeoutError::Timeout)
                | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return false;
                }
            };
            let raw = match raw {
                Ok(raw) => raw,
                Err(_) => return false,
            };
            let Ok(frame) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            if matches_uri(&frame) {
                return true;
            }
            if frame.get("method").and_then(Value::as_str).is_some()
                && self.remember_notification(frame, raw.len()).is_err()
            {
                return false;
            }
        }
    }

    pub fn unsubscribe(&mut self, uri: &str) -> anyhow::Result<Value> {
        crate::mcp_session::McpSession::unsubscribe(self, uri)
    }

    fn listen(&mut self, uri: &str) -> anyhow::Result<bool> {
        let id = self.next_id;
        self.next_id += 1;
        let params = self.stamped(crate::mcp_session::listen_params(uri));
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "subscriptions/listen",
            "params": params
        }))?;
        // The reply to this request only ends the stream; nothing waits for it.
        self.abandoned.insert(id);
        let deadline = self.deadline(self.response_timeout)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(Ok(raw)) = self.lines.recv_timeout(remaining) else {
                return Ok(false);
            };
            let Ok(frame) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            if frame.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(false);
            }
            if let Some(agreed) = crate::mcp_session::acknowledged(&frame, id, uri) {
                self.listening = Some(id);
                if !agreed {
                    self.stop_listening()?;
                }
                return Ok(agreed);
            }
            if frame.get("method").and_then(Value::as_str).is_some() {
                self.remember_notification(frame, raw.len())?;
            }
        }
    }

    fn stop_listening(&mut self) -> anyhow::Result<()> {
        match self.listening.take() {
            Some(id) => self.notify("notifications/cancelled", json!({"requestId": id})),
            None => Ok(()),
        }
    }

    /// Read a resource by URI.
    pub fn read_resource(&mut self, uri: &str) -> anyhow::Result<Value> {
        crate::mcp_session::McpSession::read_resource(self, uri)
    }

    /// Issue one `completion/complete` request and return the response
    /// envelope verbatim for the completion probe to classify.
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

    fn request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let params = self.stamped(params);
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = self.deadline(self.response_timeout)?;
        let mut roots_requests = 0;
        loop {
            if Instant::now() >= deadline {
                return Err(self.abandon(id));
            }
            let raw = match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Ok(raw)) => raw,
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(self.abandon(id)),
                Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(closed_stdout())
                }
            };
            // Real servers print human-readable banners on stdout and
            // interleave unsolicited notifications. Neither is a response:
            // unparseable lines are skipped; notifications are buffered
            // for `wait_for_resource_update`, which drains the buffer
            // before touching the wire.
            let response: Value = match serde_json::from_slice(&raw) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let Some(object) = response.as_object() else {
                continue;
            };
            if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                continue;
            }
            if !object.contains_key("id") {
                if object.get("method").and_then(Value::as_str).is_some() {
                    self.remember_notification(response, raw.len())?;
                }
                continue;
            }
            // Client and server IDs have independent namespaces. Handle a
            // server request before comparing its ID with our pending reply.
            if self.empty_roots
                && object.get("method").and_then(Value::as_str) == Some("roots/list")
            {
                roots_requests += 1;
                if roots_requests > crate::standard::MAX_SERVER_REQUESTS {
                    bail!("roots discovery request limit exceeded");
                }
                self.write(
                    &json!({"jsonrpc": "2.0", "id": object.get("id"), "result": {"roots": []}}),
                )?;
                continue;
            }
            if self.is_abandoned_reply(object) {
                continue;
            }
            // The client is strictly sequential, so a frame that carries an
            // id other than the outstanding request's is a server defect —
            // stale, duplicated, or misrouted. Fail fast with a content-free
            // error instead of waiting out the timeout.
            if object.get("id").and_then(Value::as_u64) != Some(id) {
                bail!("MCP response id does not match request");
            }
            if object.contains_key("result") == object.contains_key("error") {
                bail!("MCP response must contain exactly one result or error");
            }
            return Ok(response);
        }
    }

    /// Give up on request `id` at its timeout.
    fn abandon(&mut self, id: u64) -> anyhow::Error {
        self.abandoned.insert(id);
        if let Some(budget) = &self.budget {
            if let Err(error) = budget.check() {
                return error;
            }
        }
        TransportFailure::Timeout.into()
    }

    /// Whether `frame` is the late response to an abandoned request; the
    /// id is forgotten once its reply has been discarded.
    fn is_abandoned_reply(&mut self, frame: &serde_json::Map<String, Value>) -> bool {
        frame
            .get("id")
            .and_then(Value::as_u64)
            .is_some_and(|id| self.abandoned.remove(&id))
    }

    fn write(&mut self, value: &Value) -> anyhow::Result<()> {
        let timeout = match &self.budget {
            Some(budget) => {
                if value.get("id").is_some() && value.get("method").is_some() {
                    budget.acquire()?;
                }
                budget.timeout(self.response_timeout)?
            }
            None => self.response_timeout,
        };
        if self.failed {
            return Err(closed_stdout());
        }
        let frame = crate::frame::encode(value)
            .map_err(|_| closed_stdout().context("outgoing stdio frame exceeds limit"))?;
        let (reply, result) = mpsc::channel();
        self.writes
            .as_ref()
            .ok_or_else(closed_stdout)?
            .try_send((frame, reply))
            .map_err(|_| closed_stdout())?;
        match result.recv_timeout(timeout) {
            Ok(Ok(())) => Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.failed = true;
                if let Some(budget) = &self.budget {
                    budget.check()?;
                }
                Err(TransportFailure::Timeout.into())
            }
            _ => {
                self.failed = true;
                Err(closed_stdout().context("writing to the MCP server"))
            }
        }
    }

    fn remember_notification(&mut self, value: Value, bytes: usize) -> anyhow::Result<()> {
        if self.notifications.len() >= MAX_NOTIFICATIONS
            || bytes > crate::frame::MAX_FRAME_BYTES - self.notification_bytes
        {
            self.failed = true;
            return Err(closed_stdout().context("notification buffer exceeds limit"));
        }
        self.notification_bytes += bytes;
        self.notifications.push((value, bytes));
        Ok(())
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.writes.take();
        // Close the peer's pipe handles before waiting for cancellation.
        // On Windows, a standard-library pipe write can wait in overlapped
        // I/O that CancelSynchronousIo does not observe. Terminating the
        // owned child releases that write; cancellation then stops any
        // remaining pumps before they are joined.
        match self.child.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
        for pump in &self.pumps {
            let _ = pump.cancel.cancel_thread(&pump.thread);
        }
        for pump in self.pumps.drain(..) {
            let _ = pump.thread.join();
        }
    }
}

/// Classify a `tools/call` response envelope into a ToolResponse. The
/// protocol's second error channel — a successful envelope whose
/// `result.isError` is true — is a tool failure: production servers,
/// including the official reference server, report missing or invalid
/// arguments this way, and probes must honor it or a broken tool passes.
/// The message given to an `isError` result whose first content item has
/// no text.
pub(crate) const UNTEXTED_TOOL_ERROR: &str = "tool error";

/// A tool result must be an object. A missing error discriminator means
/// successful; a present discriminator must be boolean.
/// Share this check with passive capture without echoing malformed values.
pub(crate) fn tool_result_is_error(result: &Value) -> anyhow::Result<bool> {
    let result = result
        .as_object()
        .context("tools/call result must be an object")?;
    match result.get("isError") {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => bail!("tools/call result isError must be boolean"),
    }
}

/// The text of a `tools/call` result: every content item's `text`, joined
/// by newlines; None when no item has text.
pub(crate) fn tool_result_text(result: &Value) -> Option<String> {
    let texts: Vec<&str> = result
        .get("content")?
        .as_array()?
        .iter()
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

pub fn classify_tool_response(response: &Value) -> anyhow::Result<ToolResponse> {
    if let Some(result) = response.get("result") {
        if tool_result_is_error(result)? {
            let message =
                tool_result_text(result).unwrap_or_else(|| UNTEXTED_TOOL_ERROR.to_owned());
            return Ok(ToolResponse::Error {
                code: -32000,
                // The shim's journal synthesizes the same constant for
                // isError results, so promotion groups one defect seen
                // through the shim with the same defect seen through a
                // probe (error_info carries scalar or identifier codes).
                payload: json!({"code": "tool-error", "message": message}),
            });
        }
        return Ok(ToolResponse::Success(result.clone()));
    }
    let error = response
        .get("error")
        .and_then(Value::as_object)
        .context("tools/call response has no result or error")?;
    let code = error
        .get("code")
        .and_then(Value::as_i64)
        .context("tools/call error has no integer code")?;
    Ok(ToolResponse::Error {
        code,
        payload: Value::Object(error.clone()),
    })
}

impl crate::mcp_session::McpSession for McpClient {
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

    fn listen(&mut self, uri: &str, _wait: Duration) -> anyhow::Result<bool> {
        self.listen(uri)
    }

    fn stop_listening(&mut self) -> anyhow::Result<()> {
        self.stop_listening()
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
    ) -> anyhow::Result<CancellationOutcome> {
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
mod tests {
    use super::*;

    fn entry(name: &str) -> Value {
        json!({"name": name, "inputSchema": {"type": "object"}})
    }

    /// A lister over canned pages, keyed by cursor; counts requests.
    fn pages(
        pages: Vec<(Option<&'static str>, Value)>,
    ) -> (
        impl FnMut(Value) -> anyhow::Result<Value>,
        std::rc::Rc<std::cell::Cell<usize>>,
    ) {
        let requests = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = requests.clone();
        let request = move |params: Value| {
            counter.set(counter.get() + 1);
            let cursor = params
                .get("cursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            pages
                .iter()
                .find(|(key, _)| key.map(str::to_owned) == cursor)
                .map(|(_, page)| page.clone())
                .context("no such page")
        };
        (request, requests)
    }

    #[test]
    fn the_catalog_spans_every_page_once() {
        let (request, _) = pages(vec![
            (
                None,
                json!({"result": {"tools": [entry("a"), entry("b")], "nextCursor": "2"}}),
            ),
            (
                Some("2"),
                json!({"result": {"tools": [entry("b"), entry("c")]}}),
            ),
        ]);
        let catalog = page_catalog(request).unwrap();
        let names: Vec<&str> = catalog
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(names, ["a", "b", "c"]);
        // Sized as one compact tools array: a single page measures exactly
        // as the unpaged listing did.
        let array = json!([entry("a"), entry("b"), entry("c")]);
        assert_eq!(
            catalog.encoded_bytes,
            serde_json::to_vec(&array).unwrap().len()
        );
        let (request, _) = pages(vec![(None, json!({"result": {"tools": [entry("a")]}}))]);
        assert_eq!(
            page_catalog(request).unwrap().encoded_bytes,
            serde_json::to_vec(&json!([entry("a")])).unwrap().len()
        );
    }

    #[test]
    fn a_failed_catalog_page_never_returns_a_complete_prefix() {
        let (request, _) = pages(vec![
            (
                None,
                json!({"result": {"tools": [entry("a")], "nextCursor": "2"}}),
            ),
            (
                Some("2"),
                json!({"error": {"code": -32603, "message": "boom"}}),
            ),
        ]);
        assert!(page_catalog(request).is_err());
        let (request, _) = pages(vec![
            (
                None,
                json!({"result": {"tools": [entry("a")], "nextCursor": "2"}}),
            ),
            (
                Some("2"),
                json!({"result": {"tools": [{"name": "no schema"}]}}),
            ),
        ]);
        assert!(page_catalog(request).is_err());
        let (request, _) = pages(vec![(
            None,
            json!({"error": {"code": -32603, "message": "boom"}}),
        )]);
        assert!(page_catalog(request).is_err());
    }

    #[test]
    fn an_endless_cursor_stops_at_the_page_bound() {
        let (request, requests) = pages(vec![
            (
                None,
                json!({"result": {"tools": [entry("a")], "nextCursor": "x"}}),
            ),
            (
                Some("x"),
                json!({"result": {"tools": [], "nextCursor": "x"}}),
            ),
        ]);
        assert!(page_catalog(request).is_err());
        assert_eq!(requests.get(), MAX_TOOL_PAGES);
    }

    #[test]
    fn diagnostic_discovery_retains_the_prefix_and_failure() {
        let (request, requests) = pages(vec![
            (
                None,
                json!({"result": {"tools": [entry("a")], "nextCursor": "2"}}),
            ),
            (
                Some("2"),
                json!({"error": {"code": -32603, "message": "private"}}),
            ),
        ]);
        let discovery = discover_catalog(request).unwrap();
        assert_eq!(requests.get(), 2);
        assert_eq!(discovery.catalog.tools[0].name, "a");
        assert_eq!(
            discovery.incomplete.unwrap().to_string(),
            "tools/list returned an error"
        );
    }

    #[test]
    fn a_terminal_twentieth_page_is_complete() {
        let mut count = 0;
        let catalog = page_catalog(|_| {
            count += 1;
            Ok(if count == MAX_TOOL_PAGES {
                json!({"result": {"tools": [entry("last")]}})
            } else {
                json!({"result": {"tools": [], "nextCursor": "continue"}})
            })
        })
        .unwrap();
        assert_eq!(count, MAX_TOOL_PAGES);
        assert_eq!(catalog.tools[0].name, "last");
    }

    #[test]
    fn tool_definition_reads_annotations_and_sizes_the_entry() {
        let entry = json!({
            "name": "list_things",
            "description": "List things.",
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"},
            "annotations": {"readOnlyHint": true, "destructiveHint": false}
        });
        let tool = tool_definition(&entry).unwrap();
        assert_eq!(tool.name, "list_things");
        assert_eq!(tool.entry_bytes, serde_json::to_vec(&entry).unwrap().len());
        assert_eq!(tool.description_chars, 12);
        assert_eq!(tool.read_only_hint, Some(true));
        assert_eq!(tool.destructive_hint, Some(false));
        assert!(tool.output_schema.is_some());
        assert!(tool_definition(&json!({"name": "x"})).is_err());
        assert!(tool_definition(&json!({"name": "bad name", "inputSchema": {}})).is_err());
    }
}
