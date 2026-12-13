use std::io::{BufRead, Write};

use serde_json::Value;

use crate::text::truncate;

pub async fn run(upstream: &str) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|err| err.to_string())?;
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut session_id: Option<String> = None;
    let mut protocol_version: Option<String> = None;
    for line in stdin.lock().lines() {
        let line = line.map_err(|err| err.to_string())?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(err) => {
                tracing::error!(error = %err, "ignoring non-JSON stdin line");
                continue;
            }
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        tracing::debug!(method, "proxying MCP message");
        let response = forward(
            &client,
            upstream,
            &message,
            session_id.as_deref(),
            protocol_version.as_deref(),
        )
        .await?;
        if let Some(id) = response.session_id {
            session_id = Some(id);
        }
        if let Some(version) = response.protocol_version {
            protocol_version = Some(version);
        }
        for body in response.messages {
            writeln!(stdout, "{body}").map_err(|err| err.to_string())?;
        }
        stdout.flush().map_err(|err| err.to_string())?;
    }
    Ok(())
}

struct Forwarded {
    messages: Vec<String>,
    session_id: Option<String>,
    protocol_version: Option<String>,
}

async fn forward(
    client: &reqwest::Client,
    upstream: &str,
    message: &Value,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
) -> Result<Forwarded, String> {
    let mut request = client
        .post(upstream)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .json(message);
    if let Some(session_id) = session_id {
        request = request.header("mcp-session-id", session_id);
    }
    if let Some(protocol_version) = protocol_version {
        request = request.header("mcp-protocol-version", protocol_version);
    }
    let response = request.send().await.map_err(|err| err.to_string())?;
    let status = response.status();
    let session_id = response
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body = response.text().await.map_err(|err| err.to_string())?;
    if !status.is_success() && status.as_u16() != 202 {
        return Err(format!("upstream HTTP {status}: {}", truncate(&body, 180)));
    }
    let messages = json_messages(&content_type, &body);
    let protocol_version = messages.iter().find_map(|message| {
        serde_json::from_str::<Value>(message)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/result/protocolVersion")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
    });
    Ok(Forwarded {
        messages,
        session_id,
        protocol_version,
    })
}

pub fn json_messages(content_type: &str, body: &str) -> Vec<String> {
    if content_type.contains("text/event-stream") {
        return body
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("data:")?;
                let rest = rest.trim();
                if rest.is_empty() || rest == "[DONE]" {
                    None
                } else {
                    Some(rest.to_string())
                }
            })
            .collect();
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        Vec::new()
    } else {
        vec![trimmed.to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_sse_data_lines() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1}\n\ndata: [DONE]\n";
        let messages = json_messages("text/event-stream", body);
        assert_eq!(messages, vec!["{\"jsonrpc\":\"2.0\",\"id\":1}".to_string()]);
    }

    #[test]
    fn empty_accepted_body_writes_nothing() {
        assert!(json_messages("application/json", "  ").is_empty());
    }
}
