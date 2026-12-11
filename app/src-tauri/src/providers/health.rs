//! Health check: one button that pings every configured, enabled provider in parallel. For each
//! it lists the models and, when the catalog knows a free model, sends a 1-token chat to it.
//!
//! It never spends money: with no free model the chat request is skipped and the result says
//! so. It never contacts a provider that is not configured and enabled, and every request goes
//! through the hub's guarded client, so only hosts already on the allowlist are reachable.

use super::adapters;
use super::catalog::ModelEntry;
use super::hub::Hub;
use super::preset::is_loopback_host;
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

/// The model the 1-token request may go to. Only a model known to cost nothing: its listed price
/// is zero. On this machine a model with no listed price is fine too (it runs locally), but one
/// with a known price is not. A `:free` suffix, a tier label or a catalog flag is never enough on
/// its own, because a provider pack can claim those. Models whose known output has no text (image
/// or video generators) are never picked: the check is a text chat.
pub(crate) fn pick_chat_model(models: &[ModelEntry], loopback: bool) -> Option<String> {
    models
        .iter()
        .filter(|m| m.text_output())
        .find(|m| {
            let zero = m.pricing_known && m.price_in == Some(0.0) && m.price_out == Some(0.0);
            let priced = m.pricing_known && !zero;
            zero || (loopback && !priced)
        })
        .map(|m| m.id.clone())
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
    let endpoint = match hub.endpoint(id, keys) {
        Ok(ep) => ep,
        Err(e) => return fail(out, e),
    };
    let loopback = url::Url::parse(&endpoint.base_url)
        .ok()
        .and_then(|u| u.host_str().map(is_loopback_host))
        .unwrap_or(false);
    let provider = match adapters::build(endpoint) {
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

    let free = pick_chat_model(&hub.catalog.models(&preset), loopback);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, price: Option<(f64, f64)>, flagged_free: bool) -> ModelEntry {
        ModelEntry {
            provider_id: "p".into(),
            id: id.into(),
            name: id.into(),
            price_in: price.map(|p| p.0),
            price_out: price.map(|p| p.1),
            pricing_known: price.is_some(),
            free: flagged_free,
            context: None,
            tools: None,
            vision: None,
            reasoning: None,
            released: None,
            live: true,
            output_modalities: None,
        }
    }

    #[test]
    fn an_image_or_video_model_is_never_picked() {
        let mut img = entry("img", Some((0.0, 0.0)), true);
        img.output_modalities = Some(vec!["image".into()]);
        let mut vid = entry("vid", None, false);
        vid.output_modalities = Some(vec!["video".into()]);
        let mut both = entry("both", Some((0.0, 0.0)), false);
        both.output_modalities = Some(vec!["text".into(), "image".into()]);
        assert_eq!(pick_chat_model(&[img.clone(), vid.clone()], true), None);
        assert_eq!(pick_chat_model(&[img, vid, both], false).as_deref(), Some("both"));
    }

    #[test]
    fn a_free_flag_alone_never_picks_a_model_on_a_remote_host() {
        // Flagged free by a suffix or tier, but priced or unpriced: never chat.
        let m = [entry("a:free", Some((3.0, 15.0)), true), entry("b:free", None, true)];
        assert_eq!(pick_chat_model(&m, false), None);
    }

    #[test]
    fn a_zero_listed_price_picks_the_model_anywhere() {
        let m = [
            entry("paid", Some((3.0, 15.0)), false),
            entry("zero", Some((0.0, 0.0)), false),
        ];
        assert_eq!(pick_chat_model(&m, false).as_deref(), Some("zero"));
        assert_eq!(pick_chat_model(&m, true).as_deref(), Some("zero"));
    }

    #[test]
    fn on_this_machine_an_unpriced_model_is_fine_but_a_priced_one_is_not() {
        let m = [entry("paid", Some((3.0, 15.0)), true), entry("local", None, false)];
        assert_eq!(pick_chat_model(&m, true).as_deref(), Some("local"));
        assert_eq!(pick_chat_model(&m[..1], true), None);
    }
}
