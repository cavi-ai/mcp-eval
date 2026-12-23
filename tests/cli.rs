use std::process::Command;

use mcpeval::index;
use mcpeval::record::{CallRecord, ErrorInfo};
use mcpeval::store::Store;
use serde_json::json;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mcpeval")
}

#[test]
fn prints_version() {
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("mcpeval"),
        "unexpected version output: {text}"
    );
}

/// Windows gives a process's main thread 1 MiB of stack.
#[cfg(unix)]
#[test]
fn commands_run_within_a_one_mebibyte_main_stack() {
    let home = std::env::temp_dir().join(format!("mcpeval-stack-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let out = Command::new("sh")
        .args(["-c", "ulimit -s 1024 && exec \"$0\" index", bin()])
        .env("MCPEVAL_HOME", &home)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn help_orders_the_battery_before_capture_and_shows_start_here() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.starts_with(
            "Evaluate MCP servers: a deterministic probe battery for CI and privacy-safe \
             friction capture from real sessions"
        ),
        "unexpected about line: {text}"
    );

    let init = text.find("\n  init ").expect("init in Commands section");
    let probe = text.find("\n  probe ").expect("probe in Commands section");
    let shim = text.find("\n  shim ").expect("shim in Commands section");
    let doctor = text
        .find("\n  doctor ")
        .expect("doctor in Commands section");
    let share = text.find("\n  share ").expect("share in Commands section");
    assert!(init < probe, "init must precede probe");
    assert!(probe < shim, "probe must precede shim");
    assert!(shim < doctor, "shim must precede doctor");
    assert!(doctor < share, "doctor must precede share; share is last");

    assert!(text.contains("Start here:"), "missing Start here: block");
    assert!(text.contains(
        "mcpeval init --server NAME --confirm-read-only -- your-mcp-server   # scaffold a manifest"
    ));
    assert!(text.contains(
        "mcpeval probe --server NAME -- your-mcp-server                     # run the battery"
    ));
    assert!(text.contains(
        "mcpeval shim --server NAME -- your-mcp-server                      # capture real sessions"
    ));
}

#[test]
fn shim_requires_a_server_name_and_command() {
    let out = Command::new(bin()).arg("shim").output().unwrap();
    assert!(!out.status.success(), "shim with no args must fail");
}

#[test]
fn shim_rejects_server_labels_that_could_carry_content() {
    let out = Command::new(bin())
        .args(["shim", "--server", "CANARY/path?token=x", "--", "true"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("CANARY"));
}

fn promotion_home() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("mcpeval-cli-{}", uuid::Uuid::new_v4()));
    let mut store = Store::open(Some(dir.clone())).unwrap();
    let ts = chrono::Utc::now().to_rfc3339();
    for (session, seq) in [("s1", 1), ("s2", 1)] {
        store
            .append(&CallRecord {
                identity: None,
                ts: ts.clone(),
                session: session.into(),
                seq,
                server: "demo".into(),
                method: "tools/call".into(),
                tool: Some("click".into()),
                args: None,
                latency_ms: Some(1),
                outcome: "error".into(),
                error: Some(ErrorInfo {
                    code: Some(json!("blocked")),
                    layer: None,
                    retryable: Some(false),
                    kind: None,
                    template: Some("raw".into()),
                    template_id: Some("aaaaaaaaaaaaaaaa".into()),
                }),
                shim_self_us: 1,
                kind: "real".into(),
            })
            .unwrap();
    }
    index::build(&dir).unwrap();
    dir
}

#[test]
fn promote_cli_uses_explicit_threshold_and_prints_counts() {
    let dir = promotion_home();
    let out = Command::new(bin())
        .args(["promote", "--threshold", "0"])
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "promoted 1 of 1 issues\n"
    );
}

#[test]
fn promote_cli_override_takes_precedence_over_config_file() {
    let dir = promotion_home();
    std::fs::write(
        dir.join("config.json"),
        r#"{"promotion_threshold":999999.0}"#,
    )
    .unwrap();
    let out = Command::new(bin())
        .args(["promote", "--threshold", "0"])
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "promoted 1 of 1 issues\n"
    );
}

#[test]
fn promote_cli_uses_the_calibrated_default_when_config_is_absent() {
    let dir = promotion_home();
    let out = Command::new(bin())
        .arg("promote")
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "promoted 1 of 1 issues\n"
    );
}

#[test]
fn promote_cli_uses_a_valid_configured_threshold() {
    let dir = promotion_home();
    std::fs::write(dir.join("config.json"), r#"{"promotion_threshold":0}"#).unwrap();
    let out = Command::new(bin())
        .arg("promote")
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "promoted 1 of 1 issues\n"
    );
}

#[test]
fn promote_cli_rejects_invalid_configured_threshold() {
    let dir = promotion_home();
    std::fs::write(dir.join("config.json"), r#"{"promotion_threshold":-1}"#).unwrap();
    let out = Command::new(bin())
        .arg("promote")
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("finite and non-negative"));
}

#[test]
fn promote_cli_rejects_non_finite_explicit_threshold() {
    let dir = promotion_home();
    let out = Command::new(bin())
        .args(["promote", "--threshold", "NaN"])
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn findings_cli_renders_the_selected_format() {
    let dir = promotion_home();
    let promoted = Command::new(bin())
        .args(["promote", "--threshold", "0"])
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(promoted.status.success());

    let out = Command::new(bin())
        .args(["findings", "--format", "json"])
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value.as_array().unwrap().len(), 1);
}

#[test]
fn promote_cli_says_why_issues_were_not_promoted_and_findings_explains_an_empty_list() {
    let dir = std::env::temp_dir().join(format!("mcpeval-cli-{}", uuid::Uuid::new_v4()));
    let mut store = Store::open(Some(dir.clone())).unwrap();
    store
        .append(&CallRecord {
            identity: None,
            ts: chrono::Utc::now().to_rfc3339(),
            session: "only".into(),
            seq: 1,
            server: "demo".into(),
            method: "tools/call".into(),
            tool: Some("click".into()),
            args: None,
            latency_ms: Some(1),
            outcome: "error".into(),
            error: Some(ErrorInfo {
                code: Some(json!("blocked")),
                layer: None,
                retryable: Some(false),
                kind: None,
                template: None,
                template_id: Some("aaaaaaaaaaaaaaaa".into()),
            }),
            shim_self_us: 1,
            kind: "real".into(),
        })
        .unwrap();
    index::build(&dir).unwrap();
    let promoted = Command::new(bin())
        .args(["promote", "--threshold", "0"])
        .env("MCPEVAL_HOME", &dir)
        .output()
        .unwrap();
    assert!(promoted.status.success());
    assert_eq!(
        String::from_utf8_lossy(&promoted.stdout),
        "promoted 0 of 1 issues (1 seen in one session only)\n"
    );

    for format in ["agent", "md", "json"] {
        let out = Command::new(bin())
            .args(["findings", "--format", format])
            .env("MCPEVAL_HOME", &dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{format}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "no promoted findings; run mcpeval promote --threshold 0 to see every issue\n",
            "{format}"
        );
        if format == "agent" {
            assert!(out.stdout.is_empty());
        }
    }
}

fn write_checks(path: &std::path::Path, status: &str) {
    std::fs::write(
        path,
        format!(
            r#"[{{"id":"server-initialize","name":"ServerInitialize","description":"handshake","status":"{status}","timestamp":"2026-12-23T00:00:00.000Z"}}]"#
        ),
    )
    .unwrap();
}

#[test]
fn conformance_ingest_reports_official_checks_without_changing_readiness() {
    let dir = std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
    let dir = dir.join("server-2026-12-23T00-00-00-000Z");
    std::fs::create_dir_all(&dir).unwrap();
    let checks = dir.join("checks.json");
    write_checks(&checks, "SUCCESS");

    let out = Command::new(bin())
        .args([
            "conformance",
            "--checks",
            checks.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["schema"], "mcpeval.conformance/v1");
    assert_eq!(report["source"], "ingest");
    assert_eq!(report["failed"], 0);
    assert_eq!(report["success"], 1);
    assert_eq!(report["checks"][0]["id"], "server-initialize");
    assert!(report["checks"][0].get("scenario").is_none());
    assert!(report.get("readiness").is_none());
}

#[test]
fn conformance_ingest_exits_verdict_when_a_check_fails() {
    let dir = std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let checks = dir.join("checks.json");
    std::fs::write(
        &checks,
        r#"[{"id":"server-initialize","name":"ServerInitialize","description":"Completes the handshake","status":"FAILURE","errorMessage":"Missing server version"}]"#,
    )
    .unwrap();

    let out = Command::new(bin())
        .args(["conformance", "--checks", checks.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("server-initialize"), "{text}");
    assert!(text.contains("FAILURE"), "{text}");
    assert!(text.contains("Completes the handshake"), "{text}");
    assert!(text.contains("Missing server version"), "{text}");
}

#[test]
fn conformance_requires_url_or_checks() {
    let out = Command::new(bin()).arg("conformance").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn conformance_ingest_warning_only_exits_zero() {
    let dir = std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let checks = dir.join("checks.json");
    write_checks(&checks, "WARNING");

    let out = Command::new(bin())
        .args(["conformance", "--checks", checks.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn conformance_wrap_rejects_a_remote_url_without_the_flag() {
    let out = Command::new(bin())
        .args(["conformance", "--url", "https://example.com/mcp"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn conformance_wrap_runs_npx_and_ingests_written_checks() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let npx = dir.join("npx");
    std::fs::write(
        &npx,
        r#"#!/bin/sh
outdir=""
seen_pkg=0
seen_server=0
while [ $# -gt 0 ]; do
  case "$1" in
    --yes) shift ;;
    @modelcontextprotocol/conformance@0.2.0) seen_pkg=1; shift ;;
    server) seen_server=1; shift ;;
    --url) shift 2 ;;
    -o|--output-dir) outdir="$2"; shift 2 ;;
    --scenario) shift 2 ;;
    *) echo "unexpected arg $1" >&2; exit 2 ;;
  esac
done
[ "$seen_pkg" = 1 ] && [ "$seen_server" = 1 ] && [ -n "$outdir" ] || exit 2
mkdir -p "$outdir/server-server-initialize-2026-12-23T00-00-00-000Z"
printf '%s\n' '[{"id":"server-initialize","name":"ServerInitialize","description":"handshake","status":"SUCCESS","timestamp":"2026-12-23T00:00:00.000Z"}]' > "$outdir/server-server-initialize-2026-12-23T00-00-00-000Z/checks.json"
"#,
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&npx).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&npx, permissions).unwrap();

    let path = format!(".:{}", std::env::var("PATH").unwrap_or_default());
    let out = Command::new(bin())
        .args([
            "conformance",
            "--url",
            "http://127.0.0.1:9/mcp",
            "--format",
            "json",
        ])
        .current_dir(&dir)
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["source"], "wrap");
    assert_eq!(report["success"], 1);
    assert_eq!(report["failed"], 0);
    assert_eq!(report["checks"][0]["scenario"], "server-initialize");
}

#[cfg(unix)]
#[test]
fn conformance_wrap_fails_when_npx_exits_nonzero_without_a_failed_check() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let npx = dir.join("npx");
    std::fs::write(
        &npx,
        r#"#!/bin/sh
outdir=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o|--output-dir) outdir="$2"; shift 2 ;;
    *) shift ;;
  esac
done
mkdir -p "$outdir/server-server-initialize-2026-12-23T00-00-00-000Z"
printf '%s\n' '[{"id":"server-initialize","name":"ServerInitialize","description":"handshake","status":"SUCCESS","timestamp":"2026-12-23T00:00:00.000Z"}]' > "$outdir/server-server-initialize-2026-12-23T00-00-00-000Z/checks.json"
exit 1
"#,
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&npx).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&npx, permissions).unwrap();

    let path = format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new(bin())
        .args(["conformance", "--url", "http://127.0.0.1:9/mcp"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("suite-exit"), "{text}");
}

#[cfg(unix)]
fn fake_npx(dir: &std::path::Path, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;

    let npx = dir.join("npx");
    std::fs::write(&npx, body).unwrap();
    let mut permissions = std::fs::metadata(&npx).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&npx, permissions).unwrap();
    format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

#[cfg(unix)]
#[test]
fn conformance_wrap_treats_a_skipped_scenario_as_skipped() {
    let dir = std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = fake_npx(&dir, "#!/bin/sh\nexit 0\n");
    let out = Command::new(bin())
        .args([
            "conformance",
            "--url",
            "http://127.0.0.1:9/mcp",
            "--scenario",
            "server-initialize",
        ])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("SKIPPED"), "{text}");
}

#[cfg(unix)]
#[test]
fn conformance_wrap_reports_invalid_checks_regardless_of_suite_exit_status() {
    let dir = std::env::temp_dir().join(format!("mcpeval-conformance-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = fake_npx(
        &dir,
        r#"#!/bin/sh
outdir=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o|--output-dir) outdir="$2"; shift 2 ;;
    *) shift ;;
  esac
done
mkdir -p "$outdir/server-server-initialize-2026-12-23T00-00-00-000Z"
printf '%s\n' 'not-json' > "$outdir/server-server-initialize-2026-12-23T00-00-00-000Z/checks.json"
exit "$MCPEVAL_TEST_SUITE_EXIT"
"#,
    );
    for exit_status in ["0", "1"] {
        let out = Command::new(bin())
            .args(["conformance", "--url", "http://127.0.0.1:9/mcp"])
            .env("PATH", &path)
            .env("MCPEVAL_TEST_SUITE_EXIT", exit_status)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3));
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("checks.json is not an official check array"),
            "{stderr}"
        );
    }
}
