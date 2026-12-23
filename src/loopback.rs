//! Loopback checks shared by the HTTP client's endpoint policy and the
//! local HTTP listeners (`serve` and `shim-http`).
//!
//! Binding to loopback does not keep a browser out: a web page can POST to
//! 127.0.0.1 directly or through a rebound DNS name. A listener therefore
//! trusts a request only when it carries a loopback `Host`, a loopback
//! `Origin` when it carries one at all, and `Content-Type:
//! application/json`, which a cross-origin page cannot send without a CORS
//! preflight neither listener grants.

use std::io::{BufRead, BufReader, Read};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};

/// `localhost`, or an IPv4 or IPv6 loopback literal.
pub(crate) fn is_loopback_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(address) => address.is_loopback(),
        url::Host::Ipv6(address) => address.is_loopback(),
    }
}

/// The `Host`, `Origin`, and `Content-Type` of one request, each allowed
/// at most once.
#[derive(Default)]
pub(crate) struct Provenance {
    host: Option<String>,
    origin: Option<String>,
    content_type: Option<String>,
    duplicate: bool,
}

impl Provenance {
    /// Note one header. A repeat is recorded rather than failing the read:
    /// the request is consumed in full so that closing the socket after the
    /// 400 cannot reset it, which on Linux would discard the response before
    /// the client reads it.
    pub(crate) fn record(&mut self, name: &str, value: &str) {
        let slot = if name.eq_ignore_ascii_case("host") {
            &mut self.host
        } else if name.eq_ignore_ascii_case("origin") {
            &mut self.origin
        } else if name.eq_ignore_ascii_case("content-type") {
            &mut self.content_type
        } else {
            return;
        };
        if slot.is_some() {
            self.duplicate = true;
            return;
        }
        *slot = Some(value.trim().to_owned());
    }

    /// The status and error for a request that did not come from this
    /// machine, or `None` when its `Host` and any `Origin` both name loopback.
    pub(crate) fn rejection(&self) -> Option<(u16, &'static str)> {
        if self.duplicate {
            return Some((400, "Host, Origin, and Content-Type may appear only once"));
        }
        if self
            .origin
            .as_deref()
            .is_some_and(|origin| !is_loopback_origin(origin))
        {
            return Some((403, "Origin is not a loopback origin"));
        }
        match self.host.as_deref() {
            None => Some((400, "Host header is required")),
            Some(host) if !is_loopback_authority(host) => {
                Some((403, "Host is not a loopback host"))
            }
            Some(_) => None,
        }
    }

    /// Whether `Content-Type` is `application/json`, parameters aside.
    pub(crate) fn is_json(&self) -> bool {
        self.content_type.as_deref().is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
    }
}

/// An `Origin` value such as `http://localhost:6274`. The opaque `null`
/// origin of sandboxed frames and local files is not loopback.
fn is_loopback_origin(origin: &str) -> bool {
    url::Url::parse(origin).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host().is_some_and(|host| is_loopback_host(&host))
    })
}

/// A `Host` value: host and optional port, nothing else.
fn is_loopback_authority(authority: &str) -> bool {
    !authority.contains(['/', '@', '?', '#', '\\'])
        && url::Url::parse(&format!("http://{authority}/"))
            .is_ok_and(|parsed| parsed.host().is_some_and(|host| is_loopback_host(&host)))
}

/// Header and body bounds for one loopback listener.
pub(crate) struct HttpReadLimits {
    pub(crate) max_header_bytes: usize,
    pub(crate) max_body_bytes: usize,
    pub(crate) timeout: Duration,
}

/// Listener-specific request-line, header, and body rules.
#[derive(Clone, Copy)]
pub(crate) enum HttpReadPolicy {
    /// `serve`: skip malformed header lines, keep the last Content-Length,
    /// ignore a failed header timeout set, and read the body against the
    /// request deadline.
    Serve,
    /// `shim-http`: reject extra request-line tokens and invalid headers,
    /// keep the first Content-Length, fail a header timeout set, and read
    /// the body with `read_exact`.
    Shim,
}

pub(crate) struct ParsedHttpRequest {
    pub(crate) method: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) provenance: Provenance,
    pub(crate) body: Vec<u8>,
}

pub(crate) fn read_http_request(
    stream: &mut TcpStream,
    limits: HttpReadLimits,
    policy: HttpReadPolicy,
) -> anyhow::Result<ParsedHttpRequest> {
    let mut reader = BufReader::new(stream);
    let deadline = Instant::now() + limits.timeout;
    let request_line = read_line_bounded(
        &mut reader,
        limits.max_header_bytes,
        deadline,
        matches!(policy, HttpReadPolicy::Serve),
    )?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().context("HTTP method is missing")?.to_owned();
    let _path = parts.next().context("HTTP path is missing")?;
    match policy {
        HttpReadPolicy::Serve => {
            if parts.next() != Some("HTTP/1.1") {
                bail!("unsupported HTTP request line");
            }
        }
        HttpReadPolicy::Shim => {
            if parts.next() != Some("HTTP/1.1") || parts.next().is_some() {
                bail!("unsupported HTTP request line");
            }
        }
    }
    let mut headers = Vec::new();
    let mut provenance = Provenance::default();
    let mut content_length = 0usize;
    let mut header_bytes = request_line.len();
    loop {
        let line = read_line_bounded(
            &mut reader,
            limits.max_header_bytes.saturating_sub(header_bytes),
            deadline,
            matches!(policy, HttpReadPolicy::Serve),
        )?;
        header_bytes = header_bytes.saturating_add(line.len());
        if matches!(policy, HttpReadPolicy::Shim) && header_bytes > limits.max_header_bytes {
            bail!("HTTP headers exceeded the size limit");
        }
        if line == "\r\n" {
            break;
        }
        match policy {
            HttpReadPolicy::Serve => {
                if let Some((name, value)) = line.trim_end_matches(['\r', '\n']).split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().context("invalid Content-Length")?;
                    } else {
                        provenance.record(name, value);
                    }
                }
            }
            HttpReadPolicy::Shim => {
                let (name, value) = line
                    .trim_end_matches(['\r', '\n'])
                    .split_once(':')
                    .context("HTTP header is invalid")?;
                if name.is_empty()
                    || name
                        .bytes()
                        .any(|byte| !byte.is_ascii_alphanumeric() && byte != b'-')
                {
                    bail!("HTTP header name is invalid");
                }
                let value = value.trim();
                if value.bytes().any(|byte| byte.is_ascii_control()) {
                    bail!("HTTP header value is invalid");
                }
                provenance.record(name, value);
                headers.push((name.to_owned(), value.to_owned()));
            }
        }
    }
    if matches!(policy, HttpReadPolicy::Shim) {
        content_length = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| value.parse::<usize>())
            .transpose()?
            .unwrap_or(0);
    }
    if content_length > limits.max_body_bytes {
        bail!("HTTP body exceeded the size limit");
    }
    let body = match policy {
        HttpReadPolicy::Serve => read_body_deadline(&mut reader, content_length, deadline)?,
        HttpReadPolicy::Shim => {
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body)?;
            body
        }
    };
    Ok(ParsedHttpRequest {
        method,
        headers,
        provenance,
        body,
    })
}

fn read_body_deadline(
    reader: &mut BufReader<&mut TcpStream>,
    content_length: usize,
    deadline: Instant,
) -> anyhow::Result<Vec<u8>> {
    let mut body = vec![0; content_length];
    let mut consumed = 0;
    while consumed < body.len() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("HTTP request deadline exceeded")?;
        reader.get_mut().set_read_timeout(Some(remaining))?;
        let received = reader.read(&mut body[consumed..])?;
        if received == 0 {
            bail!("HTTP request ended before the body was complete");
        }
        consumed += received;
    }
    Ok(body)
}

fn read_line_bounded(
    reader: &mut BufReader<&mut TcpStream>,
    limit: usize,
    deadline: Instant,
    ignore_timeout_set_error: bool,
) -> anyhow::Result<String> {
    if limit == 0 {
        bail!("HTTP headers exceeded the size limit");
    }
    let mut bytes = Vec::new();
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("HTTP request deadline exceeded")?;
        if ignore_timeout_set_error {
            reader.get_mut().set_read_timeout(Some(remaining)).ok();
        } else {
            reader.get_mut().set_read_timeout(Some(remaining))?;
        }
        let available = reader.fill_buf()?;
        if available.is_empty() {
            bail!("HTTP request ended before the headers were complete");
        }
        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if bytes.len().saturating_add(consumed) > limit {
            bail!("HTTP headers exceeded the size limit");
        }
        let complete = available.get(consumed.saturating_sub(1)) == Some(&b'\n');
        bytes.extend_from_slice(&available[..consumed]);
        reader.consume(consumed);
        if complete {
            return String::from_utf8(bytes).context("HTTP headers are not UTF-8");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn serve_limits() -> HttpReadLimits {
        HttpReadLimits {
            max_header_bytes: 16 * 1024,
            max_body_bytes: 1024 * 1024,
            timeout: TIMEOUT,
        }
    }

    fn shim_limits() -> HttpReadLimits {
        HttpReadLimits {
            max_header_bytes: 64 * 1024,
            max_body_bytes: 8 * 1024 * 1024,
            timeout: TIMEOUT,
        }
    }

    fn parse(
        policy: HttpReadPolicy,
        limits: HttpReadLimits,
        request: &str,
    ) -> anyhow::Result<ParsedHttpRequest> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = request.to_owned();
        let writer = thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).unwrap();
            stream.write_all(payload.as_bytes()).unwrap();
        });
        let (mut stream, _) = listener.accept().unwrap();
        let result = read_http_request(&mut stream, limits, policy);
        writer.join().unwrap();
        result
    }

    fn request_with_pad(pad_len: usize) -> String {
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: {}\r\nContent-Length: 0\r\n\r\n",
            "a".repeat(pad_len)
        )
    }

    #[test]
    fn serve_rejects_headers_over_16_kib() {
        let request = request_with_pad(16 * 1024);
        assert!(parse(HttpReadPolicy::Serve, serve_limits(), &request).is_err());
    }

    #[test]
    fn shim_accepts_headers_between_16_and_64_kib() {
        let request = request_with_pad(20 * 1024);
        parse(HttpReadPolicy::Shim, shim_limits(), &request).unwrap();
    }

    #[test]
    fn serve_skips_a_malformed_header_and_shim_rejects_it() {
        let request =
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nnot-a-header\r\nContent-Length: 0\r\n\r\n";
        parse(HttpReadPolicy::Serve, serve_limits(), request).unwrap();
        assert!(parse(HttpReadPolicy::Shim, shim_limits(), request).is_err());
    }

    #[test]
    fn extra_request_line_token_is_serve_only() {
        let request = "POST /mcp HTTP/1.1 extra\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n";
        parse(HttpReadPolicy::Serve, serve_limits(), request).unwrap();
        assert!(parse(HttpReadPolicy::Shim, shim_limits(), request).is_err());
    }

    #[test]
    fn duplicate_content_length_is_last_for_serve_and_first_for_shim() {
        let request = "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab";
        let serve = parse(HttpReadPolicy::Serve, serve_limits(), request).unwrap();
        assert_eq!(serve.body, b"ab");
        let shim = parse(HttpReadPolicy::Shim, shim_limits(), request).unwrap();
        assert_eq!(shim.body, b"a");
    }

    #[test]
    fn both_policies_reject_invalid_content_length() {
        let request = "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: abc\r\n\r\n";
        assert!(parse(HttpReadPolicy::Serve, serve_limits(), request).is_err());
        assert!(parse(HttpReadPolicy::Shim, shim_limits(), request).is_err());
    }
}
