use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use mcpeval::http_client::HttpMcpClient;
use mcpeval::mcp_client::ToolResponse;
use serde_json::{json, Value};

fn read_request(stream: &TcpStream) -> (Vec<String>, Value) {
    let mut reader = BufReader::new(stream);
    let mut headers = Vec::new();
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
        headers.push(line.trim().to_owned());
    }
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body).unwrap();
    (headers, serde_json::from_slice(&body).unwrap())
}

fn serve(stream: &mut TcpStream, sse: bool, session_required: bool) {
    let (headers, request) = read_request(stream);
    assert!(headers
        .iter()
        .any(|line| line.eq_ignore_ascii_case("accept: application/json, text/event-stream")));
    assert!(headers
        .iter()
        .any(|line| line.eq_ignore_ascii_case("mcp-protocol-version: 2025-06-18")));
    if session_required {
        assert!(headers
            .iter()
            .any(|line| line.eq_ignore_ascii_case("mcp-session-id: fixture-session")));
    }
    if request.get("id").is_none() {
        stream
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        return;
    }
    let id = request["id"].as_u64().unwrap();
    let result = match request["method"].as_str().unwrap() {
        "initialize" => json!({
            "protocolVersion":"2025-06-18","capabilities":{"tools":{}},
            "serverInfo":{"name":"fixture","version":"1"}
        }),
        "tools/list" => json!({"tools":[{
            "name":"read_counter","inputSchema":{"type":"object","properties":{}},
            "annotations":{"readOnlyHint":true,"destructiveHint":false}
        }]}),
        "tools/call" => json!({"status":"ready","content":[{"type":"text","text":"CANARY raw"}]}),
        _ => json!({}),
    };
    let response = json!({"jsonrpc":"2.0","id":id,"result":result});
    let body = if sse {
        format!("event: message\ndata: {response}\n\n")
    } else {
        response.to_string()
    };
    let content_type = if sse {
        "text/event-stream"
    } else {
        "application/json"
    };
    let session = if request["method"] == "initialize" {
        "Mcp-Session-Id: fixture-session\r\n"
    } else {
        ""
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n{session}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn fixture(sse: bool) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        for index in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            serve(&mut stream, sse, index > 0);
        }
    });
    (endpoint, handle)
}

fn exercise(sse: bool) {
    let (endpoint, server) = fixture(sse);
    let mut client = HttpMcpClient::connect(&endpoint, false).unwrap();
    client.initialize().unwrap();
    let catalog = client.list_tools_catalog().unwrap();
    assert_eq!(catalog.tools.len(), 1);
    assert_eq!(catalog.tools[0].name, "read_counter");
    assert_eq!(catalog.tools[0].read_only_hint, Some(true));
    assert_eq!(catalog.tools[0].destructive_hint, Some(false));
    match client.call_tool("read_counter", &json!({})).unwrap() {
        ToolResponse::Success(value) => assert_eq!(value["status"], "ready"),
        ToolResponse::Error { .. } => panic!("fixture returned an error"),
    }
    server.join().unwrap();
}

#[test]
fn streamable_http_supports_json_and_sse_responses() {
    exercise(false);
    exercise(true);
}

fn write_chunk(mut writer: impl Write, data: &str) {
    write!(writer, "{:x}\r\n{data}\r\n", data.len()).unwrap();
}

fn write_final_chunk(stream: &mut TcpStream, data: &str) {
    // A client can close as soon as it reads the last SSE event.
    let mut response = Vec::new();
    write_chunk(&mut response, data);
    write_chunk(&mut response, "");
    stream.write_all(&response).unwrap();
}

#[test]
fn observing_sse_answers_sampling_before_the_tool_result() {
    for line_ending in ["\n", "\r\n", "\r"] {
        exercise_observing_sse(line_ending);
    }
}

fn exercise_observing_sse(line_ending: &'static str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let (_, request) = read_request(&stream);
            if request.get("id").is_none() {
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
                "tools/call" => {
                    let sub = json!({
                        "jsonrpc":"2.0","id":"sub-1","method":"sampling/createMessage",
                        "params":{"messages":[{"role":"user","content":{"type":"text","text":"summarize"}}],"maxTokens":8}
                    });
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    write_chunk(&mut stream, &format!("event: message{line_ending}"));
                    write_chunk(&mut stream, &format!("data: {sub}{line_ending}"));
                    write_chunk(&mut stream, line_ending);
                    let (mut reply_stream, _) = listener.accept().unwrap();
                    let (_, reply) = read_request(&reply_stream);
                    reply_stream
                        .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                    assert_eq!(reply["result"]["model"], "mcpeval-stub");
                    let done = json!({
                        "jsonrpc":"2.0","id":request["id"],
                        "result":{"content":[{"type":"text","text":"sampled"}],"structuredContent":{"ok":true}}
                    });
                    write_final_chunk(
                        &mut stream,
                        &format!("data: {done}{line_ending}{line_ending}"),
                    );
                }
                _ => panic!("unexpected method {}", request["method"]),
            }
        }
    });
    let mut client = HttpMcpClient::connect(&endpoint, false).unwrap();
    client
        .initialize_with_capabilities(&json!({"sampling":{}}))
        .unwrap();
    let (response, requests) = client
        .call_tool_observing(
            "sampled_read",
            &json!({}),
            &mut |method, _| {
                assert_eq!(method, "sampling/createMessage");
                Some(json!({
                    "role":"assistant",
                    "content":{"type":"text","text":"mcpeval sample"},
                    "model":"mcpeval-stub"
                }))
            },
            3,
        )
        .unwrap();
    match response {
        ToolResponse::Success(value) => assert_eq!(value["structuredContent"]["ok"], true),
        ToolResponse::Error { .. } => panic!("sampling call failed"),
    }
    assert_eq!(requests, 1);
    server.join().unwrap();
}

#[test]
fn observing_sse_rejects_invalid_sub_request_envelopes() {
    for (version, sub_id) in [("1.0", json!("sub-1")), ("2.0", Value::Null)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (_, request) = read_request(&stream);
            let sub = json!({"jsonrpc":version,"id":sub_id,"method":"sampling/createMessage"});
            let done = json!({"jsonrpc":"2.0","id":request["id"],"result":{"content":[]}});
            let body = format!("data: {sub}\n\ndata: {done}\n\n");
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let mut client = HttpMcpClient::connect(&endpoint, false).unwrap();
        let error = client
            .call_tool_observing(
                "sampled_read",
                &json!({}),
                &mut |_, _| panic!("observer called for an invalid sub-request"),
                1,
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid MCP server sub-request");
        server.join().unwrap();
    }
}

#[test]
fn observing_sse_fails_when_sub_requests_exceed_the_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let (_, request) = read_request(&stream);
            if request.get("id").is_none() {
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
                "tools/call" => {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    let first = json!({
                        "jsonrpc":"2.0","id":"sub-0","method":"sampling/createMessage",
                        "params":{"messages":[{"role":"user","content":{"type":"text","text":"summarize"}}],"maxTokens":8}
                    });
                    write_chunk(&mut stream, &format!("data: {first}\n\n"));
                    let (mut reply_stream, _) = listener.accept().unwrap();
                    let _ = read_request(&reply_stream);
                    reply_stream
                        .write_all(
                            b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                    let second = json!({
                        "jsonrpc":"2.0","id":"sub-1","method":"sampling/createMessage",
                        "params":{"messages":[{"role":"user","content":{"type":"text","text":"summarize"}}],"maxTokens":8}
                    });
                    write_final_chunk(&mut stream, &format!("data: {second}\n\n"));
                }
                _ => panic!("unexpected method {}", request["method"]),
            }
        }
    });
    let mut client = HttpMcpClient::connect(&endpoint, false).unwrap();
    client
        .initialize_with_capabilities(&json!({"sampling":{}}))
        .unwrap();
    let error = client
        .call_tool_observing(
            "sampled_read",
            &json!({}),
            &mut |_, _| {
                Some(json!({
                    "role":"assistant",
                    "content":{"type":"text","text":"mcpeval sample"},
                    "model":"mcpeval-stub"
                }))
            },
            1,
        )
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("more sub-requests"),
        "{error:#}"
    );
    server.join().unwrap();
}

#[test]
fn endpoint_policy_is_local_and_credential_free_by_default() {
    assert!(HttpMcpClient::connect("http://127.0.0.1:1/mcp", false).is_ok());
    assert!(HttpMcpClient::connect("http://localhost:1/mcp", false).is_ok());
    assert!(HttpMcpClient::connect("http://[::1]:8080/mcp", false).is_ok());
    assert!(HttpMcpClient::connect("http://[fe80::1]/mcp", false).is_err());
    assert!(HttpMcpClient::connect("http://example.com/mcp", true).is_err());
    assert!(HttpMcpClient::connect("https://example.com/mcp", false).is_err());
    assert!(HttpMcpClient::connect("https://example.com/mcp", true).is_ok());
    assert!(HttpMcpClient::connect("https://user:secret@example.com/mcp", true).is_err());
    assert!(HttpMcpClient::connect("https://example.com/mcp?token=secret", true).is_err());
}
