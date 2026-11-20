//! The health check against mock servers: OK, auth error, rate limit, and never spending money.

mod support;

use age::secrecy::SecretString;
use lampcode_lib::providers::catalog::{Catalog, Snapshot};
use lampcode_lib::providers::health::{self, HealthResult, HealthStatus};
use lampcode_lib::providers::hub::Hub;
use lampcode_lib::providers::preset::PresetRegistry;
use lampcode_lib::security::keys::KeyStore;
use lampcode_lib::security::keys::tests_support::memory_store;
use lampcode_lib::security::net::Allowlist;
use std::collections::BTreeMap;
use std::time::Duration;
use support::mock_server::{MockServer, Reply};

const KEY: &str = "tok_secret_value_123";
const TIMEOUT: Duration = Duration::from_secs(5);

struct World {
    _dir: tempfile::TempDir,
    hub: Hub,
    keys: KeyStore,
}

/// One mock provider per `(id, server)`. Providers listed in `with_key` have a key saved.
fn world(providers: &[(&str, &MockServer)], with_key: &[&str]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("providers");
    let builtin = dir.path().join("none");
    std::fs::create_dir_all(&user).unwrap();
    for (id, server) in providers {
        let json = format!(
            r#"{{"id":"{id}","name":"Mock {id}","icon":"server","protocol":"openai_chat","base_url":"{}",
            "key_required":true,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"free_models",
            "region":"Local"}}"#,
            server.base("/v1")
        );
        std::fs::write(user.join(format!("{id}.json")), json).unwrap();
    }
    let reg = PresetRegistry::load(&builtin, Some(&user)).unwrap();
    let hub = Hub::new(reg, Catalog::new(Snapshot::default()), Allowlist::new());
    let keys = memory_store();
    for id in with_key {
        keys.set(id, SecretString::from(KEY)).unwrap();
    }
    hub.set_enabled_keyless(BTreeMap::new());
    hub.refresh_allowlist(&keys, &[]);
    World { _dir: dir, hub, keys }
}

fn models(list: serde_json::Value) -> Reply {
    Reply::json(serde_json::json!({ "data": list }))
}

fn free_model() -> serde_json::Value {
    serde_json::json!({"id":"free-m","pricing":{"prompt":"0","completion":"0"}})
}

fn paid_model() -> serde_json::Value {
    serde_json::json!({"id":"paid-m","pricing":{"prompt":"0.000003","completion":"0.000015"}})
}

fn status(code: u16, headers: Vec<(&'static str, String)>, body: &str) -> Reply {
    Reply::Status {
        status: code,
        headers,
        body: body.into(),
    }
}

fn chat_ok() -> Reply {
    Reply::Stream {
        content_type: "text/event-stream",
        chunks: vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"h\"},\"finish_reason\":\"length\"}]}\n\n".into(),
            "data: [DONE]\n\n".into(),
        ],
        delay_ms: 0,
        headers: vec![
            ("x-ratelimit-limit-requests", "100".into()),
            ("x-ratelimit-remaining-requests", "42".into()),
        ],
    }
}

async fn run(w: &World) -> Vec<HealthResult> {
    health::check_all(&w.hub, &w.keys, &[], TIMEOUT).await
}

#[tokio::test]
async fn health_ok_with_latency_free_model_and_remaining_rate_limit() {
    let server = MockServer::start().await;
    server.push(models(serde_json::json!([paid_model(), free_model()])));
    server.push(chat_ok());
    let w = world(&[("alpha", &server)], &["alpha"]);
    let r = run(&w).await;
    assert_eq!(r.len(), 1);
    let r = &r[0];
    assert_eq!(r.provider_id, "alpha");
    assert_eq!(r.status, HealthStatus::Ok, "{r:?}");
    assert_eq!(r.models, Some(2));
    assert_eq!(r.free_model.as_deref(), Some("free-m"));
    assert!(r.list_ms.is_some() && r.chat_ms.is_some());
    let rl = r.rate_limit.as_ref().expect("rate limit from the headers");
    assert_eq!((rl.requests_remaining, rl.requests_limit), (Some(42), Some(100)));
    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].path, "/v1/models");
    assert_eq!(seen[1].path, "/v1/chat/completions");
    assert_eq!(seen[1].body["model"], "free-m");
    assert_eq!(seen[1].body["max_tokens"], 1);
    // The result feeds the headroom bars.
    assert!(w.hub.ratelimits().contains_key("alpha"));
}

#[tokio::test]
async fn health_reports_an_auth_error_and_sends_no_chat() {
    let server = MockServer::start().await;
    server.push(status(401, vec![], &format!(r#"{{"error":"bad key {KEY}"}}"#)));
    let w = world(&[("alpha", &server)], &["alpha"]);
    let r = run(&w).await;
    assert_eq!(r[0].status, HealthStatus::AuthError, "{:?}", r[0]);
    assert!(!r[0].detail.contains(KEY), "{}", r[0].detail);
    assert_eq!(server.seen().len(), 1, "no chat request after the list failed");
}

#[tokio::test]
async fn health_reports_rate_limited_with_retry_after() {
    let server = MockServer::start().await;
    server.push(models(serde_json::json!([free_model()])));
    server.push(status(429, vec![("retry-after", "7".into())], "{}"));
    let w = world(&[("alpha", &server)], &["alpha"]);
    let r = run(&w).await;
    assert_eq!(r[0].status, HealthStatus::RateLimited, "{:?}", r[0]);
    assert_eq!(r[0].retry_after_secs, Some(7));
    assert!(r[0].detail.contains("7s"), "{}", r[0].detail);
}

#[tokio::test]
async fn health_never_sends_a_paid_chat() {
    let server = MockServer::start().await;
    server.push(models(serde_json::json!([paid_model(), {"id":"flagged:free","pricing":{"prompt":"0.000001","completion":"0.000002"}}])));
    let w = world(&[("alpha", &server)], &["alpha"]);
    let r = run(&w).await;
    assert_eq!(r[0].status, HealthStatus::Skipped, "{:?}", r[0]);
    assert_eq!(r[0].models, Some(2));
    assert!(r[0].free_model.is_none() && r[0].chat_ms.is_none());
    assert!(r[0].detail.to_lowercase().contains("no free model"), "{}", r[0].detail);
    assert_eq!(server.seen().len(), 1, "only the model list was requested");
}

#[tokio::test]
async fn health_only_contacts_configured_enabled_providers_in_parallel() {
    let a = MockServer::start().await;
    let b = MockServer::start().await;
    let no_key = MockServer::start().await;
    let off = MockServer::start().await;
    a.push(models(serde_json::json!([free_model()])));
    a.push(chat_ok());
    b.push(status(401, vec![], "{}"));
    let w = world(
        &[("alpha", &a), ("beta", &b), ("nokey", &no_key), ("off", &off)],
        &["alpha", "beta", "off"],
    );
    let mut r = health::check_all(&w.hub, &w.keys, &["off".to_string()], TIMEOUT).await;
    r.sort_by(|x, y| x.provider_id.cmp(&y.provider_id));
    let got: Vec<_> = r.iter().map(|x| (x.provider_id.as_str(), x.status)).collect();
    assert_eq!(
        got,
        [("alpha", HealthStatus::Ok), ("beta", HealthStatus::AuthError)],
        "{r:?}"
    );
    assert!(no_key.seen().is_empty(), "a provider with no key is never probed");
    assert!(off.seen().is_empty(), "a disabled provider is never probed");
}

#[tokio::test]
async fn health_gives_up_on_a_stalled_provider() {
    let server = MockServer::start().await;
    server.push(Reply::Stall { chunks: vec![] });
    let w = world(&[("alpha", &server)], &["alpha"]);
    let started = std::time::Instant::now();
    let r = health::check_all(&w.hub, &w.keys, &[], Duration::from_millis(400)).await;
    assert_eq!(r[0].status, HealthStatus::Error, "{:?}", r[0]);
    assert!(r[0].detail.contains("timed out"), "{}", r[0].detail);
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[tokio::test]
async fn health_does_nothing_when_nothing_is_configured() {
    let server = MockServer::start().await;
    let w = world(&[("alpha", &server)], &[]);
    assert!(run(&w).await.is_empty());
    assert!(server.seen().is_empty());
}
