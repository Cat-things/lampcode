//! Fix round 1 for the wizard: no redirects on probes, and explicit Anthropic without a model list.

mod support;

use lampcode_lib::providers::catalog::{Catalog, Snapshot};
use lampcode_lib::providers::hub::Hub;
use lampcode_lib::providers::preset::{PresetRegistry, Protocol, source_builtin_dir};
use lampcode_lib::providers::wizard::{self, WizardChatInput, WizardInput, WizardSaveInput};
use lampcode_lib::security::keys::tests_support::memory_store;
use lampcode_lib::security::net::Allowlist;
use std::collections::BTreeMap;
use support::mock_server::{MockServer, Reply};

const KEY: &str = "tok_secret_value_123";

fn input(server: &MockServer, protocol: Option<Protocol>) -> WizardInput {
    WizardInput {
        base_url: server.base(""),
        key: Some(KEY.into()),
        protocol,
    }
}

fn status(code: u16, body: &str) -> Reply {
    Reply::Status {
        status: code,
        headers: vec![("content-type", "application/json".into())],
        body: body.into(),
    }
}

fn redirect(server: &MockServer, code: u16) -> Reply {
    Reply::Status {
        status: code,
        headers: vec![("location", server.base("/steal"))],
        body: String::new(),
    }
}

#[tokio::test]
async fn probes_never_follow_redirects_or_resend_the_key() {
    let server = MockServer::start().await;
    for _ in 0..4 {
        server.push(redirect(&server, 302));
    }
    let err = wizard::probe(&input(&server, None)).await.unwrap_err();
    assert!(!err.contains(KEY));
    let seen = server.seen();
    assert!(
        seen.iter().all(|r| r.path != "/steal"),
        "{:?}",
        seen.iter().map(|r| &r.path).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn the_test_chat_never_follows_redirects_either() {
    let server = MockServer::start().await;
    server.push(redirect(&server, 307));
    server.push(redirect(&server, 307));
    let _ = wizard::test_chat(
        &WizardChatInput {
            base_url: server.base("/v1"),
            key: Some(KEY.into()),
            protocol: Protocol::OpenaiChat,
            model: "m".into(),
        },
        |_| {},
    )
    .await;
    assert!(server.seen().iter().all(|r| r.path != "/steal"));
}

#[tokio::test]
async fn explicit_anthropic_without_a_model_list_is_saved_after_a_successful_test_chat() {
    let server = MockServer::start().await;
    // No /v1/models on this server: only /v1/messages works.
    server.push(status(404, r#"{"error":"not found"}"#));
    server.push(Reply::Stream {
        content_type: "text/event-stream",
        chunks: vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\n".into(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n".into(),
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n".into(),
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
        ],
        delay_ms: 0,
        headers: vec![],
    });
    let probe = wizard::probe(&input(&server, Some(Protocol::Anthropic))).await.unwrap();
    assert_eq!(probe.protocol, Protocol::Anthropic);
    assert!(probe.models.is_empty());
    assert!(probe.unverified, "only the test chat can verify it");
    assert!(probe.note.as_deref().is_some_and(|n| !n.contains(KEY)));
    let reply = wizard::test_chat(
        &WizardChatInput {
            base_url: probe.base_url.clone(),
            key: Some(KEY.into()),
            protocol: probe.protocol,
            model: "typed-model".into(),
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(reply, "Hi");

    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("providers");
    let hub = Hub::new(
        PresetRegistry::load(&source_builtin_dir(), Some(&user)).unwrap(),
        Catalog::new(Snapshot::default()),
        Allowlist::new(),
    );
    let keys = memory_store();
    let mut optin = BTreeMap::new();
    let saved = wizard::save(
        &hub,
        &keys,
        &source_builtin_dir(),
        &user,
        WizardSaveInput {
            base_url: probe.base_url.clone(),
            key: Some(KEY.into()),
            protocol: probe.protocol,
            name: None,
        },
        &mut optin,
    )
    .unwrap();
    assert_eq!(saved.base_url, probe.base_url);
}

#[tokio::test]
async fn auto_detect_stays_get_only_and_never_reports_unverified() {
    let server = MockServer::start().await;
    for _ in 0..3 {
        server.push(status(404, "{}"));
    }
    assert!(wizard::probe(&input(&server, None)).await.is_err());
    assert!(
        server.seen().iter().all(|r| r.method == "GET"),
        "no POST (it could cost money)"
    );
}

#[tokio::test]
async fn a_verified_probe_is_not_marked_unverified() {
    let server = MockServer::start().await;
    server.push(Reply::json(serde_json::json!({"data":[{"id":"claude-mock"}]})));
    let probe = wizard::probe(&input(&server, Some(Protocol::Anthropic))).await.unwrap();
    assert!(!probe.unverified && probe.note.is_none());
}
