//! Media adapters against a scripted mock server: request shapes, auth, polling, downloads,
//! cancel, and the host checks on links the provider sends back.

mod support;

use age::secrecy::SecretString;
use base64::Engine as _;
use lampcode_lib::media::fal::Fal;
use lampcode_lib::media::replicate::Replicate;
use lampcode_lib::media::{FileHost, MediaApi, MediaKind, MediaProvider as _, MediaRequest, Polling, build};
use lampcode_lib::providers::ProviderError;
use lampcode_lib::providers::adapters::Endpoint;
use lampcode_lib::providers::preset::parse_preset;
use lampcode_lib::security::net::{Allowlist, GuardedClient};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::mock_server::{MockServer, Reply};
use tokio_util::sync::CancellationToken;

const KEY: &str = "media-test-key-not-real";

fn png() -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend_from_slice(&[7; 32]);
    b
}

fn mp4() -> Vec<u8> {
    let mut b = b"\0\0\0\x18ftypmp42".to_vec();
    b.extend_from_slice(&[9; 64]);
    b
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn endpoint(server: &MockServer, path: &str, quirks: &str) -> Endpoint {
    let preset = parse_preset(
        "m.json",
        &format!(
            r#"{{"id":"m","name":"M","icon":"x","protocol":"openai_chat","base_url":"http://127.0.0.1:1",
            "docs_url":"https://example.com","checked":"2026-12-19","free_tier":"none","region":"US","quirks":{{{quirks}}}}}"#
        ),
    )
    .unwrap();
    let list = Allowlist::new();
    list.allow("127.0.0.1", "test");
    Endpoint {
        preset: Arc::new(preset),
        base_url: server.base(path),
        key: Some(Arc::new(SecretString::from(KEY))),
        client: GuardedClient::new(list),
    }
}

fn fast() -> Polling {
    Polling {
        every: Duration::from_millis(10),
        max: Duration::from_secs(10),
    }
}

fn req(model: &str) -> MediaRequest {
    MediaRequest {
        model: model.into(),
        prompt: "a desk lamp at night".into(),
        count: 1,
        ..Default::default()
    }
}

fn bytes(b: Vec<u8>, content_type: &'static str) -> Reply {
    Reply::Bytes {
        content_type,
        chunks: vec![b],
        delay_ms: 0,
    }
}

fn auth(r: &support::mock_server::Recorded) -> Option<String> {
    r.headers.get("authorization").map(|v| v.to_str().unwrap().to_string())
}

/// Progress lines, collected.
fn progress() -> (Arc<Mutex<Vec<String>>>, impl Fn(String) + Send + Sync) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let l = Arc::clone(&lines);
    (lines, move |s| l.lock().unwrap().push(s))
}

#[tokio::test]
async fn openai_images_send_size_and_decode_base64() {
    let s = MockServer::start().await;
    s.push(Reply::json(
        json!({"created":1,"data":[{"b64_json":b64(&png())}],"usage":{"input_tokens":5}}),
    ));
    let p = build(endpoint(&s, "/v1", ""), MediaApi::OpenaiImages, fast());
    let mut r = req("gpt-image-2.6-flare");
    r.aspect_ratio = Some("16:9".into());
    let (_, prog) = progress();
    let out = p
        .generate(MediaKind::Image, &r, &CancellationToken::new(), &prog)
        .await
        .unwrap();
    assert_eq!(out.outputs.len(), 1);
    assert_eq!(out.outputs[0].mime, "image/png");
    assert_eq!(out.cost, None, "OpenAI reports tokens, not a price");
    let seen = &s.seen()[0];
    assert_eq!(seen.path, "/v1/images/generations");
    assert_eq!(auth(seen).unwrap(), format!("Bearer {KEY}"));
    assert_eq!(seen.body["size"], "1536x1024");
    assert_eq!(seen.body["model"], "gpt-image-2.6-flare");
}

#[tokio::test]
async fn openrouter_images_report_the_charge() {
    let s = MockServer::start().await;
    s.push(Reply::json(
        json!({"created":1,"data":[{"b64_json":b64(&png()),"media_type":"image/png"}],
        "usage":{"prompt_tokens":0,"completion_tokens":10,"cost":0.04}}),
    ));
    let p = build(endpoint(&s, "/api/v1", ""), MediaApi::OpenrouterImages, fast());
    let (_, prog) = progress();
    let out = p
        .generate(
            MediaKind::Image,
            &req("bytedance-seed/seedream-4.5"),
            &CancellationToken::new(),
            &prog,
        )
        .await
        .unwrap();
    assert_eq!(out.cost, Some(0.04));
    assert_eq!(s.seen()[0].path, "/api/v1/images");
}

#[tokio::test]
async fn openrouter_video_polls_then_downloads_with_the_key() {
    let s = MockServer::start().await;
    let poll = s.base("/api/v1/videos/job-1");
    let content = s.base("/api/v1/videos/job-1/content?index=0");
    s.push(Reply::json(json!({"id":"job-1","polling_url":poll,"status":"pending"})));
    s.push(Reply::json(
        json!({"id":"job-1","polling_url":poll,"status":"in_progress","progress":40}),
    ));
    s.push(Reply::json(
        json!({"id":"job-1","polling_url":poll,"status":"completed",
        "unsigned_urls":[content],"usage":{"cost":0.25,"is_byok":false}}),
    ));
    s.push(bytes(mp4(), "video/mp4"));
    let p = build(endpoint(&s, "/api/v1", ""), MediaApi::OpenrouterVideos, fast());
    let mut r = req("google/veo-3.1");
    r.duration = Some(8);
    let (lines, prog) = progress();
    let out = p
        .generate(MediaKind::Video, &r, &CancellationToken::new(), &prog)
        .await
        .unwrap();
    assert_eq!(out.outputs[0].mime, "video/mp4");
    assert_eq!(out.cost, Some(0.25));
    let seen = s.seen();
    assert_eq!(seen[0].path, "/api/v1/videos");
    assert_eq!(seen[0].body["duration"], 8);
    assert_eq!(seen[3].path, "/api/v1/videos/job-1/content?index=0");
    assert_eq!(auth(&seen[3]).unwrap(), format!("Bearer {KEY}"));
    assert!(lines.lock().unwrap().iter().any(|l| l.contains("40%")), "{lines:?}");
}

#[tokio::test]
async fn openrouter_video_links_to_another_host_are_refused() {
    let s = MockServer::start().await;
    s.push(Reply::json(
        json!({"id":"job-1","polling_url":"https://evil.example.com/steal","status":"pending"}),
    ));
    let p = build(endpoint(&s, "/api/v1", ""), MediaApi::OpenrouterVideos, fast());
    let (_, prog) = progress();
    let err = p
        .generate(MediaKind::Video, &req("v"), &CancellationToken::new(), &prog)
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderError::Blocked(_)), "{err:?}");
    assert_eq!(s.seen().len(), 1, "the key never went to the other host");
}

#[tokio::test]
async fn meta_video_uses_duration_and_ratio_and_fetches_content() {
    let s = MockServer::start().await;
    s.push(Reply::json(
        json!({"type":"video","id":"video_abc123","status":"queued","progress":0}),
    ));
    s.push(Reply::json(json!({"id":"video_abc123","status":"in_progress"})));
    s.push(Reply::json(
        json!({"id":"video_abc123","status":"completed","progress":100}),
    ));
    s.push(bytes(mp4(), "video/mp4"));
    let p = build(endpoint(&s, "/v1", ""), MediaApi::MetaVideos, fast());
    let mut r = req("muse-video-2.0");
    r.duration = Some(6);
    r.aspect_ratio = Some("9:16".into());
    let (_, prog) = progress();
    let out = p
        .generate(MediaKind::Video, &r, &CancellationToken::new(), &prog)
        .await
        .unwrap();
    assert_eq!(out.outputs.len(), 1);
    let seen = s.seen();
    assert_eq!(
        seen[0].body,
        json!({"model":"muse-video-2.0","prompt":"a desk lamp at night","duration":6,"ratio":"9:16"})
    );
    assert_eq!(seen[1].path, "/v1/videos/video_abc123");
    assert_eq!(seen[3].path, "/v1/videos/video_abc123/content");
    assert_eq!(auth(&seen[3]).unwrap(), format!("Bearer {KEY}"));
}

#[tokio::test]
async fn meta_video_failure_is_reported() {
    let s = MockServer::start().await;
    s.push(Reply::json(json!({"id":"video_1","status":"queued"})));
    s.push(Reply::json(json!({"id":"video_1","status":"failed",
        "error":{"code":"content_policy_violation","message":"blocked by policy","retryable":false}})));
    let p = build(endpoint(&s, "/v1", ""), MediaApi::MetaVideos, fast());
    let (_, prog) = progress();
    let err = p
        .generate(
            MediaKind::Video,
            &req("muse-video-2.0"),
            &CancellationToken::new(),
            &prog,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("blocked by policy"), "{err}");
}

#[tokio::test]
async fn gemini_interactions_image_with_its_headers() {
    let s = MockServer::start().await;
    for _ in 0..2 {
        s.push(Reply::json(json!({"steps":[{"type":"model_output","content":[
            {"type":"image","mime_type":"image/png","data":b64(&png())}]}]})));
    }
    let p = build(endpoint(&s, "/v1beta", ""), MediaApi::GeminiInteractions, fast());
    let mut r = req("gemini-nano-banana-3");
    r.count = 2;
    let (_, prog) = progress();
    let out = p
        .generate(MediaKind::Image, &r, &CancellationToken::new(), &prog)
        .await
        .unwrap();
    assert_eq!(out.outputs.len(), 2, "one call per image");
    let seen = &s.seen()[0];
    assert_eq!(seen.path, "/v1beta/interactions");
    assert_eq!(seen.headers["x-goog-api-key"], KEY);
    assert!(seen.headers.get("api-revision").is_some());
    assert!(auth(seen).is_none());
    assert_eq!(seen.body["response_format"]["type"], "image");
    assert_eq!(seen.body["store"], false);
}

fn fal(s: &MockServer) -> Fal {
    Fal {
        endpoint: endpoint(s, "", r#""auth_header":"Authorization","auth_prefix":"Key ""#),
        polling: fast(),
        files: FileHost {
            scheme: "http".into(),
            domain: "127.0.0.1".into(),
        },
    }
}

fn fal_submit(s: &MockServer) -> Reply {
    Reply::json(json!({"request_id":"r1",
        "status_url":s.base("/fal-ai/flux/requests/r1/status"),
        "response_url":s.base("/fal-ai/flux/requests/r1"),
        "cancel_url":s.base("/fal-ai/flux/requests/r1/cancel"),
        "queue_position":2}))
}

#[tokio::test]
async fn fal_queue_submits_polls_and_downloads_public_files_without_the_key() {
    let s = MockServer::start().await;
    s.push(fal_submit(&s));
    s.push(Reply::json(json!({"status":"IN_QUEUE","queue_position":1})));
    s.push(Reply::json(
        json!({"status":"COMPLETED","metrics":{"inference_time":1.2}}),
    ));
    s.push(Reply::json(
        json!({"images":[{"url":s.base("/files/a.png"),"content_type":"image/png"}],"seed":4}),
    ));
    s.push(bytes(png(), "image/png"));
    let mut r = req("fal-ai/flux/dev");
    let mut extra = serde_json::Map::new();
    extra.insert("image_size".into(), json!("landscape_16_9"));
    r.options = Some(extra);
    let (lines, prog) = progress();
    let out = fal(&s)
        .generate(MediaKind::Image, &r, &CancellationToken::new(), &prog)
        .await
        .unwrap();
    assert_eq!(out.outputs[0].mime, "image/png");
    let seen = s.seen();
    assert_eq!(seen[0].path, "/fal-ai/flux/dev");
    assert_eq!(auth(&seen[0]).unwrap(), format!("Key {KEY}"));
    assert_eq!(seen[0].body["image_size"], "landscape_16_9");
    assert_eq!(seen[4].path, "/files/a.png");
    assert!(auth(&seen[4]).is_none(), "public file URLs get no key");
    assert!(lines.lock().unwrap().iter().any(|l| l.contains("position 1")));
}

#[tokio::test]
async fn fal_files_on_other_hosts_are_refused() {
    let s = MockServer::start().await;
    s.push(fal_submit(&s));
    s.push(Reply::json(json!({"status":"COMPLETED"})));
    s.push(Reply::json(json!({"images":[{"url":"http://evil.example.com/a.png"}]})));
    let (_, prog) = progress();
    let err = fal(&s)
        .generate(
            MediaKind::Image,
            &req("fal-ai/flux/dev"),
            &CancellationToken::new(),
            &prog,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderError::Blocked(_)), "{err:?}");
}

#[tokio::test]
async fn cancelling_a_fal_job_cancels_it_remotely() {
    let s = MockServer::start().await;
    s.push(fal_submit(&s));
    s.push(Reply::json(json!({"status":"IN_PROGRESS"})));
    s.push(Reply::Status {
        status: 202,
        headers: vec![],
        body: r#"{"status":"CANCELLATION_REQUESTED"}"#.into(),
    });
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    let prog = move |line: String| {
        if line.contains("in progress") {
            c.cancel();
        }
    };
    let err = fal(&s)
        .generate(MediaKind::Video, &req("fal-ai/kling/video"), &cancel, &prog)
        .await
        .unwrap_err();
    assert_eq!(err, ProviderError::Cancelled);
    let last = s.seen().last().cloned().unwrap();
    assert_eq!(last.method, "PUT");
    assert_eq!(last.path, "/fal-ai/flux/requests/r1/cancel");
}

fn replicate(s: &MockServer) -> Replicate {
    Replicate {
        endpoint: endpoint(s, "/v1", ""),
        polling: fast(),
        files: FileHost {
            scheme: "http".into(),
            domain: "127.0.0.1".into(),
        },
    }
}

#[tokio::test]
async fn replicate_prediction_downloads_output_with_the_token() {
    let s = MockServer::start().await;
    s.push(Reply::json(
        json!({"id":"abc123","status":"starting","urls":{"get":"x","cancel":"y"}}),
    ));
    s.push(Reply::json(json!({"id":"abc123","status":"processing"})));
    s.push(Reply::json(
        json!({"id":"abc123","status":"succeeded","output":[s.base("/delivery/out.png")]}),
    ));
    s.push(bytes(png(), "image/png"));
    let mut r = req("black-forest-labs/flux-schnell");
    r.aspect_ratio = Some("1:1".into());
    let (_, prog) = progress();
    let out = replicate(&s)
        .generate(MediaKind::Image, &r, &CancellationToken::new(), &prog)
        .await
        .unwrap();
    assert_eq!(out.outputs.len(), 1);
    let seen = s.seen();
    assert_eq!(seen[0].path, "/v1/models/black-forest-labs/flux-schnell/predictions");
    assert_eq!(
        seen[0].body,
        json!({"input":{"prompt":"a desk lamp at night","aspect_ratio":"1:1"}})
    );
    assert_eq!(seen[1].path, "/v1/predictions/abc123");
    assert_eq!(
        auth(&seen[3]).unwrap(),
        format!("Bearer {KEY}"),
        "Replicate files need the token"
    );
}

#[tokio::test]
async fn replicate_cancel_stops_the_prediction() {
    let s = MockServer::start().await;
    s.push(Reply::json(json!({"id":"abc123","status":"starting"})));
    s.push(Reply::json(json!({"id":"abc123","status":"canceled"})));
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    let prog = move |_: String| c.cancel();
    let err = replicate(&s)
        .generate(MediaKind::Video, &req("owner/video-model"), &cancel, &prog)
        .await
        .unwrap_err();
    assert_eq!(err, ProviderError::Cancelled);
    let last = s.seen().last().cloned().unwrap();
    assert_eq!(last.method, "POST");
    assert_eq!(last.path, "/v1/predictions/abc123/cancel");
}

#[tokio::test]
async fn an_error_page_instead_of_an_image_is_refused() {
    let s = MockServer::start().await;
    s.push(Reply::json(json!({"data":[{"b64_json":b64(b"<html>oops</html>")}]})));
    let p = build(endpoint(&s, "/v1", ""), MediaApi::OpenaiImages, fast());
    let (_, prog) = progress();
    assert!(
        p.generate(MediaKind::Image, &req("m"), &CancellationToken::new(), &prog)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn provider_errors_are_redacted() {
    let s = MockServer::start().await;
    s.push(Reply::Status {
        status: 401,
        headers: vec![],
        body: format!("bad key {KEY} sk-proj-{}", "A1b2C3d4".repeat(6)),
    });
    let p = build(endpoint(&s, "/v1", ""), MediaApi::OpenaiImages, fast());
    let (_, prog) = progress();
    let err = p
        .generate(MediaKind::Image, &req("m"), &CancellationToken::new(), &prog)
        .await
        .unwrap_err();
    let shown = err.display_redacted();
    assert!(!shown.contains(&"A1b2C3d4".repeat(6)), "{shown}");
}
