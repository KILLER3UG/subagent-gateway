//! Web tools: fetch a URL and return readable text.
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};

use crate::agent::tools::{Tool, ToolSpec};

const MAX_OUTPUT: usize = 20_000;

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

pub struct WebFetch;

#[async_trait]
impl Tool for WebFetch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_fetch".into(),
            description: "Fetch a URL and return its readable text content.".into(),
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
        let url = arguments
            .get("url")
            .and_then(Value::as_str)
            .ok_or("missing url")?;
        let response = crate::providers::adapters::client()
            .get(url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|error| format!("{url}: {error}"))?;
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        let text = response
            .text()
            .await
            .map_err(|error| format!("{url}: {error}"))?;
        if !status.is_success() {
            return Err(format!("HTTP {} from {url}", status.as_u16()));
        }
        let text = if content_type.contains("html") {
            strip_html(&text)
        } else {
            text
        };
        Ok(if text.chars().count() > MAX_OUTPUT {
            text.chars().take(MAX_OUTPUT).collect::<String>() + "\n...[truncated]"
        } else {
            text
        })
    }
}
