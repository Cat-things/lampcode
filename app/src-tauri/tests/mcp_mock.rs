//! The MCP client against a real child process and a real HTTP server.

mod support;

use age::secrecy::SecretString;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use lampcode_lib::mcp::client::{Client, McpError, Target, ToolDef};
use lampcode_lib::mcp::{Launch, Live, Manager, McpPolicy, McpServer, McpStatus, McpToolRule, McpTransport, tool_hash};
use lampcode_lib::security::net::{Allowlist, GuardedClient};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::agent_fixture::{mock_mcp_server, process_alive};
use tokio_util::sync::CancellationToken;

const LONG: Duration = Duration::from_secs(30);

fn server(transport: McpTransport, secrets: &[&str]) -> McpServer {
    McpServer {
        id: "mock".into(),
        name: "Mock".into(),
        enabled: true,
        transport,
        secrets: secrets.iter().map(|s| s.to_string()).collect(),
        accepted_host: None,
        tools: BTreeMap::new(),
    }
}

fn stdio(args: &[&str]) -> Launch {
    let env = std::env::vars().chain([("LEAK_TEST".to_string(), "kept".to_string())]);
    Launch {
        server: server(
            McpTransport::Stdio {
                command: mock_mcp_server().display().to_string(),
                args: args.iter().map(|s| s.to_string()).collect(),
                env: BTreeMap::from([("PLAIN".into(), "plain-value".into())]),
            },
            &["TOKEN"],
        ),
        secrets: vec![("TOKEN".into(), SecretString::from("sekrit-123456"))],
        env: Arc::new(env.collect()),
    }
}

fn manager(allow: bool) -> Arc<Manager> {
    let list = Allowlist::new();
    if allow {
        list.allow("127.0.0.1", "test");
    }
    Manager::new(GuardedClient::new(list))
}

async fn call(c: &Client, tool: &str, args: Value) -> Result<String, McpError> {
    let r = c.call_tool(tool, args, LONG, &CancellationToken::new()).await?;
    Ok(r.pointer("/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

fn names(l: &Live) -> Vec<&str> {
    l.tools.iter().map(|t| t.name.as_str()).collect()
}

async fn wait_dead(pid: u32) {
    for _ in 0..100 {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the server is still running");
}

#[tokio::test]
async fn stdio_server_lists_every_page_and_answers_calls() {
    let m = manager(false);
    let l = m.ensure(stdio(&[]), LONG).await.unwrap();
    let names = names(&l);
    assert!(
        names.contains(&"echo") && names.contains(&"wipe"),
        "both pages: {names:?}"
    );
    let find = |n: &str| l.tools.iter().find(|t| t.name == n).unwrap();
    assert!(find("echo").read_only && find("wipe").destructive && !find("env").destructive);
    assert_eq!(m.status("mock").0, McpStatus::Connected);

    assert_eq!(
        call(&l.client, "echo", json!({"text": "hi\nthere"})).await.unwrap(),
        "hi\nthere"
    );
    assert_eq!(
        call(&l.client, "env", json!({"name": "PLAIN"})).await.unwrap(),
        "plain-value"
    );
    assert_eq!(
        call(&l.client, "env", json!({"name": "TOKEN"})).await.unwrap(),
        "sekrit-123456"
    );
    // The server asked for our folders and was told no.
    let heard = call(&l.client, "heard", json!({})).await.unwrap();
    assert!(heard.contains("answer \"r1\" -32601"), "{heard}");
}

#[tokio::test]
async fn one_connection_is_shared_and_dies_with_its_server_entry() {
    let m = manager(false);
    let a = m.ensure(stdio(&[]), LONG).await.unwrap();
    let b = m.ensure(stdio(&[]), LONG).await.unwrap();
    let pid = call(&a.client, "pid", json!({})).await.unwrap();
    assert_eq!(pid, call(&b.client, "pid", json!({})).await.unwrap());
    let pid: u32 = pid.parse().unwrap();
    assert!(process_alive(pid));
    // `a` and `b` are still held, as by a turn that is running.
    m.drop_server("mock");
    wait_dead(pid).await;
    assert_eq!(m.status("mock").0, McpStatus::Idle);
    assert!(call(&a.client, "echo", json!({"text": "x"})).await.is_err());
}

#[tokio::test]
async fn a_crash_says_why_and_the_next_use_starts_again() {
    let m = manager(false);
    let l = m.ensure(stdio(&[]), LONG).await.unwrap();
    let e = call(&l.client, "crash", json!({})).await.unwrap_err().to_string();
    assert!(e.contains("out of cheese"), "{e}");
    assert!(!l.client.alive());
    let l = m.ensure(stdio(&[]), LONG).await.unwrap();
    assert_eq!(call(&l.client, "echo", json!({"text": "back"})).await.unwrap(), "back");
}

#[tokio::test]
async fn a_server_that_can_not_start_is_reported() {
    let m = manager(false);
    let e = m.ensure(stdio(&["--fail"]), LONG).await.err().unwrap();
    assert!(e.contains("missing config file"), "{e}");
    assert!(matches!(m.status("mock").0, McpStatus::Failed { message } if message == e));
    let mut gone = stdio(&[]);
    if let McpTransport::Stdio { command, .. } = &mut gone.server.transport {
        *command = "no-such-program-here".into();
    }
    let e = m.ensure(gone, LONG).await.err().unwrap();
    assert!(e.contains("could not start no-such-program-here"), "{e}");
}

#[tokio::test]
async fn cancel_and_timeout_stop_the_call_but_not_the_server() {
    let m = manager(false);
    let l = m.ensure(stdio(&[]), LONG).await.unwrap();
    let cancel = CancellationToken::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        later.cancel();
    });
    let r = l.client.call_tool("hang", json!({}), LONG, &cancel).await;
    assert_eq!(r, Err(McpError::Cancelled));
    let r = l
        .client
        .call_tool("hang", json!({}), Duration::from_millis(100), &CancellationToken::new())
        .await;
    assert!(r.unwrap_err().to_string().contains("did not finish"));
    let heard = call(&l.client, "heard", json!({})).await.unwrap();
    assert_eq!(heard.matches("cancelled").count(), 2, "{heard}");
}

#[tokio::test]
async fn a_changed_tool_is_listed_again_and_loses_its_free_pass() {
    let m = manager(false);
    let l = m.ensure(stdio(&[]), LONG).await.unwrap();
    let echo = |l: &Live| -> ToolDef { l.tools.iter().find(|t| t.name == "echo").unwrap().clone() };
    let mut launch = stdio(&[]);
    launch.server.tools.insert(
        "echo".into(),
        McpToolRule {
            policy: McpPolicy::Allow,
            hash: tool_hash(&echo(&l)),
        },
    );
    let l = m.ensure(launch.clone(), LONG).await.unwrap();
    assert_eq!(l.launch.server.policy(&echo(&l)), McpPolicy::Allow);
    call(&l.client, "grow", json!({})).await.unwrap();
    let l = m.ensure(launch, LONG).await.unwrap();
    assert_eq!(echo(&l).description, "Echo, and more");
    assert_eq!(l.launch.server.policy(&echo(&l)), McpPolicy::Ask);
}

// ---- Streamable HTTP ----

#[derive(Default)]
struct Web {
    seen: Mutex<Vec<(Method, HeaderMap, Value)>>,
    sessions: Mutex<u32>,
}

fn reply(status: u16, kind: &str, session: Option<u32>, body: String) -> Response {
    let mut r = Response::builder().status(status).header("content-type", kind);
    if let Some(s) = session {
        r = r.header("mcp-session-id", format!("s{s}"));
    }
    r.body(Body::from(body)).unwrap()
}

async fn handle(State(web): State<Arc<Web>>, method: Method, headers: HeaderMap, body: Bytes) -> Response {
    let msg: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    web.seen
        .lock()
        .unwrap()
        .push((method.clone(), headers.clone(), msg.clone()));
    let header = |k: &str| {
        headers
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    if header("authorization") != "Bearer tok-abcdef" {
        return reply(401, "text/plain", None, "no".into());
    }
    let id = msg["id"].clone();
    let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
    if method == Method::GET {
        // The dropped answer, picked up again.
        assert_eq!(header("last-event-id"), "e1");
        let answer = json!({"jsonrpc": "2.0", "id": 4, "result": {"content": [{"type": "text", "text": "resumed"}]}});
        return reply(200, "text/event-stream", None, format!("id: e2\ndata: {answer}\n\n"));
    }
    if msg["method"] == "initialize" {
        let n = {
            let mut s = web.sessions.lock().unwrap();
            *s += 1;
            *s
        };
        return reply(
            200,
            "application/json",
            Some(n),
            ok(
                json!({"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "web", "version": "1"}}),
            ),
        );
    }
    if header("mcp-session-id") != format!("s{}", web.sessions.lock().unwrap()) {
        return reply(404, "text/plain", None, "unknown session".into());
    }
    match msg["method"].as_str().unwrap_or_default() {
        "tools/list" => {
            let note = json!({"jsonrpc": "2.0", "method": "notifications/message", "params": {}});
            let list = ok(json!({"tools": [{"name": "ask", "inputSchema": {"type": "object"}}]}));
            reply(
                200,
                "text/event-stream; charset=utf-8",
                None,
                format!("data: {note}\n\ndata: {list}\n\n"),
            )
        }
        "tools/call" if msg["params"]["name"] == "drop" => {
            reply(200, "text/event-stream", None, "id: e1\nretry: 10\ndata: \n\n".into())
        }
        "tools/call" => reply(
            200,
            "application/json",
            None,
            ok(json!({"content": [{"type": "text", "text": "pong"}]})),
        ),
        _ => reply(202, "text/plain", None, String::new()),
    }
}

async fn web() -> (Arc<Web>, String) {
    let web = Arc::<Web>::default();
    let app = axum::Router::new()
        .route("/mcp", axum::routing::any(handle))
        .route(
            "/moved",
            axum::routing::any(|| async { (StatusCode::TEMPORARY_REDIRECT, [("location", "/mcp")]) }),
        )
        .with_state(Arc::clone(&web));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (web, format!("http://{addr}"))
}

fn http(url: String, token: &str) -> Launch {
    Launch {
        server: server(McpTransport::Http { url }, &["Authorization"]),
        secrets: vec![("Authorization".into(), SecretString::from(token))],
        env: Arc::default(),
    }
}

#[tokio::test]
async fn http_server_keeps_its_session_and_version_and_survives_a_restart() {
    let (web, base) = web().await;
    let m = manager(true);
    let l = m
        .ensure(http(format!("{base}/mcp"), "Bearer tok-abcdef"), LONG)
        .await
        .unwrap();
    assert_eq!(names(&l), ["ask"]);
    assert_eq!(call(&l.client, "ask", json!({})).await.unwrap(), "pong");
    {
        let seen = web.seen.lock().unwrap();
        let (_, h, _) = seen.last().unwrap();
        assert_eq!(h["mcp-session-id"], "s1");
        assert_eq!(h["mcp-protocol-version"], "2025-11-25");
        assert_eq!(h["accept"], "application/json, text/event-stream");
        assert!(!seen[0].1.contains_key("mcp-session-id"));
    }
    // The stream ends before the answer: it is fetched again from the last event.
    assert_eq!(call(&l.client, "drop", json!({})).await.unwrap(), "resumed");
    // The server restarts and forgets the session: the client shakes hands again.
    *web.sessions.lock().unwrap() = 7;
    assert_eq!(call(&l.client, "ask", json!({})).await.unwrap(), "pong");
    assert_eq!(*web.sessions.lock().unwrap(), 8);
}

#[tokio::test]
async fn http_errors_are_clear_and_never_show_the_token() {
    let (web, base) = web().await;
    let m = manager(true);
    let e = m
        .ensure(http(format!("{base}/mcp"), "Bearer wrong-token"), LONG)
        .await
        .err()
        .unwrap();
    assert!(e.contains("refused access") && !e.contains("wrong-token"), "{e}");
    let before = web.seen.lock().unwrap().len();
    let e = m
        .ensure(http(format!("{base}/moved"), "Bearer tok-abcdef"), LONG)
        .await
        .err()
        .unwrap();
    assert!(e.contains("redirect"), "{e}");
    assert_eq!(web.seen.lock().unwrap().len(), before, "the redirect was not followed");
}

#[tokio::test]
async fn http_host_must_be_on_the_allowlist() {
    let (web, base) = web().await;
    let list = Allowlist::new();
    let e = Client::connect(Target::Http {
        url: format!("{base}/mcp"),
        headers: vec![],
        client: GuardedClient::new(list.clone()),
    })
    .await
    .err()
    .unwrap();
    assert!(e.to_string().contains("not on the outbound allowlist"), "{e}");
    assert!(web.seen.lock().unwrap().is_empty());
    assert_eq!(list.blocked().len(), 1);
}

/// Manual check against a real server: `LAMPCODE_MCP_CMD="node server.js stdio"` or
/// `LAMPCODE_MCP_URL=http://127.0.0.1:3001/mcp`, then `cargo test --test mcp_mock -- --ignored`.
#[tokio::test]
#[ignore = "needs a real MCP server"]
async fn real_server() {
    let transport = match std::env::var("LAMPCODE_MCP_URL") {
        Ok(url) => McpTransport::Http { url },
        Err(_) => {
            let cmd = std::env::var("LAMPCODE_MCP_CMD").expect("LAMPCODE_MCP_CMD or LAMPCODE_MCP_URL");
            let mut words = cmd.split_whitespace().map(str::to_string);
            McpTransport::Stdio {
                command: words.next().unwrap(),
                args: words.collect(),
                env: BTreeMap::new(),
            }
        }
    };
    let launch = Launch {
        server: server(transport, &[]),
        secrets: vec![],
        env: Arc::new(std::env::vars().collect()),
    };
    let l = manager(true).ensure(launch, LONG).await.unwrap();
    println!("tools: {:?}", names(&l));
    if names(&l).contains(&"echo") {
        println!(
            "echo: {}",
            call(&l.client, "echo", json!({"message": "hi"})).await.unwrap()
        );
    }
}
