//! Protocol adapters. Each one is a pure request builder plus a stream state
//! machine (both unit tested), wired to HTTP through the guarded client.

pub mod agent_cli;
pub mod anthropic;
pub mod azure;
pub mod bedrock;
pub mod cohere;
pub mod eventstream;
pub mod gemini;
mod google;
pub mod media_only;
pub mod ollama;
pub mod openai_chat;
pub mod openai_responses;
pub mod sigv4;
pub mod vertex;

use super::{ChatEvent, EventStream, Preset, Protocol, Provider, ProviderError, ratelimit};
use crate::security::net::{GuardedClient, NetError};
use age::secrecy::{ExposeSecret, SecretString};
use futures_util::{Stream, StreamExt};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Everything an adapter needs to talk to one configured provider.
#[derive(Clone)]
pub struct Endpoint {
    pub preset: Arc<Preset>,
    /// Base URL in use (the preset's, or a variant's).
    pub base_url: String,
    pub key: Option<Arc<SecretString>>,
    pub client: GuardedClient,
}

impl Endpoint {
    pub fn url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    /// Headers shared by every request: preset extras and user agent. Auth
    /// headers are added by each adapter and marked sensitive so they never
    /// show up in debug output.
    pub fn base_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in &self.preset.quirks.extra_headers {
            if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                h.insert(name, val);
            }
        }
        if let Some(ua) = &self.preset.quirks.user_agent
            && let Ok(v) = HeaderValue::from_str(ua)
        {
            h.insert(reqwest::header::USER_AGENT, v);
        }
        h
    }

    pub fn secret_header(value: &str) -> Option<HeaderValue> {
        let mut v = HeaderValue::from_str(value).ok()?;
        v.set_sensitive(true);
        Some(v)
    }

    pub fn bearer(&self, h: &mut HeaderMap) {
        let Some(k) = &self.key else { return };
        // A preset can move the key to a custom header (validated at load).
        if let Some(name) = self.preset.quirks.auth_header.as_deref()
            && let Ok(name) = HeaderName::from_bytes(name.as_bytes())
        {
            let prefix = self.preset.quirks.auth_prefix.as_deref().unwrap_or("");
            if let Some(v) = Self::secret_header(&format!("{prefix}{}", k.expose_secret())) {
                h.insert(name, v);
            }
            return;
        }
        if let Some(v) = Self::secret_header(&format!("Bearer {}", k.expose_secret())) {
            h.insert(reqwest::header::AUTHORIZATION, v);
        }
    }

    /// Add the credential header the provider's protocol expects: `api-key`
    /// for Azure, `Authorization: Bearer` for everything else that uses this.
    pub fn auth(&self, h: &mut HeaderMap) {
        match self.preset.protocol {
            Protocol::Azure => azure::apply_key(self, h),
            _ => self.bearer(h),
        }
    }

    pub fn require_key(&self) -> Result<(), ProviderError> {
        if self.preset.key_required && self.key.is_none() {
            return Err(ProviderError::NoKey(self.preset.name.clone()));
        }
        Ok(())
    }
}

pub fn build(endpoint: Endpoint) -> Result<Box<dyn Provider>, ProviderError> {
    Ok(match endpoint.preset.protocol {
        // Cloudflare Workers AI documents an OpenAI-compatible endpoint, so it
        // shares that adapter; only the account id in the URL differs.
        Protocol::OpenaiChat | Protocol::Cloudflare => Box::new(openai_chat::OpenAiChat(endpoint)),
        Protocol::Anthropic => Box::new(anthropic::Anthropic(endpoint)),
        Protocol::Ollama => Box::new(ollama::Ollama(endpoint)),
        Protocol::Gemini => Box::new(gemini::Gemini(endpoint)),
        Protocol::Vertex => Box::new(vertex::Vertex::new(endpoint)?),
        Protocol::Bedrock => Box::new(bedrock::Bedrock::new(endpoint)?),
        Protocol::Azure => Box::new(azure::Azure::new(endpoint)?),
        Protocol::OpenaiResponses => Box::new(openai_responses::OpenAiResponses(endpoint)),
        Protocol::Cohere => Box::new(cohere::Cohere(endpoint)),
        Protocol::Media => Box::new(media_only::MediaOnly(endpoint)),
    })
}

fn net_err(e: NetError) -> ProviderError {
    match e {
        NetError::Blocked(h) => ProviderError::Blocked(h),
        NetError::BadUrl => ProviderError::Other("invalid provider URL".into()),
        e @ NetError::Downgrade(_) => ProviderError::Other(e.to_string()),
    }
}

/// Send a request, mapping transport and HTTP errors. On success also returns
/// the rate-limit info from the response headers.
pub async fn send(
    endpoint: &Endpoint,
    req: Result<reqwest::RequestBuilder, NetError>,
    cancel: &CancellationToken,
) -> Result<(reqwest::Response, ratelimit::RateLimitInfo), ProviderError> {
    let req = req.map_err(net_err)?;
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
        r = req.send() => r.map_err(|e| {
            // A redirect refused by the allowlist surfaces as a reqwest error.
            let blocked = std::error::Error::source(&e)
                .and_then(|s| s.downcast_ref::<NetError>())
                .cloned();
            match blocked {
                Some(NetError::Blocked(h)) => ProviderError::Blocked(h),
                _ => ProviderError::from_reqwest(e),
            }
        })?,
    };
    let info = ratelimit::parse(endpoint.preset.quirks.ratelimit_headers, resp.headers());
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let retry = ratelimit::retry_after(resp.headers()).or_else(|| {
            // No retry-after: an exhausted request budget says when it resets.
            (info.requests_remaining == Some(0))
                .then_some(info.reset_secs)
                .flatten()
                .map(|s| s.ceil() as u64)
        });
        let body = resp.text().await.unwrap_or_default();
        return Err(ProviderError::from_status(status, &body, retry));
    }
    Ok((resp, info))
}

/// A stream state machine: raw items in, chat events out.
pub trait StreamState: Send + 'static {
    type Item: Send + 'static;
    /// Returns events, and `true` when the stream is finished.
    fn on_item(&mut self, item: Self::Item) -> Result<(Vec<ChatEvent>, bool), ProviderError>;
    /// The transport ended. Must end with exactly one `Done`.
    fn on_eof(&mut self) -> Vec<ChatEvent>;
}

/// Drive a state machine over a transport stream, honouring cancellation.
/// Guarantees: at most one `Done`, nothing after an error, and a `Done` even
/// when the provider closes the stream without its end marker.
pub fn drive<S, St>(items: S, state: St, first: Vec<ChatEvent>, cancel: CancellationToken) -> EventStream
where
    S: Stream<Item = Result<St::Item, String>> + Send + 'static,
    St: StreamState,
{
    use std::collections::VecDeque;
    struct Run<S, St> {
        items: std::pin::Pin<Box<S>>,
        state: St,
        queue: VecDeque<Result<ChatEvent, ProviderError>>,
        ended: bool,
        cancel: CancellationToken,
    }
    let run = Run {
        items: Box::pin(items),
        state,
        queue: first.into_iter().map(Ok).collect(),
        ended: false,
        cancel,
    };
    futures_util::stream::unfold(run, |mut r| async move {
        loop {
            if let Some(ev) = r.queue.pop_front() {
                return Some((ev, r));
            }
            if r.ended {
                return None;
            }
            let next = tokio::select! {
                _ = r.cancel.cancelled() => {
                    r.ended = true;
                    r.queue.push_back(Err(ProviderError::Cancelled));
                    continue;
                }
                n = r.items.next() => n,
            };
            let step = match next {
                Some(Ok(i)) => r.state.on_item(i),
                Some(Err(e)) => Err(ProviderError::Connection(crate::security::redact(&e).into_owned())),
                None => Ok((r.state.on_eof(), true)),
            };
            match step {
                Ok((evs, finished)) => {
                    r.queue.extend(evs.into_iter().map(Ok));
                    r.ended = finished;
                }
                Err(e) => {
                    r.queue.push_back(Err(e));
                    r.ended = true;
                }
            }
        }
    })
    .boxed()
}

/// Read a JSON number at a dotted path, e.g. `cost` or `cost_details.total`.
pub fn json_path_f64(v: &serde_json::Value, path: &str) -> Option<f64> {
    path.split('.').try_fold(v, |cur, k| cur.get(k))?.as_f64()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::preset::parse_preset;
    use crate::security::net::Allowlist;

    #[test]
    fn images_use_each_protocols_own_part() {
        use crate::providers::{ChatMessage, ChatRequest, ImageData, quirks::Quirks};
        let req = ChatRequest {
            messages: vec![ChatMessage {
                images: vec![ImageData {
                    mime: "image/png".into(),
                    data: "QUJD".into(),
                }],
                ..ChatMessage::user("look")
            }],
            ..Default::default()
        };
        let q = Quirks::default();
        let at = |v: serde_json::Value, p: &str| v.pointer(p).cloned().unwrap_or_default();
        let url = "data:image/png;base64,QUJD";
        assert_eq!(
            at(openai_responses::build_body(&req), "/input/0/content/1/image_url"),
            url
        );
        let a = anthropic::build_body(&req, &q);
        assert_eq!(at(a.clone(), "/messages/0/content/0/source/media_type"), "image/png");
        assert_eq!(at(a, "/messages/0/content/0/source/data"), "QUJD");
        let g = gemini::build_body(&req, &q);
        assert_eq!(at(g.clone(), "/input/0/content/1/type"), "image");
        assert_eq!(at(g, "/input/0/content/1/data"), "QUJD");
        let v = vertex::build_body(&req, &q);
        assert_eq!(at(v, "/contents/0/parts/1/inlineData/mimeType"), "image/png");
        let b = bedrock::build_body(&req, &q);
        assert_eq!(at(b, "/messages/0/content/1/image/format"), "png");
        assert_eq!(at(ollama::build_body(&req, &q), "/messages/0/images/0"), "QUJD");
    }

    fn endpoint(protocol: &str) -> Endpoint {
        let preset = parse_preset(
            "t.json",
            &format!(
                r#"{{"id":"t","name":"T","icon":"x","protocol":"{protocol}","base_url":"https://api.example.com/v1",
                "docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"US",
                "media":{{"image":"fal_queue"}}}}"#
            ),
        )
        .unwrap();
        Endpoint {
            base_url: preset.base_url.clone(),
            preset: Arc::new(preset),
            key: None,
            client: GuardedClient::new(Allowlist::new()),
        }
    }

    #[test]
    fn protocols_with_an_adapter_build() {
        for p in [
            "openai_chat",
            "anthropic",
            "ollama",
            "cloudflare",
            "openai_responses",
            "cohere",
        ] {
            assert!(build(endpoint(p)).is_ok(), "{p}");
        }
    }

    #[test]
    fn every_protocol_has_an_adapter() {
        use crate::providers::Protocol::*;
        // Exhaustive on purpose: a new protocol must be wired into `build`.
        for p in [
            OpenaiChat,
            Anthropic,
            Ollama,
            OpenaiResponses,
            Gemini,
            Vertex,
            Bedrock,
            Azure,
            Cohere,
            Cloudflare,
            Media,
        ] {
            let name = serde_json::to_value(p).unwrap();
            let mut ep = endpoint(name.as_str().unwrap());
            // Credentials and region shapes that the multi-part protocols need.
            match p {
                Bedrock => {
                    ep.base_url = "https://bedrock-runtime.us-east-1.amazonaws.com".into();
                    ep.key = Some(Arc::new(SecretString::from(
                        r#"{"access_key_id":"AKIDEXAMPLE","secret_access_key":"x"}"#,
                    )));
                }
                Azure => ep.key = Some(Arc::new(SecretString::from("k"))),
                Vertex => continue, // needs a real service account, covered in providers_google.rs
                _ => {}
            }
            let r = build(ep);
            assert!(r.is_ok(), "{name}: {:?}", r.err());
        }
    }
}
