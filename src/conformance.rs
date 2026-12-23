//! Official MCP conformance wrap and ingest.
//!
//! Readiness stays on `mcpeval-standard/3`. This module either runs
//! `npx @modelcontextprotocol/conformance server` against a live HTTP URL
//! or reads the suite's `checks.json` files, then reports those official
//! checks. It does not score them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "mcpeval.conformance/v1";
const PACKAGE: &str = "@modelcontextprotocol/conformance@0.2.0";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Ingest,
    Wrap,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ingest => "ingest",
            Self::Wrap => "wrap",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CheckStatus {
    Success,
    Failure,
    Warning,
    Skipped,
    Info,
}

impl CheckStatus {
    fn parse(value: &str) -> anyhow::Result<Self> {
        match value {
            "SUCCESS" => Ok(Self::Success),
            "FAILURE" => Ok(Self::Failure),
            "WARNING" => Ok(Self::Warning),
            "SKIPPED" => Ok(Self::Skipped),
            "INFO" => Ok(Self::Info),
            other => bail!("conformance check status is invalid: {other}"),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Success => "SUCCESS",
            Self::Failure => "FAILURE",
            Self::Warning => "WARNING",
            Self::Skipped => "SKIPPED",
            Self::Info => "INFO",
        }
    }
}

#[derive(Debug, Deserialize)]
struct OfficialCheck {
    id: String,
    name: String,
    description: String,
    status: String,
    #[serde(default, rename = "errorMessage")]
    error_message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub id: String,
    pub name: String,
    pub description: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub source: &'static str,
    pub success: usize,
    pub failed: usize,
    pub warnings: usize,
    pub skipped: usize,
    pub info: usize,
    pub checks: Vec<Check>,
}

impl Report {
    pub fn failed(&self) -> bool {
        self.failed > 0
    }

    pub fn render_text(&self) -> String {
        let mut lines = vec![format!(
            "conformance {} success={} failed={} warnings={}",
            self.source, self.success, self.failed, self.warnings
        )];
        for check in &self.checks {
            match &check.scenario {
                Some(scenario) => {
                    lines.push(format!("{scenario} {} {}", check.id, check.status));
                }
                None => lines.push(format!("{} {}", check.id, check.status)),
            }
            lines.extend(check.description.lines().map(|line| format!("  {line}")));
            if let Some(message) = &check.error_message {
                lines.extend(message.lines().map(|line| format!("  {line}")));
            }
        }
        lines.join("\n") + "\n"
    }
}

pub fn ingest(path: &Path) -> anyhow::Result<Report> {
    let checks = load_checks(path)?.context("no checks.json found")?;
    report(Source::Ingest, checks)
}

pub fn wrap(url: &str, allow_remote: bool, scenario: Option<&str>) -> anyhow::Result<Report> {
    let endpoint =
        crate::http_client::validate_endpoint(url, allow_remote).map_err(crate::exit::usage)?;
    let npx = find_npx()?;
    let output_dir = TempDir::create()?;
    let mut command = Command::new(npx);
    command
        .current_dir(output_dir.path())
        .args(["--yes", PACKAGE, "server", "--url", &endpoint, "-o"])
        .arg(output_dir.path());
    if let Some(scenario) = scenario {
        command.args(["--scenario", scenario]);
    }
    let output = command
        .output()
        .context("running npx @modelcontextprotocol/conformance")?;
    match (output.status.success(), load_checks(output_dir.path())?) {
        (true, Some(checks)) => report(Source::Wrap, checks),
        (true, None) => {
            let scenario = scenario.context("no checks.json found")?;
            report(
                Source::Wrap,
                vec![Check {
                    id: "scenario-skipped".into(),
                    name: "ScenarioSkipped".into(),
                    description: "The official suite skipped the requested scenario".into(),
                    status: CheckStatus::Skipped.as_str().to_owned(),
                    scenario: Some(scenario.to_owned()),
                    error_message: None,
                }],
            )
        }
        (false, Some(mut checks)) => {
            if checks
                .iter()
                .all(|check| check.status != CheckStatus::Failure.as_str())
            {
                checks.push(Check {
                    id: "suite-exit".into(),
                    name: "SuiteExit".into(),
                    description: "The official suite exited non-zero".into(),
                    status: CheckStatus::Failure.as_str().to_owned(),
                    scenario: None,
                    error_message: None,
                });
            }
            report(Source::Wrap, checks)
        }
        (false, None) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.trim().is_empty() {
                bail!("official conformance run wrote no checks.json")
            }
            bail!(
                "official conformance run wrote no checks.json: {}",
                stderr.trim()
            )
        }
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn create() -> anyhow::Result<Self> {
        let path =
            std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).context("creating conformance output directory")?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn find_npx() -> anyhow::Result<PathBuf> {
    let path = std::env::var_os("PATH").context("PATH is unset")?;
    let names: &[&str] = if cfg!(windows) {
        &["npx.cmd", "npx.exe", "npx"]
    } else {
        &["npx"]
    };
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if is_executable(&candidate) {
                return std::path::absolute(candidate).context("resolving npx path");
            }
        }
    }
    bail!("npx is required to wrap official conformance; pass --checks to ingest a checks.json")
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn load_checks(path: &Path) -> anyhow::Result<Option<Vec<Check>>> {
    let mut files = Vec::new();
    collect_check_files(path, &mut files)?;
    if files.is_empty() {
        return Ok(None);
    }
    files.sort();
    let mut checks = Vec::new();
    for file in files {
        checks.extend(parse_checks_file(&file)?);
    }
    if checks.is_empty() {
        bail!("checks.json contains no checks");
    }
    checks.sort_by(|left, right| {
        left.scenario
            .cmp(&right.scenario)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(Some(checks))
}

fn collect_check_files(path: &Path, files: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    if path.is_file() {
        files.push(path.to_path_buf());
        return Ok(());
    }
    if !path.is_dir() {
        bail!("checks path is missing");
    }
    let mut entries = fs::read_dir(path)
        .with_context(|| format!("reading {}", path.display()))?
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let child = entry.path();
        if file_type.is_dir() {
            collect_check_files(&child, files)?;
        } else if file_type.is_file() && child.file_name().is_some_and(|name| name == "checks.json")
        {
            files.push(child);
        }
    }
    Ok(())
}

fn parse_checks_file(path: &Path) -> anyhow::Result<Vec<Check>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let official: Vec<OfficialCheck> =
        serde_json::from_str(&text).context("checks.json is not an official check array")?;
    let scenario = scenario_from_result_dir(path);
    official
        .into_iter()
        .map(|check| {
            let status = CheckStatus::parse(&check.status)?;
            Ok(Check {
                id: check.id,
                name: check.name,
                description: check.description,
                status: status.as_str().to_owned(),
                scenario: scenario.clone(),
                error_message: check.error_message,
            })
        })
        .collect()
}

fn scenario_from_result_dir(path: &Path) -> Option<String> {
    let dir = path.parent()?.file_name()?.to_str()?;
    let rest = dir.strip_prefix("server-")?;
    let timestamp_start = rest.len().checked_sub(24)?;
    let timestamp = rest.get(timestamp_start..)?;
    if timestamp.as_bytes().get(10) != Some(&b'T') || !timestamp.ends_with('Z') {
        return None;
    }
    rest.get(..timestamp_start)?
        .strip_suffix('-')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn report(source: Source, checks: Vec<Check>) -> anyhow::Result<Report> {
    let mut success = 0;
    let mut failed = 0;
    let mut warnings = 0;
    let mut skipped = 0;
    let mut info = 0;
    for check in &checks {
        match CheckStatus::parse(&check.status)? {
            CheckStatus::Success => success += 1,
            CheckStatus::Failure => failed += 1,
            CheckStatus::Warning => warnings += 1,
            CheckStatus::Skipped => skipped += 1,
            CheckStatus::Info => info += 1,
        }
    }
    Ok(Report {
        schema: SCHEMA,
        source: source.as_str(),
        success,
        failed,
        warnings,
        skipped,
        info,
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingest_reads_an_official_checks_array() {
        let dir =
            std::env::temp_dir().join(format!("mcpeval-conformance-unit-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("checks.json");
        fs::write(
            &path,
            r#"[{"id":"b","name":"B","description":"b","status":"SUCCESS","timestamp":"t"},{"id":"a","name":"A","description":"a","status":"FAILURE","timestamp":"t","errorMessage":"nope"}]"#,
        )
        .unwrap();
        let report = ingest(&path).unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.success, 1);
        assert_eq!(report.checks[0].id, "a");
        assert_eq!(report.checks[0].error_message.as_deref(), Some("nope"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scenario_name_comes_from_the_official_result_directory() {
        let path =
            Path::new("results/server-server-initialize-2026-12-23T00-00-00-000Z/checks.json");
        assert_eq!(
            scenario_from_result_dir(path).as_deref(),
            Some("server-initialize")
        );
    }
}
