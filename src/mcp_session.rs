//! Shared MCP session methods. Stdio and HTTP stay adapters for I/O.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::mcp_client::{CancellationOutcome, CatalogDiscovery, ToolCatalog, ToolResponse};

/// The revision offered in the `initialize` handshake.
pub(crate) const PROTOCOL_VERSION: &str = "2025-06-18";
/// The revision spoken to a server that takes the version and capabilities
/// on every request and has no handshake.
pub(crate) const STATELESS_PROTOCOL_VERSION: &str = "2026-07-28";
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

fn client_info() -> Value {
    json!({"name": "mcpeval", "version": env!("CARGO_PKG_VERSION")})
}

fn initialize_params(capabilities: &Value) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": capabilities,
        "clientInfo": client_info()
    })
}

/// A tool argument the server asked to have mirrored into an
/// `Mcp-Param-{header}` request header.
#[derive(Clone, Debug)]
struct MirroredArgument {
    header: String,
    path: Vec<String>,
}

/// The metadata every request of a session without the handshake declares.
#[derive(Clone, Debug)]
pub(crate) struct Stateless {
    version: String,
    capabilities: Value,
    mirrored: HashMap<String, Vec<MirroredArgument>>,
}

impl Stateless {
    pub(crate) fn new(capabilities: &Value) -> Self {
        Self {
            version: STATELESS_PROTOCOL_VERSION.to_owned(),
            capabilities: capabilities.clone(),
            mirrored: HashMap::new(),
        }
    }

    /// Record the arguments each listed tool mirrors into headers, and drop
    /// from `response` the tools whose `x-mcp-header` annotations are invalid.
    pub(crate) fn learn_tools(&mut self, response: &mut Value) {
        let Some(tools) = response
            .get_mut("result")
            .and_then(|result| result.get_mut("tools"))
            .and_then(Value::as_array_mut)
        else {
            return;
        };
        tools.retain(|tool| {
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                return true;
            };
            match mirrored_arguments(tool.get("inputSchema").unwrap_or(&Value::Null)) {
                Some(mirrored) => {
                    self.mirrored.insert(name.to_owned(), mirrored);
                    true
                }
                None => {
                    self.mirrored.remove(name);
                    warn_left_out(name);
                    false
                }
            }
        });
    }

    /// The `Mcp-Param-{header}` headers of a `tools/call` with `params`.
    pub(crate) fn mirrored_headers(&self, params: &Value) -> Vec<(String, String)> {
        let Some(mirrored) = params
            .get("name")
            .and_then(Value::as_str)
            .and_then(|name| self.mirrored.get(name))
        else {
            return Vec::new();
        };
        let arguments = params.get("arguments").unwrap_or(&Value::Null);
        mirrored
            .iter()
            .filter_map(|argument| {
                let value = argument
                    .path
                    .iter()
                    .try_fold(arguments, |value, key| value.get(key))?;
                let value = match value {
                    Value::String(text) => text.clone(),
                    Value::Bool(flag) => flag.to_string(),
                    Value::Number(number) if number.is_i64() || number.is_u64() => {
                        number.to_string()
                    }
                    _ => return None,
                };
                Some((format!("Mcp-Param-{}", argument.header), value))
            })
            .collect()
    }

    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    /// `params` with the version, client and capabilities in `_meta`.
    pub(crate) fn stamp(&self, params: Value) -> Value {
        let mut params = match params {
            Value::Object(params) => params,
            _ => Map::new(),
        };
        let mut meta = match params.remove("_meta") {
            Some(Value::Object(meta)) => meta,
            _ => Map::new(),
        };
        meta.insert(
            "io.modelcontextprotocol/protocolVersion".into(),
            json!(self.version),
        );
        meta.insert("io.modelcontextprotocol/clientInfo".into(), client_info());
        meta.insert(
            "io.modelcontextprotocol/clientCapabilities".into(),
            self.capabilities.clone(),
        );
        params.insert("_meta".into(), Value::Object(meta));
        Value::Object(params)
    }
}

/// Say once per run that `tool` is left out of the catalog.
fn warn_left_out(tool: &str) {
    static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    // Only a name fit for a report is printed.
    let tool = if crate::privacy::valid_tool(tool) {
        tool
    } else {
        "with an unprintable name"
    };
    if WARNED
        .lock()
        .is_ok_and(|mut warned| warned.insert(tool.to_owned()))
    {
        eprintln!("warning: tool {tool} left out: invalid x-mcp-header");
    }
}

/// The arguments `schema` mirrors into headers; `None` when an
/// `x-mcp-header` annotation is invalid.
fn mirrored_arguments(schema: &Value) -> Option<Vec<MirroredArgument>> {
    let mut found = Vec::new();
    if !collect_mirrored(schema, Some(Vec::new()), &mut found) {
        return None;
    }
    let mut headers: Vec<String> = found
        .iter()
        .map(|argument| argument.header.to_ascii_lowercase())
        .collect();
    headers.sort();
    headers
        .windows(2)
        .all(|pair| pair[0] != pair[1])
        .then_some(found)
}

/// Walk `schema`. `path` is the chain of `properties` keys from the root,
/// or `None` off that chain, where an annotation is invalid.
fn collect_mirrored(
    schema: &Value,
    path: Option<Vec<String>>,
    found: &mut Vec<MirroredArgument>,
) -> bool {
    let schema = match schema {
        Value::Object(schema) => schema,
        Value::Array(schemas) => {
            return schemas
                .iter()
                .all(|schema| collect_mirrored(schema, None, found))
        }
        _ => return true,
    };
    if let Some(header) = schema.get("x-mcp-header") {
        let primitive = matches!(
            schema.get("type").and_then(Value::as_str),
            Some("integer" | "string" | "boolean")
        );
        let header = header.as_str().filter(|header| is_token(header));
        let path = path.clone().filter(|path| !path.is_empty());
        let (Some(header), Some(path), true) = (header, path, primitive) else {
            return false;
        };
        found.push(MirroredArgument {
            header: header.to_owned(),
            path,
        });
    }
    schema
        .iter()
        .all(|(keyword, value)| match keyword.as_str() {
            "x-mcp-header" | "enum" | "const" | "default" | "examples" => true,
            "properties" => value
                .as_object()
                .into_iter()
                .flatten()
                .all(|(name, property)| {
                    let path = path.clone().map(|mut path| {
                        path.push(name.clone());
                        path
                    });
                    collect_mirrored(property, path, found)
                }),
            "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => value
                .as_object()
                .into_iter()
                .flatten()
                .all(|(_, schema)| collect_mirrored(schema, None, found)),
            _ => collect_mirrored(value, None, found),
        })
}

/// Whether `name` is an HTTP field-name token.
fn is_token(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// The `subscriptions/listen` request a notification belongs to.
fn subscription_id(frame: &Value) -> Option<u64> {
    frame
        .get("params")?
        .get("_meta")?
        .get("io.modelcontextprotocol/subscriptionId")?
        .as_u64()
}

/// Whether `frame` acknowledges subscription `id`, and if so whether the
/// server agreed to report updates to `uri`.
pub(crate) fn acknowledged(frame: &Value, id: u64, uri: &str) -> Option<bool> {
    if frame.get("method").and_then(Value::as_str)
        != Some("notifications/subscriptions/acknowledged")
        || subscription_id(frame) != Some(id)
    {
        return None;
    }
    Some(
        frame
            .get("params")
            .and_then(|params| params.get("notifications"))
            .and_then(|notifications| notifications.get("resourceSubscriptions"))
            .and_then(Value::as_array)
            .is_some_and(|uris| uris.iter().any(|listed| listed == uri)),
    )
}

/// Whether `frame` reports an update to `uri`, on `subscription` when one is open.
pub(crate) fn resource_updated(frame: &Value, uri: &str, subscription: Option<u64>) -> bool {
    frame.get("method").and_then(Value::as_str) == Some("notifications/resources/updated")
        && frame
            .get("params")
            .and_then(|params| params.get("uri"))
            .and_then(Value::as_str)
            == Some(uri)
        && (subscription.is_none() || subscription_id(frame) == subscription)
}

/// The `subscriptions/listen` parameters asking for updates to `uri`.
pub(crate) fn listen_params(uri: &str) -> Value {
    json!({"notifications": {"resourceSubscriptions": [uri]}})
}

/// Whether a server turned the handshake down in a way a server without one
/// does: a JSON-RPC error, or an HTTP status it uses for an unknown method
/// or a request missing its metadata.
fn handshake_rejected(handshake: &Result<Value>) -> bool {
    match handshake {
        Ok(response) => response.get("error").is_some(),
        Err(error) => error
            .downcast_ref::<crate::http_client::HttpStatus>()
            .is_some_and(|status| matches!(status.0, 400 | 404 | 405)),
    }
}

fn speaks_stateless(response: &Value) -> bool {
    response
        .get("result")
        .and_then(|result| result.get("supportedVersions"))
        .and_then(Value::as_array)
        .is_some_and(|versions| {
            versions
                .iter()
                .any(|version| version == STATELESS_PROTOCOL_VERSION)
        })
}

pub(crate) trait McpSession {
    fn capabilities(&self) -> Option<Value>;
    fn set_response_timeout(&mut self, timeout: Option<Duration>);
    fn set_evaluation_budget(&mut self, budget: crate::evaluation_budget::Budget);
    fn request(&mut self, method: &str, params: Value) -> Result<Value>;
    fn notify(&mut self, method: &str, params: Value) -> Result<()>;
    fn capabilities_slot(&mut self) -> &mut Option<Value>;
    fn protocol_version_slot(&mut self) -> &mut Option<String>;
    fn empty_roots_slot(&mut self) -> &mut bool;
    /// Set while the session runs without the handshake.
    fn stateless_slot(&mut self) -> &mut Option<Stateless>;
    /// Shared by the connections of one target: set once the target is
    /// found to run without the handshake.
    fn known_stateless_slot(&mut self) -> &mut Option<Arc<AtomicBool>>;
    fn initialize_raw(&mut self, protocol_version: &str) -> Result<Value>;
    /// Open a `subscriptions/listen` stream for updates to `uri` that stays
    /// open through a trigger call and `wait`. True once the server
    /// acknowledged the URI.
    fn listen(&mut self, uri: &str, wait: Duration) -> Result<bool>;
    /// End the stream [`McpSession::listen`] opened.
    fn stop_listening(&mut self) -> Result<()>;
    fn cancel_tool_call(
        &mut self,
        tool: &str,
        arguments: &Value,
        reason: &str,
        grace: Duration,
    ) -> Result<CancellationOutcome>;
    fn call_tool_observing(
        &mut self,
        tool: &str,
        arguments: &Value,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
    ) -> Result<(ToolResponse, u64)>;
    fn wait_for_resource_update(&mut self, uri: &str, wait: Duration) -> bool;

    fn initialize(&mut self) -> Result<()> {
        self.initialize_with_capabilities(&json!({})).map(|_| ())
    }

    /// Open the session. A server that turns the handshake down is asked
    /// for `server/discover` instead; the reply returned is then that
    /// result, and every later request carries its own metadata.
    fn initialize_with_capabilities(&mut self, capabilities: &Value) -> Result<Value> {
        *self.empty_roots_slot() = capabilities.get("roots").is_some_and(Value::is_object);
        let known = self.known_stateless_slot().clone();
        if known
            .as_ref()
            .is_some_and(|known| known.load(Ordering::Relaxed))
        {
            if let Some(discovered) = self.discover(capabilities) {
                return Ok(discovered);
            }
        }
        let handshake = self.request("initialize", initialize_params(capabilities));
        if handshake_rejected(&handshake) {
            if let Some(discovered) = self.discover(capabilities) {
                if let Some(known) = known {
                    known.store(true, Ordering::Relaxed);
                }
                return Ok(discovered);
            }
        }
        let response = handshake?;
        let advertised = response
            .get("result")
            .and_then(|result| result.get("capabilities"))
            .cloned();
        let version = response
            .get("result")
            .and_then(|result| result.get("protocolVersion"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        *self.capabilities_slot() = advertised;
        *self.protocol_version_slot() = version;
        self.notify("notifications/initialized", json!({}))?;
        Ok(response)
    }

    /// The reply to `server/discover` from a server that speaks
    /// [`STATELESS_PROTOCOL_VERSION`]; the session then runs without the
    /// handshake. `None` leaves the session as it was.
    fn discover(&mut self, capabilities: &Value) -> Option<Value> {
        *self.stateless_slot() = Some(Stateless::new(capabilities));
        let response = self
            .request("server/discover", json!({}))
            .ok()
            .filter(speaks_stateless);
        match &response {
            Some(response) => {
                *self.capabilities_slot() = response
                    .get("result")
                    .and_then(|result| result.get("capabilities"))
                    .cloned();
                *self.protocol_version_slot() = Some(STATELESS_PROTOCOL_VERSION.to_owned());
            }
            None => *self.stateless_slot() = None,
        }
        response
    }

    /// Declare `capabilities` on the requests that follow and return the
    /// ones declared before. Only a session without the handshake can: it
    /// sends its capabilities with each request.
    fn declare(&mut self, capabilities: Value) -> Option<Value> {
        self.stateless_slot()
            .as_mut()
            .map(|stateless| std::mem::replace(&mut stateless.capabilities, capabilities))
    }

    /// The revision this client asks the server for.
    fn client_version(&mut self) -> &'static str {
        if self.stateless_slot().is_some() {
            STATELESS_PROTOCOL_VERSION
        } else {
            PROTOCOL_VERSION
        }
    }

    /// The version the server answers a request for `version` with: the
    /// handshake's `protocolVersion`, or without the handshake `version`
    /// itself when a request declaring it is served and otherwise a version
    /// the server's unsupported-version error lists.
    fn answered_version(&mut self, version: &str) -> Result<Option<String>> {
        let Some(spoken) = self.stateless_slot().clone() else {
            let reply = self.initialize_raw(version)?;
            return Ok(reply
                .get("result")
                .and_then(|result| result.get("protocolVersion"))
                .and_then(Value::as_str)
                .map(str::to_owned));
        };
        *self.stateless_slot() = Some(Stateless {
            version: version.to_owned(),
            ..spoken.clone()
        });
        let reply = self.request("server/discover", json!({}));
        *self.stateless_slot() = Some(spoken);
        let reply = reply?;
        if reply.get("result").is_some() {
            return Ok(Some(version.to_owned()));
        }
        let Some(error) = reply.get("error").filter(|error| {
            error.get("code").and_then(Value::as_i64) == Some(UNSUPPORTED_PROTOCOL_VERSION)
        }) else {
            return Ok(None);
        };
        let supported: Vec<&str> = error
            .get("data")
            .and_then(|data| data.get("supported"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        Ok(supported
            .iter()
            .find(|supported| **supported == STATELESS_PROTOCOL_VERSION)
            .or(supported.first())
            .map(|supported| (*supported).to_owned()))
    }

    /// Ask the server for the answer that shows the session is alive:
    /// `ping`, or `server/discover` on a session without the handshake,
    /// whose revision has no `ping`.
    fn ping(&mut self) -> Result<Value> {
        let method = if self.stateless_slot().is_some() {
            "server/discover"
        } else {
            "ping"
        };
        self.request(method, json!({}))
    }

    /// Call a tool on a session without the handshake. A result that asks
    /// for input is answered through `respond` on a retry of the call,
    /// until the result is complete. Returns the outcome and the number of
    /// input requests the server made.
    fn resolve_tool_call(
        &mut self,
        tool: &str,
        arguments: &Value,
        respond: &mut dyn FnMut(&str, &Value) -> Option<Value>,
        max_server_requests: u64,
    ) -> Result<(ToolResponse, u64)> {
        let mut params = json!({"name": tool, "arguments": arguments});
        let mut server_requests = 0u64;
        let mut retries = 0u64;
        loop {
            let response = self.request("tools/call", params)?;
            let Some(interim) = response.get("result").filter(|result| {
                result.get("resultType").and_then(Value::as_str) == Some("input_required")
            }) else {
                return Ok((
                    crate::mcp_client::classify_tool_response(&response)?,
                    server_requests,
                ));
            };
            retries += 1;
            let mut answers = Map::new();
            for (key, request) in interim
                .get("inputRequests")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                server_requests += 1;
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .context("invalid MCP server sub-request")?;
                let answer = if method == "roots/list" && *self.empty_roots_slot() {
                    Some(json!({"roots": []}))
                } else {
                    respond(method, request.get("params").unwrap_or(&Value::Null))
                };
                if let Some(answer) = answer {
                    answers.insert(key.clone(), answer);
                }
            }
            if server_requests > max_server_requests || retries > max_server_requests {
                bail!("server issued more sub-requests than the declared bound");
            }
            params = json!({"name": tool, "arguments": arguments, "inputResponses": answers});
            if let Some(state) = interim.get("requestState") {
                params["requestState"] = state.clone();
            }
        }
    }

    fn list_tools(&mut self) -> Result<Vec<String>> {
        Ok(self
            .list_tools_catalog()?
            .tools
            .into_iter()
            .map(|tool| tool.name)
            .collect())
    }

    fn list_tools_catalog(&mut self) -> Result<ToolCatalog> {
        crate::mcp_client::page_catalog(|params| self.request("tools/list", params))
    }

    fn discover_tools_catalog(&mut self) -> Result<CatalogDiscovery> {
        crate::mcp_client::discover_catalog(|params| self.request("tools/list", params))
    }

    fn call_tool(&mut self, tool: &str, arguments: &Value) -> Result<ToolResponse> {
        if self.stateless_slot().is_some() {
            return self
                .resolve_tool_call(
                    tool,
                    arguments,
                    &mut |_, _| None,
                    crate::standard::MAX_SERVER_REQUESTS,
                )
                .map(|(response, _)| response);
        }
        let response = self.request("tools/call", json!({"name": tool, "arguments": arguments}))?;
        crate::mcp_client::classify_tool_response(&response)
    }

    fn raw_request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.request(method, params)
    }

    /// Ask to be told when `uri` changes: `resources/subscribe`, or without
    /// the handshake a `subscriptions/listen` stream. True when the server agreed.
    fn subscribe(&mut self, uri: &str, wait: Duration) -> Result<bool> {
        if self.stateless_slot().is_some() {
            return self.listen(uri, wait);
        }
        let response = self.raw_request("resources/subscribe", json!({"uri": uri}))?;
        Ok(response.get("error").is_none())
    }

    fn unsubscribe(&mut self, uri: &str) -> Result<Value> {
        if self.stateless_slot().is_some() {
            self.stop_listening()?;
            return Ok(json!({"result": {}}));
        }
        self.raw_request("resources/unsubscribe", json!({"uri": uri}))
    }

    fn read_resource(&mut self, uri: &str) -> Result<Value> {
        self.raw_request("resources/read", json!({"uri": uri}))
    }

    fn complete(
        &mut self,
        ref_type: &str,
        ref_uri: &str,
        argument_name: &str,
        argument_value: &str,
    ) -> Result<Value> {
        let reference = if ref_type == "ref/resource" {
            json!({"type": ref_type, "uri": ref_uri})
        } else {
            json!({"type": ref_type, "name": ref_uri})
        };
        self.raw_request(
            "completion/complete",
            json!({
                "ref": reference,
                "argument": {"name": argument_name, "value": argument_value}
            }),
        )
    }
}
