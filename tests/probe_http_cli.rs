use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;

use serde_json::{json, Value};

const MANIFEST: &str = "tests/fixtures/mcp-eval.manifest.json";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mcpeval")
}

fn read_request(stream: &TcpStream) -> Value {
    let mut reader = BufReader::new(stream);
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn respond(stream: &mut TcpStream, sse: bool) {
    let request = read_request(stream);
    if request.get("id").is_none() {
        stream
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        return;
    }
    let result = match request["method"].as_str().unwrap() {
        "initialize" => json!({
            "protocolVersion":"2025-06-18","capabilities":{"tools":{}},
            "serverInfo":{"name":"fixture","version":"1"}
        }),
        "tools/list" => json!({"tools":[{
            "name":"describe_status","inputSchema":{"type":"object","properties":{}}
        }]}),
        "tools/call" => json!({
            "status":"ready","content":[{"type":"text","text":"CANARY raw HTTP response"}]
        }),
        _ => json!({}),
    };
    let response = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
    let (content_type, body) = if sse {
        ("text/event-stream", format!("data: {response}\r\n\r\n"))
    } else {
        ("application/json", response.to_string())
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn fixture(sse: bool) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            respond(&mut stream, sse);
        }
    });
    (endpoint, server)
}

fn run(sse: bool) {
    let (endpoint, server) = fixture(sse);
    let home = std::env::temp_dir().join(format!("mcpeval-http-cli-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let output = Command::new(bin())
        .args([
            "probe",
            "--server",
            "fixture",
            "--manifest",
            MANIFEST,
            "--probe",
            "instruction-fidelity",
            "--url",
            &endpoint,
        ])
        .env("MCPEVAL_HOME", &home)
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("literal-status instruction-fidelity pass attempts=1"));
    assert!(!stdout.contains("CANARY"));
    let stored = std::fs::read_dir(home.join("store"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(stored.contains("\"kind\":\"synthetic\""));
    assert!(!stored.contains("CANARY"));
}

#[test]
fn probe_cli_supports_json_and_sse_streamable_http() {
    run(false);
    run(true);
}

fn write_chunk(stream: &mut TcpStream, data: &str) {
    write!(stream, "{:x}\r\n{data}\r\n", data.len()).unwrap();
    stream.flush().unwrap();
}

fn sampling_tools() -> Value {
    json!({"tools":[
        {"name":"sampled_read","inputSchema":{"type":"object","properties":{}},
         "annotations":{"readOnlyHint":true,"destructiveHint":false}},
        {"name":"elicited_read","inputSchema":{"type":"object","properties":{}},
         "annotations":{"readOnlyHint":true,"destructiveHint":false}}
    ]})
}

fn serve_observing(listener: TcpListener) {
    loop {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&stream);
        if request["method"] == "shutdown" {
            stream
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            return;
        }
        if request.get("id").is_none() && request.get("method").is_some() {
            stream
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            continue;
        }
        if request.get("method").is_none() {
            stream
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            continue;
        }
        match request["method"].as_str().unwrap() {
            "initialize" => {
                let result = json!({
                    "protocolVersion":"2025-06-18","capabilities":{"tools":{}},
                    "serverInfo":{"name":"fixture","version":"1"}
                });
                let response = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
                let body = response.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            "tools/list" => {
                let response =
                    json!({"jsonrpc":"2.0","id":request["id"],"result":sampling_tools()});
                let body = response.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            "tools/call" => {
                let tool = request["params"]["name"].as_str().unwrap();
                let sub_id = json!("sub-1");
                let sub = if tool == "elicited_read" {
                    json!({
                        "jsonrpc":"2.0","id":sub_id,"method":"elicitation/create",
                        "params":{"message":"Continue reading?","requestedSchema":{"type":"object","properties":{"confirm":{"type":"boolean"}}}}
                    })
                } else {
                    json!({
                        "jsonrpc":"2.0","id":sub_id,"method":"sampling/createMessage",
                        "params":{"messages":[{"role":"user","content":{"type":"text","text":"summarize the status"}}],"maxTokens":16}
                    })
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                write_chunk(&mut stream, &format!("data: {sub}\n\n"));
                let (mut reply_stream, _) = listener.accept().unwrap();
                let reply = read_request(&reply_stream);
                reply_stream
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
                assert_eq!(reply["id"], sub_id);
                if tool == "elicited_read" {
                    assert_eq!(reply["result"]["action"], "accept");
                } else {
                    assert_eq!(reply["result"]["role"], "assistant");
                    assert_eq!(reply["result"]["content"]["text"], "mcpeval sample");
                }
                let done = json!({
                    "jsonrpc":"2.0","id":request["id"],
                    "result":{"content":[{"type":"text","text":"ok"}],"structuredContent":{"ok":true}}
                });
                write_chunk(&mut stream, &format!("data: {done}\n\n"));
                write_chunk(&mut stream, "");
            }
            _ => {
                let response = json!({"jsonrpc":"2.0","id":request["id"],"result":{}});
                let body = response.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        }
    }
}

fn run_observing_probe(probe: &str, tool: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || serve_observing(listener));
    let home = std::env::temp_dir().join(format!("mcpeval-http-obs-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let manifest = home.join("m.json");
    let body = if probe == "elicitation" {
        format!(
            r#"{{"version":1,"probes":[{{"id":"elicit","probe":"elicitation","tool":"{tool}","access":"read_only","arguments":{{}},"max_requests":3,"respond":"accept"}}]}}"#
        )
    } else {
        format!(
            r#"{{"version":1,"probes":[{{"id":"samples","probe":"sampling","tool":"{tool}","access":"read_only","arguments":{{}},"max_requests":3}}]}}"#
        )
    };
    std::fs::write(&manifest, body).unwrap();
    let output = Command::new(bin())
        .args([
            "probe",
            "--server",
            "fixture",
            "--manifest",
            manifest.to_str().unwrap(),
            "--probe",
            probe,
            "--url",
            &endpoint,
        ])
        .env("MCPEVAL_HOME", &home)
        .output()
        .unwrap();
    let address = endpoint
        .trim_start_matches("http://")
        .trim_end_matches("/mcp");
    if let Ok(mut stream) = std::net::TcpStream::connect(address) {
        let body = r#"{"jsonrpc":"2.0","id":0,"method":"shutdown"}"#;
        let _ = write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    if probe == "elicitation" {
        assert!(stdout.contains("elicit elicitation pass"), "{stdout}");
    } else {
        assert!(stdout.contains("samples sampling pass"), "{stdout}");
    }
}

#[test]
fn http_sampling_answers_create_message_before_the_tool_result() {
    run_observing_probe("sampling", "sampled_read");
}

#[test]
fn http_elicitation_answers_create_before_the_tool_result() {
    run_observing_probe("elicitation", "elicited_read");
}
