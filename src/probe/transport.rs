//! Transport dispatch shared by gate and standard measurements.
use super::ProbeOptions;
use crate::http_client::HttpMcpClient;
use crate::mcp_client::{McpClient, ToolCatalog, ToolResponse};
use crate::mcp_session::McpSession;
use anyhow::bail;
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Debug)]
pub(crate) struct ClientTarget {
    transport: TargetTransport,
    pub(crate) budget: crate::evaluation_budget::Budget,
    /// Set by the first connection that finds the server has no handshake.
    stateless: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Debug)]
enum TargetTransport {
    Stdio {
        command: Vec<String>,
        env: Vec<(String, String)>,
        sandbox: Option<std::sync::Arc<crate::sandbox::Sandbox>>,
    },
    Http {
        endpoint: String,
        allow_remote: bool,
    },
}

pub(crate) enum ProbeClient {
    Stdio(McpClient),
    Http(HttpMcpClient),
}

/// A stdio server confined by a [`crate::sandbox::Sandbox`]. Writer calls
/// are allowed only when a target reports this.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Confinement {
    pub(crate) network: bool,
}

impl ClientTarget {
    pub(crate) fn new(
        command: Vec<String>,
        http_url: Option<String>,
        allow_remote_http: bool,
    ) -> anyhow::Result<Self> {
        let transport = match (http_url, command.is_empty()) {
            (None, false) => TargetTransport::Stdio {
                command,
                env: Vec::new(),
                sandbox: None,
            },
            (Some(endpoint), true) => TargetTransport::Http {
                endpoint,
                allow_remote: allow_remote_http,
            },
            (Some(_), false) => bail!("select an HTTP endpoint or a stdio command, not both"),
            (None, true) => bail!("an HTTP endpoint or stdio command is required"),
        };
        Ok(Self {
            transport,
            budget: crate::evaluation_budget::Budget::default(),
            stateless: Default::default(),
        })
    }

    /// Whether a connection found that the server runs without the handshake.
    pub(crate) fn stateless(&self) -> bool {
        self.stateless.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Launch every stdio connection inside `sandbox`; HTTP targets refuse.
    pub(crate) fn sandboxed(
        mut self,
        sandbox: std::sync::Arc<crate::sandbox::Sandbox>,
    ) -> anyhow::Result<Self> {
        match &mut self.transport {
            TargetTransport::Stdio { sandbox: slot, .. } => *slot = Some(sandbox),
            TargetTransport::Http { .. } => bail!("--sandbox applies to stdio servers only"),
        }
        Ok(self)
    }

    /// The confinement of a stdio target launched inside a sandbox.
    /// Absent unless [`Self::sandboxed`] attached one.
    pub(crate) fn confinement(&self) -> Option<Confinement> {
        match &self.transport {
            TargetTransport::Stdio {
                sandbox: Some(sandbox),
                ..
            } => Some(Confinement {
                network: sandbox.network(),
            }),
            TargetTransport::Stdio { sandbox: None, .. } | TargetTransport::Http { .. } => None,
        }
    }

    /// Add `env` to every stdio connection's environment; HTTP targets refuse.
    pub(crate) fn with_env(mut self, env: Vec<(String, String)>) -> anyhow::Result<Self> {
        match &mut self.transport {
            TargetTransport::Stdio { env: slot, .. } => *slot = env,
            TargetTransport::Http { .. } if env.is_empty() => {}
            TargetTransport::Http { .. } => bail!("env applies to stdio servers only"),
        }
        Ok(self)
    }

    /// The endpoint and remote permission of an HTTP target.
    pub(crate) fn http_endpoint(&self) -> Option<(&str, bool)> {
        match &self.transport {
            TargetTransport::Http {
                endpoint,
                allow_remote,
            } => Some((endpoint.as_str(), *allow_remote)),
            TargetTransport::Stdio { .. } => None,
        }
    }

    pub(super) fn from_options(options: &ProbeOptions) -> anyhow::Result<Self> {
        Self::new(
            options.command.clone(),
            options.http_url.clone(),
            options.allow_remote_http,
        )
    }

    /// Open a client whose requests wait `timeout` (`None`: the
    /// transport's default).
    pub(crate) fn connect(&self, timeout: Option<Duration>) -> anyhow::Result<ProbeClient> {
        self.budget.check()?;
        let mut client = match &self.transport {
            TargetTransport::Stdio {
                command,
                env,
                sandbox,
            } => ProbeClient::Stdio(McpClient::spawn_in(command, env, sandbox.as_deref())?),
            TargetTransport::Http {
                endpoint,
                allow_remote,
            } => ProbeClient::Http(HttpMcpClient::connect(endpoint, *allow_remote)?),
        };
        client.set_response_timeout(timeout);
        client
            .session_mut()
            .set_evaluation_budget(self.budget.clone());
        *client.session_mut().known_stateless_slot() = Some(self.stateless.clone());
        Ok(client)
    }
}

impl ProbeClient {
    fn session(&self) -> &dyn McpSession {
        match self {
            Self::Stdio(client) => client,
            Self::Http(client) => client,
        }
    }

    fn session_mut(&mut self) -> &mut dyn McpSession {
        match self {
            Self::Stdio(client) => client,
            Self::Http(client) => client,
        }
    }

    pub(crate) fn set_response_timeout(&mut self, timeout: Option<Duration>) {
        self.session_mut().set_response_timeout(timeout);
    }

    /// The response timeout the transport applies when none is set.
    pub(super) fn default_timeout(&self) -> Duration {
        match self {
            Self::Stdio(_) => crate::mcp_client::DEFAULT_RESPONSE_TIMEOUT,
            Self::Http(_) => crate::http_client::DEFAULT_IO_TIMEOUT,
        }
    }

    pub(crate) fn initialize(&mut self) -> anyhow::Result<()> {
        self.session_mut().initialize()
    }

    pub(crate) fn initialize_with_capabilities(
        &mut self,
        capabilities: &Value,
    ) -> anyhow::Result<Value> {
        self.session_mut()
            .initialize_with_capabilities(capabilities)
    }

    pub(crate) fn list_tools_catalog(&mut self) -> anyhow::Result<ToolCatalog> {
        self.session_mut().list_tools_catalog()
    }

    pub(crate) fn restore_http_tool_headers(&mut self) -> anyhow::Result<()> {
        if matches!(self, Self::Http(_)) && self.stateless() {
            self.list_tools_catalog()?;
        }
        Ok(())
    }

    pub(super) fn discover_tools_catalog(
        &mut self,
    ) -> anyhow::Result<crate::mcp_client::CatalogDiscovery> {
        self.session_mut().discover_tools_catalog()
    }

    pub(crate) fn call_tool(
        &mut self,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> anyhow::Result<ToolResponse> {
        self.session_mut().call_tool(tool, arguments)
    }

    pub(crate) fn raw_request(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        self.session_mut().raw_request(method, params)
    }

    pub(crate) fn capabilities(&self) -> Option<serde_json::Value> {
        self.session().capabilities()
    }

    pub(super) fn cancel_tool_call(
        &mut self,
        tool: &str,
        arguments: &serde_json::Value,
        reason: &str,
        grace: std::time::Duration,
    ) -> anyhow::Result<crate::mcp_client::CancellationOutcome> {
        self.session_mut()
            .cancel_tool_call(tool, arguments, reason, grace)
    }

    /// The revision this client asks the server for.
    pub(crate) fn client_version(&mut self) -> &'static str {
        self.session_mut().client_version()
    }

    /// The version the server answers a request for `version` with.
    pub(crate) fn answered_version(&mut self, version: &str) -> anyhow::Result<Option<String>> {
        self.session_mut().answered_version(version)
    }

    /// The request that shows the session still answers.
    pub(crate) fn ping(&mut self) -> anyhow::Result<serde_json::Value> {
        self.session_mut().ping()
    }

    /// Whether the session runs without the handshake.
    pub(crate) fn stateless(&mut self) -> bool {
        self.session_mut().stateless_slot().is_some()
    }

    pub(crate) fn call_tool_observing(
        &mut self,
        tool: &str,
        arguments: &serde_json::Value,
        respond: &mut dyn FnMut(&str, &serde_json::Value) -> Option<serde_json::Value>,
        max_server_requests: u64,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        self.session_mut()
            .call_tool_observing(tool, arguments, respond, max_server_requests)
    }

    /// Call a tool whose requests for input `respond` answers, declaring
    /// `capabilities` for the call on a session that sends them per request.
    pub(super) fn call_tool_declaring(
        &mut self,
        capabilities: serde_json::Value,
        tool: &str,
        arguments: &serde_json::Value,
        respond: &mut dyn FnMut(&str, &serde_json::Value) -> Option<serde_json::Value>,
        max_server_requests: u64,
    ) -> anyhow::Result<(ToolResponse, u64)> {
        let session = self.session_mut();
        let declared = session.declare(capabilities);
        let outcome = session.call_tool_observing(tool, arguments, respond, max_server_requests);
        if let Some(declared) = declared {
            session.declare(declared);
        }
        outcome
    }

    pub(super) fn read_resource(&mut self, uri: &str) -> anyhow::Result<serde_json::Value> {
        self.session_mut().read_resource(uri)
    }

    pub(super) fn complete(
        &mut self,
        ref_type: &str,
        ref_uri: &str,
        argument_name: &str,
        argument_value: &str,
    ) -> anyhow::Result<serde_json::Value> {
        self.session_mut()
            .complete(ref_type, ref_uri, argument_name, argument_value)
    }

    pub(super) fn wait_for_resource_update(
        &mut self,
        uri: &str,
        wait: std::time::Duration,
    ) -> bool {
        self.session_mut().wait_for_resource_update(uri, wait)
    }

    pub(super) fn subscribe(
        &mut self,
        uri: &str,
        wait: std::time::Duration,
    ) -> anyhow::Result<bool> {
        self.session_mut().subscribe(uri, wait)
    }

    pub(super) fn unsubscribe(&mut self, uri: &str) -> anyhow::Result<serde_json::Value> {
        self.session_mut().unsubscribe(uri)
    }
}
