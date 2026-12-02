//! A streaming GET for update packages: certificates checked against
//! ESP-IDF's CA bundle (as registration does), redirects followed by hand
//! so each one is checked ([`asterism_plugin_ota::fetch::check_redirect`]),
//! a size limit from `Content-Length` and while reading, per-operation
//! timeouts and a whole-download deadline.
//!
//! The TLS session (mbedTLS buffers, about 40 to 50 KB, in PSRAM through
//! `CONFIG_MBEDTLS_EXTERNAL_MEM_ALLOC`) exists only while a fetch runs.
//! URLs are logged by host only: GitHub's asset URLs carry signed query
//! strings.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use asterism_plugin_ota::fetch::{self, RedirectPolicy};
use esp_idf_svc::http::client::{Configuration, EspHttpConnection, FollowRedirectsPolicy};
use esp_idf_svc::http::Method;

/// What [`get`] hands each chunk to. Returning `Ok(false)` stops the
/// download early (the manifest said "not newer").
pub trait Body {
    /// One chunk of the body.
    fn chunk(&mut self, data: &[u8]) -> anyhow::Result<bool>;
}

fn connection() -> anyhow::Result<EspHttpConnection> {
    Ok(EspHttpConnection::new(&Configuration {
        crt_bundle_attach: Some(esp_idf_svc::sys::esp_crt_bundle_attach),
        timeout: Some(Duration::from_millis(fetch::IO_TIMEOUT_MS)),
        follow_redirects_policy: FollowRedirectsPolicy::FollowNone,
        // Receive buffer (chunk size), and room in the request buffer for
        // GitHub's long signed asset URLs.
        buffer_size: Some(4096),
        buffer_size_tx: Some(2048),
        ..Default::default()
    })?)
}

/// The host part of a URL, for log lines.
pub fn host_of(url: &str) -> &str {
    fetch::parse(url).map(|u| u.host).unwrap_or("?")
}

/// GETs `url` and streams the body to `body`. At most `max_len` bytes are
/// accepted. Returns the number of body bytes read.
pub fn get(
    url: &str,
    policy: RedirectPolicy,
    max_len: u64,
    body: &mut impl Body,
) -> anyhow::Result<u64> {
    let deadline = Instant::now() + Duration::from_millis(fetch::DOWNLOAD_DEADLINE_MS);
    fetch::parse(url).map_err(|e| anyhow!("{e}"))?;
    let mut url = url.to_string();
    let mut redirects = 0;
    loop {
        let mut conn = connection()?;
        conn.initiate_request(Method::Get, &url, &[("user-agent", "asterism-ota")])
            .map_err(|e| anyhow!("request to {} failed: {e}", host_of(&url)))?;
        conn.initiate_response()
            .map_err(|e| anyhow!("no response from {}: {e}", host_of(&url)))?;
        let status = conn.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            redirects += 1;
            let next = conn
                .header("Location")
                .ok_or_else(|| anyhow!("redirect without a Location"))?
                .to_string();
            fetch::check_redirect(&next, redirects, policy).map_err(|e| anyhow!("{e}"))?;
            log::info!("update: redirected to {}", host_of(&next));
            url = next;
            continue;
        }
        if status == 404 {
            bail!("no such release file on {} (HTTP 404)", host_of(&url));
        }
        if status != 200 {
            bail!("HTTP {status} from {}", host_of(&url));
        }
        if let Some(n) = conn
            .header("Content-Length")
            .and_then(|v| v.parse::<u64>().ok())
        {
            if n > max_len {
                bail!("the file is {n} bytes, more than the {max_len} an update can be");
            }
        }
        // Over the internal-first malloc limit: in PSRAM.
        let mut buf = vec![0u8; esp_idf_svc::sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as usize + 1];
        let mut total: u64 = 0;
        loop {
            if Instant::now() > deadline {
                bail!(
                    "download took longer than {} s",
                    fetch::DOWNLOAD_DEADLINE_MS / 1000
                );
            }
            let n = conn
                .read(&mut buf)
                .map_err(|e| anyhow!("read failed: {e}"))?;
            if n == 0 {
                return Ok(total);
            }
            total += n as u64;
            if total > max_len {
                bail!("the file is larger than the {max_len} bytes an update can be");
            }
            if !body.chunk(&buf[..n])? {
                return Ok(total);
            }
        }
    }
}
