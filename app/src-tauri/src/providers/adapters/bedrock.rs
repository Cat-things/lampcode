//! Amazon Bedrock through the Converse streaming API.
//!
//! Requests are signed with SigV4 (see `sigv4.rs`); the response is the AWS
//! event stream binary framing (see `eventstream.rs`), not SSE. Credentials
//! arrive as the endpoint's key: a JSON document, resolved by the hub from the
//! environment, the saved key or the shared credentials file
//! (see `providers::aws_creds`). The region is read from the base URL host
//! (`bedrock-runtime.{region}.amazonaws.com`), which the preset builds from
//! its `region` param.
//!
//! Docs, checked 2026-11-20:
//! - https://docs.aws.amazon.com/bedrock/latest/APIReference/API_runtime_ConverseStream.html
//! - https://docs.aws.amazon.com/bedrock/latest/APIReference/API_ListFoundationModels.html
//! - https://smithy.io/2.0/aws/amazon-eventstream.html

use super::eventstream::{self, Message};
use super::sigv4::{SignRequest, sign};
use super::{Endpoint, StreamState, drive, send};
use crate::providers::creds::AwsCreds;
use crate::providers::quirks::Quirks;
use crate::providers::{ChatEvent, ChatRequest, EventStream, ModelInfo, Provider, ProviderError, Role, Usage};
use age::secrecy::ExposeSecret;
use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Text sent for a tool that returned nothing: Converse rejects empty text.
const EMPTY_RESULT: &str = "(no output)";

pub struct Bedrock {
    ep: Endpoint,
    creds: AwsCreds,
    region: String,
    /// Base URL of the control plane (`bedrock.{region}...`), used to list models.
    control_base: String,
}

/// `bedrock-runtime.us-east-1.amazonaws.com` (also `-fips` and China hosts).
fn region_from_host(host: &str) -> Option<String> {
    let labels: Vec<&str> = host.split('.').collect();
    let aws = host.ends_with(".amazonaws.com") || host.ends_with(".amazonaws.com.cn");
    (aws && labels.len() >= 4 && labels[0].starts_with("bedrock") && !labels[1].is_empty())
        .then(|| labels[1].to_string())
}

fn control_base(base_url: &str) -> String {
    match url::Url::parse(base_url) {
        Ok(u) if u.host_str().is_some_and(|h| h.starts_with("bedrock-runtime")) => {
            let host = u
                .host_str()
                .unwrap_or_default()
                .replacen("bedrock-runtime", "bedrock", 1);
            format!("{}://{host}", u.scheme())
        }
        // Custom endpoint (proxy, test server): assume it serves both planes.
        _ => base_url.trim_end_matches('/').to_string(),
    }
}

/// Percent-encode a model id or ARN into one path segment.
fn encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

impl Bedrock {
    pub fn new(ep: Endpoint) -> Result<Self, ProviderError> {
        let region = url::Url::parse(&ep.base_url)
            .ok()
            .and_then(|u| u.host_str().and_then(region_from_host))
            .ok_or_else(|| {
                ProviderError::Other(
                    "could not determine the AWS region from the Bedrock base URL; set the Region setting".into(),
                )
            })?;
        Self::with_region(ep, &region)
    }

    pub fn with_region(ep: Endpoint, region: &str) -> Result<Self, ProviderError> {
        ep.require_key()?;
        let key = ep
            .key
            .as_ref()
            .ok_or_else(|| ProviderError::NoKey(ep.preset.name.clone()))?;
        let creds = AwsCreds::parse(key.expose_secret())
            .map_err(|e| ProviderError::Other(format!("AWS credentials are not usable: {e}")))?;
        Ok(Self {
            control_base: control_base(&ep.base_url),
            ep,
            creds,
            region: region.to_string(),
        })
    }

    /// A signed request. The body is signed byte for byte as it is sent.
    fn signed(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<Vec<u8>>,
    ) -> Result<reqwest::RequestBuilder, crate::security::net::NetError> {
        let rb = self.ep.client.request(method.clone(), url)?;
        let Ok(parsed) = url::Url::parse(url) else {
            return Err(crate::security::net::NetError::BadUrl);
        };
        let host = match (parsed.host_str(), parsed.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => return Err(crate::security::net::NetError::BadUrl),
        };
        let mut to_sign = vec![("host".to_string(), host)];
        if body.is_some() {
            to_sign.push(("content-type".into(), "application/json".into()));
        }
        let bytes = body.as_deref().unwrap_or_default();
        let signed = sign(&SignRequest {
            creds: &self.creds,
            region: &self.region,
            service: "bedrock",
            method: method.as_str(),
            path: parsed.path(),
            query: parsed.query().unwrap_or(""),
            headers: &to_sign,
            body: bytes,
            time: chrono::Utc::now(),
            content_sha256_header: false,
        });
        let mut headers = self.ep.base_headers();
        let mut put = |name: &'static str, value: &str, secret: bool| {
            let v = if secret {
                Endpoint::secret_header(value)
            } else {
                HeaderValue::from_str(value).ok()
            };
            if let Some(v) = v {
                headers.insert(HeaderName::from_static(name), v);
            }
        };
        put("x-amz-date", &signed.amz_date, false);
        if let Some(t) = &signed.security_token {
            put("x-amz-security-token", t, true);
        }
        put("authorization", &signed.authorization, true);
        let rb = rb.headers(headers);
        Ok(match body {
            Some(b) => rb.header(reqwest::header::CONTENT_TYPE, "application/json").body(b),
            None => rb,
        })
    }
}

/// Remove this account's own credentials from an error before it travels
/// anywhere. The shared redactor knows key shapes, but an AWS secret key has
/// no recognisable prefix, so the exact values are scrubbed here.
fn scrub(creds: &AwsCreds, e: ProviderError) -> ProviderError {
    let mut secrets = vec![creds.secret_access_key(), creds.access_key_id()];
    secrets.extend(creds.session_token());
    let clean = |s: String| secrets.iter().fold(s, |acc, v| acc.replace(v, "[REDACTED]"));
    match e {
        ProviderError::Auth(m) => ProviderError::Auth(clean(m)),
        ProviderError::BadRequest(m) => ProviderError::BadRequest(clean(m)),
        ProviderError::Server { status, body } => ProviderError::Server {
            status,
            body: clean(body),
        },
        ProviderError::Other(m) => ProviderError::Other(clean(m)),
        other => other,
    }
}

fn text_block(text: &str) -> Value {
    json!({ "text": text })
}

fn is_user_blocks(m: &Value) -> bool {
    m["role"] == "user"
}

/// Append to the previous user turn when there is one: Converse requires
/// alternating roles, and all results for one assistant turn go together.
fn push_user(messages: &mut Vec<Value>, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    match messages.last_mut() {
        Some(last) if is_user_blocks(last) => last["content"].as_array_mut().unwrap().extend(blocks),
        _ => messages.push(json!({ "role": "user", "content": blocks })),
    }
}

pub fn build_body(req: &ChatRequest, q: &Quirks) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    for m in &req.messages {
        match m.role {
            Role::User => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(text_block(&m.content));
                }
                blocks.extend(m.images.iter().map(|i| {
                    let format = i.mime.trim_start_matches("image/");
                    json!({ "image": { "format": format, "source": { "bytes": i.data } } })
                }));
                push_user(&mut messages, blocks);
            }
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(text_block(&m.content));
                }
                for c in &m.tool_calls {
                    let input: Value = serde_json::from_str(&c.arguments).unwrap_or_else(|_| json!({}));
                    blocks.push(json!({ "toolUse": { "toolUseId": c.id, "name": c.name, "input": input } }));
                }
                if blocks.is_empty() {
                    continue;
                }
                // Converse requires alternating roles: two assistant turns in a row (a failed
                // turn, then a retry) become one.
                match messages.last_mut() {
                    Some(last) if last["role"] == "assistant" => last["content"].as_array_mut().unwrap().extend(blocks),
                    _ => messages.push(json!({ "role": "assistant", "content": blocks })),
                }
            }
            Role::Tool => {
                let text = if m.content.is_empty() { EMPTY_RESULT } else { &m.content };
                push_user(
                    &mut messages,
                    vec![json!({ "toolResult": {
                        "toolUseId": m.tool_call_id,
                        "content": [text_block(text)],
                    } })],
                );
            }
        }
    }
    let mut body = json!({ "messages": messages });
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        body["system"] = json!([text_block(s)]);
    }
    let mut inference = serde_json::Map::new();
    if let Some(n) = req.max_tokens {
        inference.insert("maxTokens".into(), json!(n));
    }
    if let Some(t) = q.temperature.apply(req.temperature) {
        inference.insert("temperature".into(), json!(t));
    }
    if !inference.is_empty() {
        body["inferenceConfig"] = Value::Object(inference);
    }
    if !req.tools.is_empty() {
        body["toolConfig"] = json!({ "tools": req.tools.iter().map(|t| json!({ "toolSpec": {
            "name": t.name,
            "description": if t.description.is_empty() { &t.name } else { &t.description },
            "inputSchema": { "json": t.parameters },
        } })).collect::<Vec<_>>() });
    }
    body
}

#[derive(Default)]
pub struct BedrockStream {
    stop_reason: Option<String>,
}

impl BedrockStream {
    fn done(&self) -> ChatEvent {
        let r = match self.stop_reason.as_deref() {
            Some("tool_use") => "tool_calls",
            Some("end_turn") | Some("stop_sequence") => "stop",
            Some("max_tokens") => "length",
            Some(other) => other,
            None => "eof",
        };
        ChatEvent::Done { stop_reason: r.into() }
    }
}

fn exception_error(kind: &str, message: &str) -> ProviderError {
    let status = match kind {
        "throttlingException" | "modelNotReadyException" => 429,
        "validationException" => 400,
        "accessDeniedException" => 403,
        "resourceNotFoundException" => 404,
        "modelTimeoutException" => return ProviderError::Timeout,
        "modelStreamErrorException" | "modelErrorException" => 424,
        "serviceUnavailableException" => 503,
        _ => 500,
    };
    let message = if message.is_empty() { kind } else { message };
    ProviderError::from_status(status, message, None)
}

impl StreamState for BedrockStream {
    type Item = Message;

    fn on_item(&mut self, msg: Message) -> Result<(Vec<ChatEvent>, bool), ProviderError> {
        let payload: Value = serde_json::from_slice(&msg.payload).unwrap_or(Value::Null);
        match msg.header_str(":message-type") {
            Some("exception") => {
                let kind = msg.header_str(":exception-type").unwrap_or("exception");
                let text = payload["message"].as_str().unwrap_or("");
                return Err(exception_error(kind, text));
            }
            Some("error") => {
                let code = msg.header_str(":error-code").unwrap_or("error");
                let text = msg.header_str(":error-message").unwrap_or("");
                return Err(ProviderError::from_status(500, &format!("{code}: {text}"), None));
            }
            _ => {}
        }
        let n = |p: &str| payload.pointer(p).and_then(Value::as_u64).map(|x| x as u32);
        let mut out = Vec::new();
        match msg.header_str(":event-type").unwrap_or("") {
            "contentBlockStart" => {
                if let Some(tool) = payload.pointer("/start/toolUse") {
                    out.push(ChatEvent::ToolCallDelta {
                        index: n("/contentBlockIndex").unwrap_or(0),
                        id: tool["toolUseId"].as_str().map(String::from),
                        name: tool["name"].as_str().map(String::from),
                        args_delta: String::new(),
                    });
                }
            }
            "contentBlockDelta" => {
                let d = &payload["delta"];
                if let Some(t) = d["text"].as_str() {
                    out.push(ChatEvent::TextDelta(t.into()));
                } else if let Some(i) = d.pointer("/toolUse/input").and_then(Value::as_str) {
                    out.push(ChatEvent::ToolCallDelta {
                        index: n("/contentBlockIndex").unwrap_or(0),
                        id: None,
                        name: None,
                        args_delta: i.into(),
                    });
                } else if let Some(t) = d.pointer("/reasoningContent/text").and_then(Value::as_str) {
                    out.push(ChatEvent::ReasoningDelta(t.into()));
                }
            }
            "messageStop" => {
                if let Some(r) = payload["stopReason"].as_str() {
                    self.stop_reason = Some(r.into());
                }
            }
            // The last event of a stream: usage, after the stop reason.
            "metadata" => {
                let cached = n("/usage/cacheReadInputTokens").unwrap_or(0);
                out.push(ChatEvent::Usage(Usage {
                    // `inputTokens` leaves out what the cache held; `Usage::input` is the whole prompt.
                    input: n("/usage/inputTokens").unwrap_or(0)
                        + cached
                        + n("/usage/cacheWriteInputTokens").unwrap_or(0),
                    output: n("/usage/outputTokens").unwrap_or(0),
                    cached,
                    cost: None,
                }));
                out.push(self.done());
                return Ok((out, true));
            }
            _ => {} // messageStart, contentBlockStop and future events
        }
        Ok((out, false))
    }

    fn on_eof(&mut self) -> Vec<ChatEvent> {
        vec![self.done()]
    }
}

#[async_trait]
impl Provider for Bedrock {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        let body = serde_json::to_vec(&build_body(&req, &self.ep.preset.quirks))
            .map_err(|e| ProviderError::Other(e.to_string()))?;
        let url = self
            .ep
            .url(&format!("model/{}/converse-stream", encode_segment(&req.model)));
        let rb = self.signed(reqwest::Method::POST, &url, Some(body));
        let (resp, info) = send(&self.ep, rb, &cancel).await.map_err(|e| scrub(&self.creds, e))?;
        let first = if info.is_empty() {
            vec![]
        } else {
            vec![ChatEvent::RateLimit(info)]
        };
        let creds = self.creds.clone();
        let events = drive(
            eventstream::messages(resp.bytes_stream()),
            BedrockStream::default(),
            first,
            cancel,
        );
        Ok(events.map(move |r| r.map_err(|e| scrub(&creds, e))).boxed())
    }

    /// Lists text models that support streaming on demand, from the control plane
    /// (`bedrock.{region}.amazonaws.com`, a different host from inference).
    /// Cross-region inference profile ids are not part of this list; a model
    /// id typed by hand works as well.
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let url = format!("{}/foundation-models?byOutputModality=TEXT", self.control_base);
        let (resp, _) = send(
            &self.ep,
            self.signed(reqwest::Method::GET, &url, None),
            &CancellationToken::new(),
        )
        .await
        .map_err(|e| scrub(&self.creds, e))?;
        let v: Value = resp.json().await.map_err(ProviderError::from_reqwest)?;
        Ok(v["modelSummaries"]
            .as_array()
            .map(|all| {
                all.iter()
                    .filter(|m| m["responseStreamingSupported"].as_bool() == Some(true))
                    // Models that only run on provisioned throughput can not be called by id.
                    .filter(|m| {
                        m["inferenceTypesSupported"]
                            .as_array()
                            .is_some_and(|t| t.iter().any(|x| x == "ON_DEMAND"))
                    })
                    .filter(|m| {
                        m["outputModalities"]
                            .as_array()
                            .is_some_and(|o| o.iter().any(|x| x == "TEXT"))
                    })
                    .filter_map(|m| {
                        Some(ModelInfo {
                            id: m["modelId"].as_str()?.to_string(),
                            name: m["modelName"].as_str().map(String::from),
                            output_modalities: m["outputModalities"].as_array().map(|o| {
                                o.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_ascii_lowercase)
                                    .collect()
                            }),
                            ..Default::default()
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ChatMessage, ToolCall};

    #[test]
    fn region_is_read_from_the_runtime_host() {
        assert_eq!(
            region_from_host("bedrock-runtime.us-east-1.amazonaws.com").as_deref(),
            Some("us-east-1")
        );
        assert_eq!(
            region_from_host("bedrock-runtime-fips.us-west-2.amazonaws.com").as_deref(),
            Some("us-west-2")
        );
        assert_eq!(
            region_from_host("bedrock-runtime.cn-north-1.amazonaws.com.cn").as_deref(),
            Some("cn-north-1")
        );
        assert_eq!(region_from_host("example.com"), None);
        assert_eq!(region_from_host("127.0.0.1"), None);
    }

    #[test]
    fn control_plane_host_replaces_the_runtime_host() {
        assert_eq!(
            control_base("https://bedrock-runtime.eu-west-1.amazonaws.com"),
            "https://bedrock.eu-west-1.amazonaws.com"
        );
        assert_eq!(control_base("http://127.0.0.1:9/x/"), "http://127.0.0.1:9/x");
    }

    #[test]
    fn model_ids_and_arns_are_one_path_segment() {
        assert_eq!(encode_segment("anthropic.claude-v2:1"), "anthropic.claude-v2%3A1");
        assert_eq!(
            encode_segment("arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.x"),
            "arn%3Aaws%3Abedrock%3Aus-east-1%3A123456789012%3Ainference-profile%2Fus.x"
        );
    }

    #[test]
    fn consecutive_tool_results_share_one_user_turn_and_empty_text_is_dropped() {
        let req = ChatRequest {
            messages: vec![
                ChatMessage::user("go"),
                ChatMessage {
                    tool_calls: vec![
                        ToolCall {
                            id: "a".into(),
                            name: "ls".into(),
                            arguments: "{}".into(),
                        },
                        ToolCall {
                            id: "b".into(),
                            name: "cat".into(),
                            arguments: "not json".into(),
                        },
                    ],
                    ..ChatMessage::assistant("")
                },
                ChatMessage::tool_result("a", "one"),
                ChatMessage::tool_result("b", ""),
                ChatMessage::user("thanks"),
            ],
            ..Default::default()
        };
        let body = build_body(&req, &Quirks::default());
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3, "user, assistant, one merged user turn");
        assert_eq!(m[1]["content"].as_array().unwrap().len(), 2, "no empty text block");
        assert_eq!(
            m[1]["content"][1]["toolUse"]["input"],
            json!({}),
            "bad JSON args become {{}}"
        );
        let last = m[2]["content"].as_array().unwrap();
        assert_eq!(last.len(), 3);
        assert_eq!(last[1]["toolResult"]["content"][0]["text"], EMPTY_RESULT);
        assert_eq!(last[2]["text"], "thanks");
        assert!(body.get("inferenceConfig").is_none() && body.get("toolConfig").is_none());
    }

    #[test]
    fn consecutive_assistant_turns_are_merged_into_one() {
        // A failed turn followed by a retry leaves two assistant messages in a row; Converse
        // requires the roles to alternate.
        let req = ChatRequest {
            messages: vec![
                ChatMessage::user("go"),
                ChatMessage::assistant("partial"),
                ChatMessage::assistant("second"),
                ChatMessage::user("more"),
            ],
            ..Default::default()
        };
        let body = build_body(&req, &Quirks::default());
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3, "{body}");
        assert_eq!(m[1]["role"], "assistant");
        let blocks = m[1]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["text"], "partial");
        assert_eq!(blocks[1]["text"], "second");
    }

    fn msg(kind: &str, payload: Value) -> Message {
        Message {
            headers: vec![(":event-type".into(), eventstream::HeaderValue::Str(kind.into()))],
            payload: payload.to_string().into_bytes(),
        }
    }

    #[test]
    fn stop_reasons_are_normalised_and_eof_still_finishes() {
        for (raw, want) in [
            ("end_turn", "stop"),
            ("tool_use", "tool_calls"),
            ("max_tokens", "length"),
            ("guardrail_intervened", "guardrail_intervened"),
        ] {
            let mut s = BedrockStream::default();
            s.on_item(msg("messageStop", json!({"stopReason": raw}))).unwrap();
            let (evs, done) = s.on_item(msg("metadata", json!({"usage":{}}))).unwrap();
            assert!(done);
            assert_eq!(
                evs.last(),
                Some(&ChatEvent::Done {
                    stop_reason: want.into()
                })
            );
        }
        assert_eq!(
            BedrockStream::default().on_eof(),
            vec![ChatEvent::Done {
                stop_reason: "eof".into()
            }]
        );
    }

    #[test]
    fn reasoning_text_is_surfaced() {
        let mut s = BedrockStream::default();
        let (evs, _) = s
            .on_item(msg(
                "contentBlockDelta",
                json!({"contentBlockIndex":0,"delta":{"reasoningContent":{"text":"hmm"}}}),
            ))
            .unwrap();
        assert_eq!(evs, vec![ChatEvent::ReasoningDelta("hmm".into())]);
    }
}
