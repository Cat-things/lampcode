//! ScoutCode preset against a local mock: key-only auth, never the desktop guest header,
//! and quota headers feeding the rate-limit info.

mod support;

use age::secrecy::SecretString;
use futures_util::StreamExt;
use lampcode_lib::providers::adapters::{self, Endpoint};
use lampcode_lib::providers::preset::parse_preset;
use lampcode_lib::providers::{ChatEvent, ChatMessage, ChatRequest};
use lampcode_lib::security::net::{Allowlist, GuardedClient};
use std::sync::Arc;
use support::mock_server::{MockServer, Reply};
use tokio_util::sync::CancellationToken;

fn fake_key() -> String {
    ["sk-", "scout-", &"1a2b3c4d".repeat(6)].concat()
}

fn endpoint(server: &MockServer) -> Endpoint {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/resources/providers/scoutcode.json");
    let raw = std::fs::read_to_string(path).expect("scoutcode preset exists");
    let preset = parse_preset("scoutcode.json", &raw).expect("scoutcode preset parses");
    let list = Allowlist::new();
    list.allow("127.0.0.1", "test mock");
    Endpoint {
        preset: Arc::new(preset),
        base_url: server.base("/v1"),
        key: Some(Arc::new(SecretString::from(fake_key()))),
        client: GuardedClient::new(list),
    }
}

fn req() -> ChatRequest {
    ChatRequest {
        model: "some-model".into(),
        messages: vec![ChatMessage::user("hi")],
        ..Default::default()
    }
}

#[tokio::test]
async fn guest_header_is_never_sent_on_chat_or_models() {
    let server = MockServer::start().await;
    server.push(Reply::sse(&[
        r#"{"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ]));
    server.push(Reply::json(serde_json::json!({"data":[{"id":"some-model"}]})));
    let p = adapters::build(endpoint(&server)).unwrap();
    let mut s = p.chat_stream(req(), CancellationToken::new()).await.unwrap();
    while let Some(e) = s.next().await {
        e.unwrap();
    }
    p.list_models().await.unwrap();

    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert_eq!(seen[1].path, "/v1/models");
    for r in &seen {
        for name in r.headers.keys() {
            let n = name.as_str();
            assert!(!n.contains("guest"), "guest header sent: {n}");
            assert!(!n.contains("desktop"), "desktop-claiming header sent: {n}");
        }
        assert_eq!(
            r.headers["authorization"].to_str().unwrap(),
            format!("Bearer {}", fake_key())
        );
        let ua = r.headers.get("user-agent").map(|v| v.to_str().unwrap().to_lowercase());
        assert!(!ua.unwrap_or_default().contains("scoutcode-desktop"));
    }
}

#[tokio::test]
async fn quota_headers_feed_rate_limit_info() {
    let server = MockServer::start().await;
    let mut reply = Reply::sse(&[
        r#"{"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ]);
    if let Reply::Stream { headers, .. } = &mut reply {
        headers.push(("x-scoutcode-free-tier", "starter".into()));
        headers.push(("x-scoutcode-free-left-today", "30".into()));
        headers.push(("x-scoutcode-free-limit-today", "100".into()));
        headers.push(("x-scoutcode-free-left-minute", "5".into()));
        headers.push(("x-scoutcode-free-limit-minute", "10".into()));
    }
    server.push(reply);
    let p = adapters::build(endpoint(&server)).unwrap();
    let mut s = p.chat_stream(req(), CancellationToken::new()).await.unwrap();
    let mut info = None;
    while let Some(e) = s.next().await {
        if let ChatEvent::RateLimit(i) = e.unwrap() {
            info = Some(i);
        }
    }
    let info = info.expect("rate limit event");
    // Today is the tighter budget (30%), so it is the one shown.
    assert_eq!(info.requests_limit, Some(100));
    assert_eq!(info.requests_remaining, Some(30));
    assert_eq!(info.headroom(), Some(0.3));
}
