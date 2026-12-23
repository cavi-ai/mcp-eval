use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

#[test]
fn fleet_scores_every_config_server_and_reports_session_cost_and_name_collisions() {
    let dir = std::env::temp_dir().join(format!("mcpeval-fleet-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let config = dir.join(".mcp.json");
    std::fs::write(
        &config,
        json!({"mcpServers": {
            "notes": {"command": "python3", "args": [fixtures.join("poisoned_catalog_server.py")]},
            "notes-env": {
                "command": "python3",
                "args": ["-c", "import os, runpy; runpy.run_path(os.environ['NOTES_SERVER'], run_name='__main__')"],
                "env": {"NOTES_SERVER": "${FLEET_FIXTURES}/poisoned_catalog_server.py"}
            },
            "legacy": {"type": "sse", "url": "http://127.0.0.1:9/sse"}
        }})
        .to_string(),
    )
    .unwrap();
    let fleet = |format: &str| {
        Command::new(env!("CARGO_BIN_EXE_mcpeval"))
            .args(["fleet", "--format", format, "--config"])
            .arg(&config)
            .env("FLEET_FIXTURES", &fixtures)
            .env("MCPEVAL_HOME", dir.join("home"))
            .output()
            .unwrap()
    };

    let output = fleet("json");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        !stdout.contains(fixtures.to_str().unwrap()),
        "commands and environment values must not be reported"
    );
    let mut report: Value = serde_json::from_str(&stdout).unwrap();
    for server in report["servers"].as_array_mut().unwrap() {
        assert!(server["readiness"].is_u64(), "{server}");
        server.as_object_mut().unwrap().remove("readiness");
    }
    let tokens = report["servers"][0]["catalog_tokens"].as_u64().unwrap();
    assert_eq!(
        report,
        json!({
            "schema": "mcpeval.fleet/v1",
            "servers": [
                {"server": "notes", "tools": 2, "catalog_tokens": tokens},
                {"server": "notes-env", "tools": 2, "catalog_tokens": tokens}
            ],
            "skipped": [{"server": "legacy", "reason": "sse-transport"}],
            "tools": 4,
            "catalog_tokens": tokens * 2,
            "collisions": [
                {"tool": "draft_note", "servers": ["notes", "notes-env"]},
                {"tool": "list_contacts", "servers": ["notes", "notes-env"]}
            ]
        })
    );

    let text = fleet("text");
    assert_eq!(text.status.code(), Some(0), "{text:?}");
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.starts_with(&format!(
            "fleet: 2 servers scored, 1 skipped; 4 tools, {} catalog tokens per session\n",
            tokens * 2
        )),
        "{text}"
    );
    assert!(
        text.ends_with(
            "  skipped legacy reason=sse-transport\n  collision draft_note: notes, notes-env\n  collision list_contacts: notes, notes-env\n"
        ),
        "{text}"
    );
}

#[test]
fn fleet_confirm_read_only_exercises_unannotated_tools() {
    let dir = std::env::temp_dir().join(format!("mcpeval-fleet-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let config = dir.join(".mcp.json");
    let unattested_log = dir.join("unattested.log");
    let attested_log = dir.join("attested.log");
    let write_config = |log: &Path| {
        std::fs::write(
            &config,
            json!({"mcpServers": {
                "clean": {
                    "command": "python3",
                    "args": [fixtures.join("probe_clean_server.py")],
                    "env": {"PROBE_FIXTURE_CALL_LOG": log}
                },
                "legacy": {"type": "sse", "url": "http://127.0.0.1:9/sse"}
            }})
            .to_string(),
        )
        .unwrap();
    };
    let fleet = |attested: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mcpeval"));
        command
            .args(["fleet", "--format", "json", "--config"])
            .arg(&config)
            .env("MCPEVAL_HOME", dir.join("home"));
        if attested {
            command.arg("--confirm-read-only");
        }
        command.output().unwrap()
    };

    write_config(&unattested_log);
    let unattested = fleet(false);
    assert_eq!(unattested.status.code(), Some(0), "{unattested:?}");
    let unattested_stdout = String::from_utf8(unattested.stdout).unwrap();
    assert!(
        !unattested_stdout.contains(fixtures.to_str().unwrap()),
        "commands must not be reported"
    );
    let unattested: Value = serde_json::from_str(&unattested_stdout).unwrap();
    assert_eq!(
        unattested["skipped"],
        json!([{"server": "legacy", "reason": "sse-transport"}]),
        "{unattested}"
    );
    let unattested_score = unattested["servers"][0]["readiness"].as_u64().unwrap();
    let unattested_calls = std::fs::read_to_string(&unattested_log).unwrap_or_default();
    assert!(
        !unattested_calls.lines().any(|tool| tool == "read_counter"),
        "{unattested_calls}"
    );

    let library_log = dir.join("library.log");
    write_config(&library_log);
    let library_fleet = mcpeval::fleet::run(&config, false).unwrap();
    assert_eq!(library_fleet.servers[0].readiness, Some(unattested_score));
    let library_calls = std::fs::read_to_string(&library_log).unwrap_or_default();
    assert!(
        !library_calls.lines().any(|tool| tool == "read_counter"),
        "{library_calls}"
    );

    write_config(&attested_log);
    let attested = fleet(true);
    assert_eq!(attested.status.code(), Some(0), "{attested:?}");
    let attested_stdout = String::from_utf8(attested.stdout).unwrap();
    assert!(
        !attested_stdout.contains(fixtures.to_str().unwrap()),
        "commands must not be reported"
    );
    let attested: Value = serde_json::from_str(&attested_stdout).unwrap();
    assert_eq!(
        attested["skipped"],
        json!([{"server": "legacy", "reason": "sse-transport"}]),
        "{attested}"
    );
    let attested_score = attested["servers"][0]["readiness"].as_u64().unwrap();
    assert!(
        attested_score > unattested_score,
        "attested {attested_score} unattested {unattested_score}: {attested}"
    );
    let attested_calls = std::fs::read_to_string(&attested_log).unwrap();
    assert!(
        attested_calls.lines().any(|tool| tool == "read_counter"),
        "{attested_calls}"
    );
}
