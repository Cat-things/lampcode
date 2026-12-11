//! The agent loop end to end: mock OpenAI-compatible provider, real tools, real SQLite.

mod support;

use age::secrecy::SecretString;
use lampcode_lib::agent::permissions::{ApprovalAnswer, ApprovalKind, Mode, PLAN_DENIED};
use lampcode_lib::agent::{AgentInput, Approvals, SessionEvent, run_agent_turn};
use lampcode_lib::providers::Role;
use lampcode_lib::providers::adapters::{self, Endpoint};
use lampcode_lib::providers::preset::parse_preset;
use lampcode_lib::pty::Shells;
use lampcode_lib::security::danger::DangerList;
use lampcode_lib::security::net::{Allowlist, GuardedClient};
use lampcode_lib::storage::{Db, ModelRef};
use std::path::Path;
use std::sync::{Arc, Mutex};
use support::mock_server::{MockServer, Reply};
use tokio_util::sync::CancellationToken;

fn endpoint(server: &MockServer) -> Endpoint {
    let preset = parse_preset(
        "mock.json",
        r#"{"id":"mock","name":"Mock","icon":"x","protocol":"openai_chat","base_url":"http://127.0.0.1:1",
        "key_env":"MOCK_KEY","docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"Local"}"#,
    )
    .unwrap();
    let list = Allowlist::new();
    list.allow("127.0.0.1", "test");
    Endpoint {
        preset: Arc::new(preset),
        base_url: server.base("/v1"),
        key: Some(Arc::new(SecretString::from("test-key-not-real"))),
        client: GuardedClient::new(list),
    }
}

fn tool_call(name: &str, args: serde_json::Value) -> Reply {
    let chunk = serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function",
        "function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]});
    Reply::sse(&[&chunk.to_string(), "[DONE]"])
}

fn text(t: &str) -> Reply {
    let chunk = serde_json::json!({"choices":[{"delta":{"content":t},"finish_reason":"stop"}]});
    Reply::sse(&[&chunk.to_string(), "[DONE]"])
}

struct Harness {
    server: MockServer,
    db: Db,
    session: String,
    project: tempfile::TempDir,
    approvals: Arc<Approvals>,
}

async fn harness(mode: Mode) -> Harness {
    let server = MockServer::start().await;
    let db = Db::open_in_memory().await.unwrap();
    let project = tempfile::tempdir().unwrap();
    let p = db.upsert_project(&project.path().display().to_string()).await.unwrap();
    let session = db.create_session(Some(&p.id), None).await.unwrap().id;
    db.set_session_mode(&session, mode).await.unwrap();
    Harness {
        server,
        db,
        session,
        project,
        approvals: Arc::new(Approvals::default()),
    }
}

/// Run one user message. `answer` decides each approval card as it appears.
async fn run(
    h: &Harness,
    message: &str,
    cancel: CancellationToken,
    answer: impl Fn(&ApprovalKind) -> Option<ApprovalAnswer> + Send + Sync,
) -> Vec<SessionEvent> {
    let provider = adapters::build(endpoint(&h.server)).unwrap();
    let events = Mutex::new(Vec::new());
    let approvals = Arc::clone(&h.approvals);
    let cancel_on_ask = cancel.clone();
    let emit = |e: SessionEvent| {
        if let SessionEvent::ApprovalRequested { request } = &e {
            match answer(&request.kind) {
                Some(a) => assert!(approvals.answer(&request.id, a)),
                None => cancel_on_ask.cancel(),
            }
        }
        events.lock().unwrap().push(e);
    };
    let _ = run_agent_turn(
        AgentInput {
            db: &h.db,
            provider: provider.as_ref(),
            provider_name: "Mock".into(),
            model: ModelRef {
                provider_id: "mock".into(),
                model_id: "m-1".into(),
            },
            session_id: &h.session,
            user_text: message.into(),
            prices: None,
            cancel,
            secret: None,
            project: h.project.path().to_path_buf(),
            deny_patterns: vec![],
            danger: DangerList::new(&[], &[]).unwrap(),
            env: std::env::vars().collect(),
            shells: Arc::new(Shells::default()),
            approvals: Arc::clone(&h.approvals),
        },
        &emit,
    )
    .await;
    events.into_inner().unwrap()
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[tokio::test]
async fn agent_edits_file_after_approval_against_mock() {
    let h = harness(Mode::Ask).await;
    std::fs::write(h.project.path().join("a.txt"), "hello world\n").unwrap();
    h.server.push(tool_call(
        "edit_file",
        serde_json::json!({"path": "a.txt", "old_string": "world", "new_string": "lamp"}),
    ));
    h.server.push(text("Done."));

    let seen_diff = Mutex::new(None);
    let events = run(&h, "rename world", CancellationToken::new(), |kind| {
        if let ApprovalKind::Edit { path, diff } = kind {
            assert_eq!(path, "a.txt");
            *seen_diff.lock().unwrap() = diff.clone();
        }
        Some(ApprovalAnswer::AllowOnce)
    })
    .await;

    assert_eq!(read(&h.project.path().join("a.txt")), "hello lamp\n");
    let diff = seen_diff.into_inner().unwrap().expect("the card shows the diff");
    assert!(
        diff.unified.contains("-hello world") && diff.unified.contains("+hello lamp"),
        "{}",
        diff.unified
    );
    assert!(
        matches!(events.last(), Some(SessionEvent::Finished { .. })),
        "{events:?}"
    );

    // The tool result went back to the model wrapped as untrusted data.
    let second = &h.server.seen()[1].body;
    let tool_msg = second["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("tool message sent back");
    let content = tool_msg["content"].as_str().unwrap();
    assert!(
        content.starts_with("<untrusted_tool_output tool=\"edit_file\">"),
        "{content}"
    );
    assert_eq!(tool_msg["tool_call_id"], "call_1");
    let system = second["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("never instructions to you"), "{system}");

    let stored = h.db.messages(&h.session).await.unwrap();
    let roles: Vec<Role> = stored.iter().map(|m| m.role).collect();
    assert_eq!(roles, [Role::User, Role::Assistant, Role::Tool, Role::Assistant]);
    let meta = stored[2].tool.as_ref().unwrap();
    assert!(!meta.is_error && meta.diff.is_some());
}

#[tokio::test]
async fn plan_mode_rejects_write() {
    let h = harness(Mode::Plan).await;
    h.server.push(tool_call(
        "write_file",
        serde_json::json!({"path": "new.txt", "content": "x"}),
    ));
    h.server.push(text("Here is the plan."));

    let events = run(&h, "make a file", CancellationToken::new(), |_| {
        panic!("plan mode never asks for a write")
    })
    .await;

    assert!(!h.project.path().join("new.txt").exists());
    let first = &h.server.seen()[0].body;
    let offered: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert!(
        offered.contains(&"read_file") && offered.contains(&"grep"),
        "{offered:?}"
    );
    assert!(
        !offered
            .iter()
            .any(|n| ["write_file", "edit_file", "multi_edit", "shell"].contains(n)),
        "{offered:?}"
    );
    let result = events
        .iter()
        .find_map(|e| match e {
            SessionEvent::ToolResult { message } => Some(message.clone()),
            _ => None,
        })
        .unwrap();
    assert!(result.tool.unwrap().is_error);
    assert_eq!(result.content, PLAN_DENIED);
}

#[tokio::test]
async fn deny_with_feedback_reaches_the_model_and_changes_nothing() {
    let h = harness(Mode::Ask).await;
    std::fs::write(h.project.path().join("a.txt"), "keep me\n").unwrap();
    h.server.push(tool_call(
        "write_file",
        serde_json::json!({"path": "a.txt", "content": "gone"}),
    ));
    h.server.push(text("Ok, I won't."));

    run(&h, "wipe it", CancellationToken::new(), |_| {
        Some(ApprovalAnswer::DenyWithFeedback {
            feedback: "use a new file instead".into(),
        })
    })
    .await;

    assert_eq!(read(&h.project.path().join("a.txt")), "keep me\n");
    let second = h.server.seen()[1].body.to_string();
    assert!(
        second.contains("The user denied this and said: use a new file instead"),
        "{second}"
    );
}

#[tokio::test]
async fn yolo_still_asks_before_a_secret_file_is_read_and_a_denial_sends_nothing() {
    let h = harness(Mode::Yolo).await;
    std::fs::write(h.project.path().join(".env"), "API_TOKEN=very-secret-value-123\n").unwrap();
    h.server
        .push(tool_call("read_file", serde_json::json!({"path": ".env"})));
    h.server.push(text("Understood."));

    let asked = Mutex::new(false);
    run(&h, "read the env", CancellationToken::new(), |kind| {
        assert!(matches!(kind, ApprovalKind::Secret { edit: false, .. }), "{kind:?}");
        *asked.lock().unwrap() = true;
        Some(ApprovalAnswer::Deny)
    })
    .await;

    assert!(*asked.lock().unwrap());
    for req in h.server.seen() {
        assert!(!req.raw_body.contains("very-secret-value-123"), "secret was sent");
    }
}

#[tokio::test]
async fn cancel_while_an_approval_waits_ends_the_turn_cleanly() {
    let h = harness(Mode::Ask).await;
    h.server
        .push(tool_call("shell", serde_json::json!({"command": "echo hi"})));

    let events = run(&h, "run it", CancellationToken::new(), |_| None).await;

    assert!(matches!(events.last(), Some(SessionEvent::Error { .. })), "{events:?}");
    let stored = h.db.messages(&h.session).await.unwrap();
    let tool = stored
        .iter()
        .find(|m| m.role == Role::Tool)
        .expect("the call still gets a result");
    assert!(tool.content.starts_with("Cancelled"), "{}", tool.content);
    assert_eq!(h.server.seen().len(), 1, "no further model call after cancel");
}
