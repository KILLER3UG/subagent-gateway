//! Web tools: fetch a URL and return readable text (SSRF-protected and size-bounded).
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use regex::Regex;
use reqwest::redirect::Policy;
use serde_json::{json, Value};

use crate::agent::tools::{Tool, ToolSpec};

const MAX_OUTPUT: usize = 20_000;
const MAX_DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

fn script_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<(script|style)[^>]*>.*?</(script|style)>").unwrap())
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap())
}

fn space_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn strip_html(html: &str) -> String {
    let without_scripts = script_re().replace_all(html, " ");
    let without_tags = tag_re().replace_all(&without_scripts, " ");
    space_re().replace_all(&without_tags, " ").trim().to_string()
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 0
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // CGNAT 100.64.0.0/10
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
                // IETF protocol assignments 192.0.0.0/24
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                // Benchmarking 198.18.0.0/15
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                // Reserved 240.0.0.0/4
                || o[0] >= 240
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(v4));
            }
            let s = v6.segments();
            // Deprecated IPv4-compatible ::a.b.c.d
            if s[0..6] == [0, 0, 0, 0, 0, 0] && (s[6] != 0 || s[7] > 1) {
                return true;
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique local fc00::/7
                || (s[0] & 0xfe00) == 0xfc00
                // Link-local fe80::/10
                || (s[0] & 0xffc0) == 0xfe80
                // Deprecated site-local fec0::/10
                || (s[0] & 0xffc0) == 0xfec0
                // NAT64 64:ff9b::/96
                || (s[0] == 0x0064 && s[1] == 0xff9b)
                // 6to4 2002::/16 and Teredo 2001:0000::/32
                || s[0] == 0x2002
                || (s[0] == 0x2001 && s[1] == 0x0000)
        }
    }
}

/// Validate URL scheme, host, and resolved IPs. Returns the parsed URL plus the
/// pinned resolved socket addresses so the HTTP client connects ONLY to those
/// validated IPs (prevents DNS-rebinding TOCTOU).
async fn validate_url(raw: &str, allow_private: bool) -> Result<(reqwest::Url, Vec<SocketAddr>), String> {
    let parsed = reqwest::Url::parse(raw).map_err(|error| format!("invalid url {raw}: {error}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => return Err(format!("disallowed URL scheme: {other} (only http/https allowed)")),
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("URL has no host: {raw}"))?;
    if allow_private {
        return Ok((parsed, Vec::new()));
    }
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
        return Err(format!("blocked private/local host: {host}"));
    }
    let clean_host = host.trim_start_matches('[').trim_end_matches(']');
    let port = parsed.port_or_known_default().unwrap_or(80);
    if let Ok(ip) = clean_host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err(format!("blocked private/local IP address: {ip}"));
        }
        return Ok((parsed, vec![SocketAddr::new(ip, port)]));
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((clean_host, port))
        .await
        .map_err(|error| format!("could not resolve {host}: {error}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("could not resolve {host}"));
    }
    for addr in &addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(format!(
                "blocked host {host}: resolves to private/local IP {}",
                addr.ip()
            ));
        }
    }
    Ok((parsed, addrs))
}

fn build_pinned_client(url: &reqwest::Url, addrs: &[SocketAddr]) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder().redirect(Policy::none());
    if !addrs.is_empty() {
        if let Some(host) = url.host_str() {
            let clean = host.trim_start_matches('[').trim_end_matches(']');
            if clean.parse::<IpAddr>().is_err() {
                builder = builder.resolve_to_addrs(host, addrs);
            }
        }
    }
    builder
        .build()
        .map_err(|error| format!("could not build http client: {error}"))
}

pub struct WebFetch {
    pub allow_private: bool,
}

#[async_trait]
impl Tool for WebFetch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_fetch".into(),
            description: "Fetch a public http(s) URL and return its readable text content.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "http(s) URL to fetch." }
                },
                "required": ["url"]
            }),
        }
    }

    async fn call(&self, arguments: Value) -> Result<String, String> {
        let raw_url = arguments
            .get("url")
            .and_then(Value::as_str)
            .ok_or("missing url")?;

        let (mut current, mut addrs) = validate_url(raw_url, self.allow_private).await?;
        let mut response = None;
        for _ in 0..=MAX_REDIRECTS {
            let client = build_pinned_client(&current, &addrs)?;
            let res = client
                .get(current.clone())
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|error| format!("{current}: {error}"))?;
            if res.status().is_redirection() {
                if let Some(location) = res
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                {
                    let next = current
                        .join(location)
                        .map_err(|error| format!("bad redirect {location}: {error}"))?;
                    let validated = validate_url(next.as_str(), self.allow_private).await?;
                    current = validated.0;
                    addrs = validated.1;
                    continue;
                }
            }
            response = Some(res);
            break;
        }
        let mut response = response.ok_or_else(|| format!("too many redirects for {raw_url}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {} from {current}", status.as_u16()));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();

        let mut bytes = Vec::new();
        let mut cut = false;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("{current}: {error}"))?
        {
            if bytes.len() + chunk.len() > MAX_DOWNLOAD_BYTES {
                let take = MAX_DOWNLOAD_BYTES.saturating_sub(bytes.len());
                bytes.extend_from_slice(&chunk[..take]);
                cut = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }

        let text = String::from_utf8_lossy(&bytes).into_owned();
        let text = if content_type.contains("html") {
            strip_html(&text)
        } else {
            text
        };
        if text.chars().count() > MAX_OUTPUT {
            Ok(text.chars().take(MAX_OUTPUT).collect::<String>() + "\n...[truncated]")
        } else if cut {
            Ok(format!("{text}\n...[truncated]"))
        } else {
            Ok(text)
        }
    }
}
