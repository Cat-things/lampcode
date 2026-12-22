//! OpenAI Responses API (`POST /responses`) with server-sent events.

use super::{Endpoint, StreamState, drive, send};
use crate::providers::sse::{SseEvent, sse_events};
use crate::providers::{ChatEvent, ChatRequest, EventStream, ModelInfo, Provider, ProviderError, Role, Usage};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;

pub struct OpenAiResponses(pub Endpoint);

pub fn build_body(req: &ChatRequest) -> Value {
    let mut input = Vec::new();
    for m in &req.messages {
        match m.role {
            Role::User if !m.images.is_empty() => {
                let mut parts = vec![json!({ "type": "input_text", "text": m.content })];
                parts.extend(
                    m.images
                        .iter()
                        .map(|i| json!({ "type": "input_image", "image_url": i.data_url() })),
                );
                input.push(json!({ "role": "user", "content": parts }));
            }
            Role::User => input.push(json!({ "role": "user", "content": m.content })),
            Role::Assistant => {
                if !m.content.is_empty() {
                    input.push(json!({ "role": "assistant", "content": m.content }));
                }
                for c in &m.tool_calls {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": c.id,
                        "name": c.name,
                        "arguments": c.arguments,
                    }));
                }
            }
            Role::Tool => input.push(json!({
                "type": "function_call_output",
                "call_id": m.tool_call_id,
                "output": m.content,
            })),
        }
    }
    let mut body = json!({ "model": req.model, "input": input, "stream": true });
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        body["instructions"] = json!(s);
    }
    if let Some(n) = req.max_tokens {
        body["max_output_tokens"] = json!(n);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| json!({ "type": "function", "name": t.name, "description": t.description, "parameters": t.parameters }))
            .collect();
    }
    body
}

#[derive(Default)]
pub struct ResponsesStream {
    /// Output item position in the response -> tool call index for the agent.
    calls: HashMap<u64, u32>,
}

fn usage(u: &Value) -> Usage {
    let n = |p: &str| u.pointer(p).and_then(Value::as_u64).unwrap_or(0) as u32;
    Usage {
        input: n("/input_tokens"),
        output: n("/output_tokens"),
        cached: n("/input_tokens_details/cached_tokens"),
        cost: None,
    }
}

impl StreamState for ResponsesStream {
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
        let mut out = Vec::new();
        match kind {
            "response.output_text.delta" => {
                if let Some(t) = str_at("/delta").filter(|t| !t.is_empty()) {
                    out.push(ChatEvent::TextDelta(t.into()));
                }
            }
            "response.reasoning_summary_text.delta" => {
                if let Some(t) = str_at("/delta").filter(|t| !t.is_empty()) {
                    out.push(ChatEvent::ReasoningDelta(t.into()));
                }
            }
            "response.output_item.added" if str_at("/item/type") == Some("function_call") => {
                let pos = v.get("output_index").and_then(Value::as_u64).unwrap_or(0);
                let index = self.calls.len() as u32;
                self.calls.insert(pos, index);
                out.push(ChatEvent::ToolCallDelta {
                    index,
                    id: str_at("/item/call_id").map(String::from),
                    name: str_at("/item/name").map(String::from),
                    args_delta: str_at("/item/arguments").unwrap_or("").to_string(),
                });
            }
            "response.function_call_arguments.delta" => {
                let pos = v.get("output_index").and_then(Value::as_u64).unwrap_or(0);
                if let (Some(&index), Some(d)) = (self.calls.get(&pos), str_at("/delta")) {
                    out.push(ChatEvent::ToolCallDelta {
                        index,
                        id: None,
                        name: None,
                        args_delta: d.to_string(),
                    });
                }
            }
            "response.completed" | "response.incomplete" => {
                if let Some(u) = v.pointer("/response/usage").filter(|u| u.is_object()) {
                    out.push(ChatEvent::Usage(usage(u)));
                }
                let stop = if !self.calls.is_empty() {
                    "tool_calls"
                } else if str_at("/response/incomplete_details/reason") == Some("max_output_tokens") {
                    "length"
                } else {
                    "stop"
                };
                out.push(ChatEvent::Done {
                    stop_reason: stop.into(),
                });
                return Ok((out, true));
            }
            "response.failed" => {
                let msg = str_at("/response/error/message").unwrap_or("the response failed");
                return Err(ProviderError::from_status(500, msg, None));
            }
            "error" => {
                let msg = str_at("/message")
                    .or_else(|| str_at("/error/message"))
                    .unwrap_or("stream error");
                return Err(ProviderError::from_status(500, msg, None));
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
impl Provider for OpenAiResponses {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        let e = &self.0;
        e.require_key()?;
        let mut headers = e.base_headers();
        e.bearer(&mut headers);
        let rb = e
            .client
            .request(reqwest::Method::POST, &e.url("responses"))
            .map(|r| r.headers(headers).json(&build_body(&req)));
        let (resp, info) = send(e, rb, &cancel).await?;
        let first = if info.is_empty() {
            vec![]
        } else {
            vec![ChatEvent::RateLimit(info)]
        };
        Ok(drive(
            sse_events(resp.bytes_stream()),
            ResponsesStream::default(),
            first,
            cancel,
        ))
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let e = &self.0;
        e.require_key()?;
        let mut headers = e.base_headers();
        e.bearer(&mut headers);
        let rb = e
            .client
            .request(reqwest::Method::GET, &e.url("models"))
            .map(|r| r.headers(headers));
        let (resp, _) = send(e, rb, &CancellationToken::new()).await?;
        let v: Value = resp.json().await.map_err(ProviderError::from_reqwest)?;
        Ok(super::openai_chat::parse_models(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ChatMessage, ToolCall};

    fn feed(state: &mut ResponsesStream, data: &str) -> Result<(Vec<ChatEvent>, bool), ProviderError> {
        state.on_item(SseEvent {
            id: None,
            event: None,
            data: data.into(),
        })
    }

    #[test]
    fn tool_round_trip_uses_function_call_items() {
        let mut assistant = ChatMessage::assistant("");
        assistant.tool_calls = vec![ToolCall {
            id: "call_1".into(),
            name: "ls".into(),
            arguments: r#"{"p":1}"#.into(),
        }];
        let req = ChatRequest {
            model: "m".into(),
            messages: vec![
                ChatMessage::user("go"),
                assistant,
                ChatMessage::tool_result("call_1", "a.txt"),
            ],
            ..Default::default()
        };
        let body = build_body(&req);
        assert_eq!(
            body["input"][1],
            json!({"type":"function_call","call_id":"call_1","name":"ls","arguments":"{\"p\":1}"})
        );
        assert_eq!(
            body["input"][2],
            json!({"type":"function_call_output","call_id":"call_1","output":"a.txt"})
        );
        assert_eq!(
            body["input"].as_array().unwrap().len(),
            3,
            "empty assistant text is skipped"
        );
        assert!(body.get("instructions").is_none() && body.get("tools").is_none());
    }

    #[test]
    fn two_calls_get_separate_indexes() {
        let mut s = ResponsesStream::default();
        let add = |pos: u32, id: &str| {
            format!(
                r#"{{"type":"response.output_item.added","output_index":{pos},"item":{{"type":"function_call","call_id":"{id}","name":"ls","arguments":""}}}}"#
            )
        };
        let (a, _) = feed(&mut s, &add(1, "c1")).unwrap();
        let (b, _) = feed(&mut s, &add(2, "c2")).unwrap();
        let idx = |e: &ChatEvent| match e {
            ChatEvent::ToolCallDelta { index, .. } => *index,
            _ => 99,
        };
        assert_eq!((idx(&a[0]), idx(&b[0])), (0, 1));
        let (d, _) = feed(
            &mut s,
            r#"{"type":"response.function_call_arguments.delta","output_index":2,"delta":"{}"}"#,
        )
        .unwrap();
        assert_eq!(idx(&d[0]), 1);
    }

    #[test]
    fn incomplete_for_max_tokens_is_length_and_error_event_fails() {
        let mut s = ResponsesStream::default();
        let (evs, end) = feed(
            &mut s,
            r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#,
        )
        .unwrap();
        assert!(end);
        assert_eq!(
            evs.last(),
            Some(&ChatEvent::Done {
                stop_reason: "length".into()
            })
        );
        let err = feed(&mut ResponsesStream::default(), r#"{"type":"error","message":"bad"}"#).unwrap_err();
        assert!(err.to_string().contains("bad"));
    }

    #[test]
    fn eof_without_completion_still_finishes() {
        assert_eq!(
            ResponsesStream::default().on_eof(),
            vec![ChatEvent::Done {
                stop_reason: "eof".into()
            }]
        );
    }
}
