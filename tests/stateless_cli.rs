use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const FIXTURE: &str = "tests/fixtures/stateless_server.py";
const MANIFEST: &str = r#"{"version":1,"probes":[
    {"id":"negotiates","probe":"protocol-negotiation","access":"read_only","bogus_version":"1999-12-31"},
    {"id":"reads-status","probe":"instruction-fidelity","tool":"status","access":"read_only","arguments":{},
     "expect":{"outcome":"ok","required_result_fields":["status"],"equals":{"status":"ready"}}},
    {"id":"mirrors-arguments","probe":"instruction-fidelity","tool":"region_status","access":"read_only",
     "arguments":{"region":"São Paulo","scope":{"tenant":" acme "},"limit":5},
     "expect":{"outcome":"ok","required_result_fields":["status"],"equals":{"status":"ready"}}},
    {"id":"elicits","probe":"elicitation","tool":"elicited_read","access":"read_only","arguments":{},"max_requests":3,"respond":"accept"},
    {"id":"samples","probe":"sampling","tool":"sampled_read","access":"read_only","arguments":{},"max_requests":3},
    {"id":"cancels","probe":"cancellation","tool":"slow_read","access":"read_only","arguments":{},"grace_seconds":1,"reason":"probe"},
    {"id":"subscribes","probe":"resource-subscription","access":"read_only","uri":"demo://status",
     "trigger_tool":"publish_status","trigger_arguments":{},"max_wait_seconds":2}
]}"#;

struct Server {
    child: Child,
    endpoint: String,
    events: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn home() -> PathBuf {
    let path = std::env::temp_dir().join(format!("mcpeval-stateless-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("manifest.json"), MANIFEST).unwrap();
    path
}

fn serve(dir: &Path, flags: &[&str]) -> Server {
    let events = dir.join("events");
    std::fs::write(&events, "").unwrap();
    let mut child = Command::new("python3")
        .arg(FIXTURE)
        .arg("--http")
        .arg(&events)
        .args(flags)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut port = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    Server {
        child,
        endpoint: format!("http://127.0.0.1:{}/mcp", port.trim()),
        events,
    }
}

/// Run `mcpeval` with `arguments` against the fixture: over HTTP when
/// `server` is given, otherwise over stdio with `flags`.
fn mcpeval(dir: &Path, arguments: &[&str], server: Option<&Server>, flags: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mcpeval"));
    command
        .args(arguments)
        .args(["--server", "stateless", "--format", "json"])
        .env("MCPEVAL_HOME", dir);
    match server {
        Some(server) => command.arg("--url").arg(&server.endpoint),
        None => command.args(["--", "python3", FIXTURE]).args(flags),
    };
    command.output().unwrap()
}

fn probe(dir: &Path, kind: Option<&str>, server: Option<&Server>, flags: &[&str]) -> Value {
    let manifest = dir.join("manifest.json");
    let mut arguments = vec![
        "probe",
        "--gate-only",
        "--manifest",
        manifest.to_str().unwrap(),
    ];
    if let Some(kind) = kind {
        arguments.extend(["--probe", kind]);
    }
    let output = mcpeval(dir, &arguments, server, flags);
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
}

/// Each case as `id pass` or `id <reason>`.
fn outcomes(report: &Value) -> Vec<String> {
    report["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| {
            let outcome = case["reason"].as_str().unwrap_or("pass");
            format!("{} {outcome}", case["id"].as_str().unwrap())
        })
        .collect()
}

const ALL_PASS: [&str; 7] = [
    "negotiates pass",
    "reads-status pass",
    "mirrors-arguments pass",
    "elicits pass",
    "samples pass",
    "cancels pass",
    "subscribes pass",
];

#[test]
fn a_stdio_server_without_the_handshake_passes_every_probe() {
    let dir = home();
    assert_eq!(outcomes(&probe(&dir, None, None, &[])), ALL_PASS);
}

#[test]
fn an_http_server_without_the_handshake_passes_every_probe() {
    let dir = home();
    let server = serve(&dir, &[]);
    assert_eq!(outcomes(&probe(&dir, None, Some(&server), &[])), ALL_PASS);
    // No header was refused, no session header or GET was sent, and the
    // cancelled call's response stream was closed.
    assert_eq!(
        std::fs::read_to_string(&server.events).unwrap(),
        "cancelled\n"
    );
}

#[test]
fn stateless_http_cancels_a_stream_that_sends_keepalives() {
    let dir = home();
    let server = serve(&dir, &["--broken", "keepalive"]);
    assert_eq!(
        outcomes(&probe(&dir, Some("cancellation"), Some(&server), &[])),
        ["cancels pass"]
    );
    assert_eq!(
        std::fs::read_to_string(&server.events).unwrap(),
        "cancelled\n"
    );
}

#[test]
fn stateless_http_restores_tool_headers_after_a_failed_exchange() {
    let dir = home();
    let server = serve(&dir, &["--broken", "reconnect"]);
    assert_eq!(
        outcomes(&probe(
            &dir,
            Some("instruction-fidelity"),
            Some(&server),
            &[]
        )),
        ["reads-status transport-error", "mirrors-arguments pass"]
    );
    let output = mcpeval(&dir, &["score"], Some(&server), &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let coverage = report["readiness"]["areas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|area| area["name"] == "coverage")
        .unwrap();
    let checks = coverage["checks"].as_array().unwrap();
    assert!(checks
        .iter()
        .any(|check| check["tool"] == "status" && check["reason"] == "coverage-call-failed"));
    assert!(checks.iter().all(|check| check["tool"] != "region_status"));
}

#[test]
fn stateless_http_rejects_a_success_result_on_404() {
    let dir = home();
    let server = serve(&dir, &["--broken", "success-on-404"]);
    assert_eq!(
        outcomes(&probe(
            &dir,
            Some("instruction-fidelity"),
            Some(&server),
            &[]
        )),
        ["reads-status transport-error", "mirrors-arguments pass"]
    );
}

#[test]
fn stateless_http_closes_a_subscription_before_the_next_call() {
    let dir = home();
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    let cases = manifest["probes"].as_array().unwrap();
    let case = |id: &str| cases.iter().find(|case| case["id"] == id).unwrap();
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1, "probes": [case("subscribes"), case("reads-status")],
        }))
        .unwrap(),
    )
    .unwrap();
    for (mode, subscription) in [
        ("check-unsubscribe", "subscribes pass"),
        ("trigger-error", "subscribes unexpected-outcome"),
    ] {
        let server = serve(&dir, &["--broken", mode]);
        assert_eq!(
            outcomes(&probe(&dir, None, Some(&server), &[])),
            [subscription, "reads-status pass"]
        );
    }
}

#[test]
fn stateless_ordinary_calls_do_not_pass_on_required_input() {
    let dir = home();
    std::fs::write(
        dir.join("manifest.json"),
        r#"{"version":1,"probes":[{"id":"ordinary","probe":"instruction-fidelity","tool":"elicited_read",
        "access":"read_only","arguments":{},"expect":{"outcome":"ok"}}]}"#,
    )
    .unwrap();
    assert_eq!(
        outcomes(&probe(&dir, None, None, &["--broken", "requires-input"])),
        ["ordinary unexpected-outcome"]
    );
}

#[test]
fn stateless_guidance_keeps_the_discovered_version_when_listing_fails() {
    let dir = home();
    let output = mcpeval(&dir, &["guidance"], None, &["--broken", "catalog"]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["complete"], false);
    assert_eq!(report["protocol_version"], "2026-07-28");
}

#[test]
fn readiness_scores_the_protocol_of_a_server_without_the_handshake() {
    let dir = home();
    let protocol = |output: &Output| {
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        let area = report["readiness"]["areas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|area| area["name"] == "protocol")
            .unwrap()
            .clone();
        (
            area["score"].clone(),
            area["checks"].clone(),
            report["readiness"]["surface"]["tools"].clone(),
        )
    };
    let stdio = mcpeval(&dir, &["score"], None, &["--invalid-header"]);
    assert_eq!(
        protocol(&stdio),
        (100.into(), Value::Array(vec![]), 7.into())
    );

    let server = serve(&dir, &["--invalid-header"]);
    let http = mcpeval(&dir, &["score"], Some(&server), &[]);
    // Over HTTP a tool with an invalid header annotation is left out.
    assert_eq!(
        protocol(&http),
        (100.into(), Value::Array(vec![]), 6.into())
    );
    assert_eq!(
        String::from_utf8_lossy(&http.stderr)
            .matches("warning: tool listed_regions left out: invalid x-mcp-header")
            .count(),
        1
    );
    assert_eq!(std::fs::read_to_string(&server.events).unwrap(), "");
}

#[test]
fn guidance_reads_the_instructions_of_a_server_without_the_handshake() {
    let dir = home();
    let output = mcpeval(&dir, &["guidance"], None, &[]);
    let report: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    assert!(output.status.success());
    assert_eq!(report["protocol_version"], "2026-07-28");
    let profiles = report["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 5);
    assert!(profiles
        .iter()
        .all(|profile| profile["instructions_present"] == true));
}

#[test]
fn the_http_capture_proxy_relays_a_server_without_the_handshake() {
    let dir = home();
    let server = serve(&dir, &[]);
    let listen = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let proxy = Server {
        child: Command::new(env!("CARGO_BIN_EXE_mcpeval"))
            .args(["shim-http", "--server", "stateless", "--listen", &listen])
            .arg("--upstream")
            .arg(&server.endpoint)
            .env("MCPEVAL_HOME", dir.join("proxy"))
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
        endpoint: format!("http://{listen}/mcp"),
        events: server.events.clone(),
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while TcpListener::bind(&listen).is_ok() {
        assert!(Instant::now() < deadline, "proxy did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        outcomes(&probe(
            &dir,
            Some("instruction-fidelity"),
            Some(&proxy),
            &[]
        )),
        ["reads-status pass", "mirrors-arguments pass"]
    );
    assert_eq!(std::fs::read_to_string(&proxy.events).unwrap(), "");
}

#[test]
fn defects_are_found_on_a_server_without_the_handshake() {
    let dir = home();
    let stdio = |kind, defect| outcomes(&probe(&dir, Some(kind), None, &["--broken", defect]));
    assert_eq!(
        stdio("cancellation", "cancellation"),
        ["cancels cancellation-ignored"]
    );
    assert_eq!(
        stdio("resource-subscription", "subscription"),
        ["subscribes subscription-notification-missing"]
    );
    let http = |kind, defect| {
        let server = serve(&dir, &["--broken", defect]);
        outcomes(&probe(&dir, Some(kind), Some(&server), &[]))
    };
    assert_eq!(
        http("cancellation", "cancellation"),
        ["cancels cancellation-errored"]
    );
    assert_eq!(
        http("resource-subscription", "subscription"),
        ["subscribes subscription-notification-missing"]
    );
}
