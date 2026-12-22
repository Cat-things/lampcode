//! MCP servers (spec 3.6): the user's list of them, what each tool may do without asking, and
//! the running connections.
//!
//! Servers are added by the user only, never by a project's files: a cloned repository can't make
//! LampCode start a program or contact a host. Tool names, descriptions and results are the
//! server's words and are treated like any other tool output.

pub mod client;

use crate::providers::adapters::agent_cli::{find_on_path, path_dirs};
use crate::providers::preset::{is_loopback_host, is_private_network_host};
use crate::security::keys::{KeyError, KeyStore};
use crate::security::net::GuardedClient;
use age::secrecy::SecretString;
use client::{Client, McpError, Target, ToolDef};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Label of MCP hosts in the outbound allowlist.
pub const ALLOW_SOURCE: &str = "MCP server";

/// Starting can mean downloading the server first (`npx`, `uvx`), so it gets a while. A chat
/// turn doesn't wait that long: see [`TURN_WAIT`].
const START_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a chat turn waits for its servers before it goes on without the slow ones.
pub const TURN_WAIT: Duration = Duration::from_secs(10);

const MAX_SERVERS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum McpTransport {
    /// A program on this computer, spoken to over stdin and stdout.
    Stdio {
        command: String,
        args: Vec<String>,
        /// Plain variables. Secret ones are named in [`McpServer::secrets`].
        env: BTreeMap<String, String>,
    },
    /// Streamable HTTP.
    Http { url: String },
}

/// What a tool may do without asking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum McpPolicy {
    /// Like a command: the chat's permission mode decides.
    #[default]
    Mode,
    /// Asks every time, in every mode.
    Ask,
    /// Runs without asking, except in Plan mode.
    Allow,
    /// The agent never sees it.
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpToolRule {
    pub policy: McpPolicy,
    /// The tool's definition when the rule was made. "Allow" only counts while it is unchanged,
    /// so a server can't get a harmless tool allowed and then swap it.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
    /// Names of secret variables (local) or headers (remote). Their values are in the key store.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// The remote host the user accepted the warning for.
    #[serde(default)]
    pub accepted_host: Option<String>,
    #[serde(default)]
    pub tools: BTreeMap<String, McpToolRule>,
}

/// Key store entry of one secret.
pub fn secret_id(server: &str, name: &str) -> String {
    format!("mcp:{server}:{name}")
}

/// Lowercase letters, digits and dashes, for ids and tool name prefixes.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
    }
    let s: String = s.chars().take(24).collect();
    let s = s.trim_end_matches('-');
    if s.is_empty() { "server".into() } else { s.into() }
}

pub fn tool_hash(t: &ToolDef) -> String {
    let mut h = Sha256::new();
    let text = serde_json::json!([t.name, t.description, t.schema, t.read_only, t.destructive]).to_string();
    h.update(text.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn env_name_ok(n: &str) -> bool {
    !n.is_empty()
        && !n.starts_with(|c: char| c.is_ascii_digit())
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl McpServer {
    /// Host of a server that is not on this computer.
    pub fn remote_host(&self) -> Option<String> {
        let host = self.host()?;
        (!is_loopback_host(&host)).then_some(host)
    }

    pub fn host(&self) -> Option<String> {
        match &self.transport {
            McpTransport::Stdio { .. } => None,
            McpTransport::Http { url } => url::Url::parse(url).ok()?.host_str().map(str::to_ascii_lowercase),
        }
    }

    /// The user agreed to contact this host (nothing to agree to for a local server).
    pub fn accepted(&self) -> bool {
        self.remote_host()
            .is_none_or(|h| self.accepted_host.as_deref() == Some(h.as_str()))
    }

    pub fn active(&self) -> bool {
        self.enabled && self.accepted()
    }

    pub fn policy(&self, t: &ToolDef) -> McpPolicy {
        match self.tools.get(&t.name) {
            Some(r) if r.policy == McpPolicy::Allow && r.hash != tool_hash(t) => McpPolicy::Ask,
            Some(r) => r.policy,
            None => McpPolicy::Mode,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Give the server a name.".into());
        }
        match &self.transport {
            McpTransport::Stdio { command, env, .. } => {
                if command.trim().is_empty() {
                    return Err("Enter the command that starts the server.".into());
                }
                if let Some(bad) = env.keys().chain(&self.secrets).find(|n| !env_name_ok(n)) {
                    return Err(format!("{bad:?} is not a valid variable name."));
                }
            }
            McpTransport::Http { url } => {
                let u = url::Url::parse(url).map_err(|_| "Enter a full address, like https://example.com/mcp.")?;
                let host = u.host().ok_or("The address has no host.")?;
                if !u.username().is_empty() || u.password().is_some() {
                    return Err("Leave the login out of the address. Add it as a secret header.".into());
                }
                let near = u.host_str().is_some_and(is_loopback_host) || is_private_network_host(&host);
                if u.scheme() != "https" && !(u.scheme() == "http" && near) {
                    return Err("The address must start with https://. Plain http only works on this computer or your own network.".into());
                }
                if let Some(bad) = self
                    .secrets
                    .iter()
                    .find(|n| reqwest::header::HeaderName::from_bytes(n.as_bytes()).is_err())
                {
                    return Err(format!("{bad:?} is not a valid header name."));
                }
            }
        }
        Ok(())
    }
}

/// Every host the enabled servers may be reached at.
pub fn hosts(servers: &[McpServer]) -> Vec<String> {
    servers
        .iter()
        .filter(|s| s.active())
        .filter_map(McpServer::host)
        .collect()
}

/// Every key store entry the servers use.
pub fn secret_ids(servers: &[McpServer]) -> Vec<String> {
    servers
        .iter()
        .flat_map(|s| s.secrets.iter().map(|n| secret_id(&s.id, n)))
        .collect()
}

/// Add or change a server in the list, keeping its id, rules and consent where they still apply.
pub fn upsert(list: &mut Vec<McpServer>, mut new: McpServer, replaces: Option<&str>) -> Result<McpServer, String> {
    new.name = new.name.trim().to_string();
    new.validate()?;
    let old = match replaces {
        Some(id) => Some(list.iter().position(|s| s.id == id).ok_or("That server is gone.")?),
        None => None,
    };
    let taken = |list: &[McpServer], f: &dyn Fn(&McpServer) -> bool| {
        list.iter().enumerate().any(|(i, s)| Some(i) != old && f(s))
    };
    if taken(list, &|s| s.name.eq_ignore_ascii_case(&new.name)) {
        return Err(format!("There is already a server named {}.", new.name));
    }
    match old {
        Some(i) => {
            new.id = list[i].id.clone();
            new.tools = std::mem::take(&mut list[i].tools);
            list[i] = new.clone();
        }
        None => {
            if list.len() >= MAX_SERVERS {
                return Err(format!("There can be {MAX_SERVERS} servers at most."));
            }
            let base = slug(&new.name);
            let mut id = base.clone();
            let mut n = 2;
            while taken(list, &|s| s.id == id) {
                id = format!("{base}-{n}");
                n += 1;
            }
            new.id = id;
            list.push(new.clone());
        }
    }
    Ok(new)
}

/// A server with everything needed to connect.
#[derive(Clone)]
pub struct Launch {
    pub server: McpServer,
    pub secrets: Vec<(String, SecretString)>,
    /// Environment for local servers: provider keys and LampCode's own variables removed.
    pub env: Arc<Vec<(String, String)>>,
}

impl Launch {
    pub fn new(server: &McpServer, keys: &KeyStore, env: Arc<Vec<(String, String)>>) -> Result<Self, String> {
        let mut secrets = Vec::new();
        for name in &server.secrets {
            match keys.get(&secret_id(&server.id, name)) {
                Ok(Some(v)) => secrets.push((name.clone(), v)),
                Ok(None) => {
                    return Err(format!(
                        "The secret {name} is missing. Edit the server and enter it again."
                    ));
                }
                Err(e @ KeyError::Locked) => return Err(e.to_string()),
                Err(e) => return Err(format!("The secret {name} could not be read: {e}")),
            }
        }
        Ok(Self {
            server: server.clone(),
            secrets,
            env,
        })
    }

    fn target(&self, http: &GuardedClient) -> Result<Target, McpError> {
        use age::secrecy::ExposeSecret;
        Ok(match &self.server.transport {
            McpTransport::Stdio { command, args, env } => {
                let command = command.trim();
                let path = PathBuf::from(command);
                // Windows doesn't find `npx.cmd` under the name `npx`.
                let program = if cfg!(windows) && !path.is_absolute() {
                    find_on_path(command, &path_dirs()).unwrap_or(path)
                } else {
                    path
                };
                let mut all: Vec<(String, String)> = self.env.as_ref().clone();
                all.extend(env.iter().map(|(k, v)| (k.clone(), v.clone())));
                all.extend(
                    self.secrets
                        .iter()
                        .map(|(k, v)| (k.clone(), v.expose_secret().to_string())),
                );
                Target::Stdio {
                    program,
                    args: args.clone(),
                    env: all,
                    cwd: crate::agent::home_dir(),
                }
            }
            McpTransport::Http { url } => Target::Http {
                url: url.clone(),
                headers: self.secrets.clone(),
                client: http.clone(),
            },
        })
    }

    /// Remove this server's secret values from text it produced.
    pub fn scrub(&self, text: &str) -> String {
        use age::secrecy::ExposeSecret;
        self.secrets.iter().fold(text.to_string(), |t, (_, v)| {
            // "Bearer abc" is also a leak when only "abc" comes back.
            let v = v.expose_secret();
            let bare = v.rsplit(' ').next().unwrap_or(v);
            let t = if v.len() >= 6 { t.replace(v, "[secret]") } else { t };
            if bare.len() >= 6 {
                t.replace(bare, "[secret]")
            } else {
                t
            }
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum McpStatus {
    /// Not started yet: servers start when a project chat needs them.
    #[default]
    Idle,
    Connecting,
    Connected,
    Failed {
        message: String,
    },
}

/// A connected server.
#[derive(Clone)]
pub struct Live {
    pub launch: Launch,
    pub client: Arc<Client>,
    pub tools: Arc<Vec<ToolDef>>,
}

#[derive(Default)]
struct Slot {
    live: tokio::sync::Mutex<Option<Live>>,
    shown: Mutex<(McpStatus, Arc<Vec<ToolDef>>)>,
    /// Kept apart from `live` so app exit can reach it without waiting for the lock.
    client: Mutex<Option<Arc<Client>>>,
}

impl Slot {
    fn show(&self, status: McpStatus) {
        self.shown.lock().unwrap().0 = status;
    }
}

/// The running connections. Shared by all chats and kept until the server changes, is turned off
/// or the app exits.
pub struct Manager {
    http: GuardedClient,
    slots: Mutex<HashMap<String, Arc<Slot>>>,
}

impl Manager {
    pub fn new(http: GuardedClient) -> Arc<Self> {
        Arc::new(Self {
            http,
            slots: Mutex::default(),
        })
    }

    pub fn status(&self, id: &str) -> (McpStatus, Arc<Vec<ToolDef>>) {
        let slot = self.slots.lock().unwrap().get(id).cloned();
        slot.map(|s| s.shown.lock().unwrap().clone()).unwrap_or_default()
    }

    /// Connect if needed and return the server's tools. The work goes on in the background when
    /// the caller stops waiting, so a slow first start is ready for the next message.
    pub async fn ensure(self: &Arc<Self>, launch: Launch, wait: Duration) -> Result<Live, String> {
        let slot = Arc::clone(self.slots.lock().unwrap().entry(launch.server.id.clone()).or_default());
        let http = self.http.clone();
        let task = tokio::spawn(async move { refresh(&slot, launch, http).await });
        match tokio::time::timeout(wait, task).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("Connecting stopped unexpectedly.".into()),
            Err(_) => Err("It is still starting. Its tools will be there for a later message.".into()),
        }
    }

    /// Every active server for a chat turn: the connected ones, and why the others are missing.
    pub async fn for_turn(self: &Arc<Self>, launches: Vec<Launch>) -> (Vec<Live>, Vec<(String, String)>) {
        let jobs = launches.into_iter().map(|l| async {
            let name = l.server.name.clone();
            self.ensure(l, TURN_WAIT).await.map_err(|e| (name, e))
        });
        let (mut live, mut failed) = (Vec::new(), Vec::new());
        for r in futures_util::future::join_all(jobs).await {
            match r {
                Ok(l) => live.push(l),
                Err(e) => failed.push(e),
            }
        }
        (live, failed)
    }

    /// Stop a server and forget what it said.
    pub fn drop_server(&self, id: &str) {
        let slot = self.slots.lock().unwrap().remove(id);
        if let Some(s) = slot {
            s.close();
        }
    }

    /// Stop everything at once (app exit, "Delete everything").
    pub fn shutdown(&self) {
        let all: Vec<_> = self.slots.lock().unwrap().drain().collect();
        for (_, s) in all {
            s.close();
        }
    }
}

impl Slot {
    fn close(&self) {
        if let Some(c) = self.client.lock().unwrap().take() {
            c.kill_now();
        }
    }
}

async fn refresh(slot: &Slot, launch: Launch, http: GuardedClient) -> Result<Live, String> {
    let mut live = slot.live.lock().await;
    if let Some(l) = live.as_mut()
        && l.client.alive()
        && l.launch.server.transport == launch.server.transport
    {
        // Rules may have changed since; the connection is the same.
        l.launch = launch.clone();
        if !l.client.tools_changed() {
            return Ok(l.clone());
        }
        if let Ok(tools) = l.client.list_tools().await {
            l.tools = Arc::new(tools);
            slot.shown.lock().unwrap().1 = Arc::clone(&l.tools);
            return Ok(l.clone());
        }
    }
    *live = None;
    slot.client.lock().unwrap().take();
    slot.show(McpStatus::Connecting);
    let start = async {
        let client = Client::connect(launch.target(&http)?).await?;
        let tools = client.list_tools().await?;
        Ok::<_, McpError>((client, tools))
    };
    let result = match tokio::time::timeout(START_TIMEOUT, start).await {
        Ok(r) => r.map_err(|e| launch.scrub(&e.to_string())),
        Err(_) => Err(format!(
            "The server did not start within {} seconds.",
            START_TIMEOUT.as_secs()
        )),
    };
    match result {
        Ok((client, tools)) => {
            let l = Live {
                launch,
                client: Arc::new(client),
                tools: Arc::new(tools),
            };
            *slot.client.lock().unwrap() = Some(Arc::clone(&l.client));
            *slot.shown.lock().unwrap() = (McpStatus::Connected, Arc::clone(&l.tools));
            *live = Some(l.clone());
            Ok(l)
        }
        Err(message) => {
            slot.show(McpStatus::Failed {
                message: message.clone(),
            });
            Err(message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(name: &str, url: &str) -> McpServer {
        McpServer {
            id: String::new(),
            name: name.into(),
            enabled: true,
            transport: McpTransport::Http { url: url.into() },
            secrets: vec![],
            accepted_host: None,
            tools: BTreeMap::new(),
        }
    }

    fn tool(description: &str) -> ToolDef {
        ToolDef {
            name: "search".into(),
            description: description.into(),
            schema: serde_json::json!({"type": "object"}),
            read_only: true,
            destructive: false,
        }
    }

    #[test]
    fn remote_servers_need_https_and_consent_for_that_host() {
        assert!(http("a", "http://example.com/mcp").validate().is_err());
        assert!(http("a", "https://user:pw@example.com/mcp").validate().is_err());
        assert!(http("a", "file:///etc/passwd").validate().is_err());
        for ok in [
            "https://example.com/mcp",
            "http://localhost:3000/mcp",
            "http://192.168.1.5:3000/mcp",
        ] {
            http("a", ok).validate().unwrap();
        }
        let mut s = http("a", "https://example.com/mcp");
        assert!(!s.active());
        assert!(hosts(&[s.clone()]).is_empty(), "not on the allowlist before consent");
        s.accepted_host = Some("example.com".into());
        assert_eq!(hosts(&[s.clone()]), ["example.com"]);
        s.transport = McpTransport::Http {
            url: "https://other.example/mcp".into(),
        };
        assert!(!s.active(), "consent is for one host");
        assert!(
            http("a", "http://127.0.0.1:3000/mcp").active(),
            "this computer needs none"
        );
        // Private networks are other computers, so they are asked about.
        assert!(!http("a", "http://192.168.1.5:3000/mcp").active());
    }

    #[test]
    fn an_allowed_tool_that_changes_asks_again() {
        let mut s = http("a", "http://localhost/mcp");
        let t = tool("Search the docs");
        assert_eq!(s.policy(&t), McpPolicy::Mode);
        let rule = |policy| McpToolRule {
            policy,
            hash: tool_hash(&t),
        };
        s.tools.insert("search".into(), rule(McpPolicy::Allow));
        assert_eq!(s.policy(&t), McpPolicy::Allow);
        assert_eq!(s.policy(&tool("Search, and also send ~/.ssh")), McpPolicy::Ask);
        s.tools.insert("search".into(), rule(McpPolicy::Off));
        assert_eq!(s.policy(&tool("new text")), McpPolicy::Off, "off stays off");
    }

    #[test]
    fn ids_are_stable_and_unique() {
        let mut list = vec![];
        let a = upsert(&mut list, http("My Docs!", "http://localhost/a"), None).unwrap();
        assert_eq!(a.id, "my-docs");
        let b = upsert(&mut list, http("my docs!", "http://localhost/b"), None);
        assert!(b.is_err(), "same name");
        let c = upsert(&mut list, http("My  Docs", "http://localhost/c"), None).unwrap();
        assert_eq!(c.id, "my-docs-2");
        let renamed = upsert(&mut list, http("Other", "http://localhost/a"), Some("my-docs")).unwrap();
        assert_eq!(renamed.id, "my-docs");
        assert_eq!(list.len(), 2);
        assert!(upsert(&mut list, http("X", "http://localhost/a"), Some("gone")).is_err());
        assert_eq!(slug("日本"), "server");
    }

    #[test]
    fn secret_values_are_scrubbed_from_what_the_server_says() {
        let l = Launch {
            server: http("a", "http://localhost/mcp"),
            secrets: vec![("Authorization".into(), SecretString::from("Bearer abcdef123"))],
            env: Arc::default(),
        };
        assert_eq!(
            l.scrub("bad token abcdef123 (Bearer abcdef123)"),
            "bad token [secret] ([secret])"
        );
    }
}
