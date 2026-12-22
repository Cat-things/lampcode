//! Google Vertex AI (Gemini models over `streamGenerateContent`).
//!
//! Auth is a service account: the key file is the provider's single secret.
//! An RS256 JWT is signed locally, exchanged at the key file's `token_uri` for
//! an OAuth2 access token, and the token is cached until shortly before it
//! expires. Neither the private key, the JWT nor the token is ever logged or
//! put in an error.
//!
//! Vertex documents the `generateContent` content format; the Interactions API
//! used by the Gemini adapter is not documented for Vertex, so the request and
//! stream mapping here is its own. Thought signature handling and error status
//! mapping are shared through `google.rs`.
//!
//! Docs: https://docs.cloud.google.com/vertex-ai/docs/reference/rest/v1/projects.locations.publishers.models/streamGenerateContent
//! and https://developers.google.com/identity/protocols/oauth2/service-account (checked 2026-11-20).

use super::google::{args_value, error_status, openapi_schema, pack_call_id, tool_name_for, unpack_call_id};
use super::{Endpoint, StreamState, drive, send};
use crate::providers::creds::ServiceAccount;
use crate::providers::quirks::Quirks;
use crate::providers::sse::{SseEvent, sse_events};
use crate::providers::{ChatEvent, ChatRequest, EventStream, ModelInfo, Provider, ProviderError, Role, Usage};
use age::secrecy::{ExposeSecret, SecretString};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// The only token host that may be reached without being on the allowlist.
const GOOGLE_TOKEN_HOST: &str = "oauth2.googleapis.com";
/// Documented maximum lifetime of the signed assertion.
const JWT_LIFETIME_SECS: i64 = 3600;
/// Refresh this long before the token really expires.
const EXPIRY_SKEW: Duration = Duration::from_secs(120);

struct Token {
    value: SecretString,
    expires: Instant,
}

/// One slot per service account. The async mutex is held while minting, so
/// concurrent requests wait for one exchange instead of each making their own.
type Slot = Arc<tokio::sync::Mutex<Option<Token>>>;

/// Adapters are rebuilt per request (see `Hub::provider`), so the token cache
/// lives for the process, keyed by account and token endpoint.
fn slot_for(sa: &ServiceAccount) -> Slot {
    static CACHE: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    let key = format!("{}\n{}", sa.token_uri, sa.client_email);
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(key)
        .or_default()
        .clone()
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    scope: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
}

fn sign_assertion(sa: &ServiceAccount) -> Result<String, ProviderError> {
    let now = chrono::Utc::now().timestamp();
    let claims = Claims {
        iss: &sa.client_email,
        scope: SCOPE,
        aud: &sa.token_uri,
        iat: now,
        exp: now + JWT_LIFETIME_SECS,
    };
    let key = jsonwebtoken::EncodingKey::from_rsa_pem(sa.private_key_pem().as_bytes())
        .map_err(|_| ProviderError::Other("the service account private key is not a valid RSA key".into()))?;
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
        &claims,
        &key,
    )
    .map_err(|_| ProviderError::Other("could not sign the token request with the service account key".into()))
}

pub struct Vertex {
    ep: Endpoint,
    sa: ServiceAccount,
}

impl Vertex {
    pub fn new(ep: Endpoint) -> Result<Self, ProviderError> {
        ep.require_key()?;
        let key = ep
            .key
            .as_ref()
            .ok_or_else(|| ProviderError::NoKey(ep.preset.name.clone()))?;
        let sa = ServiceAccount::parse(key.expose_secret()).map_err(|e| ProviderError::Other(e.to_string()))?;
        Ok(Self { ep, sa })
    }

    /// POST the signed assertion. Only Google's own token host is reachable
    /// without an allowlist entry, and only for this one request; any other
    /// `token_uri` must already be allowed (which is how tests use a mock).
    fn token_request(&self, body: String) -> Result<reqwest::RequestBuilder, crate::security::net::NetError> {
        let client = &self.ep.client;
        let uri = &self.sa.token_uri;
        let official = url::Url::parse(uri)
            .ok()
            .filter(|u| u.scheme() == "https" && u.host_str() == Some(GOOGLE_TOKEN_HOST));
        let rb = match official {
            Some(_) => client.request_once_to(reqwest::Method::POST, uri, GOOGLE_TOKEN_HOST)?,
            None => client.request(reqwest::Method::POST, uri)?,
        };
        Ok(rb
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body))
    }

    async fn mint(&self, cancel: &CancellationToken) -> Result<Token, ProviderError> {
        let jwt = sign_assertion(&self.sa)?;
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", &jwt)
            .finish();
        let (resp, _) = send(&self.ep, self.token_request(body), cancel)
            .await
            .map_err(|e| match e {
                // The key file was refused: say so, not "bad request".
                ProviderError::BadRequest(b) | ProviderError::Auth(b) => {
                    ProviderError::Auth(format!("Google rejected the service account: {b}"))
                }
                other => other,
            })?;
        let v: Value = resp.json().await.map_err(ProviderError::from_reqwest)?;
        let value = v["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ProviderError::Other("the token endpoint returned no access token".into()))?;
        let lifetime = v["expires_in"].as_u64().unwrap_or(3600);
        Ok(Token {
            value: SecretString::from(value.to_string()),
            expires: Instant::now() + Duration::from_secs(lifetime).saturating_sub(EXPIRY_SKEW),
        })
    }

    async fn access_token(&self, cancel: &CancellationToken) -> Result<SecretString, ProviderError> {
        let slot = slot_for(&self.sa);
        let mut guard = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            g = slot.lock() => g,
        };
        if let Some(t) = guard.as_ref()
            && t.expires > Instant::now()
        {
            return Ok(t.value.clone());
        }
        let token = self.mint(cancel).await?;
        let value = token.value.clone();
        *guard = Some(token);
        Ok(value)
    }

    /// Forget the cached token (the API refused it) so the next request mints.
    async fn forget_token(&self) {
        *slot_for(&self.sa).lock().await = None;
    }

    fn model_path(model: &str) -> Result<String, ProviderError> {
        let ok = !model.is_empty()
            && model
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@'))
            && !model.contains("..");
        if !ok {
            return Err(ProviderError::BadRequest(format!("invalid model id {model:?}")));
        }
        Ok(if model.starts_with("publishers/") {
            model.to_string()
        } else {
            format!("publishers/google/models/{}", model.trim_start_matches("models/"))
        })
    }
}

pub fn build_body(req: &ChatRequest, q: &Quirks) -> Value {
    let mut contents: Vec<Value> = Vec::new();
    for (at, m) in req.messages.iter().enumerate() {
        match m.role {
            Role::User => {
                let mut parts = vec![json!({ "text": m.content })];
                parts.extend(
                    m.images
                        .iter()
                        .map(|i| json!({ "inlineData": { "mimeType": i.mime, "data": i.data } })),
                );
                contents.push(json!({ "role": "user", "parts": parts }));
            }
            Role::Assistant => {
                let mut parts = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({ "text": m.content }));
                }
                for c in &m.tool_calls {
                    let (_, sigs) = unpack_call_id(&c.id);
                    let mut part = json!({ "functionCall": { "name": c.name, "args": args_value(&c.arguments) } });
                    if let Some(sig) = sigs.first() {
                        part["thoughtSignature"] = json!(sig);
                    }
                    parts.push(part);
                }
                if !parts.is_empty() {
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            Role::Tool => {
                let packed = m.tool_call_id.as_deref().unwrap_or("");
                let part = json!({ "functionResponse": {
                    "name": tool_name_for(&req.messages, at, packed).unwrap_or("tool"),
                    "response": { "output": m.content },
                }});
                // Results for one assistant turn go together in one user content.
                match contents.last_mut() {
                    Some(last)
                        if last["role"] == "user"
                            && last["parts"]
                                .as_array()
                                .is_some_and(|a| a.iter().all(|p| p.get("functionResponse").is_some())) =>
                    {
                        last["parts"].as_array_mut().unwrap().push(part)
                    }
                    _ => contents.push(json!({ "role": "user", "parts": [part] })),
                }
            }
        }
    }
    let mut body = json!({ "contents": contents });
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        body["systemInstruction"] = json!({ "parts": [{ "text": s }] });
    }
    let mut config = json!({});
    if let Some(n) = req.max_tokens {
        config["maxOutputTokens"] = json!(n);
    }
    if let Some(t) = q.temperature.apply(req.temperature) {
        config["temperature"] = json!(t);
    }
    if config.as_object().is_some_and(|o| !o.is_empty()) {
        body["generationConfig"] = config;
    }
    if !req.tools.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": req.tools.iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "parameters": openapi_schema(&t.parameters),
            })).collect::<Vec<_>>()
        }]);
    }
    body
}

#[derive(Default)]
pub struct VertexStream {
    tool_calls: u32,
    finish: Option<String>,
    usage: Option<Usage>,
}

impl VertexStream {
    fn end(&mut self) -> Vec<ChatEvent> {
        let mut out = Vec::new();
        if let Some(u) = self.usage.take() {
            out.push(ChatEvent::Usage(u));
        }
        let reason = if self.tool_calls > 0 {
            "tool_calls".to_string()
        } else {
            match self.finish.as_deref() {
                Some("STOP") => "stop".into(),
                Some("MAX_TOKENS") => "length".into(),
                Some(other) => other.to_ascii_lowercase(),
                None => "eof".into(),
            }
        };
        out.push(ChatEvent::Done { stop_reason: reason });
        out
    }
}

impl StreamState for VertexStream {
    type Item = SseEvent;

    fn on_item(&mut self, ev: SseEvent) -> Result<(Vec<ChatEvent>, bool), ProviderError> {
        let data = ev.data.trim();
        if data.is_empty() {
            return Ok((vec![], false));
        }
        if data == "[DONE]" {
            return Ok((self.end(), true));
        }
        let v: Value =
            serde_json::from_str(data).map_err(|e| ProviderError::Other(format!("bad stream chunk: {e}")))?;
        if let Some(e) = v.get("error") {
            let msg = e["message"].as_str().unwrap_or("stream error");
            return Err(ProviderError::from_status(
                error_status(e.get("code"), e["status"].as_str()),
                msg,
                None,
            ));
        }
        if let Some(reason) = v.pointer("/promptFeedback/blockReason").and_then(Value::as_str) {
            return Err(ProviderError::BadRequest(format!("the prompt was blocked ({reason})")));
        }
        let mut out = Vec::new();
        let cand = &v["candidates"][0];
        for part in cand["content"]["parts"].as_array().into_iter().flatten() {
            if let Some(call) = part.get("functionCall") {
                let ordinal = self.tool_calls;
                self.tool_calls += 1;
                let sigs: Vec<String> = part["thoughtSignature"]
                    .as_str()
                    .map(String::from)
                    .into_iter()
                    .collect();
                let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
                out.push(ChatEvent::ToolCallDelta {
                    index: ordinal,
                    id: Some(pack_call_id(&format!("call_{ordinal}"), &sigs)),
                    name: call["name"].as_str().map(String::from),
                    args_delta: args.to_string(),
                });
            } else if let Some(t) = part["text"].as_str().filter(|t| !t.is_empty()) {
                if part["thought"].as_bool() == Some(true) {
                    out.push(ChatEvent::ReasoningDelta(t.into()));
                } else {
                    out.push(ChatEvent::TextDelta(t.into()));
                }
            }
        }
        if let Some(r) = cand["finishReason"].as_str() {
            self.finish = Some(r.into());
        }
        if let Some(u) = v.get("usageMetadata") {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
            self.usage = Some(Usage {
                input: n("promptTokenCount"),
                // Thought tokens are billed as output.
                output: n("candidatesTokenCount") + n("thoughtsTokenCount"),
                cached: n("cachedContentTokenCount"),
                cost: None,
            });
        }
        Ok((out, false))
    }

    fn on_eof(&mut self) -> Vec<ChatEvent> {
        self.end()
    }
}

#[async_trait]
impl Provider for Vertex {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        let e = &self.ep;
        let path = format!("{}:streamGenerateContent?alt=sse", Self::model_path(&req.model)?);
        let token = self.access_token(&cancel).await?;
        let mut headers = e.base_headers();
        if let Some(v) = Endpoint::secret_header(&format!("Bearer {}", token.expose_secret())) {
            headers.insert(reqwest::header::AUTHORIZATION, v);
        }
        let body = build_body(&req, &e.preset.quirks);
        let rb = e
            .client
            .request(reqwest::Method::POST, &e.url(&path))
            .map(|r| r.headers(headers).json(&body));
        let (resp, info) = match send(e, rb, &cancel).await {
            Ok(r) => r,
            Err(err) => {
                if matches!(err, ProviderError::Auth(_)) {
                    self.forget_token().await;
                }
                return Err(err);
            }
        };
        let first = if info.is_empty() {
            vec![]
        } else {
            vec![ChatEvent::RateLimit(info)]
        };
        Ok(drive(
            sse_events(resp.bytes_stream()),
            VertexStream::default(),
            first,
            cancel,
        ))
    }

    /// Vertex has no model listing in the documentation this adapter was
    /// written from, so the list is empty and the app falls back to its
    /// bundled catalog; the user can always type a model id.
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ChatMessage, ToolCall, ToolSpec};

    fn ev(data: Value) -> SseEvent {
        SseEvent {
            id: None,
            event: None,
            data: data.to_string(),
        }
    }

    #[test]
    fn model_paths_are_validated_and_prefixed() {
        assert_eq!(
            Vertex::model_path("gemini-x").unwrap(),
            "publishers/google/models/gemini-x"
        );
        assert_eq!(
            Vertex::model_path("models/gemini-x").unwrap(),
            "publishers/google/models/gemini-x"
        );
        assert_eq!(
            Vertex::model_path("publishers/google/models/g").unwrap(),
            "publishers/google/models/g"
        );
        assert!(Vertex::model_path("a?b=c").is_err());
        assert!(Vertex::model_path("../x").is_err());
        assert!(Vertex::model_path("").is_err());
    }

    #[test]
    fn parallel_tool_results_share_one_user_content() {
        let calls = |ids: &[&str]| {
            ids.iter()
                .map(|id| ToolCall {
                    id: (*id).into(),
                    name: "ls".into(),
                    arguments: "{}".into(),
                })
                .collect::<Vec<_>>()
        };
        let req = ChatRequest {
            model: "m".into(),
            messages: vec![
                ChatMessage::user("go"),
                ChatMessage {
                    tool_calls: calls(&["call_0", "call_1"]),
                    ..ChatMessage::assistant("")
                },
                ChatMessage::tool_result("call_0", "a"),
                ChatMessage::tool_result("call_1", "b"),
            ],
            tools: vec![ToolSpec {
                name: "ls".into(),
                description: "d".into(),
                parameters: json!({"type":"object","additionalProperties":false}),
            }],
            max_tokens: Some(64),
            ..Default::default()
        };
        let b = build_body(&req, &Quirks::default());
        assert_eq!(b["contents"].as_array().unwrap().len(), 3);
        assert_eq!(b["contents"][2]["parts"].as_array().unwrap().len(), 2);
        assert_eq!(
            b["contents"][2]["parts"][1]["functionResponse"]["response"]["output"],
            "b"
        );
        assert_eq!(b["generationConfig"]["maxOutputTokens"], 64);
        assert!(
            b["tools"][0]["functionDeclarations"][0]["parameters"]
                .get("additionalProperties")
                .is_none()
        );
    }

    #[test]
    fn thought_parts_become_reasoning_and_blocks_become_errors() {
        let mut s = VertexStream::default();
        let (out, _) = s
            .on_item(ev(
                json!({"candidates":[{"content":{"parts":[{"text":"hm","thought":true},{"text":"hi"}]}}]}),
            ))
            .unwrap();
        assert_eq!(
            out,
            vec![
                ChatEvent::ReasoningDelta("hm".into()),
                ChatEvent::TextDelta("hi".into())
            ]
        );
        let err = s
            .on_item(ev(json!({"promptFeedback":{"blockReason":"SAFETY"}})))
            .unwrap_err();
        assert!(matches!(err, ProviderError::BadRequest(_)));
        let err = s
            .on_item(ev(
                json!({"error":{"code":429,"message":"quota","status":"RESOURCE_EXHAUSTED"}}),
            ))
            .unwrap_err();
        assert!(matches!(err, ProviderError::RateLimited { .. }));
    }

    #[test]
    fn eof_emits_usage_then_one_done() {
        let mut s = VertexStream::default();
        s.on_item(ev(
            json!({"candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":1}}),
        ))
        .unwrap();
        let end = s.on_eof();
        assert!(matches!(end[0], ChatEvent::Usage(_)));
        assert_eq!(
            end[1],
            ChatEvent::Done {
                stop_reason: "length".into()
            }
        );
    }
}
