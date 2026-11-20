//! Health check: one button that pings every configured, enabled provider in parallel. For each
//! it lists the models and, when the catalog knows a free model, sends a 1-token chat to it.
//!
//! It never spends money: with no free model the chat request is skipped and the result says
//! so. It never contacts a provider that is not configured and enabled, and every request goes
//! through the hub's guarded client, so only hosts already on the allowlist are reachable.

use super::hub::Hub;
use super::{ChatEvent, ChatMessage, ChatRequest, ProviderError, RateLimitInfo};
use crate::security::keys::KeyStore;
use futures_util::StreamExt;
use futures_util::future::join_all;
use serde::Serialize;
use specta::Type;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Per request (the model list, then the chat), not for the whole check.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HealthStatus {
    Ok,
    AuthError,
    RateLimited,
    Error,
    /// The model list worked but there is no free model, so no chat request was sent.
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HealthResult {
    pub provider_id: String,
    pub name: String,
    pub status: HealthStatus,
    /// Number of models the provider listed.
    pub models: Option<u32>,
    pub list_ms: Option<u32>,
    pub chat_ms: Option<u32>,
    /// The free model the 1-token request went to.
    pub free_model: Option<String>,
    /// Remaining limits, when the response headers expose them.
    pub rate_limit: Option<RateLimitInfo>,
    pub retry_after_secs: Option<u32>,
    /// One redacted line for the UI.
    pub detail: String,
}

fn ms(since: Instant) -> u32 {
    since.elapsed().as_millis().min(u32::MAX as u128) as u32
}

fn classify(e: &ProviderError) -> (HealthStatus, Option<u32>) {
    match e {
        ProviderError::Auth(_) | ProviderError::NoKey(_) => (HealthStatus::AuthError, None),
        ProviderError::RateLimited { retry_after } => (HealthStatus::RateLimited, retry_after.map(|s| s as u32)),
        _ => (HealthStatus::Error, None),
    }
}

/// Ping every configured, enabled provider at once.
pub async fn check_all(hub: &Hub, keys: &KeyStore, disabled: &[String], timeout: Duration) -> Vec<HealthResult> {
    let ids: Vec<String> = hub
        .views(keys, disabled)
        .into_iter()
        .filter(|v| v.configured && !v.disabled)
        .map(|v| v.id)
        .collect();
    join_all(ids.iter().map(|id| check_one(hub, keys, id, timeout))).await
}

pub async fn check_one(hub: &Hub, keys: &KeyStore, id: &str, timeout: Duration) -> HealthResult {
    let Some(preset) = hub.preset(id) else {
        return HealthResult::failed(id, id, HealthStatus::Error, "unknown provider".into());
    };
    let mut out = HealthResult {
        provider_id: id.to_string(),
        name: preset.name.clone(),
        status: HealthStatus::Error,
        models: None,
        list_ms: None,
        chat_ms: None,
        free_model: None,
        rate_limit: None,
        retry_after_secs: None,
        detail: String::new(),
    };
    // Providers sometimes echo the key back in an error body: scrub the real key as well.
    let secret = {
        use age::secrecy::ExposeSecret;
        keys.get(id).ok().flatten().map(|k| k.expose_secret().to_string())
    };
    let fail = |mut out: HealthResult, e: ProviderError| {
        let (status, retry) = classify(&e);
        out.status = status;
        out.retry_after_secs = retry;
        out.detail = e.display_scrubbed(secret.as_deref());
        out
    };
    let provider = match hub.provider(id, keys) {
        Ok(p) => p,
        Err(e) => return fail(out, e),
    };

    let started = Instant::now();
    let listed = match tokio::time::timeout(timeout, provider.list_models()).await {
        Ok(r) => r,
        Err(_) => Err(ProviderError::Timeout),
    };
    out.list_ms = Some(ms(started));
    let live = match listed {
        Ok(m) => m,
        Err(e) => return fail(out, e),
    };
    out.models = Some(live.len().min(u32::MAX as usize) as u32);
    // The fresh list replaces the stored one, like "Load model list" does.
    hub.catalog.set_live(id, live);

    let free = hub.catalog.models(&preset).into_iter().find(|m| m.free).map(|m| m.id);
    let Some(model) = free else {
        out.status = HealthStatus::Skipped;
        out.detail = format!(
            "Listed {} models. No free model, so no chat request was sent (it could cost money).",
            out.models.unwrap_or(0)
        );
        return out;
    };
    out.free_model = Some(model.clone());

    let req = ChatRequest {
        model: model.clone(),
        messages: vec![ChatMessage::user("hi")],
        max_tokens: Some(1),
        ..Default::default()
    };
    let started = Instant::now();
    let chat = async {
        let mut stream = provider.chat_stream(req, CancellationToken::new()).await?;
        let mut info = None;
        while let Some(ev) = stream.next().await {
            if let ChatEvent::RateLimit(i) = ev? {
                info = Some(i);
            }
        }
        Ok::<_, ProviderError>(info)
    };
    let result = match tokio::time::timeout(timeout, chat).await {
        Ok(r) => r,
        Err(_) => Err(ProviderError::Timeout),
    };
    out.chat_ms = Some(ms(started));
    match result {
        Ok(info) => {
            if let Some(i) = info {
                hub.record_ratelimit(id, i.clone());
                out.rate_limit = Some(i);
            }
            out.status = HealthStatus::Ok;
            out.detail = format!("Listed {} models; {model} answered.", out.models.unwrap_or(0));
            out
        }
        Err(e) => fail(out, e),
    }
}

impl HealthResult {
    fn failed(id: &str, name: &str, status: HealthStatus, detail: String) -> Self {
        Self {
            provider_id: id.into(),
            name: name.into(),
            status,
            models: None,
            list_ms: None,
            chat_ms: None,
            free_model: None,
            rate_limit: None,
            retry_after_secs: None,
            detail,
        }
    }
}
