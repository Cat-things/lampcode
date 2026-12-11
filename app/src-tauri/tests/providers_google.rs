//! Gemini (Interactions API) and Vertex AI adapters against a local mock
//! server: real HTTP, real streaming, real RS256 signing with a throwaway key.

mod support;

use age::secrecy::SecretString;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::KeyPair as _;
use base64::Engine;
use futures_util::StreamExt;
use lampcode_lib::providers::adapters::{self, Endpoint};
use lampcode_lib::providers::preset::{Preset, parse_preset};
use lampcode_lib::providers::{ChatEvent, ChatMessage, ChatRequest, Provider, ProviderError, ToolSpec};
use lampcode_lib::security::net::{Allowlist, GuardedClient};
use serde_json::{Value, json};
use std::sync::Arc;
use support::mock_server::{MockServer, Reply};
use tokio_util::sync::CancellationToken;

fn fake_api_key() -> String {
    ["AI", "za", &"Sy9f8e7d6c".repeat(4)].concat()
}

fn preset(protocol: &str) -> Preset {
    parse_preset(
        "mock.json",
        &format!(
            r#"{{"id":"mock","name":"Mock","icon":"x","protocol":"{protocol}","base_url":"http://127.0.0.1:1",
            "docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"Local"}}"#
        ),
    )
    .unwrap()
}

fn endpoint(server: &MockServer, protocol: &str, path: &str, secret: String) -> Endpoint {
    let list = Allowlist::new();
    list.allow("127.0.0.1", "test mock");
    Endpoint {
        preset: Arc::new(preset(protocol)),
        base_url: server.base(path),
        key: Some(Arc::new(SecretString::from(secret))),
        client: GuardedClient::new(list),
    }
}

fn req() -> ChatRequest {
    ChatRequest {
        model: "gemini-test".into(),
        system: Some("be brief".into()),
        messages: vec![ChatMessage::user("hi")],
        tools: vec![ToolSpec {
            name: "ls".into(),
            description: "list files".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}),
        }],
        ..Default::default()
    }
}

async fn collect(p: &dyn Provider, r: ChatRequest) -> Result<Vec<ChatEvent>, ProviderError> {
    let mut s = p.chat_stream(r, CancellationToken::new()).await?;
    let mut out = Vec::new();
    while let Some(e) = s.next().await {
        out.push(e?);
    }
    Ok(out)
}

fn text(evs: &[ChatEvent]) -> String {
    evs.iter()
        .filter_map(|e| match e {
            ChatEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn args(evs: &[ChatEvent]) -> String {
    evs.iter()
        .filter_map(|e| match e {
            ChatEvent::ToolCallDelta { args_delta, .. } => Some(args_delta.as_str()),
            _ => None,
        })
        .collect()
}

/// A named SSE event, the way the Interactions API sends them.
fn named(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

fn stream(chunks: Vec<String>) -> Reply {
    Reply::Stream {
        content_type: "text/event-stream",
        chunks,
        delay_ms: 0,
        headers: vec![],
    }
}

// ---------------------------------------------------------------- Gemini

#[tokio::test]
async fn gemini_streams_text_thoughts_and_usage() {
    let server = MockServer::start().await;
    let ep = endpoint(&server, "gemini", "/v1beta", fake_api_key());
    server.push(stream(vec![
        named(
            "interaction.created",
            json!({"event_type":"interaction.created","interaction":{"id":"v1_a","status":"in_progress"}}),
        ),
        named(
            "step.start",
            json!({"event_type":"step.start","index":0,"step":{"type":"thought"}}),
        ),
        named(
            "step.delta",
            json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"Thinking"}}}),
        ),
        named(
            "step.delta",
            json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":"c2ln"}}),
        ),
        named("step.stop", json!({"event_type":"step.stop","index":0})),
        named(
            "step.start",
            json!({"event_type":"step.start","index":1,"step":{"type":"model_output"}}),
        ),
        named(
            "step.delta",
            json!({"event_type":"step.delta","index":1,"delta":{"type":"text","text":"Hel"}}),
        ),
        named(
            "step.delta",
            json!({"event_type":"step.delta","index":1,"delta":{"type":"text","text":"lo"}}),
        ),
        named("step.stop", json!({"event_type":"step.stop","index":1})),
        named(
            "interaction.completed",
            json!({"event_type":"interaction.completed","interaction":{"id":"v1_a","status":"completed",
                "usage":{"total_input_tokens":7,"total_output_tokens":12,"total_thought_tokens":3,"total_cached_tokens":2}}}),
        ),
        "event: done\ndata: [DONE]\n\n".into(),
    ]));
    let p = adapters::build(ep).unwrap();
    let evs = collect(p.as_ref(), req()).await.unwrap();
    assert_eq!(text(&evs), "Hello");
    assert!(evs.contains(&ChatEvent::ReasoningDelta("Thinking".into())));
    assert!(
        evs.iter()
            .any(|e| matches!(e, ChatEvent::Usage(u) if u.input == 7 && u.output == 15 && u.cached == 2))
    );
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "stop".into()
        })
    );
    assert_eq!(evs.iter().filter(|e| matches!(e, ChatEvent::Done { .. })).count(), 1);

    let seen = &server.seen()[0];
    assert_eq!(seen.path, "/v1beta/interactions?alt=sse");
    assert_eq!(seen.headers["x-goog-api-key"].to_str().unwrap(), fake_api_key());
    assert!(
        seen.headers.get("authorization").is_none(),
        "key goes in the header, not Bearer"
    );
    assert!(seen.headers.get("api-revision").is_some());
    assert_eq!(seen.body["model"], "gemini-test");
    assert_eq!(seen.body["stream"], true);
    assert_eq!(seen.body["store"], false, "history stays local");
    assert_eq!(seen.body["system_instruction"], "be brief");
    assert_eq!(seen.body["input"][0]["type"], "user_input");
    assert_eq!(seen.body["tools"][0]["type"], "function");
    assert_eq!(seen.body["tools"][0]["name"], "ls");
}

#[tokio::test]
async fn gemini_streams_a_tool_call_with_arguments() {
    let server = MockServer::start().await;
    let ep = endpoint(&server, "gemini", "/v1beta", fake_api_key());
    server.push(stream(vec![
        named(
            "step.start",
            json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"call_abc","name":"ls","arguments":{}}}),
        ),
        named(
            "step.delta",
            json!({"event_type":"step.delta","index":0,"delta":{"type":"arguments_delta","arguments":"{\"path\": \"s"}}),
        ),
        named(
            "step.delta",
            json!({"event_type":"step.delta","index":0,"delta":{"type":"arguments_delta","arguments":"rc\"}"}}),
        ),
        named("step.stop", json!({"event_type":"step.stop","index":0})),
        named(
            "interaction.completed",
            json!({"event_type":"interaction.completed","interaction":{"status":"requires_action","usage":{"total_input_tokens":4,"total_output_tokens":5}}}),
        ),
    ]));
    let p = adapters::build(ep).unwrap();
    let evs = collect(p.as_ref(), req()).await.unwrap();
    assert!(evs.iter().any(|e| matches!(e,
        ChatEvent::ToolCallDelta { index: 0, id: Some(id), name: Some(n), .. } if id == "call_abc" && n == "ls")));
    assert_eq!(args(&evs), r#"{"path": "src"}"#);
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "tool_calls".into()
        })
    );
}

#[tokio::test]
async fn gemini_lists_generate_models_across_pages() {
    let server = MockServer::start().await;
    let ep = endpoint(&server, "gemini", "/v1beta", fake_api_key());
    server.push(Reply::json(json!({
        "models":[
            {"name":"models/gemini-a","displayName":"Gemini A","inputTokenLimit":1000,"supportedGenerationMethods":["generateContent"]},
            {"name":"models/embed-b","displayName":"Embed","supportedGenerationMethods":["embedContent"]}
        ],
        "nextPageToken":"p2"
    })));
    server.push(Reply::json(json!({
        "models":[{"name":"models/gemini-c","supportedGenerationMethods":["generateContent","countTokens"]}]
    })));
    let models = adapters::build(ep).unwrap().list_models().await.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gemini-a", "gemini-c"]);
    assert_eq!(models[0].name.as_deref(), Some("Gemini A"));
    assert_eq!(models[0].context, Some(1000));
    let seen = server.seen();
    assert!(seen[0].path.starts_with("/v1beta/models?"));
    assert!(seen[1].path.contains("pageToken=p2"));
    assert_eq!(seen[0].headers["x-goog-api-key"].to_str().unwrap(), fake_api_key());
}

// ---------------------------------------------------------------- Vertex

struct TestKey {
    pem: String,
    public_der: Vec<u8>,
}

fn throwaway_key() -> TestKey {
    let kp = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&kp).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let body: Vec<&str> = b64
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    TestKey {
        pem: format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            body.join("\n")
        ),
        public_der: kp.public_key().as_ref().to_vec(),
    }
}

fn sa_json(key: &TestKey, token_uri: &str) -> String {
    json!({
        "type": "service_account",
        "project_id": "demo-proj",
        "private_key": key.pem,
        "client_email": "bot@demo-proj.iam.gserviceaccount.com",
        "token_uri": token_uri,
    })
    .to_string()
}

fn token_reply(token: &str) -> Reply {
    Reply::json(json!({"access_token": token, "expires_in": 3600, "token_type": "Bearer"}))
}

fn vertex_text_reply() -> Reply {
    Reply::sse(&[
        r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"Hel"}]}}]}"#,
        r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"lo"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":6,"candidatesTokenCount":4,"thoughtsTokenCount":1,"cachedContentTokenCount":2}}"#,
    ])
}

fn form_field(raw: &str, name: &str) -> String {
    url::form_urlencoded::parse(raw.as_bytes())
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

const VERTEX_BASE: &str = "/v1/projects/demo-proj/locations/us-central1";

fn vertex(server: &MockServer, key: &TestKey) -> Endpoint {
    endpoint(server, "vertex", VERTEX_BASE, sa_json(key, &server.base("/token")))
}

#[tokio::test]
async fn vertex_exchanges_a_signed_jwt_and_streams_text() {
    let server = MockServer::start().await;
    let key = throwaway_key();
    server.push(token_reply("tok-one"));
    server.push(vertex_text_reply());
    let p = adapters::build(vertex(&server, &key)).unwrap();
    let evs = collect(p.as_ref(), req()).await.unwrap();
    assert_eq!(text(&evs), "Hello");
    assert!(
        evs.iter()
            .any(|e| matches!(e, ChatEvent::Usage(u) if u.input == 6 && u.output == 5 && u.cached == 2))
    );
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "stop".into()
        })
    );

    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    // Token request: form-encoded JWT bearer grant, signed with the SA key.
    assert_eq!(seen[0].path, "/token");
    let raw = &seen[0].raw_body;
    assert_eq!(
        form_field(raw, "grant_type"),
        "urn:ietf:params:oauth:grant-type:jwt-bearer"
    );
    let jwt = form_field(raw, "assertion");
    let mut v = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
    v.set_audience(&[server.base("/token")]);
    v.set_required_spec_claims(&["exp", "aud", "iss"]);
    let claims = jsonwebtoken::decode::<Value>(&jwt, &jsonwebtoken::DecodingKey::from_rsa_der(&key.public_der), &v)
        .expect("signature verifies with the public half")
        .claims;
    assert_eq!(claims["iss"], "bot@demo-proj.iam.gserviceaccount.com");
    assert_eq!(claims["scope"], "https://www.googleapis.com/auth/cloud-platform");
    assert!(claims["exp"].as_i64().unwrap() > claims["iat"].as_i64().unwrap());
    // Chat request: bearer token, documented path, generateContent body.
    assert_eq!(
        seen[1].path,
        format!("{VERTEX_BASE}/publishers/google/models/gemini-test:streamGenerateContent?alt=sse")
    );
    assert_eq!(seen[1].headers["authorization"].to_str().unwrap(), "Bearer tok-one");
    assert_eq!(seen[1].body["contents"][0]["role"], "user");
    assert_eq!(seen[1].body["systemInstruction"]["parts"][0]["text"], "be brief");
    assert_eq!(seen[1].body["tools"][0]["functionDeclarations"][0]["name"], "ls");
}

#[tokio::test]
async fn vertex_streams_a_tool_call() {
    let server = MockServer::start().await;
    let key = throwaway_key();
    server.push(token_reply("tok-two"));
    server.push(Reply::sse(&[
        r#"{"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"ls","args":{"path":"src"}},"thoughtSignature":"c2ln"}]},"finishReason":"STOP"}]}"#,
    ]));
    let p = adapters::build(vertex(&server, &key)).unwrap();
    let evs = collect(p.as_ref(), req()).await.unwrap();
    assert!(evs.iter().any(|e| matches!(e,
        ChatEvent::ToolCallDelta { index: 0, id: Some(_), name: Some(n), .. } if n == "ls")));
    let parsed: Value = serde_json::from_str(&args(&evs)).unwrap();
    assert_eq!(parsed, json!({"path":"src"}));
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "tool_calls".into()
        })
    );
    // The signature rides in the call id and goes back on the next turn.
    let id = evs
        .iter()
        .find_map(|e| match e {
            ChatEvent::ToolCallDelta { id: Some(id), .. } => Some(id.clone()),
            _ => None,
        })
        .unwrap();
    server.push(vertex_text_reply());
    let mut next = req();
    next.messages.push(ChatMessage {
        tool_calls: vec![lampcode_lib::providers::ToolCall {
            id: id.clone(),
            name: "ls".into(),
            arguments: r#"{"path":"src"}"#.into(),
        }],
        ..ChatMessage::assistant("")
    });
    next.messages.push(ChatMessage::tool_result(&id, "a.rs"));
    collect(p.as_ref(), next).await.unwrap();
    let body = &server.seen()[2].body;
    assert_eq!(body["contents"][1]["parts"][0]["functionCall"]["name"], "ls");
    assert_eq!(body["contents"][1]["parts"][0]["thoughtSignature"], "c2ln");
    assert_eq!(body["contents"][2]["parts"][0]["functionResponse"]["name"], "ls");
}

#[tokio::test]
async fn vertex_reuses_the_token_for_a_second_request() {
    let server = MockServer::start().await;
    let key = throwaway_key();
    server.push(token_reply("tok-cached"));
    server.push(vertex_text_reply());
    server.push(vertex_text_reply());
    let ep = vertex(&server, &key);
    // A fresh adapter per request, like Hub::provider does.
    collect(adapters::build(ep.clone()).unwrap().as_ref(), req())
        .await
        .unwrap();
    collect(adapters::build(ep).unwrap().as_ref(), req()).await.unwrap();
    let seen = server.seen();
    let token_calls = seen.iter().filter(|r| r.path == "/token").count();
    assert_eq!(token_calls, 1, "second request must reuse the cached token");
    assert_eq!(seen[2].headers["authorization"].to_str().unwrap(), "Bearer tok-cached");
}

#[tokio::test]
async fn vertex_concurrent_requests_mint_one_token() {
    let server = MockServer::start().await;
    let key = throwaway_key();
    server.push(token_reply("tok-shared"));
    for _ in 0..4 {
        server.push(vertex_text_reply());
    }
    let ep = vertex(&server, &key);
    let runs = (0..4).map(|_| {
        let ep = ep.clone();
        async move { collect(adapters::build(ep).unwrap().as_ref(), req()).await }
    });
    for r in futures_util::future::join_all(runs).await {
        r.unwrap();
    }
    let token_calls = server.seen().iter().filter(|r| r.path == "/token").count();
    assert_eq!(token_calls, 1, "no stampede on the token endpoint");
}

#[tokio::test]
async fn vertex_token_errors_never_echo_secrets() {
    let server = MockServer::start().await;
    let key = throwaway_key();
    server.push(Reply::Status {
        status: 400,
        headers: vec![],
        body: r#"{"error":"invalid_grant","error_description":"Invalid JWT Signature."}"#.into(),
    });
    let p = adapters::build(vertex(&server, &key)).unwrap();
    let err = collect(p.as_ref(), req()).await.unwrap_err();
    assert!(matches!(err, ProviderError::Auth(_)), "{err:?}");
    let shown = err.display_redacted();
    assert!(shown.contains("invalid_grant"), "{shown}");
    let jwt = form_field(&server.seen()[0].raw_body, "assertion");
    assert!(!shown.contains(&jwt));
    assert!(!shown.contains("BEGIN PRIVATE KEY"));
}

#[tokio::test]
async fn vertex_refuses_a_token_host_that_is_not_allowlisted() {
    let server = MockServer::start().await;
    let key = throwaway_key();
    let list = Allowlist::new();
    list.allow("127.0.0.1", "test mock");
    let ep = Endpoint {
        preset: Arc::new(preset("vertex")),
        base_url: server.base(VERTEX_BASE),
        key: Some(Arc::new(SecretString::from(sa_json(
            &key,
            "https://evil.example.com/token",
        )))),
        client: GuardedClient::new(list),
    };
    let err = collect(adapters::build(ep).unwrap().as_ref(), req()).await.unwrap_err();
    assert_eq!(err, ProviderError::Blocked("evil.example.com".into()));
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn vertex_needs_a_valid_service_account_json() {
    let server = MockServer::start().await;
    let ep = endpoint(&server, "vertex", VERTEX_BASE, "not json".into());
    let err = adapters::build(ep).err().expect("bad credentials are rejected");
    assert!(err.display_redacted().contains("not valid JSON"), "{err}");
}

#[tokio::test]
async fn vertex_names_results_from_their_own_turn_when_ids_repeat() {
    let server = MockServer::start().await;
    let key = throwaway_key();
    server.push(token_reply("tok-turns"));
    server.push(vertex_text_reply());
    let call = |name: &str| lampcode_lib::providers::ToolCall {
        id: "call_0".into(),
        name: name.into(),
        arguments: "{}".into(),
    };
    let mut r = req();
    r.messages = vec![
        ChatMessage::user("one"),
        ChatMessage {
            tool_calls: vec![call("ls")],
            ..ChatMessage::assistant("")
        },
        ChatMessage::tool_result("call_0", "a.rs"),
        ChatMessage::assistant("done"),
        ChatMessage::user("two"),
        ChatMessage {
            tool_calls: vec![call("read_file")],
            ..ChatMessage::assistant("")
        },
        ChatMessage::tool_result("call_0", "contents"),
    ];
    let p = adapters::build(vertex(&server, &key)).unwrap();
    collect(p.as_ref(), r).await.unwrap();
    let contents = &server.seen()[1].body["contents"];
    let names: Vec<&str> = contents
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["parts"][0]["functionResponse"]["name"].as_str())
        .collect();
    assert_eq!(names, ["ls", "read_file"]);
}
