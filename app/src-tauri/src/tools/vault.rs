//! Tools for the vault: list the entries, and send a request with an entry as a header. The
//! `shell` tool takes entries as environment variables.

use super::{Effect, Tool, ToolCtx, ToolOutput, parse, truncate_middle};
use crate::providers::ToolSpec;
use crate::security::mask::MaskStream;
use crate::security::net::GuardedClient;
use crate::security::vault::VaultEntry;
use crate::web;
use age::secrecy::ExposeSecret;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub const REQUEST: &str = "http_request";
const MAX_CHARS: usize = 30_000;
const TIMEOUT: Duration = Duration::from_secs(60);
const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];

/// What using the vault would do, for the permission decision.
#[derive(Debug, Clone, PartialEq)]
pub struct VaultEffect {
    pub entries: Vec<VaultEntry>,
    pub action: VaultUseKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VaultUseKind {
    Command {
        command: String,
        cwd: crate::security::guard::PathCheck,
        /// Why the command looks like it uses a secret file, when it does.
        secret: Option<String>,
    },
    Request {
        method: String,
        url: String,
        host: String,
        header: String,
        body: String,
    },
}

impl VaultEffect {
    pub fn names(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.name.clone()).collect()
    }
    pub fn detail(&self) -> String {
        match &self.action {
            VaultUseKind::Command { command, .. } => command.clone(),
            VaultUseKind::Request { method, url, .. } => format!("{method} {url}"),
        }
    }
}

/// The entries a call names. Unknown names are an error the model can act on.
pub fn pick(names: &[String], ctx: &ToolCtx) -> Result<Vec<VaultEntry>, String> {
    names
        .iter()
        .map(|n| {
            ctx.vault
                .iter()
                .find(|e| e.name == *n)
                .cloned()
                .ok_or_else(|| format!("The vault has no entry named {n}. The user can add one on the Vault page."))
        })
        .collect()
}

pub fn tools(entries: &[VaultEntry], client: &GuardedClient) -> Vec<Arc<dyn Tool>> {
    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    if !entries.is_empty() {
        out.push(Arc::new(VaultList));
    }
    if entries.iter().any(|e| !e.scope.hosts.is_empty()) {
        out.push(Arc::new(HttpRequest(client.clone())));
    }
    out
}

struct VaultList;

#[async_trait]
impl Tool for VaultList {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "vault_list".into(),
            description:
                "List the names of the user's vault entries, and the commands and hosts each may be used with.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, _: &Value, _: &ToolCtx) -> Result<Effect, String> {
        Ok(Effect::None)
    }
    async fn run(&self, _: Value, ctx: &ToolCtx) -> ToolOutput {
        ToolOutput::ok(serde_json::to_string_pretty(&*ctx.vault).unwrap_or_default())
    }
}

struct HttpRequest(GuardedClient);

#[derive(Deserialize)]
struct Args {
    url: String,
    #[serde(default = "get")]
    method: String,
    /// The vault entry to attach.
    vault: String,
    #[serde(default = "authorization")]
    header: String,
    /// Goes before the value.
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
}
fn get() -> String {
    "GET".into()
}
fn authorization() -> String {
    "Authorization".into()
}

fn read(args: &Value) -> Result<(Args, Url), String> {
    let mut a: Args = parse(args)?;
    a.method = a.method.to_ascii_uppercase();
    if !METHODS.contains(&a.method.as_str()) {
        return Err(format!("method must be one of {}", METHODS.join(", ")));
    }
    let token = |h: &str| reqwest::header::HeaderName::from_bytes(h.as_bytes()).is_ok();
    if !token(&a.header) || a.headers.keys().any(|h| !token(h)) {
        return Err("A header name is not valid.".into());
    }
    let framing = ["host", "content-length", "transfer-encoding", "connection"];
    if a.headers
        .keys()
        .chain([&a.header])
        .any(|h| framing.contains(&h.to_ascii_lowercase().as_str()))
    {
        return Err("Host and transfer headers are set by LampCode.".into());
    }
    let url = web::page_url(&a.url)?;
    Ok((a, url))
}

#[async_trait]
impl Tool for HttpRequest {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: REQUEST.into(),
            description:
                "Send a request to a web API with a vault entry as a header. LampCode attaches the value: you \
                          never see it, and it is removed from the reply. Only hosts in the entry's scope work, and \
                          redirects are not followed."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "method": {"type": "string", "enum": METHODS, "description": "Default GET"},
                    "vault": {"type": "string", "description": "Name of the vault entry"},
                    "header": {"type": "string", "description": "Header that carries the value (default Authorization)"},
                    "prefix": {"type": "string",
                        "description": "Text before the value. Default \"Bearer \" for Authorization, nothing for other headers"},
                    "headers": {"type": "object", "additionalProperties": {"type": "string"},
                        "description": "Other headers, without secrets"},
                    "body": {"type": "string"}
                },
                "required": ["url", "vault"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        false
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let (a, url) = read(args)?;
        let mut body = a.headers.iter().map(|(k, v)| format!("{k}: {v}\n")).collect::<String>();
        if let Some(b) = &a.body {
            body.push_str(b);
        }
        Ok(Effect::Vault(Box::new(VaultEffect {
            entries: pick(&[a.vault], ctx)?,
            action: VaultUseKind::Request {
                method: a.method,
                host: url.host_str().unwrap_or_default().to_string(),
                url: url.to_string(),
                header: a.header,
                body,
            },
        })))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let (a, url) = match read(&args) {
            Ok(x) => x,
            Err(e) => return ToolOutput::err(e),
        };
        let Some((_, value)) = ctx.secrets.iter().find(|(n, _)| *n == a.vault) else {
            return ToolOutput::err("The vault entry was not unlocked for this request.");
        };
        let default = if a.header.eq_ignore_ascii_case("authorization") {
            "Bearer "
        } else {
            ""
        };
        let text = format!("{}{}", a.prefix.as_deref().unwrap_or(default), value.expose_secret());
        let Ok(mut header) = reqwest::header::HeaderValue::from_str(&text) else {
            return ToolOutput::err("This vault value can't be sent in a header.");
        };
        header.set_sensitive(true);
        let method = reqwest::Method::from_bytes(a.method.as_bytes()).unwrap_or(reqwest::Method::GET);
        let mut req = match self.0.page_request(method, &url) {
            Ok(r) => r.timeout(TIMEOUT),
            Err(e) => return ToolOutput::err(e.to_string()),
        };
        for (k, v) in a.headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case(&a.header)) {
            req = req.header(k, v);
        }
        req = req.header(&a.header, header);
        if let Some(b) = a.body {
            req = req.body(b);
        }
        let host = url.host_str().unwrap_or_default();
        let done = async {
            let resp = req.send().await.map_err(|e| web::send_error(e, host))?;
            let status = resp.status();
            let head = |n: &str| {
                resp.headers()
                    .get(n)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string()
            };
            let (kind, to) = (head("content-type"), head("location"));
            let (bytes, cut) = web::body(resp, host).await?;
            let mut s = format!("status {status}\n");
            if status.is_redirection() && !to.is_empty() {
                s.push_str(&format!("redirects to {to} (not followed)\n"));
            }
            // Mask before cutting, so no part of a value is left at the edge of a cut. What the
            // stream still holds back at the size limit could be the start of one: it is dropped.
            let mut mask = MaskStream::new(Arc::clone(&ctx.mask));
            let mut text = mask.push(&String::from_utf8_lossy(&bytes));
            if !cut {
                text.push_str(&mask.finish());
            }
            s.push_str(&format!(
                "content-type: {kind}\n\n{}",
                truncate_middle(&text, MAX_CHARS)
            ));
            if cut {
                s.push_str("\n[the reply was too large; the rest was not loaded]");
            }
            Ok::<_, String>((status, s))
        };
        let r = tokio::select! {
            r = done => r,
            _ = ctx.cancel.cancelled() => Err("Cancelled by the user.".into()),
        };
        match r {
            Ok((status, s)) if status.is_client_error() || status.is_server_error() => ToolOutput::err(s),
            Ok((_, s)) => ToolOutput::ok(s),
            Err(e) => ToolOutput::err(e),
        }
    }
}
