use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use serde_json::Value;

use crate::correlate::Correlator;
use crate::fingerprint::Salt;
use crate::loopback::{read_http_request, HttpReadLimits, HttpReadPolicy, Provenance};
use crate::store::Store;

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const WORKER_COUNT: usize = 8;
const REQUEST_QUEUE_CAPACITY: usize = 32;
const FORWARDED_REQUEST_HEADERS: [&str; 9] = [
    "accept",
    "content-type",
    "mcp-protocol-version",
    "mcp-session-id",
    "mcp-method",
    "mcp-name",
    "last-event-id",
    "authorization",
    "origin",
];
/// Request headers that mirror a tool argument are forwarded by prefix.
const FORWARDED_REQUEST_PREFIX: &str = "mcp-param-";
const FORWARDED_RESPONSE_HEADERS: [&str; 3] =
    ["content-type", "mcp-protocol-version", "mcp-session-id"];

pub fn run(
    server: String,
    listen: String,
    upstream: String,
    allow_remote: bool,
) -> anyhow::Result<()> {
    if !crate::privacy::valid_server(&server) {
        bail!("server must be a valid privacy-safe label");
    }
    let address: SocketAddr = listen.parse().context("listen address is invalid")?;
    if !address.ip().is_loopback() {
        bail!("HTTP capture listeners must use a loopback address");
    }
    let upstream = crate::http_client::validate_endpoint(&upstream, allow_remote)?;
    let listener = TcpListener::bind(address).context("binding HTTP listener failed")?;
    let store = Store::open(None).context("opening recording store")?;
    let salt = Salt::load(store.root()).context("loading fingerprint salt")?;
    let session =
        std::env::var("MCPEVAL_SESSION").unwrap_or_else(|_| uuid::Uuid::new_v4().to_string());
    let state = Arc::new(Mutex::new(CaptureState {
        correlator: Correlator::new(server, session, salt),
        store,
    }));
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(IO_TIMEOUT)
        .timeout_read(IO_TIMEOUT)
        .timeout_write(IO_TIMEOUT)
        .build();
    let (sender, receiver) = mpsc::sync_channel::<TcpStream>(REQUEST_QUEUE_CAPACITY);
    let receiver = Arc::new(Mutex::new(receiver));
    for _ in 0..WORKER_COUNT {
        let agent = agent.clone();
        let receiver = Arc::clone(&receiver);
        let upstream = upstream.clone();
        let state = Arc::clone(&state);
        thread::spawn(move || loop {
            let stream = {
                let Ok(receiver) = receiver.lock() else {
                    return;
                };
                let Ok(stream) = receiver.recv() else {
                    return;
                };
                stream
            };
            let _ = forward(stream, &agent, &upstream, &state);
        });
    }
    for connection in listener.incoming() {
        let stream = connection.context("accepting HTTP connection failed")?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        match sender.try_send(stream) {
            Ok(()) => {}
            Err(TrySendError::Full(mut stream)) => {
                let _ = write_response(&mut stream, 503, &[], &[]);
            }
            Err(TrySendError::Disconnected(_)) => bail!("HTTP workers stopped"),
        }
    }
    Ok(())
}

struct CaptureState {
    correlator: Correlator,
    store: Store,
}

struct IncomingRequest {
    method: String,
    headers: Vec<(String, String)>,
    provenance: Provenance,
    body: Vec<u8>,
}

fn forward(
    mut stream: TcpStream,
    agent: &ureq::Agent,
    upstream: &str,
    state: &Mutex<CaptureState>,
) -> anyhow::Result<()> {
    let incoming = match read_request(&mut stream) {
        Ok(request) => request,
        Err(_) => {
            let _ = write_response(&mut stream, 400, &[], &[]);
            return Ok(());
        }
    };
    if let Some((status, _)) = incoming.provenance.rejection() {
        return write_response(&mut stream, status, &[], &[]);
    }
    if incoming.method == "POST" && !incoming.provenance.is_json() {
        return write_response(&mut stream, 415, &[], &[]);
    }
    let started_ms = now_ms();
    let request_scope = uuid::Uuid::new_v4().to_string();
    let request_value = serde_json::from_slice::<Value>(&incoming.body).ok();
    {
        let mut capture = state
            .lock()
            .map_err(|_| anyhow::anyhow!("capture state failed"))?;
        if let Some(value) = &request_value {
            capture
                .correlator
                .on_outbound_scoped(value, started_ms, &request_scope);
        } else {
            let record = capture.correlator.on_unparsed("outbound", started_ms);
            capture.store.append(&record)?;
        }
    }
    let mut outgoing = agent.request(&incoming.method, upstream);
    for (name, value) in &incoming.headers {
        if FORWARDED_REQUEST_HEADERS
            .iter()
            .any(|allowed| name.eq_ignore_ascii_case(allowed))
            || name
                .to_ascii_lowercase()
                .starts_with(FORWARDED_REQUEST_PREFIX)
        {
            outgoing = outgoing.set(name, value);
        }
    }
    let upstream_response = match outgoing.send_bytes(&incoming.body) {
        Ok(response) => response,
        Err(ureq::Error::Status(_, response)) => response,
        Err(_) => {
            write_response(&mut stream, 502, &[], &[])?;
            return Ok(());
        }
    };
    let status = upstream_response.status();
    let headers = FORWARDED_RESPONSE_HEADERS
        .iter()
        .filter_map(|name| {
            upstream_response
                .header(name)
                .map(|value| ((*name).to_owned(), value.to_owned()))
        })
        .collect::<Vec<_>>();
    let body = read_bounded(upstream_response.into_reader())?;
    {
        let mut capture = state
            .lock()
            .map_err(|_| anyhow::anyhow!("capture state failed"))?;
        if let Some(value) = response_value(&headers, &body) {
            if let Some(record) =
                capture
                    .correlator
                    .on_inbound_scoped(&value, now_ms(), &request_scope)
            {
                capture.store.append(&record)?;
            }
        } else {
            let record = capture.correlator.on_unparsed("inbound", now_ms());
            capture.store.append(&record)?;
        }
    }
    write_response(&mut stream, status, &headers, &body)?;
    Ok(())
}

fn read_request(stream: &mut TcpStream) -> anyhow::Result<IncomingRequest> {
    let parsed = read_http_request(
        stream,
        HttpReadLimits {
            max_header_bytes: MAX_HEADER_BYTES,
            max_body_bytes: MAX_BODY_BYTES,
            timeout: IO_TIMEOUT,
        },
        HttpReadPolicy::Shim,
    )?;
    Ok(IncomingRequest {
        method: parsed.method,
        headers: parsed.headers,
        provenance: parsed.provenance,
        body: parsed.body,
    })
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(String, String)],
    body: &[u8],
) -> anyhow::Result<()> {
    write!(stream, "HTTP/1.1 {status} {}\r\n", reason(status))?;
    for (name, value) in headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(
        stream,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Response",
    }
}

fn response_value(headers: &[(String, String)], body: &[u8]) -> Option<Value> {
    let content_type = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.split(';').next().unwrap_or(""));
    match content_type {
        Some("application/json") => serde_json::from_slice(body).ok(),
        Some("text/event-stream") => std::str::from_utf8(body).ok().and_then(|text| {
            text.replace("\r\n", "\n")
                .split("\n\n")
                .filter_map(|event| {
                    let data = event
                        .lines()
                        .filter_map(|line| line.strip_prefix("data:"))
                        .map(str::trim_start)
                        .collect::<Vec<_>>()
                        .join("\n");
                    serde_json::from_str(&data).ok()
                })
                .find(|value: &Value| value.get("id").is_some())
        }),
        _ => None,
    }
}

fn read_bounded(mut reader: impl Read) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    reader
        .by_ref()
        .take((MAX_BODY_BYTES + 1) as u64)
        .read_to_end(&mut body)?;
    if body.len() > MAX_BODY_BYTES {
        bail!("HTTP body exceeded the size limit");
    }
    Ok(body)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
