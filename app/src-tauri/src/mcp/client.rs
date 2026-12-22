//! One connection to an MCP server: JSON-RPC over a child process's stdin/stdout, or over
//! Streamable HTTP. Speaks protocol 2025-11-25 and accepts the older versions servers still use.
//!
//! LampCode only uses tools. It offers the server no capabilities, so a server can't ask it to
//! run a model, read files or question the user; such requests get "method not found".

use crate::providers::adapters::agent_cli::{ProcessTree, base_command};
use crate::providers::sse::sse_events;
use crate::security::net::GuardedClient;
use crate::security::redact;
use age::secrecy::{ExposeSecret, SecretString};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const LATEST: &str = "2025-11-25";
const SUPPORTED: &[&str] = &[LATEST, "2025-06-18", "2025-03-26", "2024-11-05"];

/// Longest single message taken from a server.
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const STDERR_TAIL: usize = 2_000;
const MAX_TOOLS: usize = 500;
/// How often a dropped HTTP reply is picked up again before giving up.
const MAX_RESUMES: usize = 5;
const LIST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum McpError {
    #[error("{message} (code {code})")]
    Rpc { code: i64, message: String },
    /// The HTTP server forgot our session: connect again.
    #[error("the server ended the session")]
    SessionExpired,
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

/// A tool as the server describes it. Everything here is the server's claim, not a fact.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub schema: Value,
    pub read_only: bool,
    pub destructive: bool,
}

/// What to start or reach, with secrets filled in.
pub enum Target {
    Stdio {
        program: PathBuf,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
    },
    Http {
        url: String,
        headers: Vec<(String, SecretString)>,
        client: GuardedClient,
    },
}

type Pending = HashMap<i64, oneshot::Sender<Result<Value, McpError>>>;

struct Stdio {
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    /// Requests waiting for their answer; `None` once the server is gone.
    pending: Arc<Mutex<Option<Pending>>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// Process id while the server runs, for the last-moment kill at app exit.
    pid: Arc<Mutex<Option<u32>>>,
    stop: CancellationToken,
}

struct Http {
    client: GuardedClient,
    url: String,
    headers: Vec<(String, SecretString)>,
    session: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
}

enum Transport {
    Stdio(Stdio),
    Http(Box<Http>),
}

pub struct Client {
    transport: Transport,
    next_id: AtomicI64,
    /// The server said its tools changed.
    tools_changed: Arc<AtomicBool>,
}

fn other(e: impl std::fmt::Display) -> McpError {
    McpError::Other(redact(&e.to_string()).into_owned())
}

/// The outcome of a response message.
fn outcome(msg: &Value) -> Result<Value, McpError> {
    match msg.get("error") {
        Some(e) => Err(McpError::Rpc {
            code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: redact(e.get("message").and_then(Value::as_str).unwrap_or("unknown error")).into_owned(),
        }),
        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
    }
}

/// Answer to a request the server sent us, or `None` when the message needs no answer.
fn reply_to(msg: &Value, tools_changed: &AtomicBool) -> Option<Value> {
    let method = msg.get("method")?.as_str()?;
    if method == "notifications/tools/list_changed" {
        tools_changed.store(true, Ordering::Relaxed);
    }
    let id = msg.get("id").filter(|v| !v.is_null())?;
    Some(if method == "ping" {
        json!({"jsonrpc": "2.0", "id": id, "result": {}})
    } else {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
    })
}

/// One line, or `None` at the end. A line over the limit is an error: it can't be skipped safely.
async fn read_line(r: &mut (impl AsyncBufRead + Unpin), max: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let end = buf.iter().position(|b| *b == b'\n');
        let take = end.map_or(buf.len(), |i| i + 1);
        line.extend_from_slice(&buf[..take]);
        r.consume(take);
        if line.len() > max {
            return Err(std::io::Error::other("the server sent a message that is too long"));
        }
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

async fn write_line(stdin: &tokio::sync::Mutex<ChildStdin>, msg: &Value) -> std::io::Result<()> {
    let mut line = msg.to_string();
    line.push('\n');
    let mut w = stdin.lock().await;
    w.write_all(line.as_bytes()).await?;
    w.flush().await
}

impl Stdio {
    async fn start(
        program: PathBuf,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
        tools_changed: Arc<AtomicBool>,
    ) -> Result<Self, McpError> {
        let mut cmd = base_command(&program, env);
        cmd.args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| other(format!("could not start {}: {e}", program.display())))?;
        let tree = match ProcessTree::attach(&child, false) {
            Ok(t) => t,
            Err(why) => {
                let _ = child.kill().await;
                return Err(other(why));
            }
        };
        let stdin = Arc::new(tokio::sync::Mutex::new(child.stdin.take().expect("piped")));
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let mut err_pipe = child.stderr.take().expect("piped");
        let this = Self {
            stdin: Arc::clone(&stdin),
            pending: Arc::new(Mutex::new(Some(HashMap::new()))),
            stderr: Arc::default(),
            pid: Arc::new(Mutex::new(child.id())),
            stop: CancellationToken::new(),
        };

        // Drained all the time (a full pipe would block the server); only the tail is kept.
        let tail = Arc::clone(&this.stderr);
        let errs = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = err_pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut t = tail.lock().unwrap();
                t.extend_from_slice(&buf[..n]);
                let extra = t.len().saturating_sub(STDERR_TAIL);
                t.drain(..extra);
            }
        });

        let (pending, pid, stop) = (Arc::clone(&this.pending), Arc::clone(&this.pid), this.stop.clone());
        tokio::spawn(async move {
            loop {
                let line = tokio::select! {
                    l = read_line(&mut stdout, MAX_MESSAGE) => l,
                    _ = stop.cancelled() => break,
                };
                let Ok(Some(line)) = line else { break };
                // Some servers print a banner on stdout; anything that isn't a message is ignored.
                let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                if msg.get("method").is_some() {
                    if let Some(answer) = reply_to(&msg, &tools_changed) {
                        let stdin = Arc::clone(&stdin);
                        tokio::spawn(async move { write_line(&stdin, &answer).await });
                    }
                } else if let Some(id) = msg.get("id").and_then(Value::as_i64) {
                    let tx = pending.lock().unwrap().as_mut().and_then(|p| p.remove(&id));
                    if let Some(tx) = tx {
                        let _ = tx.send(outcome(&msg));
                    }
                }
            }
            // Give stderr a moment, so the reason for a crash is there before callers wake up.
            let _ = tokio::time::timeout(Duration::from_millis(300), errs).await;
            *pid.lock().unwrap() = None;
            tree.kill().await;
            let _ = child.kill().await;
            // Dropping the senders wakes every waiting request.
            pending.lock().unwrap().take();
        });
        Ok(this)
    }

    fn gone(&self) -> McpError {
        let tail = self.stderr.lock().unwrap().clone();
        let text = String::from_utf8_lossy(&tail);
        let text = text.trim();
        other(if text.is_empty() {
            "the server stopped".to_string()
        } else {
            format!("the server stopped. Its last output:\n{text}")
        })
    }

    async fn request(&self, id: i64, msg: &Value) -> Result<Value, McpError> {
        let (tx, rx) = oneshot::channel();
        match self.pending.lock().unwrap().as_mut() {
            Some(p) => p.insert(id, tx),
            None => return Err(self.gone()),
        };
        // A failed write means the server is going away; waiting gives the better message.
        let _ = write_line(&self.stdin, msg).await;
        rx.await.unwrap_or_else(|_| Err(self.gone()))
    }
}

impl Http {
    fn builder(&self, method: reqwest::Method) -> Result<reqwest::RequestBuilder, McpError> {
        let mut b = self.client.request(method, &self.url).map_err(other)?;
        for (k, v) in &self.headers {
            let mut value = reqwest::header::HeaderValue::from_str(v.expose_secret())
                .map_err(|_| other(format!("the value for {k} has characters a header can't hold")))?;
            value.set_sensitive(true);
            b = b.header(k, value);
        }
        if let Some(s) = self.session.lock().unwrap().as_ref() {
            b = b.header("mcp-session-id", s);
        }
        if let Some(v) = self.version.lock().unwrap().as_ref() {
            b = b.header("mcp-protocol-version", v);
        }
        Ok(b)
    }

    async fn check(&self, resp: reqwest::Response) -> Result<reqwest::Response, McpError> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        if status.is_redirection() {
            return Err(other(
                "the server answered with a redirect. Use the address it redirects to.",
            ));
        }
        if status == 404 && self.session.lock().unwrap().is_some() {
            return Err(McpError::SessionExpired);
        }
        if status == 401 || status == 403 {
            return Err(other(format!(
                "the server refused access ({status}). Add its token as a secret header, for example Authorization."
            )));
        }
        let mut body = String::new();
        let mut bytes = resp.bytes_stream();
        while let Some(Ok(chunk)) = bytes.next().await {
            body.push_str(&String::from_utf8_lossy(&chunk));
            if body.len() > 500 {
                break;
            }
        }
        let body: String = body.trim().chars().take(300).collect();
        Err(other(format!("the server answered {status}: {body}")))
    }

    async fn send(&self, msg: &Value) -> Result<reqwest::Response, McpError> {
        let resp = self
            .builder(reqwest::Method::POST)?
            .header("accept", "application/json, text/event-stream")
            .json(msg)
            .send()
            .await
            .map_err(|e| other(e.without_url()))?;
        self.check(resp).await
    }

    async fn request(&self, id: i64, msg: &Value, tools_changed: &AtomicBool) -> Result<Value, McpError> {
        let resp = self.send(msg).await?;
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            *self.session.lock().unwrap() = Some(s.to_string());
        }
        let kind = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match kind.as_str() {
            "application/json" => {
                let mut body = Vec::new();
                let mut bytes = resp.bytes_stream();
                while let Some(chunk) = bytes.next().await {
                    body.extend_from_slice(&chunk.map_err(|e| other(e.without_url()))?);
                    if body.len() > MAX_MESSAGE {
                        return Err(other("the server sent a message that is too long"));
                    }
                }
                let v: Value = serde_json::from_slice(&body).map_err(|_| other("the server's answer is not JSON"))?;
                outcome(&v)
            }
            "text/event-stream" => self.stream(id, resp, tools_changed).await,
            _ => Err(other(
                "this address does not answer like an MCP server (Streamable HTTP). Check the URL.",
            )),
        }
    }

    /// Read events until the answer to `id`. When the stream ends early and the server numbered
    /// its events, pick it up again where it stopped.
    async fn stream(
        &self,
        id: i64,
        mut resp: reqwest::Response,
        tools_changed: &AtomicBool,
    ) -> Result<Value, McpError> {
        let mut last_id: Option<String> = None;
        for attempt in 0..=MAX_RESUMES {
            let mut events = Box::pin(sse_events(resp.bytes_stream()));
            while let Some(Ok(ev)) = events.next().await {
                if ev.id.is_some() {
                    last_id = ev.id;
                }
                let Ok(msg) = serde_json::from_str::<Value>(&ev.data) else {
                    continue;
                };
                if msg.get("method").is_some() {
                    if let Some(answer) = reply_to(&msg, tools_changed) {
                        let _ = self.send(&answer).await;
                    }
                } else if msg.get("id").and_then(Value::as_i64) == Some(id) {
                    return outcome(&msg);
                }
            }
            let Some(from) = last_id.as_ref().filter(|_| attempt < MAX_RESUMES) else {
                break;
            };
            tokio::time::sleep(Duration::from_millis(500 << attempt)).await;
            let again = self
                .builder(reqwest::Method::GET)?
                .header("accept", "text/event-stream")
                .header("last-event-id", from)
                .send()
                .await
                .map_err(|e| other(e.without_url()))?;
            resp = self.check(again).await?;
        }
        Err(other("the server closed the connection before it answered"))
    }
}

impl Client {
    /// Start or reach the server and shake hands.
    pub async fn connect(target: Target) -> Result<Self, McpError> {
        let tools_changed = Arc::new(AtomicBool::new(false));
        let transport = match target {
            Target::Stdio {
                program,
                args,
                env,
                cwd,
            } => Transport::Stdio(Stdio::start(program, args, env, cwd, Arc::clone(&tools_changed)).await?),
            Target::Http { url, headers, client } => Transport::Http(Box::new(Http {
                // A redirect could carry the secret headers to another host.
                client: client.without_redirects(),
                url,
                headers,
                session: Mutex::default(),
                version: Mutex::default(),
            })),
        };
        let c = Self {
            transport,
            next_id: AtomicI64::new(1),
            tools_changed,
        };
        c.initialize().await?;
        Ok(c)
    }

    async fn initialize(&self) -> Result<(), McpError> {
        if let Transport::Http(h) = &self.transport {
            h.session.lock().unwrap().take();
            h.version.lock().unwrap().take();
        }
        let r = self
            .raw_request(
                "initialize",
                json!({
                    "protocolVersion": LATEST,
                    "capabilities": {},
                    "clientInfo": {"name": "LampCode", "version": env!("CARGO_PKG_VERSION")},
                }),
            )
            .await?;
        let version = r.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
        if !SUPPORTED.contains(&version) {
            return Err(other(format!(
                "the server speaks protocol {version:?}, which LampCode doesn't know"
            )));
        }
        if let Transport::Http(h) = &self.transport {
            *h.version.lock().unwrap() = Some(version.to_string());
        }
        self.notify("notifications/initialized", Value::Null).await
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        let mut msg = json!({"jsonrpc": "2.0", "method": method});
        if !params.is_null() {
            msg["params"] = params;
        }
        match &self.transport {
            Transport::Stdio(s) => write_line(&s.stdin, &msg).await.map_err(|_| s.gone()),
            Transport::Http(h) => h.send(&msg).await.map(|_| ()),
        }
    }

    async fn send_request(&self, id: i64, method: &str, params: Value) -> Result<Value, McpError> {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        match &self.transport {
            Transport::Stdio(s) => s.request(id, &msg).await,
            Transport::Http(h) => h.request(id, &msg, &self.tools_changed).await,
        }
    }

    async fn raw_request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.send_request(id, method, params).await
    }

    pub async fn list_tools(&self) -> Result<Vec<ToolDef>, McpError> {
        self.tools_changed.store(false, Ordering::Relaxed);
        tokio::time::timeout(LIST_TIMEOUT, self.list_pages())
            .await
            .map_err(|_| other("the server did not list its tools in time"))?
    }

    async fn list_pages(&self) -> Result<Vec<ToolDef>, McpError> {
        let mut out: Vec<ToolDef> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor.as_ref().map_or(json!({}), |c| json!({"cursor": c}));
            let page = self.raw_request("tools/list", params).await?;
            for t in page.get("tools").and_then(Value::as_array).into_iter().flatten() {
                let Some(name) = t.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else {
                    continue;
                };
                let hint = |k: &str| t.pointer(&format!("/annotations/{k}")).and_then(Value::as_bool);
                let read_only = hint("readOnlyHint").unwrap_or(false);
                out.push(ToolDef {
                    name: name.to_string(),
                    description: t
                        .get("description")
                        .or_else(|| t.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    schema: t
                        .get("inputSchema")
                        .filter(|s| s.is_object())
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    read_only,
                    destructive: !read_only && hint("destructiveHint").unwrap_or(false),
                });
                if out.len() >= MAX_TOOLS {
                    return Ok(out);
                }
            }
            let next = page.get("nextCursor").and_then(Value::as_str).map(str::to_string);
            // A server that repeats its cursor would keep us here forever.
            if next.is_none() || next == cursor {
                return Ok(out);
            }
            cursor = next;
        }
    }

    /// Call a tool and return the raw result object. Cancelling or running out of time tells the
    /// server to stop.
    pub async fn call_tool(
        &self,
        name: &str,
        args: Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Value, McpError> {
        let params = json!({"name": name, "arguments": args});
        match self.call_once(params.clone(), timeout, cancel).await {
            Err(McpError::SessionExpired) => {
                self.initialize().await?;
                self.call_once(params, timeout, cancel).await
            }
            r => r,
        }
    }

    async fn call_once(&self, params: Value, timeout: Duration, cancel: &CancellationToken) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (error, reason) = tokio::select! {
            r = self.send_request(id, "tools/call", params) => return r,
            _ = cancel.cancelled() => (McpError::Cancelled, "cancelled by the user"),
            _ = tokio::time::sleep(timeout) => (
                other(format!("the tool did not finish within {} seconds", timeout.as_secs())),
                "timed out",
            ),
        };
        if let Transport::Stdio(s) = &self.transport
            && let Some(p) = s.pending.lock().unwrap().as_mut()
        {
            p.remove(&id);
        }
        let stop = self.notify("notifications/cancelled", json!({"requestId": id, "reason": reason}));
        let _ = tokio::time::timeout(Duration::from_secs(2), stop).await;
        Err(error)
    }

    pub fn alive(&self) -> bool {
        match &self.transport {
            Transport::Stdio(s) => s.pending.lock().unwrap().is_some(),
            Transport::Http(_) => true,
        }
    }

    pub fn tools_changed(&self) -> bool {
        self.tools_changed.load(Ordering::Relaxed)
    }

    /// Kill a local server right now, without the async runtime (the app is exiting).
    pub fn kill_now(&self) {
        if let Transport::Stdio(s) = &self.transport
            && let Some(pid) = s.pid.lock().unwrap().take()
        {
            crate::pty::session::kill_tree(pid);
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Transport::Stdio(s) = &self.transport {
            s.stop.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lines_are_split_and_bounded() {
        let mut r = BufReader::with_capacity(4, &b"hello\nworld"[..]);
        assert_eq!(read_line(&mut r, 100).await.unwrap().unwrap(), b"hello\n");
        assert_eq!(read_line(&mut r, 100).await.unwrap().unwrap(), b"world");
        assert_eq!(read_line(&mut r, 100).await.unwrap(), None);
        let mut long = BufReader::with_capacity(4, &b"0123456789"[..]);
        assert!(read_line(&mut long, 6).await.is_err());
    }

    #[test]
    fn server_requests_get_no_access() {
        let changed = AtomicBool::new(false);
        let ask = |m: &str| reply_to(&json!({"jsonrpc": "2.0", "id": "s1", "method": m}), &changed);
        assert_eq!(ask("ping").unwrap()["result"], json!({}));
        for m in ["sampling/createMessage", "roots/list", "elicitation/create"] {
            assert_eq!(ask(m).unwrap()["error"]["code"], -32601, "{m}");
        }
        assert!(!changed.load(Ordering::Relaxed));
        assert!(reply_to(&json!({"method": "notifications/tools/list_changed"}), &changed).is_none());
        assert!(changed.load(Ordering::Relaxed));
    }
}
