//! HTTPS requests with ESP-IDF's HTTP client, certificates checked against
//! ESP-IDF's CA bundle (`esp_crt_bundle`). Blocking: call only from the
//! low-priority helper threads, never the node thread. (Statpost may be
//! configured with a plain-HTTP URL, as ASL3's default is; the same client
//! then makes a plain request.)
//!
//! URLs may carry secrets (a validation URL holds the caller's token) and
//! bodies may too (the registration body holds the node password), so
//! nothing here logs a URL or a body.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use esp_idf_svc::http::client::{Configuration, EspHttpConnection};
use esp_idf_svc::http::Method;

/// A reply: status and at most `max_body` bytes of body.
#[derive(Debug)]
pub struct Reply {
    /// HTTP status code.
    pub status: u16,
    /// Body (truncated to the caller's limit).
    pub body: Vec<u8>,
    /// True if the body was longer than the limit.
    pub truncated: bool,
    /// The reply's `Date` header, if any (the board's only wall clock).
    pub date: Option<String>,
}

fn connection(timeout: Duration) -> anyhow::Result<EspHttpConnection> {
    connection_with(timeout, None)
}

fn connection_with(timeout: Duration, buffer: Option<usize>) -> anyhow::Result<EspHttpConnection> {
    Ok(EspHttpConnection::new(&Configuration {
        crt_bundle_attach: Some(esp_idf_svc::sys::esp_crt_bundle_attach),
        timeout: Some(timeout),
        buffer_size: buffer,
        buffer_size_tx: buffer,
        ..Default::default()
    })?)
}

fn read_reply(
    conn: &mut EspHttpConnection,
    max_body: usize,
    deadline: Instant,
) -> anyhow::Result<Reply> {
    conn.initiate_response()?;
    let status = conn.status();
    let date = conn.header("Date").map(str::to_owned);
    let mut body = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 512];
    loop {
        if Instant::now() > deadline {
            bail!("deadline passed while reading the reply");
        }
        let n = conn.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let room = max_body.saturating_sub(body.len());
        if n > room {
            truncated = true;
        }
        body.extend_from_slice(&buf[..n.min(room)]);
    }
    Ok(Reply {
        status,
        body,
        truncated,
        date,
    })
}

/// GET `url`. `deadline` bounds the whole exchange (each network operation
/// also times out after it).
pub fn get(url: &str, deadline: Duration, max_body: usize) -> anyhow::Result<Reply> {
    let end = Instant::now() + deadline;
    let mut conn = connection(deadline)?;
    conn.initiate_request(Method::Get, url, &[("user-agent", "asterism")])
        .map_err(|e| anyhow!("request failed: {e}"))?;
    read_reply(&mut conn, max_body, end)
}

/// POST a JSON `body` to `url`.
pub fn post_json(
    url: &str,
    body: &[u8],
    deadline: Duration,
    max_body: usize,
) -> anyhow::Result<Reply> {
    let end = Instant::now() + deadline;
    let mut conn = connection(deadline)?;
    let len = body.len().to_string();
    conn.initiate_request(
        Method::Post,
        url,
        &[
            ("user-agent", "asterism"),
            ("content-type", "application/json"),
            ("content-length", &len),
        ],
    )
    .map_err(|e| anyhow!("request failed: {e}"))?;
    conn.write_all(body)?;
    read_reply(&mut conn, max_body, end)
}

/// POST `body` to `url` with these headers. They may hold a key, so neither
/// they nor the body are ever in an error. The larger buffer is for services
/// that answer with long header lines.
#[cfg(feature = "mesh")]
pub fn post(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    deadline: Duration,
    max_body: usize,
) -> anyhow::Result<Reply> {
    let end = Instant::now() + deadline;
    let mut conn = connection_with(deadline, Some(2048))?;
    let len = body.len().to_string();
    let mut all = vec![("user-agent", "asterism"), ("content-length", len.as_str())];
    all.extend_from_slice(headers);
    conn.initiate_request(Method::Post, url, &all)
        .map_err(|e| anyhow!("request failed: {e}"))?;
    conn.write_all(body)?;
    read_reply(&mut conn, max_body, end)
}
