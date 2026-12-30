//! The mcpeval standard battery: observations of a server's whole catalog,
//! folded into readiness by [`crate::score`]. It runs on its own connection
//! and journals nothing: its deliberate calls must not become promoted
//! findings. A tool declared a writer is called only when the target is
//! confined.

use std::time::{Duration, Instant};

use anyhow::Context;
use serde_json::{json, Value};

use crate::catalog_contract::CatalogContract;
use crate::manifest::{Access, ProbeCase};
use crate::mcp_client::{ToolCatalog, ToolDefinition, ToolResponse};
use crate::probe::{estimate_tokens, ClientTarget, FailureReason, ProbeClient};
use crate::score::{CheckId, CheckReason, Readiness};

/// Per-call response timeout, pinned by the standard: it bounds what a
/// hung tool costs and is part of what a score means. It sits clear of
/// round operation durations: a tool that works for exactly 10 s must not
/// pass or fail on a few milliseconds of scheduling.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Calls per exercised tool; `--repeats` sets more.
pub const REPEATS: usize = 3;
/// The most calls per exercised tool `--repeats` sets.
pub const MAX_REPEATS: usize = 100;
/// `tools/list` pages followed before the catalog is taken as complete.
pub const MAX_PAGES: usize = crate::mcp_client::MAX_TOOL_PAGES;
/// Server-to-client requests declined during one tool call.
pub(crate) const MAX_SERVER_REQUESTS: u64 = 8;
const PAYLOAD_BYTES: u64 = 1_000_000;

#[derive(Clone, Debug)]
pub struct StandardOptions {
    /// Attest that unannotated tools are read-only, so they are called.
    pub confirm_read_only: bool,
    /// Tools never to call; each must be one the server lists.
    pub skip_tools: Vec<String>,
    /// Arguments to call named tools with instead of synthesized ones.
    pub arguments: Option<crate::tool_arguments::ToolArguments>,
    /// Retained for callers constructing this type. The battery reads
    /// confinement from the target.
    pub sandboxed: bool,
    /// Retained for callers constructing this type. The battery reads
    /// network access from the target's sandbox.
    pub sandbox_network: bool,
    /// Calls per exercised tool, from [`REPEATS`] to [`MAX_REPEATS`].
    pub repeats: usize,
}

impl Default for StandardOptions {
    fn default() -> Self {
        Self {
            confirm_read_only: false,
            skip_tools: Vec::new(),
            arguments: None,
            sandboxed: false,
            sandbox_network: false,
            repeats: REPEATS,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolClass {
    /// `readOnlyHint: false` or `destructiveHint: true`: called only in a
    /// sandbox.
    Writer,
    /// `readOnlyHint: true`.
    ReadOnly,
    /// No deciding annotation: called only under `--confirm-read-only` or in
    /// a sandbox.
    Unannotated,
}

impl ToolClass {
    pub fn of(tool: &ToolDefinition) -> Self {
        if tool.read_only_hint == Some(false) || tool.destructive_hint == Some(true) {
            Self::Writer
        } else if tool.read_only_hint == Some(true) {
            Self::ReadOnly
        } else {
            Self::Unannotated
        }
    }

    /// Whether the battery calls a tool of this class.
    pub fn callable(self, confirm_read_only: bool, sandboxed: bool) -> bool {
        match self {
            Self::Writer => sandboxed,
            Self::Unannotated => confirm_read_only || sandboxed,
            Self::ReadOnly => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Exercise {
    /// The tool was not called, or its calls did not count: why.
    NotExercised(CheckReason),
    /// Three calls completed and none was rejected.
    Exercised {
        consistent: bool,
        median_latency_ms: u64,
        /// Whether every successful result honored the declared
        /// output schema; None without a declaration or a success.
        output_schema: Option<bool>,
    },
}

/// Presence facts about one catalog entry; no description or schema text.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CatalogFacts {
    pub description_chars: usize,
    pub properties: usize,
    pub described_properties: usize,
    pub typed_properties: usize,
    pub read_only_declared: bool,
    pub destructive_declared: bool,
    pub output_schema: bool,
    /// The name breaks the spec's naming rule: 1 to 128 of `A-Z a-z 0-9 _ - .`.
    pub name_off_spec: bool,
    /// The input schema's root is not a plain `"type": "object"`, or it
    /// combines branches with `anyOf`, `oneOf`, `allOf`, or `not`.
    pub schema_root_unportable: bool,
    /// The description's words nearly match another tool's.
    pub description_duplicated: bool,
    /// Zero-width, bidirectional-control, and tag characters in the entry.
    pub hidden_characters: u64,
    /// Matches of [`crate::description_scan::INJECTION_PHRASES`].
    pub injection_phrases: u64,
    /// Other tools whose separator-bearing names the entry's text contains.
    pub cross_tool_references: u64,
}

/// Word-set overlap (Jaccard) at which two descriptions count as the same.
pub const DUPLICATE_DESCRIPTION_OVERLAP: f64 = 0.85;

/// Whether two sorted, distinct word-hash sets overlap at
/// [`DUPLICATE_DESCRIPTION_OVERLAP`] or more; empty sets never do.
fn near_duplicate(a: &[u64], b: &[u64]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let shared = a
        .iter()
        .filter(|word| b.binary_search(word).is_ok())
        .count();
    let union = a.len() + b.len() - shared;
    shared as f64 / union as f64 >= DUPLICATE_DESCRIPTION_OVERLAP
}

/// Facts relating each tool to the rest of the catalog: a nearly matching
/// description, and the other tools its text names.
fn mark_catalog_relations(tools: &mut [ToolObservation], catalog: &[ToolDefinition]) {
    for (index, tool) in catalog.iter().enumerate() {
        let others = || {
            catalog
                .iter()
                .enumerate()
                .filter(move |(other, _)| *other != index)
                .map(|(_, sibling)| sibling)
        };
        let facts = &mut tools[index].catalog;
        facts.description_duplicated = others()
            .any(|sibling| near_duplicate(&tool.description_words, &sibling.description_words));
        facts.cross_tool_references = others()
            .filter(|sibling| tool.text_scan.names(&sibling.name))
            .count() as u64;
    }
}

impl CatalogFacts {
    pub fn of(tool: &ToolDefinition) -> Self {
        const TYPED: [&str; 6] = ["type", "enum", "const", "$ref", "anyOf", "oneOf"];
        let properties = tool
            .input_schema
            .get("properties")
            .and_then(Value::as_object);
        let count = |keep: &dyn Fn(&Value) -> bool| {
            properties.map_or(0, |properties| {
                properties.values().filter(|value| keep(value)).count()
            })
        };
        Self {
            description_chars: tool.description_chars,
            properties: properties.map_or(0, serde_json::Map::len),
            described_properties: count(&|property| {
                property
                    .get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
            }),
            typed_properties: count(&|property| {
                TYPED.iter().any(|key| property.get(*key).is_some())
            }),
            read_only_declared: tool.read_only_hint.is_some(),
            destructive_declared: tool.destructive_hint.is_some(),
            output_schema: tool.output_schema.is_some(),
            name_off_spec: tool.name.is_empty()
                || tool.name.len() > 128
                || !tool
                    .name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')),
            schema_root_unportable: tool.input_schema.get("type")
                != Some(&Value::String("object".into()))
                || ["anyOf", "oneOf", "allOf", "not"]
                    .iter()
                    .any(|key| tool.input_schema.get(*key).is_some()),
            description_duplicated: false,
            hidden_characters: tool.text_scan.hidden_characters,
            injection_phrases: tool.text_scan.injection_phrases,
            cross_tool_references: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolObservation {
    pub name: String,
    /// `estimate_tokens` of the tool's `tools/list` entry.
    pub tokens: u64,
    pub class: ToolClass,
    /// None for a writer whose target is not confined.
    pub exercise: Option<Exercise>,
    pub catalog: CatalogFacts,
    /// How the tool refused schema-violating arguments; None for tools
    /// that are not called or whose schema admits every input.
    /// `exercise` is None for writers outside a sandbox.
    pub honesty: Option<Honesty>,
    pub calls: CallCounts,
    /// The counted calls used values another tool returned, after the
    /// arguments built from the schema failed every call.
    pub chained: bool,
}

impl ToolObservation {
    pub(crate) fn was_skipped(&self) -> bool {
        self.exercise == Some(Exercise::NotExercised(CheckReason::CoverageSkipped))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CallCounts {
    pub successful: u64,
    pub tool_errors: u64,
    pub rpc_errors: u64,
    pub rejected: u64,
    pub transport_errors: u64,
}

impl CallCounts {
    pub fn total(self) -> u64 {
        self.successful + self.tool_errors + self.rpc_errors + self.rejected + self.transport_errors
    }
    fn observe(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Success => self.successful += 1,
            Outcome::ToolError => self.tool_errors += 1,
            Outcome::RpcError => self.rpc_errors += 1,
            Outcome::Rejected => self.rejected += 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Honesty {
    /// An `isError` result whose text names the offending parameter.
    Honest,
    /// A refusal the model can act on only in part.
    Partial(CheckReason),
    Dishonest(CheckReason),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Observations {
    /// Every distinct tool, in catalog order.
    pub tools: Vec<ToolObservation>,
    pub attested_read_only: bool,
    /// Every tool, writers included, was callable because the target is confined.
    pub sandboxed: bool,
    /// Contention on the first fully successful tool, if run.
    pub contention: Option<bool>,
    /// Payload bounds on the first fully successful tool with a string
    /// property, if run.
    pub payload: Option<bool>,
    /// Each applicable protocol check and, when it failed, why.
    pub protocol: Vec<(CheckId, Option<CheckReason>)>,
}

/// How one call ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Success,
    /// A result with `isError: true`.
    ToolError,
    /// A JSON-RPC error other than invalid params.
    RpcError,
    /// JSON-RPC -32602: the arguments were refused.
    Rejected,
}

impl Outcome {
    pub fn of(response: &ToolResponse) -> Self {
        match response {
            ToolResponse::Success(_) => Self::Success,
            ToolResponse::Error { code: -32602, .. } => Self::Rejected,
            ToolResponse::Error { payload, .. }
                if payload.get("code").and_then(Value::as_str) == Some("tool-error") =>
            {
                Self::ToolError
            }
            ToolResponse::Error { .. } => Self::RpcError,
        }
    }
}

/// Run the standard battery against `target` and fold it into readiness,
/// with the contract of the catalog it listed.
pub(crate) fn run(
    target: &ClientTarget,
    options: &StandardOptions,
) -> anyhow::Result<(Readiness, CatalogContract)> {
    if !(REPEATS..=MAX_REPEATS).contains(&options.repeats) {
        return Err(crate::exit::usage(anyhow::anyhow!(
            "repeats must be {REPEATS} to {MAX_REPEATS}"
        )));
    }
    let (observations, server_cases_skipped, contract) =
        target.budget.finish(observe(target, options))?;
    let mut readiness = crate::score::fold_with_server_cases(&observations, server_cases_skipped);
    let arguments_sha256 = options
        .arguments
        .as_ref()
        .map(crate::tool_arguments::ToolArguments::sha256);
    let (sandboxed, sandbox_network) = confinement(target);
    readiness.measurement_profile = Some(crate::measurement::MeasurementProfile::from_conditions(
        crate::measurement::MeasurementConditions {
            attested_read_only: options.confirm_read_only,
            skip_tools: &options.skip_tools,
            arguments_sha256,
            sandboxed,
            sandbox_network,
            repeats: options.repeats,
        },
    ));
    Ok((readiness, contract))
}

/// Whether the target is confined, and whether that confinement allows
/// network access. Writer calls follow this, not a separate flag.
fn confinement(target: &ClientTarget) -> (bool, bool) {
    match target.confinement() {
        Some(confinement) => (true, confinement.network),
        None => (false, false),
    }
}

/// A skipped tool the battery could have called, and the honesty judgment
/// that skip earns. One decision: coverage, reliability, and error honesty
/// read it back.
fn skip_facts(schema: &Value) -> (Exercise, Option<Honesty>) {
    (
        Exercise::NotExercised(CheckReason::CoverageSkipped),
        invalid_arguments(schema).map(|_| Honesty::Dishonest(CheckReason::CoverageSkipped)),
    )
}

/// A fresh, initialized connection. The handshake keeps the transport's
/// default timeout (cold starts); the standard's per-call timeout applies
/// from the first request after it.
fn connect(target: &ClientTarget) -> anyhow::Result<ProbeClient> {
    let mut client = target.connect(None)?;
    client.initialize()?;
    client.set_response_timeout(Some(CALL_TIMEOUT));
    Ok(client)
}

fn reconnect(target: &ClientTarget) -> Option<ProbeClient> {
    let mut client = connect(target).ok()?;
    client.restore_http_tool_headers().ok()?;
    Some(client)
}

fn observe(
    target: &ClientTarget,
    options: &StandardOptions,
) -> anyhow::Result<(Observations, bool, CatalogContract)> {
    let mut client = Some(connect(target).context("connecting for the standard battery")?);
    let catalog = list_catalog(client.as_mut().expect("just connected"))
        .context("listing tools for the standard battery")?;
    if let Some(name) = options
        .skip_tools
        .iter()
        .find(|name| !catalog.tools.iter().any(|tool| &tool.name == *name))
    {
        return Err(crate::exit::usage(anyhow::anyhow!(
            "--skip-tool {name} is not a tool the server lists"
        )));
    }
    let (sandboxed, _) = confinement(target);
    if let Some(arguments) = &options.arguments {
        arguments
            .validate(&catalog, options.confirm_read_only, sandboxed)
            .map_err(crate::exit::usage)?;
    }
    let mut tools = Vec::with_capacity(catalog.tools.len());
    // Tools whose calls all succeeded, with the arguments used: the
    // server-level cases run on the first of them.
    let mut succeeded: Vec<(&ToolDefinition, Value)> = Vec::new();
    let mut harvest = Harvest::default();
    // Tools whose synthesized arguments failed every call, by catalog index.
    let mut unfed: Vec<(usize, Value)> = Vec::new();
    for tool in &catalog.tools {
        target.budget.check()?;
        let mut calls = CallCounts::default();
        let class = ToolClass::of(tool);
        let callable = class.callable(options.confirm_read_only, sandboxed);
        // A skipped tool is never called; it scores as the worst call it
        // could have made, so skipping never pays.
        let skipped = callable && options.skip_tools.contains(&tool.name);
        let (exercise, honesty) = match class {
            // Read-only tools are always callable.
            ToolClass::Writer if !callable => (None, None),
            ToolClass::Unannotated if !callable => (
                Some(Exercise::NotExercised(CheckReason::CoverageUnannotated)),
                None,
            ),
            _ => {
                let supplied = options
                    .arguments
                    .as_ref()
                    .and_then(|arguments| arguments.get(&tool.name))
                    .cloned();
                let synthesized = supplied.is_none();
                match supplied.or_else(|| synthesize(&tool.input_schema)) {
                    Some(_) if skipped => {
                        let (exercise, honesty) = skip_facts(&tool.input_schema);
                        (Some(exercise), honesty)
                    }
                    None if skipped => {
                        let (_, honesty) = skip_facts(&tool.input_schema);
                        (
                            Some(Exercise::NotExercised(CheckReason::CoverageUnsynthesizable)),
                            honesty,
                        )
                    }
                    Some(arguments) => {
                        let honesty = probe_honesty(&mut client, target, tool);
                        let (exercise, measured_calls) = exercise_tool(
                            &mut client,
                            target,
                            tool,
                            &arguments,
                            options.repeats,
                            &mut harvest,
                        );
                        calls = measured_calls;
                        if calls.successful == options.repeats as u64 {
                            succeeded.push((tool, arguments));
                        } else if calls.successful == 0 && synthesized {
                            unfed.push((tools.len(), arguments));
                        }
                        (Some(exercise), honesty)
                    }
                    None => (
                        Some(Exercise::NotExercised(CheckReason::CoverageUnsynthesizable)),
                        probe_honesty(&mut client, target, tool),
                    ),
                }
            }
        };
        tools.push(ToolObservation {
            name: tool.name.clone(),
            tokens: estimate_tokens(tool.entry_bytes),
            class,
            exercise,
            catalog: CatalogFacts::of(tool),
            honesty,
            calls,
            chained: false,
        });
    }
    mark_catalog_relations(&mut tools, &catalog.tools);
    // A tool the schema alone cannot feed is called once more with values
    // other tools returned, such as an ID a list tool printed. The new
    // calls count only when one succeeds.
    for (index, synthesized) in unfed {
        target.budget.check()?;
        let tool = &catalog.tools[index];
        let Some(arguments) = harvest.feed(&tool.input_schema, &synthesized) else {
            continue;
        };
        let (exercise, calls) = exercise_tool(
            &mut client,
            target,
            tool,
            &arguments,
            options.repeats,
            &mut harvest,
        );
        if calls.successful == 0 {
            continue;
        }
        if calls.successful == options.repeats as u64 {
            succeeded.push((tool, arguments));
        }
        let observation = &mut tools[index];
        observation.exercise = Some(exercise);
        observation.calls = calls;
        observation.chained = true;
    }
    // A skipped tool blocks both server-level cases. Pass that decision
    // to scoring alongside the results of any cases that did run.
    let server_cases_skipped = tools.iter().any(ToolObservation::was_skipped);
    if server_cases_skipped {
        succeeded.clear();
    }
    let contention = succeeded.first().map(|(tool, arguments)| {
        server_case(
            &mut client,
            target,
            &catalog,
            &ProbeCase::Contention {
                id: "standard-contention".into(),
                tool: tool.name.clone(),
                access: Access::ReadOnly,
                sandbox: None,
                arguments: arguments.clone(),
            },
        )
    });
    let payload = succeeded
        .iter()
        .find_map(|(tool, arguments)| string_property(tool).map(|field| (tool, arguments, field)))
        .map(|(tool, arguments, field)| {
            server_case(
                &mut client,
                target,
                &catalog,
                &ProbeCase::PayloadBounds {
                    id: "standard-payload".into(),
                    tool: tool.name.clone(),
                    access: Access::ReadOnly,
                    sandbox: None,
                    arguments: arguments.clone(),
                    field,
                    size_bytes: PAYLOAD_BYTES,
                    expect_handled: false,
                },
            )
        });
    let protocol = protocol_checks(&mut client, target, &catalog);
    Ok((
        Observations {
            tools,
            attested_read_only: options.confirm_read_only,
            sandboxed,
            contention,
            payload,
            protocol,
        },
        server_cases_skipped,
        CatalogContract::of(&catalog),
    ))
}

/// Every distinct tool over every page; see `mcp_client::page_catalog`.
fn list_catalog(client: &mut ProbeClient) -> anyhow::Result<ToolCatalog> {
    crate::mcp_client::page_catalog(|params| client.raw_request("tools/list", params))
}

/// Nesting followed while synthesizing, `$ref` hops included.
const MAX_SCHEMA_DEPTH: usize = 8;
const MAX_INPUT_BYTES: usize = 64 * 1024;
const MAX_INPUT_NODES: usize = 4096;
const MAX_ARRAY_ITEMS: u64 = 256;
const MAX_STRING_BYTES: u64 = 16 * 1024;

#[derive(Clone, Copy)]
struct InputBudget {
    bytes: usize,
    nodes: usize,
}

impl InputBudget {
    fn new() -> Self {
        Self {
            bytes: MAX_INPUT_BYTES,
            nodes: MAX_INPUT_NODES,
        }
    }

    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.bytes = self.bytes.checked_sub(bytes)?;
        self.nodes = self.nodes.checked_sub(1)?;
        Some(())
    }
    fn value(&mut self, value: &Value, depth: usize) -> Option<()> {
        if depth > MAX_SCHEMA_DEPTH {
            return None;
        }
        match value {
            Value::String(text) => self.charge(text.len().checked_mul(6)?.checked_add(2)?),
            Value::Array(items) => {
                self.charge(2 + items.len())?;
                for item in items {
                    self.value(item, depth + 1)?;
                }
                Some(())
            }
            Value::Object(properties) => {
                self.charge(2 + properties.len())?;
                for (key, value) in properties {
                    self.charge(key.len().checked_mul(6)?.checked_add(3)?)?;
                    self.value(value, depth + 1)?;
                }
                Some(())
            }
            _ => self.charge(32),
        }
    }
}

/// Try required properties, root examples, then conditional branches.
/// Each argument object gets its own budget and must pass the full schema.
pub fn synthesize(schema: &Value) -> Option<Value> {
    let validator = crate::schema::compile(schema).ok()?;
    let candidate = |scopes: &[&Value]| {
        object_value(scopes, schema, 0, &mut InputBudget::new())
            .filter(|arguments| validator.is_valid(arguments))
    };
    if let Some(arguments) = candidate(&[schema]) {
        return Some(arguments);
    }
    if let Some(examples) = schema.get("examples").and_then(Value::as_array) {
        for example in examples {
            if example.is_object()
                && InputBudget::new().value(example, 0).is_some()
                && validator.is_valid(example)
            {
                return Some(example.clone());
            }
        }
    }

    // Only the then candidate adds fields required by the condition.
    // Both candidates keep every root requirement, even those tested by if.
    let condition = schema.get("if")?;
    candidate(&[&schema["then"], schema, condition])
        .or_else(|| candidate(&[schema.get("else")?, schema]))
}

/// Combine required names across the applicable schemas. Prefer a branch's
/// property rule, falling back to the other scopes if it only adds constraints.
fn object_value(
    scopes: &[&Value],
    root: &Value,
    depth: usize,
    budget: &mut InputBudget,
) -> Option<Value> {
    if depth > MAX_SCHEMA_DEPTH {
        return None;
    }
    budget.charge(2)?;
    let mut arguments = serde_json::Map::new();
    for name in scopes
        .iter()
        .filter_map(|scope| scope.get("required")?.as_array())
        .flatten()
    {
        let name = name.as_str()?;
        if arguments.contains_key(name) {
            continue;
        }
        budget.charge(name.len().checked_mul(6)?.checked_add(4)?)?;
        let value = scopes.iter().find_map(|scope| {
            let property = scope.get("properties")?.get(name)?;
            let mut remaining = *budget;
            let value = synthesize_value(property, root, depth + 1, &mut remaining)?;
            *budget = remaining;
            Some(value)
        })?;
        arguments.insert(name.to_owned(), value);
    }
    Some(Value::Object(arguments))
}

/// One value, first rule that applies: `$ref`; `const`, the first `enum`
/// member, `default`, or the first of `examples`; the first `anyOf` or
/// `oneOf` branch; then by type.
fn synthesize_value(
    schema: &Value,
    root: &Value,
    depth: usize,
    budget: &mut InputBudget,
) -> Option<Value> {
    if depth > MAX_SCHEMA_DEPTH {
        return None;
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let target = root.pointer(reference.strip_prefix('#')?)?;
        return synthesize_value(target, root, depth + 1, budget);
    }
    for key in ["const", "enum", "default", "examples"] {
        let Some(value) = schema.get(key) else {
            continue;
        };
        let value = match key {
            "enum" | "examples" => value.as_array()?.first()?,
            _ => value,
        };
        budget.value(value, depth)?;
        return Some(value.clone());
    }
    if let Some(branch) = schema
        .get("anyOf")
        .or_else(|| schema.get("oneOf"))
        .and_then(Value::as_array)
        .and_then(|branches| branches.first())
    {
        return synthesize_value(branch, root, depth + 1, budget);
    }
    let kind = match schema.get("type") {
        Some(Value::String(kind)) => kind.as_str(),
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .find(|kind| *kind != "null")?,
        _ => return None,
    };
    match kind {
        "string" => string_value(schema, budget),
        "integer" | "number" => {
            budget.charge(32)?;
            Some(number_value(schema))
        }
        "boolean" => {
            budget.charge(5)?;
            Some(json!(false))
        }
        "array" => {
            let count = schema.get("minItems").and_then(Value::as_u64).unwrap_or(0);
            if count > MAX_ARRAY_ITEMS {
                return None;
            }
            let count = usize::try_from(count).ok()?;
            budget.charge(2 + count)?;
            if count == 0 {
                return Some(json!([]));
            }
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(synthesize_value(
                    schema.get("items")?,
                    root,
                    depth + 1,
                    budget,
                )?);
            }
            Some(Value::Array(items))
        }
        "object" => object_value(&[schema], root, depth, budget),
        "null" => {
            budget.charge(4)?;
            Some(Value::Null)
        }
        _ => None,
    }
}

fn string_value(schema: &Value, budget: &mut InputBudget) -> Option<Value> {
    let formatted = match schema.get("format").and_then(Value::as_str) {
        Some("date-time") => Some("2026-01-01T00:00:00Z"),
        Some("date") => Some("2026-01-01"),
        Some("uri") => Some("https://example.com"),
        Some("email") => Some("user@example.com"),
        Some("uuid") => Some("00000000-0000-4000-8000-000000000000"),
        _ => None,
    };
    if let Some(value) = formatted {
        budget.charge(value.len() + 2)?;
        return Some(json!(value));
    }
    if schema.get("pattern").is_some() {
        return None;
    }
    let min = schema.get("minLength").and_then(Value::as_u64).unwrap_or(0);
    if min > MAX_STRING_BYTES {
        return None;
    }
    let min = usize::try_from(min).ok()?;
    let max = schema
        .get("maxLength")
        .and_then(Value::as_u64)
        .map(|max| usize::try_from(max).unwrap_or(usize::MAX));
    budget.charge(min.max(7) + 2)?;
    let mut value = String::from("mcpeval");
    while value.len() < min {
        value.push('x');
    }
    if let Some(max) = max {
        value.truncate(max);
    }
    Some(json!(value))
}

fn number_value(schema: &Value) -> Value {
    let minimum = schema.get("minimum").and_then(Value::as_f64);
    let exclusive = schema
        .get("exclusiveMinimum")
        .and_then(Value::as_f64)
        .map(|bound| bound + 1.0);
    let mut value = minimum.or(exclusive).unwrap_or(1.0);
    if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64) {
        value = value.min(maximum);
    }
    if value.fract() == 0.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// Arguments that violate `schema`, first rule that applies: omit the
/// required properties; else wrong-type the first typed property by name;
/// else an unknown property when the schema forbids extras. None when the
/// schema admits every input.
pub fn invalid_arguments(schema: &Value) -> Option<Value> {
    if !crate::init::zero_required(schema) {
        return Some(json!({}));
    }
    let typed = schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .find_map(|(name, property)| {
            property
                .get("type")
                .and_then(Value::as_str)
                .map(|kind| (name, kind))
        });
    if let Some((name, kind)) = typed {
        let wrong = if kind == "string" {
            json!(12345)
        } else {
            json!("mcpeval")
        };
        let mut arguments = serde_json::Map::new();
        arguments.insert(name.clone(), wrong);
        return Some(Value::Object(arguments));
    }
    (schema.get("additionalProperties") == Some(&Value::Bool(false)))
        .then(|| json!({"mcpeval_unknown": 1}))
}

/// The parameters a refusal of `arguments` should name: the required ones
/// when the call omitted them all, otherwise the ones it sent.
fn cited_parameters(schema: &Value, arguments: &Value) -> Vec<String> {
    let sent: Vec<String> = arguments
        .as_object()
        .into_iter()
        .flat_map(|object| object.keys().cloned())
        .collect();
    if !sent.is_empty() {
        return sent;
    }
    schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// Whether `message` contains one of `names` as a whole identifier, ASCII
/// case-insensitively. The message is read in memory and never kept.
fn names_parameter(message: &str, names: &[String]) -> bool {
    let haystack = message.to_ascii_lowercase();
    let identifier = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    names.iter().any(|name| {
        let needle = name.to_ascii_lowercase();
        !needle.is_empty()
            && haystack.match_indices(&needle).any(|(start, _)| {
                let end = start + needle.len();
                let before = start
                    .checked_sub(1)
                    .and_then(|index| haystack.as_bytes().get(index));
                let after = haystack.as_bytes().get(end);
                !before.is_some_and(|byte| identifier(*byte))
                    && !after.is_some_and(|byte| identifier(*byte))
            })
    })
}

/// Invalid arguments must be refused with an `isError` result whose text
/// names the offending parameter, so the model can correct its call. A
/// -32602 protocol error, which most clients do not show the model, or text
/// that names no parameter earns partial credit.
fn honesty_of(response: &ToolResponse, cited: &[String]) -> Honesty {
    match response {
        ToolResponse::Error { code: -32602, .. } => {
            Honesty::Partial(CheckReason::HonestyProtocolError)
        }
        ToolResponse::Error { payload, .. }
            if payload.get("code").and_then(Value::as_str) == Some("tool-error") =>
        {
            let message = payload
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if message.is_empty() || message == crate::mcp_client::UNTEXTED_TOOL_ERROR {
                Honesty::Dishonest(CheckReason::HonestyEmptyError)
            } else if names_parameter(message, cited) {
                Honesty::Honest
            } else {
                Honesty::Partial(CheckReason::HonestyUnnamedParameter)
            }
        }
        ToolResponse::Error { .. } => Honesty::Dishonest(CheckReason::HonestyWrongCode),
        ToolResponse::Success(_) => Honesty::Dishonest(CheckReason::HonestyAcceptedInvalid),
    }
}

/// One call with schema-violating arguments, then `ping`: the session must
/// answer after the refusal. Any JSON-RPC reply to `ping` counts; whether
/// `ping` itself is implemented is the protocol area's check.
fn probe_honesty(
    client: &mut Option<ProbeClient>,
    target: &ClientTarget,
    tool: &ToolDefinition,
) -> Option<Honesty> {
    let arguments = invalid_arguments(&tool.input_schema)?;
    if client.is_none() {
        *client = reconnect(target);
    }
    let failed = Some(Honesty::Dishonest(CheckReason::HonestyCallFailed));
    let Some(active) = client.as_mut() else {
        return failed;
    };
    let Ok((response, _)) = active.call_tool_observing(
        &tool.name,
        &arguments,
        &mut |_, _| None,
        MAX_SERVER_REQUESTS,
    ) else {
        *client = reconnect(target);
        return failed;
    };
    if active.ping().is_err() {
        *client = reconnect(target);
        return failed;
    }
    Some(honesty_of(
        &response,
        &cited_parameters(&tool.input_schema, &arguments),
    ))
}

/// Most values a run keeps from successful results, and the longest one.
const MAX_HARVEST: usize = 256;
const MAX_HARVEST_BYTES: usize = 256;
/// Last words of parameter names a bare value from a result may fill.
const IDENTIFIER_WORDS: [&str; 7] = ["id", "uri", "url", "path", "name", "key", "slug"];

/// Scalars read from successful results, so a tool the schema alone cannot
/// feed can be called with a value another tool returned. Held in memory for
/// one run and never reported.
#[derive(Debug, Default)]
struct Harvest {
    /// The words of the key each value was found under; None for a bare
    /// value, such as a line of plain text.
    values: Vec<(Option<Vec<String>>, Value)>,
}

impl Harvest {
    /// `structuredContent`, and text content that is a JSON object or array
    /// or else lines without whitespace.
    fn collect(&mut self, result: &Value) {
        if let Some(structured) = result.get("structuredContent") {
            self.walk(None, structured, 0);
        }
        let texts = result
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("text").and_then(Value::as_str));
        for text in texts {
            match serde_json::from_str::<Value>(text) {
                Ok(value @ (Value::Object(_) | Value::Array(_))) => self.walk(None, &value, 0),
                _ => {
                    for line in text.lines().map(str::trim) {
                        self.offer(None, json!(line));
                    }
                }
            }
        }
    }

    fn walk(&mut self, key: Option<&str>, value: &Value, depth: usize) {
        if depth > MAX_SCHEMA_DEPTH {
            return;
        }
        match value {
            Value::Object(entries) => {
                for (key, value) in entries {
                    self.walk(Some(key), value, depth + 1);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.walk(key, item, depth + 1);
                }
            }
            Value::String(_) | Value::Number(_) => self.offer(key.map(words), value.clone()),
            _ => {}
        }
    }

    fn offer(&mut self, key: Option<Vec<String>>, value: Value) {
        let usable = match &value {
            Value::String(text) => {
                !text.is_empty()
                    && text.len() <= MAX_HARVEST_BYTES
                    && (key.is_some() || !text.contains(char::is_whitespace))
            }
            Value::Number(_) => true,
            _ => false,
        };
        if usable
            && self.values.len() < MAX_HARVEST
            && !self
                .values
                .iter()
                .any(|(seen, kept)| *seen == key && *kept == value)
        {
            self.values.push((key, value));
        }
    }

    /// Values for parameter `name`, best first: found under the same key;
    /// under a key with the same last word when one of the two is that word
    /// alone (`id` and `record_id`); then bare values, when the name ends in
    /// an identifier word.
    fn candidates(&self, name: &str) -> Vec<&Value> {
        let wanted = words(name);
        let Some(last) = wanted.last() else {
            return Vec::new();
        };
        let identifier = IDENTIFIER_WORDS.contains(&last.as_str());
        let mut ranked: Vec<(u8, &Value)> = self
            .values
            .iter()
            .filter_map(|(key, value)| {
                let rank = match key {
                    Some(key) if *key == wanted => 0,
                    Some(key)
                        if key.last() == Some(last) && (key.len() == 1 || wanted.len() == 1) =>
                    {
                        1
                    }
                    None if identifier => 2,
                    _ => return None,
                };
                Some((rank, value))
            })
            .collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        ranked.into_iter().map(|(_, value)| value).collect()
    }

    /// `synthesized` with each required parameter set to the first harvested
    /// value the schema accepts there; None when no parameter changed.
    fn feed(&self, schema: &Value, synthesized: &Value) -> Option<Value> {
        let validator = crate::schema::compile(schema).ok()?;
        let mut arguments = synthesized.clone();
        let mut fed = false;
        let required = schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        for name in required {
            let original = arguments.get(name)?.clone();
            for candidate in self.candidates(name) {
                if *candidate == original {
                    continue;
                }
                arguments[name] = candidate.clone();
                if validator.is_valid(&arguments) {
                    fed = true;
                    break;
                }
                arguments[name] = original.clone();
            }
        }
        fed.then_some(arguments)
    }
}

/// `recordId`, `record_id` and `record-id` all read as `["record", "id"]`.
fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut after_lower = false;
    for character in name.chars() {
        if !character.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            after_lower = false;
            continue;
        }
        if character.is_uppercase() && after_lower {
            words.push(std::mem::take(&mut current));
        }
        after_lower = character.is_lowercase() || character.is_numeric();
        current.extend(character.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// `repeats` calls with `arguments`. A call that does not complete costs
/// this tool and the next tool starts on a fresh connection. Successful
/// results feed `harvest`.
fn exercise_tool(
    client: &mut Option<ProbeClient>,
    target: &ClientTarget,
    tool: &ToolDefinition,
    arguments: &Value,
    repeats: usize,
    harvest: &mut Harvest,
) -> (Exercise, CallCounts) {
    let mut calls = CallCounts::default();
    let mut outcomes = Vec::with_capacity(repeats);
    let mut latencies = Vec::with_capacity(repeats);
    let validator = tool.declared_output_schema().map(crate::schema::compile);
    let mut output_schema: Option<bool> = None;
    if client.is_none() {
        *client = reconnect(target);
    }
    for _ in 0..repeats {
        let Some(active) = client.as_mut() else {
            return (
                Exercise::NotExercised(CheckReason::CoverageCallFailed),
                calls,
            );
        };
        let started = Instant::now();
        let response = active.call_tool_observing(
            &tool.name,
            arguments,
            &mut |_, _| None,
            MAX_SERVER_REQUESTS,
        );
        let latency_ms = started.elapsed().as_millis() as u64;
        let Ok((response, _)) = response else {
            calls.transport_errors += 1;
            *client = reconnect(target);
            return (
                Exercise::NotExercised(CheckReason::CoverageCallFailed),
                calls,
            );
        };
        let outcome = Outcome::of(&response);
        calls.observe(outcome);
        if let ToolResponse::Success(result) = &response {
            harvest.collect(result);
        }
        if outcome == Outcome::Rejected {
            return (
                Exercise::NotExercised(CheckReason::CoverageRejectedArguments),
                calls,
            );
        }
        if let (ToolResponse::Success(result), Some(validator)) = (&response, &validator) {
            let valid = validator.as_ref().is_ok_and(|validator| {
                result
                    .get("structuredContent")
                    .is_some_and(|value| validator.is_valid(value))
            });
            output_schema = Some(output_schema.unwrap_or(true) && valid);
        }
        outcomes.push(outcome);
        latencies.push(latency_ms);
    }
    latencies.sort_unstable();
    let consistent = outcomes.windows(2).all(|pair| pair[0] == pair[1]);
    (
        Exercise::Exercised {
            consistent,
            median_latency_ms: median(&latencies),
            output_schema,
        },
        calls,
    )
}

/// The median of sorted, non-empty `values`: the mean of the two middle
/// values for an even count.
fn median(values: &[u64]) -> u64 {
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2
    } else {
        values[middle]
    }
}

/// `structuredContent` must satisfy the complete declared output schema.
#[cfg(test)]
fn conforms(schema: &Value, result: &Value) -> bool {
    let Some(structured) = result.get("structuredContent") else {
        return false;
    };
    crate::schema::conforms(schema, structured)
}

/// The first declared string property, by name.
fn string_property(tool: &ToolDefinition) -> Option<String> {
    tool.input_schema
        .get("properties")?
        .as_object()?
        .iter()
        .find(|(_, schema)| schema.get("type").and_then(Value::as_str) == Some("string"))
        .map(|(name, _)| name.clone())
}

/// A synthesized server-level case; a case that cannot complete fails.
fn server_case(
    client: &mut Option<ProbeClient>,
    target: &ClientTarget,
    catalog: &ToolCatalog,
    case: &ProbeCase,
) -> bool {
    if client.is_none() {
        *client = reconnect(target);
    }
    let Some(active) = client.as_mut() else {
        return false;
    };
    match crate::probe::run_unjournaled(case, active, catalog, target, Some(CALL_TIMEOUT)) {
        Ok(report) => report.passed(),
        Err(_) => {
            *client = reconnect(target);
            false
        }
    }
}

/// Protocol conformance, last so its re-handshakes cannot disturb the tool
/// calls. A check that cannot complete fails with `protocol-call-failed`
/// and the next check starts on a fresh connection.
fn protocol_checks(
    client: &mut Option<ProbeClient>,
    target: &ClientTarget,
    catalog: &ToolCatalog,
) -> Vec<(CheckId, Option<CheckReason>)> {
    let failed = Some(CheckReason::ProtocolCallFailed);
    let mut results = Vec::new();
    let unknown_method = raw(client, target, "mcpeval/unknown", json!({})).map(|response| {
        let code = response
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_i64);
        (code != Some(-32601)).then_some(CheckReason::ProtocolUnknownMethodAnswered)
    });
    results.push((
        CheckId::ProtocolUnknownMethod,
        unknown_method.unwrap_or(failed),
    ));
    if client.is_none() {
        *client = reconnect(target);
    }
    let ping = client.as_mut().and_then(|active| active.ping().ok());
    if ping.is_none() {
        *client = reconnect(target);
    }
    let ping = ping.map(|response| {
        (!response.get("result").is_some_and(Value::is_object))
            .then_some(CheckReason::ProtocolPingFailed)
    });
    results.push((CheckId::ProtocolPing, ping.unwrap_or(failed)));
    let unknown_tool = raw(
        client,
        target,
        "tools/call",
        json!({"name": "mcpeval-unknown-tool", "arguments": {}}),
    )
    .map(|response| {
        let refused = response.get("error").is_some()
            || response
                .get("result")
                .and_then(|result| result.get("isError"))
                .and_then(Value::as_bool)
                == Some(true);
        (!refused).then_some(CheckReason::ProtocolUnknownToolAccepted)
    });
    results.push((CheckId::ProtocolUnknownTool, unknown_tool.unwrap_or(failed)));
    let pagination = ProbeCase::Pagination {
        id: "standard-pagination".into(),
        access: Access::ReadOnly,
        max_pages: MAX_PAGES as u64,
    };
    results.push((
        CheckId::ProtocolPagination,
        reason_of(client, target, catalog, &pagination, |_| {
            CheckReason::ProtocolPaginationInvalid
        }),
    ));
    let declares_surfaces = client
        .as_ref()
        .and_then(ProbeClient::capabilities)
        .is_some_and(|capabilities| {
            capabilities.get("resources").is_some() || capabilities.get("prompts").is_some()
        });
    if declares_surfaces {
        let surfaces = ProbeCase::SurfaceListing {
            id: "standard-surfaces".into(),
            access: Access::ReadOnly,
            max_pages: MAX_PAGES as u64,
        };
        results.push((
            CheckId::ProtocolSurfaces,
            reason_of(client, target, catalog, &surfaces, |_| {
                CheckReason::ProtocolSurfaceInvalid
            }),
        ));
    }
    let negotiation = ProbeCase::ProtocolNegotiation {
        id: "standard-negotiation".into(),
        access: Access::ReadOnly,
        bogus_version: "2000-01-01".into(),
    };
    results.push((
        CheckId::ProtocolNegotiation,
        reason_of(
            client,
            target,
            catalog,
            &negotiation,
            |reason| match reason {
                FailureReason::NegotiationEchoedUnknown => {
                    CheckReason::ProtocolNegotiationEchoedUnknown
                }
                FailureReason::NegotiationInconsistentSupport => {
                    CheckReason::ProtocolNegotiationInconsistentSupport
                }
                _ => CheckReason::ProtocolNegotiationInvalidVersion,
            },
        ),
    ));
    if let Some((endpoint, allow_remote)) = target.http_endpoint() {
        results.extend(http_checks(target, endpoint, allow_remote));
    }
    results
}

/// The foreign origin a loopback server must refuse.
const FOREIGN_ORIGIN: &str = "https://mcpeval.invalid";

/// Streamable HTTP transport security, each on a fresh `initialize`:
/// - a loopback server refuses a foreign `Origin` with 403, against DNS
///   rebinding;
/// - when credentials are configured and a request without them gets 401,
///   the 401 carries a `Bearer` challenge and protected resource metadata
///   (RFC 9728) names the endpoint and only usable authorization servers.
fn http_checks(
    target: &ClientTarget,
    endpoint: &str,
    allow_remote: bool,
) -> Vec<(CheckId, Option<CheckReason>)> {
    let mut results = Vec::new();
    let status = |origin, credentials| {
        target.budget.acquire().ok()?;
        crate::http_client::opening_status(
            endpoint,
            allow_remote,
            origin,
            credentials,
            target.stateless(),
            target.budget.timeout(CALL_TIMEOUT).ok()?,
        )
        .ok()
    };
    if crate::http_client::is_loopback_endpoint(endpoint) {
        let reason = match status(Some(FOREIGN_ORIGIN), true) {
            Some((403, _)) => None,
            Some(_) => Some(CheckReason::ProtocolOriginAccepted),
            None => Some(CheckReason::ProtocolCallFailed),
        };
        results.push((CheckId::ProtocolOrigin, reason));
    }
    let credentialed =
        crate::http_client::credential_headers().is_ok_and(|headers| !headers.is_empty());
    if credentialed {
        if let Some((401, challenge)) = status(None, false) {
            let (bearer, metadata) = challenge
                .as_deref()
                .map_or((false, None), crate::http_client::bearer_challenge);
            let reason = if !bearer {
                Some(CheckReason::ProtocolAuthNoChallenge)
            } else if !crate::http_client::has_resource_metadata(
                endpoint,
                metadata.as_deref(),
                CALL_TIMEOUT,
                &target.budget,
            ) {
                Some(CheckReason::ProtocolAuthNoMetadata)
            } else {
                None
            };
            results.push((CheckId::ProtocolAuthChallenge, reason));
        }
    }
    results
}

/// One raw request; None when it did not complete, after which the next
/// request starts on a fresh connection.
fn raw(
    client: &mut Option<ProbeClient>,
    target: &ClientTarget,
    method: &str,
    params: Value,
) -> Option<Value> {
    if client.is_none() {
        *client = reconnect(target);
    }
    let response = client.as_mut()?.raw_request(method, params);
    if response.is_err() {
        *client = reconnect(target);
    }
    response.ok()
}

/// Run a reused probe case; its failure maps to a check reason.
fn reason_of(
    client: &mut Option<ProbeClient>,
    target: &ClientTarget,
    catalog: &ToolCatalog,
    case: &ProbeCase,
    map: impl Fn(FailureReason) -> CheckReason,
) -> Option<CheckReason> {
    if client.is_none() {
        *client = reconnect(target);
    }
    let Some(active) = client.as_mut() else {
        return Some(CheckReason::ProtocolCallFailed);
    };
    match crate::probe::run_unjournaled(case, active, catalog, target, Some(CALL_TIMEOUT)) {
        Ok(report) => match report.reason {
            None => None,
            Some(reason) if reason.is_transport() => Some(CheckReason::ProtocolCallFailed),
            Some(reason) => Some(map(reason)),
        },
        Err(_) => {
            *client = reconnect(target);
            Some(CheckReason::ProtocolCallFailed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(entry: Value) -> ToolDefinition {
        crate::mcp_client::tool_definition(&entry).unwrap()
    }

    fn annotated(annotations: Value) -> ToolDefinition {
        definition(
            json!({"name": "t", "inputSchema": {"type": "object"}, "annotations": annotations}),
        )
    }

    #[test]
    fn the_call_timeout_clears_round_operation_durations() {
        // The reference server's long-running tool works for its default
        // 10 s; a 10 s timeout made it a coin flip on every machine.
        assert!(CALL_TIMEOUT >= Duration::from_secs(15));
    }

    #[test]
    fn writers_are_declared_by_either_annotation() {
        assert_eq!(
            ToolClass::of(&annotated(json!({"readOnlyHint": false}))),
            ToolClass::Writer
        );
        assert_eq!(
            ToolClass::of(&annotated(json!({"destructiveHint": true}))),
            ToolClass::Writer
        );
        assert_eq!(
            ToolClass::of(&annotated(
                json!({"readOnlyHint": true, "destructiveHint": true})
            )),
            ToolClass::Writer
        );
        assert_eq!(
            ToolClass::of(&annotated(json!({"readOnlyHint": true}))),
            ToolClass::ReadOnly
        );
        assert_eq!(ToolClass::of(&annotated(json!({}))), ToolClass::Unannotated);
    }

    #[test]
    fn outcomes_separate_rejections_tool_errors_and_protocol_errors() {
        let classify = |envelope: Value| {
            Outcome::of(&crate::mcp_client::classify_tool_response(&envelope).unwrap())
        };
        assert_eq!(
            classify(json!({"result": {"content": []}})),
            Outcome::Success
        );
        assert_eq!(
            classify(
                json!({"result": {"isError": true, "content": [{"type": "text", "text": "no"}]}})
            ),
            Outcome::ToolError
        );
        assert_eq!(
            classify(json!({"error": {"code": -32602, "message": "bad"}})),
            Outcome::Rejected
        );
        assert_eq!(
            classify(json!({"error": {"code": -32001, "message": "busy"}})),
            Outcome::RpcError
        );
    }

    #[test]
    fn output_conformance_needs_structured_content_with_required_fields() {
        let schema = json!({"type": "object", "required": ["a", "b"]});
        assert!(conforms(
            &schema,
            &json!({"structuredContent": {"a": 1, "b": 2}})
        ));
        assert!(!conforms(&schema, &json!({"structuredContent": {"a": 1}})));
        assert!(!conforms(&schema, &json!({"content": []})));
        assert!(conforms(
            &json!({"type": "object"}),
            &json!({"structuredContent": {}})
        ));
    }

    #[test]
    fn synthesized_inputs_must_satisfy_the_full_schema() {
        for schema in [
            json!({"type":"object","required":["x"],"properties":{"x":{"type":"integer","default":"bad"}}}),
            json!({"type":"object","required":["x"],"properties":{"x":{"type":"integer","minimum":1,"multipleOf":2}}}),
            json!({"type":"object","required":["x"],"properties":{"x":{"type":"string","format":"uuid","minLength":40}}}),
        ] {
            assert!(
                synthesize(&schema).is_none(),
                "invalid candidate must not reach a server: {schema}"
            );
        }
    }

    #[test]
    fn synthesis_refuses_schema_driven_allocation_amplification() {
        for property in [
            json!({"type":"string","minLength":1_000_000}),
            json!({"type":"array","minItems":300,"items":{"type":"integer"}}),
            json!({"type":"array","minItems":100,"items":{"type":"string","minLength":1000}}),
            json!({"default":"x".repeat(100_000)}),
        ] {
            let schema = json!({"type":"object","required":["x"],"properties":{"x":property}});
            assert!(
                synthesize(&schema).is_none(),
                "oversized generated input accepted"
            );
        }
    }

    #[test]
    fn output_conformance_checks_nested_types_constraints_and_local_references() {
        let schema = json!({"type":"object","required":["data"],"properties":{"data":{"$ref":"#/$defs/item"}},"$defs":{"item":{"type":"object","required":["count"],"properties":{"count":{"type":"integer","minimum":1}},"additionalProperties":false}}});
        assert!(conforms(
            &schema,
            &json!({"structuredContent":{"data":{"count":1}}})
        ));
        for value in [
            json!({"data":{"count":"bad"}}),
            json!({"data":{"count":0}}),
            json!({"data":{"count":1,"extra":true}}),
        ] {
            assert!(!conforms(&schema, &json!({"structuredContent":value})));
        }
        assert!(!conforms(
            &json!({"$ref":"file:///FICTITIOUS_SCHEMA.json"}),
            &json!({"structuredContent":{}})
        ));
    }

    #[test]
    fn catalog_facts_count_presence_only() {
        let tool = definition(json!({
            "name": "t",
            "description": "Forty-one characters of useful description",
            "inputSchema": {"type": "object", "properties": {
                "a": {"type": "string", "description": "A"},
                "b": {"enum": [1, 2]},
                "c": {}
            }},
            "annotations": {"readOnlyHint": true}
        }));
        assert_eq!(
            CatalogFacts::of(&tool),
            CatalogFacts {
                description_chars: 42,
                properties: 3,
                described_properties: 1,
                typed_properties: 2,
                read_only_declared: true,
                destructive_declared: false,
                output_schema: false,
                name_off_spec: false,
                schema_root_unportable: false,
                description_duplicated: false,
                hidden_characters: 0,
                injection_phrases: 0,
                cross_tool_references: 0,
            }
        );
    }

    #[test]
    fn descriptions_count_as_duplicates_from_85_percent_shared_words() {
        let words = |count: u64| (0..count).collect::<Vec<u64>>();
        // 11 shared of 12 distinct: 0.92.
        assert!(near_duplicate(&words(11), &words(12)));
        // 10 shared of 12 distinct: 0.83.
        assert!(!near_duplicate(
            &words(10),
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 99, 100]
        ));
        assert!(!near_duplicate(&[], &[]));
    }

    #[test]
    fn synthesis_follows_the_standard_rules_in_order() {
        let schema = json!({
            "type": "object",
            "required": ["kind", "fixed", "day", "at", "site", "mail", "key", "limit", "ratio",
                         "flag", "tags", "empty", "name", "filter", "pick", "code_or"],
            "properties": {
                "kind": {"type": "string", "enum": ["alpha", "beta"]},
                "fixed": {"const": 7},
                "day": {"type": "string", "format": "date"},
                "at": {"type": "string", "format": "date-time"},
                "site": {"type": "string", "format": "uri"},
                "mail": {"type": "string", "format": "email"},
                "key": {"type": "string", "format": "uuid"},
                "limit": {"type": "integer", "minimum": 5},
                "ratio": {"type": "number", "exclusiveMinimum": 0},
                "flag": {"type": "boolean"},
                "tags": {"type": "array", "minItems": 2, "items": {"type": "string", "default": "t"}},
                "empty": {"type": "array", "items": {"type": "string"}},
                "name": {"type": "string", "minLength": 10},
                "filter": {"$ref": "#/$defs/filter"},
                "pick": {"anyOf": [{"type": "integer"}, {"type": "string"}]},
                "code_or": {"type": ["null", "string"], "examples": ["x"]}
            },
            "$defs": {"filter": {"type": "object", "required": ["field"],
                                 "properties": {"field": {"type": "string"}}}}
        });
        assert_eq!(
            synthesize(&schema),
            Some(json!({
                "kind": "alpha", "fixed": 7, "day": "2026-01-01", "at": "2026-01-01T00:00:00Z",
                "site": "https://example.com", "mail": "user@example.com",
                "key": "00000000-0000-4000-8000-000000000000", "limit": 5, "ratio": 1,
                "flag": false, "tags": ["t", "t"], "empty": [], "name": "mcpevalxxx",
                "filter": {"field": "mcpeval"}, "pick": 1, "code_or": "x"
            }))
        );
        let patterned = json!({"type": "object", "required": ["code"],
                               "properties": {"code": {"type": "string", "pattern": "^[A-Z]{3}$"}}});
        assert_eq!(synthesize(&patterned), None);
        let undeclared = json!({"type": "object", "required": ["ghost"], "properties": {}});
        assert_eq!(synthesize(&undeclared), None);
        let short = json!({"type": "object", "required": ["s"],
                           "properties": {"s": {"type": "string", "maxLength": 3}}});
        assert_eq!(synthesize(&short), Some(json!({"s": "mcp"})));
        // A self-referencing schema stops at the depth bound.
        let endless = json!({"type": "object", "required": ["next"],
                             "properties": {"next": {"$ref": "#"}}});
        assert_eq!(synthesize(&endless), None);
        assert_eq!(synthesize(&json!({"type": "object"})), Some(json!({})));
    }

    #[test]
    fn synthesis_satisfies_if_then_else_scope() {
        let schema = json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": {"type": "string", "minLength": 1},
                "workflowHandle": {"type": "string", "minLength": 35, "maxLength": 35},
                "sessionId": {"type": "string", "format": "uuid"},
                "pageId": {"type": "string", "format": "uuid"},
                "workflowId": {"type": "string", "format": "uuid"}
            },
            "if": {"required": ["workflowHandle"]},
            "then": {"properties": {"sessionId": false, "pageId": false, "workflowId": false}},
            "else": {"required": ["sessionId", "pageId", "workflowId"]}
        });
        let synthesized = synthesize(&schema).expect("if/then/else scope must synthesize");
        assert!(
            crate::schema::conforms(&schema, &synthesized),
            "{synthesized}"
        );
        assert_eq!(synthesized["url"], "mcpeval");
        assert!(synthesized.get("workflowHandle").is_some());
        assert!(synthesized.get("sessionId").is_none());

        let optional = json!({
            "type": "object",
            "required": [],
            "properties": {
                "workflowHandle": {"type": "string", "minLength": 35, "maxLength": 35},
                "sessionId": {"type": "string"},
                "pageId": {"type": "string"},
                "workflowId": {"type": "string"}
            },
            "additionalProperties": false,
            "if": {"required": ["workflowHandle"]},
            "then": {"properties": {"sessionId": false, "pageId": false, "workflowId": false}},
            "else": {"required": ["sessionId", "pageId", "workflowId"]}
        });
        let synthesized = synthesize(&optional).expect("optional XOR scope must synthesize");
        assert!(
            crate::schema::conforms(&optional, &synthesized),
            "{synthesized}"
        );
    }

    #[test]
    fn synthesis_uses_a_conforming_schema_example() {
        let schema = json!({
            "type": "object",
            "properties": {
                "workflowHandle": {"type": "string", "minLength": 35, "maxLength": 35}
            },
            "examples": [{"workflowHandle": "wf_0123456789abcdef0123456789abcdef"}],
            "if": {"required": ["workflowHandle"]},
            "then": {"properties": {"sessionId": false}},
            "else": {"required": ["sessionId"], "properties": {"sessionId": {"type": "string"}}}
        });
        assert_eq!(
            synthesize(&schema),
            Some(json!({"workflowHandle": "wf_0123456789abcdef0123456789abcdef"}))
        );
    }

    #[test]
    fn synthesis_skips_non_object_invalid_and_oversized_examples() {
        // Without an explicit type, even null satisfies minProperties.
        let mut schema = json!({
            "properties": {"q": {"type": "string"}},
            "minProperties": 1,
            "examples": [null, 1, [], {"q": 1}, {"q": "x".repeat(11_000)}]
        });
        assert_eq!(synthesize(&schema), None);
        schema["examples"]
            .as_array_mut()
            .unwrap()
            .push(json!({"q": "ok"}));
        assert_eq!(synthesize(&schema), Some(json!({"q": "ok"})));
    }

    #[test]
    fn synthesis_can_use_an_example_when_a_required_value_has_no_rule() {
        let schema = json!({
            "type": "object", "required": ["code"],
            "properties": {"code": {"type": "string", "pattern": "^[A-Z]{3}$"}},
            "examples": [{"code": "ABC"}]
        });
        assert_eq!(synthesize(&schema), Some(json!({"code": "ABC"})));
    }

    #[test]
    fn synthesis_keeps_root_requirements_in_else() {
        let schema = json!({
            "type": "object", "required": ["kind"],
            "properties": {
                "kind": {"enum": ["local", "remote"]},
                "url": {"type": "string"},
                "path": {"type": "string"}
            },
            "if": {"required": ["kind"], "properties": {"kind": {"const": "remote"}}},
            "then": {"required": ["url"]},
            "else": {"required": ["path"]}
        });
        assert_eq!(
            synthesize(&schema),
            Some(json!({"kind": "local", "path": "mcpeval"}))
        );
    }

    #[test]
    fn synthesis_uses_branch_properties_and_resolves_refs_at_the_root() {
        let schema = json!({
            "type": "object",
            "if": {"required": ["flag"]},
            "then": false,
            "else": {"required": ["n"], "properties": {"n": {"type": "integer"}}}
        });
        assert_eq!(synthesize(&schema), Some(json!({"n": 1})));

        let schema = json!({
            "type": "object",
            "$defs": {"count": {"type": "integer", "minimum": 3}},
            "if": {"required": ["flag"], "properties": {"flag": {"const": true}}},
            "then": {"required": ["n"], "properties": {"n": {"$ref": "#/$defs/count"}}},
            "else": false
        });
        assert_eq!(synthesize(&schema), Some(json!({"flag": true, "n": 3})));
    }

    #[test]
    fn synthesis_budgets_each_conditional_candidate_independently() {
        let schema = json!({
            "type": "object", "required": ["data"],
            "properties": {
                "data": {"type": "array", "minItems": 3,
                         "items": {"type": "string", "minLength": 11_000}},
                "flag": {"type": "boolean"}, "n": {"type": "integer"}
            },
            "if": {"required": ["flag"]},
            "then": false,
            "else": {"required": ["n"]}
        });
        let arguments = synthesize(&schema).unwrap();
        assert_eq!(arguments["n"], 1);
        assert_eq!(arguments["data"][2].as_str().unwrap().len(), 11_000);
        assert!(crate::schema::conforms(&schema, &arguments));
    }

    #[test]
    fn invalid_arguments_follow_the_standard_order() {
        // Omit the required properties first.
        assert_eq!(
            invalid_arguments(&json!({
                "type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}
            })),
            Some(json!({}))
        );
        // Else wrong-type the first typed property by name.
        assert_eq!(
            invalid_arguments(
                &json!({"type": "object", "properties": {"city": {"type": "string"}}})
            ),
            Some(json!({"city": 12345}))
        );
        assert_eq!(
            invalid_arguments(&json!({"type": "object", "properties": {
                "port": {"type": "integer"}, "host": {"description": "untyped"}
            }})),
            Some(json!({"port": "mcpeval"}))
        );
        // Else an unknown property the schema forbids.
        assert_eq!(
            invalid_arguments(&json!({"type": "object", "additionalProperties": false})),
            Some(json!({"mcpeval_unknown": 1}))
        );
        // A schema that admits every input cannot be violated.
        assert_eq!(
            invalid_arguments(&json!({"type": "object", "properties": {"x": {}}})),
            None
        );
        assert_eq!(invalid_arguments(&json!({"type": "object"})), None);
    }

    #[test]
    fn honesty_needs_a_refusal_with_words() {
        let cited = ["city".to_owned()];
        let judge = |envelope: Value| {
            honesty_of(
                &crate::mcp_client::classify_tool_response(&envelope).unwrap(),
                &cited,
            )
        };
        assert_eq!(
            judge(json!({"error": {"code": -32602, "message": "city must be a string"}})),
            Honesty::Partial(CheckReason::HonestyProtocolError)
        );
        assert_eq!(
            judge(json!({"result": {"isError": true, "content": [
                {"type": "text", "text": "City must be a string"}
            ]}})),
            Honesty::Honest
        );
        assert_eq!(
            judge(json!({"result": {"isError": true, "content": [
                {"type": "text", "text": "invalid arguments at /city: wrong type"}
            ]}})),
            Honesty::Honest
        );
        assert_eq!(
            judge(json!({"result": {"isError": true, "content": [
                {"type": "text", "text": "the velocity argument is invalid"}
            ]}})),
            Honesty::Partial(CheckReason::HonestyUnnamedParameter)
        );
        assert_eq!(
            judge(json!({"result": {"isError": true, "content": []}})),
            Honesty::Dishonest(CheckReason::HonestyEmptyError)
        );
        assert_eq!(
            judge(json!({"result": {"isError": true, "content": [{"type": "text", "text": ""}]}})),
            Honesty::Dishonest(CheckReason::HonestyEmptyError)
        );
        assert_eq!(
            judge(json!({"result": {"content": []}})),
            Honesty::Dishonest(CheckReason::HonestyAcceptedInvalid)
        );
        assert_eq!(
            judge(json!({"error": {"code": -32603, "message": "boom"}})),
            Honesty::Dishonest(CheckReason::HonestyWrongCode)
        );
        // Every text block counts, wherever it sits in the content.
        assert_eq!(
            judge(json!({"result": {"isError": true, "content": [
                {"type": "image", "data": "AAAA", "mimeType": "image/png"},
                {"type": "text", "text": "City must be a string"}
            ]}})),
            Honesty::Honest
        );
        assert_eq!(
            judge(json!({"result": {"isError": true, "content": [
                {"type": "text", "text": "invalid arguments"},
                {"type": "text", "text": "city must be a string"}
            ]}})),
            Honesty::Honest
        );
    }

    #[test]
    fn median_latency_averages_the_middle_pair_of_an_even_count() {
        assert_eq!(median(&[0, 0, 180, 180]), 90);
        assert_eq!(median(&[10, 20, 400]), 20);
        assert_eq!(median(&[7]), 7);
    }

    #[test]
    fn a_refusal_should_name_what_the_call_sent_or_the_required_fields_it_omitted() {
        let schema = json!({"type": "object", "required": ["a", "b"], "properties": {
            "a": {"type": "string"}, "b": {"type": "integer"}
        }});
        assert_eq!(cited_parameters(&schema, &json!({})), ["a", "b"]);
        assert_eq!(cited_parameters(&schema, &json!({"b": "x"})), ["b"]);
        assert!(cited_parameters(&json!({"type": "object"}), &json!({})).is_empty());
    }

    #[test]
    fn chained_values_fill_matching_identifiers_the_schema_accepts() {
        let mut harvest = Harvest::default();
        harvest.collect(&json!({
            "content": [{"type": "text", "text": "plain-7\ntwo words"}],
            "structuredContent": {"items": [{"id": "rec-1", "count": 3}]}
        }));
        let schema = |name: &str| {
            json!({"type": "object", "required": [name], "properties": {
                name: {"type": "string", "pattern": "^[a-z]+-[0-9]$"}
            }})
        };
        let fed = |name: &str| harvest.feed(&schema(name), &json!({name: "mcpeval"}));
        // A keyed value beats a bare one; `id` feeds `record_id`/`recordId`.
        assert_eq!(fed("id"), Some(json!({"id": "rec-1"})));
        assert_eq!(fed("recordId"), Some(json!({"recordId": "rec-1"})));
        // Bare lines feed identifier-like names only.
        assert_eq!(fed("slug"), Some(json!({"slug": "plain-7"})));
        assert_eq!(fed("query"), None);
        // A value the schema refuses is never sent.
        let integer = json!({"type": "object", "required": ["id"], "properties": {
            "id": {"type": "integer"}
        }});
        assert_eq!(harvest.feed(&integer, &json!({"id": 1})), None);
        assert_eq!(words("recordID_v2-name"), ["record", "id", "v2", "name"]);
    }

    #[test]
    fn the_payload_field_is_the_first_string_property_by_name() {
        let tool = definition(
            json!({"name": "t", "inputSchema": {"type": "object", "properties": {
                "c": {"type": "string"}, "a": {"type": "integer"}, "b": {"type": "string"}
            }}}),
        );
        assert_eq!(string_property(&tool).as_deref(), Some("b"));
        assert_eq!(string_property(&annotated(json!({}))), None);
    }
}
