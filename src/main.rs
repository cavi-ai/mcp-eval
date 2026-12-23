mod cli;

use anyhow::Context;
use clap::Parser;

fn render_sarif(
    server: &str,
    report: &mcpeval::probe::ProbeReport,
    manifest: &std::path::Path,
) -> String {
    let cwd = std::env::current_dir().ok();
    let uri = mcpeval::sarif::manifest_uri(manifest, cwd.as_deref());
    let text = std::fs::read_to_string(manifest).ok();
    mcpeval::sarif::render_sarif(
        server,
        report,
        &mcpeval::sarif::ManifestSource {
            uri: &uri,
            text: text.as_deref(),
        },
    )
}

fn render_probe_text(
    server: &str,
    report: &mcpeval::probe::ProbeReport,
    brief: bool,
    corpus: Option<&mcpeval::corpus::Corpus>,
    price_per_mtok: Option<f64>,
) {
    for case in &report.cases {
        let probe = case.probe.as_str();
        let mut measurements = String::new();
        if let Some(tools) = case.tool_count {
            measurements.push_str(&format!(" tools={tools}"));
        }
        if let Some(bytes) = case.schema_bytes {
            measurements.push_str(&format!(" schema_bytes={bytes}"));
        }
        if let Some(usage) = &case.token_usage {
            measurements.push_str(&format!(" total_tokens={}", usage.total_tokens));
        }
        if let Some(latency_ms) = case.latency_ms {
            measurements.push_str(&format!(" latency_ms={latency_ms}"));
        }
        if let Some(pages) = case.pages {
            measurements.push_str(&format!(" pages={pages}"));
        }
        if let Some(outcome) = case.cancellation_outcome {
            measurements.push_str(&format!(" cancellation_outcome={}", outcome.as_str()));
        }
        if case.passed() {
            println!(
                "{} {probe} pass attempts={}{measurements}",
                case.id, case.attempts
            );
        } else if case.errored() {
            let reason = case.reason.expect("errored case has a reason");
            println!("{} {probe} error reason={}", case.id, reason.as_str());
            if !brief {
                println!("  hint: {}", case.hint().expect("errored case has a hint"));
            }
        } else {
            let reason = case.reason.expect("failed case has a reason");
            if let Some(detail) = case.detail {
                measurements.push_str(&format!(
                    " bound={} limit={} observed={}",
                    detail.bound, detail.limit, detail.observed
                ));
            }
            println!(
                "{} {probe} fail attempts={} first_failure={} reason={}{measurements}",
                case.id,
                case.attempts,
                case.first_failure.expect("failed case has a failure index"),
                reason.as_str()
            );
            if !brief {
                println!("  hint: {}", case.hint().expect("failed case has a hint"));
                if let (mcpeval::probe::FailureReason::TokenBudgetExceeded, Some(usage)) =
                    (reason, &case.token_usage)
                {
                    println!("  heaviest: {}", usage.heaviest());
                }
            }
        }
    }
    if let Some((passed, total)) = report.gate() {
        println!("{server} gate {passed}/{total} passed");
    }
    match (
        &report.readiness,
        report.readiness_error,
        report.legacy_score,
    ) {
        (Some(readiness), _, _) => {
            let areas = readiness
                .areas
                .iter()
                .map(|area| format!("{}={}", area.area.as_str(), area.score))
                .collect::<Vec<_>>()
                .join(" ");
            println!(
                "{server} readiness {}/100 {areas} standard={}",
                readiness.score, readiness.standard
            );
            let surface = &readiness.surface;
            println!(
                "  surface: {} tools, {} read-only, {} writers, {} exercised",
                surface.tools, surface.read_only, surface.writers, surface.exercised
            );
            println!("  assessment: read-only structural checks; semantic correctness requires a reviewed oracle");
            if let Some(scan) = readiness
                .areas
                .iter()
                .find(|area| area.area == mcpeval::score::Area::Catalog)
                .map(|area| &area.measurements)
                .filter(|measurements| !measurements.is_empty())
            {
                let count = |name: &str| {
                    scan.get(name)
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0)
                };
                println!(
                    "  description scan: {} hidden characters, {} injection phrases, {} cross-tool references",
                    count("hidden_characters"),
                    count("injection_phrases"),
                    count("cross_tool_references")
                );
            }
            // One hint per reason: a catalog-wide defect loses a check on
            // every tool.
            let mut hinted = Vec::new();
            for check in readiness.areas.iter().flat_map(|area| &area.checks) {
                let tool = check
                    .tool
                    .as_deref()
                    .map(|tool| format!(" tool={tool}"))
                    .unwrap_or_default();
                let observed = check
                    .observed
                    .map(|value| format!(" observed={value}"))
                    .unwrap_or_default();
                println!(
                    "  lost {} score={}{tool}{observed} reason={}",
                    check.id.as_str(),
                    check.score,
                    check.reason.as_str()
                );
                if !brief && !hinted.contains(&check.reason) {
                    hinted.push(check.reason);
                    println!(
                        "    hint: {}",
                        mcpeval::remediation::check_hint(check.reason)
                    );
                }
            }
        }
        (None, Some(reason), _) => {
            println!("{server} readiness error reason={}", reason.as_str());
        }
        (None, None, Some(legacy)) => {
            println!(
                "{server} manifest pass rate {legacy}/100 (legacy v1 score, not a readiness standard)"
            );
        }
        (None, None, None) => println!("{server} readiness not measured"),
    }
    if let Some(gate) = &report.readiness_gate {
        println!("{server} {}", gate.text());
    }
    if let Some(corpus) = corpus {
        if let Some(placement) = report
            .readiness
            .as_ref()
            .filter(|readiness| readiness.standard == corpus.standard)
            .and_then(|readiness| {
                corpus.placement_for(readiness.score, readiness.measurement_profile.as_ref())
            })
        {
            println!(
                "  standard corpus ({}): above {}, tied {}, below {} of {} observed servers",
                corpus.standard,
                placement.above,
                placement.tied,
                placement.below,
                placement.above + placement.tied + placement.below
            );
        }
        if let (Some(tokens), Some(tools)) = (
            mcpeval::score::catalog_tokens(report),
            mcpeval::score::catalog_tool_count(report),
        ) {
            if let Some(catalog) = corpus.catalog_placement(tokens) {
                println!(
                    "  catalog: {tokens} tokens over {tools} tools, lighter than {} of {} observed servers (median {} tokens)",
                    catalog.lighter_than, catalog.observed, catalog.median_tokens
                );
            }
        }
    }
    if let (Some(price), Some(usage)) = (price_per_mtok, mcpeval::score::catalog_tokens(report)) {
        println!("  cost: {}", mcpeval::score::cost_context(usage, price));
    }
}

/// Stack for the command thread, the same on every platform; the main
/// thread's default is 1 MiB on Windows.
const STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() {
    let outcome = std::thread::Builder::new()
        .name("main".into())
        .stack_size(STACK_BYTES)
        .spawn(run)
        .expect("spawn the command thread")
        .join();
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("Error: {error:?}");
            std::process::exit(mcpeval::exit::code(&error));
        }
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Exit for a report that ran: incomplete runs outrank red verdicts.
fn exit_for_report(report: &mcpeval::probe::ProbeReport) {
    if report.errored() {
        std::process::exit(mcpeval::exit::INFRASTRUCTURE);
    }
    if !report.passed() || report.below_floor() {
        std::process::exit(mcpeval::exit::VERDICT);
    }
}

/// The `--arguments` file, loaded; a malformed file is a usage error.
fn load_arguments(
    path: Option<std::path::PathBuf>,
) -> anyhow::Result<Option<mcpeval::tool_arguments::ToolArguments>> {
    path.map(|path| mcpeval::tool_arguments::ToolArguments::load(&path))
        .transpose()
        .map_err(mcpeval::exit::usage)
}

/// Floors as declared, rejected when they cannot be compared: a floor needs
/// the standard battery's readiness.
fn declared_floors(
    floors: cli::FloorArgs,
    standard: bool,
) -> anyhow::Result<mcpeval::readiness_gate::Floors> {
    let floors = floors.floors();
    floors.validate().map_err(mcpeval::exit::usage)?;
    if !floors.is_empty() && !standard {
        return Err(mcpeval::exit::usage(anyhow::anyhow!(
            "a readiness floor needs the standard battery; drop --gate-only and --probe"
        )));
    }
    Ok(floors)
}

fn run() -> anyhow::Result<()> {
    let cli = cli::Cli::parse();
    let command = cli.command;
    match &command {
        cli::Command::Guidance { .. } => handle_guidance(command),
        cli::Command::Shim { .. } => handle_shim(command),
        cli::Command::ShimHttp { .. } => handle_shim_http(command),
        cli::Command::Probe { .. } => handle_probe(command),
        cli::Command::Conformance { .. } => handle_conformance(command),
        cli::Command::Score { .. } => handle_score(command),
        cli::Command::Fleet { .. } => handle_fleet(command),
        cli::Command::Init { .. } => handle_init(command),
        cli::Command::Schema { .. } => handle_schema(command),
        cli::Command::Explain { .. } => handle_explain(command),
        cli::Command::Compare { .. } => handle_compare(command),
        cli::Command::Diff { .. } => handle_diff(command),
        cli::Command::ExportIssues { .. } => handle_export_issues(command),
        cli::Command::Trends { .. } => handle_trends(command),
        cli::Command::Serve { .. } => handle_serve(command),
        cli::Command::Report { .. } => handle_report(command),
        cli::Command::Verify { .. } => handle_verify(command),
        cli::Command::Index { .. } => handle_index(command),
        cli::Command::Promote { .. } => handle_promote(command),
        cli::Command::Generate { .. } => handle_generate(command),
        cli::Command::Findings { .. } => handle_findings(command),
        cli::Command::Friction { .. } => handle_friction(command),
        cli::Command::Annotate { .. } => handle_annotate(command),
        cli::Command::Share { .. } => handle_share(command),
        cli::Command::Doctor { .. } => handle_doctor(command),
    }
}

fn handle_guidance(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Guidance {
        server,
        profile,
        required_tools,
        settle_ms,
        format,
        url,
        allow_remote_http,
        cmd,
    } = cli_command
    else {
        unreachable!("handle_guidance received a different command");
    };

    let report = mcpeval::guidance::run(mcpeval::guidance::Options {
        server,
        profiles: profile,
        required_tools,
        settle_ms,
        command: cmd,
        http_url: url,
        allow_remote_http,
    })?;
    match format {
        cli::GuidanceFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        cli::GuidanceFormat::Text => print!("{}", report.text()),
    }
    if !report.complete {
        std::process::exit(mcpeval::exit::INFRASTRUCTURE);
    }
    if report.passed == Some(false) {
        std::process::exit(mcpeval::exit::VERDICT);
    }
    Ok(())
}

fn handle_shim(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Shim { server, cmd } = cli_command else {
        unreachable!("handle_shim received a different command");
    };

    let code = mcpeval::shim::run(server, cmd)?;
    std::process::exit(code);
}

fn handle_shim_http(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::ShimHttp {
        server,
        listen,
        upstream,
        allow_remote_http,
    } = cli_command
    else {
        unreachable!("handle_shim_http received a different command");
    };

    mcpeval::http_proxy::run(server, listen, upstream, allow_remote_http)
}

fn handle_probe(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Probe {
        server,
        manifest,
        probe: selected_probe,
        format,
        brief,
        price_per_mtok,
        allow_mutation,
        gate_only,
        confirm_read_only,
        skip_tools,
        arguments,
        repeats,
        floors,
        url,
        allow_remote_http,
        cmd,
    } = cli_command
    else {
        unreachable!("handle_probe received a different command");
    };

    let full_battery = selected_probe.is_none();
    let floors = declared_floors(floors, full_battery && !gate_only)?;
    let arguments = load_arguments(arguments)?;
    let mut store = mcpeval::store::Store::open(None)?;
    let mut report = mcpeval::probe::run(
        mcpeval::probe::ProbeOptions {
            server: server.clone(),
            manifest_path: manifest.clone(),
            manifest_inline: None,
            selected_probe,
            selected_case: None,
            allow_mutation,
            command: cmd,
            http_url: url,
            allow_remote_http,
            standard: !gate_only,
            confirm_read_only,
            skip_tools,
            arguments,
            repeats,
        },
        &mut store,
    )?;
    if !floors.is_empty() {
        report.readiness_gate = Some(floors.evaluate(report.readiness.as_ref()));
    }
    // A trend point is a complete battery: an errored run would
    // record the transport, not the server.
    if full_battery && !report.errored() {
        if let Err(error) = mcpeval::trends::record(store.root(), &server, &report) {
            eprintln!("trend recording failed: {error}");
        }
    }
    let corpus = mcpeval::corpus::resolve(None, store.root());
    match format {
        cli::ProbeFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report.to_json(&server))?
            );
        }
        cli::ProbeFormat::Markdown => {
            print!(
                "{}",
                mcpeval::report::render_probe_markdown(
                    &server,
                    &report,
                    corpus.as_ref(),
                    price_per_mtok
                )
            );
        }
        cli::ProbeFormat::Sarif => {
            println!("{}", render_sarif(&server, &report, &manifest));
        }
        cli::ProbeFormat::Junit => {
            print!("{}", mcpeval::junit::render_junit(&server, &report));
        }
        cli::ProbeFormat::Text => {
            render_probe_text(&server, &report, brief, corpus.as_ref(), price_per_mtok)
        }
    }
    exit_for_report(&report);
    Ok(())
}

fn handle_conformance(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Conformance {
        url,
        allow_remote_http,
        checks,
        scenario,
        format,
    } = cli_command
    else {
        unreachable!("handle_conformance received a different command");
    };

    let report = match (url, checks) {
        (Some(url), None) => {
            mcpeval::conformance::wrap(&url, allow_remote_http, scenario.as_deref())?
        }
        (None, Some(path)) => mcpeval::conformance::ingest(&path).map_err(mcpeval::exit::usage)?,
        (None, None) => {
            return Err(mcpeval::exit::usage(anyhow::anyhow!(
                "select --url to wrap the official suite or --checks to ingest checks.json"
            )));
        }
        (Some(_), Some(_)) => unreachable!("clap rejects --url with --checks"),
    };
    match format {
        cli::ConformanceFormat::Text => print!("{}", report.render_text()),
        cli::ConformanceFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
    }
    if report.failed() {
        std::process::exit(mcpeval::exit::VERDICT);
    }
    Ok(())
}

fn handle_score(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Score {
        server,
        format,
        brief,
        confirm_read_only,
        sandbox,
        sandbox_network,
        skip_tools,
        arguments,
        repeats,
        floors,
        url,
        allow_remote_http,
        cmd,
    } = cli_command
    else {
        unreachable!("handle_score received a different command");
    };

    let floors = declared_floors(floors, true)?;
    let mut report = mcpeval::probe::score(mcpeval::probe::ScoreOptions {
        server: server.clone(),
        command: cmd,
        env: Vec::new(),
        http_url: url,
        allow_remote_http,
        confirm_read_only,
        skip_tools,
        arguments: load_arguments(arguments)?,
        sandbox,
        sandbox_network,
        repeats,
    })?;
    if !floors.is_empty() {
        report.readiness_gate = Some(floors.evaluate(report.readiness.as_ref()));
    }
    let corpus = mcpeval::corpus::resolve(None, &mcpeval::store::Store::resolve_root(None));
    match format {
        cli::ScoreFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report.to_json(&server))?
            );
        }
        cli::ScoreFormat::Markdown => print!(
            "{}",
            mcpeval::report::render_probe_markdown(&server, &report, corpus.as_ref(), None)
        ),
        cli::ScoreFormat::Text => render_probe_text(&server, &report, brief, corpus.as_ref(), None),
        cli::ScoreFormat::Junit => {
            print!("{}", mcpeval::junit::render_junit(&server, &report));
        }
    }
    exit_for_report(&report);
    Ok(())
}

fn handle_fleet(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Fleet {
        config,
        format,
        allow_remote_http,
        confirm_read_only,
    } = cli_command
    else {
        unreachable!("handle_fleet received a different command");
    };

    let fleet =
        mcpeval::fleet::run_with_attestation(&config, allow_remote_http, confirm_read_only)?;
    match format {
        cli::FleetFormat::Text => print!("{}", mcpeval::fleet::render_text(&fleet)),
        cli::FleetFormat::Json => print!("{}", mcpeval::fleet::render_json(&fleet)?),
    }
    Ok(())
}

fn handle_init(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Init {
        server,
        output,
        force,
        confirm_read_only,
        tools,
        arguments,
        dry_run,
        url,
        allow_remote_http,
        cmd,
    } = cli_command
    else {
        unreachable!("handle_init received a different command");
    };

    let options = mcpeval::init::InitOptions {
        server,
        output,
        force,
        confirm_read_only,
        tools,
        arguments: load_arguments(arguments)?,
        command: cmd,
        http_url: url,
        allow_remote_http,
    };
    if dry_run {
        for (tool, decision) in mcpeval::init::dry_run(&options)? {
            println!("{tool}  {}", decision.as_str());
        }
        println!("dry run: no tool was called and nothing was written");
        return Ok(());
    }
    let summary = mcpeval::init::run(options)?;
    let kinds: Vec<String> = summary
        .kind_counts
        .iter()
        .map(|(kind, count)| format!("{} {count}", kind.as_str()))
        .collect();
    let skipped = match summary.skipped_by_annotations {
        0 => String::new(),
        1 => " (1 tool skipped by annotations)".to_owned(),
        count => format!(" ({count} tools skipped by annotations)"),
    };
    println!(
        "wrote {} ({} tools, {} cases: {}){skipped}",
        summary.path.display(),
        summary.tool_count,
        summary.case_count,
        kinds.join(", ")
    );
    for (tool, reason) in &summary.skipped {
        println!("  skipped {tool}: {reason}");
    }
    println!(
        "next: review budgets; add error-honesty, state-recovery, and instruction-fidelity \
                 cases (they need expected inputs) and cancellation, sampling, elicitation, \
                 resource-subscription, and completion cases where the server supports them, then \
                 run mcpeval probe"
    );
    Ok(())
}

fn handle_schema(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Schema { document } = cli_command else {
        unreachable!("handle_schema received a different command");
    };

    print!(
        "{}",
        match document {
            cli::SchemaDocument::Manifest => {
                include_str!("../docs/mcp-eval.manifest.schema.json")
            }
            cli::SchemaDocument::Report => {
                include_str!("../docs/mcp-eval.probe-report.schema.json")
            }
            cli::SchemaDocument::Diff => include_str!("../docs/mcp-eval.probe-diff.schema.json"),
            cli::SchemaDocument::Guidance =>
                include_str!("../docs/mcp-eval.guidance-report.schema.json"),
            cli::SchemaDocument::CorpusVerification =>
                include_str!("../docs/mcp-eval.corpus-verification.schema.json"),
        }
    );
    Ok(())
}

fn handle_explain(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Explain { reason } = cli_command else {
        unreachable!("handle_explain received a different command");
    };

    match reason {
        None => {
            println!("fixed failure reasons (mcpeval explain <reason>):");
            for candidate in mcpeval::probe::FailureReason::ALL {
                println!("  {}", candidate.as_str());
            }
        }
        Some(requested) => {
            // Also accept a bare case-level shorthand: the reason as
            // it appears in reports, with or without the prefix.
            let normalized = requested.trim().to_ascii_lowercase();
            let candidate = mcpeval::probe::FailureReason::ALL
                .iter()
                .find(|candidate| candidate.as_str() == normalized);
            match candidate {
                Some(candidate) => {
                    println!("{}", mcpeval::remediation::hint(*candidate));
                }
                None => {
                    let family = normalized.split('-').next().unwrap_or_default();
                    let similar = mcpeval::probe::FailureReason::ALL
                        .iter()
                        .map(|candidate| candidate.as_str())
                        .filter(|label| {
                            !normalized.is_empty()
                                && (label.contains(normalized.as_str())
                                    || label.split('-').next() == Some(family))
                        })
                        .collect::<Vec<_>>();
                    if similar.is_empty() {
                        eprintln!("unknown reason {requested}; run mcpeval explain for the list");
                    } else {
                        eprintln!(
                            "unknown reason {requested}; did you mean: {}",
                            similar.join(", ")
                        );
                    }
                    std::process::exit(mcpeval::exit::USAGE);
                }
            }
        }
    }
    Ok(())
}

fn handle_compare(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Compare {
        server,
        manifest,
        endpoints,
        command,
        format,
        allow_mutation,
        gate_only,
        allow_remote_http,
    } = cli_command
    else {
        unreachable!("handle_compare received a different command");
    };

    let parsed = endpoints
        .iter()
        .map(|entry| {
            let (label, url) = entry
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("endpoint must be LABEL=URL"))?;
            if label.is_empty() || url.is_empty() {
                anyhow::bail!("endpoint label and URL must be non-empty");
            }
            Ok((label.to_owned(), url.to_owned()))
        })
        .collect::<anyhow::Result<Vec<_>>>()
        .map_err(mcpeval::exit::usage)?;
    let mut labels = std::collections::HashSet::new();
    for (label, _) in &parsed {
        if !labels.insert(label.clone()) {
            return Err(mcpeval::exit::usage(anyhow::anyhow!(
                "endpoint labels must be unique"
            )));
        }
    }
    let comparison = mcpeval::compare::run(
        mcpeval::compare::CompareOptions {
            server,
            manifest_path: manifest,
            endpoints: parsed,
            command,
            allow_mutation,
            allow_remote_http,
            standard: !gate_only,
        },
        match format {
            cli::CompareFormat::Text => mcpeval::compare::CompareFormat::Text,
            cli::CompareFormat::Markdown => mcpeval::compare::CompareFormat::Markdown,
            cli::CompareFormat::Json => mcpeval::compare::CompareFormat::Json,
        },
    )?;
    print!("{}", comparison.output);
    if comparison.errored {
        std::process::exit(mcpeval::exit::INFRASTRUCTURE);
    }
    Ok(())
}

fn handle_diff(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Diff {
        baseline,
        current,
        fail_on_regression,
        fail_on_change,
        fail_on_breaking,
        max_readiness_drop,
        exclude_latency,
        format,
    } = cli_command
    else {
        unreachable!("handle_diff received a different command");
    };

    let baseline_document = mcpeval::diff::load_document(&baseline)
        .with_context(|| format!("loading baseline {}", baseline.display()))
        .map_err(mcpeval::exit::usage)?;
    let current_document = mcpeval::diff::load_document(&current)
        .with_context(|| format!("loading current {}", current.display()))
        .map_err(mcpeval::exit::usage)?;
    mcpeval::diff::ensure_same_server(&baseline_document, &current_document)
        .map_err(mcpeval::exit::usage)?;
    let mut outcome = mcpeval::diff::diff(&baseline_document.report, &current_document.report);
    if let Some(max_drop) = max_readiness_drop {
        outcome
            .gate_readiness_drop(max_drop, exclude_latency)
            .map_err(mcpeval::exit::usage)?;
    }
    let dropped = outcome
        .readiness_gate
        .as_ref()
        .is_some_and(|gate| !gate.passed());
    let breaking = if fail_on_breaking {
        outcome
            .catalog_changes(mcpeval::catalog_contract::Severity::Breaking)
            .context("a document carries no catalog contract; regenerate it with this mcpeval")
            .map_err(mcpeval::exit::usage)?
            > 0
    } else {
        false
    };
    match format {
        cli::DiffFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&mcpeval::diff::to_json(&outcome))?
            );
        }
        cli::DiffFormat::Markdown => {
            print!("{}", mcpeval::diff::render_markdown(&outcome));
        }
        cli::DiffFormat::Text => {
            print!("{}", mcpeval::diff::render(&outcome));
        }
    }
    if (fail_on_regression && outcome.gated())
        || (fail_on_change && outcome.changed() > 0)
        || dropped
        || breaking
    {
        std::process::exit(mcpeval::exit::VERDICT);
    }
    Ok(())
}

fn handle_export_issues(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::ExportIssues {
        dir,
        include_closed,
        force,
    } = cli_command
    else {
        unreachable!("handle_export_issues received a different command");
    };

    let store = mcpeval::store::Store::open(None)?;
    let written = mcpeval::report::export_issues(store.root(), &dir, include_closed, force)?;
    println!("wrote {written} issue files to {}", dir.display());
    Ok(())
}

fn handle_trends(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Trends { last } = cli_command else {
        unreachable!("handle_trends received a different command");
    };

    let store = mcpeval::store::Store::open(None)?;
    print!("{}", mcpeval::trends::render(store.root(), last)?);
    Ok(())
}

fn handle_serve(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Serve {
        listen,
        allow_spawn,
        print_config,
    } = cli_command
    else {
        unreachable!("handle_serve received a different command");
    };

    if print_config {
        println!(
            "{}",
            serde_json::json!({
                "mcpServers": {
                    "mcpeval": {
                        "type": "http",
                        "url": format!("http://{listen}/mcp")
                    }
                }
            })
        );
        return Ok(());
    }
    mcpeval::serve::run(listen, allow_spawn)
}

fn handle_report(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Report {
        document,
        format,
        manifest,
        brief,
        price_per_mtok,
    } = cli_command
    else {
        unreachable!("handle_report received a different command");
    };

    let loaded = mcpeval::diff::load_document(&document).map_err(mcpeval::exit::usage)?;
    let report = loaded.report;
    let server = loaded.server.unwrap_or_else(|| "unknown".to_owned());
    match format {
        cli::ReportFormat::Text => render_probe_text(&server, &report, brief, None, price_per_mtok),
        cli::ReportFormat::Markdown => print!(
            "{}",
            mcpeval::report::render_probe_markdown(&server, &report, None, price_per_mtok)
        ),
        cli::ReportFormat::Sarif => {
            println!("{}", render_sarif(&server, &report, &manifest));
        }
        cli::ReportFormat::Junit => {
            print!("{}", mcpeval::junit::render_junit(&server, &report));
        }
    }
    exit_for_report(&report);
    Ok(())
}

fn handle_verify(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Verify {
        finding,
        case,
        manifest,
        allow_mutation,
        url,
        allow_remote_http,
        cmd,
    } = cli_command
    else {
        unreachable!("handle_verify received a different command");
    };

    let declaration = mcpeval::manifest::Manifest::load(&manifest).map_err(mcpeval::exit::usage)?;
    let mut store = mcpeval::store::Store::open(None)?;
    let verification = mcpeval::verify::run(
        mcpeval::verify::VerifyOptions {
            finding: finding.clone(),
            case: case.clone(),
            manifest: declaration,
            allow_mutation,
            command: cmd,
            http_url: url,
            allow_remote_http,
        },
        &mut store,
    )?;
    // A case that could not be evaluated is no evidence either way:
    // the finding's lifecycle is left untouched.
    if let Some(reason) = verification.reason.filter(|reason| reason.is_transport()) {
        println!(
            "{finding} not verified: probe={case} reason={}",
            reason.as_str()
        );
        std::process::exit(mcpeval::exit::INFRASTRUCTURE);
    }
    let reason = verification.reason;
    let hint = verification
        .report
        .cases
        .first()
        .and_then(|case| case.hint());
    let status = verification
        .status
        .context("verification produced no lifecycle outcome")?;
    let line = format!(
        "{finding} state={} probe={} consecutive_passes={}",
        status.state.as_str(),
        case,
        status.consecutive_passes
    );
    let Some(reason) = reason else {
        println!("{line}");
        return Ok(());
    };
    println!("{line} reason={}", reason.as_str());
    println!(
        "  hint: {}",
        hint.as_deref()
            .unwrap_or_else(|| mcpeval::remediation::hint(reason))
    );
    std::process::exit(mcpeval::exit::VERDICT);
}

fn handle_index(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Index { rebuild } = cli_command else {
        unreachable!("handle_index received a different command");
    };

    let store = mcpeval::store::Store::open(None)?;
    let stats = if rebuild {
        mcpeval::index::rebuild(store.root())?
    } else {
        mcpeval::index::build(store.root())?
    };
    println!(
        "indexed {} calls, {} failures, {} annotations",
        stats.calls, stats.failures, stats.annotations
    );
    if stats.replayed_events > 0 {
        eprintln!(
            "counted {} identical event replays once",
            stats.replayed_events
        );
    }
    Ok(())
}

fn handle_promote(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Promote { threshold } = cli_command else {
        unreachable!("handle_promote received a different command");
    };

    let store = mcpeval::store::Store::open(None)?;
    let threshold = mcpeval::promote::resolve_threshold(store.root(), threshold)?;
    let stats = mcpeval::promote::promote(
        store.root(),
        mcpeval::promote::PromotionConfig {
            threshold,
            now: chrono::Utc::now(),
        },
    )?;
    println!("{}", stats.summary(threshold));
    Ok(())
}

fn handle_generate(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Generate {
        finding,
        output,
        expect,
        force,
        confirm_read_only,
    } = cli_command
    else {
        unreachable!("handle_generate received a different command");
    };

    let root = mcpeval::store::Store::resolve_root(None);
    let expectation = expect
        .as_deref()
        .map(mcpeval::generate::load_expectation)
        .transpose()?;
    let generated = mcpeval::generate::run_with_expectation(
        &root,
        &finding,
        &output,
        force,
        confirm_read_only,
        expectation,
    )?;
    print!("{}", generated.summary(&output));
    Ok(())
}

fn handle_findings(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Findings { format } = cli_command else {
        unreachable!("handle_findings received a different command");
    };

    let store = mcpeval::store::Store::open(None)?;
    let format = match format {
        cli::FindingsFormat::Agent => mcpeval::report::ReportFormat::Agent,
        cli::FindingsFormat::Md => mcpeval::report::ReportFormat::Md,
        cli::FindingsFormat::Json => mcpeval::report::ReportFormat::Json,
    };
    let findings = mcpeval::report::load_findings(store.root())?;
    if findings.is_empty() {
        eprintln!("no promoted findings; run mcpeval promote --threshold 0 to see every issue");
    }
    print!("{}", mcpeval::report::render(&findings, format)?);
    Ok(())
}

fn handle_friction(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Friction { format } = cli_command else {
        unreachable!("handle_friction received a different command");
    };

    let store = mcpeval::store::Store::open(None)?;
    let servers = mcpeval::friction::load(store.root())?;
    if servers.is_empty() {
        eprintln!(
            "no indexed tools/call records; capture with mcpeval shim, then run mcpeval index"
        );
    }
    match format {
        cli::FrictionFormat::Text => print!("{}", mcpeval::friction::render_text(&servers)),
        cli::FrictionFormat::Json => {
            print!("{}", mcpeval::friction::render_json(&servers)?)
        }
    }
    Ok(())
}

fn handle_annotate(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Annotate {
        event_id,
        session,
        seq,
        kind,
        note,
    } = cli_command
    else {
        unreachable!("handle_annotate received a different command");
    };

    let record = mcpeval::record::AnnotationRecord {
        event_id,
        ts: chrono::Utc::now()
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string(),
        session,
        seq,
        kind,
        note,
    };
    record.validate()?;
    let mut store = mcpeval::store::Store::open(None)?;
    store.append_annotation(&record)?;
    Ok(())
}

fn handle_share(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Share {
        dir,
        include_probe_history,
        include_annotation_notes,
        force,
    } = cli_command
    else {
        unreachable!("handle_share received a different command");
    };

    let summary = match mcpeval::share::run(mcpeval::share::ShareOptions {
        output: dir,
        force,
        include_probe_history,
        include_annotation_notes,
    })? {
        mcpeval::share::ShareOutcome::Packaged(summary) => summary,
        mcpeval::share::ShareOutcome::Refused { flagged } => {
            eprintln!(
                        "redaction sweep flagged {flagged} file(s); run `mcpeval doctor --check-redaction`, \
                         remove or fix the flagged records, and re-run `mcpeval share`"
                    );
            std::process::exit(mcpeval::exit::VERDICT);
        }
    };
    println!(
        "share envelope: {} ({} record files)",
        summary.directory.display(),
        summary.files
    );
    if summary.notes_requiring_review > 0 {
        println!(
            "review before sharing: {} annotation note(s) contain prose",
            summary.notes_requiring_review
        );
    }
    Ok(())
}

fn handle_doctor(cli_command: cli::Command) -> anyhow::Result<()> {
    let cli::Command::Doctor {
        check_redaction: _check_redaction,
    } = cli_command
    else {
        unreachable!("handle_doctor received a different command");
    };

    // `--check-redaction` is the only check `doctor` runs today, so
    // naming it, or naming nothing, both mean "run every check": it
    // always runs. A mistyped or omitted flag must never read as a
    // silent pass. When a second check is added, gate each one on its
    // own flag being set OR no flag being named at all, so this
    // "run everything by default" behavior survives.
    let store = mcpeval::store::Store::open(None)?;
    let report = mcpeval::doctor::check_redaction(store.root())?;
    println!("scanned {} files", report.files);
    for finding in &report.findings {
        println!("{finding}");
    }
    if report.notes_requiring_review > 0 {
        println!(
            "{} annotation notes contain agent prose; review before sharing",
            report.notes_requiring_review
        );
    }
    println!(
        "do not share: {} (fingerprint salt)",
        report.salt_path.display()
    );
    if !report.findings.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}
