//! Shared MCP session methods. Stdio and HTTP stay adapters for I/O.

use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};

use crate::mcp_client::{CancellationOutcome, CatalogDiscovery, ToolCatalog, ToolResponse};

pub(crate) const PROTOCOL_VERSION: &str = "2025-06-18";

fn initialize_params(capabilities: &Value) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": capabilities,
        "clientInfo": {"name": "mcpeval", "version": env!("CARGO_PKG_VERSION")}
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
    fn initialize_raw(&mut self, protocol_version: &str) -> Result<Value>;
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

    fn initialize_with_capabilities(&mut self, capabilities: &Value) -> Result<Value> {
        *self.empty_roots_slot() = capabilities.get("roots").is_some_and(Value::is_object);
        let response = self.request("initialize", initialize_params(capabilities))?;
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
        let response = self.request("tools/call", json!({"name": tool, "arguments": arguments}))?;
        crate::mcp_client::classify_tool_response(&response)
    }

    fn raw_request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.request(method, params)
    }

    fn unsubscribe(&mut self, uri: &str) -> Result<Value> {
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
