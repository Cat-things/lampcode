//! Cohere v2 chat (`POST /chat`) with server-sent events.

use super::{Endpoint, StreamState, drive, send};
use crate::providers::sse::{SseEvent, sse_events};
use crate::providers::{ChatEvent, ChatRequest, EventStream, ModelInfo, Provider, ProviderError, Role, Usage};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub struct Cohere(pub Endpoint);

pub fn build_body(req: &ChatRequest) -> Value {
    let mut messages = Vec::new();
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        messages.push(json!({ "role": "system", "content": s }));
    }
    for m in &req.messages {
        match m.role {
            Role::User => messages.push(json!({ "role": "user", "content": m.content })),
            Role::Assistant => {
                let mut msg = json!({ "role": "assistant" });
                if !m.content.is_empty() {
                    msg["content"] = json!(m.content);
                }
                if !m.tool_calls.is_empty() {
                    msg["tool_calls"] = m
                        .tool_calls
                        .iter()
                        .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments } }))
                        .collect();
                }
                messages.push(msg);
            }
            Role::Tool => {
                messages.push(json!({ "role": "tool", "tool_call_id": m.tool_call_id, "content": m.content }));
            }
        }
    }
    let mut body = json!({ "model": req.model, "messages": messages, "stream": true });
    if let Some(n) = req.max_tokens {
        body["max_tokens"] = json!(n);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.parameters } }))
            .collect();
    }
    body
}

#[derive(Default)]
pub struct CohereStream;

impl StreamState for CohereStream {
    type Item = SseEvent;

    fn on_item(&mut self, ev: SseEvent) -> Result<(Vec<ChatEvent>, bool), ProviderError> {
        if ev.data.trim().is_empty() {
            return Ok((vec![], false));
        }
        let v: Value =
            serde_json::from_str(&ev.data).map_err(|e| ProviderError::Other(format!("bad stream chunk: {e}")))?;
        let kind = v
            .get("type")
            .and_then(Value::as_str)
            .or(ev.event.as_deref())
            .unwrap_or("");
        let str_at = |p: &str| v.pointer(p).and_then(Value::as_str);
        let index = v.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let mut out = Vec::new();
        match kind {
            "content-delta" => {
                if let Some(t) = str_at("/delta/message/content/text").filter(|t| !t.is_empty()) {
                    out.push(ChatEvent::TextDelta(t.into()));
                }
            }
            // The model's short plan before it calls tools: shown as reasoning.
            "tool-plan-delta" => {
                if let Some(t) = str_at("/delta/message/tool_plan").filter(|t| !t.is_empty()) {
                    out.push(ChatEvent::ReasoningDelta(t.into()));
                }
            }
            "tool-call-start" => out.push(ChatEvent::ToolCallDelta {
                index,
                id: str_at("/delta/message/tool_calls/id").map(String::from),
                name: str_at("/delta/message/tool_calls/function/name").map(String::from),
                args_delta: str_at("/delta/message/tool_calls/function/arguments")
                    .unwrap_or("")
                    .to_string(),
            }),
            "tool-call-delta" => {
                if let Some(d) = str_at("/delta/message/tool_calls/function/arguments") {
                    out.push(ChatEvent::ToolCallDelta {
                        index,
                        id: None,
                        name: None,
                        args_delta: d.to_string(),
                    });
                }
            }
            "message-end" => {
                // `tokens` is what the model processed; `billed_units` is what
                // is charged. Context accounting wants the former.
                let u = v
                    .pointer("/delta/usage/tokens")
                    .or_else(|| v.pointer("/delta/usage/billed_units"));
                if let Some(u) = u {
                    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
                    out.push(ChatEvent::Usage(Usage {
                        input: n("input_tokens"),
                        output: n("output_tokens"),
                        cached: 0,
                        cost: None,
                    }));
                }
                let stop = match str_at("/delta/finish_reason") {
                    Some("TOOL_CALL") => "tool_calls",
                    Some("MAX_TOKENS") => "length",
                    Some(r @ ("ERROR" | "TIMEOUT")) => {
                        return Err(ProviderError::Other(format!("Cohere ended the response: {r}")));
                    }
                    _ => "stop",
                };
                out.push(ChatEvent::Done {
                    stop_reason: stop.into(),
                });
                return Ok((out, true));
            }
            _ => {}
        }
        Ok((out, false))
    }

    fn on_eof(&mut self) -> Vec<ChatEvent> {
        vec![ChatEvent::Done {
            stop_reason: "eof".into(),
        }]
    }
}

#[async_trait]
impl Provider for Cohere {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        let e = &self.0;
        e.require_key()?;
        let mut headers = e.base_headers();
        e.bearer(&mut headers);
        let rb = e
            .client
            .request(reqwest::Method::POST, &e.url("chat"))
            .map(|r| r.headers(headers).json(&build_body(&req)));
        let (resp, info) = send(e, rb, &cancel).await?;
        let first = if info.is_empty() {
            vec![]
        } else {
            vec![ChatEvent::RateLimit(info)]
        };
        Ok(drive(sse_events(resp.bytes_stream()), CohereStream, first, cancel))
    }

    /// Cohere lists models only on its v1 path, outside this adapter's v2 base
    /// URL, so the app uses its bundled model catalog for Cohere.
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Err(ProviderError::Other(
            "Cohere's live model list is not used; the bundled catalog lists its models".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ChatMessage, ToolCall};

    #[test]
    fn tool_round_trip_body() {
        let mut assistant = ChatMessage::assistant("");
        assistant.tool_calls = vec![ToolCall {
            id: "c1".into(),
            name: "ls".into(),
            arguments: "{}".into(),
        }];
        let req = ChatRequest {
            model: "m".into(),
            system: Some("sys".into()),
            messages: vec![
                ChatMessage::user("go"),
                assistant,
                ChatMessage::tool_result("c1", "a.txt"),
            ],
            ..Default::default()
        };
        let body = build_body(&req);
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m[0], json!({"role":"system","content":"sys"}));
        assert!(m[2].get("content").is_none(), "no empty content next to tool calls");
        assert_eq!(m[2]["tool_calls"][0]["function"]["name"], "ls");
        assert_eq!(m[3], json!({"role":"tool","tool_call_id":"c1","content":"a.txt"}));
    }

    #[test]
    fn error_finish_reason_fails_and_eof_finishes() {
        let err = CohereStream
            .on_item(SseEvent {
                id: None,
                event: None,
                data: r#"{"type":"message-end","delta":{"finish_reason":"ERROR"}}"#.into(),
            })
            .unwrap_err();
        assert!(err.to_string().contains("ERROR"));
        assert_eq!(
            CohereStream.on_eof(),
            vec![ChatEvent::Done {
                stop_reason: "eof".into()
            }]
        );
    }
}
