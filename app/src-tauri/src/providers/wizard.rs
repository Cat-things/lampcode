//! The "Add custom provider" wizard: the user pastes a base URL and a key, the wizard works out
//! which protocol the server speaks, lists its models, runs a one-line test chat, and saves the
//! result as a user provider pack (the same writer, validation, key store and consent as "Add
//! server", see `add_server`).
//!
//! Typing the URL counts as consent for that host, but only for these calls: every probe goes
//! through a throwaway `GuardedClient` whose allowlist holds just that host and is dropped when
//! the call ends. The app-wide allowlist changes only when the user saves (and then through the
//! normal consent rules). The key is sent to that host only, never stored here, and is scrubbed
//! out of any error text.

use super::adapters::{self, Endpoint, anthropic, openai_chat};
use super::add_server::{self, AddServerInput, AddedServer, parse_address};
use super::hub::Hub;
use super::preset::{Protocol, is_loopback_host};
use super::{ChatEvent, ChatMessage, ChatRequest, ModelInfo, ProviderError};
use crate::security::keys::KeyStore;
use crate::security::net::{Allowlist, GuardedClient};
use age::secrecy::SecretString;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const CHAT_TIMEOUT: Duration = Duration::from_secs(60);
/// Output cap for the test chat: enough for a greeting, never a bill.
const TEST_MAX_TOKENS: u32 = 48;
const TEST_PROMPT: &str = "Reply with one short sentence to say hello.";
const MAX_MODELS: usize = 1000;

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WizardInput {
    /// A base URL, host or `host:port`.
    pub base_url: String,
    pub key: Option<String>,
    /// `None` means auto-detect.
    pub protocol: Option<Protocol>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WizardProbe {
    pub protocol: Protocol,
    /// The exact base URL that answered. This is what gets saved.
    pub base_url: String,
    pub host: String,
    /// Plain http to another machine: the UI warns.
    pub plain_http: bool,
    pub models: Vec<ModelInfo>,
    /// The server could not be verified by listing models (an explicitly chosen Anthropic
    /// protocol on a server with no model list). The user types a model id and a successful test
    /// chat is what verifies it.
    pub unverified: bool,
    /// Why it could not be verified (redacted).
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WizardChatInput {
    pub base_url: String,
    pub key: Option<String>,
    pub protocol: Protocol,
    pub model: String,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WizardSaveInput {
    pub base_url: String,
    pub key: Option<String>,
    pub protocol: Protocol,
    pub name: Option<String>,
}

/// Error text for the UI: the key itself and anything key-shaped is removed.
fn scrub(e: &ProviderError, key: Option<&str>) -> String {
    e.display_scrubbed(key)
}

fn clean_key(key: &Option<String>) -> Option<&str> {
    key.as_deref().map(str::trim).filter(|k| !k.is_empty())
}

/// Base URLs to try for an OpenAI-format server, most likely first. An address without a path
/// gets `/v1` first (`/v1/models`), then none (`/models`); one with a path is tried as typed,
/// then with `/v1` added.
fn openai_candidates(url: &url::Url) -> Vec<String> {
    let origin = origin_of(url);
    let path = url.path().trim_end_matches('/');
    if path.is_empty() {
        vec![format!("{origin}/v1"), origin]
    } else if path.ends_with("/v1") {
        vec![format!("{origin}{path}")]
    } else {
        vec![format!("{origin}{path}"), format!("{origin}{path}/v1")]
    }
}

/// The Anthropic adapter appends `v1/...` itself, so the base has no trailing `/v1`.
fn anthropic_base(url: &url::Url) -> String {
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("/v1").unwrap_or(path);
    format!("{}{path}", origin_of(url))
}

fn origin_of(url: &url::Url) -> String {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    match url.port() {
        Some(p) => format!("{}://{host}:{p}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    }
}

/// An endpoint for one call: a client whose allowlist holds only this host and dies with it.
fn throwaway_endpoint(base_url: &str, protocol: Protocol, key: Option<&str>) -> Result<(Endpoint, url::Url), String> {
    let url = parse_address(base_url)?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let list = Allowlist::new();
    list.allow(&host, "custom provider wizard (this call only)");
    let (preset, _) = add_server::build_custom_preset(base_url, protocol)?;
    let ep = Endpoint {
        base_url: preset.base_url.clone(),
        preset: Arc::new(preset),
        key: key.map(|k| Arc::new(SecretString::from(k))),
        // No redirects: a redirect would resend the key header to wherever it points.
        client: GuardedClient::new(list).without_redirects(),
    };
    Ok((ep, url))
}

async fn get_json(ep: &Endpoint, headers: reqwest::header::HeaderMap, path: &str) -> Result<Value, ProviderError> {
    let rb = ep
        .client
        .request(reqwest::Method::GET, &ep.url(path))
        .map(|r| r.headers(headers));
    let work = async {
        let (resp, _) = adapters::send(ep, rb, &CancellationToken::new()).await?;
        resp.json::<Value>().await.map_err(ProviderError::from_reqwest)
    };
    tokio::time::timeout(PROBE_TIMEOUT, work)
        .await
        .map_err(|_| ProviderError::Timeout)?
}

fn has_model_list(v: &Value) -> bool {
    v.get("data").is_some_and(Value::is_array)
}

async fn probe_openai(base: &str, key: Option<&str>) -> Result<Vec<ModelInfo>, ProviderError> {
    let (ep, _) = throwaway_endpoint(base, Protocol::OpenaiChat, key).map_err(ProviderError::Other)?;
    let mut headers = ep.base_headers();
    ep.auth(&mut headers);
    let v = get_json(&ep, headers, "models").await?;
    if !has_model_list(&v) {
        return Err(ProviderError::Other(
            "the reply was not an OpenAI style model list".into(),
        ));
    }
    Ok(cap(openai_chat::parse_models(&v)))
}

async fn probe_anthropic(base: &str, key: Option<&str>) -> Result<Vec<ModelInfo>, ProviderError> {
    let (ep, _) = throwaway_endpoint(base, Protocol::Anthropic, key).map_err(ProviderError::Other)?;
    let headers = anthropic::Anthropic(ep.clone()).headers();
    let v = get_json(&ep, headers, "v1/models?limit=1000").await?;
    if !has_model_list(&v) {
        return Err(ProviderError::Other(
            "the reply was not an Anthropic style model list".into(),
        ));
    }
    Ok(cap(anthropic::parse_models(&v)))
}

fn cap(mut models: Vec<ModelInfo>) -> Vec<ModelInfo> {
    models.truncate(MAX_MODELS);
    models
}

/// Work out the protocol (or confirm the chosen one) and list the models. Order for
/// auto-detect: OpenAI format (`/v1/models`, then `/models`), then an Anthropic format call.
pub async fn probe(input: &WizardInput) -> Result<WizardProbe, String> {
    let key = clean_key(&input.key);
    let url = parse_address(&input.base_url)?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let plain_http = url.scheme() == "http" && !is_loopback_host(&host);
    let found = |protocol, base_url, models| WizardProbe {
        protocol,
        base_url,
        host: host.clone(),
        plain_http,
        models,
        unverified: false,
        note: None,
    };
    let mut failures: Vec<String> = Vec::new();

    if input.protocol.is_none() || input.protocol == Some(Protocol::OpenaiChat) {
        let mut last = None;
        for base in openai_candidates(&url) {
            match probe_openai(&base, key).await {
                Ok(models) => return Ok(found(Protocol::OpenaiChat, base, models)),
                Err(e) => last = Some(e),
            }
        }
        if let Some(e) = last {
            failures.push(format!("OpenAI-compatible: {}", scrub(&e, key)));
        }
    }
    if input.protocol.is_none() || input.protocol == Some(Protocol::Anthropic) {
        let base = anthropic_base(&url);
        match probe_anthropic(&base, key).await {
            Ok(models) => return Ok(found(Protocol::Anthropic, base, models)),
            Err(e) => {
                let why = scrub(&e, key);
                // The user chose Anthropic themselves, and many Anthropic-compatible servers have no
                // model list. Let them type a model; Save then needs a successful test chat. Auto-detect
                // never does this: it stays GET-only so it cannot cost money.
                if input.protocol == Some(Protocol::Anthropic) {
                    return Ok(WizardProbe {
                        unverified: true,
                        note: Some(format!(
                            "The server has no usable model list ({why}). Type a model id and run the test chat to check it."
                        )),
                        ..found(Protocol::Anthropic, base, vec![])
                    });
                }
                failures.push(format!("Anthropic: {why}"));
            }
        }
    }
    if let Some(p) = input.protocol
        && !matches!(p, Protocol::OpenaiChat | Protocol::Anthropic)
    {
        return Err("Choose OpenAI-compatible or Anthropic.".into());
    }
    let tried = match input.protocol {
        None => "with either the OpenAI or the Anthropic format",
        Some(Protocol::Anthropic) => "with the Anthropic format",
        _ => "with the OpenAI format",
    };
    Err(format!(
        "Could not talk to {host} {tried}. {} Check the URL and the key.",
        failures.join(" ")
    ))
}

/// One short streamed chat. `on_delta` gets each piece of the reply as it arrives; the whole reply
/// is returned. Capped at a few dozen tokens.
pub async fn test_chat(input: &WizardChatInput, mut on_delta: impl FnMut(&str)) -> Result<String, String> {
    let key = clean_key(&input.key);
    let model = input.model.trim();
    if model.is_empty() {
        return Err("Pick or type a model to test.".into());
    }
    if !matches!(input.protocol, Protocol::OpenaiChat | Protocol::Anthropic) {
        return Err("Choose OpenAI-compatible or Anthropic.".into());
    }
    let (ep, _) = throwaway_endpoint(&input.base_url, input.protocol, key)?;
    let provider = adapters::build(ep).map_err(|e| scrub(&e, key))?;
    let req = ChatRequest {
        model: model.to_string(),
        messages: vec![ChatMessage::user(TEST_PROMPT)],
        max_tokens: Some(TEST_MAX_TOKENS),
        ..Default::default()
    };
    let run = async {
        let mut stream = provider.chat_stream(req, CancellationToken::new()).await?;
        let mut out = String::new();
        while let Some(ev) = stream.next().await {
            if let ChatEvent::TextDelta(t) = ev? {
                on_delta(&t);
                out.push_str(&t);
            }
        }
        Ok::<_, ProviderError>(out)
    };
    let reply = tokio::time::timeout(CHAT_TIMEOUT, run)
        .await
        .map_err(|_| scrub(&ProviderError::Timeout, key))?
        .map_err(|e| scrub(&e, key))?;
    if reply.trim().is_empty() {
        return Err("The model answered with no text.".into());
    }
    Ok(reply)
}

/// Save the provider as a user pack. The key goes to the key store only, and consent is recorded
/// for exactly this host (in `optin`, which the caller persists).
pub fn save(
    hub: &Hub,
    keys: &KeyStore,
    builtin_dir: &Path,
    user_dir: &Path,
    input: WizardSaveInput,
    optin: &mut BTreeMap<String, String>,
) -> Result<AddedServer, String> {
    add_server::add_custom(
        hub,
        keys,
        builtin_dir,
        user_dir,
        AddServerInput {
            address: input.base_url,
            protocol: input.protocol,
            token: input.key,
        },
        input.name,
        optin,
    )
}
