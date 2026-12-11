//! AWS Bedrock (Converse stream over the AWS event stream framing, SigV4) and
//! Azure OpenAI adapters against a local mock server: real HTTP, real
//! streaming, and the SigV4 signature re-computed from what the server saw.

mod support;

use age::secrecy::SecretString;
use futures_util::StreamExt;
use lampcode_lib::providers::adapters::bedrock::Bedrock;
use lampcode_lib::providers::adapters::eventstream::{HeaderValue, encode_message};
use lampcode_lib::providers::adapters::sigv4::{SignRequest, sign};
use lampcode_lib::providers::adapters::{self, Endpoint};
use lampcode_lib::providers::creds::AwsCreds;
use lampcode_lib::providers::preset::{Preset, parse_preset};
use lampcode_lib::providers::{ChatEvent, ChatMessage, ChatRequest, Provider, ProviderError, ToolCall, ToolSpec};
use lampcode_lib::security::net::{Allowlist, GuardedClient};
use serde_json::{Value, json};
use std::sync::Arc;
use support::mock_server::{MockServer, Reply};
use tokio_util::sync::CancellationToken;

fn fake_key_id() -> String {
    ["AKIA", "TESTONLY", "9F8E7D6C"].concat()
}
fn fake_secret() -> String {
    ["testonly", "/", &"Zq8x".repeat(9)].concat()
}
fn fake_token() -> String {
    ["FwoG", "TESTONLYSESSION", &"b7".repeat(12)].concat()
}

fn aws_key(with_token: bool) -> String {
    let mut v = json!({"access_key_id": fake_key_id(), "secret_access_key": fake_secret()});
    if with_token {
        v["session_token"] = fake_token().into();
    }
    v.to_string()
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
        model: "anthropic.claude-test-v1:0".into(),
        system: Some("be brief".into()),
        messages: vec![ChatMessage::user("hi")],
        tools: vec![ToolSpec {
            name: "ls".into(),
            description: "list files".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}),
        }],
        max_tokens: Some(256),
        temperature: Some(0.2),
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

// --------------------------------------------------------------- Bedrock

fn frame(kind: &str, payload: Value) -> Vec<u8> {
    encode_message(
        &[
            (":message-type", HeaderValue::Str("event".into())),
            (":event-type", HeaderValue::Str(kind.into())),
            (":content-type", HeaderValue::Str("application/json".into())),
        ],
        payload.to_string().as_bytes(),
    )
}

fn exception(kind: &str, message: &str) -> Vec<u8> {
    encode_message(
        &[
            (":message-type", HeaderValue::Str("exception".into())),
            (":exception-type", HeaderValue::Str(kind.into())),
            (":content-type", HeaderValue::Str("application/json".into())),
        ],
        json!({ "message": message }).to_string().as_bytes(),
    )
}

/// Serve the frames in small odd-sized chunks so frames are split mid-field.
fn bytes_reply(frames: Vec<Vec<u8>>) -> Reply {
    let all: Vec<u8> = frames.concat();
    Reply::Bytes {
        content_type: "application/vnd.amazon.eventstream",
        chunks: all.chunks(13).map(<[u8]>::to_vec).collect(),
        delay_ms: 0,
    }
}

fn bedrock(server: &MockServer, token: bool) -> Bedrock {
    Bedrock::with_region(endpoint(server, "bedrock", "", aws_key(token)), "us-east-1").unwrap()
}

#[tokio::test]
async fn bedrock_streams_text_and_usage_with_a_valid_signature() {
    let server = MockServer::start().await;
    server.push(bytes_reply(vec![
        frame("messageStart", json!({"role":"assistant"})),
        frame(
            "contentBlockDelta",
            json!({"contentBlockIndex":0,"delta":{"text":"Hel"}}),
        ),
        frame("contentBlockDelta", json!({"contentBlockIndex":0,"delta":{"text":"lo"}})),
        frame("contentBlockStop", json!({"contentBlockIndex":0})),
        frame("messageStop", json!({"stopReason":"end_turn"})),
        frame(
            "metadata",
            json!({"usage":{"inputTokens":7,"outputTokens":3,"totalTokens":10,"cacheReadInputTokens":2},"metrics":{"latencyMs":5}}),
        ),
    ]));
    let evs = collect(&bedrock(&server, true), req()).await.unwrap();
    assert_eq!(text(&evs), "Hello");
    assert!(
        evs.iter()
            .any(|e| matches!(e, ChatEvent::Usage(u) if u.input == 7 && u.output == 3 && u.cached == 2))
    );
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "stop".into()
        })
    );
    assert_eq!(evs.iter().filter(|e| matches!(e, ChatEvent::Done { .. })).count(), 1);

    let seen = &server.seen()[0];
    // The model id is one path segment: ':' is percent-encoded.
    assert_eq!(seen.path, "/model/anthropic.claude-test-v1%3A0/converse-stream");
    assert_eq!(seen.body["system"][0]["text"], "be brief");
    assert_eq!(seen.body["messages"][0]["role"], "user");
    assert_eq!(seen.body["messages"][0]["content"][0]["text"], "hi");
    assert_eq!(seen.body["inferenceConfig"]["maxTokens"], 256);
    assert_eq!(
        seen.body["toolConfig"]["tools"][0]["toolSpec"]["inputSchema"]["json"]["type"],
        "object"
    );
    assert!(seen.headers.get("authorization").is_some());
    assert_eq!(
        seen.headers["x-amz-security-token"].to_str().unwrap(),
        fake_token(),
        "session token is sent"
    );

    // Re-compute the signature from what the server saw: it must match.
    let amz_date = seen.headers["x-amz-date"].to_str().unwrap();
    let time = chrono::NaiveDateTime::parse_from_str(amz_date, "%Y%m%dT%H%M%SZ")
        .unwrap()
        .and_utc();
    let creds = AwsCreds::parse(&aws_key(true)).unwrap();
    let headers = vec![
        ("content-type".to_string(), "application/json".to_string()),
        ("host".to_string(), seen.headers["host"].to_str().unwrap().to_string()),
    ];
    let expected = sign(&SignRequest {
        creds: &creds,
        region: "us-east-1",
        service: "bedrock",
        method: "POST",
        path: "/model/anthropic.claude-test-v1%3A0/converse-stream",
        query: "",
        headers: &headers,
        body: seen.raw_body.as_bytes(),
        time,
        content_sha256_header: false,
    });
    assert_eq!(seen.headers["authorization"].to_str().unwrap(), expected.authorization);
    assert!(
        expected
            .authorization
            .contains(&format!("Credential={}/", fake_key_id()))
    );
    assert!(expected.authorization.contains("/us-east-1/bedrock/aws4_request"));
}

#[tokio::test]
async fn bedrock_streams_a_tool_call_with_arguments() {
    let server = MockServer::start().await;
    server.push(bytes_reply(vec![
        frame("messageStart", json!({"role":"assistant"})),
        frame(
            "contentBlockStart",
            json!({"contentBlockIndex":1,"start":{"toolUse":{"toolUseId":"tooluse_1","name":"ls"}}}),
        ),
        frame(
            "contentBlockDelta",
            json!({"contentBlockIndex":1,"delta":{"toolUse":{"input":"{\"path\": \"s"}}}),
        ),
        frame(
            "contentBlockDelta",
            json!({"contentBlockIndex":1,"delta":{"toolUse":{"input":"rc\"}"}}}),
        ),
        frame("contentBlockStop", json!({"contentBlockIndex":1})),
        frame("messageStop", json!({"stopReason":"tool_use"})),
        frame("metadata", json!({"usage":{"inputTokens":4,"outputTokens":5}})),
    ]));
    let evs = collect(&bedrock(&server, false), req()).await.unwrap();
    assert!(evs.contains(&ChatEvent::ToolCallDelta {
        index: 1,
        id: Some("tooluse_1".into()),
        name: Some("ls".into()),
        args_delta: String::new(),
    }));
    assert_eq!(args(&evs), r#"{"path": "src"}"#);
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "tool_calls".into()
        })
    );
    assert!(
        server.seen()[0].headers.get("x-amz-security-token").is_none(),
        "no token without a session"
    );
}

#[tokio::test]
async fn bedrock_sends_tool_results_in_converse_format() {
    let server = MockServer::start().await;
    server.push(bytes_reply(vec![
        frame("messageStop", json!({"stopReason":"end_turn"})),
        frame("metadata", json!({"usage":{"inputTokens":1,"outputTokens":1}})),
    ]));
    let mut r = req();
    r.messages = vec![
        ChatMessage::user("list it"),
        ChatMessage {
            tool_calls: vec![ToolCall {
                id: "tooluse_1".into(),
                name: "ls".into(),
                arguments: r#"{"path":"."}"#.into(),
            }],
            ..ChatMessage::assistant("")
        },
        ChatMessage::tool_result("tooluse_1", "a.txt"),
    ];
    collect(&bedrock(&server, false), r).await.unwrap();
    let body = &server.seen()[0].body;
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"][0]["toolUse"]["toolUseId"], "tooluse_1");
    assert_eq!(msgs[1]["content"][0]["toolUse"]["input"]["path"], ".");
    assert_eq!(msgs[2]["role"], "user");
    let tr = &msgs[2]["content"][0]["toolResult"];
    assert_eq!(tr["toolUseId"], "tooluse_1");
    assert_eq!(tr["content"][0]["text"], "a.txt");
}

#[tokio::test]
async fn bedrock_stream_exceptions_become_provider_errors() {
    let server = MockServer::start().await;
    server.push(bytes_reply(vec![
        frame(
            "contentBlockDelta",
            json!({"contentBlockIndex":0,"delta":{"text":"par"}}),
        ),
        exception("throttlingException", "Too many requests"),
    ]));
    let err = collect(&bedrock(&server, false), req()).await.unwrap_err();
    assert!(matches!(err, ProviderError::RateLimited { .. }), "{err:?}");

    server.push(bytes_reply(vec![exception("validationException", "bad input")]));
    let err = collect(&bedrock(&server, false), req()).await.unwrap_err();
    assert!(
        matches!(err, ProviderError::BadRequest(ref m) if m.contains("bad input")),
        "{err:?}"
    );
}

#[tokio::test]
async fn bedrock_corrupt_frame_and_truncated_stream_are_errors() {
    let server = MockServer::start().await;
    let mut bad = frame("contentBlockDelta", json!({"contentBlockIndex":0,"delta":{"text":"x"}}));
    let n = bad.len();
    bad[n - 6] ^= 0x01;
    server.push(bytes_reply(vec![bad]));
    let err = collect(&bedrock(&server, false), req()).await.unwrap_err();
    assert!(err.to_string().contains("checksum"), "{err}");

    let whole = frame("messageStop", json!({"stopReason":"end_turn"}));
    server.push(bytes_reply(vec![whole[..whole.len() - 2].to_vec()]));
    let err = collect(&bedrock(&server, false), req()).await.unwrap_err();
    assert!(err.to_string().contains("middle of a message"), "{err}");
}

#[tokio::test]
async fn bedrock_rejected_credentials_surface_as_auth_errors_without_the_secret() {
    let server = MockServer::start().await;
    server.push(Reply::Status {
        status: 403,
        headers: vec![],
        body: format!(
            "The security token included in the request is invalid {}",
            fake_secret()
        ),
    });
    let err = collect(&bedrock(&server, false), req()).await.unwrap_err();
    assert!(matches!(err, ProviderError::Auth(_)), "{err:?}");
    assert!(!err.display_redacted().contains(&fake_secret()));
}

#[tokio::test]
async fn bedrock_lists_on_demand_text_models_that_can_stream() {
    let server = MockServer::start().await;
    server.push(Reply::json(json!({"modelSummaries":[
        {"modelId":"anthropic.claude-a","modelName":"Claude A","providerName":"Anthropic",
         "outputModalities":["TEXT"],"responseStreamingSupported":true,"inferenceTypesSupported":["ON_DEMAND"]},
        {"modelId":"amazon.embed","modelName":"Embed","outputModalities":["EMBEDDING"],"responseStreamingSupported":false,
         "inferenceTypesSupported":["ON_DEMAND"]},
        {"modelId":"amazon.nostream","modelName":"NoStream","outputModalities":["TEXT"],"responseStreamingSupported":false,
         "inferenceTypesSupported":["ON_DEMAND"]},
        {"modelId":"meta.provisioned","modelName":"Provisioned","outputModalities":["TEXT"],
         "responseStreamingSupported":true,"inferenceTypesSupported":["PROVISIONED"]},
        {"modelId":"meta.untyped","modelName":"Untyped","outputModalities":["TEXT"],"responseStreamingSupported":true}
    ]})));
    let models = bedrock(&server, false).list_models().await.unwrap();
    assert_eq!(models.len(), 1, "{models:?}");
    assert_eq!(models[0].id, "anthropic.claude-a");
    assert_eq!(models[0].name.as_deref(), Some("Claude A"));
    assert_eq!(models[0].output_modalities, Some(vec!["text".to_string()]));
    let seen = &server.seen()[0];
    assert!(
        seen.path.starts_with("/foundation-models?byOutputModality=TEXT"),
        "{}",
        seen.path
    );
    let auth = seen.headers["authorization"].to_str().unwrap();
    assert!(auth.contains("/us-east-1/bedrock/aws4_request"), "{auth}");
}

#[tokio::test]
async fn bedrock_region_comes_from_the_base_url_host() {
    let server = MockServer::start().await;
    let mut ep = endpoint(&server, "bedrock", "", aws_key(false));
    ep.base_url = "https://bedrock-runtime.eu-central-1.amazonaws.com".into();
    assert!(adapters::build(ep.clone()).is_ok());
    ep.base_url = "https://example.com".into();
    let err = adapters::build(ep).err().expect("no region");
    assert!(err.to_string().contains("region"), "{err}");
}

#[tokio::test]
async fn bedrock_rejects_a_key_that_is_not_aws_credentials() {
    let server = MockServer::start().await;
    let mut ep = endpoint(&server, "bedrock", "", "not-json-secret-value".into());
    ep.base_url = "https://bedrock-runtime.us-east-1.amazonaws.com".into();
    let err = adapters::build(ep).err().expect("bad key");
    assert!(err.to_string().contains("credentials"), "{err}");
    assert!(!err.to_string().contains("not-json-secret-value"));
}

// ----------------------------------------------------------------- Azure

fn sse_chunks(events: &[Value]) -> Reply {
    Reply::sse(
        &events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )
}

fn chunk(delta: Value, finish: Option<&str>) -> Value {
    json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
}

#[tokio::test]
async fn azure_streams_text_with_the_api_key_header_on_the_v1_surface() {
    let server = MockServer::start().await;
    let ep = endpoint(&server, "azure", "/openai/v1", fake_token());
    server.push(sse_chunks(&[
        chunk(json!({"role":"assistant","content":"Hel"}), None),
        chunk(json!({"content":"lo"}), None),
        chunk(json!({}), Some("stop")),
        json!({"choices":[],"usage":{"prompt_tokens":6,"completion_tokens":2}}),
    ]));
    let p = adapters::build(ep).unwrap();
    let evs = collect(p.as_ref(), req()).await.unwrap();
    assert_eq!(text(&evs), "Hello");
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "stop".into()
        })
    );
    let seen = &server.seen()[0];
    assert_eq!(
        seen.path, "/openai/v1/chat/completions",
        "no api-version on the v1 surface"
    );
    assert_eq!(seen.headers["api-key"].to_str().unwrap(), fake_token());
    assert!(
        seen.headers.get("authorization").is_none(),
        "key goes in api-key, not Bearer"
    );
    assert_eq!(
        seen.body["model"], "anthropic.claude-test-v1:0",
        "model is the deployment name"
    );
    assert_eq!(seen.body["stream"], true);
}

#[tokio::test]
async fn azure_streams_a_tool_call() {
    let server = MockServer::start().await;
    let ep = endpoint(&server, "azure", "/openai/v1", fake_token());
    server.push(sse_chunks(&[
        chunk(
            json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"ls","arguments":""}}]}),
            None,
        ),
        chunk(
            json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":"}}]}),
            None,
        ),
        chunk(
            json!({"tool_calls":[{"index":0,"function":{"arguments":"\"src\"}"}}]}),
            None,
        ),
        chunk(json!({}), Some("tool_calls")),
    ]));
    let p = adapters::build(ep).unwrap();
    let evs = collect(p.as_ref(), req()).await.unwrap();
    assert!(evs.contains(&ChatEvent::ToolCallDelta {
        index: 0,
        id: Some("call_1".into()),
        name: Some("ls".into()),
        args_delta: String::new(),
    }));
    assert_eq!(args(&evs), r#"{"path":"src"}"#);
    assert_eq!(
        evs.last(),
        Some(&ChatEvent::Done {
            stop_reason: "tool_calls".into()
        })
    );
}

#[tokio::test]
async fn azure_model_list_checks_the_key_but_lists_nothing_since_chat_needs_deployment_names() {
    let server = MockServer::start().await;
    let ep = endpoint(&server, "azure", "/openai/v1", fake_token());
    server.push(Reply::json(json!({"data":[{"id":"gpt-4.1-nano"}]})));
    let p = adapters::build(ep).unwrap();
    let models = p.list_models().await.unwrap();
    // `/models` lists base models, but the v1 chat body needs the user's deployment name.
    assert!(models.is_empty(), "{models:?}");
    let seen = &server.seen()[0];
    assert_eq!(seen.path, "/openai/v1/models");
    assert_eq!(seen.headers["api-key"].to_str().unwrap(), fake_token());
}

#[tokio::test]
async fn azure_without_a_key_is_a_clear_error() {
    let server = MockServer::start().await;
    let mut ep = endpoint(&server, "azure", "/openai/v1", String::new());
    ep.key = None;
    let err = adapters::build(ep).err().expect("needs a key");
    assert!(matches!(err, ProviderError::NoKey(_)), "{err:?}");
}
