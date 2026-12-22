//! Google Gemini API, native protocol.
//!
//! Targets the Interactions API (`POST /v1beta/interactions`), which Google's
//! docs now recommend for all workflows; `generateContent` is documented as a
//! legacy API. Conversations are sent statelessly (`store: false`): the full
//! history goes with every request and nothing is kept on Google's side.
//!
//! Docs: https://aistudio.google.com/docs/interactions-overview and
//! https://aistudio.google.com/docs/streaming (checked 2026-11-20).

use super::google::{args_value, error_status, pack_call_id, tool_name_for, unpack_call_id};
use super::{Endpoint, StreamState, drive, send};
use crate::providers::quirks::Quirks;
use crate::providers::sse::{SseEvent, sse_events};
use crate::providers::{ChatEvent, ChatRequest, EventStream, ModelInfo, Provider, ProviderError, Role, Usage};
use age::secrecy::ExposeSecret;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;

pub struct Gemini(pub Endpoint);

/// Pins the `steps` schema of the Interactions API (the documented revision
/// that became the default after May 2026).
pub const API_REVISION: &str = "2026-05-20";

pub fn build_body(req: &ChatRequest, q: &Quirks) -> Value {
    let mut input: Vec<Value> = Vec::new();
    for (at, m) in req.messages.iter().enumerate() {
        match m.role {
            Role::User => {
                let mut content = vec![json!({ "type": "text", "text": m.content })];
                content.extend(
                    m.images
                        .iter()
                        .map(|i| json!({ "type": "image", "mime_type": i.mime, "data": i.data })),
                );
                input.push(json!({ "type": "user_input", "content": content }));
            }
            Role::Assistant => {
                // Thought signatures were packed into the first call's id.
                let sigs = m
                    .tool_calls
                    .first()
                    .map(|c| unpack_call_id(&c.id).1)
                    .unwrap_or_default();
                for s in sigs {
                    input.push(json!({ "type": "thought", "signature": s }));
                }
                if !m.content.is_empty() {
                    input.push(json!({
                        "type": "model_output",
                        "content": [{ "type": "text", "text": m.content }],
                    }));
                }
                for c in &m.tool_calls {
                    input.push(json!({
                        "type": "function_call",
                        "id": unpack_call_id(&c.id).0,
                        "name": c.name,
                        "arguments": args_value(&c.arguments),
                    }));
                }
            }
            Role::Tool => {
                let packed = m.tool_call_id.as_deref().unwrap_or("");
                let mut step = json!({
                    "type": "function_result",
                    "call_id": unpack_call_id(packed).0,
                    "result": m.content,
                });
                if let Some(name) = tool_name_for(&req.messages, at, packed) {
                    step["name"] = json!(name);
                }
                input.push(step);
            }
        }
    }
    let mut config = json!({ "thinking_summaries": "auto" });
    if let Some(n) = req.max_tokens {
        config["max_output_tokens"] = json!(n);
    }
    if let Some(t) = q.temperature.apply(req.temperature) {
        config["temperature"] = json!(t);
    }
    let mut body = json!({
        "model": req.model,
        "input": input,
        "stream": true,
        "store": false,
        "generation_config": config,
    });
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        body["system_instruction"] = json!(s);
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
pub struct GeminiStream {
    /// Tool call ordinal per function_call step index.
    tool_index: HashMap<u32, u32>,
    /// Signatures of thought steps seen so far.
    signatures: Vec<String>,
    signatures_sent: bool,
    status: Option<String>,
}

impl GeminiStream {
    fn done(&self) -> ChatEvent {
        let r = match self.status.as_deref() {
            Some("requires_action") => "tool_calls",
            Some("completed") => "stop",
            Some(other) => other,
            None => "eof",
        };
        ChatEvent::Done { stop_reason: r.into() }
    }
}

fn usage_from(v: &Value) -> Usage {
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
    Usage {
        input: n("total_input_tokens"),
        // Thought tokens are billed as output.
        output: n("total_output_tokens") + n("total_thought_tokens"),
        cached: n("total_cached_tokens"),
        cost: None,
    }
}

impl StreamState for GeminiStream {
    type Item = SseEvent;

    fn on_item(&mut self, ev: SseEvent) -> Result<(Vec<ChatEvent>, bool), ProviderError> {
        let data = ev.data.trim();
        if data.is_empty() {
            return Ok((vec![], false));
        }
        if data == "[DONE]" {
            return Ok((vec![self.done()], true));
        }
        let v: Value =
            serde_json::from_str(data).map_err(|e| ProviderError::Other(format!("bad stream chunk: {e}")))?;
        let kind = v
            .get("event_type")
            .and_then(Value::as_str)
            .or(ev.event.as_deref())
            .unwrap_or("");
        let index = v.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let mut out = Vec::new();
        match kind {
            "step.start" => {
                let step = &v["step"];
                if step["type"].as_str() == Some("function_call") {
                    let ordinal = self.tool_index.len() as u32;
                    self.tool_index.insert(index, ordinal);
                    // Signatures ride on the first call of the turn only.
                    let sigs = if self.signatures_sent {
                        Vec::new()
                    } else {
                        self.signatures_sent = true;
                        self.signatures.clone()
                    };
                    let id = step["id"].as_str().unwrap_or("call");
                    let initial = step
                        .get("arguments")
                        .filter(|a| a.as_object().is_some_and(|o| !o.is_empty()))
                        .map(Value::to_string)
                        .unwrap_or_default();
                    out.push(ChatEvent::ToolCallDelta {
                        index: ordinal,
                        id: Some(pack_call_id(id, &sigs)),
                        name: step["name"].as_str().map(String::from),
                        args_delta: initial,
                    });
                }
            }
            "step.delta" => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = d["text"].as_str().filter(|t| !t.is_empty()) {
                            out.push(ChatEvent::TextDelta(t.into()));
                        }
                    }
                    Some("thought_summary") => {
                        if let Some(t) = d.pointer("/content/text").and_then(Value::as_str) {
                            out.push(ChatEvent::ReasoningDelta(t.into()));
                        }
                    }
                    Some("thought_signature") => {
                        if let Some(s) = d["signature"].as_str().filter(|s| !s.is_empty()) {
                            self.signatures.push(s.into());
                        }
                    }
                    Some("arguments_delta") => {
                        if let Some(&ordinal) = self.tool_index.get(&index) {
                            out.push(ChatEvent::ToolCallDelta {
                                index: ordinal,
                                id: None,
                                name: None,
                                args_delta: d["arguments"].as_str().unwrap_or("").into(),
                            });
                        }
                    }
                    _ => {} // images, audio, server-side tool deltas: not used by the agent
                }
            }
            "interaction.completed" => {
                let i = &v["interaction"];
                self.status = i["status"].as_str().map(String::from);
                if let Some(u) = i.get("usage") {
                    out.push(ChatEvent::Usage(usage_from(u)));
                }
                out.push(self.done());
                return Ok((out, true));
            }
            "error" => {
                let e = &v["error"];
                let msg = e["message"].as_str().unwrap_or("stream error");
                let status = error_status(e.get("code"), e["status"].as_str());
                return Err(ProviderError::from_status(status, msg, None));
            }
            _ => {} // interaction.created, status updates, step.stop, unknown events
        }
        Ok((out, false))
    }

    fn on_eof(&mut self) -> Vec<ChatEvent> {
        vec![self.done()]
    }
}

impl Gemini {
    fn headers(&self) -> reqwest::header::HeaderMap {
        let e = &self.0;
        let mut h = e.base_headers();
        if let Some(k) = &e.key
            && let Some(v) = Endpoint::secret_header(k.expose_secret())
        {
            h.insert("x-goog-api-key", v);
        }
        h.insert("api-revision", reqwest::header::HeaderValue::from_static(API_REVISION));
        h
    }
}

#[async_trait]
impl Provider for Gemini {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        let e = &self.0;
        e.require_key()?;
        let body = build_body(&req, &e.preset.quirks);
        let rb = e
            .client
            .request(reqwest::Method::POST, &e.url("interactions?alt=sse"))
            .map(|r| r.headers(self.headers()).json(&body));
        let (resp, info) = send(e, rb, &cancel).await?;
        let first = if info.is_empty() {
            vec![]
        } else {
            vec![ChatEvent::RateLimit(info)]
        };
        Ok(drive(
            sse_events(resp.bytes_stream()),
            GeminiStream::default(),
            first,
            cancel,
        ))
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let e = &self.0;
        e.require_key()?;
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        // The list is small; the bound only guards against a looping token.
        for _ in 0..10 {
            let mut path = String::from("models?pageSize=1000");
            if let Some(t) = &page {
                path.push_str("&pageToken=");
                path.extend(url::form_urlencoded::byte_serialize(t.as_bytes()));
            }
            let rb = e
                .client
                .request(reqwest::Method::GET, &e.url(&path))
                .map(|r| r.headers(self.headers()));
            let (resp, _) = send(e, rb, &CancellationToken::new()).await?;
            let v: Value = resp.json().await.map_err(ProviderError::from_reqwest)?;
            for m in v["models"].as_array().into_iter().flatten() {
                let can_chat = m["supportedGenerationMethods"]
                    .as_array()
                    .is_none_or(|a| a.iter().any(|x| x == "generateContent"));
                let Some(name) = m["name"].as_str().filter(|_| can_chat) else {
                    continue;
                };
                out.push(ModelInfo {
                    id: name.strip_prefix("models/").unwrap_or(name).into(),
                    name: m["displayName"].as_str().map(String::from),
                    context: m["inputTokenLimit"].as_u64().map(|n| n as u32),
                    ..Default::default()
                });
            }
            page = v["nextPageToken"].as_str().filter(|t| !t.is_empty()).map(String::from);
            if page.is_none() {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ChatMessage, ToolCall};

    fn ev(data: Value) -> SseEvent {
        SseEvent {
            id: None,
            event: None,
            data: data.to_string(),
        }
    }

    #[test]
    fn history_maps_to_steps_with_signatures_and_results() {
        let packed = pack_call_id("c1", &["sig1".into()]);
        let req = ChatRequest {
            model: "m".into(),
            messages: vec![
                ChatMessage::user("go"),
                ChatMessage {
                    tool_calls: vec![ToolCall {
                        id: packed.clone(),
                        name: "ls".into(),
                        arguments: r#"{"p":1}"#.into(),
                    }],
                    ..ChatMessage::assistant("ok")
                },
                ChatMessage::tool_result(&packed, "out"),
            ],
            ..Default::default()
        };
        let b = build_body(&req, &Quirks::default());
        let steps: Vec<&str> = b["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            steps,
            [
                "user_input",
                "thought",
                "model_output",
                "function_call",
                "function_result"
            ]
        );
        assert_eq!(b["input"][1]["signature"], "sig1");
        assert_eq!(b["input"][3]["id"], "c1");
        assert_eq!(b["input"][3]["arguments"]["p"], 1);
        assert_eq!(b["input"][4]["call_id"], "c1");
        assert_eq!(b["input"][4]["name"], "ls");
        assert_eq!(b["input"][4]["result"], "out");
        assert!(b.get("tools").is_none());
    }

    #[test]
    fn signatures_ride_on_the_first_call_only() {
        let mut s = GeminiStream::default();
        let mut run = |v: Value| s.on_item(ev(v)).unwrap().0;
        run(json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":"sg"}}));
        let first =
            run(json!({"event_type":"step.start","index":1,"step":{"type":"function_call","id":"a","name":"x"}}));
        let second =
            run(json!({"event_type":"step.start","index":2,"step":{"type":"function_call","id":"b","name":"x"}}));
        assert!(matches!(&first[0], ChatEvent::ToolCallDelta { id: Some(id), .. } if id == "a|sg"));
        assert!(matches!(&second[0], ChatEvent::ToolCallDelta { index: 1, id: Some(id), .. } if id == "b"));
    }

    #[test]
    fn eof_without_completion_still_finishes_once() {
        let mut s = GeminiStream::default();
        assert_eq!(
            s.on_eof(),
            vec![ChatEvent::Done {
                stop_reason: "eof".into()
            }]
        );
    }

    #[test]
    fn stream_errors_map_to_provider_errors() {
        let mut s = GeminiStream::default();
        let err = s
            .on_item(ev(
                json!({"event_type":"error","error":{"code":"resource_exhausted","message":"slow"}}),
            ))
            .unwrap_err();
        assert!(matches!(err, ProviderError::RateLimited { .. }), "{err:?}");
    }

    #[test]
    fn unknown_events_are_skipped() {
        let mut s = GeminiStream::default();
        let (out, done) = s.on_item(ev(json!({"event_type":"brand.new.event"}))).unwrap();
        assert!(out.is_empty() && !done);
    }
}
