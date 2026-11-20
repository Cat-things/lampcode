//! The custom provider wizard against a mock server: protocol detection, model listing, the
//! test chat, and the guarantees around the key and the allowlist.

mod support;

use age::secrecy::ExposeSecret;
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

#[tokio::test]
async fn wizard_detects_openai_mock() {
    let server = MockServer::start().await;
    server.push(Reply::json(
        serde_json::json!({"object":"list","data":[{"id":"model-a"},{"id":"model-b"}]}),
    ));
    let probe = wizard::probe(&input(&server, None)).await.unwrap();
    assert_eq!(probe.protocol, Protocol::OpenaiChat);
    assert_eq!(probe.base_url, server.base("/v1"));
    assert_eq!(probe.host, "127.0.0.1");
    assert!(!probe.plain_http, "this machine is not a plain http remote");
    let ids: Vec<_> = probe.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["model-a", "model-b"]);
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/models");
    assert_eq!(seen[0].headers["authorization"], format!("Bearer {KEY}"));
}

#[tokio::test]
async fn wizard_falls_back_to_models_without_the_v1_prefix() {
    let server = MockServer::start().await;
    server.push(status(404, r#"{"error":"not found"}"#));
    server.push(Reply::json(serde_json::json!({"data":[{"id":"only"}]})));
    let probe = wizard::probe(&input(&server, None)).await.unwrap();
    assert_eq!(probe.protocol, Protocol::OpenaiChat);
    assert_eq!(probe.base_url, server.base(""));
    let paths: Vec<_> = server.seen().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["/v1/models", "/models"]);
}

#[tokio::test]
async fn wizard_detects_anthropic_mock() {
    let server = MockServer::start().await;
    // The two OpenAI-format probes are refused, the Anthropic-format call works.
    server.push(status(
        401,
        r#"{"type":"error","error":{"type":"authentication_error","message":"x-api-key header is required"}}"#,
    ));
    server.push(status(404, r#"{"error":"not found"}"#));
    server.push(Reply::json(
        serde_json::json!({"data":[{"id":"claude-mock","display_name":"Claude Mock","type":"model"}],"has_more":false}),
    ));
    let probe = wizard::probe(&input(&server, None)).await.unwrap();
    assert_eq!(probe.protocol, Protocol::Anthropic);
    assert_eq!(probe.base_url, server.base(""), "the adapter appends v1/ itself");
    assert_eq!(probe.models.len(), 1);
    assert_eq!(probe.models[0].id, "claude-mock");
    let seen = server.seen();
    assert_eq!(seen.len(), 3);
    assert!(seen[2].path.starts_with("/v1/models"), "{}", seen[2].path);
    assert_eq!(seen[2].headers["x-api-key"], KEY);
    assert!(seen[2].headers.contains_key("anthropic-version"));
}

#[tokio::test]
async fn wizard_reports_a_clear_redacted_error_when_neither_protocol_works() {
    let server = MockServer::start().await;
    let echo = format!(
        r#"{{"error":"bad credentials {KEY} and sk-proj-{}"}}"#,
        "A1b2C3d4".repeat(6)
    );
    server.push(status(401, &echo));
    server.push(status(404, &echo));
    server.push(status(401, &echo));
    let err = wizard::probe(&input(&server, None)).await.unwrap_err();
    assert!(err.contains("OpenAI") && err.contains("Anthropic"), "{err}");
    assert!(err.contains("Could not"), "{err}");
    assert!(!err.contains(KEY), "the key must not appear in the error: {err}");
    assert!(!err.contains("A1b2C3d4A1b2C3d4"), "key-shaped text is redacted: {err}");
}

#[tokio::test]
async fn an_explicit_protocol_probes_only_that_format() {
    let server = MockServer::start().await;
    server.push(Reply::json(serde_json::json!({"data":[{"id":"c"}]})));
    let probe = wizard::probe(&input(&server, Some(Protocol::Anthropic))).await.unwrap();
    assert_eq!(probe.protocol, Protocol::Anthropic);
    assert_eq!(server.seen().len(), 1);

    let server = MockServer::start().await;
    server.push(status(401, "{}"));
    server.push(status(401, "{}"));
    assert!(
        wizard::probe(&input(&server, Some(Protocol::OpenaiChat)))
            .await
            .is_err()
    );
    assert_eq!(
        server.seen().len(),
        2,
        "no Anthropic call after an explicit OpenAI choice"
    );
}

#[tokio::test]
async fn a_json_page_that_is_not_a_model_list_is_not_detected() {
    let server = MockServer::start().await;
    for _ in 0..3 {
        server.push(Reply::json(serde_json::json!({"hello":"world"})));
    }
    assert!(wizard::probe(&input(&server, None)).await.is_err());
}

#[tokio::test]
async fn the_probe_refuses_unsafe_addresses_without_sending_anything() {
    for bad in ["http://example.com", "http://169.254.169.254", "ftp://10.0.0.1", ""] {
        let err = wizard::probe(&WizardInput {
            base_url: bad.into(),
            key: Some(KEY.into()),
            protocol: None,
        })
        .await
        .unwrap_err();
        assert!(!err.is_empty() && !err.contains(KEY), "{bad}: {err}");
    }
}

#[tokio::test]
async fn the_test_chat_streams_a_short_reply() {
    let server = MockServer::start().await;
    server.push(Reply::sse(&[
        r#"{"choices":[{"delta":{"content":"Hello "}}]}"#,
        r#"{"choices":[{"delta":{"content":"there"},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ]));
    let mut deltas = Vec::new();
    let reply = wizard::test_chat(
        &WizardChatInput {
            base_url: server.base("/v1"),
            key: Some(KEY.into()),
            protocol: Protocol::OpenaiChat,
            model: "model-a".into(),
        },
        |d| deltas.push(d.to_string()),
    )
    .await
    .unwrap();
    assert_eq!(reply, "Hello there");
    assert_eq!(deltas, ["Hello ", "there"]);
    let body = &server.seen()[0].body;
    assert_eq!(body["model"], "model-a");
    assert!(body["max_tokens"].as_u64().unwrap() <= 64, "{body}");
}

#[tokio::test]
async fn a_failed_test_chat_has_a_redacted_error() {
    let server = MockServer::start().await;
    server.push(status(401, &format!(r#"{{"error":"invalid key {KEY}"}}"#)));
    let err = wizard::test_chat(
        &WizardChatInput {
            base_url: server.base("/v1"),
            key: Some(KEY.into()),
            protocol: Protocol::OpenaiChat,
            model: "m".into(),
        },
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(!err.contains(KEY), "{err}");
    assert!(err.contains("rejected the key"), "{err}");
}

struct World {
    _dir: tempfile::TempDir,
    user: std::path::PathBuf,
    hub: Hub,
    keys: lampcode_lib::security::keys::KeyStore,
    optin: BTreeMap<String, String>,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("providers");
    let reg = PresetRegistry::load(&source_builtin_dir(), Some(&user)).unwrap();
    World {
        _dir: dir,
        user,
        hub: Hub::new(reg, Catalog::new(Snapshot::default()), Allowlist::new()),
        keys: memory_store(),
        optin: BTreeMap::new(),
    }
}

fn save_input(base_url: &str, protocol: Protocol, key: Option<&str>, name: Option<&str>) -> WizardSaveInput {
    WizardSaveInput {
        base_url: base_url.into(),
        key: key.map(String::from),
        protocol,
        name: name.map(String::from),
    }
}

#[test]
fn saving_stores_the_key_only_in_the_key_store_and_consents_to_exactly_that_host() {
    let mut w = world();
    assert!(!w.hub.client().allowlist().is_allowed("llm.example.com"));
    let saved = wizard::save(
        &w.hub,
        &w.keys,
        &source_builtin_dir(),
        &w.user,
        save_input(
            "https://llm.example.com/v1",
            Protocol::OpenaiChat,
            Some(KEY),
            Some("My LLM"),
        ),
        &mut w.optin,
    )
    .unwrap();
    assert_eq!(saved.name, "My LLM");
    assert_eq!(saved.base_url, "https://llm.example.com/v1");
    assert_eq!(w.keys.get(&saved.id).unwrap().unwrap().expose_secret(), KEY);
    assert_eq!(w.optin.len(), 1);
    assert_eq!(w.optin.get(&saved.id).map(String::as_str), Some("llm.example.com"));
    for entry in std::fs::read_dir(&w.user).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!text.contains(KEY), "pack file must not hold the key");
        assert!(text.contains("My LLM"));
    }
    assert!(!serde_json::to_string(&w.optin).unwrap().contains(KEY));
    assert!(!serde_json::to_string(&saved).unwrap().contains(KEY));
    let views = serde_json::to_string(&w.hub.views(&w.keys, &[])).unwrap();
    assert!(!views.contains(KEY));

    // The allowlist only changes when the app applies the saved consent.
    w.hub.set_enabled_keyless(w.optin.clone());
    w.hub.refresh_allowlist(&w.keys, &[]);
    assert!(w.hub.client().allowlist().is_allowed("llm.example.com"));
}

#[test]
fn saving_an_anthropic_provider_keeps_the_base_without_v1() {
    let mut w = world();
    let saved = wizard::save(
        &w.hub,
        &w.keys,
        &source_builtin_dir(),
        &w.user,
        save_input("https://claude.example.com", Protocol::Anthropic, None, None),
        &mut w.optin,
    )
    .unwrap();
    assert_eq!(saved.base_url, "https://claude.example.com");
    assert!(saved.name.contains("claude.example.com"));
    let reg = PresetRegistry::load(&source_builtin_dir(), Some(&w.user)).unwrap();
    assert_eq!(reg.get(&saved.id).unwrap().protocol, Protocol::Anthropic);
    assert!(reg.warnings.is_empty(), "{:?}", reg.warnings);
}

#[test]
fn save_rejects_other_protocols_and_leaves_nothing_behind() {
    let mut w = world();
    let err = wizard::save(
        &w.hub,
        &w.keys,
        &source_builtin_dir(),
        &w.user,
        save_input("https://llm.example.com", Protocol::Bedrock, Some(KEY), None),
        &mut w.optin,
    )
    .unwrap_err();
    assert!(!err.is_empty() && !err.contains(KEY));
    assert!(w.optin.is_empty());
    assert!(!w.user.exists() || std::fs::read_dir(&w.user).unwrap().count() == 0);
}
